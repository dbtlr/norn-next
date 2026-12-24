//! A note whose frontmatter block did not read: its fields are unknown, so no
//! read takes it to be missing one or to hold another value. Every answer is
//! judged against [`KNOWN`]'s hand-written expectations.

use std::sync::Arc;

use crate::common::{Scratch, document, violation, write_documents};
use crate::find::{map, request, sorted, string};
use norn_store::{
    ContentModel, DocumentFacts, FrontmatterValue, LexicalQuery, RepairSelection, Snapshot,
    SnapshotReader, Store, TagFact, TagSource, Validation,
};
use norn_wire::{
    ApplyMode, CountParams, Direction, FindParams, GroupEntry, GroupKey, Predicate, RepairParams,
    SortKey, ValidateParams, VaultAddress, VaultName,
};

const SCHEMA: &str = "unread-frontmatter-schema";

fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare("status")
        .declare("title")
}

fn address() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

/// A note, its frontmatter as projected, how many diagnostics reading it
/// raised, and the tags its body writes.
fn note(
    stem: &str,
    frontmatter: Option<FrontmatterValue>,
    diagnostics: u32,
    tags: &[&str],
) -> DocumentFacts {
    let mut facts = document(&format!("{stem}.md"), &format!("hash-{stem}"), "harbor\n")
        .with_frontmatter(frontmatter, &declared());
    facts.frontmatter_diagnostic_count = diagnostics;
    facts.tags = tags
        .iter()
        .map(|name| TagFact {
            name: (*name).to_string(),
            source: TagSource::Body,
            span: None,
        })
        .collect();
    facts
}

/// The notes, in path order. An unread one stands first, between and last, so
/// each end of a page meets one, two of them tagged in the body. `noted` was
/// read with notes made beside it, so its fields are known.
fn corpus() -> [DocumentFacts; 9] {
    [
        note("a-unread", None, 1, &["work"]),
        note("bare", None, 0, &["work"]),
        note("done", Some(map(vec![("status", string("done"))])), 0, &[]),
        note("empty", Some(map(vec![])), 0, &[]),
        note("m-unread", None, 1, &[]),
        note("noted", Some(map(vec![("title", string("n"))])), 2, &[]),
        note(
            "null",
            Some(map(vec![("status", FrontmatterValue::Null)])),
            0,
            &[],
        ),
        note(
            "open",
            Some(map(vec![("status", string("open"))])),
            0,
            &["work"],
        ),
        note("z-unread", None, 1, &["loose"]),
    ]
}

/// Each conjunction asked, and the notes it keeps.
fn asked() -> Vec<(Vec<Predicate>, Vec<&'static str>)> {
    let missing = || Predicate::missing("status");
    let unequal = || Predicate::not_equal_to("status", "open");
    vec![
        (vec![missing()], vec!["bare", "empty", "noted", "null"]),
        (
            vec![unequal()],
            vec!["bare", "done", "empty", "noted", "null"],
        ),
        (
            vec![Predicate::missing("title")],
            vec!["bare", "done", "empty", "null", "open"],
        ),
        (vec![Predicate::tag("work"), missing()], vec!["bare"]),
        (vec![Predicate::tag("work"), unequal()], vec!["bare"]),
        (
            vec![Predicate::path("*-unread.md"), missing(), unequal()],
            vec![],
        ),
        (
            vec![Predicate::tag("work")],
            vec!["a-unread", "bare", "open"],
        ),
    ]
}

struct Vault {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
}

impl Vault {
    /// The corpus, each note with a finding.
    fn new(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the schema");
        let mut writes = store.begin_request();
        write_documents(&mut writes, &corpus());
        for facts in corpus() {
            writes
                .record_finding(&violation(facts.path.as_str()))
                .expect("recording a finding");
        }
        drop(writes);
        let reader = store.open_reader().reader.expect("a reader");
        Vault {
            _scratch: scratch,
            _store: store,
            reader: Arc::new(reader),
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    fn find(&self, mut params: FindParams) -> Vec<String> {
        let mut paths = Vec::new();
        loop {
            let page = self.snapshot().find(&params, &declared()).expect("a find");
            paths.extend(page.rows.iter().map(|row| row.path.to_string()));
            let Some(next) = page.next else { return paths };
            params = params.with_after(next);
        }
    }

    fn validate(&self, parts: &[Predicate], limit: u32) -> Vec<String> {
        let mut params = ValidateParams::new(address())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let mut paths = Vec::new();
        loop {
            let page = self.snapshot().validate(&params, &declared());
            let Validation::Findings { rows, next, .. } = page.expect("a validate").answer else {
                panic!("a page answered a summary");
            };
            paths.extend(rows.iter().map(|row| row.path.to_string()));
            let Some(next) = next else { return paths };
            params = params.with_after(next);
        }
    }

    fn repair(&self, parts: &[Predicate], limit: u32) -> Vec<String> {
        let mut params = RepairParams::new(address(), ApplyMode::Preview)
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let mut paths = Vec::new();
        loop {
            let selection = RepairSelection::from(&params);
            let batch = self.snapshot().repair_batch(&selection, &declared());
            let batch = batch.expect("a batch");
            paths.extend(batch.rows.iter().map(|row| row.path.to_string()));
            let Some(next) = batch.next else { return paths };
            params = params.with_after(next);
        }
    }

    fn search(&self, parts: &[Predicate]) -> Vec<String> {
        let query = LexicalQuery::new("harbor").with_predicates(parts.to_vec());
        let found = self.snapshot().search(&query, &declared());
        let hits = found.expect("a search").hits;
        let mut paths: Vec<String> = hits.iter().map(|hit| hit.path.to_string()).collect();
        paths.sort();
        paths
    }

    /// Every tally of a count, `limit` a page, each group's members spelled as
    /// their labels and a missing one as `-`.
    fn count(&self, by: &[GroupKey], parts: &[Predicate], limit: u32) -> Vec<(String, u64)> {
        let mut params = CountParams::new(address())
            .with_by(by.to_vec())
            .with_predicates(parts.to_vec())
            .with_limit(limit);
        let mut tallies = Vec::new();
        loop {
            let page = self.snapshot().count(&params, &declared());
            let page = page.expect("a count");
            tallies.extend(page.tallies.iter().map(|tally| {
                let members = tally.group.iter().map(|entry| match entry {
                    GroupEntry::Missing {} => "-",
                    entry => entry.as_value().expect("a value"),
                });
                (members.collect::<Vec<_>>().join(" "), tally.count)
            }));
            let Some(next) = page.next else {
                return tallies;
            };
            params = params.with_after(next);
        }
    }
}

/// **`missing` and an inequality leave out a note whose fields are unknown, by
/// every read**, a row at a time as in one page. Its body's tags are known and
/// still match.
#[test]
fn a_note_whose_block_did_not_read_is_neither_missing_a_field_nor_unequal() {
    let vault = Vault::new("unread-frontmatter-filters");
    for (parts, stems) in asked() {
        let expected: Vec<String> = stems.iter().map(|stem| format!("{stem}.md")).collect();
        for limit in [1, 50] {
            let by = |key, way| {
                let params = sorted(key, way).with_predicates(parts.clone());
                vault.find(params.with_limit(limit))
            };
            let ascending = request().with_predicates(parts.clone()).with_limit(limit);
            assert_eq!(vault.find(ascending), expected, "find {parts:?}");
            let mut found = by(SortKey::path(), Direction::Descending);
            found.reverse();
            assert_eq!(found, expected, "descending {parts:?}");
            for way in [Direction::Ascending, Direction::Descending] {
                let mut found = by(SortKey::field("status"), way);
                found.sort();
                assert_eq!(found, expected, "by status {way:?} {parts:?}");
            }
            assert_eq!(vault.validate(&parts, limit), expected, "{parts:?}");
            assert_eq!(vault.repair(&parts, limit), expected, "{parts:?}");
        }
        assert_eq!(vault.search(&parts), expected, "search {parts:?}");
        let total = [(String::new(), expected.len() as u64)];
        assert_eq!(vault.count(&[], &parts, 50), total, "count {parts:?}");
    }
    let every = corpus().map(|facts| facts.path.as_str().to_string());
    assert_eq!(vault.find(request()), every, "a find with no filter");
    assert_eq!(vault.validate(&[], 50), every, "a validate with no filter");
}

/// **A note whose fields are unknown stands in no field group, a missing one
/// included, wherever the field stands in the tuple**, nor in the missing
/// group of a tag. The tags its body writes still group it, and a count
/// grouped by nothing still holds it.
#[test]
fn a_note_whose_block_did_not_read_stands_in_no_field_group() {
    let vault = Vault::new("unread-frontmatter-groups");
    let status = || GroupKey::field("status");
    let title = || GroupKey::field("title");
    let tag = GroupKey::tag;
    let every = || vec![Predicate::path("*.md")];
    let work = || vec![Predicate::tag("work")];
    for (by, parts, expected) in [
        (vec![], vec![], vec![("", 9)]),
        (
            vec![status()],
            vec![],
            vec![("-", 4), ("done", 1), ("open", 1)],
        ),
        (vec![status()], work(), vec![("-", 1), ("open", 1)]),
        (
            vec![tag()],
            vec![],
            vec![("-", 4), ("loose", 1), ("work", 3)],
        ),
        (
            vec![tag(), status()],
            vec![],
            vec![("- -", 3), ("- done", 1), ("work -", 1), ("work open", 1)],
        ),
        (
            vec![tag(), status()],
            work(),
            vec![("work -", 1), ("work open", 1)],
        ),
        (
            vec![status(), tag()],
            vec![],
            vec![("- -", 3), ("- work", 1), ("done -", 1), ("open work", 1)],
        ),
        (
            vec![tag(), title(), status()],
            vec![],
            vec![
                ("- - -", 2),
                ("- - done", 1),
                ("- n -", 1),
                ("work - -", 1),
                ("work - open", 1),
            ],
        ),
        (
            vec![tag()],
            vec![Predicate::missing("status")],
            vec![("-", 3), ("work", 1)],
        ),
        (
            vec![status()],
            vec![Predicate::missing("title")],
            vec![("-", 3), ("done", 1), ("open", 1)],
        ),
        (
            vec![tag(), status()],
            vec![Predicate::missing("title")],
            vec![("- -", 2), ("- done", 1), ("work -", 1), ("work open", 1)],
        ),
        (
            vec![title()],
            vec![Predicate::not_equal_to("status", "open")],
            vec![("-", 4), ("n", 1)],
        ),
    ] {
        let expected: Vec<(String, u64)> = expected
            .into_iter()
            .map(|(group, count)| (group.to_string(), count))
            .collect();
        for limit in [1, 50] {
            assert_eq!(
                vault.count(&by, &parts, limit),
                expected,
                "{by:?} {parts:?}"
            );
        }
        // The same notes, reached by their path.
        if parts.is_empty() {
            assert_eq!(vault.count(&by, &every(), 50), expected, "{by:?} by path");
        }
    }

    for (parts, total, standing, untagged) in [
        (vec![], 9, 4, 4),
        (every(), 9, 4, 4),
        (work(), 3, 1, 0),
        (vec![Predicate::missing("title")], 5, 3, 3),
        (vec![Predicate::not_equal_to("status", "open")], 5, 4, 4),
    ] {
        let params = CountParams::new(address())
            .with_by([status(), tag()])
            .with_predicates(parts.clone())
            .summarized();
        let counted = vault.snapshot().count(&params, &declared());
        let summary = counted.expect("a count").summary.expect("a summary");
        assert_eq!(summary.total, total, "{parts:?}");
        assert_eq!(summary.keys[0].missing, standing, "{parts:?}");
        assert_eq!(summary.keys[1].missing, untagged, "{parts:?}");
    }
}
