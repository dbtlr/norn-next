//! Reading a document: frontmatter boundaries, refusals, size bounds, BOM,
//! YAML 1.2 core schema value model, merge expansion, stripping, and field spans.

use norn_text::{
    BlockRefusal, DiagnosticCode, Document, LineEnding, Value, ValueStyle, opens_frontmatter,
    render_document,
};

fn codes<'a>(document: &'a Document<'a>) -> Vec<&'a str> {
    document
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}

fn map_of(source: &str) -> norn_text::Mapping {
    match Document::parse(source).frontmatter() {
        Some(Value::Map(map)) => map.clone(),
        other => panic!("expected a mapping, got {other:?}"),
    }
}

fn posture(source: &str) -> (Option<&'static str>, Vec<String>, bool, String) {
    let document = Document::parse(source);
    (
        document.frontmatter_refusal().map(|refusal| match refusal {
            BlockRefusal::Unclosed => "unclosed",
            BlockRefusal::TooLarge { .. } => "too large",
            BlockRefusal::Unreadable { .. } => "unreadable",
        }),
        codes(&document)
            .iter()
            .map(|code| (*code).to_string())
            .collect(),
        document.frontmatter().is_some(),
        document.body().to_string(),
    )
}

fn refusal_account(source: &str) -> String {
    match Document::parse(source).frontmatter_refusal() {
        Some(BlockRefusal::Unreadable { problem }) => problem.clone(),
        other => panic!("{source:?} is not an unreadable block: {other:?}"),
    }
}

fn block_of(bytes: usize) -> String {
    let mut yaml = String::with_capacity(bytes);
    let mut index = 0usize;
    while yaml.len() + 16 <= bytes {
        yaml.push_str(&format!("k{index:012}: 1\n"));
        index += 1;
    }
    if yaml.len() < bytes {
        let padding = bytes - yaml.len();
        yaml.push('#');
        yaml.push_str(&"p".repeat(padding - 2));
        yaml.push('\n');
    }
    assert_eq!(yaml.len(), bytes);
    yaml
}

fn unclosed_flow_nest(bytes: usize) -> String {
    let mut yaml = String::with_capacity(bytes);
    yaml.push_str("a: ");
    while yaml.len() + 1 < bytes {
        yaml.push('[');
    }
    yaml.push('\n');
    assert_eq!(yaml.len(), bytes);
    yaml
}

fn document_of(block: &str) -> String {
    format!("---\n{block}---\n# body\n")
}

fn styles(source: &str) -> Vec<(String, ValueStyle, Option<String>)> {
    Document::parse(source)
        .fields()
        .iter()
        .map(|field| {
            (
                field.name.clone(),
                field.style,
                field
                    .value_range
                    .clone()
                    .map(|range| source[range].to_string()),
            )
        })
        .collect()
}

#[test]
fn block_body_boundary_line_endings_empty_and_sequence_blocks() {
    let plain = Document::parse("# heading\n");
    assert_eq!(plain.frontmatter(), None);
    assert_eq!(plain.frontmatter_range(), None);
    assert_eq!(plain.body(), "# heading\n");
    assert_eq!(plain.body_start(), 0);
    assert!(plain.diagnostics().is_empty());

    let with_fm = "---\ntitle: hello\n---\n# heading\n";
    let doc = Document::parse(with_fm);
    assert_eq!(&with_fm[doc.frontmatter_range().unwrap()], "title: hello\n");
    assert_eq!(doc.body(), "# heading\n");
    assert_eq!(&with_fm[doc.body_start()..], "# heading\n");
    assert!(doc.diagnostics().is_empty());

    let crlf = Document::parse("---\r\ntitle: hello\r\n---\r\n# heading\r\n");
    assert_eq!(crlf.line_ending(), LineEnding::Crlf);
    assert_eq!(
        crlf.frontmatter(),
        Some(&Value::Map([("title", "hello")].into_iter().collect()))
    );
    assert_eq!(crlf.body(), "# heading\r\n");
    assert_eq!(
        Document::parse("no breaks here").line_ending(),
        LineEnding::Lf
    );

    // Empty block reads as Null with an exact empty range; root sequence has no fields.
    let empty = Document::parse("---\n---\n# body\n");
    assert_eq!(empty.frontmatter(), Some(&Value::Null));
    assert_eq!(empty.frontmatter_range(), Some(4..4));
    assert_eq!(empty.body(), "# body\n");
    assert_eq!(empty.body_start(), 8);
    assert!(empty.diagnostics().is_empty());

    let seq = Document::parse("---\n- one\n- two\n---\n# body\n");
    assert_eq!(
        seq.frontmatter(),
        Some(&Value::Sequence(vec!["one".into(), "two".into()]))
    );
    assert!(seq.fields().is_empty());
    assert!(seq.diagnostics().is_empty());
}

#[test]
fn fence_whitespace_rules_and_opens_frontmatter_parity() {
    for (source, label) in [
        ("---   \ntitle: hello\n---\nbody\n", "loose opener"),
        ("---\ttitle\n", "not a fence at all"),
        ("---\ntitle: hello\n---   \nbody\n", "loose closer"),
        (
            "---\t\ntitle: hello\n---\t\nbody\n",
            "both loose, with tabs",
        ),
        (
            "---\r\ntitle: hello\r\n--- \r\nbody\r\n",
            "loose CRLF closer",
        ),
    ] {
        let document = Document::parse(source);
        if label == "not a fence at all" {
            assert_eq!(document.frontmatter(), None, "{label}");
            continue;
        }
        assert_eq!(
            document.frontmatter(),
            Some(&Value::Map([("title", "hello")].into_iter().collect())),
            "{label}"
        );
        assert!(document.diagnostics().is_empty(), "{label}");
        assert!(document.body().starts_with("body"), "{label}");
    }

    for non_block in [
        "----\ntitle: hello\n---\n",
        "--- x\ntitle: hello\n---\n",
        "---\ntitle: hello\n--- x\n",
    ] {
        assert!(!matches!(
            Document::parse(non_block).frontmatter(),
            Some(Value::Map(_))
        ));
    }

    for opening in [
        "---\n",
        "---\r\nbody",
        "---\rbody",
        "--- \t\ntitle: t\n---\n",
        "\u{feff}---\n---\n",
        "---\nunclosed\n",
    ] {
        assert!(opens_frontmatter(opening), "{opening:?}");
        let parsed = Document::parse(opening);
        assert!(
            parsed.frontmatter_range().is_some()
                || codes(&parsed).contains(&"frontmatter-unclosed"),
            "{opening:?}"
        );
    }
    for plain in [
        "",
        "---",
        "----\n",
        "--- x\n",
        " ---\n",
        "body\n---\n",
        "\u{feff}body\n",
    ] {
        assert!(!opens_frontmatter(plain), "{plain:?}");
    }
}

#[test]
fn unclosed_malformed_and_oversized_refusal_states_and_accounts() {
    let unclosed_src = "---\ntitle: hello\n# heading (no close)\n";
    let unclosed = Document::parse(unclosed_src);
    assert_eq!(codes(&unclosed), ["frontmatter-unclosed"]);
    assert_eq!(unclosed.frontmatter(), None);
    assert_eq!(unclosed.frontmatter_range(), None);
    assert_eq!(unclosed.body(), unclosed_src);
    assert_eq!(unclosed.body_start(), 0);
    assert_eq!(unclosed.frontmatter_refusal().unwrap().problem(), None);

    let malformed = Document::parse("---\ntitle: : :\n---\n# body\n");
    assert_eq!(codes(&malformed), ["frontmatter-parse-failed"]);
    assert_eq!(malformed.frontmatter(), None);
    assert_eq!(malformed.frontmatter_range(), Some(4..15));
    assert_eq!(malformed.body(), "# body\n");
    assert!(malformed.diagnostics()[0].detail.is_some());
    assert!(
        malformed
            .frontmatter_refusal()
            .unwrap()
            .problem()
            .is_some_and(|p| !p.is_empty())
    );

    let oversized_block = block_of(norn_text::FRONTMATTER_MAX_BYTES * 2);
    let oversized_src = document_of(&oversized_block);
    let oversized = Document::parse(&oversized_src);
    let problem = oversized
        .frontmatter_refusal()
        .unwrap()
        .problem()
        .expect("size refusal problem");
    assert!(problem.contains(&oversized_block.len().to_string()));
    assert!(problem.contains(&norn_text::FRONTMATTER_MAX_BYTES.to_string()));

    let over_one = document_of(&block_of(norn_text::FRONTMATTER_MAX_BYTES + 1));
    for (source, expected) in [
        ("# heading\n", None),
        ("---\ntitle: hello\n---\n# body\n", None),
        ("---\ntitle: !!str hello\n---\n# body\n", None),
        (unclosed_src, Some(DiagnosticCode::FrontmatterUnclosed)),
        (
            "---\ntitle: : :\n---\n# body\n",
            Some(DiagnosticCode::FrontmatterParseFailed),
        ),
        (over_one.as_str(), Some(DiagnosticCode::FrontmatterTooLarge)),
    ] {
        let doc = Document::parse(source);
        let refusal = doc.frontmatter_refusal();
        assert_eq!(refusal.map(BlockRefusal::code), expected);
        assert_eq!(
            refusal.is_some(),
            doc.diagnostics().iter().any(|n| n.code.refuses_the_block())
        );
        if refusal.is_some() {
            assert_eq!(doc.frontmatter(), None);
        }
    }
}

#[test]
fn duplicate_keys_plain_tagged_nested_merged_and_large_blocks() {
    let plain = posture("---\nk: 1\nk: 2\n---\nbody\n");
    assert_eq!(plain.0, Some("unreadable"));
    assert_eq!(plain.1, ["frontmatter-parse-failed"]);
    assert!(!plain.2);
    assert_eq!(plain.3, "body\n");
    assert_eq!(
        refusal_account("---\nk: 1\nk: 2\n---\nbody\n"),
        "duplicate entry with key \"k\""
    );

    for spelling in [
        "---\n!x k: 1\nk: 2\n---\nbody\n",
        "---\nk: 1\n!x k: 2\n---\nbody\n",
        "---\n!x k: 1\n!y k: 2\n---\nbody\n",
    ] {
        assert_eq!(posture(spelling), plain, "{spelling:?}");
        assert_eq!(
            refusal_account(spelling),
            "duplicate entry with key \"k\"",
            "{spelling:?}"
        );
    }

    // Parser-refused duplicates carry line info; tag-collapsed duplicates carry path only.
    for (plain_src, tagged_src) in [
        (
            "---\n# a note\nk: 1\nk: 2\n---\nbody\n",
            "---\n# a note\n!x k: 1\nk: 2\n---\nbody\n",
        ),
        (
            "---\nouter:\n  k: 1\n  k: 2\n---\nbody\n",
            "---\nouter:\n  !x k: 1\n  k: 2\n---\nbody\n",
        ),
        (
            "---\nlist:\n  - k: 1\n    k: 2\n---\nbody\n",
            "---\nlist:\n  - !x k: 1\n    k: 2\n---\nbody\n",
        ),
    ] {
        assert_eq!(posture(plain_src), posture(tagged_src));
        let (placed, unplaced) = (refusal_account(plain_src), refusal_account(tagged_src));
        assert!(placed.starts_with(&unplaced));
        assert!(placed.contains(" at line "));
        assert!(!unplaced.contains(" at line "));
    }

    // Nested and merge-contributed duplicates report path.
    for (source, expected) in [
        (
            "---\nouter:\n  !x k: 1\n  k: 2\n---\nbody\n",
            "outer: duplicate entry with key \"k\"",
        ),
        (
            "---\nbase: &b\n  k: 1\nout:\n  <<: *b\n  !x k: 2\n---\nbody\n",
            "out: duplicate entry with key \"k\"",
        ),
        (
            "---\nlist:\n  - !x k: 1\n    k: 2\n---\nbody\n",
            "list[0]: duplicate entry with key \"k\"",
        ),
    ] {
        let doc = Document::parse(source);
        assert_eq!(
            doc.frontmatter_refusal(),
            Some(&BlockRefusal::Unreadable {
                problem: expected.to_string()
            })
        );
        assert_eq!(codes(&doc), ["frontmatter-parse-failed"]);
        assert_eq!(doc.frontmatter(), None);
        assert_eq!(doc.body(), "body\n");
    }

    // Collapse refusal emits only the refusal diagnostic, suppressing strip notes.
    for source in [
        "---\na: !x 1\nk: 1\n!y k: 2\n---\nbody\n",
        "---\n1: dropped\nk: 1\n!y k: 2\n---\nbody\n",
    ] {
        assert_eq!(
            codes(&Document::parse(source)),
            ["frontmatter-parse-failed"]
        );
    }

    // Large mapping (past hash threshold) applies the same uniqueness check.
    let mut many = String::from("---\n");
    for index in 0..24 {
        many.push_str(&format!("k{index}: {index}\n"));
    }
    many.push_str("!x k7: 99\n---\nbody\n");
    assert_eq!(posture(&many), posture("---\nk: 1\n!x k: 2\n---\nbody\n"));
    assert_eq!(refusal_account(&many), "duplicate entry with key \"k7\"");
}

#[test]
fn tagged_keys_and_tags_inside_dropped_entries() {
    let source = "---\n!x k: 1\nother: 2\n---\nbody\n";
    let document = Document::parse(source);
    assert_eq!(document.frontmatter_refusal(), None);
    let map = map_of(source);
    assert_eq!(map.get("k"), Some(&Value::Int(1)));
    assert_eq!(map.get("other"), Some(&Value::Int(2)));
    let stripped = document
        .diagnostics()
        .iter()
        .find(|note| note.code == DiagnosticCode::FrontmatterTagStripped)
        .expect("strip diagnostic");
    assert_eq!(stripped.detail.as_deref(), Some("`!x` on a key at `k`"));

    for dropped in [
        "---\n!x 1: v\nother: 2\n---\nbody\n",
        "---\n1: !y v\nother: 2\n---\nbody\n",
        "---\n!x 1: !y v\nother: 2\n---\nbody\n",
    ] {
        let doc = Document::parse(dropped);
        assert_eq!(doc.frontmatter_refusal(), None);
        assert_eq!(
            codes(&doc),
            ["frontmatter-non-string-key", "frontmatter-not-editable"]
        );
        assert_eq!(
            doc.frontmatter(),
            Some(&Value::Map([("other", 2)].into_iter().collect()))
        );
    }
}

#[test]
fn frontmatter_byte_bound_exact_edge_splitting_and_pathological_refusal() {
    // At the bound: parses cleanly and splits every key in document order.
    let at_bound_block = block_of(norn_text::FRONTMATTER_MAX_BYTES);
    let at_bound_src = document_of(&at_bound_block);
    let at_bound = Document::parse(&at_bound_src);
    assert!(at_bound.diagnostics().is_empty());
    let keys: Vec<&str> = match at_bound.frontmatter() {
        Some(Value::Map(map)) => map.keys().collect(),
        other => panic!("expected mapping, got {other:?}"),
    };
    assert!(keys.len() > 900);
    assert_eq!(
        at_bound
            .fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        keys
    );
    assert!(at_bound.field_texts().is_empty());
    let last = at_bound.fields().last().unwrap();
    assert_eq!(&at_bound_src[last.value_range.clone().unwrap()], "1");

    // One byte past the bound and 2x the bound: refused with range, body, and detail intact.
    let over_one_src = document_of(&block_of(norn_text::FRONTMATTER_MAX_BYTES + 1));
    let over_one = Document::parse(&over_one_src);
    assert_eq!(codes(&over_one), ["frontmatter-too-large"]);
    assert_eq!(over_one.frontmatter(), None);

    let big_block = block_of(norn_text::FRONTMATTER_MAX_BYTES * 2);
    let big_src = document_of(&big_block);
    let big = Document::parse(&big_src);
    assert_eq!(codes(&big), ["frontmatter-too-large"]);
    assert_eq!(big.frontmatter_range(), Some(4..4 + big_block.len()));
    assert_eq!(big.body(), "# body\n");
    let detail = big.diagnostics()[0].detail.clone().unwrap();
    assert!(detail.contains(&big_block.len().to_string()));
    assert!(detail.contains(&norn_text::FRONTMATTER_MAX_BYTES.to_string()));

    // Pathological unclosed flow nest past the bound is refused without parsing (< 1s);
    // under the bound it is parsed and diagnosed as malformed YAML.
    let pathological = document_of(&unclosed_flow_nest(100 * 1024));
    let start = std::time::Instant::now();
    let refused = Document::parse(&pathological);
    let elapsed = start.elapsed();
    assert_eq!(codes(&refused), ["frontmatter-too-large"]);
    assert_eq!(refused.frontmatter(), None);
    assert_eq!(refused.body(), "# body\n");
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "refused block took {elapsed:?}"
    );

    let small_bad_src = document_of(&unclosed_flow_nest(1024));
    let small_bad = Document::parse(&small_bad_src);
    assert_eq!(codes(&small_bad), ["frontmatter-parse-failed"]);
    assert_eq!(small_bad.frontmatter(), None);
}

#[test]
fn byte_order_mark_with_and_without_frontmatter() {
    let with_fm = "\u{feff}---\ntitle: hello\n---\n# body\n";
    let doc = Document::parse(with_fm);
    assert!(doc.has_byte_order_mark());
    assert_eq!(
        doc.frontmatter(),
        Some(&Value::Map([("title", "hello")].into_iter().collect()))
    );
    assert_eq!(doc.frontmatter_range(), Some(7..20));
    assert_eq!(&with_fm[7..20], "title: hello\n");
    assert_eq!(&with_fm[doc.body_start()..], "# body\n");
    assert!(doc.diagnostics().is_empty());

    let no_fm = "\u{feff}# just a heading\n";
    let plain = Document::parse(no_fm);
    assert!(plain.has_byte_order_mark());
    assert_eq!(plain.frontmatter(), None);
    assert_eq!(plain.frontmatter_range(), None);
    assert_eq!(plain.body(), no_fm);
    assert_eq!(plain.body_start(), 0);
}

#[test]
fn value_model_shapes_key_order_non_finite_floats_and_yaml_1_2_schema() {
    let map = map_of(
        "---\nnothing:\nflag: true\ncount: 3\nratio: 1.5\nname: text\nlist:\n  - a\nnested:\n  \
         inner: x\n---\n",
    );
    assert_eq!(map.get("nothing"), Some(&Value::Null));
    assert_eq!(map.get("flag"), Some(&Value::Bool(true)));
    assert_eq!(map.get("count"), Some(&Value::Int(3)));
    assert_eq!(map.get("ratio"), Some(&Value::Float(1.5)));
    assert_eq!(map.get("name"), Some(&Value::String("text".into())));
    assert_eq!(map.get("list"), Some(&Value::Sequence(vec!["a".into()])));
    assert_eq!(
        map.get("nested"),
        Some(&Value::Map([("inner", "x")].into_iter().collect()))
    );

    let ordered = map_of("---\nzebra: 1\nalpha: 2\nmiddle: 3\n---\n");
    assert_eq!(
        ordered.keys().collect::<Vec<_>>(),
        ["zebra", "alpha", "middle"]
    );

    let non_finite = map_of("---\na: .nan\nb: .inf\nc: -.inf\n---\n");
    assert!(matches!(non_finite.get("a"), Some(Value::Float(f)) if f.is_nan()));
    assert_eq!(non_finite.get("b"), Some(&Value::Float(f64::INFINITY)));
    assert_eq!(non_finite.get("c"), Some(&Value::Float(f64::NEG_INFINITY)));

    for (written, expected) in [
        ("no", Value::String("no".into())),
        ("yes", Value::String("yes".into())),
        ("on", Value::String("on".into())),
        ("off", Value::String("off".into())),
        ("y", Value::String("y".into())),
        ("n", Value::String("n".into())),
        ("Y", Value::String("Y".into())),
        ("TrUe", Value::String("TrUe".into())),
        ("12:34:56", Value::String("12:34:56".into())),
        ("0777", Value::String("0777".into())),
        ("1_000", Value::String("1_000".into())),
        ("2026-07-29", Value::String("2026-07-29".into())),
        ("true", Value::Bool(true)),
        ("True", Value::Bool(true)),
        ("TRUE", Value::Bool(true)),
        ("false", Value::Bool(false)),
        ("null", Value::Null),
        ("~", Value::Null),
        ("42", Value::Int(42)),
        ("-42", Value::Int(-42)),
        ("0x1f", Value::Int(31)),
        ("0o17", Value::Int(15)),
        ("1e3", Value::Float(1000.0)),
        ("1.5", Value::Float(1.5)),
        (".inf", Value::Float(f64::INFINITY)),
    ] {
        assert_eq!(
            map_of(&format!("---\na: {written}\n---\n")).get("a"),
            Some(&expected),
            "reading {written:?}"
        );
    }
}

#[test]
fn integer_three_rung_ladder() {
    for (written, expected) in [
        ("9223372036854775807", Value::Int(i64::MAX)),
        ("-9223372036854775808", Value::Int(i64::MIN)),
    ] {
        let source = format!("---\na: {written}\n---\n");
        let doc = Document::parse(&source);
        assert!(codes(&doc).is_empty(), "reading {written:?}");
        assert_eq!(
            doc.frontmatter().and_then(Value::as_map).unwrap().get("a"),
            Some(&expected)
        );
    }
    for written in ["9223372036854775808", "18446744073709551615"] {
        let source = format!("---\na: {written}\n---\n");
        let doc = Document::parse(&source);
        assert_eq!(codes(&doc), ["frontmatter-integer-out-of-range"]);
        assert!(matches!(
            doc.frontmatter()
                .and_then(Value::as_map)
                .and_then(|m| m.get("a")),
            Some(Value::Float(_))
        ));
    }
    for written in ["18446744073709551616", "-9223372036854775809"] {
        let source = format!("---\na: {written}\n---\n");
        let doc = Document::parse(&source);
        assert_eq!(codes(&doc), ["frontmatter-parse-failed"]);
        assert_eq!(doc.frontmatter(), None);
    }
}

#[test]
fn non_string_keys_explicit_tags_and_core_schema_tags() {
    let dropped = Document::parse("---\n1: x\ntrue: y\nname: z\n---\n");
    assert_eq!(
        dropped.frontmatter(),
        Some(&Value::Map([("name", "z")].into_iter().collect()))
    );
    assert_eq!(
        codes(&dropped),
        [
            "frontmatter-non-string-key",
            "frontmatter-non-string-key",
            "frontmatter-not-editable"
        ]
    );
    assert!(dropped.fields().is_empty());

    let seq_null = Document::parse("---\n[a, b]: x\n~: v\nname: z\n---\n");
    assert_eq!(
        seq_null.frontmatter(),
        Some(&Value::Map([("name", "z")].into_iter().collect()))
    );
    assert_eq!(
        seq_null
            .diagnostics()
            .iter()
            .filter(|d| d.code == DiagnosticCode::FrontmatterNonStringKey)
            .count(),
        2
    );

    let tagged = Document::parse("---\na: !foo bar\n---\n");
    assert_eq!(
        tagged.frontmatter(),
        Some(&Value::Map([("a", "bar")].into_iter().collect()))
    );
    assert_eq!(codes(&tagged), ["frontmatter-tag-stripped"]);
    assert_eq!(tagged.field("a").unwrap().value_range, None);

    let core = Document::parse("---\na: !!str 5\n---\n");
    assert_eq!(
        core.frontmatter(),
        Some(&Value::Map([("a", "5")].into_iter().collect()))
    );
    assert!(core.diagnostics().is_empty());
}

#[test]
fn anchors_aliases_and_merge_expansion_order_and_nesting() {
    let aliased = Document::parse("---\na: &x 1\nb: *x\n---\n");
    assert_eq!(
        aliased.frontmatter(),
        Some(&Value::Map(
            [("a", Value::Int(1)), ("b", Value::Int(1))]
                .into_iter()
                .collect()
        ))
    );
    assert!(aliased.diagnostics().is_empty());
    assert_eq!(aliased.field("a").unwrap().value_range, None);
    assert_eq!(aliased.field("b").unwrap().value_range, None);

    // Merge preserves explicit key order, explicit keys win, contributed keys append.
    let merged = map_of("---\nb: &m {x: 1}\n<<: *m\nx: 2\np: 3\nq: 4\nr: 5\n---\n");
    assert_eq!(merged.keys().collect::<Vec<_>>(), ["b", "x", "p", "q", "r"]);
    assert_eq!(merged.get("x"), Some(&Value::Int(2)));

    let contributed = map_of("---\nbase: &m {y: 1, z: 2}\n<<: *m\na: 3\n---\n");
    assert_eq!(
        contributed.keys().collect::<Vec<_>>(),
        ["base", "a", "y", "z"]
    );

    let reemit_map = map_of("---\n<<: {a: 1}\nb: 2\nc: 3\n---\n");
    assert_eq!(reemit_map.keys().collect::<Vec<_>>(), ["b", "c", "a"]);
    assert_eq!(
        render_document(&reemit_map, "body\n", LineEnding::Lf),
        Ok("---\nb: 2\nc: 3\na: 1\n---\nbody\n".to_string())
    );

    // Nested and chained merges expand child-first with no phantom `<<`.
    let nested = map_of("---\nbase: &b\n  a: 1\nouter:\n  <<: *b\n  c: 3\n---\n");
    assert_eq!(
        nested.get("outer"),
        Some(&Value::Map(
            [("c", Value::Int(3)), ("a", Value::Int(1))]
                .into_iter()
                .collect()
        ))
    );

    let chained =
        map_of("---\ninner: &i\n  p: 1\nmid: &m\n  <<: *i\n  q: 2\ntitle: t\n<<: *m\n---\n");
    assert_eq!(
        chained.keys().collect::<Vec<_>>(),
        ["inner", "mid", "title", "q", "p"]
    );
}

#[test]
fn merge_directives_refusals_resolved_properties_and_neighbour_boundaries() {
    // Non-mapping merge and tagged merge refuse the block.
    let bad_merge = Document::parse("---\n<<: 1\ntitle: t\n---\n");
    assert_eq!(codes(&bad_merge), ["frontmatter-parse-failed"]);
    assert_eq!(bad_merge.frontmatter(), None);

    for tagged_merge in [
        "---\nbase: &b\n  x: 1\n!x <<: *b\n---\nbody\n",
        "---\nbase: &b\n  x: 1\nouter:\n  !x <<: *b\n---\nbody\n",
    ] {
        let doc = Document::parse(tagged_merge);
        assert_eq!(
            doc.frontmatter_refusal(),
            Some(&BlockRefusal::Unreadable {
                problem: "a merge key carries no tag, but this one is written `!x <<`".to_string()
            })
        );
        assert_eq!(codes(&doc), ["frontmatter-parse-failed"]);
        assert_eq!(doc.frontmatter(), None);
        assert_eq!(doc.body(), "body\n");
    }

    // Standard-tagged or anchored merge keys fold like bare `<<` and bound neighbours.
    let bare = "---\nanchor: &b\n  keep: 1\nkeep: 0\nbase: 5\n<<: *b\n---\nbody\n";
    for key in [
        "!!merge <<",
        "!!str <<",
        "!<tag:yaml.org,2002:merge> <<",
        "!!merge \"<<\"",
        "!!str \"<<\"",
        "!!str '<<'",
        "&m <<",
        "&m !!str <<",
        "!!str &m <<",
    ] {
        let source = bare.replace("\n<<: *b", &format!("\n{key}: *b"));
        let doc = Document::parse(&source);
        assert_eq!(doc.frontmatter_refusal(), None, "{source:?}");
        assert!(!doc.fields().iter().any(|f| f.name == "<<"));
        assert_eq!(
            doc.remove_field("base"),
            Ok(source.replace("base: 5\n", "")),
            "{source:?}"
        );
    }

    // Quoted key that looks like a tagged directive is an ordinary field.
    let quoted_src = "---\n\"!!merge <<\": v\nbase: 5\n---\nbody\n";
    let quoted = Document::parse(quoted_src);
    assert_eq!(
        quoted
            .fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["!!merge <<", "base"]
    );
    assert_eq!(
        quoted.remove_field("base"),
        Ok("---\n\"!!merge <<\": v\n---\nbody\n".to_string())
    );

    // Merge line is never absorbed into the preceding field's range.
    let bounded_src = "---\nbase: &b {title: x}\n<<: *b\ntitle: t\n---\n";
    let bounded = Document::parse(bounded_src);
    assert_eq!(
        &bounded_src[bounded.field("base").unwrap().line_range.clone()],
        "base: &b {title: x}\n"
    );
    assert!(!bounded.fields().iter().any(|f| f.name == "<<"));

    // A merge introducing a new key leaves fields empty and diagnoses frontmatter-not-editable.
    let expanded = Document::parse("---\n<<: {a: 1}\nb: 2\n---\n");
    assert_eq!(codes(&expanded), ["frontmatter-not-editable"]);
    assert!(expanded.fields().is_empty());
    let exp_map = expanded.frontmatter().and_then(Value::as_map).unwrap();
    assert!(!exp_map.contains_key("<<"));
    assert_eq!(exp_map.get("a"), Some(&Value::Int(1)));
}

#[test]
fn column_zero_fence_inside_block_scalar_truncates_unless_indented() {
    let unindented = Document::parse("---\ntext: |\n  one\n---\n  two\nother: x\n---\nbody\n");
    assert_eq!(
        unindented.frontmatter(),
        Some(&Value::Map(
            [("text", Value::String("one\n".into()))]
                .into_iter()
                .collect()
        ))
    );
    assert_eq!(unindented.body(), "  two\nother: x\n---\nbody\n");
    assert!(unindented.diagnostics().is_empty());

    let indented = Document::parse("---\ntext: |\n  one\n  ---\n  two\n---\nbody\n");
    assert_eq!(
        indented.frontmatter(),
        Some(&Value::Map(
            [("text", Value::String("one\n---\ntwo\n".into()))]
                .into_iter()
                .collect()
        ))
    );
}

#[test]
fn scalar_value_spans_comments_hashes_colons_and_multibyte() {
    assert_eq!(
        styles("---\nplain: hello world\nsingle: 'it''s'\ndouble: \"a\\tb\"\n---\n"),
        [
            (
                "plain".into(),
                ValueStyle::Plain,
                Some("hello world".into())
            ),
            (
                "single".into(),
                ValueStyle::SingleQuoted,
                Some("'it''s'".into())
            ),
            (
                "double".into(),
                ValueStyle::DoubleQuoted,
                Some("\"a\\tb\"".into())
            ),
        ]
    );
    assert_eq!(
        styles("---\ntitle: hello   # a note\n---\n"),
        [("title".into(), ValueStyle::Plain, Some("hello".into()))]
    );
    assert_eq!(
        styles("---\ntitle: a#b\ntime: 12:30\nuni: héllo wörld\n---\n"),
        [
            ("title".into(), ValueStyle::Plain, Some("a#b".into())),
            ("time".into(), ValueStyle::Plain, Some("12:30".into())),
            ("uni".into(), ValueStyle::Plain, Some("héllo wörld".into())),
        ]
    );
}

#[test]
fn structural_values_decline_value_spans_and_keep_entry_line_ranges() {
    for (source, expected) in [
        ("---\nk: |\n  literal\n---\n", ValueStyle::BlockLiteral),
        ("---\nk: |+\n  literal\n---\n", ValueStyle::BlockLiteral),
        ("---\nk: >\n  folded\n---\n", ValueStyle::BlockFolded),
        ("---\nk: >-\n  folded\n---\n", ValueStyle::BlockFolded),
        ("---\nk: [a, b]\n---\n", ValueStyle::FlowSequence),
        ("---\nk: {a: 1}\n---\n", ValueStyle::FlowMapping),
        ("---\nk:\n  - a\n---\n", ValueStyle::BlockSequence),
        ("---\nk:\n  a: 1\n---\n", ValueStyle::BlockMapping),
    ] {
        let document = Document::parse(source);
        let field = document.field("k").expect("the key stays visible");
        assert_eq!(field.style, expected, "for {source:?}");
        assert_eq!(field.value_range, None, "for {source:?}");
        assert_eq!(
            &source[field.line_range.clone()],
            &source[4..source.len() - 4]
        );
    }
}

#[test]
fn null_token_commented_stub_quoted_keys_comments_and_indented_lines() {
    let source = "---\nexplicit: ~\ncommented: # nothing here\n---\n";
    let document = Document::parse(source);
    assert_eq!(
        document
            .field("explicit")
            .unwrap()
            .value_range
            .clone()
            .map(|r| &source[r]),
        Some("~")
    );
    let commented = document.field("commented").unwrap();
    assert_eq!(commented.style, ValueStyle::EmptyValue);
    let range = commented.value_range.clone().expect("insertion point");
    assert_eq!(&source[range.clone()], "");
    assert_eq!(&source[..range.start], "---\nexplicit: ~\ncommented:");
    assert_eq!(
        document.set_field("commented", &Value::String("draft".into())),
        Ok("---\nexplicit: ~\ncommented: draft # nothing here\n---\n".to_string())
    );

    // Quoted keys are visible under parsed names; numeric keys are dropped cleanly.
    for (src, name) in [
        ("---\n\"key with spaces\": 1\n---\n", "key with spaces"),
        ("---\n'it''s': 1\n---\n", "it's"),
        ("---\n123: 1\n---\n", "123"),
    ] {
        let doc = Document::parse(src);
        if let Some(Value::Map(map)) = doc.frontmatter()
            && map.contains_key(name)
        {
            assert!(doc.field(name).is_some(), "for {src:?}");
        }
    }

    // Column-0 comments and indented lines are never top-level keys.
    assert_eq!(
        Document::parse("---\n# not: a key\ntitle: hello\nouter:\n  inner: 1\n---\n")
            .fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["title", "outer"]
    );
}

// An alias reads the most recent node with its anchor (YAML 1.2.2, section
// 7.1). Each block below reuses a name and then anchors a third node, which
// must not change what the reused name reads.

#[test]
fn an_alias_reads_the_most_recent_scalar_of_a_reused_anchor() {
    let map = map_of("---\na: &x 1\nb: &x 2\nc: *x\nd: &y 3\n---\n");
    assert_eq!(map.get("c"), Some(&Value::Int(2)));
}

#[test]
fn an_alias_reads_the_most_recent_list_of_a_reused_anchor() {
    let map = map_of("---\na: &x [1]\nb: &x [2]\nc: *x\nd: &y [3]\n---\n");
    assert_eq!(map.get("c"), Some(&Value::Sequence(vec![Value::Int(2)])));
}

#[test]
fn an_alias_reads_the_most_recent_mapping_of_a_reused_anchor() {
    let map = map_of("---\na: &x {k: 1}\nb: &x {k: 2}\nc: *x\nd: &y {k: 3}\n---\n");
    assert_eq!(
        map.get("c"),
        Some(&Value::Map([("k", Value::Int(2))].into_iter().collect()))
    );
}
