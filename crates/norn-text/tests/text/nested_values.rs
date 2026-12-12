//! Writing the whole value tree: maps, lists of maps and lists of lists,
//! comment detection, nested list push/pop, idempotence, and bound checks.

use norn_text::{
    Document, EditError, FRONTMATTER_MAX_BYTES, LineEnding, Mapping, Value, frontmatter_reads_back,
    render_document,
};

fn map<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Map(entries.into_iter().collect())
}

fn list<const N: usize>(items: [Value; N]) -> Value {
    Value::Sequence(items.into())
}

fn set(source: &str, field: &str, value: &Value) -> Result<String, EditError> {
    Document::parse(source).set_field(field, value)
}

fn read(document: &str, field: &str) -> Value {
    Document::parse(document)
        .frontmatter()
        .and_then(Value::as_map)
        .and_then(|fields| fields.get(field))
        .cloned()
        .unwrap_or_else(|| panic!("{field:?} reads back from {document:?}"))
}

fn comment_lost(field: &str) -> Result<String, EditError> {
    Err(EditError::CommentWouldBeLost {
        field: field.into(),
    })
}

const AWKWARD: &[&str] = &[
    "",
    " lead",
    "trail ",
    "a: b",
    "a:",
    "#x",
    "a #b",
    "- y",
    "-",
    "? q",
    "[x",
    "{x",
    "x]",
    "'q'",
    "\"q\"",
    "it's",
    "two\nlines",
    "tab\there",
    "---",
    "...",
    "%x",
    "@x",
    "`x",
    "*x",
    "&x",
    "!x",
    "|",
    ">",
    "null",
    "~",
    "true",
    "1",
    "1.5",
    "0x1F",
    ".nan",
    "\u{85}nel",
];

const PEOPLE: &str = "---\ntitle: t\npeople:\n- name: ada # first\n  role: author\n# between\n- name: bo\n  # inside\n  role: editor\nafter: x\n---\nbody\n";

#[test]
fn rendering_nested_maps_lists_empty_collections_and_quoted_keys() {
    let nested_map: Mapping = [(
        "meta",
        map([
            ("author", "ada".into()),
            ("draft", map([("rev", Value::Int(2))])),
        ]),
    )]
    .into_iter()
    .collect();
    assert_eq!(
        render_document(&nested_map, "", LineEnding::Lf),
        Ok("---\nmeta:\n  author: ada\n  draft:\n    rev: 2\n---\n".to_string())
    );

    let list_of_maps: Mapping = [(
        "people",
        list([
            map([("name", "ada".into()), ("role", "author".into())]),
            map([("name", "bo".into())]),
        ]),
    )]
    .into_iter()
    .collect();
    assert_eq!(
        render_document(&list_of_maps, "", LineEnding::Lf),
        Ok("---\npeople:\n  - name: ada\n    role: author\n  - name: bo\n---\n".to_string())
    );

    let grid: Mapping = [(
        "grid",
        list([list(["a".into(), "b".into()]), list([list(["c".into()])])]),
    )]
    .into_iter()
    .collect();
    let grid_doc = render_document(&grid, "", LineEnding::Lf).expect("grid");
    assert_eq!(grid_doc, "---\ngrid:\n  - - a\n    - b\n  - - - c\n---\n");
    assert_eq!(read(&grid_doc, "grid"), grid.get("grid").cloned().unwrap());

    let empties: Mapping = [
        ("none", list([])),
        ("nothing", map([])),
        ("inner", map([("none", list([])), ("nothing", map([]))])),
        ("items", list([list([]), map([])])),
    ]
    .into_iter()
    .collect();
    let empty_doc = render_document(&empties, "", LineEnding::Lf).expect("empty collections");
    assert_eq!(
        empty_doc,
        "---\nnone: []\nnothing: {}\ninner:\n  none: []\n  nothing: {}\nitems:\n  - []\n  - {}\n---\n"
    );
    assert!(frontmatter_reads_back(&empty_doc, &Value::Map(empties)));

    let inner: Mapping = ["a: b", "#x", "- y", "", "null", "1", "plain"]
        .into_iter()
        .map(|key| (key, Value::String(format!("v{key}"))))
        .collect();
    let quoted_keys: Mapping = [
        ("meta", Value::Map(inner.clone())),
        ("rows", list([Value::Map(inner)])),
    ]
    .into_iter()
    .collect();
    let quoted_doc = render_document(&quoted_keys, "", LineEnding::Lf).expect("quoted keys");
    assert!(quoted_doc.contains("\n  plain: vplain\n") && quoted_doc.contains("\n  'a: b': "));
    assert!(frontmatter_reads_back(
        &quoted_doc,
        &Value::Map(quoted_keys)
    ));
}

#[test]
fn setting_and_replacing_map_and_scalar_fields() {
    assert_eq!(
        set(
            "---\ntitle: t # kept\n---\nbody\n",
            "meta",
            &map([
                ("k", "v".into()),
                ("rows", list([map([("a", Value::Int(1))])]))
            ])
        ),
        Ok("---\ntitle: t # kept\nmeta:\n  k: v\n  rows:\n    - a: 1\n---\nbody\n".to_string())
    );

    let block_map = "---\ntitle: 'x' # kept\nmeta:\n    old: 1\n    deeper:\n      - a\n# standing\nafter: \"y\"\n---\nbody\n";
    assert_eq!(
        set(block_map, "meta", &map([("new", "v".into())])),
        Ok(
            "---\ntitle: 'x' # kept\nmeta:\n  new: v\n# standing\nafter: \"y\"\n---\nbody\n"
                .to_string()
        )
    );
    assert_eq!(
        set(
            "---\nmeta: {a: 1}\nafter: y\n---\n",
            "meta",
            &map([("b", Value::Int(2))])
        ),
        Ok("---\nmeta:\n  b: 2\nafter: y\n---\n".to_string())
    );

    assert_eq!(
        set(
            "---\nmeta:\n  k: v\nafter: y\n---\n",
            "meta",
            &"flat".into()
        ),
        Ok("---\nmeta: flat\nafter: y\n---\n".to_string())
    );
    assert_eq!(
        set(
            "---\nmeta: flat\nafter: y\n---\n",
            "meta",
            &map([("k", "v".into())])
        ),
        Ok("---\nmeta:\n  k: v\nafter: y\n---\n".to_string())
    );
}

#[test]
fn comment_detection_refuses_whole_entry_and_list_rewrites_after_quotes_and_block_scalars() {
    for source in [
        "---\nmeta: # about\n  k: v\n---\n",
        "---\nmeta:\n  k: v # why\n---\n",
        "---\nmeta:\n  # inside\n  k: v\n---\n",
        "---\nmeta: {k: v} # why\n---\n",
    ] {
        assert_eq!(
            set(source, "meta", &map([("k", "w".into())])),
            comment_lost("meta"),
            "for {source:?}"
        );
    }

    for (source, field, value) in [
        (
            "---\nname: Lovelace, 'Ada # don't rename\nn: 1\n---\n",
            "name",
            map([("given", "Ada".into())]),
        ),
        (
            "---\nk: a - 'b # c'\nn: 1\n---\nbody\n",
            "k",
            list(["x".into()]),
        ),
        (
            "---\nk: a ? 'b # c'\nn: 1\n---\nbody\n",
            "k",
            list(["x".into()]),
        ),
        (
            "---\nk: a\n  'b # c'\nn: 1\n---\n",
            "k",
            map([("x", Value::Int(1))]),
        ),
        (
            "---\nmeta:\n  k: |\n    \"hello\n  # keep this \"\n  n: 1\nafter: x\n---\nbody\n",
            "meta",
            map([("n", Value::Int(2))]),
        ),
        (
            "---\nmeta:\n  k: hello - 'world # keep '\n  n: 1\n---\n",
            "meta",
            map([("n", Value::Int(2))]),
        ),
    ] {
        assert_eq!(
            set(source, field, &value),
            comment_lost(field),
            "for {source:?}"
        );
    }

    let flow = Document::parse("---\nk: [x, a - 'b] # c'\n---\n");
    assert_eq!(flow.push_to_list("k", &"y".into()), comment_lost("k"));
    assert_eq!(flow.pop_from_list("k", &"x".into()), comment_lost("k"));

    let aliased = Document::parse(
        "---\nrows:\n  - &x\n    k: |\n      \"hello\n    # keep this \"\n    n: 1\n  - *x\n---\n",
    );
    assert_eq!(
        aliased.push_to_list("rows", &map([("n", Value::Int(2))])),
        comment_lost("rows")
    );
    assert_eq!(
        aliased.pop_from_list(
            "rows",
            &map([("k", "\"hello\n".into()), ("n", Value::Int(1))])
        ),
        comment_lost("rows")
    );
}

#[test]
fn comment_detection_keep_chomping_unspaced_hashes_and_unicode_breaks() {
    let kept = "---\nk: |+\n    a\n  # c\n\nn: 1\n---\n";
    let z9 = map([("z", Value::Int(9))]);
    for (source, value) in [
        (kept, z9.clone()),
        (kept, list(["x".into(), list([])])),
        (
            "---\nk:\n  m: |+\n    a\n  # c\n\n  o: 1\nn: 1\n---\n",
            z9.clone(),
        ),
        ("---\nk: |+\n    a\n\n  # c\n\nn: 1\n---\n", z9.clone()),
        ("---\nk: [a]#c\nn: 1\n---\n", z9.clone()),
        ("---\nk: [a]#c\nn: 1\n---\n", "z".into()),
        ("---\nk: {a: 1}#c\nn: 1\n---\n", z9.clone()),
        ("---\nk: \"a\"#c\nn: 1\n---\n", z9.clone()),
        ("---\nk: 'a'#c\nn: 1\n---\n", z9.clone()),
        ("---\nk: [a,#c\n  b]\nn: 1\n---\n", z9.clone()),
        ("---\nk:\n  a: [1]#c\n---\n", z9.clone()),
        ("---\nk:\n  - \"a\"#c\n---\n", list(["x".into(), list([])])),
    ] {
        assert_eq!(
            set(source, "k", &value),
            comment_lost("k"),
            "for {source:?}"
        );
    }

    let flow = Document::parse("---\nk: [a, b]#c\n---\n");
    assert_eq!(flow.push_to_list("k", &"y".into()), comment_lost("k"));
    assert_eq!(flow.pop_from_list("k", &"a".into()), comment_lost("k"));
    let aliased = Document::parse("---\nk:\n  - &x {a: 1}#c\n  - *x\n---\n");
    assert_eq!(aliased.push_to_list("k", &"y".into()), comment_lost("k"));

    for line_break in ['\u{2028}', '\u{2029}', '\u{85}'] {
        let source = format!("---\nk:\n  a: 1 # c{line_break}  b: 2\nn: 1\n---\n");
        for value in [z9.clone(), "z".into()] {
            assert_eq!(
                set(&source, "k", &value),
                comment_lost("k"),
                "for {source:?} set to {value:?}"
            );
        }
    }
}

#[test]
fn bare_hash_and_content_hash_distinction_including_at_size_bound() {
    let value = map([("x", Value::Int(1))]);
    for source in [
        "---\nk: C#\nn: 1\n---\n",
        "---\nk:\n  - C#\nn: 1\n---\n",
        "---\nk: \"a #\n  b\"\nn: 1\n---\n",
        "---\nk: 'a # b'\nn: 1\n---\n",
        "---\nk: \"a # b\"\nn: 1\n---\n",
        "---\nk: 'it''s # here'\nn: 1\n---\n",
        "---\nk: [a#b, 'c # d']\nn: 1\n---\n",
        "---\nk: |\n  a\n  # not a comment\nn: 1\n---\n",
        "---\nk: a#b\nn: 1\n---\n",
        "---\nk:\n  - 'x '' # y'\nn: 1\n---\n",
        "---\nk: https://example.com/page#section\nn: 1\n---\n",
        "---\nk: [https://example.com/a#b, c#d]\nn: 1\n---\n",
    ] {
        assert_eq!(
            set(source, "k", &value),
            Ok("---\nk:\n  x: 1\nn: 1\n---\n".to_string()),
            "for {source:?}"
        );
    }

    for source in [
        "---\nk: [a] #\nn: 1\n---\n",
        "---\nk:\n  a: 1\n  #\n  b: 2\nn: 1\n---\n",
    ] {
        assert_eq!(
            set(source, "k", &value),
            comment_lost("k"),
            "for {source:?}"
        );
    }

    // Bare `#` comment detection still works on a block at FRONTMATTER_MAX_BYTES exactly.
    for (entry, val) in [
        ("k: [a]#\n", Value::from("z")),
        ("k: [a] #\n", Value::from("z")),
        ("k:\n  a: 1\n  #\n  b: 2\n", map([("z", Value::Int(9))])),
    ] {
        let unpadded = format!("{entry}pad: ''\n");
        let padding = "a".repeat(FRONTMATTER_MAX_BYTES - unpadded.len());
        let block = format!("{entry}pad: '{padding}'\n");
        assert_eq!(block.len(), FRONTMATTER_MAX_BYTES);
        let source = format!("---\n{block}---\n");
        assert!(Document::parse(&source).frontmatter().is_some());
        assert_eq!(set(&source, "k", &val), comment_lost("k"), "for {entry:?}");
    }
}

#[test]
fn awkward_nested_values_round_trip_through_set_and_crlf_render() {
    let strings: Mapping = AWKWARD
        .iter()
        .map(|text| (*text, Value::String((*text).to_string())))
        .collect();
    let items = Value::Sequence(AWKWARD.iter().map(|text| Value::from(*text)).collect());
    let scalars = list([
        Value::Null,
        Value::Bool(false),
        Value::Int(-7),
        Value::Float(-0.0),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::Float(1.0),
    ]);
    let table = [
        Value::Map(strings.clone()),
        map([("outer", map([("inner", Value::Map(strings.clone()))]))]),
        map([(
            "rows",
            list([
                Value::Map(strings.clone()),
                map([("deeper", list([map([("leaf", items.clone())])]))]),
            ]),
        )]),
        list([items.clone(), list([items.clone(), list([])])]),
        list([
            map([]),
            list([]),
            map([("a", map([]))]),
            list([list([map([])])]),
        ]),
        list([Value::Map(strings), scalars.clone(), "plain".into()]),
        map([("scalars", scalars), ("nothing", Value::Null)]),
    ];
    for value in &table {
        let source = "---\nbefore: 'b' # kept\nfield: [seed]\nafter: [a, b]\n---\nbody\n";
        let edited = set(source, "field", value)
            .unwrap_or_else(|error| panic!("setting {value:?}: {error}"));
        assert!(
            edited.starts_with("---\nbefore: 'b' # kept\n")
                && edited.ends_with("after: [a, b]\n---\nbody\n"),
            "setting {value:?} moved a neighbour: {edited:?}"
        );
        assert_eq!(&read(&edited, "field"), value);

        let fields: Mapping = [("field", value.clone())].into_iter().collect();
        let rendered = render_document(&fields, "", LineEnding::Crlf)
            .unwrap_or_else(|error| panic!("rendering {value:?}: {error}"));
        assert!(frontmatter_reads_back(&rendered, &Value::Map(fields)));
        assert!(!rendered.replace("\r\n", "").contains('\n'), "{rendered:?}");
    }
}

#[test]
fn pushing_and_popping_nested_items_in_block_lists_preserves_surrounding_bytes() {
    assert_eq!(
        Document::parse(PEOPLE).push_to_list(
            "people",
            &map([("name", "cy".into()), ("role", "reader".into())])
        ),
        Ok(PEOPLE.replace(
            "  role: editor\n",
            "  role: editor\n- name: cy\n  role: reader\n"
        ))
    );

    let ada = map([("name", "ada".into()), ("role", "author".into())]);
    assert_eq!(
        Document::parse(PEOPLE).pop_from_list("people", &ada),
        Ok(PEOPLE.replace("- name: ada # first\n  role: author\n", ""))
    );
    let bo = map([("name", "bo".into()), ("role", "editor".into())]);
    assert_eq!(
        Document::parse(PEOPLE).pop_from_list("people", &bo),
        Ok(PEOPLE.replace("- name: bo\n  # inside\n  role: editor\n", ""))
    );

    // Popping every map item leaves `[]` on the key line and preserves comments between items.
    let all_same = "---\nrows:\n  - k: v\n    n: 1\n  # between\n  - k: v\n    n: 1\n---\n";
    assert_eq!(
        Document::parse(all_same)
            .pop_from_list("rows", &map([("k", "v".into()), ("n", Value::Int(1))])),
        Ok("---\nrows: []\n  # between\n---\n".to_string())
    );
}

#[test]
fn pushing_nested_items_inherits_indent_terminator_and_block_style_on_flow_or_absent() {
    assert_eq!(
        Document::parse("---\r\nrows:\r\n    - a\r\n---\r\n").push_to_list(
            "rows",
            &map([("k", list(["v".into()])), ("n", Value::Int(1))])
        ),
        Ok(
            "---\r\nrows:\r\n    - a\r\n    - k:\r\n        - v\r\n      n: 1\r\n---\r\n"
                .to_string()
        )
    );
    assert_eq!(
        Document::parse("---\nrows: [a]\n---\n").push_to_list("rows", &list(["b".into()])),
        Ok("---\nrows:\n  - a\n  - - b\n---\n".to_string())
    );
    assert_eq!(
        Document::parse("---\ntitle: t\n---\n").push_to_list("rows", &map([("k", "v".into())])),
        Ok("---\ntitle: t\nrows:\n  - k: v\n---\n".to_string())
    );
}

#[test]
fn setting_field_to_its_own_value_is_byte_noop_even_with_comments_or_unsplittable_blocks() {
    let nested_src = "---\nmeta: # about\n    k: \"v\"   # why\n    rows: [ {a: 1}, [x] ]\nafter: y\n---\nbody\n";
    let held = map([
        ("k", "v".into()),
        (
            "rows",
            list([map([("a", Value::Int(1))]), list(["x".into()])]),
        ),
    ]);
    assert_eq!(set(nested_src, "meta", &held), Ok(nested_src.to_string()));

    for source in [
        "---\ntags: [ a,b ]   # kept\n---\n",
        "---\ntags:\n    - 'a'\n    # between\n    - b\n---\n",
    ] {
        assert_eq!(
            set(source, "tags", &list(["a".into(), "b".into()])),
            Ok(source.to_string()),
            "for {source:?}"
        );
    }

    for (source, field, value) in [
        (
            "---\n? meta\n: {k: v}\n---\n",
            "meta",
            map([("k", "v".into())]),
        ),
        ("---\n? x\n: 1\nb: 2\n---\n", "b", Value::Int(2)),
        ("---\n<<: {a: 1}\nb: 2\n---\n", "b", Value::Int(2)),
    ] {
        assert_eq!(
            set(source, field, &value),
            Ok(source.to_string()),
            "for {source:?}"
        );
    }
}

#[test]
fn frontmatter_bound_refusals_for_set_push_pop_and_render() {
    let source = "---\ntitle: t\nrows:\n  - a: 1\n---\nbody\n";
    let long = Value::String("x".repeat(FRONTMATTER_MAX_BYTES + 1));
    let past_bound = |result: Result<String, EditError>| matches!(result, Err(EditError::FrontmatterPastBound { bound, .. }) if bound == FRONTMATTER_MAX_BYTES);

    assert!(past_bound(set(source, "title", &long)));
    let nested = map([("note", long.clone())]);
    assert!(past_bound(set(source, "meta", &nested)));
    assert!(past_bound(
        Document::parse(source).push_to_list("rows", &nested)
    ));

    let render_past = |result: Result<String, norn_text::RenderError>| matches!(result, Err(norn_text::RenderError::PastBound { bound, .. }) if bound == FRONTMATTER_MAX_BYTES);
    let one_value: Mapping = [("note".to_string(), long)].into_iter().collect();
    assert!(render_past(render_document(&one_value, "", LineEnding::Lf)));

    let many_fields: Mapping = (0..FRONTMATTER_MAX_BYTES / 8)
        .map(|n| (format!("f{n}"), Value::Int(1)))
        .collect();
    assert!(render_past(render_document(
        &many_fields,
        "",
        LineEnding::Lf
    )));

    let small: Mapping = [("a".to_string(), Value::Int(1))].into_iter().collect();
    assert_eq!(
        render_document(&small, "", LineEnding::Lf).as_deref(),
        Ok("---\na: 1\n---\n")
    );

    // Popping the last item when `[]` outgrows the bare `-` at the bound refuses for the bound.
    let tail = "l:\n-\n";
    let mut block = String::from("pad: '");
    block.push_str(&"a".repeat(FRONTMATTER_MAX_BYTES - tail.len() - "pad: '".len() - "'\n".len()));
    block.push_str("'\n");
    block.push_str(tail);
    assert_eq!(block.len(), FRONTMATTER_MAX_BYTES);
    let at_bound = format!("---\n{block}---\n");
    assert!(matches!(
        Document::parse(&at_bound).pop_from_list("l", &Value::Null),
        Err(EditError::FrontmatterPastBound { bytes, bound })
            if bytes == FRONTMATTER_MAX_BYTES + 1 && bound == FRONTMATTER_MAX_BYTES
    ));
}
