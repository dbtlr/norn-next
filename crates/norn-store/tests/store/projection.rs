//! The frontmatter projection: canonical JSON bytes, escaping, float formatting,
//! and iterative depth bounds.

use norn_store::{FrontmatterValue as Value, MAX_FRONTMATTER_DEPTH, StoreError, canonical_json};

fn projected(value: &Value) -> String {
    canonical_json(value).expect("a value within the nesting bound")
}

fn map(entries: &[(&str, Value)]) -> Value {
    Value::Map(
        entries
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect(),
    )
}

fn text(value: &str) -> Value {
    Value::String(value.to_string())
}

fn nested(depth: usize) -> Value {
    let mut value = Value::Null;
    for _ in 1..depth {
        value = Value::Sequence(vec![value]);
    }
    value
}

/// Every value shape, recursive key sorting, and repeated-key last-wins.
#[test]
fn shapes_key_order_nesting_and_repeated_keys_project_canonically() {
    for (value, written) in [
        (Value::Null, "null"),
        (Value::Bool(true), "true"),
        (Value::Bool(false), "false"),
        (Value::Int(0), "0"),
        (Value::Int(-42), "-42"),
        (Value::Int(i64::MAX), "9223372036854775807"),
        (Value::Float(1.5), "1.5"),
        (text("norn"), "\"norn\""),
        (Value::Sequence(vec![]), "[]"),
        (
            Value::Sequence(vec![Value::Int(1), text("two"), Value::Null]),
            "[1,\"two\",null]",
        ),
        (map(&[]), "{}"),
        (
            map(&[("a", Value::Int(1)), ("b", Value::Sequence(vec![]))]),
            "{\"a\":1,\"b\":[]}",
        ),
    ] {
        assert_eq!(projected(&value), written, "projecting {value:?}");
    }

    let one = map(&[
        ("title", text("Norn")),
        ("draft", Value::Bool(false)),
        ("aliases", Value::Sequence(vec![text("n")])),
    ]);
    let other = map(&[
        ("aliases", Value::Sequence(vec![text("n")])),
        ("title", text("Norn")),
        ("draft", Value::Bool(false)),
    ]);
    assert_eq!(projected(&one), projected(&other));
    assert_eq!(
        projected(&one),
        "{\"aliases\":[\"n\"],\"draft\":false,\"title\":\"Norn\"}"
    );

    let nested_one = map(&[("meta", map(&[("z", Value::Int(1)), ("a", Value::Int(2))]))]);
    let nested_other = map(&[("meta", map(&[("a", Value::Int(2)), ("z", Value::Int(1))]))]);
    assert_eq!(projected(&nested_one), projected(&nested_other));
    assert_eq!(projected(&nested_one), "{\"meta\":{\"a\":2,\"z\":1}}");

    let repeated = map(&[
        ("a", Value::Int(1)),
        ("b", Value::Int(2)),
        ("a", Value::Int(3)),
    ]);
    assert_eq!(projected(&repeated), "{\"a\":3,\"b\":2}");
}

/// Integral floats keep a fractional marker, finite floats round-trip without
/// exponent notation, and non-finite floats project to `null`.
#[test]
fn float_projection_preserves_fractional_markers_precision_and_null_for_non_finite() {
    assert_eq!(projected(&Value::Float(1.0)), "1.0");
    assert_eq!(projected(&Value::Float(-0.0)), "-0.0");
    assert_eq!(projected(&Value::Int(1)), "1");

    for value in [0.1_f64, 1.0, -0.0, 1e21, 1e-9, 1e300, f64::MAX, f64::MIN] {
        let written = projected(&Value::Float(value));
        assert!(
            !written.contains(['e', 'E']),
            "`{written}` carries an exponent"
        );
        let read: f64 = written
            .parse()
            .unwrap_or_else(|e| panic!("`{written}`: {e}"));
        assert_eq!(read.to_bits(), value.to_bits(), "`{written}`");
    }

    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(projected(&Value::Float(value)), "null");
    }
}

/// Strings and map keys escape JSON-required bytes and preserve UTF-8.
#[test]
fn strings_and_keys_escape_json_controls_and_keep_utf8() {
    assert_eq!(
        projected(&text("a \"quoted\" \\ path")),
        "\"a \\\"quoted\\\" \\\\ path\""
    );
    assert_eq!(
        projected(&text("line\nreturn\rtab\t")),
        "\"line\\nreturn\\rtab\\t\""
    );
    assert_eq!(projected(&text("\u{8}\u{c}\u{1}")), "\"\\b\\f\\u0001\"");
    assert_eq!(projected(&text("日本語 café")), "\"日本語 café\"");
    assert_eq!(
        projected(&map(&[("a \"b\"", Value::Null)])),
        "{\"a \\\"b\\\"\":null}"
    );
}

/// Both sequences and maps enforce MAX_FRONTMATTER_DEPTH, and pathologically
/// deep trees refuse and drop iteratively without stack overflow.
#[test]
fn depth_bound_and_iterative_drop_hold_for_sequences_and_maps() {
    let at_the_bound = projected(&nested(MAX_FRONTMATTER_DEPTH));
    assert!(at_the_bound.starts_with('['));
    assert_eq!(at_the_bound.matches('[').count(), MAX_FRONTMATTER_DEPTH - 1);

    let error = canonical_json(&nested(MAX_FRONTMATTER_DEPTH + 1))
        .expect_err("a value past the nesting bound");
    let StoreError::Bound { limit, given, .. } = error else {
        panic!("nesting was refused as {error:?}");
    };
    assert_eq!(limit, MAX_FRONTMATTER_DEPTH);
    assert!(given > limit);

    let mut deep_map_at_bound = Value::Null;
    for _ in 1..=MAX_FRONTMATTER_DEPTH {
        deep_map_at_bound = map(&[("k", deep_map_at_bound)]);
    }
    assert!(matches!(
        canonical_json(&deep_map_at_bound),
        Err(StoreError::Bound { .. })
    ));

    let pathological_seq = nested(100_000);
    assert!(matches!(
        canonical_json(&pathological_seq),
        Err(StoreError::Bound { .. })
    ));
    drop(pathological_seq);

    let mut pathological_map = Value::Null;
    for _ in 0..100_000 {
        pathological_map = Value::Map(vec![("k".to_string(), pathological_map)]);
    }
    drop(pathological_map);
}
