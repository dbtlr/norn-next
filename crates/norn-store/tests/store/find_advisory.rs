//! The advisory a read answers beside its rows: a comparison that decided the
//! answer's order, grouping or membership compared a date stating an offset
//! against one stating none. A find carries the most cases; a count, a
//! validate and a search raise it through the same machinery, and each is
//! held to raising it over a mixed vault and not over a uniform one.
//!
//! Every case derives its documents under a declaration whose `due` key carries
//! a dated order, written in the two spellings the order parts: `2026-03-04Z`
//! states an offset and `2026-03-04` states none, and the two are one place in
//! the order. The advisory speaks for every value the key holds in the
//! snapshot, not for the page, so the cases hold it raised where every row the
//! page carries writes one spelling.

use std::sync::Arc;

use crate::common::{Scratch, dated_order, document, write_documents};
use crate::find::{failure_of, map, plan_of, request, string};
use norn_store::{
    ContentModel, Counted, FieldDeclaration, FindPlan, FindStatement, Found, FrontmatterValue,
    LexicalQuery, ReadStatement, Searched, Snapshot, SnapshotReader, Store, TypedOrder, Validated,
    induced_failure,
};
use norn_testkit::explain::Access;
use norn_wire::{
    AnswerAdvisory, ComparedBy, CountParams, Direction, FindParams, GroupKey, Predicate, Sort,
    SortKey, ValidateParams, VaultAddress, VaultName,
};

/// The statements the offset-spelling bar judges.
pub(crate) const OFFSET_PROBES: [FindStatement; 1] = [FindStatement::OffsetSpellings];

const SCHEMA: &str = "advisory-schema";

/// An order reading a value as an integer, which spells no offset.
fn integer_order() -> TypedOrder {
    TypedOrder::new(|raw| raw.parse::<i64>().ok().map(|n| format!("{n:020}")))
}

/// `due` dated, `count` an integer, `note` declared as text.
fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare_field("due", FieldDeclaration::date(dated_order()))
        .declare_field("count", FieldDeclaration::number(integer_order()))
        .declare("note")
}

/// The same keys with `due` declared as text: the same bytes, no dated order.
fn declared_as_text() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare("due")
        .declare_field("count", FieldDeclaration::number(integer_order()))
        .declare("note")
}

/// A store holding one document per `(path, due)`, each also carrying a
/// `count` and a `note` whose text is a stated date, derived under `declared`.
struct Vault {
    _scratch: Scratch,
    store: Store,
    reader: Arc<SnapshotReader>,
}

impl Vault {
    fn new(label: &str, dues: &[(&str, &str)], declared: &ContentModel) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open();
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the schema");
        let documents: Vec<_> = dues
            .iter()
            .enumerate()
            .map(|(at, (path, due))| {
                document(path, &format!("hash-{at}"), "a body\n").with_frontmatter(
                    Some(map(vec![
                        ("due", string(due)),
                        ("count", FrontmatterValue::Int(at as i64)),
                        ("note", string("2026-03-04Z")),
                    ])),
                    declared,
                )
            })
            .collect();
        write_documents(&mut store.begin_request(), &documents);
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        Vault {
            _scratch: scratch,
            store,
            reader,
        }
    }

    /// Stated dates, one unstated date, and a value that is no date.
    fn mixed(label: &str, declared: &ContentModel) -> Self {
        Self::new(
            label,
            &[
                ("notes/a.md", "2026-03-04Z"),
                ("notes/b.md", "2026-03-05"),
                ("notes/c.md", "2026-03-06Z"),
                ("notes/d.md", "soon"),
            ],
            declared,
        )
    }

    /// Stated dates alone, and a value that is no date.
    fn stated(label: &str) -> Self {
        Self::new(
            label,
            &[
                ("notes/a.md", "2026-03-04Z"),
                ("notes/b.md", "2026-03-05Z"),
                ("notes/c.md", "2026-03-06Z"),
                ("notes/d.md", "soon"),
            ],
            &declared(),
        )
    }

    /// Unstated dates alone, and a value that is no date.
    fn unstated(label: &str) -> Self {
        Self::new(
            label,
            &[
                ("notes/a.md", "2026-03-04"),
                ("notes/b.md", "2026-03-05"),
                ("notes/c.md", "2026-03-06"),
                ("notes/d.md", "soon"),
            ],
            &declared(),
        )
    }

    fn snapshot(&self) -> Snapshot {
        self.reader
            .try_take()
            .expect("an idle reader")
            .establish()
            .expect("a snapshot")
    }

    fn find_under(&self, params: &FindParams, declared: &ContentModel) -> Found {
        self.snapshot()
            .find(params, declared)
            .unwrap_or_else(|refusal| panic!("a find of {params:?}: {refusal}"))
    }

    fn find(&self, params: &FindParams) -> Found {
        self.find_under(params, &declared())
    }

    fn count(&self, params: &CountParams) -> Counted {
        self.snapshot()
            .count(params, &declared())
            .unwrap_or_else(|refusal| panic!("a count of {params:?}: {refusal}"))
    }

    fn validate(&self, params: &ValidateParams) -> Validated {
        self.snapshot()
            .validate(params, &declared())
            .unwrap_or_else(|refusal| panic!("a validate of {params:?}: {refusal}"))
    }

    fn search(&self, query: &LexicalQuery) -> Searched {
        self.snapshot()
            .search(query, &declared())
            .unwrap_or_else(|refusal| panic!("a search of {query:?}: {refusal}"))
    }

    fn plans(&self, params: &FindParams) -> Vec<FindPlan> {
        self.snapshot()
            .find_plans(params, &declared())
            .expect("the plans of a request")
    }
}

fn address() -> VaultAddress {
    VaultAddress::name(VaultName::new("notes").expect("a vault name"))
}

fn by_due(direction: Direction) -> FindParams {
    request().with_sort(Sort::new(SortKey::field("due"), direction))
}

fn paths(found: &Found) -> Vec<&str> {
    found.rows.iter().map(|row| row.path.as_str()).collect()
}

fn sort_advised() -> Vec<AnswerAdvisory> {
    vec![AnswerAdvisory::mixed_offset("due", ComparedBy::Sort)]
}

fn predicate_advised() -> Vec<AnswerAdvisory> {
    vec![AnswerAdvisory::mixed_offset("due", ComparedBy::Predicate)]
}

fn group_advised() -> Vec<AnswerAdvisory> {
    vec![AnswerAdvisory::mixed_offset("due", ComparedBy::Group)]
}

/// A stated bound over `due`, which compares across spellings in the mixed
/// vault and against one spelling in the stated one.
fn stated_bound() -> Predicate {
    Predicate::after("due", "2026-03-05Z")
}

/// **Date orders and predicates comparing across spellings are advised, once
/// per key and place (sort before predicates), whatever the page holds; uniform
/// comparisons are not advised.**
#[test]
fn find_sort_and_predicate_advisories_cover_mixed_uniform_and_deduplicated_places() {
    let mixed = Vault::mixed("advisory-find-mixed", &declared());
    let stated = Vault::stated("advisory-find-stated");
    let unstated = Vault::unstated("advisory-find-unstated");

    // Date order over both spellings, both directions, paged and continued.
    for direction in [Direction::Ascending, Direction::Descending] {
        let found = mixed.find(&by_due(direction));
        assert_eq!(found.advisories, sort_advised(), "{direction:?}");
        assert!(found.unsatisfied.is_empty(), "{:?}", found.unsatisfied);
        assert_eq!(
            stated.find(&by_due(direction)).advisories,
            [],
            "one spelling was advised {direction:?}"
        );
    }

    let first = mixed.find(&by_due(Direction::Descending).with_limit(1));
    assert_eq!(
        paths(&first),
        ["notes/c.md"],
        "the page holds a stated date alone"
    );
    assert_eq!(first.advisories, sort_advised());
    let next = first.next.expect("a next page");
    let continued = mixed.find(&by_due(Direction::Descending).with_limit(1).with_after(next));
    assert_eq!(continued.advisories, sort_advised());

    // Predicates comparing across spellings on mixed, stated, and unstated vaults.
    let after = mixed.find(&request().with_predicates([Predicate::after("due", "2026-03-05Z")]));
    assert_eq!(paths(&after), ["notes/c.md"]);
    assert_eq!(after.advisories, predicate_advised());
    for part in [
        Predicate::before("due", "2026-03-05Z"),
        Predicate::after("due", "2026-03-04"),
        Predicate::equal_to("due", "2026-03-05Z"),
        Predicate::not_equal_to("due", "2026-03-04Z"),
        Predicate::in_any("due", ["2026-03-04Z".to_string()]),
    ] {
        assert_eq!(
            mixed
                .find(&request().with_predicates([part.clone()]))
                .advisories,
            predicate_advised(),
            "{part:?}"
        );
    }

    for part in [
        Predicate::after("due", "2026-03-04Z"),
        Predicate::equal_to("due", "2026-03-05Z"),
        Predicate::in_any(
            "due",
            ["2026-03-04Z".to_string(), "2026-03-06Z".to_string()],
        ),
    ] {
        assert_eq!(
            stated
                .find(&request().with_predicates([part.clone()]))
                .advisories,
            [],
            "{part:?} compared one spelling and was advised"
        );
    }
    for part in [
        Predicate::after("due", "2026-03-04"),
        Predicate::in_any("due", ["2026-03-04Z".to_string(), "2026-03-06".to_string()]),
    ] {
        assert_eq!(
            stated
                .find(&request().with_predicates([part.clone()]))
                .advisories,
            predicate_advised(),
            "{part:?} compared an unstated value against stated dates"
        );
    }

    for part in [
        Predicate::after("due", "2026-03-04"),
        Predicate::equal_to("due", "2026-03-05"),
        Predicate::in_any("due", ["2026-03-04".to_string(), "2026-03-06".to_string()]),
    ] {
        assert_eq!(
            unstated
                .find(&request().with_predicates([part.clone()]))
                .advisories,
            [],
            "{part:?} compared one spelling and was advised"
        );
    }
    for part in [
        Predicate::after("due", "2026-03-04Z"),
        Predicate::equal_to("due", "2026-03-05Z"),
        Predicate::in_any("due", ["2026-03-06Z".to_string()]),
    ] {
        assert_eq!(
            unstated
                .find(&request().with_predicates([part.clone()]))
                .advisories,
            predicate_advised(),
            "{part:?} compared a stated value against unstated dates"
        );
    }

    // Once per key and place, the order before the predicates.
    let combined = mixed.find(&by_due(Direction::Ascending).with_predicates([
        Predicate::after("due", "2026-03-01Z"),
        Predicate::before("due", "2026-03-09Z"),
    ]));
    assert_eq!(
        combined.advisories,
        [
            AnswerAdvisory::mixed_offset("due", ComparedBy::Sort),
            AnswerAdvisory::mixed_offset("due", ComparedBy::Predicate),
        ]
    );
}

/// **A key without a dated order is never advised, and the advisory costs one
/// probe per dated key a request actually compares.**
#[test]
fn undated_keys_are_never_advised_and_cost_no_offset_probe() {
    let vault = Vault::mixed("advisory-undated-and-cost", &declared());
    for params in [
        request().with_sort(Sort::new(SortKey::field("count"), Direction::Ascending)),
        request().with_predicates([Predicate::after("count", "1")]),
        request().with_sort(Sort::new(SortKey::field("note"), Direction::Ascending)),
        request().with_predicates([Predicate::after("note", "2026-03-04")]),
    ] {
        assert_eq!(vault.find(&params).advisories, [], "{params:?}");
    }

    let probes = |params: &FindParams| {
        vault
            .plans(params)
            .iter()
            .filter(|plan| plan.statement == ReadStatement::Find(FindStatement::OffsetSpellings))
            .count()
    };
    assert_eq!(
        probes(&by_due(Direction::Ascending).with_predicates([
            Predicate::after("due", "2026-03-01Z"),
            Predicate::equal_to("due", "2026-03-05"),
        ])),
        1
    );
    assert_eq!(
        probes(&request().with_sort(Sort::new(SortKey::field("count"), Direction::Ascending))),
        0
    );
    let nothing = by_due(Direction::Ascending).with_predicates([Predicate::path("../escape")]);
    assert_eq!(probes(&nothing), 0);
    let found = vault.find(&nothing);
    assert!(found.rows.is_empty() && !found.unsatisfied.is_empty());
    assert_eq!(found.advisories, []);

    let as_text = Vault::mixed("advisory-as-text", &declared_as_text());
    for params in [
        by_due(Direction::Ascending),
        request().with_predicates([Predicate::after("due", "2026-03-05Z")]),
    ] {
        assert_eq!(
            as_text.find_under(&params, &declared_as_text()).advisories,
            [],
            "{params:?}"
        );
    }
}

/// **Whether a date key holds each spelling is two seeks of the offset
/// index**, one at each spelling, and never a read of the table.
///
/// Control: `document_fields_offset` dropped, neither is a seek of it.
#[test]
fn a_date_keys_offset_spellings_are_two_seeks_of_the_offset_index() {
    let vault = Vault::mixed("advisory-plan", &declared());
    let params = by_due(Direction::Ascending);
    let judge = |plans: &[FindPlan]| {
        let probe = plan_of(plans, FindStatement::OffsetSpellings);
        probe.assert_no_full_scan();
        probe.assert_searches_through("document_fields", Access::Index("document_fields_offset"));
        probe.assert_search_constraint("document_fields", "(key=? AND offset_stated=?)");
        assert_eq!(
            probe.searches_of("document_fields").len(),
            2,
            "the probe reaches the offset rows other than by one seek per spelling: {:?}",
            probe.rows()
        );
    };
    judge(&vault.plans(&params));

    let mut vault = vault;
    induced_failure::execute_out_of_band(&mut vault.store, "DROP INDEX document_fields_offset")
        .expect("dropping the offset index");
    let plans = vault.plans(&params);
    failure_of("document_fields_offset dropped", || judge(&plans));
}

/// **Count, validate and search raise the advisory over a mixed vault and not
/// over a uniform one.**
#[test]
fn count_validate_and_search_raise_the_advisory_on_mixed_vaults_and_not_uniform_ones() {
    let mixed = Vault::mixed("advisory-other-verbs-mixed", &declared());
    let uniform = Vault::stated("advisory-other-verbs-uniform");

    // Count: grouping, predicate, both (group before predicate), undated group, uniform.
    let by_due = CountParams::new(address()).with_by([GroupKey::field("due")]);
    assert_eq!(mixed.count(&by_due).advisories, group_advised());
    assert_eq!(
        mixed
            .count(&CountParams::new(address()).with_predicates([stated_bound()]))
            .advisories,
        predicate_advised()
    );
    let both = mixed.count(&by_due.clone().with_predicates([stated_bound()]));
    assert_eq!(
        both.advisories,
        [
            AnswerAdvisory::mixed_offset("due", ComparedBy::Group),
            AnswerAdvisory::mixed_offset("due", ComparedBy::Predicate),
        ]
    );
    assert!(both.unsatisfied.is_empty(), "{:?}", both.unsatisfied);
    assert_eq!(
        mixed
            .count(&CountParams::new(address()).with_by([GroupKey::field("count")]))
            .advisories,
        []
    );
    assert_eq!(
        uniform
            .count(&by_due.with_predicates([stated_bound()]))
            .advisories,
        []
    );

    // Validate: page, summarized, and uniform.
    let validate = ValidateParams::new(address()).with_predicates([stated_bound()]);
    assert_eq!(mixed.validate(&validate).advisories, predicate_advised());
    assert_eq!(
        mixed.validate(&validate.clone().summarized()).advisories,
        predicate_advised()
    );
    assert_eq!(uniform.validate(&validate).advisories, []);

    // Search: matching query, wordless query, and uniform.
    let query = LexicalQuery::new("body").with_predicates([stated_bound()]);
    let searched = mixed.search(&query);
    assert_eq!(searched.advisories, predicate_advised());
    assert!(!searched.hits.is_empty(), "the query matches every body");
    assert_eq!(
        mixed
            .search(&LexicalQuery::new("  ").with_predicates([stated_bound()]))
            .advisories,
        []
    );
    assert_eq!(uniform.search(&query).advisories, []);

    // A valid full-text predicate that matches zero documents short-circuits
    // execution but still preserves mixed-offset advisories (unlike an
    // unapplicable or wordless query).
    let zero_hit_find = mixed.find(
        &FindParams::new(address())
            .with_sort(Sort::new(SortKey::field("due"), Direction::Ascending))
            .with_predicates([Predicate::matches("nonexistenttermxyz"), stated_bound()]),
    );
    assert!(zero_hit_find.rows.is_empty());
    assert!(zero_hit_find.unsatisfied.is_empty());
    assert_eq!(
        zero_hit_find.advisories,
        [
            AnswerAdvisory::mixed_offset("due", ComparedBy::Sort),
            AnswerAdvisory::mixed_offset("due", ComparedBy::Predicate),
        ]
    );
    let zero_hit_count = mixed.count(
        &CountParams::new(address())
            .with_by([GroupKey::field("due")])
            .with_predicates([Predicate::matches("nonexistenttermxyz")]),
    );
    assert!(zero_hit_count.tallies.is_empty());
    assert_eq!(zero_hit_count.advisories, group_advised());
    let zero_hit_search =
        mixed.search(&LexicalQuery::new("nonexistenttermxyz").with_predicates([stated_bound()]));
    assert!(zero_hit_search.hits.is_empty());
    assert_eq!(zero_hit_search.advisories, predicate_advised());
}
