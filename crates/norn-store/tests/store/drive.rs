//! Which part drives a page no part drives in its order, judged by what a
//! drain costs on the snapshot — the drive's own statements included — and by
//! what it answers.
//!
//! The fixture is one vault read by all three verbs: `size` documents under
//! `bulk/`, each with an undeclared-tag warning standing over it, every
//! [`SPREAD`]th — or [`SPARSE`]th — of them matched by every part of
//! [`spread_parts`] and the rest by none, beside the one document the matched
//! ones link to. So the matched set is a fixed fraction of the vault, spread
//! evenly through it, and a drain's cost per matched document reads whether
//! the drain is linear in the vault.

use std::sync::Arc;

use crate::common::{DAY, Scratch, document, on_the_day, unread_block, write_documents};
use crate::find::{map, plan_of, request, sorted, string};
use norn_store::{
    ContentModel, FieldOrder, FindPlan, FindStatement, FindingFacts, FrontmatterValue,
    LexicalQuery, LinkFact, LinkFamily, NULL_SKIP_CEILING, PartialText, ReadFilter, ReadStatement,
    RepairSelection, Snapshot, SnapshotReader, Store, StoredPathOrder, SuffixKey, TagFact,
    TagSource, ValidateStatement, Validation,
};
use norn_wire::{
    ApplyMode, CountParams, Cursor, Direction, FindParams, FindingKind, Predicate, RepairParams,
    ResolutionTarget, Severity, SortKey, ValidateParams, VaultAddress, VaultName,
};

// ---- fixtures ----

/// The fingerprint of the schema the fixture pins.
const DRIVE_SCHEMA: &str = "drive-schema";

/// One document in this many is matched.
const SPREAD: usize = 4;

/// The document every matched one links to.
const TARGET: &str = "target";

fn declared() -> ContentModel {
    ContentModel::under(DRIVE_SCHEMA).declare("status")
}

fn vault() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

/// The path of the `at`th bulk document.
fn bulk(at: usize) -> String {
    format!("bulk/{at:05}.md")
}

/// An undeclared-tag warning on the document at `at`.
fn warning(at: &str) -> FindingFacts {
    let mut finding = unread_block(at);
    finding.kind = FindingKind::UndeclaredTag;
    finding.severity = Severity::Warning;
    finding.target = Some("spread".to_string());
    finding.message = "`spread` is not a declared tag".to_string();
    finding.detail = None;
    finding
}

/// A document every part of [`spread_parts`] admits, at `at`: `status: open`,
/// the key `noted`, the word `marked` in its body and a wikilink to
/// [`TARGET`]. A document no part admits holds `status: zzz`, a plain body
/// and no link.
fn spread_document(at: &str, matched: bool, declared: &ContentModel) -> norn_store::DocumentFacts {
    if !matched {
        return document(at, &format!("hash-{at}"), "a plain body\n")
            .with_frontmatter(Some(map(vec![("status", string("zzz"))])), declared);
    }
    let mut facts = document(at, &format!("hash-{at}"), "a marked body\n").with_frontmatter(
        Some(map(vec![
            ("status", string("open")),
            ("noted", string("yes")),
        ])),
        declared,
    );
    facts.links.push(LinkFact {
        field: None,
        family: LinkFamily::Wikilink,
        embed: false,
        protocol: None,
        target: TARGET.to_string(),
        title: None,
        anchor: None,
        span: None,
    });
    facts
}

/// A store holding `size` bulk documents, those `matched` names matched, each
/// with a warning, beside [`TARGET`], and the read handle its snapshots are
/// established on.
struct Spread {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
    /// The documents under `bulk/`.
    size: usize,
    /// The matched documents' paths, in the answer's path order: where only
    /// some documents hold a warning, the matched ones that do.
    matched: Vec<String>,
}

impl Spread {
    /// Every `spread`th of `size` documents matched, from the first.
    fn every(label: &str, size: usize, spread: usize) -> Self {
        Self::matching(label, size, |at| at % spread == 0)
    }

    /// Every [`SPREAD`]th of `size` documents matched, from the first.
    fn even(label: &str, size: usize) -> Self {
        Self::every(label, size, SPREAD)
    }

    fn matching(label: &str, size: usize, matched: impl Fn(usize) -> bool) -> Self {
        Self::warned(label, 0, size, |_| 1, matched)
    }

    /// `size` documents, every one matched, of which only every `gap`th, from
    /// the first, holds a warning: the kind a page selects is sparse among
    /// the documents its part keeps. The matched paths are the warned ones,
    /// which are what a drain answers.
    fn sparse_kind(label: &str, size: usize, gap: usize) -> Self {
        let warned = |at: usize| at.is_multiple_of(gap);
        let mut spread = Self::warned(label, 0, size, |at| usize::from(warned(at)), |_| true);
        spread.matched = (0..size).filter(|&at| warned(at)).map(bulk).collect();
        spread
    }

    /// `size` documents, those `matched` names matched and the `at`th with
    /// `warnings(at)` warnings standing over it, beside `pads` no part
    /// matches standing before them in the answer's path order, each with
    /// one warning.
    fn warned(
        label: &str,
        pads: usize,
        size: usize,
        warnings: impl Fn(usize) -> usize,
        matched: impl Fn(usize) -> bool,
    ) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open_under(StoredPathOrder::Sensitive);
        store
            .begin_request()
            .pin_vault_schema(DRIVE_SCHEMA.as_bytes(), DRIVE_SCHEMA)
            .expect("pinning the fixture's schema");
        let declared = declared();
        let mut documents = vec![document(
            &format!("{TARGET}.md"),
            "hash-target",
            "the target\n",
        )];
        let pads: Vec<String> = (0..pads).map(|at| format!("a-pad/{at:03}.md")).collect();
        documents.extend(
            pads.iter()
                .map(|path| spread_document(path, false, &declared)),
        );
        let mut paths = Vec::new();
        for at in 0..size {
            let path = bulk(at);
            if matched(at) {
                paths.push(path.clone());
            }
            documents.push(spread_document(&path, matched(at), &declared));
        }
        let mut request = store.begin_request();
        write_documents(&mut request, &documents);
        let counted = pads
            .into_iter()
            .map(|path| (path, 1))
            .chain((0..size).map(|at| (bulk(at), warnings(at))));
        for (path, warnings) in counted {
            for _ in 0..warnings {
                request
                    .record_finding(&warning(&path))
                    .expect("recording a warning");
            }
        }
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Spread {
            _scratch: scratch,
            store,
            reader,
            size,
            matched: paths,
        }
    }

    /// This vault with an unreadable-frontmatter error standing over each
    /// bulk document `at` names besides its warnings: a second kind, which a
    /// repair of both reads as an arm of its own.
    fn with_unreadable(mut self, at: impl Fn(usize) -> bool) -> Self {
        let mut request = self.store.begin_request();
        for path in (0..self.size).filter(|&document| at(document)).map(bulk) {
            request
                .record_finding(&unread_block(&path))
                .expect("recording an unreadable frontmatter");
        }
        self
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }
}

/// The parts no page drives in its order, each admitting exactly the matched
/// documents, beside the name a failure gives it: a range, a full-text match,
/// a links-to part and a membership of more than sixteen values.
fn spread_parts() -> Vec<(&'static str, Predicate)> {
    let mut members = vec!["open".to_string()];
    members.extend((0..16).map(|at| format!("v{at:02}")));
    vec![
        ("a range", Predicate::before("status", "p")),
        ("a full-text match", Predicate::matches("marked")),
        (
            "a links-to part",
            Predicate::links_to(ResolutionTarget::new(TARGET).expect("a target")),
        ),
        (
            "a membership of seventeen values",
            Predicate::in_any("status", members),
        ),
    ]
}

/// The control: an equality, which drives every path page in its order.
fn control() -> (&'static str, Predicate) {
    ("an equality", Predicate::equal_to("status", "open"))
}

/// The pages a find narrowed by no part in its order reads, beside the name a
/// failure gives each: the path ascending by each part of [`spread_parts`],
/// the path descending by a presence — which keeps its documents in the
/// path's order ascending only — and a field's order by a presence.
fn find_drains() -> Vec<(String, FindParams)> {
    let mut drains: Vec<(String, FindParams)> = spread_parts()
        .into_iter()
        .map(|(name, part)| {
            (
                format!("a path page by {name}"),
                request().with_predicates([part]),
            )
        })
        .collect();
    drains.push((
        "a path page descending by a presence".to_string(),
        sorted(SortKey::path(), Direction::Descending).with_predicates([Predicate::has("noted")]),
    ));
    drains.push((
        "a field's page by a presence".to_string(),
        sorted(SortKey::field("status"), Direction::Ascending)
            .with_predicates([Predicate::has("noted")]),
    ));
    drains
}

// ---- drains ----

/// What a drain answered and what it cost: the paths of its rows, in order,
/// and the VM steps every statement its snapshots ran took.
struct Drained {
    paths: Vec<String>,
    vm_steps: u64,
    /// The steps the first page's snapshot took, of `vm_steps`.
    first_vm_steps: u64,
}

/// Every page of a find of `params`, `limit` rows at a time.
fn find_drain(spread: &Spread, params: &FindParams, limit: u32) -> Drained {
    let (mut paths, mut vm_steps, mut first_vm_steps) = (Vec::new(), 0, None);
    let mut after: Option<Cursor> = None;
    loop {
        let mut page = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            page = page.with_after(cursor);
        }
        let snapshot = spread.snapshot();
        let found = snapshot
            .find(&page, &declared())
            .unwrap_or_else(|refusal| panic!("a find of {page:?}: {refusal}"));
        vm_steps += snapshot.counters().vm_steps();
        first_vm_steps.get_or_insert(vm_steps);
        paths.extend(found.rows.iter().map(|row| row.path.as_str().to_string()));
        match found.next {
            Some(next) => after = Some(next),
            None => {
                return Drained {
                    paths,
                    vm_steps,
                    first_vm_steps: first_vm_steps.unwrap_or(vm_steps),
                };
            }
        }
        assert!(paths.len() <= 100_000, "the pages of {params:?} do not end");
    }
}

/// Every page of a validate of `params`, `limit` findings at a time.
fn validate_drain(spread: &Spread, params: &ValidateParams, limit: u32) -> Drained {
    let (mut paths, mut vm_steps, mut first_vm_steps) = (Vec::new(), 0, None);
    let mut after: Option<Cursor> = None;
    loop {
        let mut page = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            page = page.with_after(cursor);
        }
        let snapshot = spread.snapshot();
        let validated = snapshot
            .validate(&page, &declared())
            .unwrap_or_else(|refusal| panic!("a validate of {page:?}: {refusal}"));
        vm_steps += snapshot.counters().vm_steps();
        first_vm_steps.get_or_insert(vm_steps);
        let Validation::Findings { rows, next, .. } = validated.answer else {
            panic!("a page of {page:?} answered a summary");
        };
        paths.extend(rows.iter().map(|row| row.path.as_str().to_string()));
        match next {
            Some(next) => after = Some(next),
            None => {
                return Drained {
                    paths,
                    vm_steps,
                    first_vm_steps: first_vm_steps.unwrap_or(vm_steps),
                };
            }
        }
        assert!(paths.len() <= 100_000, "the pages of {params:?} do not end");
    }
}

/// Every batch of a repair of `params`, `limit` findings at a time.
fn repair_drain(spread: &Spread, params: &RepairParams, limit: u32) -> Drained {
    let (mut paths, mut vm_steps, mut first_vm_steps) = (Vec::new(), 0, None);
    let mut after: Option<Cursor> = None;
    loop {
        let mut batch = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            batch = batch.with_after(cursor);
        }
        let snapshot = spread.snapshot();
        let read = snapshot
            .repair_batch(&RepairSelection::from(&batch), &declared())
            .unwrap_or_else(|refusal| panic!("a batch of {batch:?}: {refusal}"));
        vm_steps += snapshot.counters().vm_steps();
        first_vm_steps.get_or_insert(vm_steps);
        paths.extend(read.rows.iter().map(|row| row.path.as_str().to_string()));
        match read.next {
            Some(next) => after = Some(next),
            None => {
                return Drained {
                    paths,
                    vm_steps,
                    first_vm_steps: first_vm_steps.unwrap_or(vm_steps),
                };
            }
        }
        assert!(
            paths.len() <= 100_000,
            "the batches of {params:?} do not end"
        );
    }
}

fn validating(part: &Predicate) -> ValidateParams {
    validating_all(std::slice::from_ref(part))
}

fn validating_all(parts: &[Predicate]) -> ValidateParams {
    ValidateParams::new(vault())
        .with_kinds([FindingKind::UndeclaredTag])
        .with_predicates(parts.to_vec())
}

fn repairing(part: &Predicate) -> RepairParams {
    repairing_all(std::slice::from_ref(part))
}

fn repairing_all(parts: &[Predicate]) -> RepairParams {
    RepairParams::new(vault(), ApplyMode::Preview)
        .with_kinds([FindingKind::UndeclaredTag])
        .with_predicates(parts.to_vec())
}

/// A full-text match beside a path part over every bulk document: the path
/// part bounds a validate's and a repair's walk and the windows that count
/// it, and drives a find's path page from its source.
fn beside_a_path_part() -> (&'static str, Vec<Predicate>) {
    (
        "a full-text match beside a path part",
        vec![Predicate::path("bulk/**"), Predicate::matches("marked")],
    )
}

/// Every drain judged over `spread`, each beside the name a failure gives it:
/// a validate and a repair narrowed by each part of [`spread_parts`], by the
/// control and by [`beside_a_path_part`], each of [`find_drains`], and the
/// control's and [`beside_a_path_part`]'s path pages.
fn every_drain(spread: &Spread, limit: u32) -> Vec<(String, Drained)> {
    let mut drains = Vec::new();
    let (beside, parts) = beside_a_path_part();
    for (name, parts) in spread_parts()
        .into_iter()
        .chain([control()])
        .map(|(name, part)| (name, vec![part]))
        .chain([(beside, parts.clone())])
    {
        drains.push((
            format!("a validate by {name}"),
            validate_drain(spread, &validating_all(&parts), limit),
        ));
        drains.push((
            format!("a repair by {name}"),
            repair_drain(spread, &repairing_all(&parts), limit),
        ));
    }
    drains.push((
        format!("a path page by {beside}"),
        find_drain(spread, &request().with_predicates(parts), limit),
    ));
    let (name, part) = control();
    for (name, params) in find_drains().into_iter().chain([(
        format!("a path page by {name}"),
        request().with_predicates([part]),
    )]) {
        drains.push((name, find_drain(spread, &params, limit)));
    }
    drains
}

// ---- the bars ----

/// The vault sizes the drain pair compares: one, and four times it.
const SMALL: usize = 200;
const LARGE: usize = 4 * SMALL;

/// The vault sizes and stride the sparse drain pair compares at `limit = 2`:
/// a first window of 24 holds at most 3 matched documents (`24 / 10`), so a
/// page asks and doubles its budget before it fills, while total matched stays
/// above the ceiling `sqrt(3 * size)`.
const SPARSE_LIMIT: u32 = 2;
const SPARSE_STRIDE: usize = 10;
const SPARSE_SMALL: usize = 360;
const SPARSE_LARGE: usize = 3 * SPARSE_SMALL;

/// How much more a drain may cost per matched document over the larger vault
/// than over the smaller one, in VM steps: a linear drain costs the same per
/// document at both sizes, up to the pages that straddle the bulk's edges.
const LINEAR_SLACK: f64 = 1.15;

#[test]
fn a_drain_no_part_drives_in_its_order_is_linear_in_the_vault() {
    let pairs = [
        (
            5_u32,
            Spread::even("drive-linear-small", SMALL),
            Spread::even("drive-linear-large", LARGE),
        ),
        (
            SPARSE_LIMIT,
            Spread::every("drive-sparse-small", SPARSE_SMALL, SPARSE_STRIDE),
            Spread::every("drive-sparse-large", SPARSE_LARGE, SPARSE_STRIDE),
        ),
    ];
    let mut grew = Vec::new();
    for (limit, small, large) in &pairs {
        grew.extend(grown(small, large, *limit));
    }
    assert!(
        grew.is_empty(),
        "a drain grew per matched document with the vault:\n{}",
        grew.join("\n")
    );
}

/// Each drain of [`every_drain`] that costs more per matched document over
/// `large` than over `small`, past [`LINEAR_SLACK`], named with its costs.
fn grown(small: &Spread, large: &Spread, limit: u32) -> Vec<String> {
    let (at_small, at_large) = (every_drain(small, limit), every_drain(large, limit));
    let mut grew = Vec::new();
    for ((name, small_drain), (_, large_drain)) in at_small.iter().zip(&at_large) {
        let per = |drain: &Drained, spread: &Spread| {
            assert!(
                !drain.paths.is_empty() && drain.paths.len() >= spread.matched.len(),
                "{name} answered {} rows over {} matched documents",
                drain.paths.len(),
                spread.matched.len()
            );
            drain.vm_steps as f64 / spread.matched.len() as f64
        };
        let (per_small, per_large) = (per(small_drain, small), per(large_drain, large));
        let sizes = format!("{} then {} documents", small.size, large.size);
        eprintln!(
            "{name} over {sizes}: {per_small:.1} then {per_large:.1} VM steps per matched \
             document"
        );
        if per_large > per_small * LINEAR_SLACK {
            grew.push(format!(
                "{name} over {sizes}: {per_small:.1} -> {per_large:.1}"
            ));
        }
    }
    grew
}

/// The warnings each vault of the sparse-kind bar holds.
const SPARSE_KIND_WARNINGS: usize = 24;

#[test]
fn a_page_of_a_sparse_kind_costs_its_findings_not_the_documents_between_them() {
    let spreads = [(240, 10), (960, 40)].map(|(size, gap)| {
        let spread = Spread::sparse_kind(&format!("drive-sparse-kind-{gap}"), size, gap);
        assert_eq!(spread.matched.len(), SPARSE_KIND_WARNINGS);
        spread
    });
    let drains = |spread: &Spread| {
        let mut drains = Vec::new();
        for (name, part) in spread_parts() {
            drains.push((
                format!("a validate by {name}"),
                validate_drain(spread, &validating(&part), 5),
            ));
            drains.push((
                format!("a repair by {name}"),
                repair_drain(spread, &repairing(&part), 5),
            ));
        }
        drains
    };
    let [dense, sparse] = &spreads;
    let mut grew = Vec::new();
    for ((name, at_dense), (_, at_sparse)) in drains(dense).iter().zip(&drains(sparse)) {
        for (drain, spread) in [(at_dense, dense), (at_sparse, sparse)] {
            assert_eq!(drain.paths, spread.matched, "{name} over {}", spread.size);
        }
        let past_first = |drain: &Drained| drain.vm_steps - drain.first_vm_steps;
        let (dense_steps, sparse_steps) = (past_first(at_dense), past_first(at_sparse));
        eprintln!(
            "{name}, one warning in 25 then in 100: {dense_steps} then {sparse_steps} VM steps \
             past the first page"
        );
        if sparse_steps as f64 > dense_steps as f64 * LINEAR_SLACK {
            grew.push(format!("{name}: {dense_steps} -> {sparse_steps}"));
        }
    }
    assert!(
        grew.is_empty(),
        "a drain of a sparse kind grew with the documents between its warnings:\n{}",
        grew.join("\n")
    );
}

/// **A first page a selective part narrows costs about its rows, whatever
/// the vault (NORN-393).** Over 500, then 2000, documents of which only the
/// last three are matched, a first page of five narrowed by each part of
/// [`spread_parts`] — a validate's, a repair's and a find's — costs the same
/// VM steps at both sizes: it asks the part whether it keeps at most the rows
/// the page reads, and drives from the three it matched, walking nothing and
/// reading no span of the vault.
#[test]
fn a_selective_first_page_costs_its_rows_not_the_vault() {
    let last_three = |size: usize| move |at: usize| at + 3 >= size;
    let (small, large) = (
        Spread::matching("drive-selective-small", 100, last_three(100)),
        Spread::matching("drive-selective-large", 400, last_three(400)),
    );
    let first_page = |spread: &Spread, part: &Predicate| {
        let validate = {
            let snapshot = spread.snapshot();
            snapshot
                .validate(&validating(part).with_limit(5), &declared())
                .expect("a validate");
            snapshot.counters().vm_steps()
        };
        let repair = {
            let snapshot = spread.snapshot();
            let batch = repairing(part).with_limit(5);
            snapshot
                .repair_batch(&RepairSelection::from(&batch), &declared())
                .expect("a batch");
            snapshot.counters().vm_steps()
        };
        let find = {
            let snapshot = spread.snapshot();
            let found = snapshot
                .find(
                    &request().with_predicates([part.clone()]).with_limit(5),
                    &declared(),
                )
                .expect("a find");
            assert_eq!(found.rows.len(), 3, "{part:?} found other than its three");
            snapshot.counters().vm_steps()
        };
        [validate, repair, find]
    };
    for (name, part) in spread_parts() {
        let plans = large
            .snapshot()
            .find_plans(
                &request().with_predicates([part.clone()]).with_limit(5),
                &declared(),
            )
            .expect("the plans of a find");
        let ran = |statement: FindStatement| {
            plans
                .iter()
                .filter(|plan| plan.statement == ReadStatement::Find(statement))
                .count()
        };
        assert_eq!(
            (
                ran(FindStatement::PartCeiling),
                ran(FindStatement::DocumentSpan),
                ran(FindStatement::PathPage(
                    norn_store::PageDirection::Ascending
                )),
            ),
            (1, 0, 1),
            "a first page by {name} walked or asked past its rows"
        );
        assert_eq!(
            first_page(&small, &part),
            first_page(&large, &part),
            "a first page by {name}, which matches three documents, grew with the vault"
        );
    }
}

/// **Every drain answers what the vault holds, whichever drive each page
/// took (NORN-393).** Over a vault of 600 documents whose matched ones are
/// one in [`SPREAD`] across it, then the first two and twenty spread past
/// them — so a page of five meets two by its walk and then drives from what
/// the part matched — then only the last three, each drain of
/// [`every_drain`], one and five rows at a time, answers the matched
/// documents in the answer's path order, each once — a find's descending page
/// in reverse — and a validate's and a repair's their warnings.
#[test]
fn every_drain_answers_the_matched_documents_whichever_drive_and_at_window_end() {
    let size = 240;
    let vaults = [
        (Spread::even("drive-answers-even", size), &[5_u32][..]),
        (
            Spread::matching("drive-answers-switch", size, |at| {
                at < 2 || (at >= 60 && at % 15 == 0)
            }),
            &[1_u32, 5][..],
        ),
        (
            Spread::matching("drive-answers-last", size, |at| at + 3 >= size),
            &[1_u32, 5][..],
        ),
        // The row a walk's window ends at (index 15 = 16th doc for limit=1) is answered.
        (
            Spread::matching("drive-window-end", 100, |at| {
                at == 15 || at == 40 || at == 50
            }),
            &[1_u32][..],
        ),
    ];
    // The switching vault's first page of five walks a window holding two of
    // its matches, then drives from what the part matched for the rest.
    let first = vaults[1]
        .0
        .snapshot()
        .find_plans(
            &request()
                .with_predicates([Predicate::before("status", "p")])
                .with_limit(5),
            &declared(),
        )
        .expect("the plans of a find");
    let narrowed: Vec<&str> = first
        .iter()
        .filter(|plan| {
            matches!(
                plan.statement,
                ReadStatement::Find(FindStatement::PathPage(_))
            ) && !plan.filters.is_empty()
        })
        .map(|plan| plan.plan.sql.as_str())
        .collect();
    assert!(
        narrowed.len() == 2
            && !narrowed[0].contains("(+d.path")
            && narrowed[1].contains("(+d.path"),
        "the first page did not walk and then drive from what the part matched: {narrowed:#?}"
    );
    for (spread, limits) in &vaults {
        for &limit in *limits {
            for (name, drained) in every_drain(spread, limit) {
                let mut expected = spread.matched.clone();
                if name.contains("descending") {
                    expected.reverse();
                }
                assert_eq!(
                    drained.paths,
                    expected,
                    "{name}, {limit} at a time, over {} matched",
                    spread.matched.len()
                );
            }
        }
    }
}

#[test]
fn a_cut_batchs_more_remain_read_walks_on_from_its_first_read() {
    let near = Spread::warned("drive-cut-batch-near", 0, 120, |_| 3, |at| at % 16 < 2);
    // Spaced for windows of findings, three to a document: 25 matched > budget 24.
    let far = Spread::warned(
        "drive-cut-batch-far",
        0,
        1000,
        |_| 3,
        |at| at >= 20 && (at - 20).is_multiple_of(16),
    );
    for (spread, ran_past) in [(&near, (1, 0, 1, 2)), (&far, (2, 1, 3, 4))] {
        for (name, part) in spread_parts() {
            let batch = repairing(&part).with_limit(2);
            let selection = RepairSelection::from(&batch);
            let read = spread
                .snapshot()
                .repair_batch(&selection, &declared())
                .expect("a batch");
            assert_eq!(
                (read.rows.len(), read.next.is_some()),
                (3, true),
                "a batch by {name} covered other than the first matched document"
            );
            let plans = spread
                .snapshot()
                .repair_batch_plans(&selection, &declared())
                .expect("the plans of a batch");
            let ran = |statement: ReadStatement, narrowed: bool| {
                plans
                    .iter()
                    .filter(|plan| {
                        plan.statement == statement && plan.filters.is_empty() != narrowed
                    })
                    .count()
            };
            // A repair's window is its one kind's page statement, read one
            // finding past an offset and narrowed by no part here.
            let window = ReadStatement::Validate(ValidateStatement::KindPage);
            let merged = ReadStatement::Validate(ValidateStatement::MergedPage);
            assert_eq!(
                (
                    ran(ReadStatement::Find(FindStatement::PartCeiling), true),
                    ran(ReadStatement::Find(FindStatement::DocumentSpan), false),
                    ran(window, false),
                    ran(merged, true),
                ),
                ran_past,
                "a batch by {name} over {} documents asked or walked again past its cut \
                 document: (counts, spans, windows, walks)",
                spread.size
            );
        }
    }
}

/// **A repair's window ends at the earliest of its kinds' own, and a kind
/// holding fewer than the budget bounds nothing (NORN-393).** Over 400
/// documents each with a warning, of which a range matches the fifty-first to
/// the fifty-fifth — more than the three findings a batch of two reads, and
/// fewer than its first budget of twenty-four — a batch of the warnings and
/// unreadable frontmatter, two arms, reads one count at three, then its first
/// window, one statement per arm, walks it and finds nothing, reads the
/// vault's span, asks at twenty-four and is driven from what the range
/// matched: two counts, a span, two windows and two reads of the merged arms.
///
/// Where every fourth document also holds an unreadable frontmatter, the
/// warnings' window ends at the twenty-fourth document and the unreadable
/// frontmatters' at the ninety-third: a window ending at the later would walk
/// past the matched documents and fill the batch with no count. Where only
/// the first ten do, the unreadable frontmatters hold fewer than the budget
/// and bound nothing, and the window ends where the warnings' does: a short
/// arm that ended the window at the section's end would do the same.
#[test]
fn a_repairs_window_ends_at_the_earliest_of_its_kinds() {
    let matched = |at: usize| (50..55).contains(&at);
    let vaults = [
        Spread::matching("drive-arms-dense", 120, matched).with_unreadable(|at| at % 4 == 0),
        Spread::matching("drive-arms-short", 120, matched).with_unreadable(|at| at < 10),
    ];
    for spread in &vaults {
        let batch = RepairParams::new(vault(), ApplyMode::Preview)
            .with_kinds([
                FindingKind::UndeclaredTag,
                FindingKind::FrontmatterUnreadable,
            ])
            .with_predicates([Predicate::before("status", "p")])
            .with_limit(2);
        let selection = RepairSelection::from(&batch);
        let read = spread
            .snapshot()
            .repair_batch(&selection, &declared())
            .expect("a batch");
        assert_eq!(
            read.rows
                .iter()
                .map(|row| row.path.as_str())
                .collect::<Vec<_>>(),
            [bulk(50), bulk(51)],
            "the batch over {:?}",
            spread.matched
        );
        let plans = spread
            .snapshot()
            .repair_batch_plans(&selection, &declared())
            .expect("the plans of a batch");
        let ran = |statement: ReadStatement, narrowed: bool| {
            plans
                .iter()
                .filter(|plan| plan.statement == statement && plan.filters.is_empty() != narrowed)
                .count()
        };
        assert_eq!(
            (
                ran(ReadStatement::Find(FindStatement::PartCeiling), true),
                ran(ReadStatement::Find(FindStatement::DocumentSpan), false),
                ran(ReadStatement::Validate(ValidateStatement::KindPage), false),
                ran(ReadStatement::Validate(ValidateStatement::MergedPage), true),
            ),
            (2, 1, 2, 2),
            "the batch's counts, spans, windows and reads of the merged arms"
        );
    }
}

/// **What each round of a walk runs is pinned, page by page (NORN-393).** A
/// validate of one finding at a time, narrowed by a path part over `bulk/`
/// and a range, over forty unmatched documents standing before `bulk/` and
/// 600 under it, of which the range matches the fourth, the seventeenth and
/// every fourth from the 401st — 52 in all, more than any budget the page
/// asks at. A page reads two findings, so its first count is at two and its
/// first window sixteen findings of its kind under `bulk/` — its kind's page
/// statement narrowed by the path part alone, which bounds the window as it
/// bounds the walk; the vault's 641 documents set its ceiling at the square
/// root of twice them, 35.
///
/// The first page walks its first window to the fourth document, reads the
/// span and asks at sixteen, then walks a window of 32 to the seventeenth,
/// and is full: two counts, a span, two windows and two walks. The page past
/// it walks its first window to the seventeenth, asks at sixteen, walks 32
/// and asks at 32, walks the 35 its ceiling allows and asks at 35, and then,
/// asked at its ceiling, walks on to the 401st: four counts, a span, three
/// windows and four walks. A window one finding longer fills the first page
/// in its first round; a window the path part did not bound would count the
/// unmatched documents before `bulk/`; and a page asked at its ceiling that
/// kept walking in rounds would keep asking — each runs other statements
/// than these.
#[test]
fn each_round_of_a_walk_runs_its_pinned_statements() {
    let matched = |at: usize| at == 3 || at == 16 || (at >= 400 && at.is_multiple_of(4));
    let spread = Spread::warned("drive-rounds-pinned", 40, 600, |_| 1, matched);
    let range = Predicate::before("status", "p");
    let params = ValidateParams::new(vault())
        .with_kinds([FindingKind::UndeclaredTag])
        .with_predicates([Predicate::path("bulk/**"), range])
        .with_limit(1);
    let first = spread
        .snapshot()
        .validate(&params, &declared())
        .expect("a validate");
    let Validation::Findings { rows, next, .. } = first.answer else {
        panic!("a page answered a summary");
    };
    assert_eq!(rows[0].path.as_str(), bulk(3), "the first page");
    let second = params
        .clone()
        .with_after(next.expect("a page past the first"));
    let ran = |params: &ValidateParams| {
        let plans = spread
            .snapshot()
            .validate_plans(params, &declared())
            .expect("the plans of a validate");
        let of = |statement: ReadStatement, walked: Option<bool>| {
            plans
                .iter()
                .filter(|plan| {
                    plan.statement == statement
                        && walked.is_none_or(|walked| {
                            plan.filters.contains(&ReadFilter::Before(FieldOrder::Raw)) == walked
                        })
                })
                .count()
        };
        // A window is the kind's page statement narrowed by the path part
        // alone, and a walk the same statement narrowed by the range too.
        let page = ReadStatement::Validate(ValidateStatement::KindPage);
        [
            of(ReadStatement::Find(FindStatement::PartCeiling), None),
            of(ReadStatement::Find(FindStatement::DocumentSpan), None),
            of(page, Some(false)),
            of(page, Some(true)),
        ]
    };
    assert_eq!(
        [ran(&params), ran(&second)],
        [[2, 1, 2, 2], [4, 1, 3, 4]],
        "the first two pages' counts, spans, windows and walks"
    );
}

// ---- a part in no page's order beside one that drives from its source ----

/// The notes each selective part of [`selective_parts`] keeps.
const KEPT: usize = 20;

/// A vault of `size` notes under `bulk/`, every one holding `uniq` and a
/// warning, every third `status: draft` and the tag `draft`, and [`KEPT`] of
/// them, drafts spread evenly through it, kept by every part of
/// [`selective_parts`]. Beside them stand the notes the links and the
/// resolution name.
struct Beside(Spread);

impl Beside {
    fn new(label: &str, size: usize) -> Self {
        // A stride of a multiple of three, so every kept note is a draft.
        let stride = size / KEPT / 3 * 3;
        Self::keeping(label, size, move |at| {
            at.is_multiple_of(stride) && at / stride < KEPT
        })
    }

    /// The same vault with the notes `kept` names kept instead.
    fn keeping(label: &str, size: usize, kept: impl Fn(usize) -> bool) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open_under(StoredPathOrder::Sensitive);
        store
            .begin_request()
            .pin_vault_schema(DRIVE_SCHEMA.as_bytes(), DRIVE_SCHEMA)
            .expect("pinning the fixture's schema");
        let declared = declared();
        let mut documents = vec![
            document(&format!("{TARGET}.md"), "hash-target", "the target\n"),
            document("other.md", "hash-other", "another target\n"),
        ];
        let mut matched = Vec::new();
        for at in 0..size {
            let path = bulk(at);
            let kept = kept(at);
            let draft = at.is_multiple_of(3);
            let (day, group) = if kept {
                (format!("{DAY}T09:30:00"), "kept".to_string())
            } else {
                (format!("2030-01-{:02}", at % 28 + 1), "rest".to_string())
            };
            let mut facts = document(&path, &format!("hash-{path}"), "a body\n").with_frontmatter(
                Some(map(vec![
                    ("status", string(if draft { "draft" } else { "done" })),
                    ("uniq", string(&format!("u{at:05}"))),
                    ("day", string(&day)),
                    // The same split as `day`, reached from above.
                    ("rank", string(if kept { "z" } else { "a" })),
                    ("group", string(&group)),
                ])),
                &declared,
            );
            if kept {
                facts.tags.push(TagFact {
                    name: format!("kept/{}", at / 3 % 5),
                    source: TagSource::Body,
                    span: None,
                });
            }
            if draft {
                facts.tags.push(TagFact {
                    name: "draft".to_string(),
                    source: TagSource::Body,
                    span: None,
                });
            }
            facts.links.push(LinkFact {
                field: None,
                family: LinkFamily::Wikilink,
                embed: false,
                protocol: None,
                target: if kept { TARGET } else { "other" }.to_string(),
                title: None,
                anchor: None,
                span: None,
            });
            documents.push(facts);
            if kept {
                matched.push(path);
            }
        }
        let mut request = store.begin_request();
        write_documents(&mut request, &documents);
        for at in 0..size {
            request
                .record_finding(&warning(&bulk(at)))
                .expect("recording a warning");
        }
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Beside(Spread {
            _scratch: scratch,
            store,
            reader,
            size,
            matched,
        })
    }

    /// What a find of `parts` costs, having answered `rows` of the kept notes.
    fn find(&self, parts: &[Predicate], limit: u32) -> Cost {
        let found = self
            .0
            .snapshot()
            .find(
                &request().with_predicates(parts.to_vec()).with_limit(limit),
                &declared(),
            )
            .expect("a find");
        let paths: Vec<&str> = found.rows.iter().map(|row| row.path.as_str()).collect();
        self.judge(&paths, parts, limit);
        Cost {
            vm_steps: found.work.page_vm_steps,
            full_scan_steps: found.work.page_full_scan_steps,
            sorts: found.work.page_sorts,
        }
    }

    /// What a validate of `parts` costs, no kind named, so it reads one arm
    /// per kind.
    fn validate(&self, parts: &[Predicate], limit: u32) -> Cost {
        let validated = self
            .0
            .snapshot()
            .validate(
                &ValidateParams::new(vault())
                    .with_predicates(parts.to_vec())
                    .with_limit(limit),
                &declared(),
            )
            .expect("a validate");
        let Validation::Findings { rows, .. } = &validated.answer else {
            panic!("a page answered a summary");
        };
        let paths: Vec<&str> = rows.iter().map(|row| row.path.as_str()).collect();
        self.judge(&paths, parts, limit);
        Cost {
            vm_steps: validated.work.vm_steps,
            full_scan_steps: validated.work.full_scan_steps,
            sorts: validated.work.sorts,
        }
    }

    fn judge(&self, paths: &[&str], parts: &[Predicate], limit: u32) {
        let expected = &self.0.matched[..self.0.matched.len().min(limit as usize)];
        assert_eq!(paths, expected, "{parts:?} over {} notes", self.0.size);
    }

    /// Every statement a find of `parts` ran.
    fn plans(&self, parts: &[Predicate], limit: u32) -> Vec<FindPlan> {
        self.0
            .snapshot()
            .find_plans(
                &request().with_predicates(parts.to_vec()).with_limit(limit),
                &declared(),
            )
            .expect("the plans of a find")
    }
}

/// What one page's statements cost.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cost {
    vm_steps: u64,
    full_scan_steps: u64,
    sorts: u64,
}

/// The parts counted beside one that keeps the page's order,
/// each keeping the notes [`Beside`] names kept, beside the name a failure
/// gives it. A filter shape that answers
/// [`ReadFilter::counts_to_a_cap`] and is not path-ordered belongs here.
fn selective_parts() -> Vec<(&'static str, Predicate)> {
    let mut members = vec!["kept".to_string()];
    members.extend((0..16).map(|at| format!("v{at:02}")));
    vec![
        ("on", on_the_day()),
        ("before", Predicate::before("day", "2027")),
        ("after", Predicate::after("rank", "m")),
        ("starts-with", Predicate::starts_with("group", "ke")),
        (
            "links-to",
            Predicate::links_to(ResolutionTarget::new(TARGET).expect("a target")),
        ),
        (
            "a membership of seventeen values",
            Predicate::in_any("group", members),
        ),
        // It keeps the page's order, and is counted beside another part that does.
        ("a tag and those nested under it", Predicate::tag("kept")),
    ]
}

/// The parts that drive a path page from their source, each keeping every
/// note [`Beside`] names kept and at least a third of the vault.
fn broad_parts() -> Vec<(&'static str, Predicate)> {
    vec![
        ("status:draft", Predicate::equal_to("status", "draft")),
        ("has uniq", Predicate::has("uniq")),
        (
            "has_finding",
            Predicate::has_finding(FindingKind::UndeclaredTag),
        ),
        ("a tag", Predicate::tag("draft")),
        (
            "a membership of two values",
            Predicate::in_any("status", ["draft".to_string(), "done".to_string()]),
        ),
    ]
}

/// **Every filter shape says whether it is counted beside an ordered part, and
/// each that is, and keeps no order, is judged** by [`selective_parts`]; for
/// a resolution, which only a find takes, by its own bar below; and for a
/// suffix and a substring, which a count bounds by their key's holders alone,
/// by the partial matches' own bars.
#[test]
fn every_part_counted_beside_an_ordered_one_is_judged() {
    let counted: Vec<ReadFilter> = ReadFilter::all()
        .into_iter()
        .filter(|shape| shape.counts_to_a_cap() && !shape.is_path_ordered(false))
        .collect();
    assert_eq!(
        counted,
        [
            ReadFilter::Before(FieldOrder::Raw),
            ReadFilter::After(FieldOrder::Raw),
            ReadFilter::Resolves(SuffixKey::Comparison),
            ReadFilter::LinksTo(SuffixKey::Comparison),
            ReadFilter::OnDay,
            ReadFilter::StartsWith(PartialText::Written),
            ReadFilter::EndsWith(PartialText::Written),
            ReadFilter::Contains(PartialText::Written),
        ]
    );
}

/// **A selective part in no page's order costs about what it keeps, whatever
/// stands beside it and however large the vault (NORN-752).** Over 900, then
/// 2,700, notes of which twenty are kept, a find and a validate of every kind
/// narrowed by each part of [`selective_parts`] beside each of
/// [`broad_parts`] take no more than [`BESIDE_FACTOR`] times the steps the
/// selective part takes alone, step through no more of a full scan, and grow
/// by less than a tenth with the vault. Written the other way round, a request
/// costs the same.
#[test]
fn a_selective_part_beside_a_broad_one_costs_what_it_keeps() {
    let vaults = [
        Beside::new("drive-beside-small", 900),
        Beside::new("drive-beside-large", 2_700),
    ];
    let mut failed = Vec::new();
    for (name, selective) in selective_parts() {
        for (verb, read) in [
            (
                "find",
                Beside::find as fn(&Beside, &[Predicate], u32) -> Cost,
            ),
            ("validate", Beside::validate),
        ] {
            let alone = vaults
                .each_ref()
                .map(|vault| read(vault, std::slice::from_ref(&selective), 50));
            eprintln!("{verb} {name} alone: {alone:?}");
            for (broad_name, broad) in broad_parts() {
                for parts in [
                    [selective.clone(), broad.clone()],
                    [broad.clone(), selective.clone()],
                ] {
                    let beside = vaults.each_ref().map(|vault| read(vault, &parts, 50));
                    eprintln!("{verb} {name} beside {broad_name}: {beside:?}");
                    let within = beside.iter().zip(&alone).all(|(beside, alone)| {
                        beside.vm_steps <= alone.vm_steps * BESIDE_FACTOR
                            && beside.full_scan_steps <= alone.full_scan_steps
                            && beside.sorts <= alone.sorts + 1
                    });
                    let level = beside[1].vm_steps <= beside[0].vm_steps * 11 / 10;
                    if !within || !level {
                        failed.push(format!(
                            "{verb} {name} beside {broad_name}: {beside:?}, alone {alone:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

/// The most a selective part's page may cost beside another part, over what it
/// costs alone.
const BESIDE_FACTOR: u64 = 3;

/// **A resolution beside a broad part costs its class (NORN-752).** A
/// `resolves` part is a find's alone, and here it names one note.
#[test]
fn a_resolution_beside_a_broad_part_costs_its_class() {
    let steps = [900, 2_700].map(|size| {
        let vault = Beside::keeping(&format!("drive-resolves-{size}"), size, |at| at == 300);
        let target = Predicate::resolves(ResolutionTarget::new("00300").expect("a target"));
        let alone = vault.find(std::slice::from_ref(&target), 50).vm_steps;
        for (name, broad) in broad_parts() {
            let beside = vault.find(&[broad, target.clone()], 50).vm_steps;
            assert!(
                beside <= alone * BESIDE_FACTOR,
                "a resolution beside {name} cost {beside} steps against {alone} alone"
            );
        }
        vault
            .find(&[broad_parts()[0].1.clone(), target], 50)
            .vm_steps
    });
    assert!(steps[1] <= steps[0] * 11 / 10, "{steps:?}");
}

/// How many of a page's statements are the driver's own beside an ordered
/// part: counts of a part, the vault's span, and ceilings asked.
fn asked(plans: &[FindPlan]) -> [usize; 3] {
    [
        FindStatement::PartCount,
        FindStatement::DocumentSpan,
        FindStatement::PartCeiling,
    ]
    .map(|statement| {
        plans
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Find(statement))
            .count()
    })
}

/// Whether the page `plans` ends in was driven from what a part matched, which
/// spells the path's own order out of the seek's reach, rather than from a
/// part's source.
fn drove_from_matches(plans: &[FindPlan]) -> bool {
    plans
        .iter()
        .rfind(|plan| {
            matches!(
                plan.statement,
                ReadStatement::Find(FindStatement::PathPage(_))
            )
        })
        .expect("a page")
        .plan
        .sql
        .contains("(+d.path")
}

/// **A part keeping many beside an ordered one costs the page one count, read
/// off the part's own seek to one document past the ceiling, and the vault's
/// span (NORN-752).** Over 900 notes, a page of five beside `status:draft`
/// whose range, day, links or membership keeps 300, then 600: the page is
/// driven from the equality's source, and the count takes the same steps at
/// both, so it costs the ceiling and not what the part keeps. The ceiling is
/// the square root of the six rows the page reads times the vault's 902
/// documents, 73.
///
/// Control: at 60 kept, within the ceiling, the part drives.
#[test]
fn a_part_keeping_many_beside_an_ordered_one_costs_one_count_that_stops_past_the_ceiling() {
    // Drafts among the kept, in each vault: every third note is one.
    let vaults = [300, 600]
        .map(|kept| Beside::keeping(&format!("drive-many-{kept}"), 900, move |at| at < kept));
    let within = Beside::keeping("drive-many-within", 900, |at| at < 180 && at % 3 == 0);
    let draft = || Predicate::equal_to("status", "draft");
    for (name, part) in selective_parts() {
        let parts = [draft(), part.clone()];
        let counted = vaults.each_ref().map(|vault| {
            let plans = vault.plans(&parts, 5);
            assert_eq!(asked(&plans), [1, 1, 0], "{name}");
            assert!(!drove_from_matches(&plans), "{name} drove past the ceiling");
            let validated = vault
                .0
                .snapshot()
                .validate_plans(
                    &ValidateParams::new(self::vault())
                        .with_predicates(parts.to_vec())
                        .with_limit(5),
                    &declared(),
                )
                .expect("the plans of a validate");
            let counts = validated
                .iter()
                .filter(|plan| plan.statement == ReadStatement::Find(FindStatement::PartCount));
            assert_eq!(counts.count(), 1, "a validate by {name}");
            let count = plans
                .iter()
                .find(|plan| plan.statement == ReadStatement::Find(FindStatement::PartCount))
                .expect("a count");
            plan_of(&plans, FindStatement::PartCount).assert_no_full_scan();
            count.vm_steps
        });
        eprintln!("{name}: {counted:?} steps counting to the ceiling");
        assert_eq!(
            counted[0], counted[1],
            "{name}'s count grew with what it keeps"
        );
        let plans = within.plans(&parts, 5);
        assert_eq!(asked(&plans), [1, 1, 1], "{name}");
        assert!(drove_from_matches(&plans), "{name} did not drive");
        within.find(&parts, 5);
    }
}

/// A repair of every kind, narrowed by `parts`.
fn repairing_every_kind(parts: &[Predicate]) -> RepairParams {
    RepairParams::new(vault(), ApplyMode::Preview).with_predicates(parts.to_vec())
}

/// **A batch driven from what a smaller part matched reads that part once,
/// not once per kind (NORN-752).** Over 900, then 2,700, notes of which twenty
/// link to the target, a batch of every kind narrowed by `links-to` beside
/// `status:draft` reads one merged page of one arm, naming the part's
/// documents once. The batch that continues it, which tallies no remainder,
/// takes no more than [`EVERY_KIND_FACTOR`] times the steps it takes with the
/// one kind that stands named, and no more in the larger vault.
#[test]
fn a_batch_a_smaller_part_drives_reads_what_it_matched_once() {
    let links = Predicate::links_to(ResolutionTarget::new(TARGET).expect("a target"));
    let parts = [Predicate::equal_to("status", "draft"), links];
    let steps = [900, 2_700].map(|size| {
        let vault = Beside::new(&format!("drive-batch-once-{size}"), size);
        let continued = |params: &RepairParams| {
            let batches = repair_drain(&vault.0, params, 10);
            assert_eq!(batches.paths, vault.0.matched, "{params:?}");
            let params = params.clone().with_limit(10);
            let plans = vault
                .0
                .snapshot()
                .repair_batch_plans(&RepairSelection::from(&params), &declared())
                .expect("the plans of a batch");
            let merged: Vec<_> = plans
                .iter()
                .filter(|plan| {
                    plan.statement == ReadStatement::Validate(ValidateStatement::MergedPage)
                })
                .collect();
            let [page] = merged.as_slice() else {
                panic!("a batch read {} merged pages", merged.len());
            };
            let named = page.plan.sql.matches("IN (SELECT lk.document").count();
            assert_eq!(named, 1, "the part's documents: {}", page.plan.sql);
            batches.vm_steps - batches.first_vm_steps
        };
        let every = continued(&repairing_every_kind(&parts));
        let one = continued(&repairing_all(&parts));
        eprintln!("a batch over {size}: {every} steps for every kind, {one} for one");
        assert!(
            every <= one * EVERY_KIND_FACTOR,
            "every kind took {every} steps against {one} for the one that stands"
        );
        every
    });
    assert!(steps[1] <= steps[0] * 11 / 10, "{steps:?}");
}

/// The most a batch of every kind may cost over one naming the one kind that
/// stands: a seek per kind at each document, beside reading the part's
/// documents and their findings once.
const EVERY_KIND_FACTOR: u64 = 4;

/// **A page of findings counts a part by the findings its documents hold
/// (NORN-752).** Sixty of 900 notes are kept, within the 73 rows a page of
/// five may sort, and hold two, then eight, findings each: more rows than
/// that, so the equality's source drives beside each part of
/// [`selective_parts`], and a drain of a validate and of a repair costs no
/// more per finding where the notes hold more. The count reads the part's own
/// seek and one seek per document, and stops past the ceiling.
///
/// Control: holding one finding each, the sixty drive.
#[test]
fn a_page_of_findings_counts_a_part_by_the_findings_it_keeps() {
    let vaults = [1, 2, 8].map(|each| {
        let mut vault = Beside::keeping(&format!("drive-findings-{each}"), 900, |at| {
            at < 180 && at % 3 == 0
        });
        let mut request = vault.0.store.begin_request();
        for path in &vault.0.matched {
            for _ in 1..each {
                request
                    .record_finding(&warning(path))
                    .expect("recording a warning");
            }
        }
        drop(request);
        (each, vault)
    });
    type Drain = fn(&Spread, &[Predicate]) -> Drained;
    let drains: [(&str, Drain); 2] = [
        ("validate", |spread, parts| {
            let every = ValidateParams::new(vault()).with_predicates(parts.to_vec());
            validate_drain(spread, &every, 5)
        }),
        ("repair", |spread, parts| {
            repair_drain(spread, &repairing_every_kind(parts), 5)
        }),
    ];
    for (name, part) in selective_parts() {
        let parts = [Predicate::equal_to("status", "draft"), part];
        for (verb, drain) in drains {
            let per_finding = vaults.each_ref().map(|(each, vault)| {
                let drained = drain(&vault.0, &parts);
                let expected: Vec<String> = vault
                    .0
                    .matched
                    .iter()
                    .flat_map(|path| std::iter::repeat_n(path.clone(), *each))
                    .collect();
                assert_eq!(drained.paths, expected, "a {verb} by {name}, {each} each");
                drained.vm_steps / expected.len() as u64
            });
            eprintln!("a {verb} by {name}: {per_finding:?} steps per finding");
            assert!(
                per_finding[2] <= per_finding[1],
                "a {verb} by {name} took {per_finding:?} steps per finding"
            );
        }
        for (each, vault) in &vaults {
            let plans = vault
                .0
                .snapshot()
                .repair_batch_plans(
                    &RepairSelection::from(&repairing_every_kind(&parts).with_limit(5)),
                    &declared(),
                )
                .expect("the plans of a batch");
            let ran = |statement| {
                plans
                    .iter()
                    .filter(|plan| plan.statement == ReadStatement::Find(statement))
                    .collect::<Vec<_>>()
            };
            let counts = ran(FindStatement::PartCount);
            assert_eq!(counts.len(), 1, "{name}, {each} each");
            crate::validate::plan(counts[0]).assert_no_full_scan();
            // The ordered part is asked only against a count within the
            // ceiling.
            let within = ran(FindStatement::PartCeiling).len();
            assert_eq!(within, usize::from(*each == 1), "{name}, {each} each");
        }
    }
}

/// **An ordered part keeping no more than the part beside it drives still
/// (NORN-752).** One note of the twenty each part of [`selective_parts`] keeps
/// holds `uniq: u00000`: the page is driven from the equality's source, which
/// reads that one note, and not from the twenty.
#[test]
fn an_ordered_part_keeping_fewer_drives_beside_a_selective_one() {
    let vault = Beside::new("drive-fewer", 900);
    let one = Predicate::equal_to("uniq", "u00000");
    for (name, part) in selective_parts() {
        let plans = vault.plans(&[one.clone(), part], 50);
        assert_eq!(asked(&plans), [1, 1, 1], "{name}");
        assert!(!drove_from_matches(&plans), "{name} drove twenty for one");
    }
}

/// **A request with no part to count asks nothing more (NORN-752).** An
/// ordered part alone, beside another, beside an exclusion and beside a
/// full-text match, whose count the engine's counters cannot bound, each
/// reads its page with no count, no ceiling and no span.
#[test]
fn an_ordered_part_beside_no_countable_one_asks_nothing() {
    let vault = Beside::new("drive-uncounted", 900);
    let draft = Predicate::equal_to("status", "draft");
    for beside in [
        vec![],
        vec![Predicate::tag("draft")],
        vec![Predicate::not_equal_to("status", "done")],
        vec![Predicate::missing("absent")],
        vec![Predicate::matches("body")],
    ] {
        let parts: Vec<Predicate> = [draft.clone()].into_iter().chain(beside).collect();
        assert_eq!(asked(&vault.plans(&parts, 5)), [0, 0, 0], "{parts:?}");
    }
    // A field's order is no part's, so its page asks as it did.
    let sorted = vault
        .0
        .snapshot()
        .find_plans(
            &sorted(SortKey::field("uniq"), Direction::Ascending)
                .with_predicates([draft, on_the_day()])
                .with_limit(50),
            &declared(),
        )
        .expect("the plans of a find");
    assert_eq!(asked(&sorted)[0], 0, "a field's page counted a part");
}

/// **A count, a summary and a search count no part beside an ordered one
/// (NORN-752)**: none of them reads a page in path order.
#[test]
fn a_count_a_summary_and_a_search_count_no_part() {
    let vault = Beside::new("drive-unpaged", 900);
    let parts = [Predicate::equal_to("status", "draft"), on_the_day()];
    let snapshot = vault.0.snapshot();
    let counted = snapshot
        .count_plans(
            &CountParams::new(self::vault()).with_predicates(parts.clone()),
            &declared(),
        )
        .expect("the plans of a count");
    let summarized = snapshot
        .validate_plans(
            &ValidateParams::new(self::vault())
                .with_predicates(parts.clone())
                .summarized(),
            &declared(),
        )
        .expect("the plans of a summary");
    let searched = snapshot
        .search_plans(
            &LexicalQuery::new("body").with_predicates(parts),
            &declared(),
        )
        .expect("the plans of a search");
    let count = ReadStatement::Find(FindStatement::PartCount);
    assert!(counted.iter().all(|plan| plan.statement != count));
    assert!(summarized.iter().all(|plan| plan.statement != count));
    assert!(searched.iter().all(|plan| plan.statement != count));
}

// ---- presence over a key that holds nulls ----

/// A vault of `nulls` notes holding `due: null`, then, after them in the
/// answer's path order, one note each holding `due` as text, a list, an empty
/// list, a list of a null and a map, and one omitting it.
struct Due {
    _scratch: Scratch,
    _store: Store,
    reader: Arc<SnapshotReader>,
    /// The notes holding a value, in the answer's path order.
    held: Vec<String>,
    /// The notes holding none, in the answer's path order.
    unheld: Vec<String>,
}

impl Due {
    fn new(label: &str, nulls: usize) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open_under(StoredPathOrder::Sensitive);
        let due = |path: &str, value: Option<FrontmatterValue>| {
            let entries = value.into_iter().map(|value| ("due", value)).collect();
            document(path, &format!("hash-{path}"), "a body\n")
                .with_frontmatter(Some(map(entries)), &ContentModel::none())
        };
        let mut documents = Vec::new();
        let mut unheld: Vec<String> = (0..nulls).map(bulk).collect();
        documents.extend(
            unheld
                .iter()
                .map(|path| due(path, Some(FrontmatterValue::Null))),
        );
        let values = [
            FrontmatterValue::Int(0),
            FrontmatterValue::Sequence(vec![string("x"), string("y")]),
            FrontmatterValue::Sequence(Vec::new()),
            FrontmatterValue::Sequence(vec![FrontmatterValue::Null]),
            map(Vec::new()),
        ];
        let mut held = Vec::new();
        for (at, value) in values.into_iter().enumerate() {
            let path = format!("held/{at}.md");
            documents.push(due(&path, Some(value)));
            held.push(path);
        }
        documents.push(due("omitted.md", None));
        unheld.push("omitted.md".to_string());
        write_documents(&mut store.begin_request(), &documents);
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Due {
            _scratch: scratch,
            _store: store,
            reader,
            held,
            unheld,
        }
    }

    /// The steps a first page of two of `params` takes.
    fn drain_first(&self, params: &FindParams) -> u64 {
        let snapshot = self.snapshot();
        snapshot
            .find(&params.clone().with_limit(2), &ContentModel::none())
            .expect("a find");
        snapshot.counters().vm_steps()
    }

    /// Every page of `params`, two rows at a time.
    fn drain(&self, params: &FindParams) -> Vec<String> {
        let mut paths = Vec::new();
        let mut after: Option<Cursor> = None;
        loop {
            let mut page = params.clone().with_limit(2);
            if let Some(cursor) = after.take() {
                page = page.with_after(cursor);
            }
            let snapshot = self.snapshot();
            let found = snapshot.find(&page, &ContentModel::none()).expect("a find");
            paths.extend(found.rows.iter().map(|row| row.path.as_str().to_string()));
            match found.next {
                Some(next) => after = Some(next),
                None => return paths,
            }
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }
}

/// **A presence part whose key holds many nulls is counted beside a path part
/// (NORN-752).** Its nulls keep it from driving from its source, so the path
/// part would, reading every note that holds a null to reach the five that
/// hold a value: the page is driven from those five instead, and takes the
/// same steps however many more nulls stand before them.
#[test]
fn a_presence_part_past_the_null_ceiling_drives_beside_a_path_part() {
    let params = request().with_predicates([Predicate::has("due"), Predicate::path("**/*.md")]);
    let steps = [2, 8].map(|times| {
        let vault = Due::new(
            &format!("drive-due-beside-{times}"),
            times * NULL_SKIP_CEILING,
        );
        assert_eq!(vault.drain(&params), vault.held);
        let plans = vault
            .snapshot()
            .find_plans(&params.clone().with_limit(2), &ContentModel::none())
            .expect("the plans of a find");
        assert_eq!(asked(&plans), [1, 1, 1]);
        assert!(drove_from_matches(&plans), "the path part drove");
        vault.drain_first(&params)
    });
    eprintln!("a first page of a presence beside a path part: {steps:?} steps");
    assert!(steps[1] <= steps[0] * 11 / 10, "{steps:?}");
}

/// **A presence page costs no null it does not keep, and answers alike on
/// either side of the drive's switch.** A presence part drives from its
/// source, in path order, while its key holds no more than
/// [`NULL_SKIP_CEILING`] nulls, and from what it matched past that. Both drain
/// the same answer, a descending page among them, and past the switch a first
/// page takes the same steps however many more nulls stand before the notes it
/// keeps. A `missing` page over the same notes fills from the nulls it walks.
#[test]
fn a_presence_page_answers_alike_and_passes_no_bunch_of_nulls() {
    let has = || request().with_predicates([Predicate::has("due")]);
    let missing = || request().with_predicates([Predicate::missing("due")]);
    // The list of a null counts toward the ceiling beside the scalar nulls.
    for nulls in [NULL_SKIP_CEILING - 1, NULL_SKIP_CEILING] {
        let vault = Due::new("drive-due-switch", nulls);
        assert_eq!(vault.drain(&has()), vault.held, "{nulls} nulls");
        assert_eq!(vault.drain(&missing()), vault.unheld, "{nulls} nulls");
        let down =
            sorted(SortKey::path(), Direction::Descending).with_predicates([Predicate::has("due")]);
        let mut descending = vault.drain(&down);
        descending.reverse();
        assert_eq!(descending, vault.held, "{nulls} nulls, descending");
        let sourced = vault
            .snapshot()
            .find_plans(&has().with_limit(2), &ContentModel::none())
            .expect("the plans of a find")
            .iter()
            .any(|plan| plan.plan.sql.contains("fp.container = ?"));
        assert_eq!(sourced, nulls < NULL_SKIP_CEILING, "{nulls} nulls");
    }

    let small = Due::new("drive-due-small", 2 * NULL_SKIP_CEILING);
    let large = Due::new("drive-due-large", 8 * NULL_SKIP_CEILING);
    for (name, params) in [("has", has()), ("missing", missing())] {
        let (first_small, first_large) = (small.drain_first(&params), large.drain_first(&params));
        assert!(
            first_large <= first_small + first_small / 10,
            "a first `{name}` page grew with the nulls: {first_small} -> {first_large}"
        );
    }
}
