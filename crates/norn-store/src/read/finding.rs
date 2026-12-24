//! The finding row accessor: a finding's own columns as a statement selects
//! them, and the row every read builder that answers findings hands out.
//!
//! **A finding row is read one way.** `validate` pages findings and a find
//! projects the findings standing over each document it found; both select a
//! finding's own columns as [`FINDING_ROW_COLUMNS`] spells them, read each row
//! through [`finding_base`], and hand what they read to
//! [`Snapshot::finding_rows`], which reads the candidate heads and the classes
//! of those findings and nothing else. So the head and the hint a finding
//! carries are the same on every verb that carries it.
//!
//! **A rule finding's citation and value are read off the row too**, and so
//! are the link and the allowed types of a wrong target type. The row
//! carries the identity of the rule set it cites and the head of the value it
//! judged, as the pillar stores them. Resolving a set to its rules is
//! the response's, once per set it holds rather than once per row, and every
//! verb answering finding rows resolves through [`Snapshot::rule_sets`].
//!
//! **The head and the hint are read off what the pillar stores.** The head is
//! the finding's candidate rows, which were bounded at
//! [`crate::CANDIDATE_HEAD`] when they were written, and the total beside them
//! is the one the finding was recorded with; no class is resolved again at
//! read time. Only an ambiguous link's finding (`link/ambiguous`) carries a
//! hint, because only its candidates run past a head a request can enumerate.
//! The hint names the address the link's longest own class key reads back as
//! ([`crate::ClassKey::address`]): a target ending in `.md` opens two
//! classes, and the longer own key reads back as an address whose probe
//! opens both. Candidate naming classes do not select the hint. An ambiguous
//! finding in no class, such as a rooted name keyed only by paths, has no
//! hint, and neither does one
//! whose address a request could not spell: an address holding `#` reads as a
//! target with an anchor, which names another address.

use std::collections::{BTreeSet, HashMap};

use norn_db::rusqlite::Row;
use norn_wire::{
    Candidate, CandidateHead, CursorKey, DocumentRow, FindingKind, FindingRow, Hint,
    ResolutionTarget, RuleSet, Severity,
};

use super::Ran;
use crate::ddl::findings::DOCUMENT_POSITION;
use crate::error::{self, StoreError};
use crate::facts::{LinkFamily, Span};
use crate::find::{FindStatement, compose_finding_candidates, compose_finding_classes};
use crate::path::ClassKey;
use crate::request::{
    Reading, optional_span, optional_target_type, optional_value_head, unreadable,
};
use crate::store::Snapshot;
use crate::validate::{ValidateStatement, compose_rule_sets};

/// A finding's own columns, in the order [`finding_base`] reads them, under
/// the alias `f`.
pub(crate) const FINDING_ROW_COLUMNS: &str = "f.id, f.kind, f.severity, f.path, f.target, \
     f.span_line, f.span_column, f.span_offset, f.candidates_total, f.message, f.generation, \
     f.ordinal, f.position, f.rule_set, f.value_head, f.value_bytes, f.value_hash, \
     f.target_type";

/// The link a merged read joins to a finding, under the lookup alias `lk`,
/// named for the reader that takes them by name ([`linked_finding_base`]): the
/// family, protocol, target and frontmatter field of the link the finding is
/// about, `NULL` for a finding about none.
pub(crate) const FINDING_LINK_COLUMNS: &str = "lk.family AS link_family, lk.protocol AS link_protocol, \
     lk.target AS link_target, lk.field AS link_field";

/// A finding's own columns, as a statement read them, before its head and its
/// hint are read beside them.
#[derive(Clone, Debug)]
pub(crate) struct FindingBase {
    /// The finding's row id, which its candidates and classes are read by.
    pub(crate) id: i64,
    /// The kind, as the pillar stores it.
    pub(crate) kind: String,
    severity: String,
    /// The path the finding stands at, as the pillar stores it.
    pub(crate) path: String,
    target: Option<String>,
    span: Option<Span>,
    candidates_total: u64,
    message: String,
    generation: i64,
    /// The ordinal of the link the finding is about, and `None` for a finding
    /// about the document at its path.
    ordinal: Option<i64>,
    /// Where the finding stands among its path's findings, as the column
    /// `findings.position` holds it.
    position: i64,
    /// The rule set the finding cites, and `None` for one citing none.
    pub(crate) rule_set: Option<i64>,
    value: Option<norn_wire::ValueHead>,
    target_type: Option<norn_wire::WrongTargetType>,
    /// The link the finding is about, where the statement joined it: only a
    /// repair batch's merged reads do, so it is `None` on every other read.
    pub(crate) link: Option<FindingLink>,
}

/// The link a link finding is about, as a repair batch hands it back: its
/// syntax, address and frontmatter field.
///
/// The link is the one the finding's ordinal names in the finding's holder.
/// Its address is spelled as a link's address is everywhere a plan names one:
/// the protocol prefix, then the target as written, and no anchor — empty for
/// an anchor-only link. A finding about its document, and a link finding
/// whose holder no longer holds a link at its ordinal, have none.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FindingLink {
    /// The top-level frontmatter field holding the link, and `None` for a body link.
    pub field: Option<String>,
    /// The syntax the link is written in.
    pub family: LinkFamily,
    /// The link's address as written, protocol prefix included.
    pub address: String,
}

impl FindingBase {
    /// Where the finding stands among its path's findings, as the column
    /// `findings.position` holds it: the link's ordinal, or
    /// [`DOCUMENT_POSITION`] for a finding about the document.
    pub(crate) const fn position(&self) -> i64 {
        self.position
    }

    /// The cursor key a validate's page that stopped at this finding
    /// continues from.
    pub(crate) fn finding_key(&self) -> Result<CursorKey, StoreError> {
        let (kind, ordinal, id) = self.key_parts()?;
        Ok(CursorKey::finding(kind, self.path.clone(), ordinal, id))
    }

    /// The cursor key a get's page of one document's findings that stopped at
    /// this finding continues from.
    pub(crate) fn document_finding_key(&self) -> Result<CursorKey, StoreError> {
        let (kind, ordinal, id) = self.key_parts()?;
        Ok(CursorKey::document_finding(
            self.path.clone(),
            ordinal,
            kind,
            id,
        ))
    }

    /// The kind, the ordinal and the id as a cursor carries them.
    fn key_parts(&self) -> Result<(FindingKind, Option<u64>, u64), StoreError> {
        let kind = FindingKind::try_from(self.kind.as_str())
            .map_err(|_| unreadable("findings.kind", &self.kind))?;
        let ordinal = self
            .ordinal
            .map(|ordinal| {
                u64::try_from(ordinal)
                    .map_err(|_| unreadable("findings.ordinal", &ordinal.to_string()))
            })
            .transpose()?;
        let id =
            u64::try_from(self.id).map_err(|_| unreadable("findings.id", &self.id.to_string()))?;
        Ok((kind, ordinal, id))
    }
}

/// Where a finding a cursor names stands among its path's findings, as the
/// column `findings.position` holds it, and `None` for an ordinal no stored
/// finding carries.
pub(crate) fn cursor_position(ordinal: Option<u64>) -> Option<i64> {
    ordinal.map_or(Some(DOCUMENT_POSITION), |ordinal| {
        i64::try_from(ordinal).ok()
    })
}

/// One row of a statement selecting [`FINDING_ROW_COLUMNS`] first.
///
/// The span is read through [`optional_span`], the reader every stored
/// position is read through, so a position this crate could not have written
/// is [`StoreError::Damaged`] rather than a failed statement.
pub(crate) fn finding_base(row: &Row<'_>) -> Reading<FindingBase> {
    let span = match optional_span(row, 5, "findings")? {
        Ok(span) => span,
        Err(damaged) => return Ok(Err(damaged)),
    };
    let value = match optional_value_head(row, 14)? {
        Ok(value) => value,
        Err(damaged) => return Ok(Err(damaged)),
    };
    let target_type = match optional_target_type(row, 17)? {
        Ok(target_type) => target_type,
        Err(damaged) => return Ok(Err(damaged)),
    };
    Ok(Ok(FindingBase {
        id: row.get(0)?,
        kind: row.get(1)?,
        severity: row.get(2)?,
        path: row.get(3)?,
        target: row.get(4)?,
        span,
        candidates_total: row.get(8)?,
        message: row.get(9)?,
        generation: row.get(10)?,
        ordinal: row.get(11)?,
        position: row.get(12)?,
        rule_set: row.get(13)?,
        value,
        target_type,
        link: None,
    }))
}

/// A merged read's row: the finding as [`finding_base`] reads it, with the
/// link it joined — the family, protocol, target and frontmatter field
/// [`FINDING_LINK_COLUMNS`] names, all `NULL` for a finding about no link. They are read by
/// name, so the reader stays right however many columns precede them.
///
/// A family this crate did not write is [`StoreError::Damaged`], as one read
/// anywhere else is.
pub(crate) fn linked_finding_base(row: &Row<'_>) -> Reading<FindingBase> {
    let mut base = match finding_base(row)? {
        Ok(base) => base,
        Err(damaged) => return Ok(Err(damaged)),
    };
    let Some(family) = row.get::<_, Option<String>>("link_family")? else {
        return Ok(Ok(base));
    };
    let Some(family) = LinkFamily::from_str(&family) else {
        return Ok(Err(unreadable("links.family", &family)));
    };
    let protocol: Option<String> = row.get("link_protocol")?;
    let target: String = row.get("link_target")?;
    let address = match protocol {
        Some(protocol) => format!("{protocol}://{target}"),
        None => target,
    };
    base.link = Some(FindingLink {
        family,
        address,
        field: row.get("link_field")?,
    });
    Ok(Ok(base))
}

/// The finding rows the findings column of `documents` carries, in their
/// order: what a page of document rows hands [`Snapshot::rule_sets`].
pub(crate) fn projected_findings<'r>(
    documents: impl IntoIterator<Item = &'r DocumentRow>,
) -> impl Iterator<Item = &'r FindingRow> {
    documents
        .into_iter()
        .filter_map(|document| document.findings.as_ref())
        .filter_map(|findings| match findings {
            norn_wire::Content::Known { value, .. } => Some(value),
            _ => None,
        })
        .flat_map(|findings| findings.items.iter())
}

impl Snapshot {
    /// The rule sets `rows` cite, each once, in the order of its identity,
    /// each with its names in byte order: one
    /// [`ValidateStatement::RuleSets`] over all of them, recorded in
    /// `record`. No set cited, no statement.
    ///
    /// **Every verb answering finding rows resolves the sets they cite
    /// here** — a validate page, a get's record and page of findings, and the
    /// findings column a find's and a search's rows carry — so a response
    /// carrying a row carries the names of the set it cites, read one way. A
    /// set that is no set this crate wrote is [`StoreError::Damaged`].
    pub(crate) fn rule_sets<'r>(
        &self,
        record: &mut Vec<Ran>,
        rows: impl IntoIterator<Item = &'r FindingRow>,
    ) -> Result<Vec<RuleSet>, StoreError> {
        let mut ids: Vec<i64> = rows
            .into_iter()
            .filter_map(|row| row.rule_set)
            .map(|id| {
                i64::try_from(id).map_err(|_| unreadable("findings.rule_set", &id.to_string()))
            })
            .collect::<Result<_, _>>()?;
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let walked = self
            .run_statement(
                record,
                Ran::new(ValidateStatement::RuleSets, compose_rule_sets(&ids)),
                |row| crate::rule_set::walked(row, 0, 1),
            )
            .map_err(|problem| error::sql("reading the rule sets a page cites", problem))?;
        let sets = crate::rule_set::owned_sets(walked)?;
        if let Some(missing) = ids
            .iter()
            .find(|id| !sets.iter().any(|(set, _, _)| set == *id))
        {
            return Err(StoreError::Damaged {
                what: format!("a finding cites the rule set {missing}, which is not there"),
            });
        }
        sets.into_iter()
            .map(|(id, _, rules)| {
                let id = u64::try_from(id)
                    .map_err(|_| unreadable("findings.rule_set", &id.to_string()))?;
                RuleSet::new(id, rules).map_err(|problem| StoreError::Damaged {
                    what: format!("the rule set {id} is no rule set: {problem}"),
                })
            })
            .collect()
    }

    /// The rows of the findings `bases` holds, in its order, each with its
    /// candidate head and its hint, read by two statements over all of them:
    /// [`FindStatement::FindingCandidates`] and
    /// [`FindStatement::FindingClasses`], each recorded in `record`. No
    /// finding, no statement.
    pub(crate) fn finding_rows(
        &self,
        record: &mut Vec<Ran>,
        bases: Vec<FindingBase>,
    ) -> Result<Vec<FindingRow>, StoreError> {
        const OPERATION: &str = "reading the heads of the findings a read found";
        if bases.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<i64> = bases.iter().map(|base| base.id).collect();
        let mut candidates: HashMap<i64, Vec<(i64, Candidate)>> = HashMap::new();
        let read = self
            .run_statement(
                record,
                Ran::new(
                    FindStatement::FindingCandidates,
                    compose_finding_candidates(&ids),
                ),
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .map_err(|problem| error::sql(OPERATION, problem))?;
        for (finding, rank, path, suffix) in read {
            let path = norn_wire::DocumentPath::new(&path)
                .map_err(|_| unreadable("finding_candidates.path", &path))?;
            candidates
                .entry(finding)
                .or_default()
                .push((rank, Candidate::new(path, suffix)));
        }
        let mut classes: HashMap<i64, BTreeSet<ClassKey>> = HashMap::new();
        let read = self
            .run_statement(
                record,
                Ran::new(FindStatement::FindingClasses, compose_finding_classes(&ids)),
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .map_err(|problem| error::sql(OPERATION, problem))?;
        for (finding, written) in read {
            let class = ClassKey::new(&written)
                .map_err(|_| unreadable("finding_classes.class_key", &written))?;
            classes.entry(finding).or_default().insert(class);
        }

        bases
            .into_iter()
            .map(|base| {
                let mut head = candidates.remove(&base.id).unwrap_or_default();
                // The primary key hands a finding's candidates back in rank
                // order; the statement states none, so the order is taken
                // here, over a head the pillar bounded.
                head.sort_by_key(|(rank, _)| *rank);
                let classes = classes.remove(&base.id).unwrap_or_default();
                finding_row(
                    base,
                    head.into_iter().map(|(_, candidate)| candidate),
                    &classes,
                )
            })
            .collect()
    }
}

/// The request enumerating an ambiguous suffix link's own comparison class.
/// The longest key of the link's probe reads both `.md` readings back;
/// candidate naming classes do not choose the hint. Rooted names and other
/// finding kinds have no suffix enumeration hint.
fn hint_of(kind: FindingKind, target: Option<&str>, classes: &BTreeSet<ClassKey>) -> Option<Hint> {
    if kind != FindingKind::Ambiguous {
        return None;
    }
    let written = target?;
    if written.contains("://") {
        return None;
    }
    let spelled = written.split('#').next()?;
    let own = crate::suffix_probe(spelled).ok()?.class_keys();
    let class = own
        .intersection(classes)
        .max_by_key(|class| class.as_str().len())?;
    ResolutionTarget::new(class.address())
        .ok()
        .map(Hint::resolves)
}

/// The row `base` reads as, over its candidate head and the hint its kind
/// and `classes` give it.
fn finding_row(
    base: FindingBase,
    candidates: impl Iterator<Item = Candidate>,
    classes: &BTreeSet<ClassKey>,
) -> Result<FindingRow, StoreError> {
    let kind = FindingKind::try_from(base.kind.as_str())
        .map_err(|_| unreadable("findings.kind", &base.kind))?;
    let hint = hint_of(kind, base.target.as_deref(), classes);
    let severity = Severity::try_from(base.severity.as_str())
        .map_err(|_| unreadable("findings.severity", &base.severity))?;
    let path = norn_wire::DocumentPath::new(&base.path)
        .map_err(|_| unreadable("findings.path", &base.path))?;
    let head = CandidateHead::new(candidates, base.candidates_total).map_err(|problem| {
        StoreError::Damaged {
            what: format!("a finding's candidate head outgrew its total: {problem}"),
        }
    })?;
    let id = u64::try_from(base.id).map_err(|_| unreadable("findings.id", &base.id.to_string()))?;
    let generation = u64::try_from(base.generation)
        .map_err(|_| unreadable("findings.generation", &base.generation.to_string()))?;
    let rule_set = base
        .rule_set
        .map(|rule_set| {
            u64::try_from(rule_set)
                .map_err(|_| unreadable("findings.rule_set", &rule_set.to_string()))
        })
        .transpose()?;
    let row = FindingRow::new(
        id,
        kind,
        severity,
        path,
        base.target,
        base.span
            .map(|span| norn_wire::Span::new(span.line, span.column, span.byte_offset)),
        head,
        hint,
        base.message,
        generation,
    );
    let row = match rule_set {
        Some(rule_set) => row.citing(rule_set),
        None => row,
    };
    let row = match base.value {
        Some(value) => row.with_value(value),
        None => row,
    };
    Ok(match base.target_type {
        Some(target_type) => row.with_target_type(target_type),
        None => row,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(keys: &[&str]) -> BTreeSet<ClassKey> {
        keys.iter()
            .map(|key| ClassKey::new(key).expect("a class key"))
            .collect()
    }

    /// A hint selects the link's own comparison class, excluding classes
    /// used only to name candidates. `[[crowd]]` enumerates `crowd` even
    /// when a candidate is named through `crowd.md/`. Anchors do not
    /// affect this choice, and rooted names have no suffix-class hint.
    #[test]
    fn a_hint_names_the_class_the_links_own_address_spells() {
        let target = |hint: Option<Hint>| match hint {
            Some(Hint::Resolves { target, .. }) => Some(target.to_string()),
            _ => None,
        };
        let ambiguous = |written: &str, keys: &[&str]| {
            target(hint_of(
                FindingKind::Ambiguous,
                Some(written),
                &classes(keys),
            ))
        };
        assert_eq!(
            ambiguous("norn/glossary", &["glossary/norn/", "glossary.md/"]),
            Some("norn/glossary".to_string())
        );
        assert_eq!(
            ambiguous("v1.2#Setup", &["v1/", "v1.2/", "v1.2.md/"]),
            Some("v1.2".to_string())
        );
        assert_eq!(
            ambiguous("crowd", &["crowd.md/", "crowd/"]),
            Some("crowd".to_string())
        );
        assert_eq!(
            ambiguous("Crowd", &["crowd.md/", "crowd/"]),
            Some("crowd".to_string())
        );
        assert_eq!(ambiguous("crowd", &["crowd.md/"]), None);
        assert_eq!(ambiguous("vault://v1.2", &["v1/", "v1.2/"]), None);
        assert_eq!(ambiguous("crowd", &[]), None);
        assert_eq!(
            hint_of(FindingKind::Ambiguous, None, &classes(&["crowd/"])),
            None
        );
        for kind in FindingKind::ALL {
            if kind != FindingKind::Ambiguous {
                assert_eq!(
                    hint_of(kind, Some("glossary"), &classes(&["glossary/"])),
                    None,
                    "{kind}"
                );
            }
        }
    }
}
