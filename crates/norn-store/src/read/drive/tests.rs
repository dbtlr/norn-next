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
    /// whatever stands beside it, and no page takes a pass, so a test compares
    /// the two drives.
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
    /// The tags nested under `t`, each a number.
    nested: Vec<usize>,
    /// The tags nested under `rare`, on the notes a selective part keeps.
    rare: Vec<usize>,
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
                    nested: (0..draw.below(3)).map(|_| draw.below(3)).collect(),
                    rare: if chosen {
                        vec![draw.below(3), draw.below(3)]
                    } else {
                        Vec::new()
                    },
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
        if ran(FindStatement::PartPass) {
            return Drove::PassedOver;
        }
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
    /// A pass ran, whichever part it left to drive.
    PassedOver,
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
        target_type: None,
    }
}

/// A name of `note`'s own, so the tags holding one are as many as the notes.
fn at_name(note: &Note) -> String {
    note.path.trim_end_matches(".md").replace('/', "_")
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
    let mut names: Vec<String> = note.nested.iter().map(|at| format!("T/{at}")).collect();
    names.extend(
        note.nested
            .iter()
            .map(|at| format!("wide/{}{at}", at_name(note))),
    );
    names.extend(note.rare.iter().map(|at| format!("rare/{at}")));
    if note.tagged {
        names.push("t".to_string());
    }
    facts.tags.extend(names.into_iter().map(|name| TagFact {
        name,
        source: TagSource::Body,
        span: None,
    }));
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
        (Predicate::tag_exact("t"), |note| note.tagged),
        // Four names, merged.
        (Predicate::tag("t"), |note| {
            note.tagged || !note.nested.is_empty()
        }),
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
        (Predicate::starts_with("day", "2026-12-21"), |note| {
            note.days.contains(&DAY)
        }),
        (Predicate::ends_with("day", "12-21"), |note| {
            note.days.contains(&DAY)
        }),
        (Predicate::contains("day", "T09"), |note| {
            note.days.iter().any(|day| day.contains("T09"))
        }),
        (Predicate::contains("day", "0-0"), |note| {
            note.days.contains(&"2030-06-01")
        }),
        (Predicate::ends_with("day", "nowhere"), |_| false),
        (
            Predicate::in_any(
                "day",
                (0..17)
                    .map(|at| format!("none-{at}"))
                    .chain([DAY.to_string()]),
            ),
            |note| note.days.contains(&DAY),
        ),
        // A tag tree is counted beside an ordered part too: one of a few names,
        // which it keeps the page's order by, and one of more than a source merges.
        (Predicate::tag("rare"), |note| !note.rare.is_empty()),
        (Predicate::tag("wide"), |note| !note.nested.is_empty()),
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
/// the fewer, a smaller part driving, and a pass over a key's values.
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
        Drove::PassedOver,
    ] {
        assert!(
            met.get(&way).copied().unwrap_or(0) >= 10,
            "the space met {way:?} too rarely: {met:?}"
        );
    }
}

/// Every page of a request, its rows' notes handed back and its steps added up.
type Drain<'a> = &'a dyn Fn(&mut u64) -> Vec<String>;

/// **On this fixture, a drain a pass may drive costs at most about twice what
/// it costs with no pass (NORN-714).** Matches stand evenly here and every note
/// holds findings; a drain over clumps of matches, or a validate of a vault
/// with few findings, can cost more, as the drive module's account of what a
/// pass can cost says. Over 3,000 notes that all hold `title` and `items`, a
/// thousand of them drafts, a substring keeps two, 30, 55 and 170 of the drafts:
/// too few to fill a page, and as many as a page of ten may be driven from,
/// counted in findings and in notes. Each note holds three findings. A drain
/// of a find, a validate of every kind and a repair, beside `status:draft` and
/// alone, answers alike with passes and without, and takes no more than
/// [`DRAIN_FACTOR`] times the steps.
#[test]
fn a_drain_a_pass_may_drive_costs_little_more_than_one_with_none() {
    const NOTES: usize = 3_000;
    const DRAIN_FACTOR: f64 = 2.0;
    let sizes = [("rarest", 500), ("rare", 33), ("some", 18), ("many", 6)];
    let kept = |at: usize, stride: usize| at.is_multiple_of(3) && (at / 3).is_multiple_of(stride);
    let text = |text: String| FrontmatterValue::String(text);
    let at_path = |at: usize| format!("bulk/{at:05}.md");
    let documents: Vec<Change> = (0..NOTES)
        .map(|at| {
            let words: Vec<&str> = sizes
                .iter()
                .filter(|(_, stride)| kept(at, *stride))
                .map(|(word, _)| *word)
                .collect();
            let title = format!("note {at:05} <{}> on a subject", words.join("><"));
            let status = if at.is_multiple_of(3) {
                "draft"
            } else {
                "done"
            };
            let mut items: Vec<FrontmatterValue> = (0..4)
                .map(|item| text(format!("team:{item}:{at:05}")))
                .collect();
            items.push(text(title.clone()));
            let fields = vec![
                ("title".to_string(), text(title)),
                ("status".to_string(), text(status.to_string())),
                ("items".to_string(), FrontmatterValue::Sequence(items)),
            ];
            Change::Upsert(
                DocumentFacts::new(path(&at_path(at)), format!("h{at}"), "a body\n", 7)
                    .with_frontmatter(Some(FrontmatterValue::Map(fields)), &declared()),
            )
        })
        .collect();
    let scratch = Scratch::new("norn-store-drive-drains");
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
    request
        .apply_increment(IncrementProvenance::Derived, documents, &[], &declared())
        .expect("writing the notes");
    for at in 0..NOTES {
        for kind in [
            FindingKind::UndeclaredTag,
            FindingKind::UndeclaredTag,
            FindingKind::FrontmatterUnreadable,
        ] {
            request
                .record_finding(&finding(&at_path(at), kind))
                .expect("recording a finding");
        }
    }
    drop(request);
    let vault = Vault {
        _scratch: scratch,
        reader: Arc::new(store.open_reader().reader.expect("a read handle")),
        _store: store,
        notes: Vec::new(),
    };

    let mut failed = Vec::new();
    for (word, stride) in sizes {
        let expected: Vec<String> = (0..NOTES)
            .filter(|at| kept(*at, stride))
            .map(at_path)
            .collect();
        for key in ["title", "items"] {
            let part = Predicate::contains(key, format!("<{word}>"));
            for parts in [
                vec![Predicate::equal_to("status", "draft"), part.clone()],
                vec![part],
            ] {
                let read = |drain: Drain<'_>| {
                    let mut steps = 0;
                    let rows = drain(&mut steps);
                    (rows, steps)
                };
                let found = |steps: &mut u64| {
                    let mut request = FindParams::new(address())
                        .with_predicates(parts.clone())
                        .with_limit(10);
                    let mut paths = Vec::new();
                    loop {
                        let snapshot = vault.snapshot();
                        let page = snapshot.find(&request, &declared()).expect("a find");
                        *steps += snapshot.counters().vm_steps();
                        paths.extend(page.rows.iter().map(|row| row.path.to_string()));
                        match page.next {
                            Some(next) => request = request.with_after(next),
                            None => return paths,
                        }
                    }
                };
                let validated = |steps: &mut u64| {
                    let mut request = ValidateParams::new(address())
                        .with_predicates(parts.clone())
                        .with_limit(10);
                    let mut paths = Vec::new();
                    loop {
                        let snapshot = vault.snapshot();
                        let answer = snapshot
                            .validate(&request, &declared())
                            .expect("a validate")
                            .answer;
                        *steps += snapshot.counters().vm_steps();
                        let Validation::Findings { rows, next, .. } = answer else {
                            panic!("a page answered a summary");
                        };
                        paths.extend(rows.iter().map(|row| row.path.to_string()));
                        match next {
                            Some(next) => request = request.with_after(next),
                            None => return paths,
                        }
                    }
                };
                let repaired = |steps: &mut u64| {
                    let mut request = RepairParams::new(address(), ApplyMode::Preview)
                        .with_predicates(parts.clone())
                        .with_limit(10);
                    let mut paths = Vec::new();
                    loop {
                        let snapshot = vault.snapshot();
                        let batch = snapshot
                            .repair_batch(&RepairSelection::from(&request), &declared())
                            .expect("a batch");
                        *steps += snapshot.counters().vm_steps();
                        paths.extend(batch.rows.iter().map(|row| row.path.to_string()));
                        match batch.next {
                            Some(next) => request = request.with_after(next),
                            None => return paths,
                        }
                    }
                };
                let drains: [(&str, usize, Drain<'_>); 3] = [
                    ("find", 1, &found),
                    ("validate", 3, &validated),
                    ("repair", 3, &repaired),
                ];
                for (verb, each, drain) in drains {
                    let (rows, steps) = read(drain);
                    let (without, base) = ordered_alone(|| read(drain));
                    assert_eq!(rows, without, "a {verb} by {parts:?}");
                    assert_eq!(rows.len(), expected.len() * each, "a {verb} by {parts:?}");
                    let mut kept = rows;
                    kept.sort();
                    kept.dedup();
                    assert_eq!(kept, expected, "a {verb} by {parts:?}");
                    let ratio = steps as f64 / base as f64;
                    eprintln!("a {verb} drain by {parts:?}: {steps} against {base}, {ratio:.2}");
                    if ratio > DRAIN_FACTOR {
                        failed.push(format!("a {verb} by {parts:?}: {steps} against {base}"));
                    }
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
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

/// A try that ends where the source does, and the page after it: the two
/// places a page a try began must read on rather than stop or skip a pass.
mod a_try_at_the_end_of_its_source {
    use super::*;

    /// A vault whose note `at` holds `title`, `status: open` where `open`, and `each(at)` warnings.
    fn built(
        size: usize,
        title: impl Fn(usize) -> String,
        open: impl Fn(usize) -> bool,
        each: impl Fn(usize) -> usize,
    ) -> Vault {
        let text = |text: &str| FrontmatterValue::String(text.to_string());
        let at_path = |at: usize| format!("n/{at:06}.md");
        let scratch = Scratch::new("norn-store-drive-try");
        let mut store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let mut request = store.begin_request();
        request.pin_vault_schema(SCHEMA.as_bytes(), SCHEMA).unwrap();
        let documents: Vec<Change> = (0..size)
            .map(|at| {
                let fields = vec![
                    ("title".to_string(), text(&title(at))),
                    (
                        "status".to_string(),
                        text(if open(at) { "open" } else { "done" }),
                    ),
                ];
                Change::Upsert(
                    DocumentFacts::new(path(&at_path(at)), format!("h{at}"), "a body\n", 7)
                        .with_frontmatter(Some(FrontmatterValue::Map(fields)), &declared()),
                )
            })
            .collect();
        request
            .apply_increment(IncrementProvenance::Derived, documents, &[], &declared())
            .unwrap();
        for at in 0..size {
            for _ in 0..each(at) {
                request
                    .record_finding(&finding(&at_path(at), FindingKind::UndeclaredTag))
                    .unwrap();
            }
        }
        drop(request);
        Vault {
            _scratch: scratch,
            reader: Arc::new(store.open_reader().reader.unwrap()),
            _store: store,
            notes: Vec::new(),
        }
    }

    /// A page of findings resumes at its cursor's own document, which the try
    /// reads and the count of the source starts past. So where exactly the
    /// ceiling's documents stand past the cursor, the try has left the last
    /// one unread, and the section is not finished. Each case here puts one
    /// matching note last, at and around that distance.
    #[test]
    fn a_try_the_source_outlasts_by_one_document_reads_that_document() {
        for limit in [1u32, 10] {
            let rows = limit as usize;
            let ceiling = crate::read::drive::MATCHED_DRIVE_FACTOR * (rows + 1);
            for gap in (ceiling - 4)..(ceiling + 4) {
                let size = rows + gap + 1;
                let keeps = |at: usize| at < rows || at == size - 1;
                let title =
                    |at: usize| String::from(if keeps(at) { "x KEEP y" } else { "x drop y" });
                let vault = built(size, title, |_| true, |_| 1);
                let parts = [
                    Predicate::equal_to("status", "open"),
                    Predicate::contains("title", "KEEP"),
                ];
                let validated = vault.validated(&parts, limit);
                assert_eq!(
                    validated.concat().len(),
                    rows + 1,
                    "a validate of {size} notes at limit {limit} lists every matching note"
                );
                assert_eq!(validated, ordered_alone(|| vault.validated(&parts, limit)));
                let repaired = vault.repaired(&parts, limit);
                assert_eq!(repaired.concat().len(), rows + 1);
                assert_eq!(repaired, ordered_alone(|| vault.repaired(&parts, limit)));
            }
        }
    }

    /// A validate naming no kind reads the ordered part's source once for
    /// each kind. A page that resumes near the end of its own kind's section
    /// still has every later kind's to read whole, so it takes the pass as
    /// its first page does, and costs no more than that page.
    #[test]
    fn the_last_page_of_a_validate_weighs_the_sections_still_to_read() {
        for size in [1_000usize, 4_000] {
            let title = |at: usize| {
                if at + 15 >= size {
                    format!("zz KEEP {at}")
                } else {
                    format!("aa drop {at}")
                }
            };
            let vault = built(size, title, |_| true, |_| 1);
            let parts = [
                Predicate::equal_to("status", "open"),
                Predicate::contains("title", "KEEP"),
            ];
            let mut query = ValidateParams::new(address())
                .with_predicates(parts.to_vec())
                .with_limit(10);
            let mut pages = Vec::new();
            loop {
                let snapshot = vault.snapshot();
                let Validation::Findings { rows, next, .. } =
                    snapshot.validate(&query, &declared()).unwrap().answer
                else {
                    panic!("a validate naming no summary answers findings");
                };
                pages.push((rows.len(), snapshot.counters().vm_steps()));
                match next {
                    Some(cursor) => query = query.with_after(cursor),
                    None => break,
                }
            }
            let [(10, first), (5, last)] = pages[..] else {
                panic!("15 findings at 10 a page are two pages, not {pages:?}");
            };
            assert!(
                last <= first,
                "the last page of {size} notes took {last} steps and the first {first}"
            );
        }
    }
}
