//! A page a smaller part drives beside an ordered one, judged against the
//! page the ordered part's source drives over a generated space of filters
//! and vaults, and both against what the vault was written to hold.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_testkit::scratch::Scratch;
use norn_wire::{
    ApplyMode, CountParams, Cursor, Direction, FindParams, FindingKind, Predicate, RepairParams,
    ResolutionTarget, Severity, Sort, SortKey, ValidateParams, VaultAddress, VaultName,
};

use crate::{
    Change, ContentModel, DerivationVersion, DocumentFacts, DocumentPath, FindStatement,
    FindingFacts, FrontmatterValue, IncrementProvenance, LinkFact, LinkFamily, ReadStatement,
    RepairSelection, Snapshot, SnapshotReader, Store, StoredPathOrder, TagFact, TagSource,
    Validation,
};

thread_local! {
    /// Whether a page an ordered part can drive is driven from its source
    /// whatever stands beside it, so a test compares the two drives.
    pub(super) static ORDERED_ALONE: Cell<bool> = const { Cell::new(false) };
}

/// `read` with every ordered part driving from its source.
fn ordered_alone<T>(read: impl FnOnce() -> T) -> T {
    ORDERED_ALONE.set(true);
    let answer = read();
    ORDERED_ALONE.set(false);
    answer
}

const SCHEMA: &str = "beside";
/// The day the generated notes a day part keeps are dated.
const DAY: &str = "2026-12-21";

/// A fixed sequence: every run generates the same space.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }

    fn one_in(&mut self, chance: usize) -> bool {
        self.below(chance) == 0
    }
}

/// One generated note, in the terms the oracle judges.
struct Note {
    path: String,
    status: Option<&'static str>,
    tagged: bool,
    /// The dates `day` lists.
    days: Vec<&'static str>,
    links: bool,
    warnings: usize,
    unreadable: bool,
}

/// Where the notes a selective part keeps stand in a vault.
#[derive(Clone, Copy, Debug)]
enum Stand {
    Spread,
    First,
    Last,
}

struct Vault {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
    /// In the answer's path order.
    notes: Vec<Note>,
}

impl Vault {
    /// `size` notes, about one in `rare` of them dated on [`DAY`] and linking
    /// to the target, standing as `stand` says.
    fn new(draw: &mut Draw, size: usize, rare: usize, stand: Stand) -> Self {
        let kept = (size / rare).max(1);
        let mut notes: Vec<Note> = (0..size)
            .map(|at| {
                let chosen = match stand {
                    Stand::Spread => at % rare == 0,
                    Stand::First => at < kept,
                    Stand::Last => at + kept >= size,
                };
                // Paths that differ in case alone meet the order's tie-break.
                let folder = ["a", "A", "b"][at % 3];
                let mut days = vec![["2025-01-01", "2030-06-01"][draw.below(2)]];
                if chosen {
                    // A list's second date, so one note holds several rows.
                    days.push(DAY);
                    if draw.one_in(2) {
                        days.push("2026-12-21T09:30:00");
                    }
                }
                Note {
                    path: format!("{folder}/{:04}.md", at / 3),
                    status: [Some("draft"), Some("done"), None][draw.below(3)],
                    tagged: draw.one_in(3),
                    days,
                    links: chosen != draw.one_in(20),
                    warnings: draw.below(3),
                    unreadable: draw.one_in(4),
                }
            })
            .collect();
        let scratch = Scratch::new("norn-store-drive-beside");
        let mut store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .expect("opening a store");
        let mut request = store.begin_request();
        request
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning a schema");
        let target = DocumentFacts::new(path("target.md"), "target", "the target\n", 11);
        let documents = notes.iter().map(facts).chain([target]);
        request
            .apply_increment(
                IncrementProvenance::Derived,
                documents.map(Change::Upsert).collect::<Vec<_>>(),
                &[],
                &declared(),
            )
            .expect("writing the notes");
        for note in &notes {
            for _ in 0..note.warnings {
                request
                    .record_finding(&finding(&note.path, FindingKind::UndeclaredTag))
                    .expect("recording a warning");
            }
            if note.unreadable {
                request
                    .record_finding(&finding(&note.path, FindingKind::FrontmatterUnreadable))
                    .expect("recording an error");
            }
        }
        drop(request);
        let reader = store.open_reader().reader.expect("a read handle");
        notes.sort_by_key(|note| (note.path.to_ascii_lowercase(), note.path.clone()));
        Vault {
            _scratch: scratch,
            _store: store,
            reader: Arc::new(reader),
            notes,
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("an idle handle")
            .establish()
            .expect("a snapshot")
    }

    /// Every page of a find, `limit` at a time, each page's rows apart, so two
    /// drains agree on where each page ends as well as on what it holds.
    fn found(&self, parts: &[Predicate], direction: Direction, limit: u32) -> Vec<Vec<String>> {
        let mut request = FindParams::new(address())
            .with_predicates(parts.to_vec())
            .with_sort(Sort::new(SortKey::path(), direction))
            .with_limit(limit);
        let mut pages = Vec::new();
        loop {
            let page = self.snapshot().find(&request, &declared()).expect("a find");
            pages.push(page.rows.iter().map(|row| row.path.to_string()).collect());
            match page.next {
                Some(next) => request = request.with_after(next),
                None => return pages,
            }
        }
    }

    /// Every page of a validate of every kind, each finding by its path, kind
    /// and id.
    fn validated(
        &self,
        parts: &[Predicate],
        limit: u32,
    ) -> Vec<Vec<(String, FindingKind, String)>> {
        let mut request = ValidateParams::new(address())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let mut pages = Vec::new();
        loop {
            let answer = self
                .snapshot()
                .validate(&request, &declared())
                .expect("a validate")
                .answer;
            let Validation::Findings { rows, next, .. } = answer else {
                panic!("a page answered a summary");
            };
            pages.push(rows.iter().map(named).collect());
            match next {
                Some(next) => request = request.with_after(next),
                None => return pages,
            }
        }
    }

    /// Every batch of a repair of both kinds.
    fn repaired(&self, parts: &[Predicate], limit: u32) -> Vec<Vec<(String, FindingKind, String)>> {
        let mut after: Option<Cursor> = None;
        let mut batches = Vec::new();
        loop {
            let mut request = RepairParams::new(address(), ApplyMode::Preview)
                .with_kinds([
                    FindingKind::UndeclaredTag,
                    FindingKind::FrontmatterUnreadable,
                ])
                .with_predicates(parts.to_vec())
                .with_limit(limit);
            if let Some(cursor) = after.take() {
                request = request.with_after(cursor);
            }
            let batch = self
                .snapshot()
                .repair_batch(&RepairSelection::from(&request), &declared())
                .expect("a batch");
            batches.push(batch.rows.iter().map(named).collect());
            match batch.next {
                Some(next) => after = Some(next),
                None => return batches,
            }
        }
    }

    fn counted(&self, parts: &[Predicate]) -> u64 {
        self.snapshot()
            .count(
                &CountParams::new(address()).with_predicates(parts.to_vec()),
                &declared(),
            )
            .expect("a count")
            .tallies
            .iter()
            .map(|tally| tally.count)
            .sum()
    }

    /// Which way a first page of `parts` was driven.
    fn drove(&self, parts: &[Predicate], direction: Direction, limit: u32) -> Drove {
        let plans = self
            .snapshot()
            .find_plans(
                &FindParams::new(address())
                    .with_predicates(parts.to_vec())
                    .with_sort(Sort::new(SortKey::path(), direction))
                    .with_limit(limit),
                &declared(),
            )
            .expect("the plans of a find");
        let ran = |statement| {
            plans
                .iter()
                .any(|plan| plan.statement == ReadStatement::Find(statement))
        };
        if !ran(FindStatement::PartCount) {
            return Drove::Uncounted;
        }
        if !ran(FindStatement::PartCeiling) {
            // No count within the ceiling to weigh the ordered part against.
            return Drove::PastTheCeiling;
        }
        if plans.iter().any(|plan| plan.plan.sql.contains("(+d.path")) {
            Drove::TheSmaller
        } else {
            Drove::TheOrderedSmaller
        }
    }
}

/// What a page beside an ordered part came to.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Drove {
    Uncounted,
    PastTheCeiling,
    TheOrderedSmaller,
    TheSmaller,
}

fn named(row: &norn_wire::FindingRow) -> (String, FindingKind, String) {
    (row.path.to_string(), row.kind, format!("{:?}", row.id))
}

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).expect("a path")
}

fn address() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
}

fn finding(at: &str, kind: FindingKind) -> FindingFacts {
    let severity = match kind {
        FindingKind::UndeclaredTag => Severity::Warning,
        _ => Severity::Error,
    };
    FindingFacts {
        kind,
        severity,
        path: path(at),
        class_keys: BTreeSet::new(),
        path_keys: BTreeSet::new(),
        target: None,
        span: None,
        ordinal: None,
        candidates: Vec::new(),
        candidates_total: 0,
        message: "a finding".to_string(),
        detail: None,
        rules: BTreeSet::new(),
        value: None,
    }
}

/// The note as the store takes it.
fn facts(note: &Note) -> DocumentFacts {
    let text = |text: &str| FrontmatterValue::String(text.to_string());
    let mut fields = vec![(
        "day".to_string(),
        FrontmatterValue::Sequence(note.days.iter().map(|day| text(day)).collect()),
    )];
    if let Some(status) = note.status {
        fields.push(("status".to_string(), text(status)));
    }
    let mut facts = DocumentFacts::new(path(&note.path), note.path.clone(), "a body\n", 7)
        .with_frontmatter(Some(FrontmatterValue::Map(fields)), &declared());
    if note.tagged {
        facts.tags.push(TagFact {
            name: "t".to_string(),
            source: TagSource::Body,
            span: None,
        });
    }
    if note.links {
        facts.links.push(LinkFact {
            field: None,
            family: LinkFamily::Wikilink,
            embed: false,
            protocol: None,
            target: "target".to_string(),
            title: None,
            anchor: None,
            span: None,
        });
    }
    facts
}

/// A part beside the test the oracle keeps a note by.
type Judged = (Predicate, fn(&Note) -> bool);

/// Parts that keep the page's order.
fn ordered_parts() -> Vec<Judged> {
    vec![
        (Predicate::equal_to("status", "draft"), |note| {
            note.status == Some("draft")
        }),
        (Predicate::has("status"), |note| note.status.is_some()),
        (Predicate::tag("t"), |note| note.tagged),
        (Predicate::has_finding(FindingKind::UndeclaredTag), |note| {
            note.warnings > 0
        }),
        (Predicate::path("a/**"), |note| note.path.starts_with("a/")),
        (
            Predicate::in_any("status", ["draft".to_string(), "done".to_string()]),
            |note| note.status.is_some(),
        ),
        // One note, so the ordered part keeps the fewer.
        (Predicate::path("a/0000.md"), |note| {
            note.path == "a/0000.md"
        }),
    ]
}

/// Parts that keep none, few and many notes by the vault's draw, and one that
/// excludes.
fn other_parts() -> Vec<Judged> {
    let target = ResolutionTarget::new("target").expect("a target");
    vec![
        (
            Predicate::on("day", DAY.parse::<norn_wire::CalendarDay>().expect("a day")),
            |note| note.days.contains(&DAY),
        ),
        (Predicate::before("day", "2026"), |note| {
            note.days.iter().any(|day| *day < "2026")
        }),
        (Predicate::before("day", "2020"), |_| false),
        (Predicate::after("day", "2030"), |note| {
            note.days.iter().any(|day| *day > "2030")
        }),
        (Predicate::links_to(target), |note| note.links),
        (
            Predicate::in_any(
                "day",
                (0..17)
                    .map(|at| format!("none-{at}"))
                    .chain([DAY.to_string()]),
            ),
            |note| note.days.contains(&DAY),
        ),
        (Predicate::matches("body"), |_| true),
        (Predicate::not_equal_to("status", "done"), |note| {
            note.status != Some("done")
        }),
    ]
}

/// **A page answers alike whichever part drives it (NORN-752).** Over vaults
/// of several sizes whose rare notes are spread, first or last, each ordered
/// part beside one or two others, in either order: every page of a find each
/// way, of a validate of every kind and of a repair's batches holds the rows
/// the ordered part's own source hands back, page for page, and those are the
/// notes the vault was written to hold; and a count agrees. The space meets
/// every way a page can go: a part past the ceiling, an ordered part keeping
/// the fewer, and a smaller part driving.
#[test]
fn a_page_answers_alike_whichever_part_drives_it() {
    let mut draw = Draw(0x0752_2026_1221_0001);
    let mut met: BTreeMap<Drove, usize> = BTreeMap::new();
    for (size, rare, stand) in [
        (3, 2, Stand::Spread),
        (60, 10, Stand::First),
        (150, 4, Stand::Spread),
        (150, 31, Stand::Last),
        (240, 13, Stand::Spread),
    ] {
        let vault = Vault::new(&mut draw, size, rare, stand);
        for ordered in ordered_parts() {
            for other in other_parts() {
                let mut judged = vec![ordered.clone(), other];
                if draw.one_in(2) {
                    let others = other_parts();
                    judged.push(others[draw.below(others.len())].clone());
                }
                if draw.one_in(2) {
                    judged.reverse();
                }
                compare(&vault, &judged, &mut draw, &mut met);
            }
        }
    }
    eprintln!("the ways the pages went: {met:?}");
    for way in [
        Drove::Uncounted,
        Drove::PastTheCeiling,
        Drove::TheOrderedSmaller,
        Drove::TheSmaller,
    ] {
        assert!(
            met.get(&way).copied().unwrap_or(0) >= 10,
            "the space met {way:?} too rarely: {met:?}"
        );
    }
}

fn compare(vault: &Vault, judged: &[Judged], draw: &mut Draw, met: &mut BTreeMap<Drove, usize>) {
    let parts: Vec<Predicate> = judged.iter().map(|(part, _)| part.clone()).collect();
    let kept: Vec<&Note> = vault
        .notes
        .iter()
        .filter(|note| judged.iter().all(|(_, keeps)| keeps(note)))
        .collect();
    let limit = [1, 2, 7, 50][draw.below(4)];
    let direction = [Direction::Ascending, Direction::Descending][draw.below(2)];
    let context = || {
        format!(
            "{parts:?} {direction:?} by {limit} over {} notes",
            vault.notes.len()
        )
    };
    *met.entry(vault.drove(&parts, direction, limit))
        .or_default() += 1;

    let found = vault.found(&parts, direction, limit);
    assert_eq!(
        found,
        ordered_alone(|| vault.found(&parts, direction, limit)),
        "{}",
        context()
    );
    let mut expected: Vec<String> = kept.iter().map(|note| note.path.clone()).collect();
    if direction == Direction::Descending {
        expected.reverse();
    }
    assert_eq!(found.concat(), expected, "{}", context());
    assert_eq!(vault.counted(&parts), kept.len() as u64, "{}", context());

    let findings: usize = kept
        .iter()
        .map(|note| note.warnings + usize::from(note.unreadable))
        .sum();
    let validated = vault.validated(&parts, limit);
    assert_eq!(
        validated,
        ordered_alone(|| vault.validated(&parts, limit)),
        "a validate of {}",
        context()
    );
    assert_eq!(validated.concat().len(), findings, "{}", context());
    let repaired = vault.repaired(&parts, limit);
    assert_eq!(
        repaired,
        ordered_alone(|| vault.repaired(&parts, limit)),
        "a repair of {}",
        context()
    );
    assert_eq!(repaired.concat().len(), findings, "{}", context());
}
