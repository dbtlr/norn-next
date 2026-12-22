//! The partial matches: which documents hold a value that starts with, ends
//! with or contains a text, by every read that filters, and what finding them
//! costs where no index bounds the answer.

use std::sync::Arc;

use crate::common::{Scratch, document, violation, write_documents};
use crate::find::{map, request, sorted, string};
use norn_store::{
    ContentModel, FieldDeclaration, FindPlan, FindStatement, FrontmatterValue, LexicalQuery,
    LinkKey, PageRefusal, ReadFilter, ReadStatement, RepairSelection, Snapshot, SnapshotReader,
    Store, TextPlace, ValidateStatement, Validation,
};
use norn_wire::{
    ApplyMode, CountParams, Direction, FindParams, FindingKind, GroupKey, Predicate, RepairParams,
    Sort, SortKey, ValidateParams, VaultAddress, VaultName,
};

const SCHEMA: &str = "partial-schema";

/// One text asked for, and the documents of [`corpus`] whose value starts
/// with it, ends with it and contains it.
type Asked = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
);

/// What each document's `loose`, declared nothing, and `label`, declared text,
/// hold.
fn corpus() -> Vec<(&'static str, FrontmatterValue)> {
    let list = |texts: &[&str]| {
        FrontmatterValue::Sequence(texts.iter().map(|text| string(text)).collect())
    };
    vec![
        ("accent", string("Éclair café")),
        ("bool", FrontmatterValue::Bool(true)),
        ("both", list(&["release:0.49", "team:docs"])),
        ("date", string("2026-12-21")),
        ("decomposed", string("cafe\u{301}")),
        ("empty", string("")),
        ("fifty", string("50x-off")),
        ("float", FrontmatterValue::Float(1.5)),
        ("inner", string("pre-release:0.49-rc")),
        ("map", map(vec![("at", string("release:0.49"))])),
        (
            "mixed",
            FrontmatterValue::Sequence(vec![
                FrontmatterValue::Null,
                map(vec![("at", string("team:docs"))]),
                string("team:web"),
            ]),
        ),
        ("nul", string("x\0y")),
        ("null", FrontmatterValue::Null),
        ("number", FrontmatterValue::Int(2049)),
        ("one", string("release:0.49")),
        ("percent", string("50%_off [z]*?\\")),
        ("twice", list(&["release:1", "release:2"])),
        ("upper", string("Release:0.49")),
    ]
}

/// The texts the corpus is asked for. Written by hand, so the filters are not
/// judged by the comparison they run.
const ASKED: &[Asked] = &[
    (
        "release:",
        &["both", "one", "twice"],
        &[],
        &["both", "inner", "one", "twice"],
    ),
    // Two items of one list, and a note holding the text in its middle alone.
    ("team:", &["both", "mixed"], &[], &["both", "mixed"]),
    (
        "0.49",
        &[],
        &["both", "one", "upper"],
        &["both", "inner", "one", "upper"],
    ),
    ("-release:", &[], &[], &["inner"]),
    ("pre-release:0.49-rc", &["inner"], &["inner"], &["inner"]),
    // The whole value and one character more.
    ("pre-release:0.49-rc.", &[], &[], &[]),
    // Case is the text's own.
    ("Release", &["upper"], &[], &["upper"]),
    // No character stands for another.
    ("50%", &["percent"], &[], &["percent"]),
    ("%_", &[], &[], &["percent"]),
    ("_", &[], &[], &["percent"]),
    ("*?\\", &[], &["percent"], &["percent"]),
    ("[z]", &[], &[], &["percent"]),
    ("50?", &[], &[], &[]),
    ("release:*", &[], &[], &[]),
    // One character of two bytes, and the same letter spelled as two
    // characters, which are different text.
    ("É", &["accent"], &[], &["accent"]),
    ("é", &[], &["accent"], &["accent"]),
    ("\u{301}", &[], &["decomposed"], &["decomposed"]),
    ("cafe", &["decomposed"], &[], &["decomposed"]),
    // A number, a boolean and a date match as the note writes them.
    ("20", &["date", "number"], &[], &["date", "number"]),
    (
        "49",
        &[],
        &["both", "number", "one", "upper"],
        &["both", "inner", "number", "one", "upper"],
    ),
    (".5", &[], &["float"], &["float"]),
    ("tru", &["bool"], &[], &["bool"]),
    ("12-2", &[], &[], &["date"]),
    // A text holding a NUL is compared past it.
    ("x\0", &["nul"], &[], &["nul"]),
    ("\0y", &[], &["nul"], &["nul"]),
    ("y", &[], &["nul"], &["nul"]),
    // A null, an empty text, a map and an absent key hold no such text.
    ("null", &[], &[], &[]),
    ("at", &[], &[], &[]),
];

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

/// A stand-in for the host's reading of a link: a `[[…]]` with its `|alias`
/// dropped, whose pieces hold no bracket. The store reads no link syntax.
fn link_key() -> LinkKey {
    LinkKey::new(|raw| {
        let inner = raw.strip_prefix("[[")?.strip_suffix("]]")?;
        Some(format!("[[{}]]", inner.split('|').next()?))
    })
    .reading_partial(|place, text| {
        (!text.contains(['[', ']'])).then(|| match place {
            TextPlace::Start => format!("[[{text}"),
            TextPlace::End => format!("{text}]]"),
            TextPlace::Anywhere => text.to_string(),
        })
    })
}

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare("label")
        .declare_field("project", FieldDeclaration::link(link_key()))
        .declare_field("unread", FieldDeclaration::link(LinkKey::new(|_| None)))
}

/// The three parts looking for `text` under `key`.
fn parts(key: &str, text: &str) -> [Predicate; 3] {
    [
        Predicate::starts_with(key, text),
        Predicate::ends_with(key, text),
        Predicate::contains(key, text),
    ]
}

struct Vault {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
}

impl Vault {
    /// The notes `notes` names, each holding its fields and a finding.
    fn new(label: &str, notes: Vec<(String, Vec<(&str, FrontmatterValue)>)>) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the schema");
        let declared = declared();
        let documents: Vec<_> = notes
            .into_iter()
            .map(|(at, fields)| {
                document(&at, &format!("hash-{at}"), "harbor\n")
                    .with_frontmatter(Some(map(fields)), &declared)
            })
            .collect();
        let mut request = store.begin_request();
        write_documents(&mut request, &documents);
        for facts in &documents {
            request
                .record_finding(&violation(facts.path.as_str()))
                .expect("recording a finding");
        }
        drop(request);
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Vault {
            _scratch: scratch,
            _store: store,
            reader,
        }
    }

    fn of_corpus(label: &str) -> Self {
        let mut notes: Vec<_> = corpus()
            .into_iter()
            .map(|(at, value)| {
                let fields = vec![("loose", value.clone()), ("label", value)];
                (format!("{at}.md"), fields)
            })
            .collect();
        notes.push(("absent.md".to_string(), vec![("other", string("release:"))]));
        Self::new(label, notes)
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    /// The stems a find of `parts` in `sort` answers, drained at `limit`.
    fn found(&self, parts: &[Predicate], sort: Option<Sort>, limit: u32) -> Vec<String> {
        let mut params = request().with_predicates(parts.to_vec()).with_limit(limit);
        if let Some(sort) = sort {
            params = params.with_sort(sort);
        }
        let mut stems = Vec::new();
        loop {
            let page = self
                .snapshot()
                .find(&params, &declared())
                .unwrap_or_else(|refusal| panic!("a find of {parts:?}: {refusal}"));
            assert_eq!(page.unsatisfied, []);
            stems.extend(page.rows.iter().map(|row| stem(row.path.as_str())));
            match page.next {
                Some(next) => params = params.with_after(next),
                None => return stems,
            }
        }
    }

    /// The stems of the findings a validate of every kind answers.
    fn validated(&self, parts: &[Predicate], limit: u32) -> Vec<String> {
        let mut params = ValidateParams::new(vault())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let mut stems = Vec::new();
        loop {
            let answer = self
                .snapshot()
                .validate(&params, &declared())
                .unwrap_or_else(|refusal| panic!("a validate of {parts:?}: {refusal}"))
                .answer;
            let Validation::Findings { rows, next, .. } = answer else {
                panic!("a page answered a summary");
            };
            stems.extend(rows.iter().map(|row| stem(row.path.as_str())));
            match next {
                Some(next) => params = params.with_after(next),
                None => return stems,
            }
        }
    }

    fn counted(&self, parts: &[Predicate], by: &[GroupKey]) -> Vec<u64> {
        self.snapshot()
            .count(
                &CountParams::new(vault())
                    .with_predicates(parts.to_vec())
                    .with_by(by.to_vec()),
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("a count of {parts:?}: {refusal}"))
            .tallies
            .iter()
            .map(|tally| tally.count)
            .collect()
    }

    fn searched(&self, parts: &[Predicate]) -> Vec<String> {
        let mut stems: Vec<String> = self
            .snapshot()
            .search(
                &LexicalQuery::new("harbor")
                    .with_predicates(parts.to_vec())
                    .with_limit(200),
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("a search of {parts:?}: {refusal}"))
            .hits
            .iter()
            .map(|hit| stem(hit.path.as_str()))
            .collect();
        stems.sort();
        stems
    }

    fn plans(&self, params: &FindParams) -> Vec<FindPlan> {
        self.snapshot()
            .find_plans(params, &declared())
            .expect("the plans of a find")
    }
}

fn stem(path: &str) -> String {
    path.trim_end_matches(".md").to_string()
}

/// **A partial match answers the notes holding the text where it asks, each
/// once, by every read that filters**: a path page and a field's page at
/// several bounds, a validate of every kind, a count, a search, and beside
/// another part that drives. A key declared text and one declared nothing
/// answer alike.
#[test]
fn a_partial_match_answers_the_notes_holding_the_text_by_every_read() {
    let vault = Vault::of_corpus("partial-answers");
    for (text, starts, ends, holds) in ASKED {
        for key in ["loose", "label"] {
            for (part, expected) in parts(key, text).into_iter().zip([starts, ends, holds]) {
                let one = [part.clone()];
                for limit in [1, 3, 200] {
                    assert_eq!(
                        &vault.found(&one, None, limit),
                        expected,
                        "{part} by {limit}"
                    );
                    assert_eq!(&vault.validated(&one, limit), expected, "{part} by {limit}");
                    let by_field = Sort::new(SortKey::field(key), Direction::Descending);
                    let mut by_field = vault.found(&one, Some(by_field), limit);
                    by_field.sort();
                    assert_eq!(&by_field, expected, "{part} sorted by {key} by {limit}");
                }
                assert_eq!(vault.counted(&one, &[]), [expected.len() as u64], "{part}");
                assert_eq!(&vault.searched(&one), expected, "{part}");
                for beside in [Predicate::path("*.md"), Predicate::has(key)] {
                    let both = [beside, part.clone()];
                    assert_eq!(&vault.found(&both, None, 2), expected, "{both:?}");
                    assert_eq!(&vault.validated(&both, 2), expected, "{both:?}");
                }
                assert!(
                    vault
                        .found(&[Predicate::missing(key), part.clone()], None, 2)
                        .is_empty(),
                    "{part} kept a note missing its key"
                );
            }
        }
    }
}

/// **A count grouped under a partial match tallies each note it keeps once per
/// group**, and two parts may each be met by another item of one list.
#[test]
fn a_partial_match_narrows_a_grouped_count_and_conjoins_over_items() {
    let vault = Vault::of_corpus("partial-counts");
    let released = [Predicate::starts_with("loose", "release:")];
    // `release:0.49` in two notes, `release:1`, `release:2` and `team:docs`.
    assert_eq!(
        vault.counted(&released, &[GroupKey::field("loose")]),
        [2, 1, 1, 1]
    );
    let both = [
        Predicate::starts_with("loose", "release:"),
        Predicate::ends_with("loose", ":docs"),
    ];
    assert_eq!(vault.found(&both, None, 1), ["both"]);
}

/// **A cursor keeps its place under a partial match, and one minted in another
/// order is refused**, as under any other part.
#[test]
fn a_partial_match_continues_its_own_cursor_and_refuses_another_orders() {
    let vault = Vault::of_corpus("partial-cursors");
    for part in parts("loose", "release:").into_iter().filter(|part| {
        // No note's value ends with the text, so that page has no next one.
        !matches!(part, Predicate::EndsWith { .. })
    }) {
        let params = request().with_predicates([part.clone()]).with_limit(1);
        let first = vault
            .snapshot()
            .find(&params, &declared())
            .expect("a first page");
        let next = first.next.expect("more than one note");
        let by_field = sorted(SortKey::field("loose"), Direction::Ascending)
            .with_predicates([part.clone()])
            .with_after(next);
        let refused = vault
            .snapshot()
            .find(&by_field, &declared())
            .expect_err("a cursor of another order");
        assert!(matches!(refused, PageRefusal::OrderChanged(_)), "{refused}");
    }
}

/// **A key outside the field universe is reported and keeps nothing**, and a
/// part naming no text, which the wire refuses on read, is refused.
#[test]
fn a_partial_match_reports_an_unknown_key_and_refuses_an_empty_text() {
    let vault = Vault::of_corpus("partial-refusals");
    for part in parts("lose", "release:") {
        let found = vault
            .snapshot()
            .find(&request().with_predicates([part.clone()]), &declared())
            .expect("an unsatisfied find");
        assert!(found.rows.is_empty(), "{part}");
        assert_eq!(found.unsatisfied.len(), 1, "{part}");
    }
    for part in parts("loose", "") {
        let refused = vault
            .snapshot()
            .find(&request().with_predicates([part.clone()]), &declared())
            .expect_err("an empty text");
        assert!(
            matches!(refused, PageRefusal::UnreadableBound { .. }),
            "{part}: {refused}"
        );
    }
}

/// **A key declared `link` is matched in the text its reading hands the
/// store**: the link without its brackets and display text, never a value that
/// is no link, and refused where the reading takes no such piece.
#[test]
fn a_link_key_is_matched_inside_its_links_brackets() {
    let list = FrontmatterValue::Sequence(vec![string("[[gamma]]"), string("[[beta#Plan]]")]);
    let vault = Vault::new(
        "partial-links",
        [
            ("alias", string("[[beta|Omega]]")),
            ("bare", string("beta")),
            ("folder", string("[[projects/beta]]")),
            ("list", list),
        ]
        .into_iter()
        .map(|(at, value)| {
            let fields = vec![("project", value.clone()), ("loose", value)];
            (format!("{at}.md"), fields)
        })
        .collect(),
    );
    for (text, expected) in [
        (
            "be",
            [&["alias", "list"][..], &[], &["alias", "folder", "list"]],
        ),
        (
            "beta",
            [
                &["alias", "list"],
                &["alias", "folder"],
                &["alias", "folder", "list"],
            ],
        ),
        ("#Plan", [&[], &["list"], &["list"]]),
        ("Omega", [&[], &[], &[]]),
    ] {
        for (part, expected) in parts("project", text).into_iter().zip(expected) {
            assert_eq!(
                vault.found(std::slice::from_ref(&part), None, 2),
                expected,
                "{part}"
            );
            assert_eq!(
                vault.validated(std::slice::from_ref(&part), 2),
                expected,
                "{part}"
            );
        }
    }
    // The same values under a key declared nothing are their text.
    assert_eq!(
        vault.found(&[Predicate::starts_with("loose", "[[be")], None, 9),
        ["alias", "list"]
    );
    assert_eq!(
        vault.found(&[Predicate::ends_with("loose", "beta")], None, 9),
        ["bare"]
    );
    for part in parts("project", "[[be")
        .into_iter()
        .chain(parts("unread", "be"))
    {
        let refused = vault
            .snapshot()
            .find(&request().with_predicates([part.clone()]), &declared())
            .expect_err("a piece no link holds");
        assert!(
            matches!(refused, PageRefusal::UnreadableBound { .. }),
            "{part}: {refused}"
        );
    }
}

// ---- what a part no index bounds costs ----

/// A vault of `size` notes, each holding a `title`, `items` of `items` texts
/// and a finding, every third `status: draft`, with the drafts `kept` names
/// holding the word `zebra` in the middle of a title ending `omega`, and in an
/// item.
struct Dense {
    vault: Vault,
    size: usize,
    kept: Vec<String>,
}

fn bulk(at: usize) -> String {
    format!("bulk/{at:05}")
}

impl Dense {
    fn new(label: &str, size: usize, items: usize, kept: impl Fn(usize) -> bool) -> Self {
        let kept = |at: usize| at.is_multiple_of(3) && kept(at);
        let notes = (0..size)
            .map(|at| {
                let word = if kept(at) { "zebra" } else { "plain" };
                let end = if kept(at) { "omega" } else { "end" };
                let mut listed: Vec<FrontmatterValue> = (1..items)
                    .map(|item| string(&format!("item:{item}:{at:05}")))
                    .collect();
                listed.push(string(&format!("a {word} {end}")));
                let status = if at.is_multiple_of(3) {
                    "draft"
                } else {
                    "done"
                };
                let fields = vec![
                    ("title", string(&format!("note {at:05} {word} {end}"))),
                    ("items", FrontmatterValue::Sequence(listed)),
                    ("status", string(status)),
                ];
                (format!("{}.md", bulk(at)), fields)
            })
            .collect();
        Dense {
            vault: Vault::new(label, notes),
            size,
            kept: (0..size).filter(|at| kept(*at)).map(bulk).collect(),
        }
    }

    /// Twenty kept, spread evenly.
    fn selective(label: &str, size: usize) -> Self {
        let stride = size / 20 / 3 * 3;
        Self::new(label, size, 3, move |at| {
            at.is_multiple_of(stride) && at / stride < 20
        })
    }

    /// The steps a find and a validate of every kind take to answer the first
    /// `limit` kept notes.
    fn steps(&self, parts: &[Predicate], limit: u32) -> [u64; 2] {
        let expected = &self.kept[..self.kept.len().min(limit as usize)];
        let found = self
            .vault
            .snapshot()
            .find(
                &request().with_predicates(parts.to_vec()).with_limit(limit),
                &declared(),
            )
            .expect("a find");
        let paths: Vec<String> = found
            .rows
            .iter()
            .map(|row| stem(row.path.as_str()))
            .collect();
        assert_eq!(paths, expected, "{parts:?} over {}", self.size);
        assert_eq!(found.work.page_full_scan_steps, 0, "{parts:?}");
        let judged = self
            .vault
            .snapshot()
            .validate(
                &ValidateParams::new(vault())
                    .with_predicates(parts.to_vec())
                    .with_limit(limit),
                &declared(),
            )
            .expect("a validate");
        let Validation::Findings { rows, .. } = &judged.answer else {
            panic!("a page answered a summary");
        };
        let paths: Vec<String> = rows.iter().map(|row| stem(row.path.as_str())).collect();
        assert_eq!(paths, expected, "a validate of {parts:?}");
        assert_eq!(judged.work.full_scan_steps, 0, "{parts:?}");
        [found.work.page_vm_steps, judged.work.vm_steps]
    }

    /// How many passes and value counts a find, then a validate, ran.
    fn passed(&self, parts: &[Predicate], limit: u32) -> [[usize; 2]; 2] {
        let counted = |ran: Vec<ReadStatement>| {
            [FindStatement::PartPass, FindStatement::ValueCeiling].map(|statement| {
                ran.iter()
                    .filter(|ran| **ran == ReadStatement::Find(statement))
                    .count()
            })
        };
        let found = self
            .vault
            .plans(&request().with_predicates(parts.to_vec()).with_limit(limit));
        let judged = self
            .vault
            .snapshot()
            .validate_plans(
                &ValidateParams::new(vault())
                    .with_predicates(parts.to_vec())
                    .with_limit(limit),
                &declared(),
            )
            .expect("the plans of a validate");
        [
            counted(found.iter().map(|plan| plan.statement).collect()),
            counted(judged.iter().map(|plan| plan.statement).collect()),
        ]
    }
}

/// The parts only a pass finds, each keeping a [`Dense`] vault's kept notes.
fn passes() -> [Predicate; 4] {
    [
        Predicate::ends_with("title", "omega"),
        Predicate::contains("title", "zebra"),
        Predicate::ends_with("items", "omega"),
        Predicate::contains("items", "zebra"),
    ]
}

fn draft() -> Predicate {
    Predicate::equal_to("status", "draft")
}

/// **A page a suffix or a substring drives reads its key's values once, off
/// their index, and only where it is short past the ceiling.** Over 2,700 notes
/// that all hold the key, of which twenty are kept, a find and a validate of
/// every kind each run one pass, alone and beside a presence, whatever stands
/// first; the validate, which reads a section per kind, binds what the pass
/// found, and passes beside an equality too.
///
/// No pass runs where a find fills first: a match most notes hold, and a first
/// page among kept notes standing thick at its start. None runs where the
/// ordered part keeps one note, nor over a key few notes hold, whose holders
/// are few enough to drive.
#[test]
fn a_pass_reads_its_keys_values_once_and_only_past_the_ceiling() {
    let vault = Dense::selective("partial-pass", 2_700);
    for part in passes() {
        assert_eq!(
            vault.passed(std::slice::from_ref(&part), 50),
            [[1, 1]; 2],
            "{part}"
        );
        let has = || Predicate::has("title");
        for parts in [[part.clone(), has()], [has(), part.clone()]] {
            assert_eq!(vault.passed(&parts, 50), [[1, 1]; 2], "{parts:?}");
        }
        // The 492 drafts left cost a find about what a pass does, and a
        // validate, which reads them once per kind, far more.
        let beside_drafts = vault.passed(&[draft(), part.clone()], 50);
        assert_eq!(beside_drafts[1], [1, 1], "{part}");
        let one = Predicate::equal_to("title", "note 00000 zebra omega");
        let passed = vault.passed(&[one, part.clone()], 5);
        assert_eq!(passed.map(|[passes, _]| passes), [0; 2], "{part}");
    }
    let params = request().with_predicates([passes()[1].clone(), Predicate::has("title")]);
    let plans = vault.vault.plans(&params);
    for (statement, seek) in [
        (FindStatement::PartPass, "(key=? AND raw>?)"),
        (FindStatement::ValueCeiling, "(key=? AND raw>?)"),
    ] {
        let plan = plans
            .iter()
            .find(|plan| plan.statement == ReadStatement::Find(statement))
            .expect("the statement ran");
        let sought = format!("USING COVERING INDEX document_fields_raw {seek}");
        assert!(
            plan.plan
                .steps
                .iter()
                .any(|row| row.detail.contains(&sought)),
            "{statement:?}: {:?}",
            plan.plan
        );
    }
    let last = plans.last().expect("a page").plan.sql.clone();
    assert!(
        last.contains("json_each") && !last.contains("instr"),
        "the page read the key's values again: {last}"
    );

    for broad in [
        Predicate::contains("title", "note"),
        Predicate::contains("items", "item:"),
    ] {
        assert_eq!(vault.passed(std::slice::from_ref(&broad), 50), [[0, 0]; 2]);
        assert_eq!(vault.passed(&[broad, draft()], 50)[0], [0, 0]);
    }
    let thick = Dense::new("partial-thick", 900, 3, |at| at < 60);
    assert_eq!(thick.passed(&[passes()[1].clone()], 5), [[0, 0]; 2]);
    assert_eq!(thick.passed(&[passes()[1].clone(), draft()], 5)[0], [0, 0]);

    let mut notes: Vec<_> = (0..900)
        .map(|at| {
            (
                format!("{}.md", bulk(at)),
                vec![("status", string("draft"))],
            )
        })
        .collect();
    notes[700].1.push(("rare", string("a zebra omega")));
    let sparse = Vault::new("partial-sparse", notes);
    for part in [
        Predicate::ends_with("rare", "omega"),
        Predicate::contains("rare", "zebra"),
    ] {
        for parts in [vec![part.clone()], vec![draft(), part.clone()]] {
            let plans = sparse.plans(&request().with_predicates(parts.clone()));
            assert!(
                plans
                    .iter()
                    .all(|plan| plan.statement != ReadStatement::Find(FindStatement::PartPass)),
                "{parts:?} passed over a key one note holds"
            );
            assert_eq!(sparse.found(&parts, None, 50), [bulk(700)]);
        }
    }
}

/// **A pass is not taken where it costs more than the part beside it.** Each of
/// 900 notes holds sixty items, 54,000 values, and a path part keeps them all:
/// a find that read the 73 its ceiling allows and found none expects to pay less
/// for the 827 left, and reads them from their source. Control: with one item
/// each it passes over the 900 values.
#[test]
fn a_pass_costlier_than_the_part_beside_it_is_not_taken() {
    let narrow = || Predicate::path("bulk/00*.md");
    let find_passes = |items: usize| {
        let vault = Dense::new(&format!("partial-long-{items}"), 900, items, |at| at == 897);
        let parts = [narrow(), Predicate::contains("items", "zebra")];
        vault.steps(&parts, 5);
        vault.passed(&parts, 5)[0]
    };
    assert_eq!(find_passes(60), [0, 1]);
    assert_eq!(find_passes(1), [1, 1]);
}

/// **A selective suffix or substring beside a broad part costs a pass over its
/// key's values, not that part's documents once per kind.** Over 900, then
/// 2,700, notes, each page beside an equality or a presence takes no more than
/// [`STEPS_PER_VALUE`] steps for each value the key holds, and a validate of
/// every kind no more than [`VALIDATE_FACTOR`] times its find.
#[test]
fn a_selective_pass_beside_a_broad_part_costs_its_keys_values() {
    for size in [900, 2_700] {
        let vault = Dense::selective(&format!("partial-cost-{size}"), size);
        for (part, values) in passes().into_iter().zip([size, size, 3 * size, 3 * size]) {
            for beside in [vec![], vec![draft()], vec![Predicate::has("title")]] {
                let parts: Vec<Predicate> = [part.clone()].into_iter().chain(beside).collect();
                let [find, validate] = vault.steps(&parts, 50);
                eprintln!("{size} {parts:?}: {find} then {validate}");
                assert!(
                    find <= STEPS_PER_VALUE * values as u64,
                    "{parts:?} took {find} steps over {values} values"
                );
                assert!(
                    validate <= VALIDATE_FACTOR * find,
                    "a validate of {parts:?} took {validate} steps against {find}"
                );
            }
        }
    }
}

const STEPS_PER_VALUE: u64 = 90;
const VALIDATE_FACTOR: u64 = 4;

/// **A prefix seeks a range and takes no pass**, and a search tests the notes
/// it matched rather than the key's values.
#[test]
fn a_prefix_seeks_a_range_and_a_search_tests_its_own_matches() {
    let vault = Dense::selective("partial-prefix", 900);
    let prefix = Predicate::starts_with("title", "note 0004");
    assert_eq!(vault.passed(&[prefix.clone(), draft()], 50), [[0, 0]; 2]);
    let plans = vault.vault.plans(&request().with_predicates([prefix]));
    let page = plans.last().expect("a page");
    assert!(
        page.plan.steps.iter().any(|row| row
            .detail
            .contains("document_fields_raw (key=? AND raw>? AND raw<?)")),
        "{:?}",
        page.plan
    );
    let searched = vault
        .vault
        .snapshot()
        .search_plans(
            &LexicalQuery::new("harbor").with_predicates([passes()[1].clone()]),
            &declared(),
        )
        .expect("the plans of a search");
    assert!(
        searched
            .iter()
            .flat_map(|plan| &plan.plan.steps)
            .all(|row| !row.detail.contains("document_fields_raw")),
        "a search read the key's values: {searched:?}"
    );
    assert_eq!(
        ReadFilter::all()
            .into_iter()
            .filter(|shape| shape.is_found_by_a_pass())
            .count(),
        2
    );
}

// ---- a pass on a page of findings ----

/// How a page came to be driven beside an ordered part, as its statements show.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Drove {
    /// From the part's own seek, its count having found it keep few.
    Counted,
    /// From the documents a pass found.
    Passed,
    /// From the ordered part's source, a pass having run or not.
    Source { passes: usize },
}

/// How the last page statement among `ran` was driven, each statement beside
/// its text. A verdict and a summary are no page.
fn drove(ran: &[(ReadStatement, String)]) -> Drove {
    let page = &ran
        .iter()
        .rfind(|(statement, _)| {
            matches!(
                statement,
                ReadStatement::Validate(
                    ValidateStatement::KindPage | ValidateStatement::MergedPage
                )
            )
        })
        .expect("a page of findings")
        .1;
    let passes = ran
        .iter()
        .filter(|(statement, _)| *statement == ReadStatement::Find(FindStatement::PartPass))
        .count();
    if page.contains("json_each") {
        Drove::Passed
    } else if page.contains("FROM documents AS dv") {
        Drove::Counted
    } else {
        Drove::Source { passes }
    }
}

/// The first page of a repair of every kind by `parts`, five findings long.
fn repair_drove(vault: &Vault, parts: &[Predicate]) -> Drove {
    let params = RepairParams::new(self::vault(), ApplyMode::Preview)
        .with_predicates(parts.to_vec())
        .with_limit(5);
    let plans = vault
        .snapshot()
        .repair_batch_plans(&RepairSelection::from(&params), &declared())
        .expect("the plans of a batch");
    drove(
        &plans
            .iter()
            .map(|plan| (plan.statement, plan.plan.sql.clone()))
            .collect::<Vec<_>>(),
    )
}

/// The first page of a validate by `parts`, five findings long, of `kinds` or
/// of every kind where it is empty.
fn validate_drove(vault: &Vault, parts: &[Predicate], kinds: &[FindingKind]) -> Drove {
    let params = ValidateParams::new(self::vault())
        .with_predicates(parts.to_vec())
        .with_kinds(kinds.to_vec())
        .with_limit(5);
    let plans = vault
        .snapshot()
        .validate_plans(&params, &declared())
        .expect("the plans of a validate");
    drove(
        &plans
            .iter()
            .map(|plan| (plan.statement, plan.plan.sql.clone()))
            .collect::<Vec<_>>(),
    )
}

/// Every finding a repair by `parts` selects, by its note, drained five at a
/// time, and the steps that took.
fn repaired(vault: &Vault, parts: &[Predicate]) -> (Vec<String>, u64) {
    let (mut stems, mut steps, mut after) = (Vec::new(), 0, None);
    loop {
        let mut params = RepairParams::new(self::vault(), ApplyMode::Preview)
            .with_predicates(parts.to_vec())
            .with_limit(5);
        if let Some(cursor) = after.take() {
            params = params.with_after(cursor);
        }
        let snapshot = vault.snapshot();
        let batch = snapshot
            .repair_batch(&RepairSelection::from(&params), &declared())
            .expect("a batch");
        steps += snapshot.counters().vm_steps();
        stems.extend(batch.rows.iter().map(|row| stem(row.path.as_str())));
        match batch.next {
            Some(next) => after = Some(next),
            None => return (stems, steps),
        }
    }
}

/// 900 drafts all holding `title`, of which the last ten also hold `rare`; those
/// ten hold the word `zebra` under both and `each` findings, and every other
/// note one.
fn late(each: usize) -> (Vault, Vec<String>) {
    let kept = |at: usize| at >= 890;
    let notes = (0..900)
        .map(|at| {
            let word = if kept(at) { "zebra" } else { "plain" };
            let mut fields = vec![
                ("title", string(&format!("note {at:05} {word}"))),
                ("status", string("draft")),
            ];
            if kept(at) {
                fields.push(("rare", string("a zebra")));
            }
            (format!("{}.md", bulk(at)), fields)
        })
        .collect();
    let mut vault = Vault::new(&format!("partial-late-{each}"), notes);
    let mut request = vault._store.begin_request();
    for at in 890..900 {
        for _ in 1..each {
            request
                .record_finding(&violation(&format!("{}.md", bulk(at))))
                .expect("recording a finding");
        }
    }
    drop(request);
    let expected = (890..900)
        .flat_map(|at| std::iter::repeat_n(bulk(at), each))
        .collect();
    (vault, expected)
}

/// **A page of findings is driven from what a pass found only where that is few
/// findings, not few notes (NORN-752's rule).** Ten notes of 900 are kept, last
/// in the page's order, so a page of five beside `status:draft` reads the 73
/// rows its ceiling allows and finds none. Holding one finding each, or five,
/// they are within the ceiling and drive; holding twenty, two hundred rows, the
/// pass finds ten notes and the source drives all the same, and a drain costs
/// no more per finding where they hold forty.
#[test]
fn a_pass_drives_a_page_of_findings_only_within_the_rows_it_sorts() {
    let parts = [draft(), Predicate::contains("title", "zebra")];
    let mut per_finding = Vec::new();
    for (each, expected_drive) in [
        (1, Drove::Passed),
        (5, Drove::Passed),
        (20, Drove::Source { passes: 1 }),
        (40, Drove::Source { passes: 1 }),
    ] {
        let (vault, expected) = late(each);
        assert_eq!(repair_drove(&vault, &parts), expected_drive, "{each} each");
        assert_eq!(
            validate_drove(&vault, &parts, &[]),
            expected_drive,
            "{each} each"
        );
        assert_eq!(vault.validated(&parts, 5), expected, "{each} each");
        let (found, steps) = repaired(&vault, &parts);
        assert_eq!(found, expected, "{each} each");
        per_finding.push(steps / expected.len() as u64);
    }
    eprintln!("a repair drain's steps per finding: {per_finding:?}");
    assert!(per_finding[3] <= per_finding[2], "{per_finding:?}");
}

/// **A suffix or substring of a key few notes hold is counted by the findings
/// those notes hold.** The ten holding `rare` are within the 11 rows a page of
/// ten reads where each holds one finding, and drive from the count alone. With
/// five each they are not, and the pass finds them within the ceiling; with
/// twenty the source drives.
#[test]
fn a_part_of_a_sparse_key_is_counted_by_the_findings_it_keeps() {
    for part in [
        Predicate::contains("rare", "zebra"),
        Predicate::ends_with("rare", "zebra"),
    ] {
        let parts = [draft(), part.clone()];
        let drives = [1, 5, 20].map(|each| {
            let (vault, expected) = late(each);
            let params = RepairParams::new(self::vault(), ApplyMode::Preview)
                .with_predicates(parts.to_vec())
                .with_limit(10);
            let plans = vault
                .snapshot()
                .repair_batch_plans(&RepairSelection::from(&params), &declared())
                .expect("the plans of a batch");
            assert_eq!(repaired(&vault, &parts).0, expected, "{part}, {each} each");
            drove(
                &plans
                    .iter()
                    .map(|plan| (plan.statement, plan.plan.sql.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        assert_eq!(
            drives,
            [Drove::Counted, Drove::Passed, Drove::Source { passes: 1 }],
            "{part}"
        );
    }
}

/// **A pass is weighed against every time the source would be read.** Each of
/// 900 notes holds sixty items, 54,000 values, more than reading the 300
/// drafts once costs. A validate of one kind reads them once and a repair's
/// merged page once for every kind, so neither passes; a validate naming no
/// kind reads them once per kind, and does.
#[test]
fn a_pass_is_weighed_against_each_reading_of_the_source() {
    let vault = Dense::new("partial-weighed", 900, 60, |at| at == 897);
    let parts = [draft(), Predicate::contains("items", "zebra")];
    let kind = FindingKind::BodyBytesNotUtf8;
    let source = Drove::Source { passes: 0 };
    assert_eq!(validate_drove(&vault.vault, &parts, &[kind]), source);
    assert_eq!(repair_drove(&vault.vault, &parts), source);
    assert_eq!(validate_drove(&vault.vault, &parts, &[]), Drove::Passed);
    assert_eq!(vault.vault.validated(&parts, 5), vault.kept);
    assert_eq!(repaired(&vault.vault, &parts).0, vault.kept);
}
