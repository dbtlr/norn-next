//! A tag beside the tags nested under it: which documents each of the two tag
//! filters keeps, by every read that filters, and what including the nested ones
//! costs where there are none, a few and hundreds.

use std::sync::Arc;

use crate::common::{Scratch, document, record_death, violation, write_document, write_documents};
use crate::find::{request, sorted};
use norn_store::{
    ContentModel, DocumentFacts, FindPlan, FindStatement, FrontmatterValue, LexicalQuery,
    MERGED_SOURCE_VALUES, Provenance, ReadFilter, ReadStatement, RepairSelection, Snapshot,
    SnapshotReader, Store, TagFact, TagSource, Validation,
};
use norn_wire::{
    ApplyMode, CountParams, Direction, FindParams, GroupEntry, GroupKey, Predicate, RepairParams,
    SortKey, ValidateParams, VaultAddress, VaultName,
};

const SCHEMA: &str = "tag-tree-schema";

/// The notes, each with the tags its body writes and the tags its frontmatter
/// lists, in path order.
const CORPUS: [(&str, &[&str], &[&str]); 12] = [
    ("area51", &["area51"], &[]),
    ("areas", &[], &["areas"]),
    ("body-both", &["area", "area/work/client"], &[]),
    ("child", &["Area/Work"], &[]),
    ("dashed", &["area-old"], &["area_x"]),
    ("deep", &[], &["area/work/client"]),
    ("accent", &["área/x"], &[]),
    ("none", &[], &[]),
    ("parent", &["AREA"], &[]),
    ("slashed", &["area/"], &[]),
    ("split", &["area"], &["area", "Area/Work", "area/WORK"]),
    ("sub", &["subarea", "sub/area"], &[]),
];

/// Each part asked, and the notes of [`CORPUS`] it keeps. Written by hand, so the
/// filters are not judged by the comparison they run.
fn asked() -> Vec<(Predicate, Vec<&'static str>)> {
    vec![
        (
            Predicate::tag("area"),
            vec!["body-both", "child", "deep", "parent", "split"],
        ),
        (
            Predicate::tag_exact("area"),
            vec!["body-both", "parent", "split"],
        ),
        (
            Predicate::tag("AREA/work"),
            vec!["body-both", "child", "deep", "split"],
        ),
        (Predicate::tag_exact("AREA/work"), vec!["child", "split"]),
        (
            Predicate::tag("area/work/client"),
            vec!["body-both", "deep"],
        ),
        (Predicate::tag("sub"), vec!["sub"]),
        (Predicate::tag_exact("sub"), vec![]),
        (Predicate::tag("área"), vec!["accent"]),
        (Predicate::tag("ÁREA/X"), vec!["accent"]),
        (Predicate::tag_exact("área"), vec![]),
        // A name is compared as given: a trailing slash is part of it, and
        // neither a `#` nor an empty name is a tag.
        (Predicate::tag("area/"), vec!["slashed"]),
        (Predicate::tag_exact("area/"), vec!["slashed"]),
        (Predicate::tag("#area"), vec![]),
        (Predicate::tag(""), vec![]),
        (Predicate::tag_exact(""), vec![]),
        (Predicate::tag("are"), vec![]),
        (Predicate::tag("area%"), vec![]),
    ]
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA).declare("status")
}

fn tags(names: &[&str], source: TagSource) -> Vec<TagFact> {
    names
        .iter()
        .map(|name| TagFact {
            name: (*name).to_string(),
            source,
            span: None,
        })
        .collect()
}

/// A note at `at` carrying `names`, whose `status` is `draft` or `done`.
fn note(at: &str, names: &[&str], draft: bool) -> DocumentFacts {
    let status = if draft { "draft" } else { "done" };
    let mut facts = document(at, &format!("hash-{at}"), "harbor\n").with_frontmatter(
        Some(FrontmatterValue::Map(vec![(
            "status".to_string(),
            FrontmatterValue::String(status.to_string()),
        )])),
        &declared(),
    );
    facts.tags = tags(names, TagSource::Body);
    facts
}

struct Vault {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

/// What a read cost, its probes beside its page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cost {
    vm_steps: u64,
    full_scan_steps: u64,
    sorts: u64,
}

/// One read of every page of a request, or of its first alone.
type Read = fn(&Vault, &[Predicate], u32, bool) -> (Vec<String>, Cost);

impl Vault {
    /// The notes `documents`, each with a finding.
    fn new(label: &str, documents: &[DocumentFacts]) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the schema");
        let mut request = store.begin_request();
        write_documents(&mut request, documents);
        for facts in documents {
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
            store,
            reader,
        }
    }

    fn of_corpus(label: &str) -> Self {
        let documents: Vec<_> = CORPUS
            .iter()
            .enumerate()
            .map(|(at, (stem, body, front))| {
                let mut facts = note(&format!("{stem}.md"), body, at % 2 == 0);
                facts.tags.extend(tags(front, TagSource::Frontmatter));
                facts
            })
            .collect();
        Self::new(label, &documents)
    }

    /// `size` notes, a third of them drafts, the `at`th carrying `names(at)`.
    fn bulk(label: &str, size: usize, names: impl Fn(usize) -> Vec<String>) -> Self {
        let documents: Vec<_> = (0..size)
            .map(|at| {
                let names = names(at);
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                note(&bulk(at), &names, at % 3 == 0)
            })
            .collect();
        Self::new(label, &documents)
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    fn find_by(&self, mut params: FindParams, whole: bool) -> (Vec<String>, Cost) {
        let (mut paths, mut cost) = (Vec::new(), Cost::default());
        loop {
            let snapshot = self.snapshot();
            let page = snapshot.find(&params, &declared()).expect("a find");
            assert_eq!(page.unsatisfied, []);
            cost.vm_steps += snapshot.counters().vm_steps();
            cost.full_scan_steps += page.work.page_full_scan_steps;
            cost.sorts += page.work.page_sorts;
            paths.extend(page.rows.iter().map(|row| row.path.to_string()));
            match page.next {
                Some(next) if whole => params = params.with_after(next),
                _ => return (paths, cost),
            }
        }
    }

    fn found(&self, parts: &[Predicate], limit: u32, whole: bool) -> (Vec<String>, Cost) {
        let params = request().with_predicates(parts.to_vec()).with_limit(limit);
        self.find_by(params, whole)
    }

    /// A validate naming no kind, so it reads one section per kind.
    fn validated(&self, parts: &[Predicate], limit: u32, whole: bool) -> (Vec<String>, Cost) {
        let mut params = ValidateParams::new(vault())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let (mut paths, mut cost) = (Vec::new(), Cost::default());
        loop {
            let snapshot = self.snapshot();
            let page = snapshot.validate(&params, &declared()).expect("a validate");
            cost.vm_steps += snapshot.counters().vm_steps();
            cost.full_scan_steps += page.work.full_scan_steps;
            cost.sorts += page.work.sorts;
            let Validation::Findings { rows, next, .. } = page.answer else {
                panic!("a page answered a summary");
            };
            paths.extend(rows.iter().map(|row| row.path.to_string()));
            match next {
                Some(next) if whole => params = params.with_after(next),
                _ => return (paths, cost),
            }
        }
    }

    fn repaired(&self, parts: &[Predicate], limit: u32, whole: bool) -> (Vec<String>, Cost) {
        let mut params = RepairParams::new(vault(), ApplyMode::Preview)
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let (mut paths, mut cost) = (Vec::new(), Cost::default());
        loop {
            let snapshot = self.snapshot();
            let batch = snapshot
                .repair_batch(&RepairSelection::from(&params), &declared())
                .expect("a batch");
            cost.vm_steps += snapshot.counters().vm_steps();
            cost.full_scan_steps += batch.work.full_scan_steps;
            cost.sorts += batch.work.sorts;
            paths.extend(batch.rows.iter().map(|row| row.path.to_string()));
            match batch.next {
                Some(next) if whole => params = params.with_after(next),
                _ => return (paths, cost),
            }
        }
    }

    fn searched(&self, parts: &[Predicate]) -> Vec<String> {
        let query = LexicalQuery::new("harbor").with_predicates(parts.to_vec());
        let found = self.snapshot().search(&query, &declared());
        let mut paths: Vec<String> = found
            .expect("a search")
            .hits
            .iter()
            .map(|hit| hit.path.to_string())
            .collect();
        paths.sort();
        paths
    }

    /// The groups a count of `parts` by `by` tallies.
    fn counted(&self, parts: &[Predicate], by: &[GroupKey]) -> Vec<(Option<String>, u64)> {
        let params = CountParams::new(vault())
            .with_predicates(parts.to_vec())
            .with_by(by.to_vec());
        self.snapshot()
            .count(&params, &declared())
            .expect("a count")
            .tallies
            .iter()
            .map(|tally| {
                let label = tally.group.first().and_then(GroupEntry::as_value);
                (label.map(str::to_string), tally.count)
            })
            .collect()
    }

    fn plans(&self, parts: &[Predicate], limit: u32) -> Vec<FindPlan> {
        let params = request().with_predicates(parts.to_vec()).with_limit(limit);
        self.snapshot()
            .find_plans(&params, &declared())
            .expect("the plans of a find")
    }
}

/// The reads a cost bar judges.
const READS: [(&str, Read); 3] = [
    ("find", Vault::found),
    ("validate", Vault::validated),
    ("repair", Vault::repaired),
];

fn bulk(at: usize) -> String {
    format!("bulk/{at:05}.md")
}

fn paths(stems: &[&str]) -> Vec<String> {
    stems.iter().map(|stem| format!("{stem}.md")).collect()
}

/// **`tag` keeps a tag and what nests under it, `tag_exact` the complete name,
/// by every read, each note once.** A note carrying both a parent and a child, or
/// one tag in its body and its frontmatter, stands once in a find either way and
/// by a field, in a validate, a repair batch and a search, and counts once,
/// drained a row at a time as in one page.
#[test]
fn each_tag_filter_keeps_the_notes_its_boundary_admits_once_by_every_read() {
    let vault = Vault::of_corpus("tag-tree-corpus");
    for (part, stems) in asked() {
        let expected = paths(&stems);
        let parts = [part.clone()];
        for (name, read) in READS {
            for limit in [1, 2, 50] {
                assert_eq!(
                    read(&vault, &parts, limit, true).0,
                    expected,
                    "{name} {part}"
                );
            }
        }
        let by = |key, way| {
            let params = sorted(key, way).with_predicates(parts.to_vec());
            vault.find_by(params.with_limit(1), true).0
        };
        let mut found = by(SortKey::path(), Direction::Descending);
        found.reverse();
        assert_eq!(found, expected, "descending {part}");
        let mut found = by(SortKey::field("status"), Direction::Ascending);
        found.sort();
        assert_eq!(found, expected, "by status {part}");
        assert_eq!(vault.searched(&parts), expected, "search {part}");
        let total = vec![(None, expected.len() as u64)];
        assert_eq!(vault.counted(&parts, &[]), total, "count {part}");
    }
}

/// A tag filter conjoins with every other, two of them included, and a count by
/// tag under one still groups by each complete tag its notes carry.
#[test]
fn a_tag_filter_conjoins_and_a_count_by_tag_keeps_complete_tags() {
    let vault = Vault::of_corpus("tag-tree-conjoined");
    let area = || Predicate::tag("area");
    for (other, stems) in [
        (
            Predicate::equal_to("status", "draft"),
            vec!["body-both", "parent", "split"],
        ),
        (
            Predicate::not_equal_to("status", "draft"),
            vec!["child", "deep"],
        ),
        (Predicate::path("*e*"), vec!["deep", "parent"]),
        (Predicate::tag_exact("area/work"), vec!["child", "split"]),
        (
            Predicate::tag("area/work"),
            vec!["body-both", "child", "deep", "split"],
        ),
        (Predicate::tag("sub"), vec![]),
    ] {
        for parts in [[area(), other.clone()], [other.clone(), area()]] {
            for (name, read) in READS {
                let found = read(&vault, &parts, 1, true).0;
                assert_eq!(found, paths(&stems), "{name} beside {other}");
            }
        }
    }
    let group = |label: &str, count| (Some(label.to_string()), count);
    assert_eq!(
        vault.counted(&[area()], &[GroupKey::tag()]),
        [
            group("area", 3),
            group("Area/Work", 2),
            group("area/work/client", 2),
        ]
    );
}

/// An edit that adds, removes or deletes a nested tag is in the next read,
/// whichever way it moves the filter between its two forms.
#[test]
fn an_edit_that_adds_or_removes_a_nested_tag_is_in_the_next_read() {
    let mut vault = Vault::new("tag-tree-edits", &[note("a.md", &["area"], true)]);
    let found = |vault: &Vault| vault.found(&[Predicate::tag("area")], 10, true).0;
    assert_eq!(found(&vault), ["a.md"]);
    let mut b = note("b.md", &["area/new"], true);
    write_document(&mut vault.store.begin_request(), &b);
    assert_eq!(found(&vault), ["a.md", "b.md"]);
    b = note("b.md", &["areanew"], true);
    b.content_hash = "edited".to_string();
    write_document(&mut vault.store.begin_request(), &b);
    assert_eq!(found(&vault), ["a.md"]);
    let c = note("c.md", &["area/c"], true);
    write_document(&mut vault.store.begin_request(), &c);
    assert_eq!(found(&vault), ["a.md", "c.md"]);
    record_death(
        &mut vault.store.begin_request(),
        &c.path,
        Provenance::HealPrune,
    );
    assert_eq!(found(&vault), ["a.md"]);
}

/// The statements a find of `parts` runs, in order, and the shapes its page is
/// narrowed by.
fn ran(plans: &[FindPlan]) -> (Vec<ReadStatement>, Vec<ReadFilter>) {
    let statements = plans.iter().map(|plan| plan.statement).collect();
    let filters = plans.iter().map(|plan| plan.filters.clone());
    (statements, filters.max_by_key(Vec::len).unwrap_or_default())
}

/// **A tag nothing nests under costs its complete match and one seek.** Over
/// vaults of two sizes, a page, a continuation and a drain of a find, a validate
/// naming no kind and a repair by `tag` run the statements `tag_exact` runs
/// beside one probe a page, whose steps are the same at both sizes, and scan and
/// sort no more. An exact tag runs no probe.
#[test]
fn a_tag_with_nothing_nested_costs_its_complete_match_and_one_probe() {
    // The tags standing either side of where a nested one would.
    let names = |at: usize| match at % 3 {
        0 => vec!["solo".to_string()],
        1 => vec!["solo-old".to_string()],
        _ => vec!["solo0".to_string()],
    };
    let mut probes = Vec::new();
    for size in [300, 1_200] {
        let vault = Vault::bulk(&format!("tag-tree-solo-{size}"), size, names);
        let kept: Vec<String> = (0..size).step_by(3).map(bulk).collect();
        let (tree, exact) = ([Predicate::tag("solo")], [Predicate::tag_exact("solo")]);
        for (name, read) in READS {
            for (whole, pages) in [(false, 1), (true, kept.len().div_ceil(20) as u64)] {
                let (found, cost) = read(&vault, &tree, 20, whole);
                let (same, base) = read(&vault, &exact, 20, whole);
                assert_eq!(found, same);
                assert_eq!(found, kept[..found.len()]);
                assert_eq!(found.len(), if whole { kept.len() } else { 20 });
                let more = cost.vm_steps - base.vm_steps;
                assert_eq!(more % pages, 0, "{name}: {cost:?} against {base:?}");
                probes.push(more / pages);
                assert_eq!(cost.full_scan_steps, base.full_scan_steps, "{name}");
                assert_eq!(cost.sorts, base.sorts, "{name}");
            }
        }
        let (statements, filters) = ran(&vault.plans(&tree, 20));
        let (exact_statements, exact_filters) = ran(&vault.plans(&exact, 20));
        let probe = ReadStatement::Find(FindStatement::TagDescendants);
        assert_eq!(statements[0], probe);
        assert_eq!(statements[1..], exact_statements);
        assert_eq!(filters, [ReadFilter::Tag]);
        assert_eq!(exact_filters, [ReadFilter::Tag]);
    }
    assert!(probes.iter().all(|steps| *steps == probes[0]), "{probes:?}");
    assert!(probes[0] <= 60, "a probe took {} steps", probes[0]);
}

/// **A tag's descendants are one seek per name.** The probe reads no more names
/// than a source merges, whatever carries them: it takes the same steps where
/// each of three names stands on 10 notes and on 200, and where a tag holds 40
/// names and 400.
#[test]
fn a_tags_descendants_are_one_seek_per_name() {
    let probe = |label: &str, size: usize, names: usize| {
        let vault = Vault::bulk(label, size, |at| vec![format!("t/{:03}", at % names)]);
        let plans = vault.plans(&[Predicate::tag("t")], 5);
        let mut probes = plans
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Find(FindStatement::TagDescendants));
        let probe = probes.next().expect("a probe");
        assert!(probes.next().is_none(), "asked once");
        let details: Vec<&str> = probe
            .plan
            .steps
            .iter()
            .map(|row| row.detail.as_str())
            .collect();
        let seeks = details
            .iter()
            .filter(|detail| {
                **detail
                    == "SEARCH tn USING COVERING INDEX document_tags_folded_name \
                        (folded_name>? AND folded_name<?)"
            })
            .count();
        assert_eq!(seeks, 2, "{details:?}");
        probe.vm_steps
    };
    let few = [30, 600].map(|size| probe(&format!("tag-tree-few-{size}"), size, 3));
    assert_eq!(few[0], few[1]);
    let many = [40, 400].map(|names| probe(&format!("tag-tree-many-{names}"), 800, names));
    assert_eq!(many[0], many[1]);
}

/// The drive of a find's first page of `limit` rows: the source's merged arms,
/// what the tree matched, or a walk.
fn arms(plans: &[FindPlan]) -> usize {
    let page = plans
        .iter()
        .rfind(|plan| {
            matches!(
                plan.statement,
                ReadStatement::Find(FindStatement::PathPage(_))
            )
        })
        .expect("a page");
    let sql = &page.plan.sql;
    if sql.contains(") AS dv") {
        sql.matches("tg.folded_name = ?").count()
    } else {
        0
    }
}

/// **A tag tree merges one seek per name up to the most a source merges, and
/// past it is read as any part in no page's order; either answers alike.** A
/// tag beside one fewer name than the ceiling is merged, and beside as many as
/// the ceiling it is not. A continuation the merge drives costs the same however
/// many notes the tree keeps.
#[test]
fn a_tree_of_few_names_drives_from_its_source_and_one_more_does_not() {
    let most = MERGED_SOURCE_VALUES - 1;
    for (names, merged) in [(1, 2), (most, MERGED_SOURCE_VALUES), (most + 1, 0)] {
        let mut steps = Vec::new();
        for size in [400, 1_600] {
            let label = format!("tag-tree-merge-{names}-{size}");
            let vault = Vault::bulk(&label, size, |at| match at % 2 {
                0 => vec![format!("t/{:02}", at / 2 % names), "T".to_string()],
                _ => vec!["t-other".to_string()],
            });
            let part = [Predicate::tag("t")];
            assert_eq!(arms(&vault.plans(&part, 10)), merged, "{names} names");
            let kept: Vec<String> = (0..size).step_by(2).map(bulk).collect();
            for (name, read) in READS {
                let found = read(&vault, &part, 30, true).0;
                assert_eq!(found, kept, "{name} of {names} names");
            }
            let params = request().with_predicates(part.to_vec()).with_limit(10);
            let snapshot = vault.snapshot();
            let first = snapshot.find(&params, &declared()).expect("a find");
            drop(snapshot);
            let next = params.with_after(first.next.expect("a next page"));
            let (found, cost) = vault.find_by(next, false);
            assert_eq!(found, kept[10..20]);
            assert_eq!((cost.full_scan_steps, cost.sorts), (0, 0));
            steps.push(cost.vm_steps);
        }
        if merged > 0 {
            assert_eq!(steps[0], steps[1], "{names} names");
        }
    }
}

/// **A tree of hundreds of names costs what it keeps, wherever its notes stand.**
/// Of a vault of 1,000 notes, then of 4,000, the last 200 carry 200 names under
/// one tag: past the ceiling a page may be driven from at both sizes. A page
/// of each read costs about as much over the larger vault, and a drain grows no
/// faster than the vault.
/// The page of a find is driven by what the tree matched, once its walk has passed
/// two to four times as many notes as the tree keeps.
#[test]
fn a_tree_of_hundreds_of_names_costs_what_it_keeps_wherever_its_notes_stand() {
    const KEPT: usize = 200;
    let vaults = [1_000, 4_000].map(|size| {
        let names = move |at: usize| match (at + KEPT).checked_sub(size) {
            Some(at) => vec![format!("late/{at:03}"), "late/all".to_string()],
            None => vec!["late-not".to_string(), "other".to_string()],
        };
        let vault = Vault::bulk(&format!("tag-tree-late-{size}"), size, names);
        (vault, (size - KEPT..size).map(bulk).collect::<Vec<_>>())
    });
    let part = [Predicate::tag("late")];
    for (name, read) in READS {
        let cost = |whole| {
            vaults.each_ref().map(|(vault, kept)| {
                let (found, cost) = read(vault, &part, 5, whole);
                assert_eq!(found, kept[..found.len()], "{name}");
                assert_eq!(found.len(), if whole { KEPT } else { 5 });
                cost.vm_steps
            })
        };
        let (page, drain) = (cost(false), cost(true));
        eprintln!("{name}: a page {page:?}, a drain {drain:?}");
        assert!(page[1] <= page[0] * 5 / 4, "{name}: a page took {page:?}");
        assert!(drain[1] <= drain[0] * 4, "{name}: a drain took {drain:?}");
    }
    let plans = vaults[1].0.plans(&part, 5);
    let last = plans
        .iter()
        .rfind(|plan| !plan.filters.is_empty() && plan.plan.sql.contains("(+d.path"));
    assert!(last.is_some(), "the tree drove the page");
}

/// **A tree too wide to merge is not left to a weaker part's source.** A
/// presence most notes hold keeps the page's order and a tree of 200 names does
/// not, so by their order alone the presence would drive, reading every note
/// that holds the field for the few the tree keeps. Of a vault of 1,000 notes,
/// then of 4,000, the last 200 carry the tree: past the ceiling at both sizes,
/// so a count beside the presence cannot hand the page to the tree either. In
/// either order of the two parts, a page of a find still costs about as much
/// over the larger vault, and a page of findings, whose rounds are asked once
/// for each kind up to a ceiling that grows with the square root of the vault,
/// grows no faster than that ceiling: well under the fourfold a source read
/// whole would cost.
#[test]
fn a_tree_of_hundreds_of_names_beside_a_presence_costs_what_the_tree_keeps() {
    const KEPT: usize = 200;
    let vaults = [1_000, 4_000].map(|size| {
        let names = move |at: usize| match (at + KEPT).checked_sub(size) {
            Some(at) => vec![format!("late/{at:03}")],
            None => vec!["other".to_string()],
        };
        let vault = Vault::bulk(&format!("tag-tree-has-{size}"), size, names);
        (vault, (size - KEPT..size).map(bulk).collect::<Vec<_>>())
    });
    let (tree, has) = (|| Predicate::tag("late"), || Predicate::has("status"));
    for (name, read) in READS {
        for parts in [[tree(), has()], [has(), tree()]] {
            let page = vaults.each_ref().map(|(vault, kept)| {
                let (found, cost) = read(vault, &parts, 5, false);
                assert_eq!(found, kept[..5], "{name}");
                cost.vm_steps
            });
            eprintln!("{name}: a page {page:?}");
            let (most, of) = if name == "find" { (5, 4) } else { (5, 2) };
            assert!(
                page[1] <= page[0] * most / of,
                "{name}: a page took {page:?}"
            );
        }
    }
}

/// **A broad tree does not drive ahead of a selective membership for being
/// written first.** A tree of few names and a membership both keep the page's
/// order and rank alike, and only the tree is counted beside another driver. So
/// the membership drives in either order of the two: each read costs the same
/// whichever is written first, and a page of a find or a validate keeping 20
/// notes costs no more over 3,600 notes than a count's ceiling grows from 900,
/// where the tree's source read to those notes would cost four times as much.
#[test]
fn a_broad_tree_written_before_a_selective_membership_does_not_drive() {
    let vaults = [900, 3_600].map(|size| {
        let stride = size / 20;
        let documents: Vec<_> = (0..size)
            .map(|at| {
                let name = format!("few/{}", at % 4);
                let mut facts = note(&bulk(at), &[&name], false);
                if at % stride == 0 {
                    facts = facts.with_frontmatter(
                        Some(FrontmatterValue::Map(vec![(
                            "status".to_string(),
                            FrontmatterValue::String("blocked".to_string()),
                        )])),
                        &declared(),
                    );
                    facts.tags = tags(&[&name], TagSource::Body);
                }
                facts
            })
            .collect();
        let vault = Vault::new(&format!("tag-tree-tie-{size}"), &documents);
        (
            vault,
            (0..size).step_by(stride).map(bulk).collect::<Vec<_>>(),
        )
    });
    let tree = || Predicate::tag("few");
    let rare = || Predicate::in_any("status", ["blocked", "waiting"].map(str::to_owned));
    for (name, read) in READS {
        // A page, then the rest of its drain. A repair's first batch tallies
        // what remains, every part read whole, so its continuations are what
        // is judged.
        let judged = usize::from(name == "repair");
        let [first, second] = [[tree(), rare()], [rare(), tree()]].map(|parts| {
            vaults.each_ref().map(|(vault, kept)| {
                let (found, page) = read(vault, &parts, 5, false);
                assert_eq!(found, kept[..5], "{name}");
                let (found, drain) = read(vault, &parts, 5, true);
                assert_eq!(&found, kept, "{name}");
                [page.vm_steps, drain.vm_steps - page.vm_steps][judged]
            })
        });
        eprintln!("{name}: the tree first {first:?}, the membership first {second:?}");
        for (first, second) in first.into_iter().zip(second) {
            assert!(
                first <= second * 11 / 10 && second <= first * 11 / 10,
                "{name}: {first} with the tree first, {second} with the membership"
            );
        }
        assert!(first[1] <= first[0] * 5 / 2, "{name}: took {first:?}");
    }
}

/// **A selective tag tree beside a broad part costs what the tree keeps**,
/// whether its names are few enough to merge or not, though the broad part's
/// source would drive the page, over 900 notes and over 3,600.
///
/// Control: the same notes by a complete tag, which leaves the equality to drive,
/// grow with the vault.
#[test]
fn a_selective_tree_beside_a_broad_part_costs_what_the_tree_keeps() {
    let vaults = [900, 3_600].map(|size| {
        let stride = size / 20;
        let names = move |at: usize| match at % stride {
            0 => {
                let at = at / stride;
                vec![
                    "one".into(),
                    format!("few/{}", at % 5),
                    format!("many/{at}"),
                ]
            }
            _ => vec!["plain".to_string()],
        };
        let vault = Vault::bulk(&format!("tag-tree-beside-{size}"), size, names);
        (
            vault,
            (0..size).step_by(stride).map(bulk).collect::<Vec<_>>(),
        )
    });
    let draft = || Predicate::equal_to("status", "draft");
    let cost = |read: Read, parts: &[Predicate]| {
        vaults.each_ref().map(|(vault, kept)| {
            let (found, page) = read(vault, parts, 5, false);
            assert_eq!(found, kept[..5], "{parts:?}");
            let (found, drain) = read(vault, parts, 5, true);
            assert_eq!(&found, kept, "{parts:?}");
            [page.vm_steps, drain.vm_steps - page.vm_steps]
        })
    };
    for (name, read) in READS {
        for tag in ["few", "many"] {
            for parts in [
                [Predicate::tag(tag), draft()],
                [draft(), Predicate::tag(tag)],
            ] {
                let [small, large] = cost(read, &parts);
                // A repair's first batch tallies what remains, every part read
                // whole, so its continuations are what is judged.
                let judged = usize::from(name == "repair");
                for (small, large) in small.into_iter().zip(large).skip(judged) {
                    assert!(
                        large <= small * 11 / 10,
                        "{name} by {tag}: {small} then {large}"
                    );
                }
            }
        }
    }
    let [small, large] = cost(Vault::found, &[draft(), Predicate::tag("one")]);
    assert!(large[0] > small[0] * 3, "{small:?} then {large:?}");
}
