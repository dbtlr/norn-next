//! The describe builder: what a page of facets answers, how it pages across
//! kinds, and the plan and work bars its two statements are judged by.
//!
//! The fixture declares one of every declared shape under its schema, and
//! writes four documents whose frontmatter holds keys in every container:
//!
//! | path | `aliases` | `meta` | `status` |
//! |---|---|---|---|
//! | `a.md` | `foo` | | `draft` |
//! | `b.md` | `[a, b]` | | `live` |
//! | `c.md` | | `{x: 1}` | `live` |
//! | `d.md` | no frontmatter | | |
//!
//! `status` is declared and observed, `aliases` and `meta` are observed and
//! undeclared, and `due` and `reviewer` are declared and carried by nothing.
//! `status` is declared `single` and `reviewer` a `list`; `due` declares no
//! shape. Two schema rules are declared, `tasks` after `areas`.

use std::sync::Arc;

use crate::common::{
    DOCUMENT_PAYLOAD, Scratch, document, path, reads_of, record_death, write_documents,
};
use crate::find::{failure_of, map, rows_of, string};
use norn_store::{
    Change, ContentModel, DESCRIBE_STATEMENTS, DescribePlan, DescribeStatement, DescribeWork,
    Described, FieldDeclaration, FrontmatterValue, IncrementProvenance, PageRefusal, Provenance,
    ReadStatement, Snapshot, SnapshotReader, Store, TypedOrder, induced_failure,
};
use norn_testkit::explain::{Access, PlanRow, QueryPlan};
use norn_wire::{
    AuthoredValue, ContainerKind, Cursor, CursorKey, DescribeParams, Direction, Facet, FacetKind,
    FieldShape, FieldType, PagedRows, PathRuleKind, Pattern, RuleAllowedPaths, RuleClosedSet,
    RuleForbiddenFix, RuleMatch, SchemaRule, Severity, Sort, SortKey, TagStance, ValueMap,
    VaultAddress, VaultName,
};

// ---- fixtures ----

/// The fingerprint of the schema the fixture pins.
const DESCRIBE_SCHEMA: &str = "describe-schema";

/// One declaration of every declared shape, under the fixture's schema.
fn declared() -> ContentModel {
    ContentModel::under(DESCRIBE_SCHEMA)
        .declare_field(
            "status",
            FieldDeclaration::text().with_shape(Some(FieldShape::Single)),
        )
        // An ISO day sorts as its own text, which is the order this date reads
        // into.
        .declare_field(
            "due",
            FieldDeclaration::date(TypedOrder::new(|raw| Some(raw.to_string()))),
        )
        .declare_field(
            "reviewer",
            FieldDeclaration::text().with_shape(Some(FieldShape::List)),
        )
        .declare_rule(tasks_rule())
        .declare_rule(areas_rule())
        .declare_tag("project")
        .declare_tag("area")
        .declare_tag_pattern("person/**")
        .declare_undeclared_tags(TagStance::Report)
        .declare_ambiguity_ignore(Pattern::parse("archive/**").expect("a glob"))
        .declare_creation_rule(
            "task",
            "tasks/{{var.project}}-{{seq}}.md",
            vec!["project".to_string()],
            task_defaults(),
            Some("# {{var.project}}\n".to_string()),
        )
        .declare_creation_rule(
            "note",
            "notes/{{date}}.md",
            Vec::new(),
            ValueMap::default(),
            None,
        )
        .declare_inbox("inbox/{{date}}-{{seq}}.md")
}

/// The fixture's `tasks` rule, declaring a part of every kind.
fn tasks_rule() -> SchemaRule {
    SchemaRule::new("tasks", Severity::Error)
        .with_description("what a task holds")
        .with_match(RuleMatch::new(
            [("type".to_string(), vec!["task".to_string()])],
            None,
        ))
        .with_required("status", Some(AuthoredValue::string("todo")))
        .with_forbidden(
            "assignee",
            Some(RuleForbiddenFix::RenameTo("owner".to_string())),
        )
        .with_one_of(
            "status",
            RuleClosedSet::new(
                ["todo".to_string(), "done".to_string()],
                [("complete".to_string(), "done".to_string())],
            ),
        )
        .with_max_length("title", 80)
}

/// The fixture's `areas` rule: a path alone, adding an area's requirement.
fn areas_rule() -> SchemaRule {
    SchemaRule::new("areas", Severity::Warning)
        .with_match(RuleMatch::new([], Some("areas/<area>/**".to_string())))
        .with_required("area", Some(AuthoredValue::string("{{path.area}}")))
        .with_allowed_paths(RuleAllowedPaths::new(["areas/**".to_string()], None))
}

/// The frontmatter the fixture's `task` rule starts a document with.
fn task_defaults() -> ValueMap {
    ValueMap::new([
        ("status".to_string(), AuthoredValue::string("todo")),
        ("created".to_string(), AuthoredValue::string("{{now}}")),
    ])
    .expect("each key once")
}

fn sequence(items: &[&str]) -> FrontmatterValue {
    FrontmatterValue::Sequence(items.iter().map(|item| string(item)).collect())
}

/// The fixture's four documents, under `declared`.
fn documents(declared: &ContentModel) -> Vec<norn_store::DocumentFacts> {
    let with = |at: &str, entries: Vec<(&str, FrontmatterValue)>| {
        document(at, &format!("hash-{at}"), "a body\n")
            .with_frontmatter(Some(map(entries)), declared)
    };
    vec![
        with(
            "a.md",
            vec![("aliases", string("foo")), ("status", string("draft"))],
        ),
        with(
            "b.md",
            vec![
                ("aliases", sequence(&["a", "b"])),
                ("status", string("live")),
            ],
        ),
        with(
            "c.md",
            vec![
                ("meta", map(vec![("x", FrontmatterValue::Int(1))])),
                ("status", string("live")),
            ],
        ),
        document("d.md", "hash-d.md", "a body\n"),
    ]
}

/// What more a vault holds beyond the fixture, for the work bar.
#[derive(Clone, Copy)]
struct Bulk {
    /// How many more documents, under `bulk/`, each carrying `aliases` and
    /// `status`.
    documents: usize,
    /// How many bytes each one's body holds.
    body: usize,
    /// How many of them also carry a key of their own, each sorting after
    /// every fixture key.
    own_keys: usize,
}

/// A seeded store and the read handle its snapshots are established on.
struct Describing {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
    declared: ContentModel,
}

impl Describing {
    fn new(label: &str) -> Self {
        Self::with_bulk(
            label,
            Bulk {
                documents: 0,
                body: 0,
                own_keys: 0,
            },
        )
    }

    /// The fixture, pinned under its schema, and `bulk` beside it.
    fn with_bulk(label: &str, bulk: Bulk) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(DESCRIBE_SCHEMA.as_bytes(), DESCRIBE_SCHEMA)
            .expect("pinning the fixture's schema");
        let declared = declared();
        let mut written = documents(&declared);
        let body = "word ".repeat(bulk.body / 5 + 1);
        written.extend((0..bulk.documents).map(|at| {
            let own = format!("x{at:04}");
            let mut entries = vec![("aliases", sequence(&["x"])), ("status", string("filed"))];
            if at < bulk.own_keys {
                entries.push((own.as_str(), string("own")));
            }
            document(
                &format!("bulk/{at:04}.md"),
                &format!("hash-bulk-{at}"),
                &body,
            )
            .with_frontmatter(Some(map(entries)), &declared)
        }));
        write_documents(&mut store.begin_request(), &written);
        Self::reading(scratch, store, declared)
    }

    /// The fixture's documents in a store that pins no schema, read under the
    /// declaration of a store with none.
    fn unpinned(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        let declared = ContentModel::none();
        write_documents(&mut store.begin_request(), &documents(&declared));
        Self::reading(scratch, store, declared)
    }

    fn reading(scratch: Scratch, store: Store, declared: ContentModel) -> Self {
        let reader = Arc::new(
            store
                .open_reader()
                .reader
                .expect("a live store mints a reader"),
        );
        Describing {
            _scratch: scratch,
            store,
            reader,
            declared,
        }
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    fn describe(&self, params: &DescribeParams) -> Described {
        self.snapshot()
            .describe(params, &self.declared)
            .unwrap_or_else(|refusal| panic!("a describe of {params:?}: {refusal}"))
    }

    fn facets(&self, params: &DescribeParams) -> Vec<Facet> {
        self.describe(params).facets
    }

    fn plans(&self, params: &DescribeParams) -> Vec<DescribePlan> {
        self.snapshot()
            .describe_plans(params, &self.declared)
            .expect("the plans of a describe")
    }

    /// Drop `index` on the writer, which is what a negative control judges the
    /// same bar against.
    fn drop_index(&mut self, index: &str) {
        induced_failure::execute_out_of_band(&mut self.store, &format!("DROP INDEX {index}"))
            .unwrap_or_else(|problem| panic!("dropping {index}: {problem}"));
    }
}

fn describing() -> DescribeParams {
    DescribeParams::new(VaultAddress::name(
        VaultName::new("notes").expect("a vault name"),
    ))
}

fn observed_only() -> DescribeParams {
    describing().with_facets([FacetKind::ObservedField])
}

/// Every facet the fixture answers, in `(kind, key)` order: the kinds in the
/// byte order of their codes — `creation_rule`, `declared_field`,
/// `declared_tag`, `inbox`, `observed_field`, `path_rule`, `rule`,
/// `tag_pattern`, `undeclared_tags`.
fn every_facet() -> Vec<Facet> {
    vec![
        Facet::creation_rule(
            "note",
            "notes/{{date}}.md",
            Vec::new(),
            ValueMap::default(),
            None,
        ),
        Facet::creation_rule(
            "task",
            "tasks/{{var.project}}-{{seq}}.md",
            vec!["project".to_string()],
            task_defaults(),
            Some("# {{var.project}}\n".to_string()),
        ),
        Facet::declared_field("due", FieldType::Date, None),
        Facet::declared_field("reviewer", FieldType::Text, Some(FieldShape::List)),
        Facet::declared_field("status", FieldType::Text, Some(FieldShape::Single)),
        Facet::declared_tag("area"),
        Facet::declared_tag("project"),
        Facet::inbox("inbox/{{date}}-{{seq}}.md"),
        Facet::observed_field("aliases", [ContainerKind::Scalar, ContainerKind::Sequence]),
        Facet::observed_field("meta", [ContainerKind::Map]),
        Facet::observed_field("status", [ContainerKind::Scalar]),
        Facet::path_rule(PathRuleKind::AmbiguityIgnore, "archive/**"),
        Facet::rule(areas_rule()),
        Facet::rule(tasks_rule()),
        Facet::tag_pattern("person/**"),
        Facet::undeclared_tags(TagStance::Report),
    ]
}

/// The facets of `every_facet` whose kind is among `kinds`.
fn of_kinds(kinds: &[FacetKind]) -> Vec<Facet> {
    every_facet()
        .into_iter()
        .filter(|facet| kinds.contains(&facet.kind()))
        .collect()
}

// ---- what a page answers ----

/// Facet ordering, schema rules, declared shapes, observed containers, and
/// kind selection over one shared fixture.
#[test]
fn facets_order_rules_shapes_containers_and_kind_selection() {
    let describing_store = Describing::new("describe-every");

    let answered = describing_store.describe(&describing());
    assert_eq!(answered.facets, every_facet());
    assert_eq!(answered.next, None);
    assert!(answered.moved.is_empty());
    assert_eq!(answered.snapshot.schema_fingerprint, None);
    assert_eq!(answered.into_report().rows, every_facet());

    // Schema rules in name order and paged 1 at a time.
    let rules = describing().with_facets([FacetKind::Rule]);
    assert_eq!(
        describing_store.describe(&rules).facets,
        vec![Facet::rule(areas_rule()), Facet::rule(tasks_rule())]
    );
    let first = describing_store.describe(&rules.clone().with_limit(1));
    assert_eq!(first.facets, vec![Facet::rule(areas_rule())]);
    let next = first.next.expect("a next page");
    assert_eq!(next.key(), &CursorKey::facet(FacetKind::Rule, "areas"));
    assert_eq!(
        describing_store
            .describe(&rules.with_limit(1).with_after(next))
            .facets,
        vec![Facet::rule(tasks_rule())]
    );

    // Declared field shapes.
    let shapes: Vec<(String, Option<FieldShape>)> = describing_store
        .describe(&describing().with_facets([FacetKind::DeclaredField]))
        .facets
        .into_iter()
        .map(|facet| match facet {
            Facet::DeclaredField { key, shape, .. } => (key, shape),
            other => panic!("a declared field's facet: {other:?}"),
        })
        .collect();
    assert_eq!(
        shapes,
        vec![
            ("due".to_string(), None),
            ("reviewer".to_string(), Some(FieldShape::List)),
            ("status".to_string(), Some(FieldShape::Single)),
        ]
    );

    // Observed field containers and declared vs observed independence.
    assert_eq!(
        describing_store.facets(&observed_only()),
        vec![
            Facet::observed_field("aliases", [ContainerKind::Scalar, ContainerKind::Sequence]),
            Facet::observed_field("meta", [ContainerKind::Map]),
            Facet::observed_field("status", [ContainerKind::Scalar]),
        ]
    );
    let declared_keys: Vec<String> = describing_store
        .facets(&describing().with_facets([FacetKind::DeclaredField]))
        .iter()
        .map(key_of)
        .collect();
    assert_eq!(declared_keys, ["due", "reviewer", "status"]);

    // Naming specific kinds answers those kinds alone in code order.
    for kinds in [
        vec![FacetKind::ObservedField],
        vec![FacetKind::UndeclaredTags, FacetKind::DeclaredField],
        vec![
            FacetKind::Inbox,
            FacetKind::TagPattern,
            FacetKind::Inbox,
            FacetKind::DeclaredTag,
        ],
        vec![FacetKind::PathRule],
        vec![FacetKind::ObservedField, FacetKind::PathRule],
        vec![FacetKind::Inbox, FacetKind::CreationRule],
    ] {
        assert_eq!(
            describing_store.facets(&describing().with_facets(kinds.clone())),
            of_kinds(&kinds),
            "{kinds:?}"
        );
    }
}

/// The empty frontmatter key is observed first; with no schema pinned describe
/// answers observed fields alone.
#[test]
fn the_empty_key_is_observed_first_and_unpinned_answers_observed_only() {
    let scratch = Scratch::new("describe-empty-key");
    let mut store = scratch.open();
    store
        .begin_request()
        .pin_vault_schema(DESCRIBE_SCHEMA.as_bytes(), DESCRIBE_SCHEMA)
        .expect("pinning the fixture's schema");
    let declared = declared();
    let mut written = documents(&declared);
    written.push(
        document("e.md", "hash-e.md", "a body\n")
            .with_frontmatter(Some(map(vec![("", string("x"))])), &declared),
    );
    write_documents(&mut store.begin_request(), &written);
    let describing_store = Describing::reading(scratch, store, declared);
    let observed = describing_store.facets(&observed_only());
    assert_eq!(
        observed.first(),
        Some(&Facet::observed_field("", [ContainerKind::Scalar]))
    );
    assert_eq!(observed.len(), 4);
    assert_eq!(drained(&describing_store, &observed_only(), 1), observed);
    assert_eq!(drained(&describing_store, &describing(), 2).len(), 17);

    let unpinned = Describing::unpinned("describe-unpinned");
    assert_eq!(
        unpinned.facets(&describing()),
        of_kinds(&[FacetKind::ObservedField])
    );
    assert_eq!(
        unpinned.facets(&describing().with_facets([
            FacetKind::DeclaredField,
            FacetKind::UndeclaredTags,
            FacetKind::CreationRule,
            FacetKind::Inbox,
        ])),
        Vec::new()
    );
}

/// The key a facet's cursor names.
fn key_of(facet: &Facet) -> String {
    match facet.cursor_key() {
        CursorKey::Facet { key, .. } => key,
        other => panic!("a facet's cursor key is a facet's: {other:?}"),
    }
}

/// Every facet `params` answers, drained a page of `limit` at a time.
fn drained(describing_store: &Describing, params: &DescribeParams, limit: u32) -> Vec<Facet> {
    let mut facets = Vec::new();
    let mut after: Option<Cursor> = None;
    loop {
        let mut page = params.clone().with_limit(limit);
        if let Some(cursor) = after.take() {
            page = page.with_after(cursor);
        }
        let answered = describing_store.describe(&page);
        assert!(
            answered.facets.len() <= limit as usize,
            "a page held more than its bound"
        );
        facets.extend(answered.facets);
        match answered.next {
            Some(next) => after = Some(next),
            None => return facets,
        }
        assert!(facets.len() < 100, "the drain does not end");
    }
}

/// Paged drains, cross-kind cursor positions, and continuation past the last facet.
#[test]
fn paging_and_cursor_position_across_kinds() {
    let describing_store = Describing::new("describe-drain");
    for params in [
        describing(),
        observed_only(),
        describing().with_facets([FacetKind::ObservedField, FacetKind::DeclaredTag]),
        describing().with_facets([FacetKind::UndeclaredTags, FacetKind::DeclaredField]),
        describing().with_facets([FacetKind::Inbox, FacetKind::CreationRule]),
    ] {
        let whole = describing_store.facets(&params.clone().with_limit(1000));
        for limit in [1, 2, 3] {
            assert_eq!(drained(&describing_store, &params, limit), whole);
        }
    }
    let page = describing_store.describe(&describing().with_limit(4));
    assert_eq!(
        page.next.as_ref().map(Cursor::key),
        Some(&CursorKey::facet(FacetKind::DeclaredField, "reviewer"))
    );

    // Cursor minted under one kind selection continues any other kind selection.
    let minted = describing_store
        .describe(
            &describing()
                .with_facets([FacetKind::DeclaredTag])
                .with_limit(1),
        )
        .next
        .expect("a next page");
    assert_eq!(
        minted.key(),
        &CursorKey::facet(FacetKind::DeclaredTag, "area")
    );
    let every = every_facet();
    let at = every
        .iter()
        .position(|facet| facet == &Facet::declared_tag("area"))
        .expect("the tag is in the fixture");
    assert_eq!(
        describing_store.facets(&describing().with_after(minted.clone())),
        every[at + 1..].to_vec()
    );
    assert_eq!(
        describing_store.facets(
            &describing()
                .with_facets([FacetKind::DeclaredField])
                .with_after(minted.clone())
        ),
        Vec::new()
    );
    assert_eq!(
        describing_store.facets(&observed_only().with_after(minted)),
        of_kinds(&[FacetKind::ObservedField])
    );

    // Cursor at last facet continues to empty page.
    let reading = describing_store.describe(&describing()).snapshot;
    let last = Cursor::new(
        reading,
        CursorKey::facet(FacetKind::UndeclaredTags, TagStance::Report.as_str()),
    );
    for params in [
        describing(),
        describing().with_facets([FacetKind::UndeclaredTags]),
    ] {
        let page = describing_store.describe(&params.with_after(last.clone()));
        assert_eq!(page.facets, Vec::new());
        assert_eq!(page.next, None);
    }
}

/// Wrong-kind cursors, fingerprinted facet cursors, unpinned declarations, and
/// out-of-range limits are refused.
#[test]
fn invalid_cursors_unpinned_declaration_and_zero_limit_are_refused() {
    let describing_store = Describing::new("describe-refused");
    let reading = describing_store.describe(&describing()).snapshot;

    for (key, rows) in [
        (
            CursorKey::document(
                Sort::new(SortKey::path(), Direction::Ascending),
                None,
                "a.md",
            ),
            PagedRows::Document,
        ),
        (
            CursorKey::tally(
                [norn_wire::GroupKey::tag()],
                [norn_wire::GroupEntry::value("draft")],
            ),
            PagedRows::Tally,
        ),
    ] {
        assert_eq!(
            describing_store
                .snapshot()
                .describe(
                    &describing().with_after(Cursor::new(reading.clone(), key)),
                    &describing_store.declared
                )
                .expect_err("the cursor is refused"),
            PageRefusal::CursorNotTaken {
                cursor: rows,
                paged: PagedRows::Facet,
            }
        );
    }
    assert_eq!(
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::Tally,
            paged: PagedRows::Facet,
        }
        .to_string(),
        "the cursor names a position among tallies, and the request pages facets"
    );

    let forged = Cursor::new(
        norn_wire::Snapshot::new(
            reading.epoch.clone(),
            reading.generation,
            Some(DESCRIBE_SCHEMA.to_string()),
            None,
        ),
        CursorKey::facet(FacetKind::UndeclaredTags, TagStance::Report.as_str()),
    );
    assert_eq!(
        describing_store
            .snapshot()
            .describe(&describing().with_after(forged), &describing_store.declared)
            .expect_err("the cursor is refused"),
        PageRefusal::CursorNotTaken {
            cursor: PagedRows::Facet,
            paged: PagedRows::Facet,
        }
    );

    assert_eq!(
        describing_store
            .snapshot()
            .describe(
                &describing(),
                &ContentModel::under("another-schema").declare("status")
            )
            .expect_err("the declaration is not the pinned one"),
        PageRefusal::DeclarationNotPinned {
            declared_under: Some("another-schema".to_string()),
            pinned: Some(DESCRIBE_SCHEMA.to_string()),
        }
    );
    assert!(matches!(
        describing_store
            .snapshot()
            .describe(&describing().with_limit(0), &describing_store.declared),
        Err(PageRefusal::OutOfBound { given: 0, .. })
    ));
}

// ---- the plan bars ----

/// The plan the store reported for one statement, in the harness's shape.
fn plan(emitted: &DescribePlan) -> QueryPlan {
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

/// Every plan `plans` holds for `statement`, in the order the describe ran
/// them.
fn plans_of(plans: &[DescribePlan], statement: DescribeStatement) -> Vec<QueryPlan> {
    plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Describe(statement))
        .map(plan)
        .collect()
}

/// `plan` with every row's detail rewritten by `edit`: a plan a control
/// judges in place of the one SQLite reported.
fn rewritten(plan: &QueryPlan, edit: impl Fn(&str) -> String) -> QueryPlan {
    QueryPlan::new(
        plan.sql(),
        plan.rows()
            .iter()
            .map(|row| PlanRow::new(row.id, row.parent, edit(&row.detail)))
            .collect(),
    )
}

/// Which test bars each statement the builder names. Exhaustive, so a
/// statement added to [`DescribeStatement`] does not compile until its author
/// names the bar.
fn statement_barred_by(statement: DescribeStatement) -> &'static str {
    match statement {
        DescribeStatement::ObservedFields => {
            "an_observed_field_page_walks_the_presence_index_key_by_key"
        }
        DescribeStatement::Folders => "a_folder_page_walks_the_directory_index_folder_by_folder",
    }
}

/// **Every statement the describe builder names carries a bar, and one bar
/// judges each**: the enumeration's slots are each claimed once, and each bar
/// is named by exactly the statements it judges.
#[test]
fn the_describe_bars_cover_every_statement_and_work_readings() {
    let mut slots: Vec<usize> = DescribeStatement::all()
        .into_iter()
        .map(DescribeStatement::slot)
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, (0..DESCRIBE_STATEMENTS).collect::<Vec<usize>>());
    for (slot, statement) in DescribeStatement::all().into_iter().enumerate() {
        assert_eq!(statement.slot(), slot, "{statement:?} claims another slot");
    }
    let bars: std::collections::BTreeSet<&str> = DescribeStatement::all()
        .into_iter()
        .map(statement_barred_by)
        .collect();
    assert_eq!(bars.len(), DESCRIBE_STATEMENTS);

    let work = DescribeWork {
        statements: 1,
        facets_read: 2,
        full_scan_steps: 3,
        sorts: 4,
        vm_steps: 5,
    };
    assert_eq!(
        work.readings().collect::<Vec<_>>(),
        vec![
            ("describe_statements", 1),
            ("describe_facets_read", 2),
            ("describe_full_scan_steps", 3),
            ("describe_sorts", 4),
            ("describe_vm_steps", 5),
        ]
    );
}

/// The container probe's seek of one key's presence rows in one container.
const CONTAINER_SEEK: &str = "(key=? AND container=?)";

/// Judge an observed-field page: every read of `document_fields` a search of
/// the presence index, reading no row behind it — the walk's first and next
/// seeks past a key, `(key>?)`, and one seek per container at the key it
/// reached — with the table never read end to end and nothing sorted.
fn judge_observed(page: &QueryPlan) {
    page.assert_no_full_scan_of("document_fields");
    page.assert_no_temp_btree();
    page.assert_searches_through("document_fields", Access::Index("document_fields_presence"));
    let searches = page.searches_of("document_fields");
    assert!(
        searches.iter().all(|row| row
            .detail
            .contains("COVERING INDEX document_fields_presence")),
        "an observed-field page read a field row: {searches:?}\nemitted SQL: {}",
        page.sql()
    );
    let walked = rows_of(page, "o");
    walked.assert_search_constraint("document_fields", "(key>?)");
    assert_eq!(
        walked.rows().len(),
        2,
        "the walk reaches the presence rows other than by its first and its next seek: {:?}",
        page.rows()
    );
    let probed = rows_of(page, "c");
    probed.assert_search_constraint("document_fields", CONTAINER_SEEK);
    assert_eq!(
        probed.rows().len(),
        3,
        "a key's containers are other than one seek per container: {:?}",
        page.rows()
    );
}

/// **An observed-field page walks the presence index key by key.** Its one
/// statement seeks `document_fields_presence` for the least key after the
/// page's position, then for the least key after each key it reached — so it
/// reads one index entry per distinct key rather than one per document that
/// carries it — and asks, per key it reached, one covering seek of `(key,
/// container)` per container whether any document holds the key there. On a
/// first page and a continuation alike it reads no field row, never reads the
/// table end to end, and sorts nothing. **A declared facet is a read of the
/// pinned declaration**, so a page of declared kinds runs no describe
/// statement at all.
///
/// Controls: a plan whose container probe seeks the key alone fails; one that
/// reads the rows behind the index fails; the presence index dropped, the
/// statement reads something else.
#[test]
fn an_observed_field_page_walks_presence_index_reads_no_payload_and_declared_is_free() {
    let mut describing_store = Describing::new("describe-plan");
    let first = plans_of(
        &describing_store.plans(&observed_only().with_limit(2)),
        DescribeStatement::ObservedFields,
    );
    assert_eq!(first.len(), 1);
    judge_observed(&first[0]);
    let next = describing_store
        .describe(&observed_only().with_limit(1))
        .next
        .expect("a next page");
    let continued = plans_of(
        &describing_store.plans(&describing().with_after(next.clone())),
        DescribeStatement::ObservedFields,
    );
    assert_eq!(continued.len(), 1);
    judge_observed(&continued[0]);

    // Declared-only adds zero statement work; full describe equals observed-only work.
    let steps = |work: DescribeWork| (work.full_scan_steps, work.sorts, work.vm_steps);
    let declared_kinds: Vec<FacetKind> = FacetKind::ALL
        .into_iter()
        .filter(|kind| *kind != FacetKind::ObservedField && *kind != FacetKind::Folder)
        .collect();
    let declared_plans = describing_store.plans(&describing().with_facets(declared_kinds.clone()));
    assert!(
        declared_plans
            .iter()
            .all(|plan| !matches!(plan.statement, ReadStatement::Describe(_)))
    );
    let declared_only = describing_store.describe(&describing().with_facets(declared_kinds));
    assert_eq!(declared_only.facets.len(), 13);
    assert_eq!(steps(declared_only.work), (0, 0, 0));
    let every = describing_store.describe(&describing()).work;
    let observed_work = describing_store.describe(&observed_only()).work;
    assert!(observed_work.vm_steps > 0);
    assert_eq!(steps(every), steps(observed_work));

    // No describe statement reads document payload.
    let mut observed = 0;
    for params in [
        describing(),
        observed_only(),
        observed_only().with_limit(1),
        observed_only().with_limit(2),
        describing().with_after(next),
    ] {
        for emitted in describing_store.plans(&params) {
            if emitted.statement == ReadStatement::Describe(DescribeStatement::ObservedFields) {
                observed += 1;
            }
            reads_of(&emitted.plan).assert_reads_none_of(DOCUMENT_PAYLOAD);
        }
    }
    assert_eq!(observed, 5);

    // Negative controls.
    let key_alone = rewritten(&first[0], |detail| {
        detail.replace(CONTAINER_SEEK, "(key=?)")
    });
    failure_of("a container probe that seeks the key alone", || {
        judge_observed(&key_alone)
    });
    let uncovered = rewritten(&first[0], |detail| {
        detail.replace("COVERING INDEX", "INDEX")
    });
    failure_of("a page that reads the rows behind the index", || {
        judge_observed(&uncovered)
    });
    describing_store.drop_index("document_fields_presence");
    let dropped = plans_of(
        &describing_store.plans(&observed_only().with_limit(2)),
        DescribeStatement::ObservedFields,
    );
    failure_of("document_fields_presence dropped", || {
        judge_observed(&dropped[0])
    });
}

#[test]
fn an_observed_field_pages_work_follows_the_keys_it_pages() {
    let small = Describing::with_bulk(
        "describe-work-small",
        Bulk {
            documents: 30,
            body: 64,
            own_keys: 0,
        },
    );
    let mut large = Describing::with_bulk(
        "describe-work-large",
        Bulk {
            documents: 200,
            body: 2 * 1024,
            own_keys: 50,
        },
    );
    let judge = |small: &Describing, large: &Describing| {
        let page = observed_only().with_limit(2);
        let (small, large) = (small.describe(&page).work, large.describe(&page).work);
        assert_eq!(small, large);
        assert_eq!(large.full_scan_steps, 0);
        assert_eq!(large.sorts, 0);
    };
    judge(&small, &large);
    assert!(
        small.describe(&observed_only().with_limit(3)).work.vm_steps
            > small.describe(&observed_only().with_limit(1)).work.vm_steps
    );

    large.drop_index("document_fields_presence");
    failure_of("document_fields_presence dropped", || judge(&small, &large));
}

// ---- the folder inventory ----

fn folders_only() -> DescribeParams {
    describing().with_facets([FacetKind::Folder])
}

fn folder_names(facets: &[Facet]) -> Vec<String> {
    facets
        .iter()
        .map(|facet| match facet {
            Facet::Folder { path, .. } => path.clone(),
            other => panic!("a folder page held {other:?}"),
        })
        .collect()
}

impl Describing {
    /// A store pinned under the fixture's schema holding a document at each of
    /// `documents` and a name-only vault file at each of `files`.
    fn holding(label: &str, documents: &[&str], files: &[&str]) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(DESCRIBE_SCHEMA.as_bytes(), DESCRIBE_SCHEMA)
            .expect("pinning the fixture's schema");
        let declared = declared();
        let written: Vec<_> = documents
            .iter()
            .map(|at| {
                document(at, &format!("hash-{at}"), "a body\n").with_frontmatter(None, &declared)
            })
            .collect();
        write_documents(&mut store.begin_request(), &written);
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                files
                    .iter()
                    .map(|at| Change::FileBirth { path: path(at) })
                    .collect::<Vec<_>>(),
                &[],
                &declared,
            )
            .expect("admitting vault files");
        Self::reading(scratch, store, declared)
    }

    /// Every folder, read `size` at a time until no page continues.
    fn folders_paged(&self, size: u32) -> Vec<String> {
        let mut seen = Vec::new();
        let mut params = folders_only().with_limit(size);
        loop {
            let page = self.describe(&params);
            assert!(page.facets.len() <= size as usize);
            seen.extend(folder_names(&page.facets));
            match page.next {
                Some(next) => params = params.with_after(next),
                None => return seen,
            }
        }
    }
}

/// The folders the fixture's notes stand directly in, in byte order: `.` is
/// the root, `a-b` precedes `a/b/c` because `-` sorts before `/`, and `d`,
/// `d/e` and `a/b` are no folders because their notes stand only beneath
/// them.
const FOLDERS: [&str; 6] = [".", "a", "a-b", "a/b/c", "d/e/f", "z"];

fn folder_fixture(label: &str) -> Describing {
    Describing::holding(
        label,
        &[
            "root.md",
            "a/x.md",
            "a/y.md",
            "a-b/z.md",
            "a/b/c/deep.md",
            "d/e/f/g.md",
            "d/e/f/h.md",
            "z/last.md",
        ],
        // Attachment-only folders: media holds a picture, and `a/b` a file
        // beside its descendants' notes.
        &["media/pic.png", "a/b/chart.png"],
    )
}

/// **A folder is observed from the documents that stand directly in it**: the
/// root as `.`, each folder once however many notes it holds, in byte order,
/// and none for a folder that holds only attachments, notes only beneath it,
/// or nothing.
#[test]
fn folders_are_the_directories_that_directly_hold_notes() {
    let folders = folder_fixture("describe-folders");
    let answered = folders.describe(&folders_only());
    assert_eq!(folder_names(&answered.facets), FOLDERS);
    assert_eq!(answered.next, None);
    assert_eq!(
        answered.facets[3].cursor_key(),
        CursorKey::facet(FacetKind::Folder, "a/b/c")
    );
}

/// **The folder inventory is opt-in**: a request naming no kind, and one
/// naming every other kind, answer no folder.
#[test]
fn an_ordinary_describe_reports_no_folder() {
    let folders = folder_fixture("describe-folders-optin");
    for params in [
        describing(),
        describing().with_facets([FacetKind::ObservedField]),
    ] {
        let answered = folders.describe(&params);
        assert!(
            answered
                .facets
                .iter()
                .all(|facet| facet.kind() != FacetKind::Folder),
            "{params:?}"
        );
    }
    let ordinary = folders.describe(&describing());
    assert_eq!(ordinary.work.statements, 1, "one observed-field statement");
    // Naming it with another kind answers both, in code order.
    let both =
        folders.facets(&describing().with_facets([FacetKind::Folder, FacetKind::ObservedField]));
    assert!(
        both.iter()
            .position(|facet| facet.kind() == FacetKind::Folder)
            .unwrap()
            < both
                .iter()
                .position(|facet| facet.kind() == FacetKind::ObservedField)
                .unwrap_or(usize::MAX)
    );
}

/// **Pages concatenate to the whole inventory at every size**, including a
/// size the folders divide into exactly, one past them, and a continuation
/// from the last folder, which is an empty final page.
#[test]
fn folder_pages_concatenate_to_the_inventory_at_every_page_size() {
    let folders = folder_fixture("describe-folders-paging");
    for size in 1..=(FOLDERS.len() as u32 + 1) {
        assert_eq!(folders.folders_paged(size), FOLDERS, "page size {size}");
    }
    // An exact multiple names no next page past the last folder.
    let exact = folders.describe(&folders_only().with_limit(FOLDERS.len() as u32));
    assert_eq!(exact.next, None);
    // A cursor at the last folder continues into an empty page.
    let last = Cursor::new(
        folders.describe(&folders_only()).snapshot,
        CursorKey::facet(FacetKind::Folder, "z"),
    );
    let past = folders.describe(&folders_only().with_limit(2).with_after(last));
    assert_eq!(past.facets, Vec::new());
    assert_eq!(past.next, None);
}

/// **Deleting a folder's last note drops it, and a note elsewhere in the folder
/// keeps it**; a note written into a new folder adds it.
#[test]
fn the_last_note_leaving_a_folder_removes_it() {
    let mut folders = folder_fixture("describe-folders-last");
    record_death(
        &mut folders.store.begin_request(),
        &path("z/last.md"),
        Provenance::WatcherRemoval,
    );
    record_death(
        &mut folders.store.begin_request(),
        &path("d/e/f/g.md"),
        Provenance::WatcherRemoval,
    );
    assert_eq!(
        folders.folders_paged(100),
        [".", "a", "a-b", "a/b/c", "d/e/f"]
    );
    record_death(
        &mut folders.store.begin_request(),
        &path("d/e/f/h.md"),
        Provenance::WatcherRemoval,
    );
    let declared = declared();
    write_documents(
        &mut folders.store.begin_request(),
        &[document("n/new.md", "hash-new", "a body\n").with_frontmatter(None, &declared)],
    );
    assert_eq!(folders.folders_paged(100), [".", "a", "a-b", "a/b/c", "n"]);
}

/// Judge a folder page: the documents table read only through the directory
/// index, by `directory>?` seeks, never end to end and nothing sorted.
fn judge_folders(page: &QueryPlan) {
    page.assert_no_full_scan_of("documents");
    page.assert_no_temp_btree();
    page.assert_searches_through("documents", Access::Index("documents_directory"));
    rows_of(page, "d").assert_search_constraint("documents", "(directory>?)");
}

/// **A folder page walks the directory index folder by folder**, and what it
/// costs follows the folders it pages, not the notes in them.
///
/// Controls: a plan seeking by equality fails; the index dropped fails.
#[test]
fn a_folder_page_walks_the_directory_index_folder_by_folder() {
    let mut folders = folder_fixture("describe-folders-plan");
    let first = plans_of(
        &folders.plans(&folders_only().with_limit(2)),
        DescribeStatement::Folders,
    );
    assert_eq!(first.len(), 1);
    judge_folders(&first[0]);
    for emitted in folders.plans(&folders_only()) {
        reads_of(&emitted.plan).assert_reads_none_of(DOCUMENT_PAYLOAD);
    }
    let by_equality = rewritten(&first[0], |detail| {
        detail.replace("(directory>?)", "(directory=?)")
    });
    failure_of("a walk that seeks one directory and stops", || {
        judge_folders(&by_equality)
    });
    folders.drop_index("documents_directory");
    let dropped = plans_of(
        &folders.plans(&folders_only().with_limit(2)),
        DescribeStatement::Folders,
    );
    failure_of("documents_directory dropped", || judge_folders(&dropped[0]));
}

/// **A folder page's work is the same over a store with many notes in each
/// folder as over one with a note in each**, and a larger page reads more.
#[test]
fn a_folder_pages_work_follows_the_folders_it_pages() {
    let sparse: Vec<String> = (0..20).map(|at| format!("f{at:02}/n.md")).collect();
    let dense: Vec<String> = (0..20)
        .flat_map(|at| (0..40).map(move |note| format!("f{at:02}/n{note:03}.md")))
        .collect();
    fn paths(all: &[String]) -> Vec<&str> {
        all.iter().map(String::as_str).collect()
    }
    let small = Describing::holding("describe-folders-sparse", &paths(&sparse), &[]);
    let large = Describing::holding("describe-folders-dense", &paths(&dense), &[]);
    for size in [1, 5, 10] {
        let page = folders_only().with_limit(size);
        let (small, large) = (small.describe(&page).work, large.describe(&page).work);
        assert_eq!(small, large, "page size {size}");
        assert_eq!(large.full_scan_steps, 0);
        assert_eq!(large.sorts, 0);
    }
    assert!(
        large.describe(&folders_only().with_limit(10)).work.vm_steps
            > large.describe(&folders_only().with_limit(2)).work.vm_steps
    );
}

/// Measurement, not a bar: the warm cost of a folder page of 100 over stores
/// holding the same folders with few and with many notes each, and over more
/// folders. Run with
/// `cargo test --release -p norn-store --test store folder_page_timing -- --ignored --nocapture`.
#[test]
#[ignore = "measurement: prints warm timings and logical work of a folder page"]
#[allow(
    clippy::disallowed_macros,
    reason = "a measurement report is the output of this case"
)]
fn folder_page_timing_report() {
    for (folders, per_folder) in [(200_usize, 5_usize), (200, 250), (2_000, 25)] {
        let scratch = Scratch::new(&format!("describe-folders-timing-{folders}-{per_folder}"));
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(DESCRIBE_SCHEMA.as_bytes(), DESCRIBE_SCHEMA)
            .expect("pinning the fixture's schema");
        let declared = declared();
        for chunk in 0..folders.div_ceil(50) {
            let written: Vec<_> = (chunk * 50..((chunk + 1) * 50).min(folders))
                .flat_map(|folder| {
                    let declared = &declared;
                    (0..per_folder).map(move |note| {
                        let at = format!("f{folder:05}/n{note:04}.md");
                        document(&at, &format!("hash-{at}"), "a body\n")
                            .with_frontmatter(None, declared)
                    })
                })
                .collect();
            write_documents(&mut store.begin_request(), &written);
        }
        let describing_store = Describing::reading(scratch, store, declared);
        let params = folders_only().with_limit(100);
        let first = describing_store.describe(&params);
        assert_eq!(first.facets.len(), 100);
        let runs = 300;
        let started = std::time::Instant::now();
        for _ in 0..runs {
            let _ = describing_store.describe(&params);
        }
        let per_page = started.elapsed() / runs;
        println!(
            "folders={folders} notes/folder={per_folder} documents={}: page of 100 in {per_page:?}; \
             statements={} facets_read={} vm_steps={} full_scan_steps={} sorts={}",
            folders * per_folder,
            first.work.statements,
            first.work.facets_read,
            first.work.vm_steps,
            first.work.full_scan_steps,
            first.work.sorts,
        );
    }
}
