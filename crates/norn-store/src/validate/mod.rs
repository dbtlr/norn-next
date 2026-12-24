//! The validate builder: the findings standing over a vault, read back from
//! the findings pillar on a read snapshot, as a page of finding rows or as one
//! tally per kind, and as a batch of whole documents' findings in path order
//! for a repair.
//!
//! The builder is inherent methods on [`Snapshot`], as the find and count
//! builders are, so every statement it runs reads the one instant the snapshot
//! was established at and is counted on the snapshot's own statement counter.
//! **A validate runs no rule and emits no plan**: findings are derived where
//! documents are derived, and a validate reads what stands. What stands is
//! every finding recorded under the active fingerprint — the fingerprint of
//! the schema the snapshot pins, and the empty text where none is pinned.
//!
//! # A validate pages kind-first, and a repair batch pages path-first
//!
//! A validate page and a repair batch select the same findings the same way,
//! and read them in two orders. A page reads one kind's section after another;
//! a batch ([`Snapshot::repair_batch`]) merges those sections into one path
//! order, so it can hand a repair whole documents. The next section describes
//! the validate's order, and the one after it the batch's.
//!
//! # A page is the findings in `(kind, path, position, id)` order
//!
//! A page reads one kind after another, in the byte order of the kind's code,
//! and each kind is a section in the answer's path order, then by the
//! finding's position among its path's findings and then by id — `(path
//! COLLATE NOCASE, path, position, id)` on every root, with paths in the order
//! a find answers them in. A finding's position is the ordinal of the link it
//! is about, and a finding about the document stands ahead of every link's.
//! Each section is a seek of the kind's findings from the page's position that
//! stops at the page's bound, so nothing sorts. A page reads at most one
//! finding past its bound to learn a next page exists, and the cursor it mints
//! names the last finding's kind, path, ordinal and id, where the next page
//! resumes.
//! The kinds are those the request's selectors cover, each once however many
//! cover it, or every kind where it names no selector; a severity
//! floor admits the severities at it or above, and where that is one severity
//! the section seeks the findings of that severity alone. [`ValidateStatement`]
//! names what each statement reads.
//!
//! Each finding is answered as the row the finding row accessor reads, which
//! is the one a find's findings column reads: its bounded candidate head, the
//! total it heads, and the hint that names the `find` enumerating its class,
//! all read off what the pillar stores.
//!
//! # A repair batch is the findings merged into one path order
//!
//! A batch reads the same selection a page does — the same compilation, the
//! same refusals, the same kinds, severity floor, rule and conjunction — but
//! in `(path COLLATE NOCASE, path, position, id)` order across every kind
//! read, and it resumes strictly after a path rather than after a finding.
//! **The merge is one statement**: a compound `SELECT` with one arm per kind,
//! each arm exactly the seek a page's section for that kind is, joined by
//! `UNION ALL` and ordered together ([`ValidateStatement::MergedPage`]). Each
//! arm already hands its findings back in that order, so SQLite merges the
//! arms' orders instead of sorting them, and a bounded read costs the rows it
//! hands back, or the findings it passes where the selection names a field or a
//! link, which leaves no part to drive from its source. Where a document part drives the batch, the read is one arm
//! instead, each document seeking every kind read at its path. A part keeping
//! its documents in the answer's path order drives it from the part's source
//! at the batch's place, so a continuation costs its batch however many
//! documents the part matched, unless a part in another order keeps fewer
//! rows than the drive's ceiling and than that part keeps documents. That
//! part, or one keeping few enough documents where none keeps the order,
//! drives it from what it matched, which the arm sorts, as a page's section
//! does. Where no part drives, each arm seeks its kind and tests each
//! document. No index is added for the merge: the indexes a page seeks are the
//! ones behind it. A batch holds about `limit` findings and **never splits a
//! document's selected findings**: a limit falling inside a document reads the
//! document's remaining findings on ([`ValidateStatement::DocumentTail`]), so a
//! batch runs past its limit only by its last document. The `batch` module
//! describes the cut and the cursor, which names the last document covered and
//! is minted only where more remain.
//!
//! # A rule selects the findings citing it, off the rule's own rows
//!
//! A request naming a rule answers only the findings whose rule set holds
//! it. `finding_rules` holds one row per finding and rule it cites, carrying
//! the finding's key beside the rule and indexed in the findings' own order
//! one column further in, so a rule's page is the same seek a kind page is
//! and its tally the same covered aggregate a summary is, each led by the
//! rule, and a batch's arm for a kind the same seek over the rule's rows.
//! Every other part composes with it as it does without one. **A rule
//! the pinned declaration does not declare is refused by name**
//! ([`PageRefusal::UnknownRule`]), never answered with an empty page, which
//! would say the rule holds everywhere.
//!
//! # A field or a written link selects the findings about it
//!
//! `fields` keeps the `field/` findings about any field it names, and
//! `targets` the findings about a link written to any address it names: every
//! `link/` finding, and a `field/wrong-target-type` by the link it holds. Each
//! judges the finding, where a document part judges the document it stands at,
//! so a document missing two fields has one finding under each. The `subject`
//! module describes the test. **A field outside the field universe is refused**
//! ([`PageRefusal::UnknownField`]), as a rule is: a misspelled one answered
//! with an empty page would say the field is clean. A selection naming kinds
//! that can be about no field or link it names reads nothing.
//!
//! # A page carries each rule set its findings cite once
//!
//! A finding row cites its rule set by identity, and the page reads the rules
//! of each set its rows cite — exactly those, each once — by one statement
//! over all of them, so what a page carries grows with the distinct sets it
//! cites, never with how many rules one finding cites.
//!
//! # A path part judges the finding's path; every other part its document
//!
//! The conjunction is compiled by the one compilation every read builder
//! shares, so a part that cannot be applied is reported as a find reports it,
//! and **a `resolves` part is not applicable**: it answers which documents a
//! target names, which is a find, so a validate reports it
//! ([`Unsatisfied::ResolvesNotApplicable`]) and filters nothing by it. A part
//! comparing dates of both offset spellings is advised as a find's is, in
//! [`Validated::advisories`].
//!
//! **A path part judges the path the finding stands at**, so a finding where
//! no document row stands — a file that could not be read — is found by a
//! path part naming it. **Every other part judges the document row at the
//! finding's path**: a field, a tag, a full-text match, a finding, each is a
//! fact of a document, and a finding with no document row beside it satisfies
//! none of them, an inequality and an absence included. A part on a predicate
//! key outside the field universe is reported with the keys near it and, as a
//! part that cannot be applied does, admits no finding.
//!
//! # A summary is an aggregate, and is not paged
//!
//! A summary answers how many findings the request admits, one tally per kind
//! and severity, in that order, from one aggregate statement over the index
//! that holds the findings in that order and covers every column a tally
//! reads, so it reads no finding row unless the request selects by what a
//! finding is about. Its cells are each one seek of that index, grouped in the index's order; where a document part that keeps what
//! it seeks drives it, the documents matched each take one seek per cell, and
//! the groups are sorted. It answers every tally at once, so it takes no page
//! bound and continues no cursor.

mod batch;
mod statement;
mod subject;
mod verdict;

use norn_db::EmittedPlan;
use norn_wire::{
    AnswerAdvisory, Cursor, CursorKey, FindingKind, FindingRow, FindingSelector, KindTally, Moved,
    Page, PagedRows, Predicate, RuleSet, Severity, Unsatisfied, ValidateParams, ValidateReport,
};

use crate::error::{self, StoreError};
use crate::fields::ContentModel;
use crate::find::path_page_reach;
use crate::read::{
    Conjunction, Driver, Filter, FindingBase, Lookups, PageRefusal, Paged, Ran, Reach, ReadFilter,
    ReadStatement, ResolvesPart, Settled, Stepped, answer_place, cursor_position, finding_base,
    linked_finding_base, page_limit,
};
use crate::request::unreadable;
use crate::store::Snapshot;

pub use batch::{RepairBatch, RepairSelection};
pub(crate) use statement::compose_rule_sets;
use statement::{Findings, compose_findings};
pub use statement::{VALIDATE_STATEMENTS, ValidateStatement};
use subject::Subject;
use verdict::VerdictKey;
pub(crate) use verdict::Verdicts;

/// What [`Snapshot::validate`] answers: the findings or their tally, what the
/// request could not apply, and what the parts it applied assumed.
#[derive(Clone, Debug, PartialEq)]
pub struct Validated {
    /// The page of findings, or the tally of them.
    pub answer: Validation,
    /// Whether an error-severity finding stands anywhere the request selects,
    /// whatever page `answer` holds.
    pub has_errors: bool,
    /// The parts of the request that could not be applied as asked, in the
    /// order the request names them.
    pub unsatisfied: Vec<Unsatisfied>,
    /// What the parts that were applied assumed: a mixed-offset comparison,
    /// once per key, in the order the request names the parts.
    pub advisories: Vec<AnswerAdvisory>,
    /// The reading the answer was established under, as a cursor carries it.
    /// A validate's order is no field's, so it names no fingerprint.
    pub snapshot: norn_wire::Snapshot,
    /// What the validate read.
    pub work: ValidateWork,
}

/// What a validate answers with.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // One per answer, moved once into its report: a page is the common answer, and boxing it would allocate for the rarer tally's sake.
pub enum Validation {
    /// A page of findings, in `(kind, path, position, id)` order with the path
    /// in the answer's path order.
    Findings {
        /// The findings, at most the page bound of them.
        rows: Vec<FindingRow>,
        /// Every rule set the rows cite, each once, in the order of its
        /// identity; empty where no row cites one.
        rule_sets: Vec<RuleSet>,
        /// Where the next page begins, and `None` where this page is the last.
        next: Option<Cursor>,
        /// What moved between the cursor this page continued and the snapshot
        /// it was answered from. Empty on a first page.
        moved: Vec<Moved>,
    },
    /// How many findings stand, one tally per kind and severity, in that
    /// order.
    Summary {
        /// The tallies, one per kind and severity some finding stands under.
        by_kind: Vec<KindTally>,
    },
}

impl Validated {
    /// The unsatisfied parts, the advisories and the report a handler wraps
    /// in a [`norn_wire::VaultAnswer`].
    pub fn into_report(self) -> (Vec<Unsatisfied>, Vec<AnswerAdvisory>, ValidateReport) {
        let report = match self.answer {
            Validation::Findings {
                rows,
                rule_sets,
                next,
                moved,
            } => ValidateReport::findings(Page::new(rows, next, moved), rule_sets, self.has_errors),
            Validation::Summary { by_kind } => ValidateReport::summary(by_kind, self.has_errors),
        };
        (self.unsatisfied, self.advisories, report)
    }
}

/// What one validate read, by kind.
///
/// **The finding counters are the page or summary statements' cost as SQLite
/// ran them**, read off each statement's own status once its rows are read
/// and summed over those statements and every statement the page's drive ran
/// beside them — the walk's windows, the parts' counts and the vault's span —
/// and the verdict statement where it ran. They omit the conjunction's probes
/// and the statements that read the page's candidate heads or rule sets. The
/// rows read are the page statements' alone.
/// A pair of validates over two vault sizes reads whether a validate's work
/// grows with the vault by comparing them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ValidateWork {
    /// The statements the validate ran, each counted on the snapshot as it
    /// ran.
    pub statements: u64,
    /// The rows the page or summary statements handed back: findings, one
    /// past the bound where a next page exists, or tallies.
    pub rows_read: u64,
    /// Steps those statements took through a loop no constraint bounds — a
    /// table or an index read end to end.
    pub full_scan_steps: u64,
    /// Sorts those statements ran: a temporary B-tree an order or a grouping
    /// filled because no index handed its rows back in that order.
    pub sorts: u64,
    /// Virtual-machine operations those statements ran.
    pub vm_steps: u64,
}

impl ValidateWork {
    /// The whole reading, name by name, every count present: the shape a
    /// harness compares, for the reason
    /// [`FindWork::readings`](crate::FindWork::readings) gives.
    pub fn readings(&self) -> impl Iterator<Item = (&'static str, u64)> + '_ {
        [
            ("validate_statements", self.statements),
            ("validate_rows_read", self.rows_read),
            ("validate_full_scan_steps", self.full_scan_steps),
            ("validate_sorts", self.sorts),
            ("validate_vm_steps", self.vm_steps),
        ]
        .into_iter()
    }

    /// Count `read`, a statement's reading, into this one: its rows and its
    /// steps. The statements are counted once, from the snapshot, by the
    /// validate that ran them all.
    fn absorb(&mut self, read: ValidateWork) {
        self.rows_read += read.rows_read;
        self.full_scan_steps += read.full_scan_steps;
        self.sorts += read.sorts;
        self.vm_steps += read.vm_steps;
    }

    fn stepped(&mut self, stepped: Stepped) {
        self.full_scan_steps += stepped.full_scan_steps;
        self.sorts += stepped.sorts;
        self.vm_steps += stepped.vm_steps;
    }
}

/// A statement a validate ran, with the plan SQLite reported for the text and
/// the values it ran with.
#[derive(Clone, Debug)]
pub struct ValidatePlan {
    /// The statement, named by the builder that names it: a page or summary
    /// statement, or a statement the conjunction's compilation or the finding
    /// row accessor ran.
    pub statement: ReadStatement,
    /// The filters the statement narrows by, in the request's order.
    pub filters: Vec<ReadFilter>,
    pub plan: EmittedPlan,
}

/// The request compiled: what it narrows the findings by.
struct Narrowing {
    fingerprint: String,
    /// The one rule whose findings are read, and `None` for every finding.
    rule: Option<String>,
    kinds: Vec<&'static str>,
    severities: Option<Vec<&'static str>>,
    /// What the findings are about, and `None` for every finding.
    subject: Option<Subject>,
    conjunction: Conjunction,
}

impl Narrowing {
    /// Which way a page's drive reads the answer's path order, for a part that
    /// keeps its documents in that order to drive from its source
    /// ([`Snapshot::drive_page`]); `None` leaves no part to.
    ///
    /// Such a source seeks every kind at each document it hands back, and
    /// stops once the page fills. Findings about one subject may be few among
    /// many, so a page of them could read the whole source once per kind. It
    /// walks the findings instead, testing each one's subject before its
    /// document, and a part keeping few documents still drives it from what it
    /// matched. So beside any document part a page costs little more than one
    /// with none.
    fn source_order(&self) -> Option<bool> {
        self.subject.is_none().then_some(false)
    }

    /// Whether the request is known to select no finding before one is read:
    /// its conjunction matches no document, or no kind it names can be about
    /// what it selects.
    fn selects_nothing(&self) -> bool {
        self.conjunction.matches_nothing || self.kinds.is_empty()
    }

    /// The parts that judge the document row at a finding's path, which are
    /// the parts a page's driver is chosen among: every part but a path
    /// part, which judges the finding's own path.
    fn document_parts(&self) -> Vec<&Filter> {
        self.conjunction
            .filters
            .iter()
            .filter(|filter| filter.path_part().is_none())
            .collect()
    }

    /// The shapes of the filters the statements read under, in the request's
    /// order.
    fn shapes(&self) -> Vec<ReadFilter> {
        self.conjunction
            .filters
            .iter()
            .map(|filter| filter.shape())
            .collect()
    }
}

/// What a request selects findings by, before it is compiled.
struct Selected<'a> {
    predicates: &'a [Predicate],
    kinds: &'a [FindingSelector],
    fields: &'a [String],
    targets: &'a [String],
    severity: Option<Severity>,
    rule: Option<&'a str>,
}

impl Snapshot {
    /// The findings `params` asks for, as a page in `(kind, path, position,
    /// id)` order with the path in the answer's path order, continuing its
    /// cursor, or as one tally per kind and severity.
    ///
    /// `declared` is the vault's declaration, read from the schema the
    /// snapshot pins: it decides how a conjunction's part compares and —
    /// beside the keys documents carry — which predicate keys are known. A
    /// page holds `params.limit` findings, [`crate::DEFAULT_PAGE`] where it
    /// names none; a summary is not paged and ignores the bound.
    ///
    /// Refused as a find is refused, through the same compilation: a page
    /// bound outside `1..=`[`crate::MAX_PAGE`], a membership part naming no
    /// value or more than [`crate::IN_VALUES_CEILING`], a declaration read
    /// from another schema than the snapshot pins, a part the store keeps no
    /// index of, and a bound that does not read as its key's declared type.
    /// And refused as a cursor that names no position among a validate's
    /// findings ([`PageRefusal::CursorNotTaken`]), as any cursor on a
    /// summary, which is not paged ([`PageRefusal::SummaryNotPaged`]), and as
    /// a rule `declared` does not declare ([`PageRefusal::UnknownRule`]), a
    /// field nothing in the vault names ([`PageRefusal::UnknownField`]) and a
    /// target that names no link ([`PageRefusal::UnreadableTarget`]).
    pub fn validate(
        &self,
        params: &ValidateParams,
        declared: &ContentModel,
    ) -> Result<Validated, PageRefusal> {
        self.run_validate(params, declared, &mut Lookups::default())
    }

    /// Every statement [`Snapshot::validate`] runs for `params`, in the order
    /// it runs them, each with the plan SQLite reported for it.
    ///
    /// This is the validate itself, run on this snapshot, and each plan is
    /// taken of the very text and values its statement ran with, as
    /// [`Snapshot::find_plans`] takes a find's. A statement the validate did
    /// not run is not listed.
    pub fn validate_plans(
        &self,
        params: &ValidateParams,
        declared: &ContentModel,
    ) -> Result<Vec<ValidatePlan>, PageRefusal> {
        let mut lookups = Lookups::default();
        self.run_validate(params, declared, &mut lookups)?;
        Ok(
            self.explained(lookups.ran, |statement, filters, plan| ValidatePlan {
                statement,
                filters,
                plan,
            })?,
        )
    }

    /// The validate [`Snapshot::validate`] answers and
    /// [`Snapshot::validate_plans`] explains, recording every statement it
    /// runs in `lookups`.
    fn run_validate(
        &self,
        params: &ValidateParams,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<Validated, PageRefusal> {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("read.validate");
        let started = self.counters().statements_executed();
        let limit = if params.summary {
            if params.after.is_some() {
                return Err(PageRefusal::SummaryNotPaged);
            }
            0
        } else {
            page_limit(params.limit)?
        };
        let narrowing = self.narrow(
            &Selected {
                predicates: &params.predicates,
                kinds: &params.kinds,
                fields: &params.fields,
                targets: &params.targets,
                severity: params.severity,
                rule: params.rule.as_deref(),
            },
            declared,
            lookups,
        )?;

        let snapshot = self.reading_facts(None, lookups)?;
        let mut work = ValidateWork::default();
        let answer = if params.summary {
            Validation::Summary {
                by_kind: self.summarize(&narrowing, lookups, &mut work)?,
            }
        } else {
            let (resume, moved) = match &params.after {
                None => (None, Vec::new()),
                Some(cursor) => {
                    let not_taken = || PageRefusal::cursor_not_taken(cursor, PagedRows::Finding);
                    let CursorKey::Finding {
                        kind,
                        path,
                        ordinal,
                        id,
                        ..
                    } = cursor.key()
                    else {
                        return Err(not_taken());
                    };
                    let moved =
                        self.judge_unordered_reading(cursor, PagedRows::Finding, lookups)?;
                    let position = cursor_position(*ordinal).ok_or_else(not_taken)?;
                    let id = i64::try_from(*id).map_err(|_| not_taken())?;
                    (Some((kind.as_str(), (path.as_str(), position, id))), moved)
                }
            };
            let (bases, next) =
                self.page_findings(&narrowing, limit, resume, lookups, &mut work)?;
            let next = next
                .map(|last| Ok::<_, StoreError>(Cursor::new(snapshot.clone(), last.finding_key()?)))
                .transpose()?;
            let rows = self.finding_rows(&mut lookups.ran, bases)?;
            let rule_sets = self.rule_sets(&mut lookups.ran, &rows)?;
            Validation::Findings {
                rows,
                rule_sets,
                next,
                moved,
            }
        };
        let has_errors = self.errors_stand(params, &narrowing, lookups, &mut work)?;
        let advisories =
            self.offset_advisories(&narrowing.conjunction.date_comparisons([]), lookups)?;
        let unsatisfied = self.resolve(narrowing.conjunction.reports, declared, lookups)?;
        work.statements = self.counters().statements_executed() - started;
        Ok(Validated {
            answer,
            has_errors,
            unsatisfied,
            advisories,
            snapshot,
            work,
        })
    }

    /// The selection compiled: refused where `declared` is not the schema the
    /// snapshot pins or declares no rule `selected` names, where a field it
    /// names is outside the field universe or a target names no link, and
    /// otherwise the conjunction, the kinds, the severities and the subject it
    /// narrows the findings by. The kinds are those that can be about the
    /// subject. A validate and a repair batch compile their selections here,
    /// so the two refuse and narrow alike.
    fn narrow(
        &self,
        selected: &Selected<'_>,
        declared: &ContentModel,
        lookups: &mut Lookups,
    ) -> Result<Narrowing, PageRefusal> {
        self.declaration_pinned(declared, lookups)?;
        if let Some(rule) = selected.rule
            && !declared.declares_rule(rule)
        {
            return Err(PageRefusal::UnknownRule {
                rule: rule.to_string(),
            });
        }
        self.known_fields(selected.fields, declared, lookups)?;
        let links = selected
            .targets
            .iter()
            .map(|target| {
                declared
                    .link_target(target)
                    .ok_or_else(|| PageRefusal::UnreadableTarget {
                        target: target.clone(),
                    })
            })
            .collect::<Result<Vec<String>, PageRefusal>>()?;
        let subject = Subject::of(selected.fields, &links);
        let mut kinds = kinds_read(selected.kinds);
        if let Some(subject) = &subject {
            kinds.retain(|kind| subject.reaches(kind));
        }
        let conjunction = self.compile_conjunction(
            selected.predicates,
            ResolvesPart::NotApplicable,
            declared,
            lookups,
        )?;
        Ok(Narrowing {
            fingerprint: self.fingerprint(lookups)?.unwrap_or_default(),
            rule: selected.rule.map(str::to_string),
            kinds,
            severities: selected
                .severity
                .map(|floor| {
                    Severity::ALL
                        .into_iter()
                        .filter(|severity| severity.is_at_least(floor))
                        .map(|severity| severity.as_str())
                        .collect()
                })
                .filter(|admitted: &Vec<&'static str>| admitted.len() < Severity::ALL.len()),
            subject,
            conjunction,
        })
    }

    /// One page of findings: at most `limit`, and the finding the next page
    /// continues after.
    fn page_findings(
        &self,
        narrowing: &Narrowing,
        limit: usize,
        at: Option<(&str, Resume<'_>)>,
        lookups: &mut Lookups,
        work: &mut ValidateWork,
    ) -> Result<(Vec<FindingBase>, Option<FindingBase>), StoreError> {
        let sections: Vec<KindSection> = if narrowing.selects_nothing() {
            Vec::new()
        } else {
            sections(&narrowing.kinds, at)
        };
        let statement = match narrowing.rule {
            Some(_) => ValidateStatement::RulePage,
            None => ValidateStatement::KindPage,
        };
        let pages = FindingPages::new(narrowing, statement);
        let driven = self.drive_page(
            &pages,
            &narrowing.document_parts(),
            narrowing.source_order(),
            limit + 1,
            sections,
            limit + 1,
            Settled::Unasked,
            lookups,
        )?;
        let page = driven.into_page(limit);
        work.rows_read = page.read;
        work.stepped(page.stepped);
        Ok((page.rows, page.next))
    }

    /// Whether an error-severity finding stands anywhere `narrowing` admits:
    /// one existence statement ([`ValidateStatement::Verdict`]) unless this
    /// store already judged this selection at the same snapshot identity.
    /// Every severity floor admits error. Only work run here is counted, and
    /// the boolean never adds a row to `rows_read`.
    fn errors_stand(
        &self,
        params: &ValidateParams,
        narrowing: &Narrowing,
        lookups: &mut Lookups,
        work: &mut ValidateWork,
    ) -> Result<bool, StoreError> {
        if narrowing.selects_nothing() {
            return Ok(false);
        }
        let retained = self
            .validation_verdicts()
            // A glob without a literal prefix, or what a finding is about, can
            // exclude every error in the vault. Repeating that walk for every
            // page makes a drain quadratic.
            .filter(|_| !narrowing.conjunction.filters.is_empty() || narrowing.subject.is_some())
            .map(|verdicts| {
                (
                    verdicts,
                    VerdictKey::new(params, self.reading(), &narrowing.fingerprint),
                )
            });
        if let Some((verdicts, key)) = &retained
            && let Some(has_errors) = verdicts.get(key)
        {
            return Ok(has_errors);
        }
        let error = [Severity::Error.as_str()];
        let composed = compose_findings(&Findings {
            statement: ValidateStatement::Verdict,
            fingerprint: &narrowing.fingerprint,
            rule: narrowing.rule.as_deref(),
            kinds: &narrowing.kinds,
            severities: Some(&error),
            subject: narrowing.subject.as_ref(),
            after: None,
            filters: &narrowing.conjunction.filters,
            driver: None,
            rows: 0,
            until: None,
            window: None,
        });
        let verdict =
            Ran::new(ValidateStatement::Verdict, composed).narrowed_by(narrowing.shapes());
        let read = self
            .run_statement(&mut lookups.ran, verdict, |row| row.get::<_, bool>(0))
            .map_err(|problem| error::sql("reading whether an error stands", problem))?;
        work.stepped(
            lookups
                .ran
                .last()
                .expect("the verdict was just recorded")
                .stepped,
        );
        let has_errors = read
            .first()
            .copied()
            .expect("an existence query returns a row");
        if let Some((verdicts, key)) = retained {
            verdicts.remember(key, has_errors);
        }
        Ok(has_errors)
    }

    /// The tallies `narrowing` admits, one per kind and severity.
    fn summarize(
        &self,
        narrowing: &Narrowing,
        lookups: &mut Lookups,
        work: &mut ValidateWork,
    ) -> Result<Vec<KindTally>, StoreError> {
        if narrowing.selects_nothing() {
            return Ok(Vec::new());
        }
        let statement = match narrowing.rule {
            Some(_) => ValidateStatement::RuleSummary,
            None => ValidateStatement::Summary,
        };
        let composed = compose_findings(&Findings {
            statement,
            fingerprint: &narrowing.fingerprint,
            rule: narrowing.rule.as_deref(),
            kinds: &narrowing.kinds,
            severities: narrowing.severities.as_deref(),
            subject: narrowing.subject.as_ref(),
            after: None,
            filters: &narrowing.conjunction.filters,
            driver: None,
            rows: 0,
            until: None,
            window: None,
        });
        let summary = Ran::new(statement, composed).narrowed_by(narrowing.shapes());
        let read = self
            .run_statement(&mut lookups.ran, summary, |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u64>(2)?,
                ))
            })
            .map_err(|problem| error::sql("reading the tally of findings", problem))?;
        work.rows_read = read.len() as u64;
        work.stepped(
            lookups
                .ran
                .last()
                .expect("the summary was just recorded")
                .stepped,
        );
        read.into_iter()
            .map(|(kind, severity, count)| {
                let kind = FindingKind::try_from(kind.as_str())
                    .map_err(|_| unreadable("findings.kind", &kind))?;
                let severity = Severity::try_from(severity.as_str())
                    .map_err(|_| unreadable("findings.severity", &severity))?;
                Ok(KindTally::new(kind, severity, count))
            })
            .collect()
    }
}

/// The kinds a validate reads, as stored, each once in the order a page reads
/// them: those `requested` covers, or every kind the registry holds where it
/// names no selector.
fn kinds_read(requested: &[FindingSelector]) -> Vec<&'static str> {
    let mut kinds: Vec<&'static str> = if requested.is_empty() {
        FindingKind::ALL.iter().map(FindingKind::as_str).collect()
    } else {
        requested
            .iter()
            .flat_map(FindingSelector::kinds)
            .map(FindingKind::as_str)
            .collect()
    };
    kinds.sort_unstable();
    kinds.dedup();
    kinds
}

/// Where a section resumes: after the finding at this path, position among
/// the path's findings and id.
type Resume<'a> = (&'a str, i64, i64);

/// One kind's section of a page, as the drive reads it: the kind, and the
/// `(path, position, id)` it resumes after, or `None` from its first finding.
type KindSection = (&'static str, Option<(String, i64, i64)>);

/// The sections a page reads from `at` on, in order: one per kind, each with
/// the place it resumes after.
///
/// A position stands in its kind's section and resumes there; every kind after
/// it starts at its first finding, and every kind before it has been read.
fn sections(kinds: &[&'static str], at: Option<(&str, Resume<'_>)>) -> Vec<KindSection> {
    let owned = |(path, position, id): Resume<'_>| Some((path.to_string(), position, id));
    kinds
        .iter()
        .filter_map(|kind| match at {
            None => Some((*kind, None)),
            Some((at_kind, resume)) if *kind == at_kind => Some((*kind, owned(resume))),
            Some((at_kind, _)) if *kind > at_kind => Some((*kind, None)),
            Some(_) => None,
        })
        .collect()
}

/// The place after every finding at `path`: the greatest position and id
/// there are, which a section resumes past to read on from the next path.
fn past_document(path: &str) -> (&str, i64, i64) {
    (path, i64::MAX, i64::MAX)
}

/// A request's finding statements as the drive reads them ([`Paged`]): a
/// kind's or a rule's page, one section per kind, or a batch's merged page,
/// one section reading every kind, whose kind is unread. A walk's window is
/// counted in the page's own findings, arm by arm: each kind the section
/// reads names the path of its finding a budget past the section's place
/// among those the path parts admit, by its own seek, and the window ends at
/// the earliest of those paths; the walk reads every finding up to that path,
/// every one at it included.
struct FindingPages<'n> {
    narrowing: &'n Narrowing,
    statement: ValidateStatement,
    /// The path parts, the only filters a window is narrowed by.
    path_parts: Vec<Filter>,
}

impl<'n> FindingPages<'n> {
    fn new(narrowing: &'n Narrowing, statement: ValidateStatement) -> Self {
        FindingPages {
            narrowing,
            statement,
            path_parts: narrowing
                .conjunction
                .filters
                .iter()
                .filter(|filter| filter.path_part().is_some())
                .cloned()
                .collect(),
        }
    }
}

impl FindingPages<'_> {
    /// The path of `kind`'s finding `offset` findings past `section`'s place,
    /// among those the path parts admit, or `None` where no more than
    /// `offset` stand past it: where one arm's window ends. One kind's or one
    /// rule's page statement — the seek the arm reads — narrowed by the path
    /// parts alone, which bound the seek rather than judge a document.
    fn arm_window(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &KindSection,
        kind: &str,
        offset: usize,
    ) -> Result<Option<String>, StoreError> {
        let statement = match self.narrowing.rule {
            Some(_) => ValidateStatement::RulePage,
            None => ValidateStatement::KindPage,
        };
        let composed = compose_findings(&Findings {
            statement,
            fingerprint: &self.narrowing.fingerprint,
            rule: self.narrowing.rule.as_deref(),
            kinds: std::slice::from_ref(&kind),
            severities: self.narrowing.severities.as_deref(),
            subject: None,
            after: section
                .1
                .as_ref()
                .map(|(path, position, id)| (path.as_str(), *position, *id)),
            filters: &self.path_parts,
            driver: Some(Driver::Walked),
            rows: 1,
            until: None,
            window: Some(offset),
        });
        let shapes = self.path_parts.iter().map(Filter::shape).collect();
        let ran = Ran::new(statement, composed).narrowed_by(shapes);
        Ok(snapshot
            .run_statement(record, ran, |row| row.get::<_, String>(0))
            .map_err(|problem| error::sql("reading where a walk's window ends", problem))?
            .into_iter()
            .next())
    }
}

impl Paged for FindingPages<'_> {
    type Section = KindSection;
    type Row = FindingBase;
    type Bound = String;
    const READS_FINDINGS: bool = true;

    fn read(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &KindSection,
        driver: Driver,
        until: Option<&String>,
        rows: usize,
    ) -> Result<Vec<FindingBase>, StoreError> {
        let one_kind = [section.0];
        let merged = self.statement == ValidateStatement::MergedPage;
        let kinds: &[&str] = if merged {
            &self.narrowing.kinds
        } else {
            &one_kind
        };
        let filters = &self.narrowing.conjunction.filters;
        let composed = compose_findings(&Findings {
            statement: self.statement,
            fingerprint: &self.narrowing.fingerprint,
            rule: self.narrowing.rule.as_deref(),
            kinds,
            severities: self.narrowing.severities.as_deref(),
            subject: self.narrowing.subject.as_ref(),
            after: section
                .1
                .as_ref()
                .map(|(path, position, id)| (path.as_str(), *position, *id)),
            filters,
            driver: Some(driver),
            rows,
            until: until.map(String::as_str),
            window: None,
        });
        let ran = Ran::new(self.statement, composed).narrowed_by(self.narrowing.shapes());
        let read = |row: &norn_db::rusqlite::Row<'_>| {
            if merged {
                linked_finding_base(row)
            } else {
                finding_base(row)
            }
        };
        snapshot
            .run_statement(record, ran, read)
            .map_err(|problem| error::sql("reading a page of findings", problem))?
            .into_iter()
            .collect()
    }

    fn window(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &KindSection,
        offset: usize,
    ) -> Result<Option<String>, StoreError> {
        let one_kind = [section.0];
        let arms: &[&str] = if self.statement == ValidateStatement::MergedPage {
            &self.narrowing.kinds
        } else {
            &one_kind
        };
        let mut end: Option<String> = None;
        for kind in arms {
            let Some(path) = self.arm_window(snapshot, record, section, kind, offset)? else {
                continue;
            };
            // A page reads its findings ascending in the answer's path order,
            // so the window ends at the least path an arm's ends at.
            end = match end {
                Some(held) if answer_place(&held) <= answer_place(&path) => Some(held),
                _ => Some(path),
            };
        }
        Ok(end)
    }

    fn resumed(&self, section: &KindSection, bound: &String) -> KindSection {
        let (path, position, id) = past_document(bound);
        (section.0, Some((path.to_string(), position, id)))
    }

    fn place(&self, row: &FindingBase) -> String {
        row.path.clone()
    }

    fn reach(&self, section: &KindSection) -> Reach {
        path_page_reach(
            section.1.as_ref().map(|(path, ..)| path.as_str()),
            self.path_parts.iter().filter_map(Filter::path_part),
            false,
        )
    }
}
