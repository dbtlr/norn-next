//! The repair batch read: the selected findings merged into one path order and
//! paged by document.
//!
//! A validate pages kind-first, one kind's section after another, and a repair
//! plans by document, so it reads the same findings the other way round. A
//! batch merges the kinds' seeks into one read in `(path COLLATE NOCASE, path,
//! position, id)` order ([`ValidateStatement::MergedPage`]), resumes strictly
//! after a path, and never splits one document's selected findings across two
//! batches.
//!
//! # A batch is cut between documents
//!
//! The limit is a soft target in selected findings. A batch reads the first
//! `limit + 1` findings from where it resumes. If they are no more than `limit`
//! they are the batch and nothing remains. Otherwise the finding at the limit
//! decides: when it stands at another path than the last finding inside the
//! limit, the batch is the `limit` findings and more remain; when it stands at
//! the same path, the document is cut, and the rest of its findings are read
//! ([`ValidateStatement::DocumentTail`]) and joined on, so a batch runs past its
//! limit only by its boundary document's remaining findings, which carry it past
//! [`crate::MAX_PAGE`] where one document holds more. Paths are compared
//! bytewise: on a root that tells spellings apart `A.md` and `a.md` fold
//! together and stand adjacent in this order, but they are two documents. When
//! a document was cut, one more finding read past it tells whether more
//! remain, read by the driver the batch's first read settled on, or, where
//! that read filled within a round of its walk, by a walk on from that round
//! — to the end of its window where that lies past the cut document, then in
//! rounds from the first budget again — asking no count the first read
//! answered ([`crate::store::Snapshot::drive_page`]).
//!
//! # A first batch counts what remains
//!
//! A first batch, one that resumes after no path, also reads the exact number
//! of selected findings that remain after it: the selection's tally, as a
//! validate's summary reads it, less the findings the batch holds. The tally
//! is one more statement of the same read, counted into the batch's work and
//! explained with its plans, and its cost is the findings its seeks reach: those
//! the selection admits, so a selection narrowed to a few documents counts a
//! few, and with a field or a link named, those it tests for one. A
//! continuation reads no count.
//!
//! # The cursor names the last document, and only when more remain
//!
//! The cursor a batch mints names the path of the last document it covered,
//! and a batch continues strictly after that path: after `(fold(path), path)`
//! at the greatest position and id, bytewise as well as folded. A batch that
//! reads to the end of the selection mints none, so a cursor's presence says
//! more remain. A repair cursor is minted under no fingerprint, since a raw
//! order of the paths is no schema's, and a validate's cursor names a place in
//! another order, so each is refused as naming no position among the other's
//! rows.

use std::collections::BTreeMap;

use norn_wire::{
    AnswerAdvisory, Cursor, CursorKey, FindingRow, FindingSelector, Moved, PagedRows, Predicate,
    RepairParams, RuleSet, Severity, Unsatisfied,
};

use super::statement::{Findings, compose_findings};
use super::{
    FindingPages, KindSection, Narrowing, Selected, ValidatePlan, ValidateStatement, ValidateWork,
    past_document,
};
use crate::error::{self, StoreError};
use crate::fields::ContentModel;
use crate::read::{
    Driver, FindingBase, FindingLink, Lookups, PageRefusal, Ran, Settled, linked_finding_base,
    page_limit,
};
use crate::store::Snapshot;

/// What a repair batch selects findings by, and where it resumes.
///
/// It is the selection of a [`RepairParams`] and nothing of its mode or
/// threshold, which decide what a repair writes and not which findings it
/// reads. The selection is compiled as a validate's is.
#[derive(Clone, Copy, Debug)]
pub struct RepairSelection<'a> {
    /// The conjunction a finding's document must satisfy.
    pub predicates: &'a [Predicate],
    /// What selects the kinds; empty selects every kind.
    pub kinds: &'a [FindingSelector],
    /// The fields whose findings are selected; empty selects whatever field a
    /// finding is about.
    pub fields: &'a [String],
    /// The written link targets whose findings are selected; empty selects
    /// whatever link a finding is about.
    pub targets: &'a [String],
    /// The severity selected at or above; `None` selects every severity.
    pub severity: Option<Severity>,
    /// The one rule whose findings are selected; `None` selects every finding.
    pub rule: Option<&'a str>,
    /// The soft target of selected findings a batch holds; `None` leaves it to
    /// [`crate::DEFAULT_PAGE`].
    pub limit: Option<u32>,
    /// The cursor of the batch this one continues; `None` starts at the first
    /// document.
    pub after: Option<&'a Cursor>,
}

impl<'a> From<&'a RepairParams> for RepairSelection<'a> {
    fn from(params: &'a RepairParams) -> Self {
        RepairSelection {
            predicates: &params.predicates,
            kinds: &params.kinds,
            fields: &params.fields,
            targets: &params.targets,
            severity: params.severity,
            rule: params.rule.as_deref(),
            limit: params.limit,
            after: params.after.as_ref(),
        }
    }
}

/// What [`Snapshot::repair_batch`] answers: the findings of whole documents in
/// path order, and where the next batch begins.
#[derive(Clone, Debug, PartialEq)]
pub struct RepairBatch {
    /// The selected findings of the documents the batch covers, in `(path
    /// COLLATE NOCASE, path, position, id)` order.
    pub rows: Vec<FindingRow>,
    /// The link each link finding among `rows` is about, by the finding's row
    /// id: the family, address and frontmatter field of the link at the
    /// finding's ordinal in its holder. A finding about its document, and one whose holder holds no
    /// link at its ordinal, has none. It is read in the statements that read
    /// the rows, so it costs no statement of its own.
    pub links: BTreeMap<u64, FindingLink>,
    /// Every rule set the rows cite, each once, in the order of its identity;
    /// empty where no row cites one.
    pub rule_sets: Vec<RuleSet>,
    /// Where the next batch begins: the last document this batch covered. It
    /// is present only where more remain, and minted under no fingerprint.
    pub next: Option<Cursor>,
    /// How many selected findings remain after this batch, exactly: the
    /// selection's whole tally less the findings the batch holds. Read on a
    /// first batch only, so `None` on a continuation, which reads no count.
    pub remaining: Option<u64>,
    /// What moved between the cursor this batch continued and the snapshot it
    /// was answered from. Empty on a first batch.
    pub moved: Vec<Moved>,
    /// The parts of the selection that could not be applied as asked, in the
    /// order the request names them.
    pub unsatisfied: Vec<Unsatisfied>,
    /// What the parts that were applied assumed: a mixed-offset comparison,
    /// once per key.
    pub advisories: Vec<AnswerAdvisory>,
    /// The reading the batch was established under, as a cursor carries it.
    pub snapshot: norn_wire::Snapshot,
    /// What the batch read, counted as a validate counts its page.
    pub work: ValidateWork,
}

impl Snapshot {
    // `Host::repair` (Layer 5B, NORN-373) calls this read: it pages a repair
    // through it, one batch per request.
    /// The selected findings of the next documents in path order, a batch of
    /// about `selection.limit` findings that never splits a document.
    ///
    /// `declared` is the vault's declaration, read from the schema the
    /// snapshot pins, as [`Snapshot::validate`] takes it. The batch is refused
    /// as a validate is, through the same compilation: a limit outside
    /// `1..=`[`crate::MAX_PAGE`], a declaration read from another schema than
    /// the snapshot pins, a rule it does not declare
    /// ([`PageRefusal::UnknownRule`]), a field nothing in the vault names or a
    /// target that names no link, and a bound that does not read as its
    /// key's declared type. A cursor that is no repair's, or that carries a
    /// fingerprint, names no position among a repair's documents
    /// ([`PageRefusal::CursorNotTaken`]).
    pub fn repair_batch(
        &self,
        selection: &RepairSelection<'_>,
        declared: &ContentModel,
    ) -> Result<RepairBatch, PageRefusal> {
        self.run_repair_batch(selection, declared, &mut Lookups::default())
    }

    /// Every statement [`Snapshot::repair_batch`] runs for `selection`, in the
    /// order it runs them, each with the plan SQLite reported for it, as
    /// [`Snapshot::validate_plans`] reports a validate's.
    pub fn repair_batch_plans(
        &self,
        selection: &RepairSelection<'_>,
        declared: &ContentModel,
    ) -> Result<Vec<ValidatePlan>, PageRefusal> {
        let mut lookups = Lookups::default();
        self.run_repair_batch(selection, declared, &mut lookups)?;
        Ok(
            self.explained(lookups.ran, |statement, filters, plan| ValidatePlan {
                statement,
                filters,
                plan,
            })?,
        )
    }

    /// The batch [`Snapshot::repair_batch`] answers and
    /// [`Snapshot::repair_batch_plans`] explains, recording every statement it
    /// runs in `lookups`.
    fn run_repair_batch(
        &self,
        selection: &RepairSelection<'_>,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<RepairBatch, PageRefusal> {
        let started = self.counters().statements_executed();
        let limit = page_limit(selection.limit)?;
        let narrowing = self.narrow(
            &Selected {
                predicates: selection.predicates,
                kinds: selection.kinds,
                fields: selection.fields,
                targets: selection.targets,
                severity: selection.severity,
                rule: selection.rule,
            },
            declared,
            lookups,
        )?;
        let snapshot = self.reading_facts(None, lookups)?;
        let (after, moved) = match selection.after {
            None => (None, Vec::new()),
            Some(cursor) => {
                let CursorKey::RepairDocument { path, .. } = cursor.key() else {
                    return Err(PageRefusal::cursor_not_taken(
                        cursor,
                        PagedRows::RepairDocument,
                    ));
                };
                let moved =
                    self.judge_unordered_reading(cursor, PagedRows::RepairDocument, lookups)?;
                (Some(path.as_str()), moved)
            }
        };

        let mut work = ValidateWork::default();
        let (bases, remains) = self.batch_findings(&narrowing, limit, after, lookups, &mut work)?;
        let next = match bases.last() {
            Some(last) if remains => Some(Cursor::new(
                snapshot.clone(),
                CursorKey::repair_document(last.path.clone()),
            )),
            _ => None,
        };
        let remaining = match selection.after {
            Some(_) => None,
            None => {
                let held = bases.len() as u64;
                Some(
                    self.selected_findings(&narrowing, lookups, &mut work)?
                        .saturating_sub(held),
                )
            }
        };
        let links =
            bases
                .iter()
                .filter_map(|base| {
                    let link = base.link.clone()?;
                    Some(u64::try_from(base.id).map(|id| (id, link)).map_err(|_| {
                        crate::request::unreadable("findings.id", &base.id.to_string())
                    }))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?;
        let rows = self.finding_rows(&mut lookups.ran, bases)?;
        let rule_sets = self.rule_sets(&mut lookups.ran, &rows)?;
        let advisories =
            self.offset_advisories(&narrowing.conjunction.date_comparisons([]), lookups)?;
        let unsatisfied = self.resolve(narrowing.conjunction.reports, declared, lookups)?;
        work.statements = self.counters().statements_executed() - started;
        Ok(RepairBatch {
            rows,
            links,
            rule_sets,
            next,
            remaining,
            moved,
            unsatisfied,
            advisories,
            snapshot,
            work,
        })
    }

    /// How many findings the selection admits in all: the tally a validate's
    /// summary reads, summed, with the rows it handed back and the steps it
    /// took counted into `work`.
    fn selected_findings(
        &self,
        narrowing: &Narrowing,
        lookups: &mut Lookups,
        work: &mut ValidateWork,
    ) -> Result<u64, StoreError> {
        let mut tallied = ValidateWork::default();
        let by_kind = self.summarize(narrowing, lookups, &mut tallied)?;
        work.absorb(tallied);
        Ok(by_kind.iter().map(|tally| tally.count).sum())
    }

    /// The findings of one batch, and whether more remain after them: the
    /// first `limit` findings from where the batch resumes, through the last
    /// finding of the document the limit falls inside.
    fn batch_findings(
        &self,
        narrowing: &Narrowing,
        limit: usize,
        after: Option<&str>,
        lookups: &mut Lookups,
        work: &mut ValidateWork,
    ) -> Result<(Vec<FindingBase>, bool), StoreError> {
        if narrowing.selects_nothing() {
            return Ok((Vec::new(), false));
        }
        let merged = FindingPages::new(narrowing, ValidateStatement::MergedPage);
        let parts = narrowing.document_parts();
        let first = self.drive_page(
            &merged,
            &parts,
            narrowing.source_order(),
            limit + 1,
            vec![merged_section(after.map(past_document))],
            limit + 1,
            Settled::Unasked,
            lookups,
        )?;
        work.rows_read += first.rows.len() as u64;
        work.stepped(first.stepped);
        let mut found = first.rows;
        if found.len() <= limit {
            return Ok((found, false));
        }
        let boundary = &found[limit - 1];
        let (path, position, id) = (boundary.path.clone(), boundary.position(), boundary.id);
        let cut = found[limit].path == path;
        found.truncate(limit);
        if !cut {
            return Ok((found, true));
        }
        let tail = self.document_tail(narrowing, (&path, position, id), lookups, work)?;
        found.extend(tail);
        // One finding past the document says whether more remain, read by
        // the driver the first read settled on, or, where that read filled
        // within a round of its walk, walked on from that round: where its
        // window ends, and the counts it answered. The first read's last
        // finding stands at the cut document's path, so the window ends at
        // that path or past it; the read resumes past the path, so a window
        // ending there is spent and one ending past it is the walk's.
        let settled = first.settled.resumed_where(|end| *end != path);
        let beyond = self.drive_page(
            &merged,
            &parts,
            narrowing.source_order(),
            limit + 1,
            vec![merged_section(Some(past_document(&path)))],
            1,
            settled,
            lookups,
        )?;
        work.rows_read += beyond.rows.len() as u64;
        work.stepped(beyond.stepped);
        Ok((found, !beyond.rows.is_empty()))
    }

    /// The rest of one document's selected findings, after the position and
    /// id `after` names at its path, counted into `work`: one
    /// [`ValidateStatement::DocumentTail`], which tests each part at the
    /// document's row.
    fn document_tail(
        &self,
        narrowing: &Narrowing,
        after: (&str, i64, i64),
        lookups: &mut Lookups,
        work: &mut ValidateWork,
    ) -> Result<Vec<FindingBase>, StoreError> {
        let statement = ValidateStatement::DocumentTail;
        let composed = compose_findings(&Findings {
            statement,
            fingerprint: &narrowing.fingerprint,
            rule: narrowing.rule.as_deref(),
            kinds: &narrowing.kinds,
            severities: narrowing.severities.as_deref(),
            subject: narrowing.subject.as_ref(),
            after: Some(after),
            filters: &narrowing.conjunction.filters,
            driver: Some(Driver::Walked),
            rows: 0,
            until: None,
            window: None,
        });
        let tail = Ran::new(statement, composed).narrowed_by(narrowing.shapes());
        let found: Vec<FindingBase> = self
            .run_statement(&mut lookups.ran, tail, linked_finding_base)
            .map_err(|problem| error::sql("reading a batch of findings", problem))?
            .into_iter()
            .collect::<Result<_, _>>()?;
        work.rows_read += found.len() as u64;
        work.stepped(
            lookups
                .ran
                .last()
                .expect("the tail was just recorded")
                .stepped,
        );
        Ok(found)
    }
}

/// A batch's one merged section, resuming after `after`: it reads every kind,
/// so the kind a page's section names is unread.
fn merged_section(after: Option<(&str, i64, i64)>) -> KindSection {
    (
        "",
        after.map(|(path, position, id)| (path.to_string(), position, id)),
    )
}
