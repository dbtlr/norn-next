//! The field pillar: what a document's frontmatter derives, how it is written
//! and replaced, and what a schema pin does to its typed half.
//!
//! Each case writes through the store's own increment and reads back through
//! [`norn_store::Request::stored_facts`], so what is asserted is the rows at
//! rest rather than the value the derivation handed over.

use crate::common::{
    Scratch, dated_order, document, path, pinned_declaration, record_death, write_document,
};
use norn_store::{
    Change, ContentModel, DocumentFacts, FieldContainer, FieldDeclaration, FieldRow, FieldRows,
    FieldValueType, FrontmatterValue, IncrementProvenance, LinkKey, OffsetSpelling, Provenance,
    StoreError, TypedOrder, induced_failure,
};

/// A presence row at `at`, as the rows are compared.
fn presence(at: &str, key: &str, container: FieldContainer) -> FieldRow {
    FieldRow::Presence {
        key: key.to_string(),
        container,
        path: at.to_string(),
    }
}

/// A value row at `at` carrying no typed value, marked least under the raw
/// order where `least` says so.
fn raw(
    at: &str,
    key: &str,
    ordinal: u32,
    text: Option<&str>,
    least: bool,
    value_type: FieldValueType,
) -> FieldRow {
    FieldRow::Value {
        key: key.to_string(),
        ordinal,
        raw: text.map(str::to_string),
        value_type,
        typed: None,
        offset: None,
        least_raw: least,
        least_typed: false,
        folded: None,
        path: at.to_string(),
    }
}

/// `row` holding `fold` as the tag its value names under the tag fold.
fn folded(row: FieldRow, fold: &str) -> FieldRow {
    match row {
        FieldRow::Value {
            key,
            ordinal,
            raw,
            value_type,
            typed,
            offset,
            least_raw,
            least_typed,
            path,
            ..
        } => FieldRow::Value {
            key,
            ordinal,
            raw,
            value_type,
            typed,
            offset,
            least_raw,
            least_typed,
            folded: Some(fold.to_string()),
            path,
        },
        presence => presence,
    }
}

/// Tag keys (carrier and declared) and link keys derive their folded keys;
/// nulls and non-matching text derive none.
#[test]
fn tag_and_link_keys_derive_folded_keys() {
    let value = map(vec![
        (
            "tags",
            FrontmatterValue::Sequence(vec![
                string("#Work"),
                string("Über"),
                FrontmatterValue::Int(2024),
                FrontmatterValue::Null,
            ]),
        ),
        ("labels", string("#Play")),
        ("title", string("Work")),
    ]);
    let at = "docs/tagged.md";
    let folds =
        |val: &FrontmatterValue, declared: &ContentModel| -> Vec<(String, Option<String>)> {
            FieldRows::derive(&path(at), Some(val), declared)
                .rows()
                .iter()
                .filter_map(|row| match row {
                    FieldRow::Value { key, folded, .. } => Some((key.clone(), folded.clone())),
                    FieldRow::Presence { .. } => None,
                })
                .collect()
        };
    let carrier = vec![
        ("tags".to_string(), Some("work".to_string())),
        ("tags".to_string(), Some("über".to_string())),
        ("tags".to_string(), Some("2024".to_string())),
        ("tags".to_string(), None),
    ];
    let undeclared: Vec<(String, Option<String>)> = [("labels".to_string(), None)]
        .into_iter()
        .chain(carrier.clone())
        .chain([("title".to_string(), None)])
        .collect();
    assert_eq!(folds(&value, &ContentModel::none()), undeclared);
    assert_eq!(
        folds(&value, &ContentModel::under("schema").declare("tags")),
        undeclared
    );
    let declared_tags: Vec<(String, Option<String>)> =
        [("labels".to_string(), Some("play".to_string()))]
            .into_iter()
            .chain(carrier)
            .chain([("title".to_string(), None)])
            .collect();
    assert_eq!(
        folds(
            &value,
            &ContentModel::under("schema")
                .declare_field("labels", norn_store::FieldDeclaration::tags())
        ),
        declared_tags
    );

    let linked = map(vec![
        (
            "related",
            FrontmatterValue::Sequence(vec![
                string("[[a|Alias]]"),
                string("[[a#H]]"),
                string("plain"),
                FrontmatterValue::Null,
            ]),
        ),
        ("tags", string("#Work")),
        ("title", string("[[a]]")),
    ]);
    let declared_link =
        ContentModel::under("schema").declare_field("related", FieldDeclaration::link(link_key()));
    assert_eq!(
        folds(&linked, &declared_link),
        [
            ("related".to_string(), Some("[[a]]".to_string())),
            ("related".to_string(), Some("[[a#H]]".to_string())),
            ("related".to_string(), None),
            ("related".to_string(), None),
            ("tags".to_string(), Some("work".to_string())),
            ("title".to_string(), None),
        ]
    );
}

fn link_key() -> LinkKey {
    LinkKey::new(|raw| {
        let inner = raw.strip_prefix("[[")?.strip_suffix("]]")?;
        Some(format!("[[{}]]", inner.split('|').next()?))
    })
}

fn string(text: &str) -> FrontmatterValue {
    FrontmatterValue::String(text.to_string())
}

fn map(entries: Vec<(&str, FrontmatterValue)>) -> FrontmatterValue {
    FrontmatterValue::Map(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

/// An order that reads a raw value as an integer and sorts by it, which is
/// enough of a typed order to part from the raw one: `"10"` stands before
/// `"9"` as text and after it as a number.
fn integer_order() -> TypedOrder {
    TypedOrder::new(|raw| {
        raw.parse::<i64>()
            .ok()
            .map(|number| format!("{:020}", i128::from(number) - i128::from(i64::MIN)))
    })
}

/// One document at `at` whose frontmatter is `value`, its rows derived under
/// `declared`.
fn fielded(
    at: &str,
    hash: &str,
    value: FrontmatterValue,
    declared: &ContentModel,
) -> DocumentFacts {
    document(at, hash, "a body\n").with_frontmatter(Some(value), declared)
}

fn stored_fields(request: &mut norn_store::Request<'_>, at: &str) -> FieldRows {
    request
        .stored_facts(&path(at))
        .expect("reading a document")
        .expect("a document")
        .fields
}

/// **Every key carries a presence row, and every element a value row.** The
/// container a key's value sits in is recorded on its presence row, so an empty
/// sequence and an empty map are present and told apart; a scalar, and each
/// element of a sequence in element order, is one value row carrying its type
/// and its canonical scalar text unquoted. A top-level map yields no value
/// rows. A nested container, a null and a float JSON cannot spell have no raw
/// text, and match no value; such a float is typed as the null it reads as. A
/// repeated key keeps its last value.
#[test]
fn a_documents_rows_are_a_presence_row_per_key_and_a_value_row_per_element() {
    let value = map(vec![
        ("title", string("first")),
        ("count", FrontmatterValue::Int(42)),
        ("ratio", FrontmatterValue::Float(1.0)),
        ("draft", FrontmatterValue::Bool(false)),
        ("empty", FrontmatterValue::Null),
        ("infinite", FrontmatterValue::Float(f64::INFINITY)),
        (
            "tags",
            FrontmatterValue::Sequence(vec![
                string("b"),
                FrontmatterValue::Sequence(vec![string("nested")]),
                string("a"),
                map(vec![("inner", string("x"))]),
                FrontmatterValue::Null,
            ]),
        ),
        ("none", FrontmatterValue::Sequence(Vec::new())),
        ("nothing", FrontmatterValue::Map(Vec::new())),
        ("author", map(vec![("name", string("Ada"))])),
        ("title", string("second")),
    ]);
    let at = "docs/shape.md";
    let expected = vec![
        presence(at, "author", FieldContainer::Map),
        presence(at, "count", FieldContainer::Scalar),
        raw(at, "count", 1, Some("42"), true, FieldValueType::Integer),
        presence(at, "draft", FieldContainer::Scalar),
        raw(at, "draft", 1, Some("false"), true, FieldValueType::Boolean),
        presence(at, "empty", FieldContainer::Scalar),
        raw(at, "empty", 1, None, false, FieldValueType::Null),
        presence(at, "infinite", FieldContainer::Scalar),
        raw(at, "infinite", 1, None, false, FieldValueType::Null),
        presence(at, "none", FieldContainer::Sequence),
        presence(at, "nothing", FieldContainer::Map),
        presence(at, "ratio", FieldContainer::Scalar),
        raw(at, "ratio", 1, Some("1.0"), true, FieldValueType::Real),
        presence(at, "tags", FieldContainer::Sequence),
        folded(
            raw(at, "tags", 1, Some("b"), false, FieldValueType::String),
            "b",
        ),
        raw(at, "tags", 2, None, false, FieldValueType::Sequence),
        folded(
            raw(at, "tags", 3, Some("a"), true, FieldValueType::String),
            "a",
        ),
        raw(at, "tags", 4, None, false, FieldValueType::Map),
        raw(at, "tags", 5, None, false, FieldValueType::Null),
        presence(at, "title", FieldContainer::Scalar),
        raw(at, "title", 1, Some("second"), true, FieldValueType::String),
    ];
    let derived = FieldRows::derive(&path(at), Some(&value), &ContentModel::none());
    assert_eq!(derived.rows(), expected.as_slice());

    let scratch = Scratch::new("field-rows");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    write_document(
        &mut request,
        &fielded(at, "hash-1", value, &ContentModel::none()),
    );
    assert_eq!(
        stored_fields(&mut request, at),
        derived,
        "the rows at rest are not the rows the frontmatter derives"
    );
    assert_eq!(request.counters().get("field_rows_written"), Some(21));

    // Only a map derives rows: a scalar or a sequence at the top has no keys.
    for top in [
        string("a scalar"),
        FrontmatterValue::Sequence(vec![string("x")]),
    ] {
        assert!(FieldRows::derive(&path(at), Some(&top), &ContentModel::none()).is_empty());
    }
    assert!(FieldRows::derive(&path(at), None, &ContentModel::none()).is_empty());

    // Scalar value types round-trip for every scalar inside sequences.
    let typed_seq = map(vec![(
        "values",
        FrontmatterValue::Sequence(vec![
            string("42"),
            FrontmatterValue::Int(42),
            FrontmatterValue::Float(42.0),
            FrontmatterValue::Bool(true),
            FrontmatterValue::Null,
        ]),
    )]);
    write_document(
        &mut request,
        &fielded("types.md", "types", typed_seq, &ContentModel::default()),
    );
    let types: Vec<_> = stored_fields(&mut request, "types.md")
        .rows()
        .iter()
        .filter_map(|row| match row {
            FieldRow::Value { value_type, .. } => Some(*value_type),
            FieldRow::Presence { .. } => None,
        })
        .collect();
    assert_eq!(
        types,
        vec![
            FieldValueType::String,
            FieldValueType::Integer,
            FieldValueType::Real,
            FieldValueType::Boolean,
            FieldValueType::Null,
        ]
    );

    // DocumentFacts::with_frontmatter keeps frontmatter and derived fields in sync.
    let typed = ContentModel::under("schema-1")
        .declare_field("rank", FieldDeclaration::number(integer_order()));
    let one = map(vec![("title", string("one")), ("rank", string("4"))]);
    let another = map(vec![("title", string("another"))]);
    let facts = fielded("docs/a.md", "hash-1", one.clone(), &typed);
    assert_eq!(facts.frontmatter(), Some(&one));
    assert_eq!(
        facts.fields(),
        &FieldRows::derive(&path("docs/a.md"), Some(&one), &typed)
    );
    let facts = facts.with_frontmatter(Some(another.clone()), &typed);
    assert_eq!(facts.frontmatter(), Some(&another));
    assert_eq!(
        facts.fields(),
        &FieldRows::derive(&path("docs/a.md"), Some(&another), &typed)
    );
    let facts = facts.with_frontmatter(None, &typed);
    assert_eq!(facts.frontmatter(), None);
    assert!(facts.fields().is_empty());
}

/// Raw and typed orders each mark their own least value, with ties going to
/// the earliest element.
#[test]
fn the_raw_and_the_typed_order_mark_their_own_least_value() {
    let declared = ContentModel::under("schema-1")
        .declare_field("rank", FieldDeclaration::number(integer_order()))
        .declare("title");
    let value = map(vec![
        (
            "rank",
            FrontmatterValue::Sequence(vec![string("9"), string("10"), string("x")]),
        ),
        ("title", string("10")),
    ]);
    let rows = FieldRows::derive(&path("docs/ranked.md"), Some(&value), &declared);
    let values: Vec<(&str, u32, Option<&str>, bool, bool)> = rows
        .rows()
        .iter()
        .filter_map(|row| match row {
            FieldRow::Value {
                key,
                ordinal,
                typed,
                least_raw,
                least_typed,
                ..
            } => Some((
                key.as_str(),
                *ordinal,
                typed.as_deref(),
                *least_raw,
                *least_typed,
            )),
            FieldRow::Presence { .. } => None,
        })
        .collect();
    let nine = integer_order().sort_key("9");
    let ten = integer_order().sort_key("10");
    assert_eq!(
        values,
        vec![
            ("rank", 1, nine.as_deref(), false, true),
            ("rank", 2, ten.as_deref(), true, false),
            ("rank", 3, None, false, false),
            ("title", 1, None, true, false),
        ]
    );

    let scratch = Scratch::new("field-markers");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    request
        .pin_vault_schema(b"version: 1\n", "schema-1")
        .expect("pinning a schema");
    write_document(
        &mut request,
        &fielded("docs/ranked.md", "hash-1", value, &declared),
    );
    assert_eq!(stored_fields(&mut request, "docs/ranked.md"), rows);

    // Ties go to the earliest element in both raw and typed orders.
    let tied = map(vec![(
        "rank",
        FrontmatterValue::Sequence(vec![string("3"), string("5"), string("3")]),
    )]);
    let markers: Vec<(u32, bool, bool)> =
        FieldRows::derive(&path("docs/rank.md"), Some(&tied), &declared)
            .rows()
            .iter()
            .filter_map(|row| match row {
                FieldRow::Value {
                    ordinal,
                    least_raw,
                    least_typed,
                    ..
                } => Some((*ordinal, *least_raw, *least_typed)),
                FieldRow::Presence { .. } => None,
            })
            .collect();
    assert_eq!(
        markers,
        vec![(1, true, true), (2, false, false), (3, false, false)]
    );
}

/// Re-derivation replaces field rows wholesale, deaths cascade them away, and
/// a refused field insert rolls back its document row atomically.
#[test]
fn re_derivation_replacement_death_cascade_and_atomic_refusal() {
    // Wholesale replacement + death cascade.
    {
        let scratch = Scratch::new("field-replace-and-cascade");
        let mut store = scratch.open();
        let mut request = store.begin_request();
        let none = ContentModel::none();
        let first = map(vec![
            ("status", string("draft")),
            (
                "tags",
                FrontmatterValue::Sequence(vec![string("a"), string("b")]),
            ),
        ]);
        write_document(
            &mut request,
            &fielded("docs/moving.md", "hash-1", first, &none),
        );
        let second = map(vec![("owner", string("ada"))]);
        write_document(
            &mut request,
            &fielded("docs/moving.md", "hash-2", second.clone(), &none),
        );
        assert_eq!(
            stored_fields(&mut request, "docs/moving.md"),
            FieldRows::derive(&path("docs/moving.md"), Some(&second), &none)
        );

        request
            .pin_vault_schema(b"version: 1\n", "schema-1")
            .expect("pinning a schema");
        let declared = ContentModel::under("schema-1")
            .declare_field("rank", FieldDeclaration::number(integer_order()));
        write_document(
            &mut request,
            &fielded(
                "docs/doomed.md",
                "hash-1",
                map(vec![("rank", string("3"))]),
                &declared,
            ),
        );
        record_death(
            &mut request,
            &path("docs/doomed.md"),
            Provenance::PlanDelete,
        );
        request.finish();
        store.verify_integrity().expect("store after cascade");

        let pin = store
            .begin_request()
            .pin_vault_schema(b"version: 1\nfields: {}\n", "schema-2")
            .expect("re-pinning");
        assert!(pin.repinned);
        assert_eq!(pin.invalidated.typed_values_discarded, 0);
    }

    // Refused field row rolls back document row.
    {
        let scratch = Scratch::new("field-atomic");
        let mut store = scratch.open();
        induced_failure::execute_out_of_band(
            &mut store,
            "CREATE TRIGGER refuse_field_rows BEFORE INSERT ON document_fields
             BEGIN SELECT RAISE(ABORT, 'field rows refused'); END",
        )
        .expect("installing the refusal");
        let mut request = store.begin_request();

        write_document(
            &mut request,
            &document("docs/plain.md", "hash-1", "a body\n"),
        );
        let refused = request.apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(fielded(
                "docs/fielded.md",
                "hash-2",
                map(vec![("status", string("draft"))]),
                &ContentModel::none(),
            ))],
            &[],
            &ContentModel::none(),
        );
        assert!(refused.is_err());
        assert!(
            request
                .stored_facts(&path("docs/fielded.md"))
                .unwrap()
                .is_none()
        );
        assert!(
            request
                .stored_facts(&path("docs/plain.md"))
                .unwrap()
                .is_some()
        );
    }
}

/// Typed values, declared tag folds, and link keys derived under an unpinned
/// schema are refused in their entry while carrier tag folds remain allowed.
#[test]
fn unpinned_schema_typed_tag_and_link_values_are_refused() {
    let scratch = Scratch::new("field-unpinned-declaration");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    let ranked = |declared: &ContentModel| {
        fielded(
            "docs/ranked.md",
            "hash-1",
            map(vec![("rank", string("3"))]),
            declared,
        )
    };
    let typed_under = |schema: &str| {
        ContentModel::under(schema).declare_field("rank", FieldDeclaration::number(integer_order()))
    };
    let assert_unpinned = |request: &mut norn_store::Request<'_>,
                           doc: DocumentFacts,
                           at: &str,
                           pinned: Option<&str>| {
        let decl = pinned_declaration(request);
        let refused = request
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(doc)],
                &[],
                &decl,
            )
            .expect_err("derived under unpinned schema");
        assert!(request.stored_facts(&path(at)).unwrap().is_none());
        let StoreError::Entry { problem, .. } = refused else {
            panic!("refusal outside entry: {refused}");
        };
        assert_eq!(
            *problem,
            StoreError::UnpinnedDeclaration {
                what: "typed field values were derived",
                derived_under: Some("schema-1".to_string()),
                pinned: pinned.map(str::to_string),
            }
        );
    };

    assert_unpinned(
        &mut request,
        ranked(&typed_under("schema-1")),
        "docs/ranked.md",
        None,
    );

    request
        .pin_vault_schema(b"version: 1\n", "schema-2")
        .expect("pinning a schema");
    assert_unpinned(
        &mut request,
        ranked(&typed_under("schema-1")),
        "docs/ranked.md",
        Some("schema-2"),
    );

    // Declared tag key under stale schema is refused; carrier `tags` is allowed.
    let stale_tags =
        ContentModel::under("schema-1").declare_field("labels", FieldDeclaration::tags());
    assert_unpinned(
        &mut request,
        fielded(
            "docs/labelled.md",
            "hash-1",
            map(vec![("labels", string("#Work"))]),
            &stale_tags,
        ),
        "docs/labelled.md",
        Some("schema-2"),
    );
    let carrier = fielded(
        "docs/tagged.md",
        "hash-1",
        map(vec![("tags", string("#Play"))]),
        &stale_tags,
    );
    write_document(&mut request, &carrier);
    assert_eq!(
        stored_fields(&mut request, "docs/tagged.md"),
        *carrier.fields()
    );

    // Declared link key under stale schema is refused.
    let stale_links = ContentModel::under("schema-1")
        .declare_field("project", FieldDeclaration::link(link_key()));
    assert_unpinned(
        &mut request,
        fielded(
            "docs/linked.md",
            "hash-1",
            map(vec![("project", string("[[a|A]]"))]),
            &stale_links,
        ),
        "docs/linked.md",
        Some("schema-2"),
    );

    // Untyped and matching-schema writes succeed.
    for untyped in [
        ContentModel::none(),
        ContentModel::under("schema-1").declare("rank"),
    ] {
        write_document(&mut request, &ranked(&untyped));
    }
    write_document(&mut request, &ranked(&typed_under("schema-2")));
    assert_eq!(
        stored_fields(&mut request, "docs/ranked.md"),
        FieldRows::derive(
            &path("docs/ranked.md"),
            Some(&map(vec![("rank", string("3"))])),
            &typed_under("schema-2")
        ),
    );
}

/// A moved schema pin clears typed values, declared tag folds, and link keys,
/// while preserving raw text, presence, and carrier tag folds.
#[test]
fn moved_pin_clears_typed_values_declared_tag_folds_and_link_keys() {
    let scratch = Scratch::new("field-pin");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    let declared = ContentModel::under("schema-1")
        .declare_field("rank", FieldDeclaration::number(integer_order()))
        .declare_field("labels", FieldDeclaration::tags())
        .declare_field("project", FieldDeclaration::link(link_key()));
    request
        .pin_vault_schema(b"version: 1\n", "schema-1")
        .expect("pinning a schema");
    let value = map(vec![
        (
            "rank",
            FrontmatterValue::Sequence(vec![string("9"), string("10")]),
        ),
        ("title", string("ranked")),
        ("labels", string("#Work")),
        ("tags", string("#Play")),
        ("project", string("[[a|A]]")),
    ]);
    let at = "docs/ranked.md";
    write_document(
        &mut request,
        &fielded(at, "hash-1", value.clone(), &declared),
    );

    // Re-pinning the same schema is a no-op.
    let again = request
        .pin_vault_schema(b"version: 1\n", "schema-1")
        .expect("pinning the same schema");
    assert!(!again.repinned);
    assert_eq!(again.invalidated.typed_values_discarded, 0);
    assert_eq!(
        stored_fields(&mut request, at),
        FieldRows::derive(&path(at), Some(&value), &declared)
    );

    // Moving the pin clears typed values (4: 2 rank elements + labels + project),
    // declared tag fold (labels), and link key (project), leaving carrier `tags`
    // and all raw text intact.
    let moved = request
        .pin_vault_schema(b"version: 1\nfields: {}\n", "schema-2")
        .expect("re-pinning a schema");
    assert!(moved.repinned);
    assert_eq!(moved.invalidated.typed_values_discarded, 4);
    assert_eq!(request.counters().get("typed_values_discarded"), Some(4));
    assert_eq!(
        stored_fields(&mut request, at),
        FieldRows::derive(&path(at), Some(&value), &ContentModel::none())
    );
    request.finish();
    store
        .verify_integrity()
        .expect("sound store after pin move");
}

/// **A typed date records whether its text stated an offset, and a moved pin
/// clears the record with the typed key it qualifies.** Under a dated order
/// each value that reads as a date carries its spelling beside its typed key;
/// a value that does not read as a date carries neither, and neither does a
/// value under an order that is not dated or under no typed order at all,
/// whatever its text says. The spelling stands at rest as derived, and a pin
/// that moves the schema clears it where it clears the typed key.
#[test]
fn a_typed_date_records_whether_it_stated_an_offset() {
    let declared = ContentModel::under("schema-1")
        .declare_field("due", FieldDeclaration::date(dated_order()))
        .declare_field("rank", FieldDeclaration::number(integer_order()));
    let value = map(vec![
        (
            "due",
            FrontmatterValue::Sequence(vec![
                string("2026-03-04Z"),
                string("2026-03-05"),
                string("soon"),
            ]),
        ),
        ("rank", string("9")),
        ("title", string("2026-03-04Z")),
    ]);
    let at = "docs/due.md";
    let rows = FieldRows::derive(&path(at), Some(&value), &declared);
    let offsets: Vec<(&str, u32, bool, Option<OffsetSpelling>)> = rows
        .rows()
        .iter()
        .filter_map(|row| match row {
            FieldRow::Value {
                key,
                ordinal,
                typed,
                offset,
                ..
            } => Some((key.as_str(), *ordinal, typed.is_some(), *offset)),
            FieldRow::Presence { .. } => None,
        })
        .collect();
    assert_eq!(
        offsets,
        vec![
            ("due", 1, true, Some(OffsetSpelling::Stated)),
            ("due", 2, true, Some(OffsetSpelling::Unstated)),
            ("due", 3, false, None),
            ("rank", 1, true, None),
            ("title", 1, false, None),
        ]
    );

    let scratch = Scratch::new("field-offsets");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    request
        .pin_vault_schema(b"version: 1\n", "schema-1")
        .expect("pinning a schema");
    write_document(
        &mut request,
        &fielded(at, "hash-1", value.clone(), &declared),
    );
    assert_eq!(
        stored_fields(&mut request, at),
        rows,
        "the spellings at rest are not the ones derived"
    );

    let moved = request
        .pin_vault_schema(b"version: 1\nfields: {}\n", "schema-2")
        .expect("re-pinning a schema");
    assert_eq!(moved.invalidated.typed_values_discarded, 3);
    assert_eq!(
        stored_fields(&mut request, at),
        FieldRows::derive(&path(at), Some(&value), &ContentModel::none()),
        "the pin left an offset spelling standing without its typed key"
    );
    request.finish();
    store
        .verify_integrity()
        .expect("a store whose offset spellings a pin cleared");
}

#[test]
#[should_panic(expected = "is declared on a declaration no schema makes")]
fn a_field_declared_on_no_schema_panics() {
    let _ = ContentModel::none().declare_field("rank", FieldDeclaration::number(integer_order()));
}
