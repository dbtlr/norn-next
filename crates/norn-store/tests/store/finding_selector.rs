//! What a selector of findings covers: a link to a heading or a block its
//! document lacks is filed under one kind each, and `link/missing-anchor`
//! selects both by every read that selects findings, each once.
//!
//! The findings here are the ones the store judges about links derived from
//! Markdown, as the host derives them.

use std::sync::Arc;

use norn_store::{
    ContentModel, DerivedFinding, FindStatement, FindingFacts, IncrementProvenance, LexicalQuery,
    MAX_PAGE, ReadFilter, ReadStatement, RepairSelection, Snapshot, SnapshotReader, Store,
    Validation,
};
use norn_wire::{
    ApplyMode, CountParams, Direction, FindParams, FindingKind, FindingSelector, KindTally,
    Predicate, RepairParams, SchemaRule, Severity, SortKey, ValidateParams, VaultAddress,
    VaultName,
};

use crate::common::{Scratch, violation, write_documents};
use crate::find::{request, sorted};
use crate::health::derived;

const HEADING: FindingSelector = FindingSelector::Kind(FindingKind::MissingHeading);
const BLOCK: FindingSelector = FindingSelector::Kind(FindingKind::MissingBlock);
const BROKEN: FindingSelector = FindingSelector::Kind(FindingKind::Broken);
const SHORTHAND: FindingSelector = FindingSelector::MissingAnchor;

/// The notes, in path order: `t.md` holds the heading `Here` and the block
/// `here`, and every other links to it or to nothing.
const NOTES: [(&str, &str); 7] = [
    ("block.md", "harbor [[t#^nope]]\n"),
    ("both.md", "harbor [[t#Nope]] [[t#^nope]]\n"),
    ("broken.md", "harbor [[gone#Nope]] [[gone#^nope]]\n"),
    ("heading.md", "harbor [[t#Nope]]\n"),
    (
        "one-of-each.md",
        "harbor [[t#Here]] [[t#Top#Nope]] [[t#^here]] [[t#^nope]]\n",
    ),
    ("t.md", "harbor\n\n# Here\n\nA paragraph. ^here\n"),
    ("twice.md", "harbor [[t#Nope]] [[t#Gone]]\n"),
];

/// The findings of [`NOTES`], in a validate's order.
const FILED: [(FindingKind, &str, &str); 10] = [
    (FindingKind::Broken, "broken.md", "gone#Nope"),
    (FindingKind::Broken, "broken.md", "gone#^nope"),
    (FindingKind::MissingBlock, "block.md", "t#^nope"),
    (FindingKind::MissingBlock, "both.md", "t#^nope"),
    (FindingKind::MissingBlock, "one-of-each.md", "t#^nope"),
    (FindingKind::MissingHeading, "both.md", "t#Nope"),
    (FindingKind::MissingHeading, "heading.md", "t#Nope"),
    (FindingKind::MissingHeading, "one-of-each.md", "t#Top#Nope"),
    (FindingKind::MissingHeading, "twice.md", "t#Nope"),
    (FindingKind::MissingHeading, "twice.md", "t#Gone"),
];

/// Each selection asked, and the kinds it covers.
fn selections() -> Vec<(Vec<FindingSelector>, Vec<FindingKind>)> {
    use FindingKind::{Broken, MissingBlock, MissingHeading};
    vec![
        (vec![HEADING], vec![MissingHeading]),
        (vec![BLOCK], vec![MissingBlock]),
        (vec![SHORTHAND], vec![MissingHeading, MissingBlock]),
        (vec![HEADING, BLOCK], vec![MissingHeading, MissingBlock]),
        (vec![SHORTHAND, HEADING], vec![MissingHeading, MissingBlock]),
        (vec![BLOCK, SHORTHAND], vec![MissingHeading, MissingBlock]),
        (
            vec![SHORTHAND, BLOCK, SHORTHAND, HEADING],
            vec![MissingHeading, MissingBlock],
        ),
        (
            vec![SHORTHAND, BROKEN],
            vec![MissingHeading, MissingBlock, Broken],
        ),
        (vec![BROKEN], vec![Broken]),
        (vec![], vec![MissingHeading, MissingBlock, Broken]),
    ]
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

type Named = (FindingKind, String, String);

struct Vault {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
    /// The declaration its reads are taken under.
    declared: ContentModel,
}

impl Vault {
    fn of<'a>(label: &str, notes: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        let notes: Vec<_> = notes
            .into_iter()
            .map(|(at, body)| derived(at, body))
            .collect();
        write_documents(&mut store.begin_request(), &notes);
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
            declared: ContentModel::none(),
        }
    }

    /// `linking` notes that each miss a heading, a block or both of `t.md`,
    /// a third each, then `padding` that link nothing.
    fn bulk(label: &str, linking: usize, padding: usize) -> Self {
        let bodies = ["[[t#Nope]]\n", "[[t#^nope]]\n", "[[t#Nope]] [[t#^nope]]\n"];
        let notes: Vec<(String, &str)> = (0..linking)
            .map(|at| (format!("bulk/{at:04}.md"), bodies[at % 3]))
            .chain((0..padding).map(|at| (format!("pad/{at:04}.md"), "plain\n")))
            .chain([("t.md".to_string(), "# Here\n")])
            .collect();
        Self::of(label, notes.iter().map(|(at, body)| (at.as_str(), *body)))
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    /// Every finding `kinds` selects, drained `limit` at a time, each cursor
    /// continuing the request that minted it.
    fn validated(&self, kinds: &[FindingSelector], limit: u32) -> Vec<Named> {
        let mut params = ValidateParams::new(vault())
            .with_kinds(kinds.to_vec())
            .with_limit(limit);
        let mut named = Vec::new();
        loop {
            let page = self
                .snapshot()
                .validate(&params, &self.declared)
                .expect("a validate");
            let Validation::Findings { rows, next, .. } = page.answer else {
                panic!("a page answered a summary");
            };
            named.extend(rows.into_iter().map(|row| {
                let target = row.target.expect("a link finding names its link");
                (row.kind, row.path.to_string(), target)
            }));
            match next {
                Some(next) => params = params.with_after(next),
                None => return named,
            }
        }
    }

    fn summarized(&self, kinds: &[FindingSelector]) -> Vec<KindTally> {
        let params = ValidateParams::new(vault())
            .with_kinds(kinds.to_vec())
            .summarized();
        let read = self
            .snapshot()
            .validate(&params, &self.declared)
            .expect("a summary");
        match read.answer {
            Validation::Summary { by_kind } => by_kind,
            Validation::Findings { .. } => panic!("a summary answered a page"),
        }
    }

    /// Every finding a repair of `kinds` reads, a batch of `limit` at a time.
    fn repaired(&self, kinds: &[FindingSelector], limit: u32) -> Vec<Named> {
        let mut params = RepairParams::new(vault(), ApplyMode::Preview)
            .with_kinds(kinds.to_vec())
            .with_limit(limit);
        let mut named = Vec::new();
        loop {
            let batch = self
                .snapshot()
                .repair_batch(&RepairSelection::from(&params), &self.declared)
                .expect("a batch");
            named.extend(batch.rows.into_iter().map(|row| {
                let target = row.target.expect("a link finding names its link");
                (row.kind, row.path.to_string(), target)
            }));
            match batch.next {
                Some(next) => params = params.with_after(next),
                None => return named,
            }
        }
    }

    /// The paths `params` finds, a page after another, and what they cost.
    fn found(&self, mut params: FindParams) -> (Vec<String>, u64) {
        let (mut paths, mut steps) = (Vec::new(), 0);
        loop {
            let snapshot = self.snapshot();
            let page = snapshot.find(&params, &self.declared).expect("a find");
            assert_eq!(page.unsatisfied, []);
            assert_eq!(page.work.page_full_scan_steps, 0, "{params:?}");
            steps += snapshot.counters().vm_steps();
            paths.extend(page.rows.iter().map(|row| row.path.to_string()));
            match page.next {
                Some(next) => params = params.with_after(next),
                None => return (paths, steps),
            }
        }
    }
}

/// **Every selection answers each finding it covers once**: as rows drained at
/// any page size, as tallies one kind apiece, and as a repair's batches. The
/// shorthand, alone or beside the kinds it covers, answers what naming both
/// kinds does, and no answer names the shorthand.
#[test]
fn every_selection_answers_its_findings_once_by_rows_tallies_and_batches() {
    let vault = Vault::of("selector-selections", NOTES);
    for (kinds, covered) in selections() {
        let expected: Vec<Named> = FILED
            .iter()
            .filter(|(kind, ..)| covered.contains(kind))
            .map(|(kind, at, target)| (*kind, (*at).to_string(), (*target).to_string()))
            .collect();
        let sorted = |mut named: Vec<Named>| {
            named.sort_by_key(|(kind, at, target)| (kind.as_str(), at.clone(), target.clone()));
            named
        };
        for limit in [1, 2, 3, 100] {
            assert_eq!(
                vault.validated(&kinds, limit),
                expected,
                "{kinds:?} by {limit}"
            );
            assert_eq!(
                sorted(vault.repaired(&kinds, limit)),
                sorted(expected.clone()),
                "a repair of {kinds:?} by {limit}"
            );
        }
        let mut tallies = Vec::new();
        for kind in [
            FindingKind::Broken,
            FindingKind::MissingBlock,
            FindingKind::MissingHeading,
        ] {
            let count = expected.iter().filter(|(of, ..)| *of == kind).count() as u64;
            if count > 0 {
                tallies.push(KindTally::new(kind, Severity::Warning, count));
            }
        }
        assert_eq!(vault.summarized(&kinds), tallies, "{kinds:?}");
    }
}

/// **The shorthand costs what naming both kinds does**: the same statements
/// over the same values, for a page, a summary and a repair's batch.
#[test]
fn the_shorthand_runs_the_statements_naming_both_kinds_does() {
    let vault = Vault::of("selector-statements", NOTES);
    let texts = |kinds: &[FindingSelector]| {
        let validating = ValidateParams::new(self::vault()).with_kinds(kinds.to_vec());
        let repairing =
            RepairParams::new(self::vault(), ApplyMode::Preview).with_kinds(kinds.to_vec());
        let read = |params: &ValidateParams| {
            let snapshot = vault.snapshot();
            let work = snapshot
                .validate(params, &ContentModel::none())
                .expect("a validate")
                .work;
            let plans = snapshot
                .validate_plans(params, &ContentModel::none())
                .expect("the plans");
            (work, plans.into_iter().map(|plan| plan.plan.sql).collect())
        };
        let page: (_, Vec<String>) = read(&validating);
        let summary: (_, Vec<String>) = read(&validating.summarized());
        let batch = vault
            .snapshot()
            .repair_batch(&RepairSelection::from(&repairing), &ContentModel::none())
            .expect("a batch");
        (page, summary, batch.work)
    };
    let named = texts(&[HEADING, BLOCK]);
    assert_eq!(texts(&[SHORTHAND]), named);
    assert_eq!(texts(&[BLOCK, SHORTHAND, HEADING]), named);
}

/// **A document part keeps a document holding a finding of any kind it covers,
/// once**, by a find either way, a count, a search, a validate
/// and a repair.
#[test]
fn a_finding_part_keeps_each_document_its_selector_covers_once() {
    let vault = Vault::of("selector-parts", NOTES);
    for (selector, expected) in [
        (
            HEADING,
            vec!["both.md", "heading.md", "one-of-each.md", "twice.md"],
        ),
        (BLOCK, vec!["block.md", "both.md", "one-of-each.md"]),
        (
            SHORTHAND,
            vec![
                "block.md",
                "both.md",
                "heading.md",
                "one-of-each.md",
                "twice.md",
            ],
        ),
        (BROKEN, vec!["broken.md"]),
    ] {
        let part = || [Predicate::has_finding(selector)];
        for limit in [1, 2, 100] {
            let by = |way| {
                let params = sorted(SortKey::path(), way)
                    .with_predicates(part())
                    .with_limit(limit);
                vault.found(params).0
            };
            assert_eq!(by(Direction::Ascending), expected);
            let mut descending = by(Direction::Descending);
            descending.reverse();
            assert_eq!(descending, expected, "{selector} descending by {limit}");
        }
        let snapshot = vault.snapshot();
        let counted = snapshot
            .count(
                &CountParams::new(self::vault()).with_predicates(part()),
                &ContentModel::none(),
            )
            .expect("a count");
        assert_eq!(
            counted.tallies.iter().map(|tally| tally.count).sum::<u64>(),
            expected.len() as u64,
            "{selector}"
        );
        let mut hits: Vec<String> = snapshot
            .search(
                &LexicalQuery::new("harbor").with_predicates(part()),
                &ContentModel::none(),
            )
            .expect("a search")
            .hits
            .iter()
            .map(|hit| hit.path.to_string())
            .collect();
        hits.sort();
        assert_eq!(hits, expected, "{selector}");
        drop(snapshot);

        let params = ValidateParams::new(self::vault())
            .with_predicates(part())
            .with_limit(MAX_PAGE as u32);
        let read = vault
            .snapshot()
            .validate(&params, &ContentModel::none())
            .expect("a validate");
        let Validation::Findings { rows, .. } = read.answer else {
            panic!("a page answered a summary");
        };
        let standing = FILED
            .iter()
            .filter(|(_, at, _)| expected.contains(at))
            .count();
        assert_eq!(rows.len(), standing, "{selector}");
        let repairing =
            RepairParams::new(self::vault(), ApplyMode::Preview).with_predicates(part());
        let batch = vault
            .snapshot()
            .repair_batch(&RepairSelection::from(&repairing), &ContentModel::none())
            .expect("a batch");
        assert_eq!(batch.rows.len(), standing, "{selector}");
    }
}

/// **A page a part of several kinds drives costs its page**: where it keeps
/// its documents in the page's order it reads from its source, whatever it
/// keeps, and where it does not, running descending, a part keeping few drives
/// from what it matched and one keeping many is walked. A part of one kind
/// reads as one seek of its kind, as it did.
#[test]
fn a_page_a_part_of_several_kinds_drives_costs_its_page() {
    let few = Vault::bulk("selector-few", 4, 800);
    let small = Vault::bulk("selector-small", 60, 0);
    let large = Vault::bulk("selector-large", 600, 0);
    let page = |vault: &Vault, selector: FindingSelector, way| {
        let params = sorted(SortKey::path(), way)
            .with_predicates([Predicate::has_finding(selector)])
            .with_limit(5);
        let snapshot = vault.snapshot();
        let read = snapshot
            .find(&params, &ContentModel::none())
            .expect("a find");
        assert_eq!(read.work.page_full_scan_steps, 0, "{params:?}");
        (read.rows.len(), snapshot.counters().vm_steps())
    };
    let ascending = Direction::Ascending;
    assert_eq!(
        page(&small, SHORTHAND, ascending),
        page(&large, SHORTHAND, ascending),
        "a driven page grew with the documents its part keeps"
    );
    let one_kind: u64 = [HEADING, BLOCK]
        .map(|kind| page(&large, kind, ascending).1)
        .iter()
        .sum();
    let (_, both) = page(&large, SHORTHAND, ascending);
    assert!(
        both <= one_kind,
        "a page of both kinds took {both} steps, and a page of each {one_kind}"
    );
    assert_eq!(
        page(&small, SHORTHAND, Direction::Descending),
        page(&large, SHORTHAND, Direction::Descending),
        "a walked page grew with the documents its part keeps"
    );
    let walked = Vault::bulk("selector-walked", 0, 800);
    let (rows, matched) = page(&few, SHORTHAND, Direction::Descending);
    assert_eq!(rows, 4);
    let whole = walked.found(request().with_limit(MAX_PAGE as u32)).1;
    assert!(
        matched < whole,
        "a part keeping four documents took {matched} steps, and reading the vault {whole}"
    );

    let filters = |selector: FindingSelector| {
        let params = request().with_predicates([Predicate::has_finding(selector)]);
        small
            .snapshot()
            .find_plans(&params, &ContentModel::none())
            .expect("the plans of a find")
            .into_iter()
            .filter(|plan| {
                matches!(
                    plan.statement,
                    ReadStatement::Find(FindStatement::PathPage(_))
                )
            })
            .flat_map(|plan| plan.filters)
            .collect::<Vec<_>>()
    };
    assert_eq!(filters(HEADING), [ReadFilter::Finding]);
    assert_eq!(filters(SHORTHAND), [ReadFilter::AnyFinding]);
}

/// The fingerprint [`of_every_family`] pins, and the declaration naming its one
/// rule.
const SCHEMA: &str = "families-schema";

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA).declare_rule(SchemaRule::new("tasks", Severity::Warning))
}

/// Findings recorded over [`NOTES`] beside the link findings the store judges,
/// so three more families stand: each a kind, its path and its target. Those
/// of fields cite the rule `tasks`.
const RECORDED: [(FindingKind, &str, Option<&str>); 6] = [
    (FindingKind::UndeclaredTag, "block.md", Some("idea")),
    (FindingKind::FrontmatterUnclosed, "both.md", None),
    (FindingKind::RequiredMissing, "block.md", Some("status")),
    (FindingKind::Forbidden, "heading.md", Some("owner")),
    (FindingKind::TypeMismatch, "t.md", Some("due")),
    (FindingKind::UnreadableDirectory, "closed", None),
];

const FAMILIES: [&str; 4] = ["directory/*", "document/*", "field/*", "link/*"];

fn family(word: &str) -> FindingSelector {
    FindingSelector::try_from(word).expect("a family")
}

/// Every kind filed under the family `word`, each named exactly.
fn exactly(word: &str) -> Vec<FindingSelector> {
    let prefix = word.strip_suffix('*').expect("a family word");
    FindingKind::ALL
        .into_iter()
        .filter(|kind| kind.as_str().starts_with(prefix))
        .map(FindingSelector::Kind)
        .collect()
}

fn of_every_family(label: &str) -> Vault {
    let scratch = Scratch::new(label);
    let mut store = scratch.open();
    store
        .begin_request()
        .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
        .expect("pinning the schema");
    let notes: Vec<_> = NOTES.map(|(at, body)| derived(at, body)).into();
    write_documents(&mut store.begin_request(), &notes);
    let findings: Vec<DerivedFinding<'_>> = RECORDED
        .into_iter()
        .map(|(kind, at, target)| DerivedFinding {
            facts: FindingFacts {
                kind,
                severity: kind.default_severity(),
                target: target.map(str::to_string),
                detail: None,
                rules: match kind {
                    FindingKind::RequiredMissing | FindingKind::Forbidden => {
                        ["tasks".to_string()].into()
                    }
                    _ => Default::default(),
                },
                ..violation(at)
            },
            replaces: None,
            bytes_hash: None,
        })
        .collect();
    store
        .begin_request()
        .apply_increment(IncrementProvenance::Derived, [], &findings, &declared())
        .expect("recording findings");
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
        declared: declared(),
    }
}

/// A finding as a row names it, its target absent where its kind has none.
type Filed = (&'static str, String, Option<String>);

impl Vault {
    /// Every row `params` reaches, a page of `limit` at a time, and the pages
    /// it took.
    fn filed(&self, mut params: ValidateParams, limit: u32) -> (Vec<Filed>, usize, bool) {
        params = params.with_limit(limit);
        let (mut filed, mut pages, mut errors) = (Vec::new(), 0, false);
        loop {
            let read = self
                .snapshot()
                .validate(&params, &self.declared)
                .expect("a validate");
            let Validation::Findings { rows, next, .. } = read.answer else {
                panic!("a page answered a summary");
            };
            pages += 1;
            errors |= read.has_errors;
            filed.extend(
                rows.into_iter()
                    .map(|row| (row.kind.as_str(), row.path.to_string(), row.target)),
            );
            match next {
                Some(next) => params = params.with_after(next),
                None => return (filed, pages, errors),
            }
        }
    }

    fn batched(&self, kinds: &[FindingSelector], limit: u32) -> Vec<Filed> {
        let mut params = RepairParams::new(vault(), ApplyMode::Preview)
            .with_kinds(kinds.to_vec())
            .with_limit(limit);
        let mut filed = Vec::new();
        loop {
            let batch = self
                .snapshot()
                .repair_batch(&RepairSelection::from(&params), &self.declared)
                .expect("a batch");
            filed.extend(
                batch
                    .rows
                    .into_iter()
                    .map(|row| (row.kind.as_str(), row.path.to_string(), row.target)),
            );
            match batch.next {
                Some(next) => params = params.with_after(next),
                None => return filed,
            }
        }
    }
}

/// **A family answers what naming each of its kinds does**: the same rows at
/// any page size, a page ending exactly on the last row included, the same
/// verdict, tallies and repair batches. An exact kind or the shorthand beside
/// it adds nothing twice, two families are their union, and a family with no
/// finding answers none. Severity and rule narrow it as they narrow the names.
#[test]
fn a_family_selects_what_naming_each_of_its_kinds_selects() {
    let vault = of_every_family("selector-families");
    let with =
        |kinds: &[FindingSelector]| ValidateParams::new(self::vault()).with_kinds(kinds.to_vec());
    let mut selections: Vec<(Vec<FindingSelector>, Vec<FindingSelector>)> = FAMILIES
        .into_iter()
        .map(|word| (vec![family(word)], exactly(word)))
        .collect();
    selections.extend([
        (
            vec![family("link/*"), BROKEN, SHORTHAND, family("link/*")],
            exactly("link/*"),
        ),
        (
            vec![family("field/*"), family("link/*")],
            [exactly("field/*"), exactly("link/*")].concat(),
        ),
    ]);
    for (kinds, names) in selections {
        let (expected, _, errors) = vault.filed(with(&names), MAX_PAGE as u32);
        let count = expected.len() as u32;
        assert!(count > 0, "{kinds:?}");
        for limit in [1, 2, 3, count, MAX_PAGE as u32] {
            let (rows, pages, has_errors) = vault.filed(with(&kinds), limit);
            assert_eq!(rows, expected, "{kinds:?} by {limit}");
            assert_eq!(has_errors, errors, "{kinds:?} by {limit}");
            assert_eq!(pages, expected.len().div_ceil(limit as usize), "{kinds:?}");
            assert_eq!(
                vault.batched(&kinds, limit),
                vault.batched(&names, limit),
                "a repair of {kinds:?} by {limit}"
            );
        }
        assert_eq!(vault.summarized(&kinds), vault.summarized(&names));
        for severity in Severity::ALL {
            assert_eq!(
                vault.filed(with(&kinds).with_severity(severity), 2),
                vault.filed(with(&names).with_severity(severity), 2),
                "{kinds:?} at {severity}"
            );
        }
        let ruled = vault.filed(with(&kinds).with_rule("tasks"), 2);
        assert_eq!(ruled, vault.filed(with(&names).with_rule("tasks"), 2));
        let fields = kinds.contains(&family("field/*"));
        assert_eq!(ruled.0.len(), if fields { 2 } else { 0 }, "{kinds:?}");
    }
    let links_alone = Vault::of("selector-empty-family", NOTES);
    let (rows, pages, has_errors) = links_alone.filed(with(&[family("field/*")]), 2);
    assert_eq!((rows, pages, has_errors), (Vec::new(), 1, false));
    assert_eq!(links_alone.summarized(&[family("field/*")]), []);
    assert_eq!(links_alone.batched(&[family("field/*")], 2), []);
}

/// **A family costs what naming its kinds does**: the same statements and the
/// same logical work for a page, a summary and a repair's batch.
#[test]
fn a_family_costs_what_naming_each_of_its_kinds_does() {
    let vault = of_every_family("selector-family-work");
    let cost = |kinds: &[FindingSelector]| {
        let validating = ValidateParams::new(self::vault()).with_kinds(kinds.to_vec());
        let repairing =
            RepairParams::new(self::vault(), ApplyMode::Preview).with_kinds(kinds.to_vec());
        let read = |params: &ValidateParams| {
            let snapshot = vault.snapshot();
            let work = snapshot
                .validate(params, &vault.declared)
                .expect("a validate")
                .work;
            let steps = snapshot.counters().vm_steps();
            let plans: Vec<String> = snapshot
                .validate_plans(params, &vault.declared)
                .expect("the plans")
                .into_iter()
                .map(|plan| plan.plan.sql)
                .collect();
            (work, steps, plans)
        };
        let page = read(&validating);
        let summary = read(&validating.summarized());
        let snapshot = vault.snapshot();
        let batch = snapshot
            .repair_batch(&RepairSelection::from(&repairing), &vault.declared)
            .expect("a batch");
        (page, summary, batch.work, snapshot.counters().vm_steps())
    };
    for word in FAMILIES {
        let of_family = cost(&[family(word)]);
        let ((page, page_steps, _), (summary, summary_steps, _), batch, batch_steps) = &of_family;
        eprintln!(
            "{word}: page {page:?} {page_steps} steps; summary {summary:?} {summary_steps} \
             steps; batch {batch:?} {batch_steps} steps"
        );
        assert_eq!(of_family, cost(&exactly(word)), "{word}");
    }
}

/// **A document part of a family keeps each document holding a finding of any
/// of its kinds, once**, by a find either way, as the union of a part per kind.
#[test]
fn a_family_part_keeps_the_documents_a_part_of_each_kind_keeps() {
    let vault = of_every_family("selector-family-parts");
    for word in FAMILIES {
        let found = |selector: FindingSelector, way| {
            let params = sorted(SortKey::path(), way)
                .with_predicates([Predicate::has_finding(selector)])
                .with_limit(2);
            vault.found(params).0
        };
        let mut union: Vec<String> = exactly(word)
            .into_iter()
            .flat_map(|kind| found(kind, Direction::Ascending))
            .collect();
        union.sort();
        union.dedup();
        assert_eq!(found(family(word), Direction::Ascending), union, "{word}");
        union.reverse();
        assert_eq!(found(family(word), Direction::Descending), union, "{word}");
    }
}
