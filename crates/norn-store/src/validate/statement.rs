//! The statements the validate builder emits, named, and the one composer that
//! spells each of them with its parameters.
//!
//! **One function writes a statement's text and binds its parameters.**
//! [`compose_findings`] numbers each parameter as it writes the placeholder for
//! it, through the binder every read builder's composer numbers with, and
//! spells a document part through the filter fragments every read builder
//! shares, so a part narrows a validate's subjects exactly as it narrows a
//! find's documents.

use norn_db::rusqlite::types::Value;

use norn_wire::Severity;

use super::subject::Subject;
use crate::ddl::findings::DOCUMENT_POSITION;
use crate::read::{
    AnswerSeek, Binder, Driver, FINDING_LINK_COLUMNS, FINDING_ROW_COLUMNS, Filter, PathPart, Reach,
    Term, answer_ordering, answer_place, answer_range,
};

/// Every statement shape the validate builder runs, named.
///
/// The same discipline as [`crate::FindStatement`]: [`ValidateStatement::all`]
/// holds each shape once, [`ValidateStatement::slot`] is exhaustive over the
/// enum, and [`VALIDATE_STATEMENTS`] is the count a census is checked against.
/// A validate compiles its conjunction through the compilation every read
/// builder shares, and reads a page's finding rows through the accessor a
/// find's findings column reads through; the statements both run are
/// [`crate::FindStatement`]s and are named there.
///
/// A page of findings reads one kind after another, in the byte order of the
/// kind's code, so each kind is a section whose findings stand in the answer's
/// path order, then by position among their path's findings and then by id —
/// `(path COLLATE NOCASE, path, position, id)`, on every root — and the page
/// is in `(kind, path, position, id)` order. A repair batch reads the same
/// findings with the kinds merged into that one path order instead
/// ([`ValidateStatement::MergedPage`]).
///
/// **A request selecting one rule reads the same order off the rule's own
/// rows.** `finding_rules` holds one row per finding and rule it cites, with
/// the finding's fingerprint, kind, severity, path and position copied beside
/// the rule, and its two indexes lead with `(fingerprint, rule, kind)` where
/// the findings' lead with `(fingerprint, kind)`, so a rule's page and its
/// tally are the same seeks one column further in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValidateStatement {
    /// One kind's findings standing under the active fingerprint, from the
    /// page's position on, in `(path COLLATE NOCASE, path, position, id)`
    /// order: a seek
    /// of `findings_fingerprint_kind_nocase` at `(fingerprint, kind)` bounded
    /// below by the position, or of `findings_fingerprint_kind_severity_nocase`
    /// at `(fingerprint, kind, severity)` where the request admits one
    /// severity. A path part bounds the seek by its glob's folded range, and
    /// nothing sorts. Where the selection names what a finding is about, each
    /// finding the seek reaches is tested for it. Where it names that or a
    /// severity, no document part drives the statement from its source. A document part that keeps what it seeks
    /// drives the statement instead, each of its documents reaching its findings by one
    /// seek at its path: one keeping its documents in the answer's path order
    /// from the page's place, so only one document's findings are ordered
    /// among themselves, and otherwise one keeping few enough documents from
    /// the documents it matched, which are sorted. Where none does, the
    /// statement seeks its kind and tests each finding's document; where a
    /// window of the page's walk bounds it, the path the window ends at
    /// bounds the seek above on the same row value, every finding at it
    /// included. The window is counted in the page's own findings: this
    /// statement narrowed by its path parts alone, read one finding past an
    /// offset, handing back that finding's path from the same seek with
    /// nothing joined, so it costs the index rows it passes.
    KindPage,
    /// How many findings stand, one tally per kind and severity: an aggregate
    /// over `findings_fingerprint_kind_severity_nocase`, which covers every
    /// column a tally reads, so it reads no finding row. It names every kind
    /// and every severity it admits, so each `(kind, severity)` cell is one
    /// seek of the index, which a path part's folded range bounds, and the
    /// tallies are grouped in the order the index holds them. A document part
    /// that keeps what it seeks drives the statement instead: the documents it
    /// matched each take one covering seek of the index at their path per
    /// cell, and the groups are sorted. Where the selection names what a
    /// finding is about, each finding the seeks reach is read to test it, and
    /// each matched document seeks its path once for every kind.
    Summary,
    /// One kind's findings citing one rule, from the page's position on, in
    /// the order [`ValidateStatement::KindPage`] reads them: a seek of
    /// `finding_rules_fingerprint_rule_kind_nocase` at `(fingerprint, rule,
    /// kind)` bounded below by the position, or of
    /// `finding_rules_fingerprint_rule_kind_severity_nocase` at `(fingerprint,
    /// rule, kind, severity)` where the request admits one severity, each
    /// rule row reaching its finding by row id. A path part bounds the seek
    /// as it bounds a kind page's; a document part that keeps what it seeks
    /// drives the statement, each matched document reaching the rule's rows by
    /// one seek at its path. A walk's window is read off the rule's rows as a
    /// kind page's is off the findings, reaching no finding.
    RulePage,
    /// How many findings citing one rule stand, one tally per kind and
    /// severity: an aggregate over
    /// `finding_rules_fingerprint_rule_kind_severity_nocase`, which covers
    /// every column a tally reads, one seek per `(kind, severity)` cell, so it
    /// reads neither a finding nor a rule row, except to test what a finding is
    /// about where the selection names it. A path part bounds each cell and a
    /// document part drives it as they do a summary.
    RuleSummary,
    /// The rules of each rule set a page's finding rows cite: one seek of
    /// `rule_sets`' row id per set, its names walked out of its spelling in
    /// byte order. A page citing no set runs none. Every verb answering
    /// finding rows runs it through the one resolution the finding row
    /// accessor holds, as a validate runs the find's finding-detail
    /// statements.
    RuleSets,
    /// The findings a repair batch selects, every kind read merged into one
    /// path order, from a place on: one arm per kind, each the seek a
    /// [`ValidateStatement::KindPage`] section is — of
    /// `findings_fingerprint_kind_nocase` at `(fingerprint, kind)`, or of
    /// `findings_fingerprint_kind_severity_nocase` where the request admits
    /// one severity — or, where a rule is selected, the seek a
    /// [`ValidateStatement::RulePage`] section is over the rule's rows. The
    /// arms are joined by `UNION ALL` and ordered together in `(path COLLATE
    /// NOCASE, path, position, id)`, which SQLite runs as a merge of the arms'
    /// own orders, so nothing sorts and a bounded read costs the rows it hands
    /// back, or the findings it passes where the selection names what a finding
    /// is about. A path part bounds every arm as it bounds a section. A document
    /// part that drives the read makes it one arm instead, each document
    /// seeking every kind read at its path: from its source at the batch's
    /// place where it keeps its documents in the answer's path order and no
    /// other part keeps few and fewer, and otherwise from the documents it
    /// matched, whose findings are sorted together. Where none drives, each
    /// arm seeks its kind, bounded above at the path a
    /// window of the walk ends at, as a kind page's section is. The window is
    /// each arm's own, read as its kind's page reads one, merged by no
    /// statement: it ends at the earliest path any arm's window ends at. Each
    /// arm, or the one, also reaches the link its finding is about, where it
    /// is about one, by two seeks behind its own (`documents_path`, then
    /// `links_document_ordinal`), which neither sort nor reorder the merge.
    MergedPage,
    /// The findings of one document after a place in it, merged across the
    /// kinds read: [`ValidateStatement::MergedPage`] bounded to exactly one
    /// path, which a repair batch reads to take a document's remaining
    /// findings whole. Each arm pins the path by its folded and its bytewise
    /// equality, so it still seeks the index that holds the answer's path order,
    /// and seeks past the finding's position and id; the arms are ordered by
    /// position and id, which the index hands back within the one path, and
    /// nothing sorts. No document part drives it: each tests the document at
    /// the one path by its key, and each arm reaches its finding's link as a
    /// merged page's does.
    DocumentTail,
    /// Whether an error-severity finding stands anywhere a validate's
    /// selection reaches, beyond the page it answers: one `SELECT EXISTS` over
    /// the arm a summary tallies, narrowed to the error severity, so each
    /// `(kind, error)` cell is one covering seek of
    /// `findings_fingerprint_kind_severity_nocase` — of
    /// `finding_rules_fingerprint_rule_kind_severity_nocase` where a rule is
    /// selected — which a path part's folded range bounds, and the statement
    /// stops at the first finding it admits. It takes no page bound and no
    /// cursor, so every page of a selection and its summary answer the same
    /// verdict. Where a document part can drive, it first tests a bounded
    /// prefix of the error cells for a cheap answer. If the prefix neither
    /// finds a match nor exhausts the error cells, the matched documents
    /// drive the rest of the decision. For several kinds, each matched
    /// document seeks its path once and tests the findings there. Where the
    /// selection names what a finding is about, each error reached is tested
    /// at its own row.
    Verdict,
}

/// How many statement shapes [`ValidateStatement::all`] holds.
pub const VALIDATE_STATEMENTS: usize = 8;

impl ValidateStatement {
    /// Every statement shape, in slot order.
    pub fn all() -> [Self; VALIDATE_STATEMENTS] {
        [
            Self::KindPage,
            Self::Summary,
            Self::RulePage,
            Self::RuleSummary,
            Self::RuleSets,
            Self::MergedPage,
            Self::DocumentTail,
            Self::Verdict,
        ]
    }

    /// Where this statement stands in [`Self::all`]. Exhaustive, so a shape
    /// added to the enum has to take a slot.
    pub fn slot(self) -> usize {
        let slot = match self {
            Self::KindPage => 0,
            Self::Summary => 1,
            Self::RulePage => 2,
            Self::RuleSummary => 3,
            Self::RuleSets => 4,
            Self::MergedPage => 5,
            Self::DocumentTail => 6,
            Self::Verdict => 7,
        };
        assert!(
            slot < VALIDATE_STATEMENTS,
            "slot {slot} is outside the enumeration: grow `all` and `VALIDATE_STATEMENTS` with \
             the statement that took it"
        );
        slot
    }
}

/// What one validate statement reads.
pub(crate) struct Findings<'a> {
    pub(crate) statement: ValidateStatement,
    /// The fingerprint the findings stand under: the active one, and the empty
    /// text where no schema is pinned.
    pub(crate) fingerprint: &'a str,
    /// The one rule whose findings a rule statement reads — a
    /// [`ValidateStatement::RulePage`] or a [`ValidateStatement::RuleSummary`],
    /// and a merged read that selects a rule — and `None` for every finding.
    pub(crate) rule: Option<&'a str>,
    /// The kinds read: the one kind of a page's section, every kind a summary
    /// tallies, and the kind of each arm a merged read merges.
    pub(crate) kinds: &'a [&'a str],
    /// The one severity admitted, as stored; `None` where every severity is.
    pub(crate) severity: Option<&'a str>,
    /// What the findings read are about, tested at each finding's own row;
    /// `None` for every finding, and for a window, which counts the findings
    /// its walk passes.
    pub(super) subject: Option<&'a Subject>,
    /// The `(path, position, id)` a section resumes after; `None` starts at
    /// its first finding. A [`ValidateStatement::DocumentTail`] names it, and
    /// reads the path's findings after the position and id.
    pub(crate) after: Option<(&'a str, i64, i64)>,
    /// The conjunction's parts: a path part judges the finding's own path,
    /// and every other part the document row at it.
    pub(crate) filters: &'a [Filter],
    /// How a page or a batch reaches the documents its document parts keep,
    /// by a part's position among them, as the page settles it
    /// ([`crate::store::Snapshot::drive_page`]); `None` for a summary,
    /// which the documents every keeping part matched drive.
    pub(crate) driver: Option<Driver>,
    /// The rows a page reads at most; a summary and a document's tail read
    /// them all.
    pub(crate) rows: usize,
    /// The last path a walked page or merged page may read, every finding at
    /// it included: the path the walk's window ends at
    /// ([`crate::read::Paged::window`]), or `None` where it reads to its end.
    pub(crate) until: Option<&'a str>,
    /// Where a [`ValidateStatement::KindPage`] or a
    /// [`ValidateStatement::RulePage`] names where a walk's window ends
    /// rather than reads a page: the findings it passes before the one whose
    /// path it hands back — the window's length less one — narrowed by the
    /// path parts alone, handing back that path and reaching no other row.
    /// `None` for a page, a summary, a merged read and a document's tail.
    pub(crate) window: Option<usize>,
}

impl Findings<'_> {
    /// The table an arm of `kinds` under `drive` seeks.
    ///
    /// With more than one kind, a cell seek for every (document, kind) pair
    /// repeats the same path lookup even for kinds with no findings. So a
    /// verdict the matched documents drive seeks each path once, and so does a
    /// tally that reads each finding's row for what it is about. A single kind
    /// keeps its covering seek, and so does a tally that reads no row.
    fn seeked(&self, drive: Drive, kinds: &[&str]) -> Seeked {
        let reads_rows = match self.statement {
            ValidateStatement::Verdict => true,
            ValidateStatement::Summary | ValidateStatement::RuleSummary => self.subject.is_some(),
            _ => false,
        };
        if reads_rows && matches!(drive, Drive::Matched(_)) && kinds.len() > 1 {
            Seeked::BY_PATH
        } else {
            Seeked::of(self.ruled())
        }
    }

    /// Whether the statement reads the rule's own rows rather than the
    /// findings'.
    fn ruled(&self) -> bool {
        match self.statement {
            ValidateStatement::KindPage | ValidateStatement::Summary => {
                assert!(
                    self.rule.is_none(),
                    "a statement over every rule names none"
                );
                false
            }
            ValidateStatement::RulePage | ValidateStatement::RuleSummary => {
                assert!(self.rule.is_some(), "a rule's statement names its rule");
                true
            }
            ValidateStatement::MergedPage
            | ValidateStatement::DocumentTail
            | ValidateStatement::Verdict => self.rule.is_some(),
            ValidateStatement::RuleSets => {
                unreachable!("the rule sets are read by `compose_rule_sets`")
            }
        }
    }
}

/// The columns a merged read's arms add after a finding row's, each arm
/// spelling the keys its own table orders the findings by. A compound
/// statement orders by its result columns alone, and a rule's arm orders by
/// its rule rows' path, position and finding, which no column of the finding
/// itself states.
const MERGE_PATH: &str = "order_path";
const MERGE_POSITION: &str = "order_position";
const MERGE_ID: &str = "order_id";

/// The link a merged read's arms add last, including its frontmatter field
/// ([`FINDING_LINK_COLUMNS`]). The
/// finding reaches its link as every read of a finding's link does — its
/// holder by path, then the holder's link by the finding's ordinal — through
/// the unique `documents_path` and `links_document_ordinal` indexes, so each
/// finding costs two seeks and the arm's order, which the joins sit behind,
/// is untouched.
const MERGE_LINK_JOINS: &str = "\n                     LEFT JOIN documents AS dl ON dl.path = f.path\n                     LEFT JOIN links AS lk ON lk.document = dl.id AND lk.ordinal = f.ordinal";

/// The table one arm seeks, the alias it takes, and the column that holds the
/// finding's id there.
struct Seeked {
    table: &'static str,
    alias: &'static str,
    id: &'static str,
}

impl Seeked {
    fn of(ruled: bool) -> Self {
        if ruled {
            Seeked {
                table: "finding_rules",
                alias: "fr",
                id: "fr.finding",
            }
        } else {
            Seeked {
                table: "findings",
                alias: "f",
                id: "f.id",
            }
        }
    }

    /// The findings at each matched document's path, sought by that path
    /// alone, once for every kind read.
    const BY_PATH: Seeked = Seeked {
        table: "findings",
        alias: "vf",
        id: "vf.id",
    };

    fn by_path(&self) -> bool {
        self.alias == Self::BY_PATH.alias
    }

    fn column(&self, name: &str) -> String {
        format!("{}.{name}", self.alias)
    }
}

/// The conjunction's parts, sorted by what they judge.
struct Narrowed<'a> {
    /// The path parts' patterns, which judge the finding's own path.
    parts: Vec<&'a PathPart>,
    /// The parts that judge the document row at the finding's path.
    documents: Vec<&'a Filter>,
    /// Whether some document part keeps what it seeks, so the matched
    /// documents drive the statement.
    driven: bool,
    /// How a page or a batch reaches the documents `documents` keep, as the
    /// page settles it; `None` on a summary.
    driver: Option<Driver>,
}

impl<'a> Narrowed<'a> {
    fn of(filters: &'a [Filter], driver: Option<Driver>) -> Self {
        let (paths, documents): (Vec<&Filter>, Vec<&Filter>) = filters
            .iter()
            .partition(|filter| filter.path_part().is_some());
        Narrowed {
            parts: paths
                .iter()
                .filter_map(|filter| filter.path_part())
                .collect(),
            driven: documents.iter().any(|filter| !filter.shape().excludes()),
            driver,
            documents,
        }
    }

    /// How `statement` reaches the findings it reads.
    fn drive(&self, statement: ValidateStatement) -> Drive {
        let paged = matches!(
            statement,
            ValidateStatement::KindPage
                | ValidateStatement::RulePage
                | ValidateStatement::MergedPage
        );
        match (statement, self.driven, self.driver) {
            // A tail reads only one document. A verdict selects its drives
            // separately because it can switch within the statement.
            (ValidateStatement::DocumentTail | ValidateStatement::Verdict, _, _)
            | (_, false, _) => Drive::Tested,
            (_, true, Some(Driver::Ordered(at) | Driver::Tried { at, .. })) if paged => {
                Drive::Ordered(at)
            }
            (_, true, Some(Driver::Matched(at))) if paged => Drive::Matched(Some(at)),
            (_, true, Some(Driver::Walked)) if paged => Drive::Tested,
            (_, true, _) => Drive::Matched(None),
        }
    }
}

/// How a statement reaches the findings it reads.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drive {
    /// Seeks the findings in the answer's path order and tests the document
    /// row at each one's path against every document part.
    Tested,
    /// The verdict's error-cell seek with path parts alone, yielding paths
    /// whose documents can then be tested within the bounded prefix. An error
    /// about another subject than the one selected yields the empty path,
    /// where no document stands, so the prefix stays bounded by the errors it
    /// passes and not by those it keeps.
    ErrorCandidates,
    /// The document part at this position among the parts drives it from its
    /// source, in the answer's path order from the statement's place on; each
    /// document reaches its findings by one seek at its path, and the row is
    /// tested against every other document part.
    Ordered(usize),
    /// The documents the document part at this position matched drive it,
    /// each reaching its findings by one seek at its path, and those are
    /// sorted; every other part tests the driving document's row. `None`
    /// on a summary, whose parts all name the documents they matched, which
    /// SQLite drives from one of.
    Matched(Option<usize>),
}

/// One validate statement and its parameters, in the numbering the text
/// states.
///
/// **A statement is its arms, ordered and bounded.** [`compose_arm`] writes one
/// arm — one kind's findings, or every kind a summary tallies — and this adds
/// what the statement does with them: a page orders one arm and bounds it, a
/// summary groups one, and a merged read no part drives joins an arm per kind
/// with `UNION ALL` and orders and bounds the join, where one a part drives
/// orders one arm over every kind. So a kind's page and the arm it contributes
/// to a merge are one text, written once.
pub(crate) fn compose_findings(findings: &Findings<'_>) -> (String, Vec<Value>) {
    let mut binder = Binder::default();
    let narrowed = Narrowed::of(findings.filters, findings.driver);
    let drive = narrowed.drive(findings.statement);
    let seeked = Seeked::of(findings.ruled());
    let limit = |binder: &mut Binder| {
        let limit = binder.bind(Value::Integer(
            i64::try_from(findings.rows).expect("a page's row count fits i64"),
        ));
        match findings.window {
            None => limit,
            Some(offset) => format!(
                "{limit} OFFSET {}",
                binder.bind(Value::Integer(
                    i64::try_from(offset).expect("a window's length fits i64")
                ))
            ),
        }
    };
    let text = match findings.statement {
        ValidateStatement::KindPage | ValidateStatement::RulePage => {
            let arm = compose_arm(findings, &narrowed, drive, findings.kinds, &mut binder);
            let ordered = format!(
                "{}, {}, {}",
                ordering(drive, &seeked.column("path")),
                seeked.column("position"),
                seeked.id
            );
            let limit = limit(&mut binder);
            format!(
                "{arm}\n                     ORDER BY {ordered}\n                     LIMIT {limit}"
            )
        }
        ValidateStatement::MergedPage if matches!(drive, Drive::Ordered(_) | Drive::Matched(_)) => {
            // The part's documents are read once and each seeks every kind
            // read at its path. A source hands them back in path order, so
            // the one arm is already in the merge's order, and only the
            // findings of one document are ordered among themselves; matched
            // documents' findings are sorted, once rather than once per kind.
            assert!(!findings.kinds.is_empty(), "a merged read reads a kind");
            let arm = compose_arm(findings, &narrowed, drive, findings.kinds, &mut binder);
            let ordered = ordering(drive, MERGE_PATH);
            let limit = limit(&mut binder);
            format!(
                "{arm}\n                     ORDER BY {ordered}, {MERGE_POSITION}, {MERGE_ID}\n                     LIMIT {limit}"
            )
        }
        ValidateStatement::MergedPage | ValidateStatement::DocumentTail => {
            assert!(!findings.kinds.is_empty(), "a merged read reads a kind");
            let arms: Vec<String> = findings
                .kinds
                .iter()
                .map(|kind| {
                    compose_arm(
                        findings,
                        &narrowed,
                        drive,
                        std::slice::from_ref(kind),
                        &mut binder,
                    )
                })
                .collect();
            let arms = arms.join("\n                     UNION ALL\n                     ");
            if findings.statement == ValidateStatement::MergedPage {
                let ordered = answer_ordering(MERGE_PATH, "");
                let limit = limit(&mut binder);
                format!(
                    "{arms}\n                     ORDER BY {ordered}, {MERGE_POSITION}, {MERGE_ID}\n                     LIMIT {limit}"
                )
            } else {
                // Every finding of a tail stands at the one path, so the
                // arms are ordered by the keys that remain. Ordering by the
                // path as well would sort: the index holds the path's
                // equalities constant, and SQLite does not take the terms
                // naming it as satisfied.
                format!("{arms}\n                     ORDER BY {MERGE_POSITION}, {MERGE_ID}")
            }
        }
        ValidateStatement::Summary | ValidateStatement::RuleSummary => {
            let arm = compose_arm(findings, &narrowed, drive, findings.kinds, &mut binder);
            let seeked = findings.seeked(drive, findings.kinds);
            let (kind, severity) = (seeked.column("kind"), seeked.column("severity"));
            format!(
                "{arm}\n                     GROUP BY {kind}, {severity}\n                     ORDER BY {kind}, {severity}"
            )
        }
        ValidateStatement::Verdict => compose_verdict(findings, &narrowed, &mut binder),
        ValidateStatement::RuleSets => {
            unreachable!("the rule sets are read by `compose_rule_sets`")
        }
    };
    (text, binder.into_values())
}

/// The terms ordering a page's findings by their path in the answer order:
/// the driving source's own columns where an ordered part drives it, which
/// hand the documents back in that order, and `column`'s otherwise.
fn ordering(drive: Drive, column: &str) -> String {
    match drive {
        Drive::Ordered(_) => "dv.folded, dv.path".to_string(),
        Drive::Tested | Drive::Matched(_) => answer_ordering(column, ""),
        Drive::ErrorCandidates => unreachable!("a verdict does not order its candidates"),
    }
}

/// With a keeping document part, try a few errors before investing in its
/// matched set. `EXISTS` stops the compound at the first accepted path. If
/// the prefix misses, the offset seek checks for any untested candidate and
/// `CASE` runs the document drive only when there is one.
fn compose_verdict(
    findings: &Findings<'_>,
    narrowed: &Narrowed<'_>,
    binder: &mut Binder,
) -> String {
    const ERROR_PREFIX: usize = 16;
    let arm =
        |drive, binder: &mut Binder| compose_arm(findings, narrowed, drive, findings.kinds, binder);
    if !narrowed.driven {
        return format!("SELECT EXISTS ({})", arm(Drive::Tested, binder));
    }

    let candidates = arm(Drive::ErrorCandidates, binder);
    let tested = matching_document_at("candidate.path", &narrowed.documents, binder);
    let matched = arm(Drive::Matched(None), binder);
    format!(
        "SELECT EXISTS (
            SELECT 1 FROM ({candidates} LIMIT {ERROR_PREFIX}) AS candidate
            WHERE {tested}
            UNION ALL
            SELECT 1 WHERE CASE WHEN ({candidates} LIMIT 1 OFFSET {ERROR_PREFIX}) IS NOT NULL
                                THEN ({matched} LIMIT 1) END)"
    )
}

/// One arm of a statement: a `SELECT` of `kinds` — the one kind of a page's
/// section and of each arm of a merge, and every kind a summary tallies —
/// under the fingerprint, the rule, the severity and the place the
/// statement reads from, with its parameters numbered in `binder`.
///
/// **A path part judges the finding's own path**, so it reaches a finding
/// standing where no document row does. Its glob matches under the root's fold,
/// as every path part's does, and its range is the answer order's
/// ([`answer_range`]) on every root, because a section's findings stand in the
/// answer's path order and the index that holds that order compares paths under
/// `NOCASE`. Every path part's range, and on a page the position a section
/// resumes after, fold into one lower bound on `(path COLLATE NOCASE, path,
/// position, id)` and one upper bound on `path COLLATE NOCASE` — the greatest lower and
/// the least upper — so a section seeks its kind's findings exactly past the
/// tightest place whichever the request named ([`AnswerSeek`]), sorts nothing,
/// and costs the findings its page reads. Where the root tells spellings apart,
/// the folded range also reaches the findings at paths that spell the glob's
/// prefix in another case, which the glob then rejects.
///
/// **A document's tail pins the path instead**, by the folded and the
/// bytewise equality together, which is what lets the seek run down an index
/// holding the answer's path order, and resumes after a position and an id.
///
/// **What a finding is about is tested at the finding's own row**
/// ([`Subject`]), so a statement selecting by it reads each row its seek
/// reaches, a tally's and a verdict's included.
///
/// **Every other part judges the document row at the finding's path**, which
/// a finding standing where no document row does never satisfies. Where some
/// such part keeps what it seeks, the matched documents drive the statement:
/// `CROSS JOIN` keeps them the outer loop, and each one's findings are one
/// seek at its path. **On a page that names no severity, field or link, a part that keeps
/// its documents in the answer's path order drives it from the page's place**
/// ([`Filter::source`]):
/// its documents are read from the lower bound on, inclusive, since the
/// document a page resumes inside may hold findings past its position, and
/// below the upper bound, so a continuation reads the documents from where it
/// resumes until its page is full and sorts only one document's findings
/// among themselves. A merged page a part drives, from its source or from what
/// it matched, reads every kind at each document in one arm. Every other
/// document part tests the driving document's row, one seek at its key. Where no such part does, a part keeping few enough documents
/// drives the statement from the documents it matched, and on a summary the
/// documents every keeping part matched do, so it costs what they matched and
/// sorts that. Where none drives — every part excludes, the page walks a
/// window of its findings before it asks a part what it keeps, every part
/// keeps more than the ceiling, or the statement is a document's tail — the
/// statement seeks its kind as an unnarrowed one does and tests each
/// finding's document row, one seek of `documents_path` at its path and one
/// per part at the document's key; the path a window ends at, where one
/// bounds the walk, bounds the seek above on the same row value as its place
/// does below, every finding at that path included.
fn compose_arm(
    findings: &Findings<'_>,
    narrowed: &Narrowed<'_>,
    drive: Drive,
    kinds: &[&str],
    binder: &mut Binder,
) -> String {
    let statement = findings.statement;
    let Narrowed {
        parts, documents, ..
    } = narrowed;
    let rows = matches!(
        statement,
        ValidateStatement::KindPage
            | ValidateStatement::RulePage
            | ValidateStatement::MergedPage
            | ValidateStatement::DocumentTail
    );
    let ruled = findings.ruled();
    // A window names the path its last finding stands at, which the seeked
    // rows carry themselves, a rule's as a finding's.
    let window = findings.window.is_some();
    assert!(
        !window
            || matches!(
                statement,
                ValidateStatement::KindPage | ValidateStatement::RulePage
            ),
        "a window is read off one kind's or one rule's page"
    );
    let seeked = findings.seeked(drive, kinds);
    let by_path = seeked.by_path();
    let (table, seek, id) = (seeked.table, seeked.alias, seeked.id);
    let column = |name: &str| seeked.column(name);

    let mut conditions = vec![format!(
        "{} = {}",
        column("vault_schema_fingerprint"),
        binder.bind(Value::Text(findings.fingerprint.to_string()))
    )];
    if let Some(rule) = findings.rule {
        let rule = binder.bind(Value::Text(rule.to_string()));
        conditions.push(if by_path {
            format!("EXISTS (SELECT 1 FROM finding_rules AS vr WHERE vr.finding = {id} AND vr.rule = {rule})")
        } else {
            format!("{} = {rule}", column("rule"))
        });
    }
    match (rows, kinds) {
        (true, [kind]) => conditions.push(format!(
            "{} = {}",
            column("kind"),
            binder.bind(Value::Text((*kind).to_string()))
        )),
        (true, kinds)
            if statement == ValidateStatement::MergedPage
                && matches!(drive, Drive::Ordered(_) | Drive::Matched(_)) =>
        {
            conditions.push(format!("{} IN ({})", column("kind"), listed(binder, kinds)))
        }
        (true, _) => unreachable!("a page section reads one kind"),
        (false, kinds) => {
            conditions.push(format!("{} IN ({})", column("kind"), listed(binder, kinds)))
        }
    }
    // A summary names every severity it admits, so each `(kind, severity)`
    // cell is a seek of its own and a path part's range bounds each; a page
    // names them where it narrows by one.
    let every_severity: Vec<&str> = Severity::ALL.iter().map(Severity::as_str).collect();
    let severities = match (rows, &findings.severity) {
        (_, Some(severity)) => Some(std::slice::from_ref(severity)),
        (false, None) => Some(every_severity.as_slice()),
        (true, None) => None,
    };
    if let Some(severities) = severities {
        conditions.push(format!(
            "{} IN ({})",
            column("severity"),
            listed(binder, severities)
        ));
    }

    // The greatest lower bound and the least upper bound of the path parts'
    // ranges in the answer order, and on a page, the section's position. A
    // lower bound is a place in the answer order — the folded path, the path,
    // a position among the path's findings, then an id — and a text orders
    // below the empty blob a range with no upper bound is bounded by. Each
    // bound picked is one some part's own range states, so the range holds
    // every path all the parts admit; a part's range opens at the least place
    // its folded prefix begins, before every path folding to it whatever its
    // bytes, which the empty path, the document's position and id 0 name.
    let mut lower: (String, String, i64, i64) = match findings.after {
        Some((path, position, id)) => {
            let (folded, path) = answer_place(path);
            (folded, path, position, id)
        }
        None => (String::new(), String::new(), DOCUMENT_POSITION, 0),
    };
    let mut upper: Option<Value> = None;
    for part in parts {
        let (from, to) = answer_range(&part.pattern);
        let opening = (from, String::new(), DOCUMENT_POSITION, 0);
        if opening > lower {
            lower = opening;
        }
        upper = Some(match (upper, to) {
            (Some(Value::Text(held)), Value::Text(to)) => Value::Text(held.min(to)),
            (Some(Value::Text(held)), _) => Value::Text(held),
            (_, to) => to,
        });
    }
    let path_column = column("path");
    let position_column = column("position");
    // Where matched documents drive the statement, each one's findings are
    // sought at its path by equality on both path columns, which leaves the
    // position and the range no column to seek, so they test what that seek
    // reaches.
    let (folded, path, position, after_id) = lower;
    // An ordered part's source reads its documents from the lower bound's
    // path, inclusive, to the upper bound.
    let reach = Reach {
        descending: false,
        from: (Value::Text(folded.clone()), Value::Text(path.clone())),
        inclusive: true,
        until: upper.clone(),
        documents: narrowed
            .driver
            .and_then(Driver::source)
            .and_then(|(_, tried)| tried),
    };
    if statement == ValidateStatement::DocumentTail {
        // The tail is the one path's findings after a position and an id, so
        // the path parts' lower bounds hold already: the path was admitted
        // by the reading that named it.
        let (path, position, after_id) = findings
            .after
            .expect("a document's tail names the place it resumes after");
        let (folded, path) = answer_place(path);
        let (folded, path, position, after_id) = (
            binder.bind(Value::Text(folded)),
            binder.bind(Value::Text(path)),
            binder.bind(Value::Integer(position)),
            binder.bind(Value::Integer(after_id)),
        );
        conditions.push(format!("{path_column} = {folded} COLLATE NOCASE"));
        conditions.push(format!("{path_column} = {path}"));
        conditions.push(format!(
            "({position_column}, {id}) > ({position}, {after_id} COLLATE BINARY)"
        ));
    } else if rows {
        // The position and the range's lower bound are one place in the
        // answer order, which the kind's index is sought past.
        let (folded, path, position, after_id) = (
            binder.bind(Value::Text(folded)),
            binder.bind(Value::Text(path)),
            binder.bind(Value::Integer(position)),
            binder.bind(Value::Integer(after_id)),
        );
        // Where a source drives the statement, each document's findings are
        // sought at its path, so the place only tests what that seek reaches.
        let seek_reach = if matches!(drive, Drive::Ordered(_)) {
            "+"
        } else {
            ""
        };
        conditions.push(
            AnswerSeek {
                reach: seek_reach,
                comparison: ">",
                lead: None,
                path: &path_column,
                folded: &folded,
                bytewise: &path,
                trail: Some(Term {
                    column: &position_column,
                    bound: &position,
                }),
                id: Some(Term {
                    column: id,
                    bound: &after_id,
                }),
            }
            .spelled(),
        );
        // A window ends at a path, the earliest its arms' own windows end
        // at, and the walk reads every finding at it: the bound names the
        // path alone, on the same row value the place is sought past.
        if let Some(until) = findings.until {
            let (folded, path) = answer_place(until);
            let (folded, path) = (
                binder.bind(Value::Text(folded)),
                binder.bind(Value::Text(path)),
            );
            conditions.push(
                AnswerSeek {
                    reach: seek_reach,
                    comparison: "<=",
                    lead: None,
                    path: &path_column,
                    folded: &folded,
                    bytewise: &path,
                    trail: None,
                    id: None,
                }
                .spelled(),
            );
        }
    } else if !parts.is_empty() {
        conditions.push(format!(
            "{path_column} >= {} COLLATE NOCASE",
            binder.bind(Value::Text(folded))
        ));
    }
    if let Some(upper) = upper {
        conditions.push(format!(
            "{path_column} < {} COLLATE NOCASE",
            binder.bind(upper)
        ));
    }
    for part in parts {
        conditions.push(part.glob_test(&path_column, binder));
    }

    // What a finding is about stands on its own row and in no index, so a
    // statement selecting by it reads that row, a rule's by way of the rule's.
    let about = findings.subject.map(|subject| {
        assert!(!window, "a window counts the findings its walk passes");
        subject.test(if by_path { seek } else { "f" }, binder)
    });
    if let Some(about) = &about
        && drive != Drive::ErrorCandidates
    {
        conditions.push(about.clone());
    }

    // A rule's page reaches each finding it pages from the rule's row, by the
    // finding's row id; its tally and a walk's window read the rule's rows
    // alone, unless the tally selects by what a finding is about.
    let reached = if ruled && !by_path && (rows && !window || about.is_some()) {
        "\n                     CROSS JOIN findings AS f ON f.id = fr.finding"
    } else {
        ""
    };
    let from = if let Drive::Ordered(at) = drive {
        let source = documents[at]
            .source(&reach, binder)
            .expect("a part that keeps its documents in path order has a source");
        for (other, filter) in documents.iter().enumerate() {
            if other != at {
                conditions.push(filter.test("dv.id", binder));
            }
        }
        // The path compared folded as well as bytewise, as a matched
        // document's is: the folded equality is what a seek at the document's
        // path runs down an index holding the answer's path order by.
        format!(
            "FROM ({source}) AS dv
                     CROSS JOIN {table} AS {seek}
                         ON {path_column} = dv.path COLLATE NOCASE AND {path_column} = dv.path{reached}"
        )
    } else if let Drive::Matched(driving) = drive {
        conditions.extend(
            documents
                .iter()
                .enumerate()
                .map(|(at, filter)| match driving {
                    Some(driving) if driving != at => filter.test_on_document("dv", binder),
                    _ => filter.spell("dv.id", binder),
                })
                .collect::<Vec<String>>(),
        );
        // The path compared folded as well as bytewise: the folded equality
        // is implied by the bytewise one, and it is what lets a seek at a
        // matched document's path run down an index holding the answer's
        // path order, so a summary's cell stays covered at each document. The
        // bytewise equality matches a finding to the document at its exact
        // path.
        if by_path {
            format!(
                "FROM documents AS dv
                     CROSS JOIN {table} AS {seek} INDEXED BY findings_path
                         ON {path_column} = dv.path"
            )
        } else {
            format!(
                "FROM documents AS dv
                     CROSS JOIN {table} AS {seek}
                         ON {path_column} = dv.path COLLATE NOCASE AND {path_column} = dv.path{reached}"
            )
        }
    } else {
        if drive == Drive::Tested && !documents.is_empty() {
            conditions.push(matching_document_at(&path_column, documents, binder));
        }
        format!("FROM {table} AS {seek}{reached}")
    };
    let from = match statement {
        ValidateStatement::MergedPage | ValidateStatement::DocumentTail => {
            format!("{from}{MERGE_LINK_JOINS}")
        }
        _ => from,
    };

    let conditions = conditions.join("\n                       AND ");
    let selected = match statement {
        ValidateStatement::KindPage | ValidateStatement::RulePage if window => path_column,
        ValidateStatement::KindPage | ValidateStatement::RulePage => {
            FINDING_ROW_COLUMNS.to_string()
        }
        ValidateStatement::MergedPage | ValidateStatement::DocumentTail => format!(
            "{FINDING_ROW_COLUMNS}, {path_column} AS {MERGE_PATH}, \
             {position_column} AS {MERGE_POSITION}, {id} AS {MERGE_ID}, {FINDING_LINK_COLUMNS}"
        ),
        ValidateStatement::Summary | ValidateStatement::RuleSummary => {
            format!("{}, {}, COUNT(*)", column("kind"), column("severity"))
        }
        ValidateStatement::Verdict if drive == Drive::ErrorCandidates => match about {
            Some(about) => format!("CASE WHEN {about} THEN {path_column} ELSE '' END AS path"),
            None => path_column,
        },
        ValidateStatement::Verdict => "1".to_string(),
        ValidateStatement::RuleSets => {
            unreachable!("the rule sets are read by `compose_rule_sets`")
        }
    };
    format!(
        "SELECT {selected} {from}
                     WHERE {conditions}"
    )
}

/// A finding subject satisfies document parts only if a matching document
/// stands at its exact path.
fn matching_document_at(path: &str, documents: &[&Filter], binder: &mut Binder) -> String {
    let tested: Vec<String> = std::iter::once(format!("dv.path = {path}"))
        .chain(
            documents
                .iter()
                .map(|filter| filter.test_on_document("dv", binder)),
        )
        .collect();
    format!(
        "EXISTS (SELECT 1 FROM documents AS dv
                     WHERE {})",
        tested.join("\n                       AND ")
    )
}

/// The statement reading the rules of each rule set `ids` names: one seek of
/// `rule_sets`' row id per set, in the order of its identity, the names of
/// each walked out of its spelling in order ([`crate::rule_set`]).
pub(crate) fn compose_rule_sets(ids: &[i64]) -> (String, Vec<Value>) {
    let mut binder = Binder::default();
    let listed: Vec<String> = ids
        .iter()
        .map(|id| binder.bind(Value::Integer(*id)))
        .collect();
    (
        format!(
            "SELECT rs.id, {} FROM rule_sets AS rs
                     LEFT JOIN json_each(rs.rules) AS j
                     WHERE rs.id IN ({})
                     ORDER BY rs.id",
            crate::rule_set::walked_columns("rs", "j"),
            listed.join(", ")
        ),
        binder.into_values(),
    )
}

/// One placeholder per value, bound in order, as an `IN` list's members.
fn listed(binder: &mut Binder, values: &[&str]) -> String {
    values
        .iter()
        .map(|value| binder.bind(Value::Text((*value).to_string())))
        .collect::<Vec<String>>()
        .join(", ")
}
