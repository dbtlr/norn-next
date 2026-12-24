//! The find builder: what a page answers, and the plan bars every statement and
//! filter it emits is judged by.
//!
//! Every plan here is one [`Snapshot::find_plans`] took of a statement
//! [`Snapshot::find`] ran for the same request, continuation and all: the text
//! and values the find recorded as it prepared them, explained on the
//! snapshot's own read-only connection. So a bar judges the SQL a page actually
//! read, and a statement is barred by a request that runs it. Each bar runs its
//! negative control in the same case: the index the bar names is dropped, or
//! the plan is rebuilt without the row the bar is about, and the bar is shown
//! to fail.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use crate::common::{
    DAY, Scratch, conjoined_parts, document, drained_parts, matched_by_every_part, mixed_documents,
    path_names_no_document_in_class, violation, write_documents,
};
use norn_store::{
    BlockFact, ContentModel, DEFAULT_PAGE, FIND_STATEMENTS, FieldDeclaration, FieldMatch,
    FieldOrder, FindPlan, FindStatement, Found, FrontmatterValue, HeadingFact, IN_VALUES_CEILING,
    LinkFact, LinkFamily, LinkKey, MAX_PAGE, MatchedColumn, NESTED_ROW_CEILING, Nested,
    PageDirection, PageRefusal, PartialText, READ_FILTERS, ReadBound, ReadFilter, ReadStatement,
    Snapshot, SnapshotReader, Span, Store, StoreError, StoredPathOrder, SuffixKey, TagFact,
    TagSource, TypedOrder, induced_failure,
};
use norn_testkit::explain::{Access, PlanRow, QueryPlan};
use norn_wire::{
    CalendarDay, Column, Cursor, CursorKey, Direction, FieldShape, FindParams, FindingKind,
    FindingSelector, Pattern, Predicate, ResolutionTarget, Sort, SortKey, Unsatisfied,
    VaultAddress, VaultName,
};

// ---- fixtures ----

pub(crate) fn request() -> FindParams {
    FindParams::new(VaultAddress::name(
        VaultName::new("notes").expect("a vault name"),
    ))
}

pub(crate) fn sorted(key: SortKey, direction: Direction) -> FindParams {
    request().with_sort(Sort::new(key, direction))
}

/// The order `params` names: its sort, or the path ascending where it names
/// none.
pub(crate) fn order_of(params: &FindParams) -> Sort {
    params
        .sort
        .clone()
        .unwrap_or_else(|| Sort::new(SortKey::path(), Direction::Ascending))
}

/// An order that reads a raw value as an integer: `"10"` stands before `"9"` as
/// text and after it as a number, so the two orders part on the fixture.
pub(crate) fn integer_order() -> TypedOrder {
    TypedOrder::new(|raw| {
        raw.parse::<i64>()
            .ok()
            .map(|number| format!("{:020}", i128::from(number) - i128::from(i64::MIN)))
    })
}

/// The fingerprint of the schema the fixture pins, which its declarations are
/// read from.
pub(crate) const SEED_SCHEMA: &str = "seed-schema";

/// `status` declared as text, and `count` declared with a typed order, under
/// the fixture's schema.
pub(crate) fn declared() -> ContentModel {
    ContentModel::under(SEED_SCHEMA)
        .declare("status")
        .declare_field("count", FieldDeclaration::number(integer_order()))
}

/// [`declared`], and a key for each other way an equality part reads a key's
/// values: the tag carrier `tags` under the tag fold, `kind` as text declared
/// single, `rank` with a typed order declared single, and `labels` declared
/// `tags` and a list. A declared key is in the field universe, so a part on
/// each compiles to its filter whatever the seeded documents carry.
fn declared_readings() -> ContentModel {
    declared()
        .declare("tags")
        .declare_field(
            "kind",
            FieldDeclaration::text().with_shape(Some(FieldShape::Single)),
        )
        .declare_field(
            "rank",
            FieldDeclaration::number(integer_order()).with_shape(Some(FieldShape::Single)),
        )
        .declare_field(
            "labels",
            FieldDeclaration::tags().with_shape(Some(FieldShape::List)),
        )
        .declare_field(
            "up",
            FieldDeclaration::link(
                LinkKey::new(|raw| Some(raw.to_string()))
                    .reading_partial(|_, text| Some(text.to_string())),
            ),
        )
}

/// `status` and `count` both declared as text, under the fixture's schema.
pub(crate) fn declared_raw() -> ContentModel {
    ContentModel::under(SEED_SCHEMA)
        .declare("status")
        .declare("count")
}

pub(crate) fn map(entries: Vec<(&str, FrontmatterValue)>) -> FrontmatterValue {
    FrontmatterValue::Map(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

pub(crate) fn string(text: &str) -> FrontmatterValue {
    FrontmatterValue::String(text.to_string())
}

pub(crate) fn integers(values: &[i64]) -> FrontmatterValue {
    FrontmatterValue::Sequence(values.iter().copied().map(FrontmatterValue::Int).collect())
}

/// Five documents whose fields part the two orders, whose paths part the two
/// path orders, and one of each fact a filter reads, written under the
/// fixture's schema, which the store pins first:
///
/// | path | status | count | also |
/// |---|---|---|---|
/// | `notes/a.md` | `open` | `3` | the tag `draft`, the term `interloper`, a link to `glossary` |
/// | `notes/B.md` | `closed` | `[10, 9]` | |
/// | `notes/c.md` | `open` | `nine` | |
/// | `other/glossary.md` | | | a finding |
/// | `other/v1.2.md` | `done` | `[]` | |
pub(crate) fn seed(store: &mut Store) {
    store
        .begin_request()
        .pin_vault_schema(SEED_SCHEMA.as_bytes(), SEED_SCHEMA)
        .expect("pinning the fixture's schema");
    let declared = declared();
    let mut tagged = document("notes/a.md", "hash-a", "the interloper walked in\n")
        .with_frontmatter(
            Some(map(vec![
                ("status", string("open")),
                ("count", FrontmatterValue::Int(3)),
            ])),
            &declared,
        );
    tagged.tags.push(TagFact {
        name: "draft".to_string(),
        source: TagSource::Body,
        span: None,
    });
    tagged.links.push(LinkFact {
        field: None,
        family: LinkFamily::Wikilink,
        embed: false,
        protocol: None,
        target: "glossary".to_string(),
        title: None,
        anchor: None,
        span: Some(Span {
            line: 1,
            column: 1,
            byte_offset: 0,
        }),
    });
    let mut request = store.begin_request();
    write_documents(
        &mut request,
        &[
            tagged,
            document("notes/B.md", "hash-b", "a body\n").with_frontmatter(
                Some(map(vec![
                    ("status", string("closed")),
                    ("count", integers(&[10, 9])),
                ])),
                &declared,
            ),
            document("notes/c.md", "hash-c", "a body\n").with_frontmatter(
                Some(map(vec![
                    ("status", string("open")),
                    ("count", string("nine")),
                ])),
                &declared,
            ),
            document("other/glossary.md", "hash-g", "a body\n"),
            document("other/v1.2.md", "hash-v", "a body\n").with_frontmatter(
                Some(map(vec![
                    ("status", string("done")),
                    ("count", integers(&[])),
                ])),
                &declared,
            ),
        ],
    );
    request
        .record_finding(&violation("other/glossary.md"))
        .expect("recording a finding");
}

/// A seeded store and the read handle its snapshots are established on.
pub(crate) struct Seeded {
    _scratch: Scratch,
    pub(crate) store: Store,
    reader: Arc<SnapshotReader>,
}

impl Seeded {
    pub(crate) fn new(label: &str) -> Self {
        Self::with_bulk(label, 0)
    }

    /// The fixture and `bulk` more documents under `bulk/`, each carrying a
    /// `count` and the tag `bulk`, every other one a `status` too: enough rows
    /// in every table a page reads that a step through any of them end to end
    /// is counted many times over.
    fn with_bulk(label: &str, bulk: usize) -> Self {
        Self::with_bulk_under(label, bulk, StoredPathOrder::Sensitive)
    }

    /// The fixture in a store over a root proven to have `order`'s case
    /// behaviour, which every snapshot of it reads under.
    fn under(label: &str, order: StoredPathOrder) -> Self {
        Self::with_bulk_under(label, 0, order)
    }

    /// This fixture beside a note carrying the tag `nest/ed`, so the tag `nest`
    /// has one nested under it.
    fn nesting(mut self) -> Self {
        let mut facts = document("nesting.md", "hash-nesting", "a body\n");
        facts.tags.push(TagFact {
            name: "nest/ed".to_string(),
            source: TagSource::Body,
            span: None,
        });
        write_documents(&mut self.store.begin_request(), &[facts]);
        self
    }

    /// The fixture beside `padding` documents no part matches standing
    /// before it in the answer's path order and as many after it, none
    /// carrying a field: so a page in path order either way, or a field's
    /// page reading its missing section first, walks a window of them before
    /// it reaches a document a part matches (NORN-393).
    fn padded_with(label: &str, order: StoredPathOrder, padding: usize) -> Self {
        Self::under(label, order).padded(padding)
    }

    /// This fixture beside `padding` documents no part matches standing
    /// before it in the answer's path order and as many after it, none
    /// carrying a field ([`Seeded::padded_with`]).
    fn padded(mut self, padding: usize) -> Self {
        let padding: Vec<_> = (0..padding)
            .flat_map(|at| [format!("0pad/{at:03}.md"), format!("zz-pad/{at:03}.md")])
            .map(|at| document(&at, &format!("hash-{at}"), "padding\n"))
            .collect();
        write_documents(&mut self.store.begin_request(), &padding);
        self
    }

    fn with_bulk_under(label: &str, bulk: usize, order: StoredPathOrder) -> Self {
        let scratch = Scratch::new(label);
        let mut store = Store::open(scratch.database(), order, crate::common::DERIVATION)
            .expect("opening a store");
        seed(&mut store);
        let declared = declared();
        let documents: Vec<_> = (0..bulk)
            .map(|at| {
                let mut fields = vec![("count", FrontmatterValue::Int(at as i64))];
                if at % 2 == 0 {
                    fields.push(("status", string("filed")));
                }
                let mut facts = document(
                    &format!("bulk/{at:03}.md"),
                    &format!("hash-bulk-{at}"),
                    "a body\n",
                )
                .with_frontmatter(Some(map(fields)), &declared);
                facts.tags.push(TagFact {
                    name: "bulk".to_string(),
                    source: TagSource::Body,
                    span: None,
                });
                facts
            })
            .collect();
        if !documents.is_empty() {
            write_documents(&mut store.begin_request(), &documents);
        }
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Seeded {
            _scratch: scratch,
            store,
            reader,
        }
    }

    /// A snapshot of the store, under the order its rows were derived under.
    pub(crate) fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    /// One find of `params` on a fresh snapshot, under the fixture's
    /// declaration.
    fn page(&self, params: &FindParams) -> Found {
        self.snapshot()
            .find(params, &declared())
            .unwrap_or_else(|refusal| panic!("a find of {params:?}: {refusal}"))
    }

    fn paths(&self, params: &FindParams) -> Vec<String> {
        row_paths(&self.page(params))
    }

    pub(crate) fn plans(&self, params: &FindParams) -> Vec<FindPlan> {
        self.plans_under(params, &declared())
    }

    fn plans_under(&self, params: &FindParams, declared: &ContentModel) -> Vec<FindPlan> {
        self.snapshot()
            .find_plans(params, declared)
            .expect("the plans of a request")
    }

    /// `params` continuing from a row ordered by `sort` at `path`, under the
    /// fixture's declaration.
    fn resumed(&self, params: &FindParams, sort: Option<&str>, path: &str) -> FindParams {
        self.resumed_under(params, &declared(), sort, path)
    }

    /// `params` continuing from a row ordered by `sort` at `path`, with a
    /// cursor minted in the order `params` names under `declared`: the reading
    /// a first page of it answers from, positioned there.
    fn resumed_under(
        &self,
        params: &FindParams,
        declared: &ContentModel,
        sort: Option<&str>,
        path: &str,
    ) -> FindParams {
        let reading = self
            .snapshot()
            .find(params, declared)
            .expect("a first page")
            .snapshot;
        params.clone().with_after(Cursor::new(
            reading,
            CursorKey::document(order_of(params), sort.map(str::to_string), path),
        ))
    }

    /// Drop `index` on the writer, which is what a negative control judges the
    /// same bar against. A snapshot established after it reads the new schema.
    fn drop_index(&mut self, index: &str) {
        induced_failure::execute_out_of_band(&mut self.store, &format!("DROP INDEX {index}"))
            .unwrap_or_else(|problem| panic!("dropping {index}: {problem}"));
    }
}

/// The paths a page's rows stand at, in its order.
fn row_paths(found: &Found) -> Vec<String> {
    found
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

/// The plan the store reported for one statement, in the harness's shape.
fn plan(emitted: &FindPlan) -> QueryPlan {
    QueryPlan::new(
        emitted.plan.sql.clone(),
        emitted
            .plan
            .steps
            .iter()
            .map(|step| PlanRow::new(step.id, step.parent, step.detail.clone()))
            .collect(),
    )
}

/// The one plan `plans` holds for `statement`.
pub(crate) fn plan_of(plans: &[FindPlan], statement: FindStatement) -> QueryPlan {
    let matching: Vec<&FindPlan> = plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Find(statement))
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "the request runs {statement:?} {} times: {plans:?}",
        matching.len()
    );
    plan(matching[0])
}

/// The last plan `plans` holds for `statement` narrowed by the request's
/// parts: the run a page settled on, where it walked a window first and then
/// drove from a part's matches (NORN-393).
fn settled_plan_of(plans: &[FindPlan], statement: FindStatement) -> QueryPlan {
    plan(
        plans
            .iter()
            .rfind(|plan| {
                plan.statement == ReadStatement::Find(statement) && !plan.filters.is_empty()
            })
            .unwrap_or_else(|| panic!("the request runs no {statement:?} its parts narrow")),
    )
}

/// The rows of `plan` that read the relation a statement calls `alias`, as a
/// plan of their own over the same statement.
///
/// A filter reaches its table under an alias of its own, and the page it
/// narrows may reach the same table for another reason: a path filter's
/// subquery and the page itself both search `documents`. A bar about the
/// filter is judged on the filter's rows alone, and the alias is what binds
/// them.
pub(crate) fn rows_of(plan: &QueryPlan, alias: &str) -> QueryPlan {
    QueryPlan::new(
        plan.sql(),
        plan.rows()
            .iter()
            .filter(|row| row.searches() == Some(alias) || row.scans() == Some(alias))
            .cloned()
            .collect(),
    )
}

/// The panic `bar` raises, which a negative control requires it to raise. The
/// message is printed, so a run shows what the bar says when it fails.
pub(crate) fn failure_of(control: &str, bar: impl FnOnce()) -> String {
    let failure = catch_unwind(AssertUnwindSafe(bar)).expect_err(&format!(
        "the bar held under its negative control: {control}"
    ));
    let message = failure
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| failure.downcast_ref::<&str>().map(|text| text.to_string()))
        .unwrap_or_default();
    eprintln!("negative control `{control}` fails the bar: {message}");
    message
}

// ---- the census ----

/// Which test bars each statement the builder names. Exhaustive, so a statement
/// added to [`FindStatement`] does not compile until its author names the bar.
fn statement_barred_by(statement: FindStatement) -> &'static str {
    match statement {
        FindStatement::PathPage(_) => {
            "a_path_page_seeks_the_case_insensitive_index_in_either_direction"
        }
        FindStatement::FieldValuePage(..) | FindStatement::FieldMissingPage(..) => {
            "a_field_sort_seeks_its_marker_rows_and_pages_its_missing_section_by_path"
        }
        FindStatement::KnownKey | FindStatement::FieldUniverse => {
            "a_known_key_and_the_field_universe_read_the_presence_rows_alone"
        }
        FindStatement::BareDirectory => "a_bare_directory_probe_is_two_seeks_of_the_path_index",
        FindStatement::OffsetSpellings => {
            "a_date_keys_offset_spellings_are_two_seeks_of_the_offset_index"
        }
        FindStatement::MatchProbe => {
            "a_match_probe_reads_the_full_text_index_through_its_selection"
        }
        FindStatement::HydrateDocuments
        | FindStatement::NestedHead(_)
        | FindStatement::NestedTotal(_)
        | FindStatement::FindingHead
        | FindStatement::FindingTotal
        | FindStatement::FindingCandidates
        | FindStatement::FindingClasses => {
            "hydration_reads_the_page_rows_by_id_and_each_collection_by_its_ordinal_index"
        }
        FindStatement::ClassHead
        | FindStatement::ClassTotal
        | FindStatement::CandidateSuffixes
        | FindStatement::LinkTargets => "a_read_of_targets_seeks_the_class_or_the_path_each_names",
        FindStatement::PartCeiling | FindStatement::DocumentSpan | FindStatement::NullCeiling => {
            "a_part_ceiling_probe_reads_the_parts_own_seek_and_stops_past_the_ceiling"
        }
        FindStatement::PartCount => {
            "a_part_keeping_many_beside_an_ordered_one_costs_one_count_that_stops_past_the_ceiling"
        }
        FindStatement::TagDescendants => "a_tags_descendants_are_one_seek_per_name",
        FindStatement::PartPass | FindStatement::ValueCeiling => {
            "a_pass_reads_its_keys_values_once_and_only_past_the_ceiling"
        }
    }
}

/// Which test bars each filter the builder names. Exhaustive for the reason
/// [`statement_barred_by`] is.
fn filter_barred_by(filter: ReadFilter) -> &'static str {
    match filter {
        ReadFilter::ExcludePathGlob(_) => {
            "a_first_match_seeks_its_members_and_tests_excluded_paths_at_their_keys"
        }
        ReadFilter::Equal(_)
        | ReadFilter::NotEqual(_)
        | ReadFilter::Member(_)
        | ReadFilter::Present
        | ReadFilter::Absent
        | ReadFilter::Before(_)
        | ReadFilter::After(_)
        | ReadFilter::OnDay
        | ReadFilter::StartsWith(_)
        | ReadFilter::EndsWith(_)
        | ReadFilter::Contains(_)
        | ReadFilter::FullText
        | ReadFilter::PathGlob(_)
        | ReadFilter::Resolves(_)
        | ReadFilter::Tag
        | ReadFilter::TagTree
        | ReadFilter::Finding
        | ReadFilter::AnyFinding
        | ReadFilter::LinksTo(_) => "every_filter_seeks_the_index_its_values_are_bounds_for",
    }
}

/// Every form a filter slot takes: a filter that compares values compares
/// under either order, and each order is a form its bar has to probe.
/// Exhaustive, so a filter added to [`ReadFilter`] names its forms here.
fn forms_of(filter: ReadFilter) -> Vec<ReadFilter> {
    let orders = [FieldOrder::Raw, FieldOrder::Typed];
    match filter {
        ReadFilter::Equal(_) => FieldMatch::ALL.map(ReadFilter::Equal).to_vec(),
        ReadFilter::NotEqual(_) => FieldMatch::ALL.map(ReadFilter::NotEqual).to_vec(),
        ReadFilter::Member(_) => FieldMatch::ALL.map(ReadFilter::Member).to_vec(),
        ReadFilter::Before(_) => orders.map(ReadFilter::Before).to_vec(),
        ReadFilter::After(_) => orders.map(ReadFilter::After).to_vec(),
        ReadFilter::StartsWith(_) => PartialText::ALL.map(ReadFilter::StartsWith).to_vec(),
        ReadFilter::EndsWith(_) => PartialText::ALL.map(ReadFilter::EndsWith).to_vec(),
        ReadFilter::Contains(_) => PartialText::ALL.map(ReadFilter::Contains).to_vec(),
        ReadFilter::Resolves(_) => [SuffixKey::Comparison].map(ReadFilter::Resolves).to_vec(),
        ReadFilter::LinksTo(_) => [SuffixKey::Comparison].map(ReadFilter::LinksTo).to_vec(),
        ReadFilter::PathGlob(_) | ReadFilter::ExcludePathGlob(_) => [
            StoredPathOrder::Sensitive,
            StoredPathOrder::AsciiCaseInsensitive,
        ]
        .map(|order| {
            if matches!(filter, ReadFilter::ExcludePathGlob(_)) {
                ReadFilter::ExcludePathGlob(order)
            } else {
                ReadFilter::PathGlob(order)
            }
        })
        .to_vec(),
        ReadFilter::Present
        | ReadFilter::Absent
        | ReadFilter::OnDay
        | ReadFilter::FullText
        | ReadFilter::Tag
        | ReadFilter::TagTree
        | ReadFilter::Finding
        | ReadFilter::AnyFinding => vec![filter],
    }
}

/// **Every statement and every filter the builder names carries a bar**, and
/// one bar judges each. The path-page bar judges the statements [`PAGE_BARS`]
/// names and the fingerprint read; the field-sort bar judges both sections of
/// every [`FIELD_BARS`] entry; the key-probe bar judges [`KEY_PROBES`]; the
/// bare-directory bar, the match-probe bar, the offset-spelling bar and the
/// part-ceiling and part-count bars their one probe each, and the pass bar a
/// pass and the count that weighs it; the
/// hydration bar [`hydration_statements`]; the filter bar judges [`filter_bars`]. A bar
/// ranges over the order and the direction a statement carries, and those are
/// not slots, so each bar's statements are read as the set of slots it
/// reaches: across the bars, those sets cover the enumeration exactly once,
/// and the filter bar's table holds each filter slot exactly once, probing each
/// of the slot's [`forms_of`] — both orders of a filter that compares values —
/// and no form of another slot. A statement
/// dropped from the list a bar iterates leaves a slot empty here, and one two
/// bars claim fills a slot twice.
#[test]
fn the_find_bars_cover_every_statement_and_filter_once() {
    let per_bar: [Vec<FindStatement>; 12] = [
        PAGE_BARS.iter().map(|(statement, ..)| *statement).collect(),
        FIELD_BARS
            .iter()
            .flat_map(|bar| [bar.valued, bar.missing])
            .collect(),
        KEY_PROBES.to_vec(),
        vec![FindStatement::BareDirectory],
        vec![FindStatement::MatchProbe],
        crate::find_advisory::OFFSET_PROBES.to_vec(),
        hydration_statements(),
        crate::links::LINK_READS.to_vec(),
        vec![
            FindStatement::PartCeiling,
            FindStatement::DocumentSpan,
            FindStatement::NullCeiling,
        ],
        vec![FindStatement::PartCount],
        vec![FindStatement::PartPass, FindStatement::ValueCeiling],
        vec![FindStatement::TagDescendants],
    ];
    let mut slots: Vec<usize> = Vec::new();
    for statements in &per_bar {
        let mut reached: Vec<usize> = statements
            .iter()
            .map(|statement| statement.slot())
            .collect();
        reached.sort_unstable();
        reached.dedup();
        slots.extend(reached);
    }
    slots.sort_unstable();
    assert_eq!(
        slots,
        (0..FIND_STATEMENTS).collect::<Vec<usize>>(),
        "the find bars do not judge every statement slot exactly once: {per_bar:?}"
    );
    let judged: Vec<FindStatement> = per_bar.into_iter().flatten().collect();
    for (slot, statement) in FindStatement::all().into_iter().enumerate() {
        assert_eq!(statement.slot(), slot, "{statement:?} claims another slot");
    }

    let filters: Vec<ReadFilter> = filter_bars()
        .iter()
        .map(|bar| bar.shape)
        .chain([ReadFilter::ExcludePathGlob(StoredPathOrder::Sensitive)])
        .collect();
    let mut filter_slots: Vec<usize> = filters.iter().map(|filter| filter.slot()).collect();
    filter_slots.sort_unstable();
    assert_eq!(
        filter_slots,
        (0..READ_FILTERS).collect::<Vec<usize>>(),
        "the filter bar does not judge every filter slot exactly once: {filters:?}"
    );
    for (slot, filter) in ReadFilter::all().into_iter().enumerate() {
        assert_eq!(filter.slot(), slot, "{filter:?} claims another slot");
    }
    for bar in filter_bars() {
        let mut probed: Vec<ReadFilter> = Vec::new();
        for (_, form, _) in &bar.probes {
            if !probed.contains(form) {
                probed.push(*form);
            }
        }
        let forms = forms_of(bar.shape);
        assert!(
            probed.len() == forms.len() && forms.iter().all(|form| probed.contains(form)),
            "the bar for {:?} probes {probed:?}, not its forms {forms:?}",
            bar.shape
        );
    }

    let bars: std::collections::BTreeSet<&str> = judged
        .into_iter()
        .map(statement_barred_by)
        .chain(filters.into_iter().map(filter_barred_by))
        .collect();
    assert_eq!(
        bars,
        [
            "a_bare_directory_probe_is_two_seeks_of_the_path_index",
            "a_date_keys_offset_spellings_are_two_seeks_of_the_offset_index",
            "a_field_sort_seeks_its_marker_rows_and_pages_its_missing_section_by_path",
            "a_first_match_seeks_its_members_and_tests_excluded_paths_at_their_keys",
            "a_known_key_and_the_field_universe_read_the_presence_rows_alone",
            "a_match_probe_reads_the_full_text_index_through_its_selection",
            "a_part_ceiling_probe_reads_the_parts_own_seek_and_stops_past_the_ceiling",
            "a_part_keeping_many_beside_an_ordered_one_costs_one_count_that_stops_past_the_ceiling",
            "a_pass_reads_its_keys_values_once_and_only_past_the_ceiling",
            "a_path_page_seeks_the_case_insensitive_index_in_either_direction",
            "a_read_of_targets_seeks_the_class_or_the_path_each_names",
            "a_tags_descendants_are_one_seek_per_name",
            "every_filter_seeks_the_index_its_values_are_bounds_for",
            "hydration_reads_the_page_rows_by_id_and_each_collection_by_its_ordinal_index",
        ]
        .into_iter()
        .collect()
    );
}

// ---- the page bars ----

/// The path pages, each with the constraint its search opens on
/// `documents_path_nocase`.
const PAGE_BARS: &[(FindStatement, Direction, &str)] = &[
    (
        FindStatement::PathPage(PageDirection::Ascending),
        Direction::Ascending,
        "((path,path)>(?,?))",
    ),
    (
        FindStatement::PathPage(PageDirection::Descending),
        Direction::Descending,
        "((path,path)<(?,?))",
    ),
];

/// **A path page is a seek of the case-insensitive path index, in either
/// direction and from a continuation alike.** The order the page states — the
/// path folded by ASCII case, the bytewise path breaking the tie — is the order
/// `documents_path_nocase` holds, so the rows come off the index in page order
/// and nothing sorts. A continuation is explained with its position bound, and
/// the position is the search's bound, the folded path and then the path
/// bytewise: `((path,path)>(?,?))` ascending, `((path,path)<(?,?))`
/// descending.
///
/// The fingerprint read a finding filter binds is the snapshot's one point read,
/// a primary-key seek of `meta`.
///
/// Controls: the case-insensitive index dropped, the page reads another index
/// and sorts; a continuation plan rebuilt without its bound constraint fails the
/// constraint bar.
#[test]
fn a_path_page_seeks_the_case_insensitive_index_in_either_direction() {
    let mut seeded = Seeded::new("find-path-page");
    let resumed = |seeded: &Seeded, params: FindParams| seeded.resumed(&params, None, "notes/B.md");
    let judge = |page: &QueryPlan, constraint: &str| {
        page.assert_no_full_scan();
        page.assert_searches_through("documents", Access::Index("documents_path_nocase"));
        page.assert_search_constraint("documents", constraint);
        page.assert_no_temp_btree();
    };
    for (statement, direction, constraint) in PAGE_BARS {
        let params = sorted(SortKey::path(), *direction);
        for params in [params.clone(), resumed(&seeded, params)] {
            judge(&plan_of(&seeded.plans(&params), *statement), constraint);
        }
    }
    // A request that names no order pages by path, ascending.
    judge(
        &plan_of(
            &seeded.plans(&request()),
            FindStatement::PathPage(PageDirection::Ascending),
        ),
        "((path,path)>(?,?))",
    );

    // Control: the continuation's bound taken out of the search it opens.
    let continued = plan_of(
        &seeded.plans(&resumed(
            &seeded,
            sorted(SortKey::path(), Direction::Ascending),
        )),
        FindStatement::PathPage(PageDirection::Ascending),
    );
    let unbounded = QueryPlan::new(
        continued.sql(),
        continued
            .rows()
            .iter()
            .map(|row| {
                PlanRow::new(
                    row.id,
                    row.parent,
                    row.detail.replace(" ((path,path)>(?,?))", ""),
                )
            })
            .collect(),
    );
    failure_of("a continuation that seeks from no bound", || {
        judge(&unbounded, "((path,path)>(?,?))")
    });

    // Control: the index the order is held by, gone.
    seeded.drop_index("documents_path_nocase");
    for (statement, direction, constraint) in PAGE_BARS {
        let plans = seeded.plans(&sorted(SortKey::path(), *direction));
        failure_of("documents_path_nocase dropped", || {
            judge(&plan_of(&plans, *statement), constraint)
        });
    }
}

/// One field order's two sections, and the marker index its valued section
/// seeks.
struct FieldBar {
    key: &'static str,
    valued: FindStatement,
    missing: FindStatement,
    direction: Direction,
    marker_index: &'static str,
    valued_constraint: &'static str,
    missing_constraint: &'static str,
}

/// Each field order in each direction: raw over `status`, which is declared
/// without a type, and typed over `count`, which carries one.
const FIELD_BARS: &[FieldBar] = &[
    FieldBar {
        key: "status",
        valued: FindStatement::FieldValuePage(FieldOrder::Raw, PageDirection::Ascending),
        missing: FindStatement::FieldMissingPage(FieldOrder::Raw, PageDirection::Ascending),
        direction: Direction::Ascending,
        marker_index: "document_fields_least_raw",
        valued_constraint: "(key=? AND (raw,path,path)>(?,?,?))",
        missing_constraint: "((path,path)>(?,?))",
    },
    FieldBar {
        key: "status",
        valued: FindStatement::FieldValuePage(FieldOrder::Raw, PageDirection::Descending),
        missing: FindStatement::FieldMissingPage(FieldOrder::Raw, PageDirection::Descending),
        direction: Direction::Descending,
        marker_index: "document_fields_least_raw",
        valued_constraint: "(key=? AND (raw,path,path)<(?,?,?))",
        missing_constraint: "((path,path)<(?,?))",
    },
    FieldBar {
        key: "count",
        valued: FindStatement::FieldValuePage(FieldOrder::Typed, PageDirection::Ascending),
        missing: FindStatement::FieldMissingPage(FieldOrder::Typed, PageDirection::Ascending),
        direction: Direction::Ascending,
        marker_index: "document_fields_least_typed",
        valued_constraint: "(key=? AND (typed,path,path)>(?,?,?))",
        missing_constraint: "((path,path)>(?,?))",
    },
    FieldBar {
        key: "count",
        valued: FindStatement::FieldValuePage(FieldOrder::Typed, PageDirection::Descending),
        missing: FindStatement::FieldMissingPage(FieldOrder::Typed, PageDirection::Descending),
        direction: Direction::Descending,
        marker_index: "document_fields_least_typed",
        valued_constraint: "(key=? AND (typed,path,path)<(?,?,?))",
        missing_constraint: "((path,path)<(?,?))",
    },
];

/// Judge a field sort's valued section: one seek of the marker index from the
/// page's position, rows in page order.
fn judge_valued(page: &QueryPlan, bar: &FieldBar) {
    page.assert_no_full_scan();
    page.assert_searches_through("document_fields", Access::Index(bar.marker_index));
    page.assert_search_constraint("document_fields", bar.valued_constraint);
    page.assert_no_temp_btree();
}

/// Judge a field sort's missing section: the answer's path order off
/// `documents_path_nocase` from the page's position, and one primary-key seek
/// per document for its marker.
fn judge_missing(page: &QueryPlan, bar: &FieldBar) {
    page.assert_no_full_scan();
    page.assert_searches_through("documents", Access::Index("documents_path_nocase"));
    page.assert_search_constraint("documents", bar.missing_constraint);
    page.assert_searches_through("document_fields", Access::PrimaryKey);
    page.assert_search_constraint("document_fields", "(document=? AND key=?)");
    page.assert_no_temp_btree();
}

/// **A field sort seeks its marker rows, and pages its missing section by
/// path, on either root.** The valued section reads the order's marker index —
/// one row per document, its least value, then the path folded and bytewise —
/// from the page's `(value, path)` position, so the page reads its own rows and
/// none ahead of it, and nothing sorts. The missing section walks
/// `documents_path_nocase` from the page's path and seeks each document's
/// marker by primary key. Both are judged on a first page and on a
/// continuation into each section, which is where a keyset position is bound,
/// on a root that tells spellings apart and on one that folds them.
///
/// Controls: each marker index dropped, the valued section reads something
/// else; `documents_path_nocase` dropped, the missing section reads something
/// else; a continuation's plan rebuilt without its `(value, path)` bound fails
/// the constraint bar.
#[test]
fn a_field_sort_seeks_its_marker_rows_and_pages_its_missing_section_by_path() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        judge_field_sort_plans(Seeded::under("find-field-sort", order));
    }
}

/// [`a_field_sort_seeks_its_marker_rows_and_pages_its_missing_section_by_path`]
/// on one store.
fn judge_field_sort_plans(mut seeded: Seeded) {
    for bar in FIELD_BARS {
        let params = sorted(SortKey::field(bar.key), bar.direction);
        let in_valued = seeded.resumed(&params, Some("m"), "notes/a.md");
        let in_missing = seeded.resumed(&params, None, "notes/a.md");
        let first = seeded.plans(&params);
        judge_valued(&plan_of(&first, bar.valued), bar);
        judge_missing(&plan_of(&first, bar.missing), bar);
        judge_valued(&plan_of(&seeded.plans(&in_valued), bar.valued), bar);
        judge_missing(&plan_of(&seeded.plans(&in_missing), bar.missing), bar);

        // Control: the continuation's `(value, path)` bound taken out.
        let resumed = plan_of(&seeded.plans(&in_valued), bar.valued);
        let bound = bar
            .valued_constraint
            .strip_prefix("(key=? AND ")
            .and_then(|rest| rest.strip_suffix(')'))
            .expect("a valued constraint leads with the key");
        let unbounded = QueryPlan::new(
            resumed.sql(),
            resumed
                .rows()
                .iter()
                .map(|row| {
                    PlanRow::new(
                        row.id,
                        row.parent,
                        row.detail.replace(&format!(" AND {bound}"), ""),
                    )
                })
                .collect(),
        );
        failure_of("a continuation that seeks from the key alone", || {
            judge_valued(&unbounded, bar)
        });
    }

    for index in ["document_fields_least_raw", "document_fields_least_typed"] {
        seeded.drop_index(index);
        for bar in FIELD_BARS.iter().filter(|bar| bar.marker_index == index) {
            let plans = seeded.plans(&sorted(SortKey::field(bar.key), bar.direction));
            failure_of(&format!("{index} dropped"), || {
                judge_valued(&plan_of(&plans, bar.valued), bar)
            });
        }
    }
    seeded.drop_index("documents_path_nocase");
    for bar in FIELD_BARS {
        let plans = seeded.plans(&sorted(SortKey::field(bar.key), bar.direction));
        failure_of("documents_path_nocase dropped", || {
            judge_missing(&plan_of(&plans, bar.missing), bar)
        });
    }
}

// ---- the probe bars ----

/// The statements that ask whether a key is known and what the field universe
/// holds.
const KEY_PROBES: [FindStatement; 2] = [FindStatement::KnownKey, FindStatement::FieldUniverse];

/// **Whether a key is known, and what the field universe holds, are read off
/// the presence rows alone.** Whether a key is known is one existence seek of
/// `document_fields_presence` at the key. The universe is a walk of the same
/// index that seeks past each key to the next — `(key>?)` at every step — so
/// it reads one entry per distinct key, never the rows that carry them, and
/// never the table. A declared key asks neither.
///
/// Controls: the presence index dropped, both statements read something else.
#[test]
fn a_known_key_and_the_field_universe_read_the_presence_rows_alone() {
    let mut seeded = Seeded::new("find-key-probes");
    // `seen` is declared nowhere and no document carries it, so the request
    // asks whether it is known and, finding it is not, walks the universe.
    let params = request().with_predicates([Predicate::has("seen")]);
    let judge_known = |plans: &[FindPlan]| {
        let known = plan_of(plans, FindStatement::KnownKey);
        known.assert_no_full_scan();
        known.assert_searches_through("document_fields", Access::Index("document_fields_presence"));
        known.assert_search_constraint("document_fields", "(key=?)");
    };
    let judge_universe = |plans: &[FindPlan]| {
        let universe = plan_of(plans, FindStatement::FieldUniverse);
        universe.assert_no_full_scan_of("document_fields");
        universe.assert_no_temp_btree();
        universe
            .assert_searches_through("document_fields", Access::Index("document_fields_presence"));
        universe.assert_search_constraint("document_fields", "(key>?)");
        assert_eq!(
            universe.searches_of("document_fields").len(),
            2,
            "the universe reaches the presence rows other than by its first and its next \
             seek: {:?}",
            universe.rows()
        );
    };
    let plans = seeded.plans(&params);
    judge_known(&plans);
    judge_universe(&plans);

    let declared_only = seeded.plans(
        &request()
            .with_predicates([Predicate::has("status")])
            .with_sort(Sort::new(SortKey::field("count"), Direction::Ascending)),
    );
    assert!(
        declared_only.iter().all(|plan| !KEY_PROBES
            .map(ReadStatement::Find)
            .contains(&plan.statement)),
        "a declared key asked the snapshot whether it is known: {declared_only:?}"
    );

    seeded.drop_index("document_fields_presence");
    let plans = seeded.plans(&params);
    failure_of("document_fields_presence dropped, the key probe", || {
        judge_known(&plans)
    });
    failure_of("document_fields_presence dropped, the universe", || {
        judge_universe(&plans)
    });
}

/// **A bare-directory probe is two seeks of the path index the root's order
/// selects**: one at the path, which finds no document there, and one of the
/// range beneath it, which finds one that stands under it — on
/// `documents_path` where the root tells spellings apart, and on
/// `documents_path_nocase` where it folds ASCII case. Each is judged on the
/// rows its own subquery reads.
///
/// Controls: on each root, its index dropped, neither seek is one.
#[test]
fn a_bare_directory_probe_is_two_seeks_of_the_path_index() {
    for (order, index, spelled) in [
        (StoredPathOrder::Sensitive, "documents_path", "notes"),
        (
            StoredPathOrder::AsciiCaseInsensitive,
            "documents_path_nocase",
            "NOTES",
        ),
    ] {
        let mut seeded = Seeded::under(&format!("find-bare-directory-{}", order.as_str()), order);
        let params = request().with_predicates([Predicate::path(spelled)]);
        let judge = |plan: &QueryPlan| {
            plan.assert_no_full_scan();
            let at = rows_of(plan, "da");
            at.assert_searches_through("documents", Access::Index(index));
            at.assert_search_constraint("documents", "(path=?)");
            let under = rows_of(plan, "du");
            under.assert_searches_through("documents", Access::Index(index));
            under.assert_search_constraint("documents", "(path>? AND path<?)");
        };
        judge(&plan_of(
            &seeded.plans(&params),
            FindStatement::BareDirectory,
        ));
        // A glob with a wildcard is no directory, and asks nothing.
        assert!(
            seeded
                .plans(&request().with_predicates([Predicate::path("notes/*")]))
                .iter()
                .all(|plan| plan.statement != ReadStatement::Find(FindStatement::BareDirectory))
        );

        seeded.drop_index(index);
        let plan = plan_of(&seeded.plans(&params), FindStatement::BareDirectory);
        failure_of(&format!("{index} dropped"), || judge(&plan));
    }
}

/// **An existence check is one select-one-shaped statement.** Whether a key is
/// known, whether a path is a bare directory, and whether the full-text engine
/// reads a query are each asked once per request, as a single `EXISTS` over a
/// `SELECT 1` subquery: one row answers, and the subquery stops at the first
/// row it finds rather than reading every row that would. So each probe's work
/// holds flat as the rows it would find grow: over 50 and over 500 documents
/// that all carry an undeclared key, stand beneath the directory and match the
/// query, the probe runs the same number of operations.
#[test]
fn an_existence_check_is_one_select_exists_statement() {
    let seeded = Seeded::new("find-existence-shape");
    for (part, statement) in [
        (Predicate::has("seen"), FindStatement::KnownKey),
        (Predicate::path("notes"), FindStatement::BareDirectory),
        (Predicate::matches("interloper"), FindStatement::MatchProbe),
    ] {
        let probe = plan_of(
            &seeded.plans(&request().with_predicates([part.clone()])),
            statement,
        );
        let sql = probe.sql().split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            sql.starts_with("SELECT EXISTS (SELECT 1 ")
                || sql.starts_with("SELECT NOT EXISTS (SELECT 1 "),
            "{part:?} asked {statement:?} as something other than one EXISTS: {sql}"
        );
        probe.assert_no_full_scan();
    }

    let (small, large) = (
        Seeded::with_bulk("find-existence-work-small", 50),
        Seeded::with_bulk("find-existence-work-large", 500),
    );
    // `count` left undeclared, so whether a document carries it is asked.
    let undeclared = ContentModel::under(SEED_SCHEMA).declare("status");
    let probe_steps = |seeded: &Seeded, part: &Predicate, statement: FindStatement| {
        let plans = seeded.plans_under(&request().with_predicates([part.clone()]), &undeclared);
        let steps: Vec<u64> = plans
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Find(statement))
            .map(|plan| plan.vm_steps)
            .collect();
        assert_eq!(steps.len(), 1, "{part:?} ran {statement:?} {steps:?}");
        steps[0]
    };
    for (part, statement) in [
        (Predicate::has("count"), FindStatement::KnownKey),
        (Predicate::path("bulk"), FindStatement::BareDirectory),
        (Predicate::matches("body"), FindStatement::MatchProbe),
    ] {
        let (at_small, at_large) = (
            probe_steps(&small, &part, statement),
            probe_steps(&large, &part, statement),
        );
        assert!(at_small > 0, "{part:?} ran {statement:?} as no work");
        assert_eq!(
            at_small, at_large,
            "{part:?} asked {statement:?} with work that grew with the rows it would find"
        );
    }
}

/// **A match probe is one read of the full-text index through its `MATCH`
/// selection**, which is the step at which the engine parses the query: the
/// probe reads no relation end to end, and asks the index nothing but the
/// query. Only a match part probes; a request without one asks nothing.
///
/// Control: the plan rebuilt with its `MATCH` selection taken out, the read
/// the engine would make without parsing the query, fails the bar.
#[test]
fn a_match_probe_reads_the_full_text_index_through_its_selection() {
    let seeded = Seeded::new("find-match-probe");
    let judge = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        assert!(
            plan.rows().iter().any(|row| matches!(
                row.scan_target(),
                Some(norn_testkit::explain::ScanTarget::VirtualTable { specification, .. })
                    if specification.starts_with('M')
            )),
            "the match probe does not read `documents_fts` through its MATCH selection: {:?}\n\
             emitted SQL: {}",
            plan.rows(),
            plan.sql()
        );
    };
    let params = request().with_predicates([Predicate::matches("interloper")]);
    let probe = plan_of(&seeded.plans(&params), FindStatement::MatchProbe);
    judge(&probe);
    assert!(
        seeded
            .plans(&request().with_predicates([Predicate::tag("draft")]))
            .iter()
            .all(|plan| plan.statement != ReadStatement::Find(FindStatement::MatchProbe))
    );

    let unselected = QueryPlan::new(
        probe.sql(),
        probe
            .rows()
            .iter()
            .map(|row| PlanRow::new(row.id, row.parent, row.detail.replace("0:M1", "0:")))
            .collect(),
    );
    failure_of("a match probe with no MATCH selection", || {
        judge(&unselected)
    });
}

/// Every hydration statement: the document rows, each collection's head and
/// total, and the findings column's head and total and the candidate heads
/// and classes of the findings it read.
fn hydration_statements() -> Vec<FindStatement> {
    std::iter::once(FindStatement::HydrateDocuments)
        .chain(Nested::ALL.into_iter().flat_map(|nested| {
            [
                FindStatement::NestedHead(nested),
                FindStatement::NestedTotal(nested),
            ]
        }))
        .chain([
            FindStatement::FindingHead,
            FindStatement::FindingTotal,
            FindStatement::FindingCandidates,
            FindStatement::FindingClasses,
        ])
        .collect()
}

/// The index a collection's head and total seek.
fn ordinal_index(nested: Nested) -> String {
    format!("{}_document_ordinal", nested.table())
}

/// **A page's rows are read by row id, and each collection by its ordinal
/// index.** The document rows are primary-key seeks of the page's ids. A
/// collection's head seeks `(document, ordinal)` for each id with the ceiling
/// as the ordinal's bound, so a document's rows past it are never reached; its
/// total counts the same index, and never the table. A total is counted only
/// for a document whose head the ceiling filled, so the page holds one whose
/// every collection fills it, and each total runs. **The findings column is
/// read by path**: its head seeks `findings_path` at each page path and the
/// active fingerprint, in `(position, kind, id)` order with nothing sorted,
/// stopping at the ceiling, and reaches each finding it kept by row id; its
/// total counts the same index; and the candidate heads and classes of the
/// findings it read are primary-key seeks of their ids. Each holds on either
/// root.
///
/// Controls: the document plan rebuilt with its row-id seek as a scan; each
/// ordinal index dropped, its head and total read something else;
/// `findings_path` dropped, the findings head and total read something else;
/// the candidate and class reads rebuilt as scans.
#[test]
fn hydration_reads_the_page_rows_by_id_and_each_collection_by_its_ordinal_index() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        judge_hydration(Seeded::under("find-hydration", order));
    }
}

/// [`hydration_reads_the_page_rows_by_id_and_each_collection_by_its_ordinal_index`]
/// on one store.
fn judge_hydration(mut seeded: Seeded) {
    let mut full = document("long/full.md", "hash-full", "a body\n");
    full.tags = (0..NESTED_ROW_CEILING)
        .map(|index| TagFact {
            name: format!("t{index:03}"),
            source: TagSource::Frontmatter,
            span: None,
        })
        .collect();
    full.headings = (0..NESTED_ROW_CEILING)
        .map(|index| HeadingFact {
            level: 2,
            text: format!("heading {index}"),
            reading: format!("heading {index}"),
            slug: format!("heading-{index}"),
            span: Span {
                line: index as u64 + 1,
                column: 1,
                byte_offset: 0,
            },
            body_offset: 0,
            inside_container: false,
        })
        .collect();
    full.blocks = (0..NESTED_ROW_CEILING)
        .map(|index| BlockFact {
            block_id: format!("b{index}"),
            span: None,
        })
        .collect();
    // Links written with a protocol name no document, so the head resolves
    // none of them: what this bar judges is how the rows are read.
    full.links = (0..NESTED_ROW_CEILING)
        .map(|index| LinkFact {
            field: None,
            family: LinkFamily::Markdown,
            embed: false,
            protocol: Some("https".to_string()),
            target: format!("example.com/{index}"),
            title: Some(String::new()),
            anchor: None,
            span: Some(Span {
                line: 1,
                column: 1,
                byte_offset: 0,
            }),
        })
        .collect();
    let mut writing = seeded.store.begin_request();
    write_documents(&mut writing, &[full]);
    for _ in 0..NESTED_ROW_CEILING {
        writing
            .record_finding(&path_names_no_document_in_class(
                "long/full.md",
                "glossary",
                "glossary/",
                &["other/glossary.md"],
                1,
            ))
            .expect("recording a finding");
    }
    let params = request().with_columns([
        Column::fields(),
        Column::body(),
        Column::tags(),
        Column::headings(),
        Column::blocks(),
        Column::links(),
        Column::findings(),
    ]);
    let judge_documents = |plan: &QueryPlan| {
        plan.assert_no_full_scan();
        plan.assert_searches_through("documents", Access::RowId);
        plan.assert_search_constraint("documents", "(rowid=?)");
    };
    let judge_head = |plans: &[FindPlan], nested: Nested| {
        let index = ordinal_index(nested);
        let head = plan_of(plans, FindStatement::NestedHead(nested));
        head.assert_no_full_scan();
        head.assert_searches_through(nested.table(), Access::Index(&index));
        head.assert_search_constraint(nested.table(), "(document=? AND ordinal<?)");
    };
    let judge_total = |plans: &[FindPlan], nested: Nested| {
        let index = ordinal_index(nested);
        let total = plan_of(plans, FindStatement::NestedTotal(nested));
        total.assert_no_full_scan();
        total.assert_searches_through(nested.table(), Access::Index(&index));
        total.assert_search_constraint(nested.table(), "(document=?)");
    };
    let judge_finding_head = |plans: &[FindPlan]| {
        let head = plan_of(plans, FindStatement::FindingHead);
        head.assert_no_full_scan();
        let seek = rows_of(&head, "h");
        seek.assert_searches_through("findings", Access::Index("findings_path"));
        seek.assert_search_constraint("findings", "(path=? AND vault_schema_fingerprint=?)");
        assert!(
            head.rows()
                .iter()
                .all(|row| !row.detail.contains("TEMP B-TREE")),
            "a findings head sorted: {:?}\nemitted SQL: {}",
            head.rows(),
            head.sql()
        );
        rows_of(&head, "f").assert_searches_through("findings", Access::RowId);
    };
    let judge_finding_total = |plans: &[FindPlan]| {
        let total = plan_of(plans, FindStatement::FindingTotal);
        total.assert_no_full_scan();
        total.assert_searches_through("findings", Access::Index("findings_path"));
        total.assert_search_constraint("findings", "(path=? AND vault_schema_fingerprint=?)");
    };
    let judge_by_finding = |plan: &QueryPlan, table: &str| {
        plan.assert_no_full_scan();
        plan.assert_searches_through(table, Access::PrimaryKey);
        plan.assert_search_constraint(table, "(finding=?)");
    };
    let plans = seeded.plans(&params);
    let documents = plan_of(&plans, FindStatement::HydrateDocuments);
    judge_documents(&documents);
    for nested in Nested::ALL {
        judge_head(&plans, nested);
        judge_total(&plans, nested);
    }
    judge_finding_head(&plans);
    judge_finding_total(&plans);
    let candidates = plan_of(&plans, FindStatement::FindingCandidates);
    judge_by_finding(&candidates, "finding_candidates");
    let classes = plan_of(&plans, FindStatement::FindingClasses);
    judge_by_finding(&classes, "finding_classes");

    // Control: the candidate and class reads, each rebuilt as a scan.
    for (plan, alias, table) in [
        (&candidates, "c", "finding_candidates"),
        (&classes, "k", "finding_classes"),
    ] {
        let scanned = QueryPlan::new(
            plan.sql(),
            plan.rows()
                .iter()
                .map(|row| {
                    let detail = if row.detail.starts_with(&format!("SEARCH {alias} ")) {
                        format!("SCAN {alias}")
                    } else {
                        row.detail.clone()
                    };
                    PlanRow::new(row.id, row.parent, detail)
                })
                .collect(),
        );
        failure_of(&format!("a {table} read that scans"), || {
            judge_by_finding(&scanned, table)
        });
    }

    // Control: the row-id seek taken out of the document plan.
    let scanned = QueryPlan::new(
        documents.sql(),
        documents
            .rows()
            .iter()
            .map(|row| {
                PlanRow::new(
                    row.id,
                    row.parent,
                    row.detail
                        .replace("SEARCH d USING INTEGER PRIMARY KEY (rowid=?)", "SCAN d"),
                )
            })
            .collect(),
    );
    failure_of("a document hydration that scans", || {
        judge_documents(&scanned)
    });

    // Control: the findings path index, dropped.
    seeded.drop_index("findings_path");
    let plans = seeded.plans(&params);
    failure_of("findings_path dropped, the findings head", || {
        judge_finding_head(&plans)
    });
    failure_of("findings_path dropped, the findings total", || {
        judge_finding_total(&plans)
    });

    // Control: each ordinal index, dropped.
    for nested in Nested::ALL {
        seeded.drop_index(&ordinal_index(nested));
        let plans = seeded.plans(&params);
        failure_of(
            &format!("{} dropped, the head", ordinal_index(nested)),
            || judge_head(&plans, nested),
        );
        failure_of(
            &format!("{} dropped, the total", ordinal_index(nested)),
            || judge_total(&plans, nested),
        );
    }
}

// ---- the filter bar ----

/// What one filter's rows are judged by.
enum Seek {
    /// The filter's alias searches `table` through `access`, every search of it
    /// carrying `constraint`. `dropped` is the index the control drops.
    Index {
        alias: &'static str,
        table: &'static str,
        access: Access<'static>,
        constraint: &'static str,
        dropped: &'static str,
    },
    /// The filter reads the full-text index through its own `MATCH` selection.
    FullText,
}

/// One filter slot, and the parts of a request that spell it.
struct FilterBar {
    shape: ReadFilter,
    probes: Vec<(Predicate, ReadFilter, Seek)>,
}

/// A seek of `document_fields` under `alias`.
fn field_seek(alias: &'static str, index: &'static str, constraint: &'static str) -> Seek {
    Seek::Index {
        alias,
        table: "document_fields",
        access: Access::Index(index),
        constraint,
        dropped: index,
    }
}

/// An equality, an inequality or a membership spelled by `part` under every
/// reading a key's values take ([`FieldMatch::ALL`]), each on the key
/// [`declared_readings`] reads that way, with the index its value rows are
/// sought in: `status` raw, `count` typed and the carrier `tags` folded, then
/// `kind`, `rank` and `labels` the same three ways under a declared shape. A
/// shaped reading also confirms its key's presence row, a primary-key seek
/// the plan holds to no full scan.
fn readings(
    part: impl Fn(&str, &str) -> Predicate,
    shape: fn(FieldMatch) -> ReadFilter,
) -> Vec<(Predicate, ReadFilter, Seek)> {
    FieldMatch::ALL
        .into_iter()
        .map(|reading| {
            let key = match (reading.column, reading.shaped) {
                (MatchedColumn::Raw, false) => "status",
                (MatchedColumn::Typed, false) => "count",
                (MatchedColumn::Folded, false) => "tags",
                (MatchedColumn::Raw, true) => "kind",
                (MatchedColumn::Typed, true) => "rank",
                (MatchedColumn::Folded, true) => "labels",
            };
            let seek = match reading.column {
                MatchedColumn::Raw => field_seek("fv", "document_fields_raw", "(key=? AND raw=?)"),
                MatchedColumn::Typed => {
                    field_seek("fv", "document_fields_typed", "(key=? AND typed=?)")
                }
                MatchedColumn::Folded => {
                    field_seek("fv", "document_fields_folded", "(key=? AND folded=?)")
                }
            };
            (part(key, "9"), shape(reading), seek)
        })
        .collect()
}

/// A partial match spelled by `part` in each text it compares
/// ([`PartialText::ALL`]), with the seek its rows are read by: `status` as
/// written, and `up`, declared a link, by the link's key.
fn partials(
    part: impl Fn(&str) -> Predicate,
    shape: fn(PartialText) -> ReadFilter,
    [written, link]: [&'static str; 2],
) -> Vec<(Predicate, ReadFilter, Seek)> {
    vec![
        (
            part("status"),
            shape(PartialText::Written),
            field_seek("fx", "document_fields_raw", written),
        ),
        (
            part("up"),
            shape(PartialText::Link),
            field_seek("fx", "document_fields_folded", link),
        ),
    ]
}

/// Every filter slot, once. A filter that compares values is spelled under
/// every reading of a key's values ([`readings`]), and a filter that orders
/// under both orders: `status` is declared without a type and `count` with
/// one.
fn filter_bars() -> Vec<FilterBar> {
    let target = |text: &str| ResolutionTarget::new(text).expect("a target");
    vec![
        FilterBar {
            shape: ReadFilter::Equal(FieldMatch::RAW),
            probes: readings(
                |key, value| Predicate::equal_to(key, value),
                ReadFilter::Equal,
            ),
        },
        FilterBar {
            shape: ReadFilter::NotEqual(FieldMatch::RAW),
            probes: readings(
                |key, value| Predicate::not_equal_to(key, value),
                ReadFilter::NotEqual,
            ),
        },
        FilterBar {
            shape: ReadFilter::Member(FieldMatch::RAW),
            probes: readings(
                |key, value| Predicate::in_any(key, [value.to_string(), "3".to_string()]),
                ReadFilter::Member,
            ),
        },
        FilterBar {
            shape: ReadFilter::Present,
            probes: vec![(
                Predicate::has("status"),
                ReadFilter::Present,
                field_seek(
                    "fv",
                    "document_fields_value_type",
                    "(key=? AND value_type=?)",
                ),
            )],
        },
        FilterBar {
            shape: ReadFilter::Absent,
            probes: vec![(
                Predicate::missing("status"),
                ReadFilter::Absent,
                field_seek("fp", "document_fields_presence", "(key=?)"),
            )],
        },
        FilterBar {
            shape: ReadFilter::Before(FieldOrder::Raw),
            probes: vec![
                (
                    Predicate::before("status", "open"),
                    ReadFilter::Before(FieldOrder::Raw),
                    field_seek("fb", "document_fields_raw", "(key=? AND raw<?)"),
                ),
                (
                    Predicate::before("count", "5"),
                    ReadFilter::Before(FieldOrder::Typed),
                    field_seek("fb", "document_fields_typed", "(key=? AND typed<?)"),
                ),
            ],
        },
        FilterBar {
            shape: ReadFilter::After(FieldOrder::Raw),
            probes: vec![
                (
                    Predicate::after("status", "done"),
                    ReadFilter::After(FieldOrder::Raw),
                    field_seek("fb", "document_fields_raw", "(key=? AND raw>?)"),
                ),
                (
                    Predicate::after("count", "5"),
                    ReadFilter::After(FieldOrder::Typed),
                    field_seek("fb", "document_fields_typed", "(key=? AND typed>?)"),
                ),
            ],
        },
        FilterBar {
            shape: ReadFilter::OnDay,
            probes: vec![(
                Predicate::on("status", DAY.parse::<CalendarDay>().expect("a day")),
                ReadFilter::OnDay,
                field_seek(
                    "fd",
                    "document_fields_raw",
                    "(key=? AND raw>? AND raw<?)",
                ),
            )],
        },
        FilterBar {
            shape: ReadFilter::StartsWith(PartialText::Written),
            probes: partials(
                |key| Predicate::starts_with(key, "op"),
                ReadFilter::StartsWith,
                ["(key=? AND raw>? AND raw<?)", "(key=? AND folded>? AND folded<?)"],
            ),
        },
        FilterBar {
            shape: ReadFilter::EndsWith(PartialText::Written),
            probes: partials(
                |key| Predicate::ends_with(key, "en"),
                ReadFilter::EndsWith,
                ["(key=? AND raw>?)", "(key=? AND folded>?)"],
            ),
        },
        FilterBar {
            shape: ReadFilter::Contains(PartialText::Written),
            probes: partials(
                |key| Predicate::contains(key, "pe"),
                ReadFilter::Contains,
                ["(key=? AND raw>?)", "(key=? AND folded>?)"],
            ),
        },
        FilterBar {
            shape: ReadFilter::FullText,
            probes: vec![(
                Predicate::matches("interloper"),
                ReadFilter::FullText,
                Seek::FullText,
            )],
        },
        FilterBar {
            shape: ReadFilter::PathGlob(StoredPathOrder::Sensitive),
            probes: vec![
                (
                    Predicate::path("notes/*.md"),
                    ReadFilter::PathGlob(StoredPathOrder::Sensitive),
                    Seek::Index {
                        alias: "dg",
                        table: "documents",
                        access: Access::Index("documents_path"),
                        constraint: "(path>? AND path<?)",
                        dropped: "documents_path",
                    },
                ),
                (
                    Predicate::path("Notes/*.md"),
                    ReadFilter::PathGlob(StoredPathOrder::AsciiCaseInsensitive),
                    Seek::Index {
                        alias: "dg",
                        table: "documents",
                        access: Access::Index("documents_path_nocase"),
                        constraint: "(path>? AND path<?)",
                        dropped: "documents_path_nocase",
                    },
                ),
            ],
        },
        FilterBar {
            shape: ReadFilter::Resolves(SuffixKey::Comparison),
            probes: [target("glossary"), target("v1.2#Heading")]
                .into_iter()
                .flat_map(|target| {
                    [
                        (
                            Predicate::resolves(target.clone()),
                            ReadFilter::Resolves(SuffixKey::Comparison),
                            Seek::Index {
                                alias: "da",
                                table: "documents",
                                access: Access::Index("documents_admitted_suffix_key"),
                                constraint: "(admitting_segments=? AND suffix_key>? AND suffix_key<?)",
                                dropped: "documents_admitted_suffix_key",
                            },
                        ),
                        (
                            Predicate::resolves(target),
                            ReadFilter::Resolves(SuffixKey::Comparison),
                            Seek::Index {
                                alias: "da",
                                table: "documents",
                                access: Access::Index("documents_admitted_suffix_key"),
                                constraint: "(admitting_segments=? AND suffix_key>? AND suffix_key<?)",
                                dropped: "documents_admitted_suffix_key",
                            },
                        ),
                    ]
                })
                .collect(),
        },
        FilterBar {
            shape: ReadFilter::Tag,
            // Every spelling seeks the folded index at the one folded name.
            probes: ["draft", "DRAFT"]
                .into_iter()
                .map(|spelling| {
                    (
                        Predicate::tag(spelling),
                        ReadFilter::Tag,
                        Seek::Index {
                            alias: "tg",
                            table: "document_tags",
                            access: Access::Index("document_tags_folded_name"),
                            constraint: "(folded_name=?)",
                            dropped: "document_tags_folded_name",
                        },
                    )
                })
                .collect(),
        },
        FilterBar {
            shape: ReadFilter::TagTree,
            probes: vec![(
                Predicate::tag("nest"),
                ReadFilter::TagTree,
                Seek::Index {
                    alias: "tu",
                    table: "document_tags",
                    access: Access::Index("document_tags_folded_name"),
                    constraint: "(folded_name>? AND folded_name<?)",
                    dropped: "document_tags_folded_name",
                },
            )],
        },
        FilterBar {
            shape: ReadFilter::LinksTo(SuffixKey::Comparison),
            probes: vec![
                (
                    Predicate::links_to(target("glossary")),
                    ReadFilter::LinksTo(SuffixKey::Comparison),
                    Seek::Index {
                        alias: "lk",
                        table: "link_keys",
                        access: Access::Index("link_keys_key"),
                        constraint: "(key=?)",
                        dropped: "link_keys_key",
                    },
                ),
                (
                    Predicate::links_to(target("glossary")),
                    ReadFilter::LinksTo(SuffixKey::Comparison),
                    Seek::Index {
                        alias: "lk",
                        table: "link_keys",
                        access: Access::Index("link_keys_key"),
                        constraint: "(key=?)",
                        dropped: "link_keys_key",
                    },
                ),
            ],
        },
        FilterBar {
            shape: ReadFilter::Finding,
            probes: vec![(
                Predicate::has_finding(FindingKind::BodyBytesNotUtf8),
                ReadFilter::Finding,
                Seek::Index {
                    alias: "fg",
                    table: "findings",
                    access: Access::Index("findings_fingerprint_kind_nocase"),
                    constraint: "(vault_schema_fingerprint=? AND kind=?)",
                    dropped: "findings_fingerprint_kind_nocase",
                },
            )],
        },
        FilterBar {
            shape: ReadFilter::AnyFinding,
            probes: vec![(
                Predicate::has_finding(FindingSelector::MissingAnchor),
                ReadFilter::AnyFinding,
                Seek::Index {
                    alias: "fg",
                    table: "findings",
                    access: Access::Index("findings_fingerprint_kind_nocase"),
                    constraint: "(vault_schema_fingerprint=? AND kind=?)",
                    dropped: "findings_fingerprint_kind_nocase",
                },
            )],
        },
    ]
}

/// The case behaviour of the root a filter form is compiled on: the folded
/// resolution and links-to forms, and the path form under the folding order,
/// are what a root that folds ASCII case compiles, and every other form is the
/// same on either root.
fn root_of(shape: ReadFilter) -> StoredPathOrder {
    match shape {
        ReadFilter::Resolves(SuffixKey::Comparison)
        | ReadFilter::LinksTo(SuffixKey::Comparison) => StoredPathOrder::AsciiCaseInsensitive,
        ReadFilter::PathGlob(order) => order,
        _ => StoredPathOrder::Sensitive,
    }
}

/// Judge the rows of a filter whose documents stand in the answer's path
/// order where it drives a path page ([`ReadFilter::is_path_ordered`]): the
/// index `seek` names, sought from the page's place — the folded and the
/// bytewise path past the key and the value, the container or the kind it is
/// held at. A path part seeks the folded order's index over its glob's folded
/// range on either root, which the place bounds as a test.
fn judge_from_the_place(page: &QueryPlan, shape: ReadFilter, seek: &Seek) {
    let Seek::Index {
        alias,
        table,
        access,
        constraint,
        ..
    } = seek
    else {
        panic!("{shape:?} drives a path page by an index seek");
    };
    let (access, constraint) = match shape {
        // A presence source walks the presence rows, where its set reads the
        // value rows.
        ReadFilter::Present => (
            Access::Index("document_fields_presence"),
            "(key=? AND container=? AND (path,path)>(?,?))".to_string(),
        ),
        // The page's place, folded into the glob's range, is the one lower
        // bound: a bound of the range's own beside it was sought instead,
        // from the range's opening on every page (NORN-393).
        ReadFilter::PathGlob(_) => (
            Access::Index("documents_path_nocase"),
            "((path,path)>(?,?) AND path<?)".to_string(),
        ),
        // A tag tree's source seeks each name it merges, where its set seeks
        // their range.
        ReadFilter::TagTree => (*access, "(folded_name=? AND (path,path)>(?,?))".to_string()),
        _ => {
            let leading = constraint
                .strip_suffix(')')
                .expect("a constraint closes its list");
            (*access, format!("{leading} AND (path,path)>(?,?))"))
        }
    };
    page.assert_no_full_scan();
    page.assert_no_temp_btree();
    let alias = match shape {
        ReadFilter::Present => "fp",
        ReadFilter::TagTree => "tg",
        _ => alias,
    };
    let rows = rows_of(page, alias);
    rows.assert_searches_through(table, access);
    rows.assert_search_constraint(table, &constraint);
}

/// Judge the rows of an excluding filter, which every page tests per
/// document: its table sought at the document's key, so the test reaches that
/// document's rows and never the rows the part names across the vault.
fn judge_tested_at_its_key(page: &QueryPlan, shape: ReadFilter, seek: &Seek) {
    let Seek::Index { alias, table, .. } = seek else {
        panic!("{shape:?} reads an index");
    };
    let constraint = match shape {
        ReadFilter::Absent => "(document=? AND key=? AND ordinal<?)",
        _ => "(document=? AND key=?)",
    };
    page.assert_no_full_scan();
    let rows = rows_of(page, alias);
    rows.assert_searches_through(table, Access::PrimaryKey);
    rows.assert_search_constraint(table, constraint);
}

/// Judge one filter's rows in a page's plan.
fn judge_filter(page: &QueryPlan, seek: &Seek) {
    page.assert_no_full_scan();
    match seek {
        Seek::Index {
            alias,
            table,
            access,
            constraint,
            ..
        } => {
            let rows = rows_of(page, alias);
            rows.assert_searches_through(table, *access);
            rows.assert_search_constraint(table, constraint);
        }
        Seek::FullText => {
            let rows = rows_of(page, "documents_fts");
            assert!(
                rows.rows().iter().any(|row| matches!(
                    row.scan_target(),
                    Some(norn_testkit::explain::ScanTarget::VirtualTable { specification, .. })
                        if specification.starts_with('M')
                )),
                "the full-text filter does not read `documents_fts` through its MATCH \
                 selection: {:?}\nemitted SQL: {}",
                page.rows(),
                page.sql()
            );
        }
    }
}

/// **Every filter is a membership test one index seek answers.** Each part of
/// a conjunction is judged on the rows its own subquery reads, bound by the
/// alias the filter reads its table under: equality, inequality and membership
/// seek `(key, raw)`, or `(key, typed)` on a key with a typed order; presence and absence the presence rows by key; a bound
/// the order's value column from the key; the full-text part the index's own
/// `MATCH` selection; the path part the glob's literal-prefix range on
/// `documents_path` where the root tells spellings apart, and the folded
/// prefix's range on `documents_path_nocase` where it folds ASCII case; the
/// resolution part each suffix range the target opens;
/// the tag part `(name)`, and with the tags nested under it their range of names
/// too; the finding part `(kind, fingerprint)`; and the
/// links-to part the link index at each key the named document is named by,
/// under the shared comparison key on every root. No step of any of these
/// pages reads a relation end to end.
///
/// Each filter is judged on the path page, and on the valued section of a field
/// sort, which reach the page's document through a row id and through the
/// field rows respectively. **On the path page, a filter whose documents stand
/// in the answer's path order seeks them from the page's place** (NORN-390):
/// the same index past its key and value, the folded and the bytewise path
/// bounded below; a presence part one seek per container; and a path part the
/// folded order's index from the page's place, folded into its glob's folded
/// range, on either root. **An
/// excluding filter is tested at each document's key** on every page: a seek of
/// its table's primary key, never of the rows it names across the vault.
///
/// Controls: the index each filter that keeps what it seeks reads is dropped,
/// and the same bar fails on the field sort's page; the full-text filter, whose
/// index cannot be dropped, is judged on a plan rebuilt with its `MATCH`
/// selection taken out.
#[test]
fn every_filter_seeks_the_index_its_values_are_bounds_for() {
    // One fixture per root: a filter form is compiled on the root its case
    // behaviour belongs to, and a snapshot reads under its store's order.
    let mut roots = [
        Seeded::under("find-filters", StoredPathOrder::Sensitive).nesting(),
        Seeded::under("find-filters-folded", StoredPathOrder::AsciiCaseInsensitive).nesting(),
    ];
    let on = |shape: ReadFilter| match root_of(shape) {
        StoredPathOrder::Sensitive => 0,
        StoredPathOrder::AsciiCaseInsensitive => 1,
    };
    let bars = filter_bars();
    for bar in &bars {
        for (part, shape, seek) in &bar.probes {
            for (params, statement) in [
                (request(), FindStatement::PathPage(PageDirection::Ascending)),
                (
                    sorted(SortKey::field("status"), Direction::Ascending),
                    FindStatement::FieldValuePage(FieldOrder::Raw, PageDirection::Ascending),
                ),
            ] {
                let plans = roots[on(*shape)].plans_under(
                    &params.with_predicates([part.clone()]),
                    &declared_readings(),
                );
                let page = plans
                    .iter()
                    .find(|plan| plan.statement == ReadStatement::Find(statement))
                    .expect("the page statement");
                assert_eq!(
                    page.filters,
                    vec![*shape],
                    "{part:?} compiled to another filter"
                );
                let path_page = matches!(statement, FindStatement::PathPage(_));
                if shape.excludes() {
                    judge_tested_at_its_key(&plan(page), *shape, seek);
                } else if path_page && shape.is_path_ordered(false) {
                    judge_from_the_place(&plan(page), *shape, seek);
                } else {
                    judge_filter(&plan(page), seek);
                    // The set's other arm: the lists and maps under the key,
                    // which hold no value row that need show them.
                    if *shape == ReadFilter::TagTree {
                        judge_filter(
                            &plan(page),
                            &Seek::Index {
                                alias: "tn",
                                table: "document_tags",
                                access: Access::Index("document_tags_folded_name"),
                                constraint: "(folded_name=?)",
                                dropped: "document_tags_folded_name",
                            },
                        );
                    }
                    if *shape == ReadFilter::Present {
                        judge_filter(
                            &plan(page),
                            &field_seek(
                                "fc",
                                "document_fields_presence",
                                "(key=? AND container=?)",
                            ),
                        );
                    }
                }
            }
        }
    }

    // Control: the full-text selection taken out of the plan.
    let plans = roots[0].plans(&request().with_predicates([Predicate::matches("interloper")]));
    let page = plan_of(&plans, FindStatement::PathPage(PageDirection::Ascending));
    let unselected = QueryPlan::new(
        page.sql(),
        page.rows()
            .iter()
            .map(|row| PlanRow::new(row.id, row.parent, row.detail.replace("0:M1", "0:")))
            .collect(),
    );
    failure_of("a full-text read with no MATCH selection", || {
        judge_filter(&unselected, &Seek::FullText)
    });

    // Control: every index a filter seeks, dropped, each after its own filters
    // were judged with it standing.
    let mut dropped: Vec<&str> = Vec::new();
    for bar in &bars {
        for (part, shape, seek) in &bar.probes {
            let Seek::Index { dropped: index, .. } = seek else {
                continue;
            };
            // An excluding part is sought at the document's key, which no
            // control drops.
            if shape.excludes() {
                continue;
            }
            if !dropped.contains(index) {
                for root in &mut roots {
                    root.drop_index(index);
                }
                dropped.push(index);
            }
            let plans = roots[on(*shape)].plans_under(
                &sorted(SortKey::field("status"), Direction::Ascending)
                    .with_predicates([part.clone()]),
                &declared_readings(),
            );
            let page = plan_of(
                &plans,
                FindStatement::FieldValuePage(FieldOrder::Raw, PageDirection::Ascending),
            );
            failure_of(&format!("{index} dropped under {part:?}"), || {
                judge_filter(&page, seek)
            });
            // The index a path-ordered part's source seeks, gone: the path
            // page reads its documents some other way. A path part's source
            // seeks the folded order's index, whichever root's index its set
            // reads.
            let sourced_from = match shape {
                ReadFilter::PathGlob(_) => "documents_path_nocase",
                _ => index,
            };
            if *shape == ReadFilter::Present {
                for root in &mut roots {
                    root.drop_index("document_fields_presence");
                }
            }
            if shape.is_path_ordered(false)
                && (*index == sourced_from || *shape == ReadFilter::Present)
            {
                let plans = roots[on(*shape)].plans_under(
                    &request().with_predicates([part.clone()]),
                    &declared_readings(),
                );
                let page = plan_of(&plans, FindStatement::PathPage(PageDirection::Ascending));
                failure_of(
                    &format!("{index} dropped under {part:?}, a path page"),
                    || judge_from_the_place(&page, *shape, seek),
                );
            }
        }
    }
}

/// **A part ceiling probe reads the part's own seek and stops one document
/// past the cap it is asked at (NORN-390, NORN-393).** A page no part drives
/// from its documents in the page's order — a field sort's — asks, part by
/// part, whether one keeps at most the rows the page reads: one
/// [`FindStatement::PartCeiling`] per part asked, each the seek the filter bar
/// names for its part and no full scan. Where none does, the page walks and
/// asks again at a budget that doubles to a ceiling the vault's greatest
/// document row id scales, read once ([`FindStatement::DocumentSpan`], one
/// seek of `documents`). **A probe costs its cap whatever the part keeps**:
/// over 500 bulk documents of which 50, then 400, match every part of
/// [`drained_parts`], a field's page of one row, whose missing section walks
/// the unmatched ones first, asks each part's probes at the same VM steps —
/// the vault, so the ceiling the budget doubles to, is the same, and each part
/// keeps more than it. **The answer decides the drive**: a part keeping more
/// than the ceiling is tested at each document the page walks, and one
/// keeping no more than the page's rows drives the page from what it matched.
///
/// Control: a probe rebuilt to read its table end to end fails the bar.
#[test]
fn a_part_ceiling_probe_reads_the_parts_own_seek_and_stops_past_the_ceiling() {
    let roots = [
        Seeded::under("find-ceiling", StoredPathOrder::Sensitive).nesting(),
        Seeded::under("find-ceiling-folded", StoredPathOrder::AsciiCaseInsensitive).nesting(),
    ];
    let on = |shape: ReadFilter| match root_of(shape) {
        StoredPathOrder::Sensitive => &roots[0],
        StoredPathOrder::AsciiCaseInsensitive => &roots[1],
    };
    let field_page = || sorted(SortKey::field("status"), Direction::Ascending);
    let mut judged = None;
    for bar in filter_bars() {
        for (part, shape, seek) in &bar.probes {
            let plans = on(*shape).plans_under(
                &field_page().with_predicates([part.clone()]),
                &declared_readings(),
            );
            let of = |statement: FindStatement| -> Vec<&FindPlan> {
                plans
                    .iter()
                    .filter(|plan| plan.statement == ReadStatement::Find(statement))
                    .collect()
            };
            let (probes, spans) = (
                of(FindStatement::PartCeiling),
                of(FindStatement::DocumentSpan),
            );
            if shape.excludes() {
                assert!(
                    probes.is_empty() && spans.is_empty(),
                    "an excluding {part:?} was asked what it keeps"
                );
                continue;
            }
            // Each part keeps no more of the fixture than the page reads, so
            // its first count answers and the page reads no span.
            assert_eq!(probes.len(), 1, "{part:?} was asked other than once");
            assert!(spans.is_empty(), "{part:?} read the vault's span");
            let probe = plan(probes[0]);
            judge_filter(&probe, seek);
            judged.get_or_insert(probe);
        }
    }
    let judged = judged.expect("a probe was judged");
    let scanned = QueryPlan::new(
        judged.sql(),
        judged
            .rows()
            .iter()
            .map(|row| {
                let detail = match row.detail.split_whitespace().nth(1) {
                    Some(alias) if row.detail.starts_with("SEARCH ") => format!("SCAN {alias}"),
                    _ => row.detail.clone(),
                };
                PlanRow::new(row.id, row.parent, detail)
            })
            .collect(),
    );
    failure_of("a probe read end to end", || scanned.assert_no_full_scan());

    // Each part's probe over a vault of one size, the part keeping fewer and
    // then more documents, every count past the ceiling.
    let probed = |seeded: &Seeded, parts: &[Predicate]| {
        seeded
            .plans(&field_page().with_predicates(parts.to_vec()).with_limit(1))
            .into_iter()
            .filter(|plan| plan.statement == ReadStatement::Find(FindStatement::PartCeiling))
            .map(|plan| plan.vm_steps)
            .collect::<Vec<u64>>()
    };
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let fewer = Seeded::with_partly_matched_bulk_under("find-ceiling-fewer", 50, 500, order);
        let more = Seeded::with_partly_matched_bulk_under("find-ceiling-more", 400, 500, order);
        for (shape, parts) in drained_parts(FindingKind::BodyBytesNotUtf8) {
            if parts.len() > 1 {
                continue;
            }
            // Past the page's rows, the page reads the vault's span once.
            let spans: Vec<FindPlan> = fewer
                .plans(&field_page().with_predicates(parts.clone()).with_limit(1))
                .into_iter()
                .filter(|plan| plan.statement == ReadStatement::Find(FindStatement::DocumentSpan))
                .collect();
            assert_eq!(
                spans.len(),
                1,
                "{shape:?} read the vault's span other than once"
            );
            let span = plan(&spans[0]);
            span.assert_no_full_scan();
            rows_of(&span, "documents").assert_searches("documents");
            let at_fewer = probed(&fewer, &parts);
            assert!(!at_fewer.is_empty(), "{shape:?} was asked nothing");
            let mut at_more = probed(&more, &parts);
            // A tag tree is asked past the ceiling too, until it is within a
            // budget, so the one keeping more is asked again.
            if shape == ReadFilter::TagTree {
                at_more.truncate(at_fewer.len() - 1);
                assert_eq!(at_fewer[..at_more.len()], at_more);
                continue;
            }
            assert_eq!(
                at_fewer, at_more,
                "a {shape:?} part's probe grew with what it keeps under {order:?}"
            );
        }
    }

    let tagged_page = || {
        field_page()
            .with_predicates([Predicate::tag("bulk")])
            .with_limit(1)
    };
    let missing = FindStatement::FieldMissingPage(FieldOrder::Raw, PageDirection::Ascending);
    // 640 tagged documents, half missing the sort key, beside 120 untagged
    // ones the missing section walks first: more than the rounds' windows
    // reach before the budget meets the ceiling, about forty, so the page
    // asks the tag at its ceiling, and the tag, keeping more, leaves it to
    // walk on. The statement it settles on is then the one after that
    // count, and not a round's walk after its window.
    let plans = Seeded::with_bulk("find-ceiling-past", 640)
        .padded(120)
        .plans(&tagged_page());
    let settled = plans
        .iter()
        .rposition(|plan| {
            plan.statement == ReadStatement::Find(missing) && !plan.filters.is_empty()
        })
        .expect("the page walks its missing section");
    assert_eq!(
        plans[settled - 1].statement,
        ReadStatement::Find(FindStatement::PartCeiling),
        "the page filled inside a round before it asked the tag at its ceiling"
    );
    let past = settled_plan_of(&plans, missing).sql().to_string();
    assert!(
        past.contains("EXISTS (SELECT 1 FROM document_tags AS tg")
            && !past.contains("IN (SELECT tg.document"),
        "a page past the ceiling was driven from what the tag matched: {past}"
    );
    let within = plan_of(
        &Seeded::with_bulk("find-ceiling-within", 1).plans(&tagged_page()),
        missing,
    )
    .sql()
    .to_string();
    assert!(
        within.contains("IN (SELECT tg.document"),
        "a page within the ceiling was not driven from what the tag matched: {within}"
    );
}

/// **A part's ceiling count reads its index seek and no further, whatever the
/// seek reaches that the part then rejects (NORN-390).** In a vault of one size,
/// a field-sorted page of one row asks each part its ceiling at the same VM
/// steps while 60, then 500, of the rows the part's seek reaches are ones the
/// part rejects: findings of its kind at paths no document stands at, for a
/// has-finding part; values of the wrong declared shape, for a shaped
/// equality; links whose key also names another document, for a links-to
/// part. A resolution also holds ignored namesakes beside its admitted
/// members; its admitting-count seeks exclude them before counting. A count
/// that judged the other parts' rejected rows would read every one of them.
#[test]
fn a_part_ceiling_probe_reads_only_its_seek() {
    let probe_steps = |seeded: &Seeded, part: Predicate, declared: &ContentModel| {
        seeded
            .plans_under(
                &sorted(SortKey::field("status"), Direction::Ascending)
                    .with_predicates([part])
                    .with_limit(1),
                declared,
            )
            .into_iter()
            .find(|plan| plan.statement == ReadStatement::Find(FindStatement::PartCeiling))
            .expect("the part's ceiling count")
            .vm_steps
    };
    let total = 600;
    let readings = declared_readings();
    // A vault of `total` documents, `rejected` of them reached by each part's
    // seek and rejected by the part, beside three it keeps.
    let vault = |label: &str, rejected: usize| {
        let mut seeded = Seeded::new(label);
        let link = |target: &str| LinkFact {
            field: None,
            family: LinkFamily::Wikilink,
            embed: false,
            protocol: None,
            target: target.to_string(),
            title: None,
            anchor: None,
            span: Some(Span {
                line: 1,
                column: 1,
                byte_offset: 0,
            }),
        };
        let mut documents = vec![
            document("lt/x.md", "hash-lt-x", "x\n"),
            document("lu/x.md", "hash-lu-x", "x\n"),
        ];
        // The documents a resolution of `r` reaches: the rejected ones under
        // `ign/`, which the declaration's ambiguity-ignore set leaves out,
        // and the kept ones under `k/`.
        let path = |at: usize| {
            if at < rejected {
                format!("ign/{at:04}/r.md")
            } else if at < rejected + 3 {
                format!("k/{at:04}/r.md")
            } else {
                format!("v/{at:04}.md")
            }
        };
        for at in 0..total - 2 {
            let path = path(at);
            let shape = if at < rejected {
                FrontmatterValue::Sequence(vec![string("x"), string("x")])
            } else if at < rejected + 3 {
                string("x")
            } else {
                string("other")
            };
            let mut facts = document(&path, &format!("hash-{path}"), "a body\n")
                .with_frontmatter(Some(map(vec![("kind", shape)])), &readings);
            if at < rejected {
                facts.links.push(link("x"));
            } else if at < rejected + 3 {
                facts.links.push(link("lt/x"));
            }
            documents.push(facts);
        }
        let mut request = seeded.store.begin_request();
        let declared = readings
            .clone()
            .declare_ambiguity_ignore(Pattern::parse("ign/**").expect("a glob"));
        request
            .apply_increment(
                norn_store::IncrementProvenance::Derived,
                documents.into_iter().map(norn_store::Change::Upsert),
                &[],
                &declared,
            )
            .expect("deriving under the resolution declaration");
        for at in 0..rejected {
            request
                .record_finding(&violation(&format!("ghost/{at:04}.md")))
                .expect("recording a ghost finding");
        }
        for at in 0..3 {
            request
                .record_finding(&violation(&path(rejected + at)))
                .expect("recording a kept finding");
        }
        seeded
    };
    let (fewer, more) = (vault("find-seek-fewer", 60), vault("find-seek-more", 500));
    let target = ResolutionTarget::new("lt/x").expect("a target");
    for (part, declared) in [
        (
            Predicate::has_finding(FindingKind::BodyBytesNotUtf8),
            declared(),
        ),
        (Predicate::equal_to("kind", "x"), readings.clone()),
        (Predicate::links_to(target), declared()),
        (
            Predicate::resolves(ResolutionTarget::new("r").expect("a target")),
            declared().declare_ambiguity_ignore(Pattern::parse("ign/**").expect("a glob")),
        ),
    ] {
        assert_eq!(
            probe_steps(&fewer, part.clone(), &declared),
            probe_steps(&more, part.clone(), &declared),
            "{part:?}'s ceiling count read what it rejects"
        );
    }
}

/// `seeded` holding `count` more documents under `edge/`, each with the tag
/// `edge`, `status: open` and the word `rare` in its body.
fn with_edge_documents(seeded: &mut Seeded, count: usize) {
    let declared = declared();
    let documents: Vec<_> = (0..count)
        .map(|at| {
            let at = format!("edge/{at:04}.md");
            let mut facts = document(&at, &format!("hash-{at}"), "a rare body\n")
                .with_frontmatter(Some(map(vec![("status", string("open"))])), &declared);
            facts.tags.push(TagFact {
                name: "edge".to_string(),
                source: TagSource::Body,
                span: None,
            });
            facts
        })
        .collect();
    write_documents(&mut seeded.store.begin_request(), &documents);
}

/// **A part drives a page from what it matched exactly while it keeps no more
/// documents than the budget it is asked at, which doubles to the ceiling,
/// and the first such part drives (NORN-390, NORN-393).** Over the fixture
/// beside twenty documents no part matches on each side of it, too few to
/// raise the ceiling, a page of one row reads two, so it asks first at two,
/// then walks sixteen — [`norn_store::MATCHED_DRIVE_FACTOR`] times two — of
/// the documents missing its sort field and asks again at sixteen, which is
/// its ceiling too: a field
/// sort narrowed by a tag sixteen documents carry is driven from what the tag
/// matched, and by one seventeen carry walks its order. Of two parts within
/// the budget, the first the request names drives, and the other is tested at
/// each document's key. **What is counted is documents among the rows of the
/// part's own index seek**: nine documents a range reaches twice each drive, a
/// glob with no literal prefix, whose seek reaches every path, walks, and in a
/// vault of 320 documents a tag twenty carry drives, the budget doubling to a
/// ceiling the vault scales past sixteen.
#[test]
fn a_part_drives_from_what_it_matched_exactly_within_the_ceiling() {
    let field_page = || {
        sorted(SortKey::field("status"), Direction::Ascending)
            .with_predicates([Predicate::tag("edge")])
            .with_limit(1)
    };
    // The missing section's statement the page settled on, past its window.
    let page_sql = |seeded: &Seeded, params: &FindParams| {
        settled_plan_of(
            &seeded.plans(params),
            FindStatement::FieldMissingPage(FieldOrder::Raw, PageDirection::Ascending),
        )
        .sql()
        .to_string()
    };
    let padded = |label: &str| Seeded::padded_with(label, StoredPathOrder::Sensitive, 20);
    let ceiling = 2 * norn_store::MATCHED_DRIVE_FACTOR;
    for (count, driven) in [(ceiling, true), (ceiling + 1, false)] {
        let mut seeded = padded(&format!("find-ceiling-edge-{count}"));
        with_edge_documents(&mut seeded, count);
        let sql = page_sql(&seeded, &field_page());
        assert_eq!(
            sql.contains("IN (SELECT tg.document"),
            driven,
            "a tag {count} documents carry, against a ceiling of {ceiling}: {sql}"
        );
    }

    // A part's documents are counted, not its rows: nine documents each
    // holding `status: [open, open]` are eighteen rows of a range's seek.
    let mut listed = padded("find-ceiling-listed");
    let declared = declared();
    let documents: Vec<_> = (0..9)
        .map(|at| {
            let at = format!("listed/{at}.md");
            document(&at, &format!("hash-{at}"), "a body\n").with_frontmatter(
                Some(map(vec![(
                    "status",
                    FrontmatterValue::Sequence(vec![string("open"), string("open")]),
                )])),
                &declared,
            )
        })
        .collect();
    write_documents(&mut listed.store.begin_request(), &documents);
    let ranged = page_sql(
        &listed,
        &sorted(SortKey::field("status"), Direction::Ascending)
            .with_predicates([Predicate::before("status", "p")])
            .with_limit(1),
    );
    assert!(
        ranged.contains("IN (SELECT fb.document"),
        "nine documents reached twice each did not drive from what they matched: {ranged}"
    );

    // A glob with no literal prefix seeks every path, which its count reads
    // as kept whatever the glob then rejects: the page walks.
    let mut globbed = padded("find-ceiling-globbed");
    with_edge_documents(&mut globbed, 20);
    let glob = page_sql(
        &globbed,
        &sorted(SortKey::field("status"), Direction::Ascending)
            .with_predicates([Predicate::path("*/0001.md")])
            .with_limit(1),
    );
    assert!(
        glob.contains("norn_glob(") && !glob.contains("IN (SELECT dg.id"),
        "a glob seeking every path drove from what it matched: {glob}"
    );

    // In a vault of 320 documents a page of one row's ceiling is the square
    // root of two rows times them, 25: a tag twenty documents carry drives
    // once the budget doubles past sixteen to it.
    let mut wide = Seeded::with_bulk("find-ceiling-wide", 300);
    with_edge_documents(&mut wide, 20);
    let scaled = page_sql(&wide, &field_page());
    assert!(
        scaled.contains("IN (SELECT tg.document"),
        "a tag within the vault's ceiling did not drive: {scaled}"
    );

    let mut seeded = padded("find-ceiling-first");
    with_edge_documents(&mut seeded, 4);
    let both = |first: Predicate, second: Predicate| {
        page_sql(
            &seeded,
            &sorted(SortKey::field("status"), Direction::Ascending)
                .with_predicates([first, second])
                .with_limit(1),
        )
    };
    let tag_first = both(Predicate::tag("edge"), Predicate::matches("rare"));
    assert!(
        tag_first.contains("IN (SELECT tg.document")
            && tag_first.contains("EXISTS (SELECT 1 FROM documents_fts"),
        "the tag, named first, did not drive: {tag_first}"
    );
    let match_first = both(Predicate::matches("rare"), Predicate::tag("edge"));
    assert!(
        match_first.contains("IN (SELECT rowid FROM documents_fts")
            && match_first.contains("EXISTS (SELECT 1 FROM document_tags"),
        "the match, named first, did not drive: {match_first}"
    );
}

/// **A page a part drives from what it matched tests every other part at each
/// document's key (NORN-390).** Over the fixture, four documents the word
/// `rare` stands in, and 50, then 500, bulk documents every part of
/// [`drained_parts`] matches, a field-sorted page narrowed by `rare` and by a
/// range the bulk all falls in is driven from what `rare` matched, whether the
/// request names it first or after the range, and costs the same at both
/// sizes: the range is tested at each of the four, never read as the set it
/// keeps, and never drives.
#[test]
fn a_page_driven_from_what_a_part_matched_tests_every_other_part() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let mut small = Seeded::with_matched_bulk_under("find-rare-small", 50, order);
        let mut large = Seeded::with_matched_bulk_under("find-rare-large", 500, order);
        with_edge_documents(&mut small, 4);
        with_edge_documents(&mut large, 4);
        // `rare` drives whichever the request names first: named second, the
        // range before it keeps more than the ceiling and is passed over.
        for parts in [
            [Predicate::matches("rare"), Predicate::before("status", "p")],
            [Predicate::before("status", "p"), Predicate::matches("rare")],
        ] {
            let params = sorted(SortKey::field("status"), Direction::Ascending)
                .with_predicates(parts.clone())
                .with_limit(2);
            assert_eq!(
                small.page(&params).work,
                large.page(&params).work,
                "a page `rare` drives grew with what the range keeps under {order:?}: {parts:?}"
            );
        }
    }
}

// ---- the work bar ----

/// Whether `statement` is a page section rather than a probe or a hydration.
pub(crate) fn is_page(statement: ReadStatement) -> bool {
    matches!(
        statement,
        ReadStatement::Find(
            FindStatement::PathPage(_)
                | FindStatement::FieldValuePage(..)
                | FindStatement::FieldMissingPage(..)
        )
    )
}

/// Every order a page can be read in: the path in either direction, and each
/// field order's key in either direction.
fn page_orders() -> Vec<FindParams> {
    let mut orders = vec![
        sorted(SortKey::path(), Direction::Ascending),
        sorted(SortKey::path(), Direction::Descending),
    ];
    orders.extend(
        FIELD_BARS
            .iter()
            .map(|bar| sorted(SortKey::field(bar.key), bar.direction)),
    );
    orders
}

/// Judge a page with no filter by what SQLite counted running it: no step
/// through a loop no constraint bounds, and no sort.
fn judge_unfiltered_work(seeded: &Seeded, params: &FindParams) {
    let work = seeded.page(params).work;
    assert_eq!(
        (work.page_full_scan_steps, work.page_sorts),
        (0, 0),
        "a page with no filter scanned or sorted: {work:?} for {params:?}"
    );
}

/// Judge a filtered page by what SQLite counted running it: no step through a
/// loop no constraint bounds, and at most one sort per page statement it ran.
fn judge_filtered_work(seeded: &Seeded, params: &FindParams) {
    let work = seeded.page(params).work;
    let sections = seeded
        .plans(params)
        .iter()
        .filter(|plan| is_page(plan.statement))
        .count() as u64;
    assert_eq!(
        work.page_full_scan_steps, 0,
        "a filtered page stepped through a full scan: {work:?} for {params:?}"
    );
    assert!(
        work.page_sorts <= sections,
        "a filtered page sorted more than once per page statement ({sections} ran): \
         {work:?} for {params:?}"
    );
}

/// **A page's work is judged by what SQLite counted running it, not by the
/// plan's words.** Over a vault large enough that a read of any relation end
/// to end is counted many times over, every page shape — the path page in
/// either direction, each field order's valued and missing sections in either
/// direction, first pages and continuations alike — steps through no full scan
/// and sorts nothing. Every filter shape, in every form the filter bar spells
/// it, applied to a page in each of those orders, steps through no full scan
/// either, and sorts at most once per page statement.
///
/// Controls: `documents_path_nocase` dropped, the path page with no filter
/// reads another order and the unfiltered bar fails;
/// `document_tags_folded_name` dropped, the tag part reads its table end to
/// end and the filtered bar fails.
#[test]
fn a_page_steps_through_no_full_scan_and_sorts_only_where_a_filter_narrows_it() {
    let mut seeded = Seeded::with_bulk("find-page-work", 64);
    for order in page_orders() {
        judge_unfiltered_work(&seeded, &order);
        for bar in filter_bars() {
            for (part, _, _) in &bar.probes {
                judge_filtered_work(&seeded, &order.clone().with_predicates([part.clone()]));
            }
        }
    }
    for (_, direction, _) in PAGE_BARS {
        let params = sorted(SortKey::path(), *direction);
        judge_unfiltered_work(&seeded, &seeded.resumed(&params, None, "notes/B.md"));
    }
    for bar in FIELD_BARS {
        let params = sorted(SortKey::field(bar.key), bar.direction);
        judge_unfiltered_work(&seeded, &seeded.resumed(&params, Some("m"), "notes/a.md"));
        judge_unfiltered_work(&seeded, &seeded.resumed(&params, None, "notes/a.md"));
    }

    // Control: the index the path order is held by, gone.
    seeded.drop_index("documents_path_nocase");
    for (_, direction, _) in PAGE_BARS {
        let params = sorted(SortKey::path(), *direction);
        failure_of("documents_path_nocase dropped", || {
            judge_unfiltered_work(&seeded, &params)
        });
    }

    // Control: the index the tag part seeks, gone.
    seeded.drop_index("document_tags_folded_name");
    let tagged = request().with_predicates([Predicate::tag("BULK")]);
    failure_of("document_tags_folded_name dropped", || {
        judge_filtered_work(&seeded, &tagged)
    });
}

/// The VM steps the first page of `count` in `direction`, one row long,
/// took over the fixture and `bulk` more documents carrying `count`.
fn first_page_vm_steps(bulk: usize, direction: Direction) -> u64 {
    let seeded = Seeded::with_bulk(&format!("find-missing-walk-{bulk}"), bulk);
    seeded
        .page(&sorted(SortKey::field("count"), direction).with_limit(1))
        .work
        .page_vm_steps
}

/// **A field sort's missing section costs a walk of the documents that carry
/// the key, where it stands first.** A document missing the sort field orders
/// as `NULL` does: first ascending, last descending. So an ascending first
/// page reads the missing section first, and that section walks the path
/// index testing each document's marker, passing every document that carries
/// the key to reach the few that do not; a descending first page reads the
/// valued section first, a seek of the marker index that stops at the page's
/// bound. Over the fixture and 50, then 500, more documents carrying `count`,
/// the ascending one-row first page's VM steps grow with the vault, and the
/// descending one's do not.
#[test]
fn an_ascending_field_page_walks_the_documents_carrying_its_key_before_its_first_row() {
    let ascending = [50, 500].map(|bulk| first_page_vm_steps(bulk, Direction::Ascending));
    let descending = [50, 500].map(|bulk| first_page_vm_steps(bulk, Direction::Descending));
    assert!(
        ascending[1] > ascending[0] * 5,
        "the ascending first page's VM steps did not grow with the documents carrying its key: \
         {ascending:?}. This pins the documented cost of ordering missing as NULL, not a defect"
    );
    assert_eq!(
        descending[0], descending[1],
        "the descending first page's VM steps grew with the vault: {descending:?}. The valued \
         section is a seek of the marker index that stops at the page's bound"
    );
}

/// The alias a page statement reads its own rows under: `f` for a field
/// sort's valued section, which reads the marker rows, and `d` otherwise.
fn page_alias(statement: ReadStatement) -> &'static str {
    match statement {
        ReadStatement::Find(FindStatement::FieldValuePage(..)) => "f",
        _ => "d",
    }
}

/// Judge a page statement narrowed by a filter that keeps what it seeks: its
/// own rows are reached one by one, by the document id each match the filter's
/// seek handed it carries — the row id, or the document and key of its marker
/// row — so the page reads nothing of its order index and sorts the matches,
/// once.
fn judge_driven_by_filter(page: &QueryPlan, alias: &str) {
    page.assert_no_full_scan_of("documents");
    let own = rows_of(page, alias);
    assert!(
        !own.rows().is_empty()
            && own.rows().iter().all(|row| matches!(
                row.constraint(),
                Some("(rowid=?)" | "(document=? AND key=?)")
            )),
        "the page does not reach its rows by the keys its filter's seek handed it: {:?}\n\
         emitted SQL: {}",
        page.rows(),
        page.sql()
    );
    let sorts = page
        .rows()
        .iter()
        .filter(|row| row.detail.contains("TEMP B-TREE"))
        .count();
    assert!(
        sorts <= 1,
        "the page sorts more than once: {:?}\nemitted SQL: {}",
        page.rows(),
        page.sql()
    );
}

/// **A page with no filter is a seek of its order index; a page with a filter
/// drives from the filter's seek and sorts the matched set.** Every page
/// statement of every order, with no filter, builds no temporary B-tree. With
/// a filter that keeps what it seeks — every filter shape but inequality and
/// absence, in every form the filter bar spells it — every page statement
/// reaches its own rows by the key each match carries and never reads
/// `documents` end to end, so what it sorts is the filter's seek output and
/// its cost is the match count. A page narrowed only by inequality or absence
/// has no seek of what it keeps, and reads its order index as a page with no
/// filter does: no temporary B-tree.
///
/// Controls: a page with no filter, which seeks its order index, fails the
/// driven bar; `documents_path_nocase` dropped, the path page with no filter
/// sorts and fails the unfiltered bar.
#[test]
fn a_filtered_page_drives_from_its_filter_and_an_unfiltered_page_seeks_its_order() {
    let mut seeded = Seeded::new("find-page-driver");
    for order in page_orders() {
        for plan in seeded.plans(&order) {
            if is_page(plan.statement) {
                self::plan(&plan).assert_no_temp_btree();
            }
        }
        for bar in filter_bars() {
            for (part, shape, _) in &bar.probes {
                let params = order.clone().with_predicates([part.clone()]);
                for page in seeded.plans(&params) {
                    if !is_page(page.statement) {
                        continue;
                    }
                    if shape.excludes() {
                        self::plan(&page).assert_no_temp_btree();
                    } else {
                        judge_driven_by_filter(&self::plan(&page), page_alias(page.statement));
                    }
                }
            }
        }
    }

    // Control: a page no filter narrows seeks its order index.
    for order in page_orders() {
        for page in seeded.plans(&order) {
            if is_page(page.statement) {
                failure_of("a page with no filter", || {
                    judge_driven_by_filter(&self::plan(&page), page_alias(page.statement))
                });
            }
        }
    }

    // Control: the index the path order is held by, gone.
    seeded.drop_index("documents_path_nocase");
    let page = plan_of(
        &seeded.plans(&request()),
        FindStatement::PathPage(PageDirection::Ascending),
    );
    failure_of("documents_path_nocase dropped", || {
        page.assert_no_temp_btree()
    });
}

// ---- what a page answers ----

/// **A document whose sort field holds a set appears once, at its least value,
/// under either order and in either direction.** `notes/B.md` holds `count:
/// [10, 9]`: its least raw value is `"10"` and its least number is nine, and
/// those are the one value it is ordered by under each order.
///
/// The marker rows are the only rows the valued section touches: its plan reads
/// the order's marker index, whose partial predicate holds one row per document
/// and key, and nothing else of `document_fields`. `notes/c.md`'s `nine` reads
/// as no number, so the typed order has no value for it and it stands in the
/// missing section, beside the documents with no `count` at all.
#[test]
fn a_set_valued_sort_field_orders_a_document_once_at_its_least_value() {
    let seeded = Seeded::new("find-set-valued");
    let integer = |number: i64| integer_order().sort_key(&number.to_string());
    // A first page runs in the typed order where the declaration gives the key
    // one, and in the raw order where it does not.
    let read = |direction: Direction, declared: &ContentModel, order: FieldOrder| {
        let page = seeded
            .snapshot()
            .find(&sorted(SortKey::field("count"), direction), declared)
            .expect("a page");
        // A page in a typed order is read under the pinned schema, and one in
        // the raw order under none.
        assert_eq!(
            page.snapshot.schema_fingerprint.as_deref(),
            (order == FieldOrder::Typed).then_some(SEED_SCHEMA)
        );
        let keys = keyed(&seeded, &SortKey::field("count"), direction, declared);
        assert_eq!(
            keys.iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>(),
            row_paths(&page)
        );
        keys
    };
    let row = |path: &str, sort: Option<String>| (path.to_string(), sort);
    let then = |mut first: Vec<(String, Option<String>)>, second: Vec<(String, Option<String>)>| {
        first.extend(second);
        first
    };
    let reversed = |rows: &Vec<(String, Option<String>)>| rows.iter().rev().cloned().collect();

    let missing_typed = vec![
        row("notes/c.md", None),
        row("other/glossary.md", None),
        row("other/v1.2.md", None),
    ];
    let valued_typed = vec![row("notes/a.md", integer(3)), row("notes/B.md", integer(9))];
    let typed = declared();
    assert_eq!(
        read(Direction::Ascending, &typed, FieldOrder::Typed),
        then(missing_typed.clone(), valued_typed.clone())
    );
    assert_eq!(
        read(Direction::Descending, &typed, FieldOrder::Typed),
        then(reversed(&valued_typed), reversed(&missing_typed))
    );

    let missing_raw = vec![row("other/glossary.md", None), row("other/v1.2.md", None)];
    let valued_raw = vec![
        row("notes/B.md", Some("10".to_string())),
        row("notes/a.md", Some("3".to_string())),
        row("notes/c.md", Some("nine".to_string())),
    ];
    let raw = declared_raw();
    assert_eq!(
        read(Direction::Ascending, &raw, FieldOrder::Raw),
        then(missing_raw.clone(), valued_raw.clone())
    );
    assert_eq!(
        read(Direction::Descending, &raw, FieldOrder::Raw),
        then(reversed(&valued_raw), reversed(&missing_raw))
    );

    for (order, index, declared) in [
        (FieldOrder::Raw, "document_fields_least_raw", &raw),
        (FieldOrder::Typed, "document_fields_least_typed", &typed),
    ] {
        for (direction, page_direction) in [
            (Direction::Ascending, PageDirection::Ascending),
            (Direction::Descending, PageDirection::Descending),
        ] {
            let resumed = seeded.resumed_under(
                &sorted(SortKey::field("count"), direction),
                declared,
                Some("0"),
                "notes/a.md",
            );
            let plans = seeded.plans_under(&resumed, declared);
            let valued = plan_of(&plans, FindStatement::FieldValuePage(order, page_direction));
            let touched = valued.searches_of("document_fields");
            assert!(
                !touched.is_empty()
                    && touched
                        .iter()
                        .all(|row| row.access() == Some(Access::Index(index))),
                "the valued section reads `document_fields` other than through {index}: {:?}",
                valued.rows()
            );
            valued.assert_no_full_scan();
        }
    }
}

/// Each row a request sorted by `key` answers under `declared`, as the key a
/// page stopping at it names in its cursor: its path, and the value it was
/// ordered by.
///
/// A page of `n` rows names its `n`th row's key. The last row of all ends no
/// page that has a row after it, so its key is named by the first page of one
/// row in the other direction, which starts at it.
fn keyed(
    seeded: &Seeded,
    key: &SortKey,
    direction: Direction,
    declared: &ContentModel,
) -> Vec<(String, Option<String>)> {
    let page = |direction: Direction, limit: usize| {
        let limit = u32::try_from(limit).expect("a page bound");
        seeded
            .snapshot()
            .find(&sorted(key.clone(), direction).with_limit(limit), declared)
            .expect("a page")
    };
    let named = |found: Found| match found.next.as_ref().map(Cursor::key) {
        Some(CursorKey::Document { sort, path, .. }) => (path.clone(), sort.clone()),
        other => panic!("a page with a row after it names a document: {other:?}"),
    };
    let count = page(direction, MAX_PAGE).rows.len();
    let reverse = match direction {
        Direction::Ascending => Direction::Descending,
        _ => Direction::Ascending,
    };
    (1..count)
        .map(|limit| named(page(direction, limit)))
        .chain(std::iter::once(named(page(reverse, 1))))
        .collect()
}

/// Every path a request's pages hold, drained a page of `limit` at a time,
/// each page continuing the cursor the one before it minted.
fn drained(seeded: &Seeded, params: &FindParams, limit: u32) -> Vec<String> {
    let first = params.clone().with_limit(limit);
    let mut request = first.clone();
    let mut paths = Vec::new();
    for _ in 0..32 {
        let page = seeded.page(&request);
        assert!(page.rows.len() <= limit as usize);
        paths.extend(row_paths(&page));
        let Some(next) = page.next else {
            return paths;
        };
        request = first.clone().with_after(next);
    }
    panic!("the pages did not end: {paths:?}");
}

/// **A continuation resumes exactly where its page stopped.** Drained a row at
/// a time and two rows at a time, every order yields the same rows as one page
/// holding them all — across a field sort's section boundary in either
/// direction, and through the case-insensitive path order, where `notes/B.md`
/// stands between `notes/a.md` and `notes/c.md`.
#[test]
fn a_continuation_resumes_exactly_where_its_page_stopped() {
    let seeded = Seeded::new("find-continuation");
    for (key, direction) in [
        (SortKey::path(), Direction::Ascending),
        (SortKey::path(), Direction::Descending),
        (SortKey::field("status"), Direction::Ascending),
        (SortKey::field("status"), Direction::Descending),
        (SortKey::field("count"), Direction::Ascending),
        (SortKey::field("count"), Direction::Descending),
    ] {
        let params = sorted(key.clone(), direction);
        let whole = drained(&seeded, &params, 100);
        assert_eq!(whole.len(), 5, "{key:?} {direction:?}: {whole:?}");
        for limit in [1, 2] {
            assert_eq!(
                drained(&seeded, &params, limit),
                whole,
                "{key:?} {direction:?} drained {limit} at a time"
            );
        }
    }
    let paths = drained(&seeded, &sorted(SortKey::path(), Direction::Ascending), 1);
    assert_eq!(
        paths,
        [
            "notes/a.md",
            "notes/B.md",
            "notes/c.md",
            "other/glossary.md",
            "other/v1.2.md"
        ]
    );
}

/// `seeded` holding each of `written` — a path under `readings/` and its
/// frontmatter fields — derived under [`declared_readings`], and the paths a
/// find of `part` among them answers under it: the same whether the part is
/// named before the path part, so a part that keeps its documents in path
/// order drives the page from its source, or after it, so the path part drives
/// and the part tests each document.
fn found_among_readings(
    seeded: &mut Seeded,
    written: &[(&str, Vec<(&str, FrontmatterValue)>)],
) -> impl Fn(Predicate) -> Vec<String> + use<> {
    let documents: Vec<_> = written
        .iter()
        .map(|(at, fields)| {
            document(at, &format!("hash-{at}"), "a body\n")
                .with_frontmatter(Some(map(fields.clone())), &declared_readings())
        })
        .collect();
    write_documents(&mut seeded.store.begin_request(), &documents);
    let reader = Arc::clone(&seeded.reader);
    move |part: Predicate| {
        let found = |predicates: [Predicate; 2]| {
            let found = reader
                .try_take()
                .expect("an idle reader")
                .establish()
                .expect("a snapshot")
                .find(&request().with_predicates(predicates), &declared_readings())
                .expect("a find");
            row_paths(&found)
        };
        let within = Predicate::path("readings/**");
        let tested = found([within.clone(), part.clone()]);
        assert_eq!(
            found([part.clone(), within]),
            tested,
            "{part:?} answered otherwise driving the page than tested at each document"
        );
        tested
    }
}

/// **A value of the wrong declared shape reads as no value to an equality
/// part**, as a value failing its declared type does: under `kind`, declared
/// single, a list holding the value is not the value, and under `labels`,
/// declared a list, one value is not either. An inequality meets every
/// document whose key holds no value equal to it under that reading, the
/// wrongly shaped ones included.
#[test]
fn an_equality_part_reads_a_value_of_the_wrong_declared_shape_as_no_value() {
    let mut seeded = Seeded::new("find-shaped-equality");
    let find = found_among_readings(
        &mut seeded,
        &[
            (
                "readings/single.md",
                vec![
                    ("kind", string("a")),
                    ("labels", FrontmatterValue::Sequence(vec![string("x")])),
                ],
            ),
            (
                "readings/wrong.md",
                vec![
                    ("kind", FrontmatterValue::Sequence(vec![string("a")])),
                    ("labels", string("x")),
                ],
            ),
        ],
    );
    for (key, value) in [("kind", "a"), ("labels", "x")] {
        assert_eq!(
            find(Predicate::equal_to(key, value)),
            ["readings/single.md"],
            "`{key}` equal to `{value}`"
        );
        assert_eq!(
            find(Predicate::in_any(key, [value.to_string()])),
            ["readings/single.md"],
            "`{key}` in [`{value}`]"
        );
        assert_eq!(
            find(Predicate::not_equal_to(key, value)),
            ["readings/wrong.md"],
            "`{key}` not equal to `{value}`"
        );
    }
}

/// **An equality part on a tag key compares under the tag fold**, the `#`
/// marker optional on either side: the carrier `tags` undeclared, and
/// `labels`, declared `tags`. A key that is no tag key compares as written.
#[test]
fn an_equality_part_on_a_tag_key_compares_under_the_tag_fold() {
    let mut seeded = Seeded::new("find-folded-equality");
    let find = found_among_readings(
        &mut seeded,
        &[
            (
                "readings/carrier.md",
                vec![(
                    "tags",
                    FrontmatterValue::Sequence(vec![string("#Work"), string("Über")]),
                )],
            ),
            (
                "readings/declared.md",
                vec![("labels", FrontmatterValue::Sequence(vec![string("WORK")]))],
            ),
            ("readings/text.md", vec![("status", string("Work"))]),
        ],
    );
    for value in ["work", "#WORK", "Work"] {
        assert_eq!(
            find(Predicate::equal_to("tags", value)),
            ["readings/carrier.md"],
            "`tags` equal to `{value}`"
        );
        assert_eq!(
            find(Predicate::equal_to("labels", value)),
            ["readings/declared.md"],
            "`labels` equal to `{value}`"
        );
    }
    assert_eq!(
        find(Predicate::equal_to("tags", "über")),
        ["readings/carrier.md"]
    );
    assert_eq!(
        find(Predicate::in_any("tags", ["#über".to_string()])),
        ["readings/carrier.md"]
    );
    assert_eq!(
        find(Predicate::not_equal_to("tags", "WORK")),
        ["readings/declared.md", "readings/text.md"]
    );
    assert_eq!(
        find(Predicate::equal_to("status", "Work")),
        ["readings/text.md"]
    );
    assert!(find(Predicate::equal_to("status", "work")).is_empty());
}

/// **A continuation resumes exactly between paths that differ only by case.**
/// Under a case-sensitive root `notes/A.md` and `notes/a.md` are two
/// documents that the case-insensitive path order ties, and the exact bytes
/// break the tie. Drained a row at a time and two rows at a time in either
/// direction, the path order yields the same rows as one page holding them
/// all, so a position at one of a tied pair resumes at the other.
#[test]
fn a_continuation_resumes_exactly_between_paths_that_differ_only_by_case() {
    let mut seeded = Seeded::new("find-continuation-case-pairs");
    write_documents(
        &mut seeded.store.begin_request(),
        &[
            document("notes/A.md", "hash-upper-a", "a body\n"),
            document("notes/b.md", "hash-lower-b", "a body\n"),
        ],
    );
    for direction in [Direction::Ascending, Direction::Descending] {
        let params = sorted(SortKey::path(), direction);
        let whole = drained(&seeded, &params, 100);
        assert_eq!(whole.len(), 7, "{direction:?}: {whole:?}");
        for limit in [1, 2] {
            assert_eq!(
                drained(&seeded, &params, limit),
                whole,
                "the path order {direction:?} drained {limit} at a time"
            );
        }
    }
    assert_eq!(
        drained(&seeded, &sorted(SortKey::path(), Direction::Ascending), 1),
        [
            "notes/A.md",
            "notes/a.md",
            "notes/B.md",
            "notes/b.md",
            "notes/c.md",
            "other/glossary.md",
            "other/v1.2.md"
        ]
    );
}

/// The page `params` continues to after `pages` pages of `limit`, and the VM
/// steps its page statements took.
fn paged_vm_steps(seeded: &Seeded, params: &FindParams, limit: u32, pages: usize) -> u64 {
    let first = params.clone().with_limit(limit);
    let mut request = first.clone();
    for _ in 0..pages {
        let next = seeded
            .page(&request)
            .next
            .expect("the drain reaches the page it is judged at");
        request = first.clone().with_after(next);
    }
    seeded.page(&request).work.page_vm_steps
}

/// **A continuation seeks exactly past its position among paths that fold
/// together.** On a root that tells spellings apart, 512 documents spell
/// `aaaaaaaaa.md` in every case, so the answer's path order holds them as
/// one run of equal folded paths, broken bytewise. Each carries `status`
/// `tied` and no `count`. Paged five at a time, the pages ten, fifty and
/// ninety pages in cost the VM steps the page two pages in costs, whose
/// position already stands in the run in every order: the path order, the
/// valued section of `status`, where the run is tied at one value, and the
/// missing section of `count`, in either direction. A seek that stopped at
/// the folded path would reread the run's earlier spellings on every page.
#[test]
fn a_continuation_among_paths_that_fold_together_costs_its_page() {
    let mut seeded = Seeded::under("find-folded-run", StoredPathOrder::Sensitive);
    let declared = declared();
    let spellings: Vec<_> = (0..512u32)
        .map(|bits| {
            let stem: String = (0..9)
                .map(|at| if bits & (1 << at) == 0 { 'a' } else { 'A' })
                .collect();
            document(&format!("{stem}.md"), &format!("hash-{stem}"), "a body\n")
                .with_frontmatter(Some(map(vec![("status", string("tied"))])), &declared)
        })
        .collect();
    write_documents(&mut seeded.store.begin_request(), &spellings);
    for direction in [Direction::Ascending, Direction::Descending] {
        for key in [
            SortKey::path(),
            SortKey::field("status"),
            SortKey::field("count"),
        ] {
            let params = sorted(key.clone(), direction);
            let steps: Vec<u64> = [2, 10, 50, 90]
                .into_iter()
                .map(|pages| paged_vm_steps(&seeded, &params, 5, pages))
                .collect();
            assert!(
                steps.iter().all(|at| *at == steps[0]),
                "pages 2, 10, 50 and 90 of {key:?} {direction:?} cost {steps:?} VM steps"
            );
        }
    }
}

impl Seeded {
    /// The fixture and `bulk` documents under `bulk/`, the first `matched`
    /// of them [`matched_by_every_part`], each with a violation standing over
    /// it, and the rest plain, their bodies holding no `body`, a word the
    /// matched ones hold: a vault of one size whose matched documents are as
    /// many as `matched`, for every part of [`drained_parts`] the full-text
    /// match's included.
    fn with_partly_matched_bulk_under(
        label: &str,
        matched: usize,
        bulk: usize,
        order: StoredPathOrder,
    ) -> Self {
        let mut seeded = Self::with_matched_bulk_under(label, matched, order);
        let plain: Vec<_> = (matched..bulk)
            .map(|at| {
                let at = format!("bulk/{at:04}.md");
                document(&at, &format!("hash-{at}"), "plain text\n")
            })
            .collect();
        write_documents(&mut seeded.store.begin_request(), &plain);
        seeded
    }

    /// The fixture and `bulk` more documents under `bulk/`, each one
    /// [`matched_by_every_part`] with a violation standing over it: so every
    /// part of [`drained_parts`] matches the bulk, and the documents a part
    /// matches grow with the vault.
    fn with_matched_bulk_under(label: &str, bulk: usize, order: StoredPathOrder) -> Self {
        let mut seeded = Self::under(label, order);
        let declared = declared();
        let at = |at: usize| format!("bulk/{at:04}.md");
        let documents: Vec<_> = (0..bulk)
            .map(|bulk| matched_by_every_part(&at(bulk), &declared))
            .collect();
        let mut request = seeded.store.begin_request();
        write_documents(&mut request, &documents);
        for bulk in 0..bulk {
            request
                .record_finding(&violation(&at(bulk)))
                .expect("recording a bulk finding");
        }
        seeded
    }
}

/// **A continuation a document part drives costs its page, not the documents
/// the part matched, on either root (NORN-390).** Over the fixture and 50,
/// then 240, bulk documents every part of [`drained_parts`] matches, a page of
/// three in path order, either way, narrowed by each part, costs the same at
/// both sizes and steps through no full scan: continuing from the second bulk
/// document the page meets, where almost every matched document stands after
/// the cursor, and from the fifth from the bulk's other end, where almost
/// every one stands before it.
///
/// Control: the index an equality's source seeks dropped on the larger vault,
/// a page near the bulk's end reads what the part matched, and the bar fails.
#[test]
fn a_continuation_a_document_part_drives_costs_its_page_not_the_matched_set() {
    // Both vaults are small enough that the ceiling a range beside the equality
    // is counted to is its floor, eight documents per row the page reads.
    let (fewer, more) = (50, 240);
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let small = Seeded::with_matched_bulk_under("find-matched-small", fewer, order);
        let mut large = Seeded::with_matched_bulk_under("find-matched-large", more, order);
        for (shape, part) in drained_parts(FindingKind::BodyBytesNotUtf8) {
            // The path order, which a part keeping its documents in it can
            // drive, and a field's, which no part can: every bulk document's
            // `status` is `open`, so its continuation stands at that value.
            for (key, sort) in [
                (SortKey::path(), None),
                (SortKey::field("status"), Some("open")),
            ] {
                for direction in [Direction::Ascending, Direction::Descending] {
                    let params = sorted(key.clone(), direction)
                        .with_predicates(part.clone())
                        .with_limit(3);
                    // Near the bulk's start and near its end, each from the
                    // direction the page runs.
                    let near = |bulk: usize, start: bool| {
                        let at = match (direction, start) {
                            (Direction::Ascending, true) => 1,
                            (Direction::Ascending, false) => bulk - 5,
                            (_, true) => bulk - 2,
                            (_, false) => 4,
                        };
                        format!("bulk/{at:04}.md")
                    };
                    for after in [
                        [near(fewer, true), near(more, true)],
                        [near(fewer, false), near(more, false)],
                    ] {
                        let (at_small, at_large) = (
                            small.page(&small.resumed(&params, sort, &after[0])),
                            large.page(&large.resumed(&params, sort, &after[1])),
                        );
                        assert_eq!(
                            at_small.work, at_large.work,
                            "a page by {key:?} after {after:?} a {shape:?} part narrows \
                             {direction:?} grew with the documents it matched under {order:?}"
                        );
                        assert_eq!(at_large.rows.len(), 3, "{params:?} after {after:?}");
                        assert_eq!(
                            at_large.work.page_full_scan_steps, 0,
                            "a page of {params:?} stepped through a full scan under {order:?}"
                        );
                    }
                }
            }
        }

        // Control: the index an equality's source seeks, dropped on the larger
        // vault, a page near the bulk's end reads what the part matched.
        large.drop_index("document_fields_raw");
        let equality = request()
            .with_predicates([Predicate::equal_to("status", "open")])
            .with_limit(3);
        failure_of(
            &format!("document_fields_raw dropped under {order:?}"),
            || {
                let (at_small, at_large) = (
                    small.page(&small.resumed(
                        &equality,
                        None,
                        &format!("bulk/{:04}.md", fewer - 5),
                    )),
                    large.page(&large.resumed(
                        &equality,
                        None,
                        &format!("bulk/{:04}.md", more - 5),
                    )),
                );
                assert_eq!(at_small.work, at_large.work);
            },
        );
    }
}

/// **A page a document part drives answers what one page holding every
/// match answers, drained a row and two rows at a time, either way, on either
/// root (NORN-390).** Over the fixture and forty bulk documents every part of
/// [`drained_parts`] matches — each reached by its part twice, a value or a
/// tag written twice — and, where the root tells spellings apart, `BULK/0003.md`
/// and `Bulk/0003.md` beside `bulk/0003.md`, every page of each part's drain
/// continues exactly where the one before it stopped: the drain holds each
/// matched document once, in the answer's path order, and every bulk document
/// among them. A page of one or two rows walks its order past the ceiling a
/// part with no path order may keep, and the one page holding every match is
/// driven from what the part matched, so the two drives answer alike; a drain
/// in a field's order answers what its one page does too.
#[test]
fn a_drain_a_document_part_drives_answers_its_matches_once_in_path_order() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let mut seeded = Seeded::with_matched_bulk_under("find-matched-drain", 40, order);
        let mut bulk: Vec<String> = (0..40).map(|at| format!("bulk/{at:04}.md")).collect();
        if order == StoredPathOrder::Sensitive {
            let declared = declared();
            let variants = ["BULK/0003.md", "Bulk/0003.md"];
            let documents: Vec<_> = variants
                .iter()
                .map(|at| matched_by_every_part(at, &declared))
                .collect();
            let mut request = seeded.store.begin_request();
            write_documents(&mut request, &documents);
            for at in variants {
                request
                    .record_finding(&violation(at))
                    .expect("recording a variant's finding");
            }
            bulk.extend(variants.iter().map(|at| at.to_string()));
        }
        let answer_order = |path: &String| (path.to_ascii_lowercase(), path.clone());
        for (_, part) in drained_parts(FindingKind::BodyBytesNotUtf8) {
            for direction in [Direction::Ascending, Direction::Descending] {
                let params = sorted(SortKey::path(), direction).with_predicates(part.clone());
                let whole = seeded.paths(&params.clone().with_limit(MAX_PAGE as u32));
                let mut ordered = whole.clone();
                ordered.sort_by_key(answer_order);
                if direction == Direction::Descending {
                    ordered.reverse();
                }
                ordered.dedup();
                assert_eq!(
                    whole, ordered,
                    "{part:?} {direction:?} answered other than each match once in path order \
                     under {order:?}"
                );
                assert!(
                    bulk.iter().all(|path| whole.contains(path)),
                    "{part:?} {direction:?} missed a bulk document under {order:?}: {whole:?}"
                );
                for limit in [1, 2] {
                    assert_eq!(
                        drained_whole(&seeded, &params, limit),
                        whole,
                        "{part:?} {direction:?} drained {limit} at a time under {order:?}"
                    );
                }
                let by_field =
                    sorted(SortKey::field("status"), direction).with_predicates(part.clone());
                let whole = seeded.paths(&by_field.clone().with_limit(MAX_PAGE as u32));
                assert_eq!(
                    drained_whole(&seeded, &by_field, 2),
                    whole,
                    "{part:?} by `status` {direction:?} drained two at a time under {order:?}"
                );
            }
        }
    }
}

/// Every path `params` answers, drained `limit` rows at a time with no cap on
/// how many pages that takes beyond the vault's own size.
fn drained_whole(seeded: &Seeded, params: &FindParams, limit: u32) -> Vec<String> {
    let first = params.clone().with_limit(limit);
    let mut request = first.clone();
    let mut paths = Vec::new();
    for _ in 0..1000 {
        let page = seeded.page(&request);
        paths.extend(row_paths(&page));
        let Some(next) = page.next else {
            return paths;
        };
        request = first.clone().with_after(next);
    }
    panic!("the pages did not end: {paths:?}");
}

/// **A path page a part drives reads no document past a path part's range,
/// either way (NORN-390).** Over the fixture and 50, then 500, bulk documents
/// every part matches, all under `bulk/`, a path page of three rows narrowed by
/// an equality and by path parts whose ranges stand before `bulk/`, after it,
/// or end inside it — alone and two together, either way — costs the same at
/// both sizes: the equality's source starts at the ranges' near end and stops
/// at their far end, the tightest of them.
#[test]
fn a_driven_path_page_reads_within_a_path_parts_range() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let small = Seeded::with_matched_bulk_under("find-ranged-small", 50, order);
        let large = Seeded::with_matched_bulk_under("find-ranged-large", 500, order);
        // Each range standing before the bulk, after it, or ending inside it,
        // alone and beside another, so the source must start at a range's
        // near end and stop at its far end, the tightest of several.
        for (direction, globs) in [
            (Direction::Ascending, &["a*"][..]),
            (Direction::Ascending, &["z*"][..]),
            (Direction::Ascending, &["z*", "**"][..]),
            (Direction::Ascending, &["b*/**", "bulk/00*"][..]),
            (Direction::Descending, &["z*"][..]),
            (Direction::Descending, &["a*"][..]),
            (Direction::Descending, &["z*", "**"][..]),
            (Direction::Descending, &["b*/**", "bulk/00*"][..]),
        ] {
            let params = sorted(SortKey::path(), direction)
                .with_predicates(
                    std::iter::once(Predicate::equal_to("status", "open"))
                        .chain(globs.iter().map(|glob| Predicate::path(*glob))),
                )
                .with_limit(3);
            assert_eq!(
                small.page(&params).work,
                large.page(&params).work,
                "a {direction:?} page beside {globs:?} read past its ranges under {order:?}"
            );
        }
        // Continuations from a place outside the ranges, and from one just
        // short of where the tightest ends, so the source must start at the
        // near end past the place and stop at the far end.
        for (direction, globs, after) in [
            (Direction::Ascending, &["z*"][..], "a.md"),
            (Direction::Descending, &["a*"][..], "zzz.md"),
            (
                Direction::Ascending,
                &["b*/**", "bulk/000*"][..],
                "bulk/0008.md",
            ),
            (
                Direction::Descending,
                &["bulk/0*", "b*/**"][..],
                "bulk/0001.md",
            ),
        ] {
            let params = sorted(SortKey::path(), direction)
                .with_predicates(
                    std::iter::once(Predicate::equal_to("status", "open"))
                        .chain(globs.iter().map(|glob| Predicate::path(*glob))),
                )
                .with_limit(3);
            assert_eq!(
                small.page(&small.resumed(&params, None, after)).work,
                large.page(&large.resumed(&params, None, after)).work,
                "a {direction:?} page beside {globs:?} after `{after}` read past its ranges \
                 under {order:?}"
            );
        }
    }
}

/// **Two parts together admit exactly the documents both admit, whichever
/// drives, either way, on either root (NORN-390).** Over the fixture, six
/// bulk documents every part matches and the [`mixed_documents`] the parts
/// admit apart — `twice.md` with its finding stood twice — each part of
/// [`conjoined_parts`] alone answers each document it admits once, in the
/// answer's path order, and every pair of them answers the first part's
/// documents the second admits, in that order, a row at a time as in one page.
#[test]
fn a_conjunction_answers_what_both_its_parts_admit_whichever_drives() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let mut seeded = Seeded::with_matched_bulk_under("find-conjoined", 6, order);
        let (mixed, twice) = mixed_documents(&declared());
        let mut request = seeded.store.begin_request();
        write_documents(&mut request, &mixed);
        for document in &mixed {
            request
                .record_finding(&violation(document.path.as_str()))
                .expect("recording a mixed finding");
        }
        let mut again = violation(twice);
        again.message = "a second finding of the kind".to_string();
        request.record_finding(&again).expect("recording it twice");
        let parts = conjoined_parts(FindingKind::BodyBytesNotUtf8);
        let whole_by = |direction: Direction, parts: &[Predicate]| {
            seeded.paths(
                &sorted(SortKey::path(), direction)
                    .with_predicates(parts.to_vec())
                    .with_limit(MAX_PAGE as u32),
            )
        };
        // What each part admits, read ascending: a descending page is held to
        // it, so a source that reads otherwise one way is found.
        for part in &parts {
            let mut descending = whole_by(Direction::Descending, std::slice::from_ref(part));
            descending.reverse();
            assert_eq!(
                descending,
                whole_by(Direction::Ascending, std::slice::from_ref(part)),
                "{part:?} admitted other documents descending under {order:?}"
            );
        }
        for direction in [Direction::Ascending, Direction::Descending] {
            let whole = |parts: &[Predicate]| whole_by(direction, parts);
            for part in &parts {
                let alone = whole(std::slice::from_ref(part));
                let mut ordered = alone.clone();
                ordered.sort_by_key(|path| (path.to_ascii_lowercase(), path.clone()));
                if direction == Direction::Descending {
                    ordered.reverse();
                }
                ordered.dedup();
                assert_eq!(alone, ordered, "{part:?} {direction:?} under {order:?}");
            }
            for first in &parts {
                for second in &parts {
                    if first == second {
                        continue;
                    }
                    let admitted = whole_by(Direction::Ascending, std::slice::from_ref(second));
                    let both: Vec<String> = whole(std::slice::from_ref(first))
                        .into_iter()
                        .filter(|path| admitted.contains(path))
                        .collect();
                    let pair = [first.clone(), second.clone()];
                    assert_eq!(whole(&pair), both, "{pair:?} {direction:?} under {order:?}");
                    assert_eq!(
                        drained(
                            &seeded,
                            &sorted(SortKey::path(), direction).with_predicates(pair.clone()),
                            1
                        ),
                        both,
                        "{pair:?} {direction:?} drained a row at a time under {order:?}"
                    );
                }
            }
        }
    }
}

/// **A heal pages a root that tells spellings apart bytewise, while a find
/// answers the same store folded.** The heal merges its page against a walk
/// in the root's proven order, so its order is the root's, not the answer's:
/// over the fixture on such a root, the heal's pages, drained one and two
/// rows at a time, hold `notes/B.md` ahead of `notes/a.md`, and a find's path
/// page holds it after.
#[test]
fn a_heal_pages_a_case_sensitive_root_bytewise_while_a_find_answers_it_folded() {
    let mut seeded = Seeded::under("find-heal-order", StoredPathOrder::Sensitive);
    let answered = [
        "notes/a.md",
        "notes/B.md",
        "notes/c.md",
        "other/glossary.md",
        "other/v1.2.md",
    ];
    assert_eq!(
        drained(&seeded, &sorted(SortKey::path(), Direction::Ascending), 1),
        answered
    );
    let request = seeded.store.begin_request();
    for limit in [1, 2, 10] {
        let mut healed: Vec<String> = Vec::new();
        let mut after = None;
        loop {
            let page = request
                .stored_documents_after_ordered(after.as_ref(), limit, StoredPathOrder::Sensitive)
                .expect("a heal's page");
            healed.extend(page.iter().map(|row| row.path.as_str().to_string()));
            match page.last() {
                Some(last) if page.len() == limit => after = Some(last.path.clone()),
                _ => break,
            }
        }
        assert_eq!(
            healed,
            [
                "notes/B.md",
                "notes/a.md",
                "notes/c.md",
                "other/glossary.md",
                "other/v1.2.md"
            ],
            "a heal drained {limit} at a time"
        );
    }
}

/// **A field sort answers both its sections in the answer's path order on
/// either root.** The documents missing the sort key stand in `(path COLLATE
/// NOCASE, path)` order, and so do the documents tied at one value, whether
/// the root tells spellings apart or folds them. The fixture's paths order
/// differently bytewise: `Z` below `_` and `b`, and `Miss/` below `miss/`.
/// Drained a row at a time and two rows at a time, in either direction and
/// under the raw and the typed order, each sort answers the rows this test
/// lists, the descending one as the ascending one reversed.
#[test]
fn a_field_sort_answers_its_missing_and_tied_documents_in_folded_path_order_on_either_root() {
    let declared = declared();
    let tied = |path: &str| {
        document(path, &format!("hash-{path}"), "a body\n").with_frontmatter(
            Some(map(vec![
                ("status", string("tied")),
                ("count", FrontmatterValue::Int(7)),
            ])),
            &declared,
        )
    };
    let missing = |path: &str| document(path, &format!("hash-{path}"), "a body\n");
    let missing_in_order = ["miss/_.md", "Miss/B.md", "miss/b.md", "Miss/Z.md"];
    let tied_in_order = ["tie/_.md", "tie/B.md", "tie/b.md", "tie/Z.md"];
    let by_status: Vec<&str> = missing_in_order
        .iter()
        .copied()
        .chain([
            "other/glossary.md",
            "notes/B.md",
            "other/v1.2.md",
            "notes/a.md",
            "notes/c.md",
        ])
        .chain(tied_in_order)
        .collect();
    let by_count: Vec<&str> = missing_in_order
        .iter()
        .copied()
        .chain([
            "notes/c.md",
            "other/glossary.md",
            "other/v1.2.md",
            "notes/a.md",
        ])
        .chain(tied_in_order)
        .chain(["notes/B.md"])
        .collect();
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let mut seeded = Seeded::under("find-field-sort-answer-order", order);
        let mut added: Vec<_> = ["tie/Z.md", "tie/b.md", "tie/_.md", "tie/B.md"]
            .into_iter()
            .map(tied)
            .collect();
        added.extend(
            ["Miss/Z.md", "miss/b.md", "miss/_.md", "Miss/B.md"]
                .into_iter()
                .map(missing),
        );
        write_documents(&mut seeded.store.begin_request(), &added);
        for (key, ascending) in [("status", &by_status), ("count", &by_count)] {
            let descending: Vec<&str> = ascending.iter().rev().copied().collect();
            for (direction, expected) in [
                (Direction::Ascending, ascending.clone()),
                (Direction::Descending, descending),
            ] {
                let params = sorted(SortKey::field(key), direction);
                for limit in [100, 1, 2] {
                    assert_eq!(
                        drained(&seeded, &params, limit),
                        expected,
                        "{key} {direction:?} under {order:?}, drained {limit} at a time"
                    );
                }
            }
        }
    }
}

/// **A find resolves a `links_to` part's target once.** Whether the target
/// names one document or none, and whether the page's rows carry their links
/// too, the target's class is read by one statement.
#[test]
fn a_find_resolves_a_links_to_parts_target_once() {
    let seeded = Seeded::new("find-links-to-once");
    let links_to = |text: &str| {
        request().with_predicates([Predicate::links_to(
            ResolutionTarget::new(text).expect("a target"),
        )])
    };
    for (named, params) in [
        ("a target naming one document", links_to("glossary")),
        ("a target naming no document", links_to("nowhere")),
        (
            "a target naming one document, rows carrying their links",
            links_to("glossary").with_columns([Column::links()]),
        ),
    ] {
        let ran: Vec<ReadStatement> = seeded
            .plans(&params)
            .into_iter()
            .map(|plan| plan.statement)
            .collect();
        let resolved = ran
            .iter()
            .filter(|statement| **statement == ReadStatement::Find(FindStatement::ClassHead))
            .count();
        assert_eq!(
            resolved, 1,
            "{named}: the find resolved its target {resolved} times: {ran:?}"
        );
    }
}

/// **Each filter answers the documents its part names.**
#[test]
fn each_filter_answers_the_documents_its_part_names() {
    let seeded = Seeded::new("find-filter-rows");
    let with = |part: Predicate| seeded.paths(&request().with_predicates([part]));
    let target = |text: &str| ResolutionTarget::new(text).expect("a target");
    assert_eq!(
        with(Predicate::equal_to("status", "open")),
        ["notes/a.md", "notes/c.md"]
    );
    assert_eq!(
        with(Predicate::not_equal_to("status", "open")),
        ["notes/B.md", "other/glossary.md", "other/v1.2.md"]
    );
    assert_eq!(
        with(Predicate::in_any(
            "status",
            ["done".to_string(), "closed".to_string()]
        )),
        ["notes/B.md", "other/v1.2.md"]
    );
    assert_eq!(
        with(Predicate::has("count")),
        ["notes/a.md", "notes/B.md", "notes/c.md", "other/v1.2.md"]
    );
    assert_eq!(with(Predicate::missing("count")), ["other/glossary.md"]);
    // Raw text: "closed" and "done" sort before "o".
    assert_eq!(
        with(Predicate::before("status", "o")),
        ["notes/B.md", "other/v1.2.md"]
    );
    // Typed: nine and ten are after five; "nine" is no number and three is not.
    assert_eq!(with(Predicate::after("count", "5")), ["notes/B.md"]);
    assert_eq!(with(Predicate::before("count", "5")), ["notes/a.md"]);
    // Typed equality is the typed order's: `09` is nine, which `notes/B.md`
    // holds; `nine` is no number, so no number equals it and every number
    // differs from it.
    assert_eq!(with(Predicate::equal_to("count", "09")), ["notes/B.md"]);
    assert_eq!(
        with(Predicate::not_equal_to("count", "03")),
        [
            "notes/B.md",
            "notes/c.md",
            "other/glossary.md",
            "other/v1.2.md"
        ]
    );
    assert_eq!(
        with(Predicate::in_any(
            "count",
            ["03".to_string(), "010".to_string()]
        )),
        ["notes/a.md", "notes/B.md"]
    );
    assert_eq!(with(Predicate::matches("interloper")), ["notes/a.md"]);
    assert_eq!(
        with(Predicate::path("notes/*.md")),
        ["notes/a.md", "notes/B.md", "notes/c.md"]
    );
    assert_eq!(with(Predicate::path("**/v1.?.md")), ["other/v1.2.md"]);
    assert_eq!(
        with(Predicate::resolves(target("glossary#Design"))),
        ["other/glossary.md"]
    );
    // A non-Markdown extension stays in the stem.
    assert_eq!(
        with(Predicate::resolves(target("other/v1.2"))),
        ["other/v1.2.md"]
    );
    assert_eq!(with(Predicate::tag("draft")), ["notes/a.md"]);
    assert_eq!(
        with(Predicate::links_to(target("other/glossary"))),
        ["notes/a.md"]
    );
    assert_eq!(
        with(Predicate::has_finding(FindingKind::BodyBytesNotUtf8)),
        ["other/glossary.md"]
    );
    assert_eq!(
        with(Predicate::has_finding(FindingKind::FrontmatterUnreadable)),
        Vec::<String>::new()
    );
    // A conjunction is every part at once.
    assert_eq!(
        seeded.paths(&request().with_predicates([
            Predicate::has("count"),
            Predicate::path("notes/**"),
            Predicate::not_equal_to("status", "closed"),
        ])),
        ["notes/a.md", "notes/c.md"]
    );
}

/// **A path part folds ASCII case exactly where the root does.** On a root
/// that folds ASCII case, a glob's literal letters match either case of
/// themselves, so `NOTES/**` reaches every document under `notes/` and
/// `notes/b.md` names `notes/B.md`; on a root that tells spellings apart the
/// same globs match bytes and reach none of them. A literal glob naming a
/// directory in another case is that directory where the root folds, so it is
/// reported as bare there, and it is no directory where the root does not.
#[test]
fn a_path_part_folds_ascii_case_exactly_where_the_root_does() {
    let sensitive = Seeded::under("find-path-case", StoredPathOrder::Sensitive);
    let folding = Seeded::under(
        "find-path-case-folded",
        StoredPathOrder::AsciiCaseInsensitive,
    );
    let with = |seeded: &Seeded, glob: &str| {
        seeded.paths(&request().with_predicates([Predicate::path(glob)]))
    };
    let notes = ["notes/a.md", "notes/B.md", "notes/c.md"];
    for glob in ["NOTES/**", "Notes/*.MD", "n?TES/*"] {
        assert_eq!(with(&folding, glob), notes, "`{glob}` on a folding root");
        assert!(
            with(&sensitive, glob).is_empty(),
            "`{glob}` on a root that tells spellings apart"
        );
    }
    assert_eq!(with(&folding, "notes/b.md"), ["notes/B.md"]);
    assert!(with(&sensitive, "notes/b.md").is_empty());
    assert_eq!(with(&sensitive, "notes/B.md"), ["notes/B.md"]);

    let bare = |seeded: &Seeded| {
        seeded
            .page(&request().with_predicates([Predicate::path("NOTES")]))
            .unsatisfied
    };
    assert_eq!(bare(&folding), vec![Unsatisfied::bare_directory("NOTES")]);
    assert!(bare(&sensitive).is_empty());
}

/// **A part no document can satisfy is reported, and the page is empty.** A
/// resolution target that is not a suffix address names no document, and
/// neither does a glob that does not parse.
#[test]
fn a_part_no_document_can_satisfy_is_reported_rather_than_read_as_an_empty_vault() {
    let seeded = Seeded::new("find-unsatisfiable");
    let target = ResolutionTarget::new("../escape").expect("a target");
    let page =
        seeded.page(&request().with_predicates([Predicate::resolves(target), Predicate::path("")]));
    assert!(page.rows.is_empty());
    assert_eq!(
        page.unsatisfied,
        vec![
            Unsatisfied::impossible_path("../escape"),
            Unsatisfied::malformed_glob("", "a pattern cannot be empty"),
        ]
    );
}

/// **A match part whose query the full-text engine cannot parse is reported
/// with the engine's words, and the page is empty**, as a malformed glob's is:
/// a part with no meaning narrows the answer to nothing, so the page is never
/// broader than the request. A dangling operator and an unterminated phrase
/// are each a query the engine refuses to read; the page they stand in holds
/// no row and no cursor, beside another part or alone, and the probe that read
/// the query is the one statement a page runs for it. A query the engine reads
/// is applied: it narrows the page and reports nothing.
#[test]
fn a_malformed_full_text_query_is_reported_and_empties_the_page() {
    let seeded = Seeded::new("find-malformed-query");
    // A bound below the vault's size, so a page answered without the part
    // would carry a cursor, and a tag part that alone holds a row.
    let bounded = || request().with_limit(1);
    assert!(seeded.page(&bounded()).next.is_some());
    assert_eq!(
        seeded.paths(&bounded().with_predicates([Predicate::tag("draft")])),
        ["notes/a.md"]
    );
    for query in ["interloper AND", "\"interloper"] {
        let page = seeded.page(&bounded().with_predicates([Predicate::matches(query)]));
        assert!(page.rows.is_empty(), "{query:?}: {:?}", row_paths(&page));
        assert!(page.next.is_none(), "{query:?} minted a cursor");
        let [
            Unsatisfied::MalformedQuery {
                query: named,
                problem,
                ..
            },
        ] = page.unsatisfied.as_slice()
        else {
            panic!(
                "{query:?} was not reported as malformed: {:?}",
                page.unsatisfied
            );
        };
        assert_eq!(named, query);
        assert!(!problem.is_empty(), "{query:?} carries no problem");

        let beside = seeded
            .page(&bounded().with_predicates([Predicate::matches(query), Predicate::tag("draft")]));
        assert!(
            beside.rows.is_empty(),
            "{query:?} beside a tag part: {:?}",
            row_paths(&beside)
        );
        assert!(beside.next.is_none(), "{query:?} beside a tag part");
        assert_eq!(beside.unsatisfied, page.unsatisfied);

        let plans = seeded.plans(&bounded().with_predicates([Predicate::matches(query)]));
        plan_of(&plans, FindStatement::MatchProbe);
        assert!(
            plans.iter().all(|plan| !matches!(
                plan.statement,
                ReadStatement::Find(FindStatement::PathPage(_))
            )),
            "an empty page still ran a page statement: {plans:?}"
        );
    }
    for query in [
        "interloper",
        "interloper{body}:\"!!!\"",
        "interloper {body}: \"!!!\"",
    ] {
        let page = seeded.page(&request().with_predicates([Predicate::matches(query)]));
        assert_eq!(row_paths(&page), ["notes/a.md"], "{query:?}");
        assert!(
            page.unsatisfied.is_empty(),
            "{query:?}: {:?}",
            page.unsatisfied
        );
    }
}

/// **A match part whose query parses but holds no word is reported, and the
/// page is empty**, the same report a search's own wordless query earns: a
/// quoted run of punctuation matches nothing by construction, and answering
/// that in silence is indistinguishable from every document failing the
/// match. A word written against a brace column filter holds a word, with or
/// without space between them.
#[test]
fn a_full_text_query_holding_no_word_is_reported_and_empties_the_page() {
    let seeded = Seeded::new("find-wordless-query");
    for query in ["\"!!!\"", "\"!!!\" AND \"???\"", "\"!!!\"*", "body:\"!!!\""] {
        let page = seeded.page(&request().with_predicates([Predicate::matches(query)]));
        assert!(page.rows.is_empty(), "{query:?}: {:?}", row_paths(&page));
        assert_eq!(
            page.unsatisfied,
            vec![Unsatisfied::query_names_no_word(query)],
            "{query:?}"
        );
    }
    for query in [
        "interloper",
        "interloper{body}:\"!!!\"",
        "interloper {body}: \"!!!\"",
    ] {
        let page = seeded.page(&request().with_predicates([Predicate::matches(query)]));
        assert_eq!(row_paths(&page), ["notes/a.md"], "{query:?}");
        assert!(
            page.unsatisfied.is_empty(),
            "{query:?}: {:?}",
            page.unsatisfied
        );
    }
}

/// **A full-text index the store cannot read is the store's fault, not a
/// malformed query.** With `documents_fts` dropped out of band, the probe that
/// asks whether a match part's query parses does not prepare, and the find is
/// refused as the store's — never answered as a page reporting the query.
#[test]
fn a_full_text_index_that_does_not_prepare_refuses_the_find() {
    let mut seeded = Seeded::new("find-match-probe-unprepared");
    induced_failure::execute_out_of_band(&mut seeded.store, "DROP TABLE documents_fts")
        .unwrap_or_else(|problem| panic!("dropping documents_fts: {problem}"));
    let answered = seeded.snapshot().find(
        &request().with_predicates([Predicate::matches("interloper")]),
        &declared(),
    );
    let Err(PageRefusal::Store(StoreError::Sql {
        operation, message, ..
    })) = answered
    else {
        panic!(
            "a find over a missing full-text index was not refused as the store's: {answered:?}"
        );
    };
    assert_eq!(operation, "asking whether a full-text query parses");
    assert!(message.contains("documents_fts"), "{message}");
}

/// **A value that names no place in its key's order is refused.**
#[test]
fn a_value_that_names_no_place_in_its_order_is_refused() {
    let seeded = Seeded::new("find-refusals");
    let refusal = seeded
        .snapshot()
        .find(
            &request().with_predicates([Predicate::before("count", "many")]),
            &declared(),
        )
        .expect_err("a bound that reads as no number is refused");
    assert_eq!(
        refusal,
        PageRefusal::UnreadableBound {
            key: "count".to_string(),
            value: "many".to_string(),
        }
    );
    for part in [
        Predicate::equal_to("count", "many"),
        Predicate::not_equal_to("count", "many"),
        Predicate::in_any("count", ["3".to_string(), "many".to_string()]),
    ] {
        let refusal = seeded
            .snapshot()
            .find(&request().with_predicates([part.clone()]), &declared())
            .expect_err("a compared value that reads as no number is refused");
        assert_eq!(
            refusal,
            PageRefusal::UnreadableBound {
                key: "count".to_string(),
                value: "many".to_string(),
            },
            "{part:?}"
        );
    }
}

/// **A count a request names outside the range the store holds it to is
/// refused, never clamped or read as an empty part.** A page bound of none or
/// of more than [`MAX_PAGE`] rows, a membership part naming no value, and one
/// naming more than [`IN_VALUES_CEILING`] are each refused with the fact that
/// makes them unanswerable; the bounds themselves are answered. The refusal
/// stands before anything is compiled, so a membership part on a key no
/// document carries is refused the same way, and the plans a request would
/// run are refused where the request is.
#[test]
fn a_count_outside_its_bound_is_refused_rather_than_clamped() {
    let seeded = Seeded::new("find-out-of-bound");
    let refused = |params: &FindParams| {
        let rows = seeded
            .snapshot()
            .find(params, &declared())
            .expect_err("a count outside its bound is refused");
        let plans = seeded
            .snapshot()
            .find_plans(params, &declared())
            .expect_err("a count outside its bound is refused");
        assert_eq!(rows, plans, "{params:?}");
        rows
    };
    for limit in [0, MAX_PAGE as u32 + 1, u32::MAX] {
        assert_eq!(
            refused(&request().with_limit(limit)),
            PageRefusal::OutOfBound {
                bound: ReadBound::PageRows,
                given: limit as usize,
            },
            "a page bound of {limit}"
        );
    }
    let answered = seeded
        .snapshot()
        .find(&request().with_limit(MAX_PAGE as u32), &declared())
        .expect("a page of the most rows a page holds");
    assert_eq!(answered.rows.len(), 5);

    for key in ["status", "nothing"] {
        assert_eq!(
            refused(&request().with_predicates([Predicate::in_any(key, Vec::new())])),
            PageRefusal::EmptyMembership {
                key: key.to_string()
            }
        );
    }
    let values = |count: usize| (0..count).map(|value| format!("value-{value}"));
    let too_many = refused(
        &request().with_predicates([Predicate::in_any("status", values(IN_VALUES_CEILING + 1))]),
    );
    assert_eq!(
        too_many,
        PageRefusal::OutOfBound {
            bound: ReadBound::MembershipValues {
                key: "status".to_string()
            },
            given: IN_VALUES_CEILING + 1,
        }
    );
    assert_eq!(
        too_many.to_string(),
        format!(
            "a membership part names at most {IN_VALUES_CEILING} values, and the part on `status` named {}",
            IN_VALUES_CEILING + 1
        )
    );
    let most = seeded.page(&request().with_predicates([Predicate::in_any(
        "status",
        values(IN_VALUES_CEILING - 1).chain(["open".to_string()]),
    )]));
    assert_eq!(row_paths(&most), ["notes/a.md", "notes/c.md"]);
}

/// **A page holds the bound it names, the default where it names none, and at
/// most [`MAX_PAGE`]** — a bound outside that is refused, which
/// `a_count_outside_its_bound_is_refused_rather_than_clamped` holds; **each
/// statement it runs is counted on its snapshot.** A
/// path page is one statement beside the fingerprint read. A field sort whose
/// first section does not fill the page reads the second, and one that fills
/// it stops there.
#[test]
fn a_page_holds_its_bound_and_counts_each_statement_it_runs() {
    let seeded = Seeded::new("find-bound");
    const { assert!(DEFAULT_PAGE >= 5 && DEFAULT_PAGE <= MAX_PAGE) };
    let count = |params: &FindParams| {
        let snapshot = seeded.snapshot();
        let before = snapshot.counters().statements_executed();
        let page = snapshot.find(params, &declared()).expect("a page");
        (
            page.rows.len(),
            page.next.is_some(),
            snapshot.counters().statements_executed() - before,
        )
    };
    // The active fingerprint is read once during snapshot establishment, so
    // each page runs only its own sections.
    assert_eq!(count(&request()), (5, false, 1));
    assert_eq!(count(&request().with_limit(2)), (2, true, 1));
    assert_eq!(count(&request().with_limit(1)), (1, true, 1));
    assert_eq!(count(&request().with_limit(MAX_PAGE as u32)), (5, false, 1));
    let by_status = sorted(SortKey::field("status"), Direction::Ascending);
    assert_eq!(count(&by_status), (5, false, 2));
    // Ascending, the missing section's one row does not fill a page of one and
    // the row after it: the valued section is read for that row.
    assert_eq!(count(&by_status.with_limit(1)), (1, true, 2));
    // Descending, the valued section fills it.
    assert_eq!(
        count(&sorted(SortKey::field("status"), Direction::Descending).with_limit(1)),
        (1, true, 1)
    );
    // A finding part binds that same reading, and costs no further statement.
    assert_eq!(
        count(&request().with_predicates([Predicate::has_finding(FindingKind::BodyBytesNotUtf8)])),
        (1, false, 1)
    );
}

// ---- the glob a statement runs ----

/// A deterministic stream of choices, so the corpus is the same on every run.
struct Choices(u64);

impl Choices {
    /// A choice below `bound`, from an xorshift64 stream.
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    /// `/`-joined picks from `from`, one to three of them.
    fn joined(&mut self, from: &[&str]) -> String {
        let depth = 1 + self.below(3);
        (0..depth)
            .map(|_| self.pick(from))
            .collect::<Vec<&str>>()
            .join("/")
    }
}

/// **The glob a statement runs agrees with the in-process matcher.** A corpus
/// of generated paths is written, and every generated pattern is asked of it
/// through a find: the page is exactly the paths [`Pattern::matches`] accepts.
/// The patterns mix literal prefixes, `?`, `*`, whole-segment `**` in every
/// position, letters of either ASCII case — `Z` among them, whose successor
/// sorts between the two cases — the characters beside the ASCII letters and
/// non-ASCII characters, so the range each one seeks and the
/// function run over it are both on trial — a range narrower than the pattern
/// drops a path the matcher keeps. The corpus runs on a root that tells
/// spellings apart and on one that folds ASCII case, the matcher taking the
/// case each root gives a glob.
#[test]
fn the_glob_a_statement_runs_agrees_with_the_in_process_matcher() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        glob_corpus_agrees_under(order);
    }
}

/// The corpus [`the_glob_a_statement_runs_agrees_with_the_in_process_matcher`]
/// runs, over a store whose root has `order`'s case behaviour, each path
/// matched in process under the case that order gives a glob.
fn glob_corpus_agrees_under(order: StoredPathOrder) {
    const SEGMENTS: &[&str] = &[
        "a", "b", "ab", "ba", "A", "Ab", "z", "Zb", "é", "É", "a.md", "ab.md", "B.md", "é.md",
        "É.MD",
    ];
    const PARTS: &[&str] = &[
        "a", "b", "ab", "é", "*", "?", "**", "a*", "*b", "?.md", "*.md", "a?", "é*", "*.*", "a**",
        "?b*", "A", "B*", "*.MD", "É*", "@", "[", "Z*", "z?",
    ];
    let mut choices = Choices(0x9E37_79B9_7F4A_7C15);
    let mut paths: Vec<String> = Vec::new();
    while paths.len() < 64 {
        let path = choices.joined(SEGMENTS);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    let mut patterns: Vec<String> = Vec::new();
    while patterns.len() < 64 {
        let pattern = choices.joined(PARTS);
        if !patterns.contains(&pattern) {
            patterns.push(pattern);
        }
    }

    let scratch = Scratch::new(&format!("find-glob-corpus-{}", order.as_str()));
    let mut store = scratch.open_under(order);
    let mut writes = store.begin_request();
    write_documents(
        &mut writes,
        &paths
            .iter()
            .enumerate()
            .map(|(index, path)| document(path, &format!("hash-{index}"), "a body\n"))
            .collect::<Vec<_>>(),
    );
    let reader = Arc::new(store.open_reader().reader.expect("a reader"));
    let snapshot = reader
        .try_take()
        .expect("a free handle")
        .establish()
        .expect("a snapshot");

    let mut pairs = 0;
    let mut matched = 0;
    for source in &patterns {
        let pattern = Pattern::parse(source).expect("a generated pattern parses");
        let mut expected: Vec<&str> = paths
            .iter()
            .map(String::as_str)
            .filter(|path| pattern.matches(path, order.glob_case()))
            .collect();
        expected.sort_unstable();
        let page = snapshot
            .find(
                &request()
                    .with_predicates([Predicate::path(source.clone())])
                    .with_limit(MAX_PAGE as u32),
                &ContentModel::none(),
            )
            .expect("a page");
        let mut answered = row_paths(&page);
        answered.sort_unstable();
        assert_eq!(
            answered, expected,
            "the statement and the matcher part on `{source}` under {order:?}"
        );
        pairs += paths.len();
        matched += expected.len();
    }
    assert!(pairs >= 4000, "the corpus holds {pairs} pairs");
    assert!(
        matched > 0 && matched < pairs / 2,
        "the corpus matched {matched} of {pairs} pairs, which says little either way"
    );
}

/// A rule's selector stops at its first document through the find page drive.
#[test]
fn a_first_match_seeks_its_members_and_tests_excluded_paths_at_their_keys() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let seeded = Seeded::under("find-first-match", order);
        let predicates = [
            Predicate::in_any("status", ["open".to_string(), "closed".to_string()]),
            Predicate::path("notes/**"),
        ];
        let excluded = [
            Pattern::parse("notes/a.md").expect("a glob"),
            Pattern::parse("notes/c.md").expect("a glob"),
        ];
        let snapshot = seeded.snapshot();
        let (matched, work) = snapshot
            .first_match(&predicates, &excluded, &declared())
            .expect("a first match");
        assert!(matched);
        assert_eq!(work.statements, 1);
        assert_eq!(work.rows_read, 1);
        assert_eq!(work.full_scan_steps, 0);
        assert_eq!(work.sorts, 0);
        let plans = snapshot
            .first_match_plans(&predicates, &excluded, &declared())
            .expect("the first-match plan");
        assert_eq!(plans.len(), 1);
        assert_eq!(
            plans[0].statement,
            ReadStatement::Find(FindStatement::PathPage(PageDirection::Ascending))
        );
        assert_eq!(
            plans[0].filters.last(),
            Some(&ReadFilter::ExcludePathGlob(order))
        );
        let explained = plan(&plans[0]);
        let judge = |explained: &QueryPlan| {
            explained.assert_no_full_scan();
            explained.assert_no_temp_btree();
            rows_of(explained, "fv")
                .assert_searches_through("document_fields", Access::Index("document_fields_raw"));
            rows_of(explained, "dg").assert_searches_through("documents", Access::RowId);
            rows_of(explained, "dg").assert_search_constraint("documents", "(rowid=?)");
        };
        judge(&explained);
        let unbounded = QueryPlan::new(
            explained.sql(),
            explained
                .rows()
                .iter()
                .map(|row| PlanRow::new(row.id, row.parent, row.detail.replace("(rowid=?)", "()")))
                .collect(),
        );
        failure_of("an excluding glob without its document key", || {
            judge(&unbounded)
        });
        let excluded = [Pattern::parse("notes/**").expect("a glob")];
        assert!(
            !snapshot
                .first_match(&predicates, &excluded, &declared())
                .expect("an excluded selector")
                .0
        );
        let unknown = [Predicate::in_any("unobserved", ["unused".to_string()])];
        let (matched, work) = snapshot
            .first_match(&unknown, &[], &declared())
            .expect("an absent selector key");
        assert!(!matched);
        assert_eq!(work.rows_read, 0);
        let plans = snapshot
            .first_match_plans(&unknown, &[], &declared())
            .expect("the absent key probe");
        assert!(
            plans
                .iter()
                .all(|plan| plan.statement == ReadStatement::Find(FindStatement::KnownKey))
        );
        let (matched, work) = snapshot
            .first_match(&[Predicate::path("")], &[], &declared())
            .expect("a selector matching nothing");
        assert!(!matched);
        assert_eq!(work.statements, 0);
        assert_eq!(work.rows_read, 0);
        let numbered = declared().declare_field(
            "status",
            FieldDeclaration::number(integer_order()).with_shape(Some(FieldShape::Single)),
        );
        let written = ["open".to_string()];
        assert!(
            snapshot
                .first_match_written("status", &written, &numbered)
                .expect("a written member")
                .0
        );
        let plans = snapshot
            .first_match_written_plans("status", &written, &numbered)
            .expect("the written-member plans");
        assert_eq!(plans.len(), 1);
        assert_eq!(
            plans[0].filters,
            vec![ReadFilter::Member(FieldMatch {
                column: MatchedColumn::Raw,
                shaped: true,
            })]
        );
        let explained = plan(&plans[0]);
        explained.assert_no_full_scan();
        explained.assert_no_temp_btree();
        rows_of(&explained, "fv")
            .assert_searches_through("document_fields", Access::Index("document_fields_raw"));
        assert!(explained.sql().contains("fs.container ="));
    }
}

/// A resolution's cardinality probe stops at its ceiling while streaming
/// admitted runs, even when the admitted class continues beyond that ceiling.
#[test]
fn a_resolutions_ceiling_probe_stops_before_reading_the_whole_admitted_class() {
    let steps = [20, 2000].map(|members| {
        let mut seeded = Seeded::new("resolve-ceiling-admitted");
        let documents: Vec<_> = (0..members)
            .map(|at| {
                document(
                    &format!("names/{at:04}/r.md"),
                    &format!("hash-{at}"),
                    "body\n",
                )
            })
            .collect();
        write_documents(&mut seeded.store.begin_request(), &documents);
        seeded
            .plans(
                &sorted(SortKey::field("status"), Direction::Ascending)
                    .with_predicates([Predicate::resolves(
                        ResolutionTarget::new("r").expect("a target"),
                    )])
                    .with_limit(1),
            )
            .into_iter()
            .find(|plan| plan.statement == ReadStatement::Find(FindStatement::PartCeiling))
            .expect("a ceiling probe")
            .vm_steps
    });
    assert!(steps[0] > 0);
    assert_eq!(
        steps[0], steps[1],
        "the ceiling probe read the admitted class beyond its bound"
    );
}

#[test]
fn a_relations_loading_find_withholds_only_resolution_and_findings() {
    let seeded = Seeded::new("relations-loading-find");
    let params = request().with_columns([
        Column::links(),
        Column::findings(),
        Column::body(),
        Column::fields(),
    ]);
    let ready = seeded.snapshot().find(&params, &declared()).unwrap();
    let loading = seeded
        .snapshot()
        .relations_loading()
        .find(&params, &declared())
        .unwrap();
    let mut expected = serde_json::to_value(&ready.rows).unwrap();
    for row in expected.as_array_mut().unwrap() {
        row["findings"] = serde_json::json!({"state":"unknown","reason":"loading"});
        for link in row["links"]["value"]["items"].as_array_mut().unwrap() {
            link["health"] = serde_json::json!("loading");
            link["targets"] = serde_json::Value::Null;
        }
    }
    assert!(loading.rule_sets.is_empty());
    assert_eq!(serde_json::to_value(&loading.rows).unwrap(), expected);
}

#[test]
fn a_broken_document_keeps_its_findings_while_loading() {
    let mut seeded = Seeded::new("broken-loading-find");
    let mut finding = crate::common::unread_block("broken.md");
    finding.kind = FindingKind::UnreadableDocument;
    seeded
        .store
        .begin_request()
        .apply_increment(
            norn_store::IncrementProvenance::Derived,
            [norn_store::Change::Unreadable {
                path: crate::common::path("broken.md"),
            }],
            &[norn_store::DerivedFinding {
                facts: finding,
                replaces: None,
                bytes_hash: None,
            }],
            &declared(),
        )
        .unwrap();
    let params = request()
        .with_predicates([Predicate::path("broken.md")])
        .with_columns([Column::findings()]);
    let ready = seeded.snapshot().find(&params, &declared()).unwrap();
    let loading = seeded
        .snapshot()
        .relations_loading()
        .find(&params, &declared())
        .unwrap();
    assert_eq!(loading.rows, ready.rows);
    assert_eq!(
        crate::common::known(loading.rows[0].findings.as_ref().unwrap()).items[0].kind,
        FindingKind::UnreadableDocument
    );
}

#[test]
fn match_probe_zero_hits_short_circuits_page_statement() {
    let seeded = Seeded::new("match-probe-empty-short-circuit");
    let params = request().with_predicates([Predicate::matches("nonexistenttermxyz")]);
    let found = seeded.snapshot().find(&params, &declared()).unwrap();
    assert!(found.rows.is_empty());
    assert!(found.unsatisfied.is_empty());
    let plans = seeded.plans(&params);
    assert_eq!(
        plans.iter().map(|plan| plan.statement).collect::<Vec<_>>(),
        vec![ReadStatement::Find(FindStatement::MatchProbe)]
    );

    // Wordless queries still report `query_names_no_word` rather than silently emptying.
    let wordless = seeded
        .snapshot()
        .find(
            &request().with_predicates([Predicate::matches("\"!!!\"")]),
            &declared(),
        )
        .unwrap();
    assert!(wordless.rows.is_empty());
    assert_eq!(
        wordless.unsatisfied,
        vec![Unsatisfied::query_names_no_word("\"!!!\"")]
    );

    // An earlier zero-hit `matches` predicate must not hide an invalid typed
    // bound that follows it in `first_match`.
    let invalid_bound = seeded.snapshot().first_match(
        &[
            Predicate::matches("nonexistenttermxyz"),
            Predicate::after("count", "not-a-number"),
        ],
        &[],
        &declared(),
    );
    assert!(
        matches!(invalid_bound, Err(PageRefusal::UnreadableBound { .. })),
        "zero-hit matches hid an invalid bound: {invalid_bound:?}"
    );
}
