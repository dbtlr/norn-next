//! The quoting ladder: every emitted scalar reads back as itself, in the
//! context it was emitted into, with minimal quoting and golden byte tables.

use norn_text::{
    Document, EditError, LineEnding, Mapping, RenderError, ScalarContext, Value,
    frontmatter_reads_back, render_document,
};

fn round_trip_block(text: &str) -> Value {
    let edited = Document::parse("---\nfield: seed\nafter: kept\n---\nbody\n")
        .set_field("field", &Value::String(text.to_string()))
        .unwrap_or_else(|error| panic!("emitting {text:?} as a block value: {error}"));
    let reread = Document::parse(&edited);
    let map = reread
        .frontmatter()
        .and_then(Value::as_map)
        .unwrap_or_else(|| panic!("emitting {text:?} left the block unparseable: {edited:?}"))
        .clone();
    assert_eq!(
        map.get("after"),
        Some(&Value::String("kept".into())),
        "emitting {text:?} disturbed a neighbouring field"
    );
    map.get("field").cloned().expect("the edited field")
}

fn round_trip_flow(text: &str) -> Value {
    let edited = Document::parse("---\nitems: [seed]\nafter: kept\n---\n")
        .set_field(
            "items",
            &Value::Sequence(vec![Value::String(text.to_string())]),
        )
        .unwrap_or_else(|error| panic!("emitting {text:?} as a flow item: {error}"));
    let reread = Document::parse(&edited);
    let map = reread
        .frontmatter()
        .and_then(Value::as_map)
        .unwrap_or_else(|| panic!("emitting {text:?} left the block unparseable: {edited:?}"))
        .clone();
    assert_eq!(
        map.get("after"),
        Some(&Value::String("kept".into())),
        "emitting {text:?} disturbed a neighbouring field"
    );
    match map.get("items") {
        Some(Value::Sequence(items)) if items.len() == 1 => items[0].clone(),
        other => panic!("emitting {text:?} as a flow item produced {other:?}"),
    }
}

fn round_trip_key(key: &str) -> Mapping {
    let fields: Mapping = [(key.to_string(), Value::String("value".into()))]
        .into_iter()
        .collect();
    let rendered = render_document(&fields, "body\n", LineEnding::Lf)
        .unwrap_or_else(|error| panic!("emitting {key:?} as a key: {error}"));
    Document::parse(&rendered)
        .frontmatter()
        .and_then(Value::as_map)
        .unwrap_or_else(|| panic!("emitting {key:?} as a key left the block unparseable"))
        .clone()
}

fn block_document(source: &str, field: &str, value: &Value) -> String {
    Document::parse(source)
        .set_field(field, value)
        .unwrap_or_else(|error| panic!("emitting {value:?} into {source:?}: {error}"))
}

fn flow_document(value: &Value) -> String {
    Document::parse("---\nitems: [seed]\n---\nbody\n")
        .set_field("items", &Value::Sequence(vec![value.clone()]))
        .unwrap_or_else(|error| panic!("emitting {value:?} as a flow item: {error}"))
}

fn key_document(key: &str) -> String {
    let fields: Mapping = [(key.to_string(), Value::String("value".into()))]
        .into_iter()
        .collect();
    render_document(&fields, "body\n", LineEnding::Lf)
        .unwrap_or_else(|error| panic!("emitting {key:?} as a key: {error}"))
}

#[test]
fn hostile_block_values_read_back_as_themselves() {
    for text in [
        "note:",
        "a: b",
        "one\ntwo",
        "one\r\ntwo",
        "\r",
        "123",
        "1.5",
        "true",
        "false",
        "yes",
        "no",
        "on",
        "off",
        "null",
        "~",
        "0x1f",
        "1e3",
        "12:30",
        "2024-01-01",
        "#comment",
        "- item",
        "? key",
        "*alias",
        "&anchor",
        "!tag",
        "|literal",
        ">folded",
        "%directive",
        "@reserved",
        "`backtick",
        "[bracket",
        "{brace",
        ",comma",
        "{k: 1, k: 2}",
        "{k: 1, !x k: 2}",
        "it's",
        "say \"hi\"",
        "it's a \"quote\"",
        "''",
        "\"\"",
        " leading",
        "trailing ",
        "\ttab",
        "",
        "   ",
        "value # not a comment",
        "value#nothash",
        "héllo wörld",
        "日本語",
        "emoji \u{1f600}",
        "next\u{85}line",
        "line\u{2028}separator",
        "paragraph\u{2029}separator",
        "bell\u{07}",
        "null byte\u{0}",
        "escape\u{1b}[0m",
        "vertical\u{0b}tab",
        "form\u{0c}feed",
        "backspace\u{08}",
        "delete\u{7f}",
        "back\\slash",
        "\\n literal",
        "trailing backslash\\",
    ] {
        assert_eq!(
            round_trip_block(text),
            Value::String(text.to_string()),
            "block value {text:?}"
        );
    }
}

#[test]
fn hostile_flow_items_and_keys_read_back_as_themselves() {
    for text in [
        "a,b",
        "a]b",
        "a[b",
        "a}b",
        "a{b",
        "a: b",
        "note:",
        "123",
        "true",
        "",
        " padded ",
        "it's",
        "say \"hi\"",
        "one\ntwo",
        "#comment",
        "value # not a comment",
        "héllo",
        "control\u{07}",
        "{k: 1, k: 2}",
        "{k: 1, !x k: 2}",
    ] {
        assert_eq!(
            round_trip_flow(text),
            Value::String(text.to_string()),
            "flow item {text:?}"
        );
    }

    for key in [
        "#foo",
        "a: b",
        "key:",
        "123",
        "1.5",
        "true",
        "false",
        "null",
        "~",
        "yes",
        "off",
        "- dash",
        "? question",
        "&anchor",
        "*alias",
        "!tag",
        "[bracket",
        "{brace",
        ",comma",
        "|pipe",
        ">gt",
        "%percent",
        "@at",
        "`tick",
        "'single'",
        "\"double\"",
        " leading",
        "trailing ",
        "with space",
        "with\ttab",
        "with\nnewline",
        "héllo",
        "日本語",
        "control\u{07}",
        "back\\slash",
        "---",
        "...",
    ] {
        let map = round_trip_key(key);
        assert_eq!(map.keys().collect::<Vec<_>>(), [key], "key {key:?}");
        assert_eq!(map.get(key), Some(&Value::String("value".into())));
    }
}

#[test]
fn minimal_quoting_style_floors_and_escalation_ladder() {
    let plain = |value: &str| block_document("---\ntitle: seed\n---\n", "title", &value.into());
    assert_eq!(plain("hello world"), "---\ntitle: hello world\n---\n");
    assert_eq!(plain("it's fine"), "---\ntitle: it's fine\n---\n");
    assert_eq!(plain("note:"), "---\ntitle: 'note:'\n---\n");
    assert_eq!(plain("one\ntwo"), "---\ntitle: \"one\\ntwo\"\n---\n");

    let fields: Mapping = [("status", "draft")].into_iter().collect();
    assert_eq!(
        render_document(&fields, "", LineEnding::Lf),
        Ok("---\nstatus: draft\n---\n".to_string())
    );

    // Explicit quote style is a floor and escalates only when required.
    assert_eq!(
        block_document(
            "---\ntitle: 'seed'\n---\n",
            "title",
            &"plain would do".into()
        ),
        "---\ntitle: 'plain would do'\n---\n"
    );
    assert_eq!(
        block_document(
            "---\ntitle: \"seed\"\n---\n",
            "title",
            &"plain would do".into()
        ),
        "---\ntitle: \"plain would do\"\n---\n"
    );
    assert_eq!(
        block_document("---\ntitle: 'seed'\n---\n", "title", &"one\ntwo".into()),
        "---\ntitle: \"one\\ntwo\"\n---\n"
    );
}

#[test]
fn dialect_traps_golden_emission_table() {
    let rows: &[(&str, &str, &str, &str)] = &[
        (
            "yes",
            "---\nfield: yes\n---\nbody\n",
            "---\nitems: [yes]\n---\nbody\n",
            "---\nyes: value\n---\nbody\n",
        ),
        (
            "no",
            "---\nfield: no\n---\nbody\n",
            "---\nitems: [no]\n---\nbody\n",
            "---\nno: value\n---\nbody\n",
        ),
        (
            "on",
            "---\nfield: on\n---\nbody\n",
            "---\nitems: [on]\n---\nbody\n",
            "---\non: value\n---\nbody\n",
        ),
        (
            "off",
            "---\nfield: off\n---\nbody\n",
            "---\nitems: [off]\n---\nbody\n",
            "---\noff: value\n---\nbody\n",
        ),
        (
            "y",
            "---\nfield: y\n---\nbody\n",
            "---\nitems: [y]\n---\nbody\n",
            "---\ny: value\n---\nbody\n",
        ),
        (
            "n",
            "---\nfield: n\n---\nbody\n",
            "---\nitems: [n]\n---\nbody\n",
            "---\nn: value\n---\nbody\n",
        ),
        (
            "Y",
            "---\nfield: Y\n---\nbody\n",
            "---\nitems: [Y]\n---\nbody\n",
            "---\nY: value\n---\nbody\n",
        ),
        (
            "True",
            "---\nfield: 'True'\n---\nbody\n",
            "---\nitems: ['True']\n---\nbody\n",
            "---\n'True': value\n---\nbody\n",
        ),
        (
            "12:34:56",
            "---\nfield: 12:34:56\n---\nbody\n",
            "---\nitems: [12:34:56]\n---\nbody\n",
            "---\n12:34:56: value\n---\nbody\n",
        ),
        (
            "0777",
            "---\nfield: '0777'\n---\nbody\n",
            "---\nitems: ['0777']\n---\nbody\n",
            "---\n'0777': value\n---\nbody\n",
        ),
        (
            "1_000",
            "---\nfield: 1_000\n---\nbody\n",
            "---\nitems: [1_000]\n---\nbody\n",
            "---\n1_000: value\n---\nbody\n",
        ),
        (
            "2026-07-29",
            "---\nfield: 2026-07-29\n---\nbody\n",
            "---\nitems: [2026-07-29]\n---\nbody\n",
            "---\n2026-07-29: value\n---\nbody\n",
        ),
        (
            "1e3",
            "---\nfield: '1e3'\n---\nbody\n",
            "---\nitems: ['1e3']\n---\nbody\n",
            "---\n'1e3': value\n---\nbody\n",
        ),
        (
            "-1.2e-3",
            "---\nfield: '-1.2e-3'\n---\nbody\n",
            "---\nitems: ['-1.2e-3']\n---\nbody\n",
            "---\n'-1.2e-3': value\n---\nbody\n",
        ),
        (
            "123",
            "---\nfield: '123'\n---\nbody\n",
            "---\nitems: ['123']\n---\nbody\n",
            "---\n'123': value\n---\nbody\n",
        ),
        (
            ".inf",
            "---\nfield: '.inf'\n---\nbody\n",
            "---\nitems: ['.inf']\n---\nbody\n",
            "---\n'.inf': value\n---\nbody\n",
        ),
        (
            "null",
            "---\nfield: 'null'\n---\nbody\n",
            "---\nitems: ['null']\n---\nbody\n",
            "---\n'null': value\n---\nbody\n",
        ),
        (
            "note:",
            "---\nfield: 'note:'\n---\nbody\n",
            "---\nitems: ['note:']\n---\nbody\n",
            "---\nnote:: value\n---\nbody\n",
        ),
        (
            "a: b",
            "---\nfield: 'a: b'\n---\nbody\n",
            "---\nitems: ['a: b']\n---\nbody\n",
            "---\n'a: b': value\n---\nbody\n",
        ),
        (
            "#lead",
            "---\nfield: '#lead'\n---\nbody\n",
            "---\nitems: ['#lead']\n---\nbody\n",
            "---\n'#lead': value\n---\nbody\n",
        ),
        (
            "a,b",
            "---\nfield: a,b\n---\nbody\n",
            "---\nitems: ['a,b']\n---\nbody\n",
            "---\na,b: value\n---\nbody\n",
        ),
        (
            "a]b",
            "---\nfield: a]b\n---\nbody\n",
            "---\nitems: ['a]b']\n---\nbody\n",
            "---\na]b: value\n---\nbody\n",
        ),
        (
            "[a]",
            "---\nfield: '[a]'\n---\nbody\n",
            "---\nitems: ['[a]']\n---\nbody\n",
            "---\n'[a]': value\n---\nbody\n",
        ),
        (
            "{a}",
            "---\nfield: '{a}'\n---\nbody\n",
            "---\nitems: ['{a}']\n---\nbody\n",
            "---\n'{a}': value\n---\nbody\n",
        ),
        (
            "next\u{85}line",
            "---\nfield: \"next\\Nline\"\n---\nbody\n",
            "---\nitems: [\"next\\Nline\"]\n---\nbody\n",
            "---\n\"next\\Nline\": value\n---\nbody\n",
        ),
        (
            "line\u{2028}sep",
            "---\nfield: 'line\u{2028}sep'\n---\nbody\n",
            "---\nitems: [line\u{2028}sep]\n---\nbody\n",
            "---\n\"line\\Lsep\": value\n---\nbody\n",
        ),
        (
            "para\u{2029}sep",
            "---\nfield: 'para\u{2029}sep'\n---\nbody\n",
            "---\nitems: [para\u{2029}sep]\n---\nbody\n",
            "---\n\"para\\Psep\": value\n---\nbody\n",
        ),
        (
            "",
            "---\nfield: ''\n---\nbody\n",
            "---\nitems: ['']\n---\nbody\n",
            "---\n'': value\n---\nbody\n",
        ),
        (
            "  ",
            "---\nfield: '  '\n---\nbody\n",
            "---\nitems: ['  ']\n---\nbody\n",
            "---\n'  ': value\n---\nbody\n",
        ),
    ];

    for (text, block, flow, key) in rows {
        let value = Value::String((*text).to_string());
        assert_eq!(
            block_document("---\nfield: seed\n---\nbody\n", "field", &value),
            *block,
            "block value {text:?}"
        );
        assert_eq!(flow_document(&value), *flow, "flow item {text:?}");
        assert_eq!(key_document(text), *key, "key {text:?}");
    }
}

/// Every spelling built from the YAML 1.2 core schema's number patterns, so
/// that the writer is checked against the schema other tools resolve by and
/// not against norn's own reader.
fn core_schema_numbers() -> Vec<String> {
    let digits = ["0", "00", "7", "007", "0005", "10", "99999999999999999999"];
    let mut numbers = Vec::new();
    for sign in ["", "+", "-"] {
        for whole in digits {
            for fraction in ["", ".", ".0", ".50"] {
                for exponent in ["", "e3", "E+05", "e-0"] {
                    numbers.push(format!("{sign}{whole}{fraction}{exponent}"));
                }
            }
        }
        for fraction in [".0", ".05"] {
            for exponent in ["", "e3", "E-05"] {
                numbers.push(format!("{sign}{fraction}{exponent}"));
            }
        }
        for infinity in [".inf", ".Inf", ".INF"] {
            numbers.push(format!("{sign}{infinity}"));
        }
    }
    numbers.extend(
        [
            ".nan",
            ".NaN",
            ".NAN",
            "0o0",
            "0o007",
            "0x0",
            "0x00fF",
            "0o7777777777777777777777777",
            "0xffffffffffffffffffffff",
        ]
        .map(String::from),
    );
    numbers
}

/// **A string that another YAML tool would read as a number is quoted**, as a
/// value, a list item and a key, and reads back as itself.
#[test]
fn a_string_the_core_schema_reads_as_a_number_is_written_quoted() {
    for text in core_schema_numbers() {
        let value = Value::String(text.clone());
        let block = block_document("---\nfield: seed\n---\n", "field", &value);
        assert_eq!(block, format!("---\nfield: '{text}'\n---\n"));
        let flow = block_document(
            "---\nitems: [seed]\n---\n",
            "items",
            &Value::Sequence(vec![value.clone()]),
        );
        assert_eq!(flow, format!("---\nitems: ['{text}']\n---\n"));
        assert_eq!(
            key_document(&text),
            format!("---\n'{text}': value\n---\nbody\n")
        );
        let fields: Mapping = [(
            "nested",
            Value::Map(
                [("list", Value::Sequence(vec![value.clone()]))]
                    .into_iter()
                    .collect(),
            ),
        )]
        .into_iter()
        .collect();
        assert_eq!(
            render_document(&fields, "", LineEnding::Lf),
            Ok(format!("---\nnested:\n  list:\n    - '{text}'\n---\n"))
        );
    }
}

/// **Whatever is written reads back as the same string**, over every short
/// string of the characters numbers and their near misses are spelled with.
#[test]
fn short_number_shaped_strings_read_back_as_themselves() {
    let alphabet = ['0', '7', '+', '-', '.', 'e', 'x', 'o', '_', ':', ' ', 'a'];
    let mut strings = vec![String::new()];
    for _ in 0..4 {
        strings = strings
            .iter()
            .flat_map(|prefix| alphabet.map(|next| format!("{prefix}{next}")))
            .collect();
        for text in &strings {
            assert_eq!(
                round_trip_block(text),
                Value::String(text.clone()),
                "{text:?}"
            );
            assert_eq!(
                round_trip_flow(text),
                Value::String(text.clone()),
                "{text:?}"
            );
        }
    }
}

#[test]
fn non_string_scalars_golden_bytes_and_round_trip() {
    let rows: &[(Value, &str, &str)] = &[
        (
            Value::Null,
            "---\nfield: ~\n---\nbody\n",
            "---\nitems: [~]\n---\nbody\n",
        ),
        (
            Value::Bool(true),
            "---\nfield: true\n---\nbody\n",
            "---\nitems: [true]\n---\nbody\n",
        ),
        (
            Value::Int(-7),
            "---\nfield: -7\n---\nbody\n",
            "---\nitems: [-7]\n---\nbody\n",
        ),
        (
            Value::Float(1.0),
            "---\nfield: 1.0\n---\nbody\n",
            "---\nitems: [1.0]\n---\nbody\n",
        ),
        (
            Value::Float(1e3),
            "---\nfield: 1000.0\n---\nbody\n",
            "---\nitems: [1000.0]\n---\nbody\n",
        ),
        (
            Value::Float(-0.0),
            "---\nfield: -0.0\n---\nbody\n",
            "---\nitems: [-0.0]\n---\nbody\n",
        ),
        (
            Value::Float(f64::NAN),
            "---\nfield: .nan\n---\nbody\n",
            "---\nitems: [.nan]\n---\nbody\n",
        ),
        (
            Value::Float(f64::INFINITY),
            "---\nfield: .inf\n---\nbody\n",
            "---\nitems: [.inf]\n---\nbody\n",
        ),
        (
            Value::Float(f64::NEG_INFINITY),
            "---\nfield: -.inf\n---\nbody\n",
            "---\nitems: [-.inf]\n---\nbody\n",
        ),
    ];

    for (value, block, flow) in rows {
        assert_eq!(
            block_document("---\nfield: seed\n---\nbody\n", "field", value),
            *block,
            "block value {value:?}"
        );
        assert_eq!(flow_document(value), *flow, "flow item {value:?}");
    }

    for value in [
        Value::Null,
        Value::Bool(true),
        Value::Bool(false),
        Value::Int(0),
        Value::Int(-1),
        Value::Int(i64::MAX),
        Value::Int(i64::MIN),
        Value::Float(1.5),
        Value::Float(1.0),
        Value::Float(-0.0),
        Value::Float(f64::INFINITY),
        Value::Float(f64::NEG_INFINITY),
    ] {
        let edited = Document::parse("---\nfield: seed\n---\n")
            .set_field("field", &value)
            .unwrap_or_else(|error| panic!("emitting {value:?}: {error}"));
        assert_eq!(
            Document::parse(&edited)
                .frontmatter()
                .and_then(Value::as_map)
                .and_then(|map| map.get("field"))
                .cloned(),
            Some(value.clone()),
            "scalar {value:?}"
        );
    }
}

#[test]
fn nan_and_signed_zero_total_equality_round_trip() {
    let edited = Document::parse("---\nfield: seed\n---\n")
        .set_field("field", &Value::Float(f64::NAN))
        .expect("writing .nan");
    assert_eq!(edited, "---\nfield: .nan\n---\n");
    assert!(frontmatter_reads_back(
        &edited,
        &Value::Map([("field", Value::Float(f64::NAN))].into_iter().collect())
    ));

    let holding = "---\nratio: .nan\ntitle: t\n---\nbody\n";
    assert_eq!(
        Document::parse(holding).set_field("title", &Value::String("new".into())),
        Ok("---\nratio: .nan\ntitle: new\n---\nbody\n".to_string())
    );
    let read = Document::parse(holding);
    let map = read.frontmatter().and_then(Value::as_map).expect("a map");
    assert_eq!(
        render_document(map, "body\n", LineEnding::Lf),
        Ok("---\nratio: .nan\ntitle: t\n---\nbody\n".to_string())
    );

    assert_ne!(Value::Float(-0.0), Value::Float(0.0));
    let neg_zero = Document::parse("---\nfield: seed\n---\n")
        .set_field("field", &Value::Float(-0.0))
        .expect("writing -0.0");
    assert_eq!(neg_zero, "---\nfield: -0.0\n---\n");
    assert!(frontmatter_reads_back(
        &neg_zero,
        &Value::Map([("field", Value::Float(-0.0))].into_iter().collect())
    ));
    assert!(!frontmatter_reads_back(
        &neg_zero,
        &Value::Map([("field", Value::Float(0.0))].into_iter().collect())
    ));
}

#[test]
fn render_document_round_trip_null_fields_verbatim_body_and_empty_block() {
    let mut fields = Mapping::new();
    fields.insert("title", "A note: with a colon");
    fields.insert("count", Value::Int(3));
    fields.insert("tags", Value::Sequence(vec!["a,b".into(), "c".into()]));
    fields.insert("empty", Value::Sequence(vec![]));
    fields.insert("nothing", Value::Null);
    let rendered = render_document(&fields, "# body\n", LineEnding::Lf).expect("a document");
    let document = Document::parse(&rendered);
    assert_eq!(document.frontmatter(), Some(&Value::Map(fields)));
    assert_eq!(document.body(), "# body\n");

    let null_only: Mapping = [("status", Value::Null)].into_iter().collect();
    assert_eq!(
        render_document(&null_only, "", LineEnding::Lf),
        Ok("---\nstatus: ~\n---\n".to_string())
    );

    let title_only: Mapping = [("title", "t")].into_iter().collect();
    assert_eq!(
        render_document(&title_only, "no trailing break", LineEnding::Lf),
        Ok("---\ntitle: t\n---\nno trailing break".to_string())
    );
    assert_eq!(
        render_document(&Mapping::new(), "", LineEnding::Lf),
        Ok("---\n---\n".to_string())
    );

    // Empty block reads back as both Null and empty Mapping, and promotes on set.
    let empty_block =
        render_document(&Mapping::new(), "body\n", LineEnding::Lf).expect("an empty block");
    assert_eq!(empty_block, "---\n---\nbody\n");
    assert!(frontmatter_reads_back(
        &empty_block,
        &Value::Map(Mapping::new())
    ));
    assert_eq!(
        Document::parse(&empty_block).frontmatter(),
        Some(&Value::Null)
    );
    assert!(frontmatter_reads_back(&empty_block, &Value::Null));
    assert_eq!(
        Document::parse(&empty_block).set_field("title", &Value::String("t".into())),
        Ok("---\ntitle: t\n---\nbody\n".to_string())
    );

    let held: Mapping = [("title", "t")].into_iter().collect();
    assert!(!frontmatter_reads_back(
        "---\ntitle: t\n---\n",
        &Value::Map(Mapping::new())
    ));
    assert!(frontmatter_reads_back(
        "---\ntitle: t\n---\n",
        &Value::Map(held)
    ));
}

#[test]
fn render_and_edit_refusals_cover_every_variant_and_structural_values() {
    let long_key = "k".repeat(2000);
    let long_fields: Mapping = [(long_key.clone(), Value::Int(1))].into_iter().collect();
    let refusal = render_document(&long_fields, "", LineEnding::Lf).expect_err("a refusal");
    assert_eq!(
        refusal,
        RenderError::NotRoundTrippable {
            text: long_key.clone(),
            context: ScalarContext::Key,
        }
    );
    assert_eq!(
        refusal.to_string(),
        format!("{long_key:?} cannot be written to read back unchanged as a mapping key")
    );
    assert!(matches!(
        Document::parse("---\ntitle: t\n---\n").set_field(&long_key, &Value::Int(1)),
        Err(EditError::Render(RenderError::NotRoundTrippable {
            context: ScalarContext::Key,
            ..
        }))
    ));

    let past_bound: Mapping = [("k".to_string(), Value::String("x".repeat(17_000)))]
        .into_iter()
        .collect();
    let seen = [
        render_document(&long_fields, "", LineEnding::Lf),
        render_document(&past_bound, "", LineEnding::Lf),
    ];
    let reasons: Vec<&'static str> = seen
        .iter()
        .map(|outcome| match outcome {
            Err(RenderError::NotRoundTrippable { .. }) => "not-round-trippable",
            Err(RenderError::PastBound { .. }) => "past-bound",
            Ok(_) => panic!("expected a refusal"),
        })
        .collect();
    assert_eq!(reasons, ["not-round-trippable", "past-bound"]);

    assert_eq!(
        Document::parse("---\nk: |\n  literal\n---\n").set_field("k", &Value::String("x".into())),
        Err(EditError::FieldNotEditable {
            field: "k".to_string()
        })
    );
}
