//! The repair batch read: the selected findings merged into one path order,
//! paged by document, and the plan and work bars its statements are judged by.
//!
//! The fixtures are the validate suite's. Where it pages one kind after
//! another, a batch pages the same findings in path order and never splits a
//! document's selected findings, so a drain of batches answers exactly the
//! findings a drain of pages does, in another order.

use std::collections::BTreeSet;

use super::{
    KIND_INDEX, KIND_RANGE_SEEK, KIND_SEEK, ROOTS, RULE_KIND_INDEX, RULE_KIND_SEEK,
    RULE_SEVERITY_INDEX, RULE_SEVERITY_SEEK, SEVERITY_INDEX, SEVERITY_SEEK, VALIDATE_SCHEMA,
    Validating, citing, declared, finding, judge_ordered, names, plans_of, record_findings,
    requests, rewritten, rows_of, rule_requests, undeclared, validating, vault,
};
use crate::common::{drained_parts, violation};
use crate::find::failure_of;
use norn_store::{
    MAX_PAGE, PageRefusal, RepairBatch, RepairSelection, StoredPathOrder, ValidatePlan,
    ValidateStatement, ValidateWork,
};
use norn_testkit::explain::{Access, QueryPlan};
use norn_wire::{
    ApplyMode, Cursor, CursorKey, Direction, FindingKind, FindingRow, Moved, PagedRows, Predicate,
    RepairParams, Severity, Sort, SortKey, ValidateParams,
};

// ---- fixtures ----

/// A repair of everything, from the first document.
fn repairing() -> RepairParams {
    RepairParams::new(vault(), ApplyMode::Preview)
}

/// The repair that selects what `selection` validates: the same predicates,
/// kinds, fields, targets, severity and rule.
pub(super) fn selecting(selection: &ValidateParams) -> RepairParams {
    let mut params = repairing()
        .with_predicates(selection.predicates.clone())
        .with_kinds(selection.kinds.clone())
        .with_fields(selection.fields.clone())
        .with_targets(selection.targets.clone());
    if let Some(severity) = selection.severity {
        params = params.with_severity(severity);
    }
    if let Some(rule) = &selection.rule {
        params = params.with_rule(rule.clone());
    }
    params
}

impl Validating {
    /// The batch `params` selects.
    pub(super) fn batch(&self, params: &RepairParams) -> RepairBatch {
        self.snapshot()
            .repair_batch(&RepairSelection::from(params), &declared())
            .unwrap_or_else(|refusal| panic!("a batch of {params:?}: {refusal}"))
    }

    /// Why a batch of `params` is refused.
    fn refused(&self, params: &RepairParams) -> PageRefusal {
        self.snapshot()
            .repair_batch(&RepairSelection::from(params), &declared())
            .expect_err("the batch is refused")
    }

    pub(super) fn batch_plans(&self, params: &RepairParams) -> Vec<ValidatePlan> {
        self.snapshot()
            .repair_batch_plans(&RepairSelection::from(params), &declared())
            .expect("the plans of a batch")
    }
}

/// Every batch `params` selects, drained `limit` findings at a time, each
/// batch's findings in the order it answered them.
pub(super) fn drained(
    store: &Validating,
    params: &RepairParams,
    limit: u32,
) -> Vec<Vec<FindingRow>> {
    let mut batches = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let mut request = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            request = request.with_after(cursor);
        }
        let batch = store.batch(&request);
        batches.push(batch.rows);
        match batch.next {
            Some(next) => after = Some(next),
            None => return batches,
        }
        assert!(batches.len() < 100, "the drain does not end");
    }
}

/// The paths a batch covers, in order, each once.
fn documents(rows: &[FindingRow]) -> Vec<&str> {
    let mut paths: Vec<&str> = rows.iter().map(|row| row.path.as_str()).collect();
    paths.dedup();
    paths
}

/// Where a path stands in the answer order, as this test computes it.
fn place(path: &str) -> (String, String) {
    (path.to_ascii_lowercase(), path.to_string())
}

/// **The fixture's findings in path order**: `a.md`'s three standing by id
/// across two kinds, then the other documents.
fn every_finding_by_path() -> Vec<(FindingKind, String, Option<String>)> {
    vec![
        finding(FindingKind::PathNamesNoDocument, "a.md", Some("v1.2")),
        finding(FindingKind::UndeclaredTag, "a.md", Some("draft")),
        finding(FindingKind::UndeclaredTag, "a.md", Some("idea")),
        finding(FindingKind::UndeclaredTag, "b.md", Some("other")),
        finding(FindingKind::BodyBytesNotUtf8, "broken.md", None),
        finding(
            FindingKind::PathNamesNoDocument,
            "notes/c.md",
            Some("glossary"),
        ),
        finding(FindingKind::FrontmatterUnreadable, "notes/d.md", None),
    ]
}

// ---- what a batch answers ----

/// **Core batch behavior on one shared fixture**: merged path order across
/// kinds, narrowing by severity/kinds/predicates, and work counters.
#[test]
fn batch_order_narrowing_and_work_counters() {
    let store = Validating::new("batch-core");
    let all = every_finding_by_path();

    // 1. Kinds merged into path order.
    let batch = store.batch(&repairing());
    assert_eq!(names(&batch.rows), all);
    assert_eq!(batch.next, None);
    assert_ne!(
        names(&batch.rows),
        names(&store.rows(&validating())),
        "a validate pages the kinds one after another"
    );
    assert!(batch.unsatisfied.is_empty());
    assert_eq!(
        batch.snapshot.schema_fingerprint, None,
        "a repair cursor is minted under no fingerprint"
    );

    // 2. Severity, kinds, path part, and document part narrowing.
    let rows = |params: RepairParams| names(&store.batch(&params).rows);
    assert_eq!(
        rows(repairing().with_severity(Severity::Error)),
        vec![all[4].clone(), all[6].clone()]
    );
    assert_eq!(
        rows(repairing().with_severity(Severity::Warning)),
        [&all[..4], &all[5..6], &all[7..]].concat()
    );
    assert_eq!(
        rows(repairing().with_kinds([FindingKind::UndeclaredTag])),
        all[1..4].to_vec()
    );
    assert_eq!(
        rows(
            repairing()
                .with_kinds([FindingKind::UndeclaredTag, FindingKind::BodyBytesNotUtf8])
                .with_severity(Severity::Error)
        ),
        vec![all[4].clone()]
    );
    assert_eq!(
        rows(repairing().with_predicates([Predicate::path("notes/**")])),
        all[5..].to_vec()
    );
    assert_eq!(
        rows(repairing().with_predicates([Predicate::equal_to("status", "open")])),
        vec![
            all[0].clone(),
            all[1].clone(),
            all[2].clone(),
            all[5].clone()
        ]
    );

    // 3. Work counters match rows read, tail, probe, and count tallies.
    let tallies = tally_rows(&store);
    let whole = store.batch(&repairing().with_limit(1000));
    assert_eq!(
        whole.work.rows_read,
        7 + tallies,
        "a batch that reads everything, and counts"
    );
    assert_eq!(whole.work.sorts, 0);
    assert!(whole.work.statements >= 3, "{:?}", whole.work);
    let limited = store.batch(&repairing().with_limit(4));
    assert_eq!(
        limited.work.rows_read,
        5 + tallies,
        "the limit and the row past it, which stands at another document, and the count"
    );
    let inside = store.batch(&repairing().with_limit(1));
    assert_eq!(
        inside.work.rows_read,
        2 + 2 + 1 + tallies,
        "the limit and the row past it, the tail of the document, the probe's one, and the count"
    );
    assert!(inside.work.statements > limited.work.statements);
}

/// **Document boundary extension, no-next-cursor at end, and whole-document
/// drain across limits and link ordinals.**
#[test]
fn batch_boundary_extension_last_cursor_and_whole_document_drain() {
    let mut store = Validating::new("batch-boundary");

    // 1. Limit inside `a.md` (3 findings) extends through its last finding.
    for limit in [1, 2, 3] {
        let batch = store.batch(&repairing().with_limit(limit));
        assert_eq!(
            names(&batch.rows),
            every_finding_by_path()[..3].to_vec(),
            "a batch of {limit} ends with its document"
        );
        let next = batch.next.expect("more documents remain");
        assert_eq!(next.key(), &CursorKey::repair_document("a.md"));
        let continued = store.batch(&repairing().with_limit(limit).with_after(next));
        assert_eq!(
            names(&continued.rows)[0],
            every_finding_by_path()[3],
            "the next batch of {limit} starts at the next document"
        );
    }
    let batch = store.batch(&repairing().with_limit(4));
    assert_eq!(names(&batch.rows), every_finding_by_path()[..4].to_vec());
    assert_eq!(
        batch.next.as_ref().map(Cursor::key),
        Some(&CursorKey::repair_document("b.md")),
        "a batch's cursor names the last document it covered"
    );

    // 2. No next cursor when nothing remains, even when limit lands inside last document.
    for tag in ["one", "two", "three"] {
        store.stand(&undeclared("notes/z.md", tag));
    }
    let total = every_finding_by_path().len() + 3;
    for limit in [total, total + 1, total - 1, total - 2] {
        let batch = store.batch(&repairing().with_limit(limit as u32));
        assert_eq!(batch.rows.len(), total, "a limit of {limit}");
        assert_eq!(batch.next, None, "a limit of {limit}");
    }
    let batch = store.batch(&repairing().with_limit((total - 3) as u32));
    assert_eq!(
        batch.rows.len(),
        total - 3,
        "the limit lands between documents"
    );
    assert_eq!(
        batch.next.as_ref().map(Cursor::key),
        Some(&CursorKey::repair_document("notes/d.md"))
    );
    let after_last = store.batch(&repairing().with_limit(1).with_after(Cursor::new(
        batch.snapshot.clone(),
        CursorKey::repair_document("notes/z.md"),
    )));
    assert!(
        after_last.rows.is_empty(),
        "nothing stands after the last document"
    );
    assert_eq!(after_last.next, None);

    // 3. Whole-document drain invariant with link ordinals at `a.md`.
    store.stand(&undeclared("notes/z.md", "four"));
    for (kind, ordinal, target) in [
        (FindingKind::Broken, Some(3), "three"),
        (FindingKind::Broken, None, "document"),
        (FindingKind::Broken, Some(1), "link-one"),
        (FindingKind::MissingHeading, Some(2), "link-two"),
    ] {
        let mut finding = undeclared("a.md", target);
        finding.kind = kind;
        finding.ordinal = ordinal;
        store.stand(&finding);
    }
    let whole = store.batch(&repairing().with_limit(1000)).rows;
    let at_a: Vec<_> = whole
        .iter()
        .filter(|row| row.path.as_str() == "a.md")
        .map(|row| row.target.as_deref().expect("a target"))
        .collect();
    assert_eq!(
        at_a,
        [
            "v1.2", "draft", "idea", "document", "link-one", "link-two", "three"
        ],
        "a document's findings by position, then id, across kinds"
    );
    for limit in [1, 2, 3, 4, 5, 7, 10, 14] {
        let batches = drained(&store, &repairing(), limit);
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for (at, rows) in batches.iter().enumerate() {
            let paths = documents(rows);
            assert!(!paths.is_empty(), "batch {at} of {limit} is empty");
            for path in &paths {
                assert!(
                    seen.insert((*path).to_string()),
                    "{path} is in two batches of {limit}"
                );
            }
            let last = rows.last().expect("a batch holds findings").path.as_str();
            let before = rows.iter().filter(|row| row.path.as_str() != last).count();
            assert!(
                before < limit as usize,
                "batch {at} of {limit} ran past its boundary document"
            );
            if at + 1 < batches.len() {
                assert!(
                    rows.len() >= limit as usize,
                    "batch {at} of {limit} stopped short"
                );
            }
        }
        let drained_rows: Vec<FindingRow> = batches.into_iter().flatten().collect();
        assert_eq!(drained_rows, whole, "a drain of {limit}");
    }
}

/// **A batch runs past [`MAX_PAGE`] where one document holds more selected
/// findings than that**, the declared limit of a batch's size: the boundary
/// document's tail is joined whole, its cursor names `a.md`, the next batch
/// starts at `b.md`, and a limit past the maximum is still refused.
#[test]
fn a_document_holding_more_findings_than_the_maximum_page_is_batched_whole_past_it() {
    let mut store = Validating::new("batch-past-max-page");
    let crowd = MAX_PAGE;
    record_findings(
        &mut store.store.begin_request(),
        (0..crowd).map(|at| undeclared("a.md", &format!("crowd-{at:04}"))),
    );
    let held = crowd + 3;
    assert!(held > MAX_PAGE, "the document holds more than a page");
    let maximum = u32::try_from(MAX_PAGE).expect("a page bound fits a wire limit");

    let batch = store.batch(&repairing().with_limit(maximum));
    assert_eq!(documents(&batch.rows), ["a.md"]);
    assert_eq!(
        batch.rows.len(),
        held,
        "the boundary document is read whole"
    );
    let next = batch.next.expect("more documents remain");
    assert_eq!(next.key(), &CursorKey::repair_document("a.md"));
    let continued = store.batch(&repairing().with_limit(maximum).with_after(next));
    assert_eq!(documents(&continued.rows)[0], "b.md");
    assert!(matches!(
        store.refused(&repairing().with_limit(maximum + 1)),
        PageRefusal::OutOfBound { .. }
    ));
}

/// **Fold-equivalent spellings on a case-sensitive root (`A.md` vs `a.md`)**:
/// a cursor resumes strictly after its exact path, and a batch ending on
/// `A.md`'s last finding runs no tail and pulls in nothing from `a.md`.
#[test]
fn batch_cursor_and_boundary_between_fold_equivalent_spellings() {
    let mut store = Validating::under("batch-spellings", StoredPathOrder::Sensitive);
    store.stand(&violation("A.md"));
    let whole = store.batch(&repairing().with_limit(1000));
    assert_eq!(
        documents(&whole.rows),
        [
            "A.md",
            "a.md",
            "b.md",
            "broken.md",
            "notes/c.md",
            "notes/d.md"
        ]
    );

    let first = store.batch(&repairing().with_limit(1));
    assert_eq!(
        documents(&first.rows),
        ["A.md"],
        "`a.md` is another document"
    );
    let next = first.next.expect("more remain");
    assert_eq!(next.key(), &CursorKey::repair_document("A.md"));
    let second = store.batch(&repairing().with_limit(1).with_after(next));
    assert_eq!(
        documents(&second.rows),
        ["a.md"],
        "the batch after `A.md` begins at `a.md`"
    );
    assert_eq!(second.rows.len(), 3, "`a.md` is read whole");

    let after_lower = store.batch(&repairing().with_after(Cursor::new(
        second.snapshot.clone(),
        CursorKey::repair_document("a.md"),
    )));
    assert_eq!(
        documents(&after_lower.rows)[0],
        "b.md",
        "a cursor at `a.md` does not return `A.md`, which stands before it"
    );
    for limit in [1, 2, 3, 4] {
        let rows: Vec<FindingRow> = drained(&store, &repairing(), limit)
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(rows, whole.rows, "drained {limit} at a time");
    }

    // With two findings on `A.md`, limit 2 ends on `A.md`'s last finding and runs no tail.
    store.stand(&undeclared("A.md", "second"));
    let batch = store.batch(&repairing().with_limit(1));
    assert_eq!(documents(&batch.rows), ["A.md"]);
    assert_eq!(batch.rows.len(), 2);
    let batch = store.batch(&repairing().with_limit(2));
    assert_eq!(documents(&batch.rows), ["A.md"]);
    assert_eq!(
        batch.next.as_ref().map(Cursor::key),
        Some(&CursorKey::repair_document("A.md"))
    );
    let tails = store
        .batch_plans(&repairing().with_limit(2))
        .iter()
        .filter(|ran| {
            ran.statement == norn_store::ReadStatement::Validate(ValidateStatement::DocumentTail)
        })
        .count();
    assert_eq!(tails, 0, "a limit ending `A.md` read a tail of it");
}

/// **A drain of batches matches an unpaged validate once each under every
/// selection on either root, and rule batches carry exact cited rule sets.**
#[test]
fn batch_drain_matches_validate_and_rule_selection() {
    for order in ROOTS {
        let store = Validating::with_rules_under("batch-drain", 0, order);
        for selection in requests().into_iter().chain(rule_requests()) {
            let mut expected: Vec<FindingRow> = store.rows(&selection.clone().with_limit(1000));
            expected.sort_by_key(|row| row.id);
            for limit in [1, 2, 5] {
                let batches = drained(&store, &selecting(&selection), limit);
                let rows: Vec<FindingRow> = batches.into_iter().flatten().collect();
                let ids: BTreeSet<u64> = rows.iter().map(|row| row.id).collect();
                assert_eq!(
                    ids.len(),
                    rows.len(),
                    "{selection:?} drained {limit} at a time repeated a finding under {order:?}"
                );
                assert!(
                    rows.windows(2).all(|pair| {
                        place(pair[0].path.as_str()) <= place(pair[1].path.as_str())
                    }),
                    "{selection:?} drained {limit} at a time left path order under {order:?}"
                );
                let mut drained_rows = rows;
                drained_rows.sort_by_key(|row| row.id);
                assert_eq!(
                    drained_rows, expected,
                    "{selection:?} drained {limit} at a time under {order:?}"
                );
            }
        }
        if order == StoredPathOrder::Sensitive {
            let batch = store.batch(&repairing().with_rule("tasks"));
            assert_eq!(
                names(&batch.rows),
                vec![
                    finding(FindingKind::NotOneOf, "a.md", Some("status")),
                    finding(FindingKind::NotOneOf, "a.md", Some("status")),
                    finding(FindingKind::RequiredMissing, "b.md", Some("due")),
                    finding(FindingKind::TooLong, "notes/c.md", Some("title")),
                ]
            );
            let (rows, rule_sets) = store.page_citing(&citing("tasks"));
            assert_eq!(batch.rule_sets, rule_sets);
            assert!(!batch.rule_sets.is_empty());
            let mut by_id = batch.rows.clone();
            by_id.sort_by_key(|row| row.id);
            let mut expected = rows;
            expected.sort_by_key(|row| row.id);
            assert_eq!(by_id, expected);

            let open = store.batch(&repairing().with_rule("open"));
            assert_eq!(
                documents(&open.rows),
                ["a.md", "notes/c.md"],
                "the rule `open` is cited at two documents"
            );
        }
    }
}

/// **Link metadata on batches & document tails, and continuation `Moved`
/// reporting after an intervening write.**
#[test]
fn batch_link_metadata_and_continuation_moved_generation() {
    use norn_store::{LinkAnchor, LinkFact, LinkFamily};

    let mut store = Validating::new("batch-links");
    let link =
        |family, protocol: Option<&str>, target: &str, anchor, field: Option<&str>| LinkFact {
            field: field.map(str::to_string),
            family,
            embed: false,
            protocol: protocol.map(str::to_string),
            target: target.to_string(),
            title: None,
            anchor,
            span: None,
        };
    let mut holder = crate::common::document("holder.md", "hash-holder", "a body\n");
    holder.links = vec![
        link(LinkFamily::Wikilink, None, "notes/a", None, Some("up")),
        link(LinkFamily::Markdown, Some("vault"), "notes/b", None, None),
        link(
            LinkFamily::Wikilink,
            None,
            "",
            crate::common::heading_anchor("Part"),
            None,
        ),
        link(
            LinkFamily::Wikilink,
            None,
            "notes/c",
            Some(LinkAnchor::Block {
                id: "blk".to_string(),
            }),
            None,
        ),
    ];
    {
        let mut request = store.store.begin_request();
        crate::common::write_documents(&mut request, &[holder]);
    }
    for (ordinal, target) in [(None, "the document"), (Some(9), "no such link")] {
        let mut finding = undeclared("holder.md", target);
        finding.kind = FindingKind::Broken;
        finding.ordinal = ordinal;
        store.stand(&finding);
    }

    let batch = store.batch(&repairing().with_limit(1000));
    let at_holder: Vec<_> = batch
        .rows
        .iter()
        .filter(|row| row.path.as_str() == "holder.md")
        .collect();
    let held = |target: &str| {
        let row = at_holder
            .iter()
            .find(|row| row.target.as_deref() == Some(target))
            .unwrap_or_else(|| panic!("a finding of `{target}`"));
        batch.links.get(&row.id).cloned()
    };
    let linked = |family, address: &str, field: Option<&str>| {
        Some(norn_store::FindingLink {
            field: field.map(str::to_string),
            family,
            address: address.to_string(),
        })
    };
    assert_eq!(
        held("notes/a"),
        linked(LinkFamily::Wikilink, "notes/a", Some("up"))
    );
    assert_eq!(
        held("vault://notes/b"),
        linked(LinkFamily::Markdown, "vault://notes/b", None)
    );
    assert_eq!(held("#Part"), linked(LinkFamily::Wikilink, "", None));
    assert_eq!(
        held("notes/c#^blk"),
        linked(LinkFamily::Wikilink, "notes/c", None)
    );
    assert_eq!(
        held("the document"),
        None,
        "a document's finding has no link"
    );
    assert_eq!(held("no such link"), None, "no link stands at the ordinal");
    assert_eq!(
        batch.links.len(),
        4,
        "nothing but the link findings has a link: {:?}",
        batch.links
    );

    // Cut inside the document so the tail runs and hands back the same links.
    let mut cut: Vec<_> = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let mut request = repairing().with_limit(1);
        if let Some(cursor) = after.take() {
            request = request.with_after(cursor);
        }
        let batch = store.batch(&request);
        cut.extend(
            batch
                .rows
                .iter()
                .filter(|row| row.path.as_str() == "holder.md")
                .map(|row| (row.target.clone(), batch.links.get(&row.id).cloned())),
        );
        match batch.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    let whole: Vec<_> = at_holder
        .iter()
        .map(|row| (row.target.clone(), batch.links.get(&row.id).cloned()))
        .collect();
    assert_eq!(cut, whole);

    // A write after the cursor is minted reports Moved::Generation and still resumes.
    let first = store.batch(&repairing().with_limit(1));
    assert!(first.moved.is_empty());
    let next = first.next.expect("more remain");
    store.stand(&violation("zzz.md"));
    let continued = store.batch(&repairing().with_limit(1).with_after(next));
    assert_eq!(continued.moved, vec![Moved::Generation]);
    assert_eq!(documents(&continued.rows), ["b.md"]);
}

/// How many findings `params` selects, as a validate's tally counts them:
/// the independent account of what a first batch's count must equal.
fn selected(store: &Validating, params: &RepairParams) -> u64 {
    let mut tally = validating().summarized();
    tally.predicates = params.predicates.clone();
    tally.kinds = params.kinds.clone();
    tally.severity = params.severity;
    tally.rule = params.rule.clone();
    match store
        .snapshot()
        .validate(&tally, &declared())
        .expect("a tally")
        .answer
    {
        norn_store::Validation::Summary { by_kind } => {
            by_kind.iter().map(|tally| tally.count).sum()
        }
        other => panic!("a tally answered {other:?}"),
    }
}

/// How many rows a validate's tally of everything hands back: one per kind
/// and severity something stands under.
fn tally_rows(store: &Validating) -> u64 {
    store
        .snapshot()
        .validate(&validating().summarized(), &declared())
        .expect("a tally")
        .work
        .rows_read
}

/// **First-batch remaining count, count-statement execution only on first
/// batch, and empty selections running no merged statement.**
#[test]
fn batch_remaining_count_statement_and_empty_selection() {
    let ruled = Validating::with_rules_under("batch-remaining", 3, StoredPathOrder::Sensitive);
    let selections = [
        repairing(),
        repairing().with_kinds([FindingKind::UndeclaredTag]),
        repairing().with_severity(Severity::Error),
        repairing().with_rule("tasks"),
        repairing().with_predicates([Predicate::path("notes/**")]),
        repairing().with_predicates([Predicate::equal_to("stauts", "open")]),
    ];
    for params in &selections {
        let total = selected(&ruled, params);
        for limit in [1, 2, 5, 1000] {
            let first = ruled.batch(&params.clone().with_limit(limit));
            assert_eq!(
                first.remaining,
                Some(total - first.rows.len() as u64),
                "a limit of {limit} over {params:?}"
            );
            assert_eq!(
                first.remaining == Some(0),
                first.next.is_none(),
                "nothing remains exactly when no cursor is minted: {params:?}, {limit}"
            );
            if let Some(next) = first.next {
                let rest = ruled.batch(&params.clone().with_limit(limit).with_after(next));
                assert_eq!(rest.remaining, None, "a continuation counts nothing");
            }
        }
    }
    assert!(selected(&ruled, &selections[5]) == 0);

    let store = Validating::new("batch-count-and-empty");
    let tallies = |plans: &[ValidatePlan]| {
        plans
            .iter()
            .filter(|plan| {
                plan.statement == norn_store::ReadStatement::Validate(ValidateStatement::Summary)
            })
            .count()
    };
    let first = store.batch_plans(&repairing().with_limit(1));
    assert_eq!(tallies(&first), 1, "a first batch counts once");
    let next = store
        .batch(&repairing().with_limit(1))
        .next
        .expect("more remain");
    let continued = store.batch_plans(&repairing().with_limit(1).with_after(next));
    assert_eq!(tallies(&continued), 0, "a continuation counts nothing");

    let counted = store.batch(&repairing().with_limit(1000));
    assert_eq!(
        counted.work.rows_read,
        7 + tally_rows(&store),
        "the findings the batch read and the tallies the count read"
    );

    let unknown_key = repairing().with_predicates([Predicate::equal_to("stauts", "open")]);
    let empty = store.batch(&unknown_key);
    assert!(empty.rows.is_empty());
    assert_eq!(empty.next, None);
    assert_eq!(empty.unsatisfied.len(), 1);
    assert_eq!(empty.work.rows_read, 0);
    for plan in store.batch_plans(&unknown_key) {
        assert!(
            !matches!(
                plan.statement,
                norn_store::ReadStatement::Validate(
                    ValidateStatement::MergedPage | ValidateStatement::DocumentTail
                )
            ),
            "a merged statement ran: {plan:?}"
        );
    }
    let none = store.batch(&repairing().with_predicates([Predicate::path("nowhere/**")]));
    assert!(none.rows.is_empty());
    assert_eq!(none.next, None);
}

// ---- refusals ----

/// **Refusals and cursor validation on one shared fixture**: page bounds,
/// unknown rule, unpinned declaration, and cross-verb / forged cursors.
#[test]
fn batch_refusals_and_cursor_validation() {
    let store = Validating::new("batch-refused");
    for limit in [0, u32::MAX] {
        assert!(
            matches!(
                store.refused(&repairing().with_limit(limit)),
                PageRefusal::OutOfBound { .. }
            ),
            "a limit of {limit}"
        );
    }
    assert_eq!(
        store.refused(&repairing().with_rule("nonesuch")),
        PageRefusal::UnknownRule {
            rule: "nonesuch".to_string()
        }
    );
    assert_eq!(
        store
            .snapshot()
            .repair_batch(
                &RepairSelection::from(&repairing()),
                &norn_store::ContentModel::under("another-schema"),
            )
            .expect_err("the declaration is not the pinned one"),
        PageRefusal::DeclarationNotPinned {
            declared_under: Some("another-schema".to_string()),
            pinned: Some(VALIDATE_SCHEMA.to_string()),
        }
    );

    let reading = store.batch(&repairing()).snapshot;
    for (key, rows) in [
        (
            CursorKey::finding(FindingKind::UndeclaredTag, "a.md", None, 1),
            PagedRows::Finding,
        ),
        (
            CursorKey::document(
                Sort::new(SortKey::path(), Direction::Ascending),
                None,
                "a.md",
            ),
            PagedRows::Document,
        ),
        (
            CursorKey::document_finding("a.md", None, FindingKind::UndeclaredTag, 1),
            PagedRows::DocumentFinding,
        ),
    ] {
        assert_eq!(
            store.refused(&repairing().with_after(Cursor::new(reading.clone(), key))),
            PageRefusal::CursorNotTaken {
                cursor: rows,
                paged: PagedRows::RepairDocument,
            }
        );
    }
    let forged = Cursor::new(
        norn_wire::Snapshot::new(
            reading.epoch.clone(),
            reading.generation,
            Some(VALIDATE_SCHEMA.to_string()),
            None,
        ),
        CursorKey::repair_document("a.md"),
    );
    assert_eq!(
        store.refused(&repairing().with_after(forged)),
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::RepairDocument,
            paged: PagedRows::RepairDocument,
        }
    );
    let minted = store
        .batch(&repairing().with_limit(1))
        .next
        .expect("more remain");
    assert_eq!(
        store
            .snapshot()
            .validate(&validating().with_after(minted), &declared())
            .expect_err("a repair cursor is no validate's"),
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::RepairDocument,
            paged: PagedRows::Finding,
        }
    );
    assert_eq!(
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::Finding,
            paged: PagedRows::RepairDocument,
        }
        .to_string(),
        "the cursor names a position among findings, and the request pages a repair's documents"
    );
}

// ---- the plan bars ----

/// The tail of one document, from a finding's position and id on: the
/// equality on both path columns, then the row-value seek past them.
const TAIL_SEEK: &str = "(vault_schema_fingerprint=? AND kind=? AND path=? AND path=? AND \
     (position,rowid)>(?,?))";

/// That seek at one severity.
const TAIL_SEVERITY_SEEK: &str = "(vault_schema_fingerprint=? AND kind=? AND severity=? AND \
     path=? AND path=? AND (position,rowid)>(?,?))";

/// A rule's tail of one document.
const RULE_TAIL_SEEK: &str = "(vault_schema_fingerprint=? AND rule=? AND kind=? AND path=? AND \
     path=? AND (position,finding)>(?,?))";

/// A rule's tail of one document at one severity.
const RULE_TAIL_SEVERITY_SEEK: &str = "(vault_schema_fingerprint=? AND rule=? AND kind=? AND \
     severity=? AND path=? AND path=? AND (position,finding)>(?,?))";

/// The same seek bounded above by a path part's folded range.
const RULE_RANGE_SEEK: &str = "(vault_schema_fingerprint=? AND rule=? AND kind=? AND \
     (path,path,position,finding)>(?,?,?,?) AND path<?)";

/// Judge a merged statement no document part drives: `arms` seeks of `index`
/// under `constraint` on `table` (aliased `alias`), merged where more than one
/// kind is read, with nothing read end to end and nothing sorted.
fn judge_merge(
    statement: &QueryPlan,
    (table, alias): (&str, &str),
    index: &str,
    constraint: &str,
    arms: usize,
) {
    statement.assert_no_full_scan();
    statement.assert_no_temp_btree();
    let merged = statement
        .rows()
        .iter()
        .any(|row| row.detail == "MERGE (UNION ALL)");
    assert_eq!(
        merged,
        arms > 1,
        "{arms} arms: {:?}\nemitted SQL: {}",
        statement.rows(),
        statement.sql()
    );
    let seeks = rows_of(statement, alias);
    seeks.assert_searches_through(table, Access::Index(index));
    seeks.assert_search_constraint(table, constraint);
    assert_eq!(
        seeks.searches_of(table).len(),
        arms,
        "one seek per kind read: {:?}\nemitted SQL: {}",
        statement.rows(),
        statement.sql()
    );
    // Each arm reaches its finding's link through two unique seeks, behind
    // the arm's own, so the joins neither scan nor reorder what the merge
    // hands back.
    for (alias, table, index, constraint) in [
        ("dl", "documents", "documents_path", "(path=?)"),
        (
            "lk",
            "links",
            "links_document_ordinal",
            "(document=? AND ordinal=?)",
        ),
    ] {
        let joined = rows_of(statement, alias);
        joined.assert_searches_through(table, Access::Index(index));
        joined.assert_search_constraint(table, constraint);
        assert_eq!(
            joined.searches_of(table).len(),
            arms,
            "one seek of `{table}` per kind read: {:?}\nemitted SQL: {}",
            statement.rows(),
            statement.sql()
        );
    }
}

/// The kinds a request names, or all, as the registry counts them.
fn kinds_in(params: &RepairParams) -> usize {
    if params.kinds.is_empty() {
        FindingKind::ALL.len()
    } else {
        params.kinds.len()
    }
}

/// One request and the seeks its merged statements carry: the table and alias
/// the arms read, the index they seek, and the constraint of a merged page
/// and of a document's tail.
struct Seeks {
    params: RepairParams,
    table: (&'static str, &'static str),
    index: &'static str,
    page: &'static str,
    tail: &'static str,
}

const FINDINGS: (&str, &str) = ("findings", "f");
const RULES: (&str, &str) = ("finding_rules", "fr");

/// The requests the bars judge, each reading a document of several findings
/// first so that a batch of one is cut inside it: no narrowing and each
/// severity, a rule alone and with a severity, and one kind, which is one arm
/// and no merge. A request names one severity or none, so the severity list is
/// never several.
fn seeks() -> Vec<Seeks> {
    let unnarrowed = |params: RepairParams, index, page, tail| Seeks {
        params,
        table: FINDINGS,
        index,
        page,
        tail,
    };
    let ruled = |params: RepairParams, index, page, tail| Seeks {
        params,
        table: RULES,
        index,
        page,
        tail,
    };
    vec![
        unnarrowed(repairing(), KIND_INDEX, KIND_SEEK, TAIL_SEEK),
        unnarrowed(
            repairing().with_severity(Severity::Error),
            SEVERITY_INDEX,
            SEVERITY_SEEK,
            TAIL_SEVERITY_SEEK,
        ),
        unnarrowed(
            repairing().with_severity(Severity::Warning),
            SEVERITY_INDEX,
            SEVERITY_SEEK,
            TAIL_SEVERITY_SEEK,
        ),
        unnarrowed(
            repairing().with_kinds([FindingKind::UndeclaredTag]),
            KIND_INDEX,
            KIND_SEEK,
            TAIL_SEEK,
        ),
        ruled(
            repairing().with_rule("tasks"),
            RULE_KIND_INDEX,
            RULE_KIND_SEEK,
            RULE_TAIL_SEEK,
        ),
        ruled(
            repairing()
                .with_rule("tasks")
                .with_severity(Severity::Error),
            RULE_SEVERITY_INDEX,
            RULE_SEVERITY_SEEK,
            RULE_TAIL_SEVERITY_SEEK,
        ),
    ]
}

/// A batch of one over the rule suite's fixture reads a merged page, the tail
/// of the document it is cut inside, and a probe past it.
fn plans_of_a_cut_batch(store: &Validating, params: &RepairParams) -> Vec<ValidatePlan> {
    store.batch_plans(&params.clone().with_limit(1))
}

/// **Batch plan bars on either root**: merged page, document tail, and
/// document-part-driven merged page, with rewritten-plan and index-drop
/// negative controls.
#[test]
fn batch_plan_bars_cover_merged_page_document_tail_and_driven_reads() {
    for order in ROOTS {
        let mut store = Validating::with_rules_under("batch-plan", 0, order);
        a_merged_page_merges_one_seek_per_kind(&store);
        a_documents_tail_merges_one_seek_per_kind_at_one_path(&store);
        if order == StoredPathOrder::Sensitive {
            for (params, seeked) in [
                (repairing().with_predicates([Predicate::tag("draft")]), "f"),
                (
                    repairing()
                        .with_rule("tasks")
                        .with_predicates([Predicate::equal_to("status", "open")]),
                    "fr",
                ),
            ] {
                let plans = store.batch_plans(&params.clone().with_limit(1));
                let merged = plans_of(&plans, ValidateStatement::MergedPage);
                assert!(!merged.is_empty(), "{params:?} read no merged page");
                for page in merged {
                    judge_ordered(&page, seeked);
                    assert!(
                        !page.sql().contains("UNION ALL"),
                        "a merged page a part drives read the part's documents per kind: {}",
                        page.sql()
                    );
                }
                for tail in plans_of(&plans, ValidateStatement::DocumentTail) {
                    tail.assert_no_full_scan();
                    assert!(
                        tail.rows().iter().all(|row| row.detail != "CO-ROUTINE dv"),
                        "a document's tail was driven: {:?}",
                        tail.rows()
                    );
                }
            }
        }

        store.drop_index(KIND_INDEX);
        let dropped_plans = plans_of_a_cut_batch(&store, &repairing());
        let page = plans_of(&dropped_plans, ValidateStatement::MergedPage).remove(0);
        failure_of(
            &format!("{KIND_INDEX} dropped (merged page) under {order:?}"),
            || {
                judge_merge(
                    &page,
                    FINDINGS,
                    KIND_INDEX,
                    KIND_SEEK,
                    FindingKind::ALL.len(),
                )
            },
        );
        let tail = plans_of(&dropped_plans, ValidateStatement::DocumentTail).remove(0);
        failure_of(
            &format!("{KIND_INDEX} dropped (document tail) under {order:?}"),
            || {
                judge_merge(
                    &tail,
                    FINDINGS,
                    KIND_INDEX,
                    TAIL_SEEK,
                    FindingKind::ALL.len(),
                )
            },
        );
    }
}

/// [`batch_plan_bars_cover_merged_page_document_tail_and_driven_reads`]:
/// merged-page plan bar and rewritten-plan controls.
fn a_merged_page_merges_one_seek_per_kind(store: &Validating) {
    for seeks in seeks() {
        let arms = kinds_in(&seeks.params);
        let plans = plans_of_a_cut_batch(store, &seeks.params);
        let pages = plans_of(&plans, ValidateStatement::MergedPage);
        assert_eq!(pages.len(), 2, "the first page and the probe");
        for page in &pages {
            judge_merge(page, seeks.table, seeks.index, seeks.page, arms);
        }
    }
    for glob in ["**/*.md", "notes/**", "*.md", "NOTES/**"] {
        let ranged = repairing().with_predicates([Predicate::path(glob)]);
        for page in plans_of(
            &plans_of_a_cut_batch(store, &ranged),
            ValidateStatement::MergedPage,
        ) {
            judge_merge(
                &page,
                FINDINGS,
                KIND_INDEX,
                KIND_RANGE_SEEK,
                kinds_in(&ranged),
            );
        }
    }
    let ranged = repairing()
        .with_rule("tasks")
        .with_predicates([Predicate::path("*.md")]);
    for page in plans_of(
        &plans_of_a_cut_batch(store, &ranged),
        ValidateStatement::MergedPage,
    ) {
        judge_merge(
            &page,
            RULES,
            RULE_KIND_INDEX,
            RULE_RANGE_SEEK,
            kinds_in(&ranged),
        );
    }
    let (_, next) = {
        let first = store.batch(&repairing().with_limit(1));
        (first.rows, first.next.expect("more remain"))
    };
    let continued = repairing().with_limit(1).with_after(next);
    for page in plans_of(
        &store.batch_plans(&continued),
        ValidateStatement::MergedPage,
    ) {
        judge_merge(
            &page,
            FINDINGS,
            KIND_INDEX,
            KIND_SEEK,
            FindingKind::ALL.len(),
        );
    }

    let page = plans_of(
        &plans_of_a_cut_batch(store, &repairing()),
        ValidateStatement::MergedPage,
    )
    .remove(0);
    let sorted = rewritten(&page, |detail| {
        if detail == "MERGE (UNION ALL)" {
            "USE TEMP B-TREE FOR ORDER BY".to_string()
        } else {
            detail.to_string()
        }
    });
    failure_of("a merged page that sorts", || {
        judge_merge(
            &sorted,
            FINDINGS,
            KIND_INDEX,
            KIND_SEEK,
            FindingKind::ALL.len(),
        )
    });
    let unmerged = rewritten(&page, |detail| {
        if detail == "MERGE (UNION ALL)" {
            "COMPOUND QUERY".to_string()
        } else {
            detail.to_string()
        }
    });
    failure_of("a statement that merges nothing", || {
        judge_merge(
            &unmerged,
            FINDINGS,
            KIND_INDEX,
            KIND_SEEK,
            FindingKind::ALL.len(),
        )
    });
}

/// [`batch_plan_bars_cover_merged_page_document_tail_and_driven_reads`]:
/// document-tail plan bar and rewritten-plan controls.
fn a_documents_tail_merges_one_seek_per_kind_at_one_path(store: &Validating) {
    for seeks in seeks() {
        let arms = kinds_in(&seeks.params);
        let plans = plans_of_a_cut_batch(store, &seeks.params);
        let tails = plans_of(&plans, ValidateStatement::DocumentTail);
        assert_eq!(tails.len(), 1, "{:?}", seeks.params);
        judge_merge(&tails[0], seeks.table, seeks.index, seeks.tail, arms);
    }
    for glob in ["**/*.md", "*.md", "notes/**"] {
        let ranged = repairing().with_predicates([Predicate::path(glob)]);
        for tail in plans_of(
            &plans_of_a_cut_batch(store, &ranged),
            ValidateStatement::DocumentTail,
        ) {
            judge_merge(&tail, FINDINGS, KIND_INDEX, TAIL_SEEK, kinds_in(&ranged));
        }
    }

    let tail = plans_of(
        &plans_of_a_cut_batch(store, &repairing()),
        ValidateStatement::DocumentTail,
    )
    .remove(0);
    let sorted = rewritten(&tail, |detail| {
        if detail == "MERGE (UNION ALL)" {
            "USE TEMP B-TREE FOR ORDER BY".to_string()
        } else {
            detail.to_string()
        }
    });
    failure_of("a tail that sorts", || {
        judge_merge(
            &sorted,
            FINDINGS,
            KIND_INDEX,
            TAIL_SEEK,
            FindingKind::ALL.len(),
        )
    });
    let short = rewritten(&tail, |detail| {
        detail.replace(" AND (position,rowid)>(?,?)", "")
    });
    failure_of("a tail that seeks from no position", || {
        judge_merge(
            &short,
            FINDINGS,
            KIND_INDEX,
            TAIL_SEEK,
            FindingKind::ALL.len(),
        )
    });
    let unpinned = rewritten(&tail, |detail| detail.replace(" AND path=? AND path=?", ""));
    failure_of("a tail that pins no path", || {
        judge_merge(
            &unpinned,
            FINDINGS,
            KIND_INDEX,
            TAIL_SEEK,
            FindingKind::ALL.len(),
        )
    });
}

// ---- the work bar ----

/// What the batch `batches` batches into `params` costs, read at `limit`.
fn batch_work(
    store: &Validating,
    params: &RepairParams,
    limit: u32,
    batches: usize,
) -> ValidateWork {
    let mut after: Option<Cursor> = None;
    for _ in 0..batches {
        let mut request = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            request = request.with_after(cursor);
        }
        after = Some(
            store
                .batch(&request)
                .next
                .expect("the drain reaches the batch it is judged at"),
        );
    }
    let mut request = params.clone().with_limit(limit);
    if let Some(cursor) = after {
        request = request.with_after(cursor);
    }
    store.batch(&request).work
}

impl Validating {
    /// [`Validating::with_rules_under`] with one more finding over each bulk
    /// document: a closed-set breach at error citing `tasks`.
    fn with_tasks_in_the_bulk_under(label: &str, bulk: usize, order: StoredPathOrder) -> Self {
        let mut validating_store = Self::with_rules_under(label, bulk, order);
        record_findings(
            &mut validating_store.store.begin_request(),
            (0..bulk).map(|at| {
                super::judged(
                    FindingKind::NotOneOf,
                    Severity::Error,
                    &format!("bulk/{at:04}.md"),
                    Some("status"),
                    &["tasks"],
                    Some("filed"),
                )
            }),
        );
        validating_store
    }
}

/// How many bulk documents stand after a deep cursor: the batch's and the
/// one its probe reads past it.
const LEFT_IN_THE_BULK: usize = 4;

/// What a batch of `params` costs continuing from a cursor at `after`, minted
/// on the snapshot a first batch was answered from: its work, and the paths
/// it covers.
fn continued_from(
    store: &Validating,
    params: &RepairParams,
    after: &str,
) -> (ValidateWork, Vec<String>, bool) {
    let first = store.batch(params);
    let cursor = Cursor::new(first.snapshot, CursorKey::repair_document(after));
    let batch = store.batch(&params.clone().with_after(cursor));
    let paths = documents(&batch.rows)
        .into_iter()
        .map(str::to_string)
        .collect();
    (batch.work, paths, batch.next.is_some())
}

/// **Work-scaling bars on either root**: a batch costs the batch not the vault,
/// a deep continuation costs the batch not what stands before its cursor, and
/// a driven continuation costs its batch not the matched set (NORN-390), each
/// paired with an index-drop negative control.
#[test]
fn batch_work_scales_with_batch_not_vault_or_matched_set() {
    for order in ROOTS {
        // 1. Batch costs the batch, not the vault (35 vs 150).
        {
            let small = Validating::with_rules_under("batch-work-small", 35, order);
            let mut large = Validating::with_rules_under("batch-work-large", 150, order);
            let broad = [
                repairing(),
                repairing().with_kinds([FindingKind::UndeclaredTag]),
                repairing().with_rule("bulk"),
                repairing().with_predicates([Predicate::path("**/*.md")]),
                repairing().with_severity(Severity::Warning),
            ];
            let narrowed = [
                repairing().with_predicates([Predicate::path("notes/**")]),
                repairing().with_predicates([Predicate::path("a.md")]),
            ];
            let judge = |large: &Validating, params: &RepairParams| {
                for batches in [1, 4] {
                    let (at_small, at_large) = (
                        batch_work(&small, params, 5, batches),
                        batch_work(large, params, 5, batches),
                    );
                    assert_eq!(
                        at_small, at_large,
                        "batch {batches} of {params:?} grew with the vault under {order:?}"
                    );
                    assert_eq!(
                        (at_large.sorts, at_large.full_scan_steps),
                        (0, 0),
                        "batch {batches} of {params:?} sorted or scanned under {order:?}: {at_large:?}"
                    );
                }
            };
            for params in &broad {
                judge(&large, params);
            }
            for params in &narrowed {
                let (at_small, at_large) = (
                    batch_work(&small, params, 5, 0),
                    batch_work(&large, params, 5, 0),
                );
                assert_eq!(
                    at_small, at_large,
                    "the first batch of {params:?} grew with the vault under {order:?}"
                );
                assert_eq!((at_large.sorts, at_large.full_scan_steps), (0, 0));
            }
            let (at_small, at_large) = (
                batch_work(&small, &broad[0], 5, 0),
                batch_work(&large, &broad[0], 5, 0),
            );
            assert!(
                at_large.vm_steps > at_small.vm_steps,
                "a first batch that counts the bulk costs no more beside it under {order:?}: \
                 {at_small:?} against {at_large:?}"
            );

            large.drop_index(KIND_INDEX);
            failure_of(&format!("{KIND_INDEX} dropped under {order:?}"), || {
                judge(&large, &broad[1])
            });
        }

        // 2. Deep continuation costs the batch, not what stands before its cursor (30 vs 150).
        {
            let (fewer, more) = (30, 150);
            let deep = |bulk: usize| format!("bulk/{:04}.md", bulk - LEFT_IN_THE_BULK - 1);
            let small = Validating::with_tasks_in_the_bulk_under("batch-deep-small", fewer, order);
            let mut large =
                Validating::with_tasks_in_the_bulk_under("batch-deep-large", more, order);
            let tasks = || repairing().with_rule("tasks").with_limit(3);
            let by_kind = tasks().with_kinds([FindingKind::NotOneOf]);
            let in_the_bulk = [
                by_kind.clone(),
                tasks().with_severity(Severity::Error),
                tasks().with_predicates([Predicate::path("bulk/**")]),
                tasks().with_predicates([Predicate::path("BULK/**")]),
            ];
            let judge = |large: &Validating, params: &RepairParams, after: [&str; 2]| {
                let (at_small, small_paths, _) = continued_from(&small, params, after[0]);
                let (at_large, large_paths, more_remain) = continued_from(large, params, after[1]);
                assert_eq!(
                    at_small, at_large,
                    "a continuation of {params:?} grew with what stands before its cursor under \
                     {order:?}"
                );
                assert_eq!(
                    small_paths.len(),
                    large_paths.len(),
                    "a continuation of {params:?} covered other documents at the two sizes"
                );
                (at_large, large_paths, more_remain)
            };
            for params in &in_the_bulk {
                let (at_large, paths, more_remain) =
                    judge(&large, params, [&deep(fewer), &deep(more)]);
                assert_eq!(
                    (at_large.sorts, at_large.full_scan_steps),
                    (0, 0),
                    "a continuation of {params:?} sorted or scanned under {order:?}: {at_large:?}"
                );
                let folds = order == StoredPathOrder::AsciiCaseInsensitive;
                if params.predicates == [Predicate::path("BULK/**")] && !folds {
                    assert!(
                        paths.is_empty(),
                        "{params:?} admits nothing under {order:?}"
                    );
                } else {
                    assert!(
                        !paths.is_empty()
                            && paths.len() < LEFT_IN_THE_BULK
                            && paths.iter().all(|path| path.starts_with("bulk/"))
                            && more_remain,
                        "a continuation of {params:?} covers bulk documents and leaves more under \
                         {order:?}: {paths:?}"
                    );
                }
            }
            let driven = tasks().with_predicates([Predicate::equal_to("status", "open")]);
            let (_, paths, _) = judge(&large, &driven, ["a.md", "a.md"]);
            assert_eq!(
                paths,
                ["notes/c.md"],
                "the part's matched documents after `a.md`"
            );

            large.drop_index(RULE_KIND_INDEX);
            failure_of(
                &format!("{RULE_KIND_INDEX} dropped under {order:?}"),
                || {
                    judge(&large, &by_kind, [&deep(fewer), &deep(more)]);
                },
            );
        }

        // 3. Driven continuation costs its batch, not the matched set (40 vs 160).
        {
            let (fewer, more) = (40, 160);
            let small = Validating::with_matched_bulk_under("batch-matched-small", fewer, order);
            let mut large = Validating::with_matched_bulk_under("batch-matched-large", more, order);
            for (shape, part) in drained_parts(FindingKind::UndeclaredTag) {
                for selected in [
                    repairing(),
                    repairing().with_kinds([FindingKind::UndeclaredTag]),
                    repairing().with_rule("tasks"),
                ] {
                    let params = selected.with_limit(3).with_predicates(part.clone());
                    for after in [
                        ["bulk/0001.md", "bulk/0001.md"],
                        [
                            &format!("bulk/{:04}.md", fewer - LEFT_IN_THE_BULK - 1),
                            &format!("bulk/{:04}.md", more - LEFT_IN_THE_BULK - 1),
                        ],
                    ] {
                        let (at_small, small_paths, _) = continued_from(&small, &params, after[0]);
                        let (at_large, large_paths, _) = continued_from(&large, &params, after[1]);
                        assert_eq!(
                            at_small, at_large,
                            "a continuation after {after:?} a {shape:?} part drives grew with the \
                             documents it matched under {order:?}: {params:?}"
                        );
                        assert_eq!(small_paths.len(), large_paths.len());
                        assert!(
                            !large_paths.is_empty()
                                && large_paths.iter().all(|path| path.starts_with("bulk/")),
                            "a continuation of {params:?} covers bulk documents: {large_paths:?}"
                        );
                        assert_eq!(
                            at_large.full_scan_steps, 0,
                            "a continuation of {params:?} stepped through a full scan under {order:?}"
                        );
                    }
                }
            }

            large.drop_index("document_fields_raw");
            let equality = repairing()
                .with_limit(3)
                .with_predicates([Predicate::equal_to("status", "open")]);
            let deep = [
                format!("bulk/{:04}.md", fewer - LEFT_IN_THE_BULK - 1),
                format!("bulk/{:04}.md", more - LEFT_IN_THE_BULK - 1),
            ];
            failure_of(
                &format!("document_fields_raw dropped under {order:?}"),
                || {
                    assert_eq!(
                        continued_from(&small, &equality, &deep[0]).0,
                        continued_from(&large, &equality, &deep[1]).0
                    )
                },
            );
        }
    }
}
