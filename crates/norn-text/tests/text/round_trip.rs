//! The lossless round trip, as properties over whole documents:
//! 1. Reading loses nothing (reassembly + span containment).
//! 2. Writing a value or section back is a byte-identical no-op.
//! 3. Accepted edits are one-construct diffs keeping one block and every heading.

use norn_testkit::generated;
use norn_text::{Document, Value};

const ADVERSARIAL: &[&str] = &[
    "",
    "no frontmatter at all\n",
    "\u{feff}no frontmatter, with a mark\n",
    "---\n---\n",
    "---\n---\nbody\n",
    "---\ntitle: hello\n---\n",
    "---\ntitle: hello\n---\n# body\n\nprose [[Link]] and `code`\n",
    "---\r\ntitle: hello\r\ntags:\r\n  - a\r\n---\r\nbody\r\n",
    "\u{feff}---\ntitle: hello\n---\nbody\n",
    "---\ntitle: hello\n\n# a standing comment\nstatus: draft\n---\nbody\n",
    "---\ntitle: hello   # trailing note\n---\n",
    "---\nplain: hello\nsingle: 'it''s'\ndouble: \"a\\tb\"\n---\n",
    "---\nliteral: |\n  one\n  two\nfolded: >-\n  three\n\n  four\n---\n",
    "---\nflow: [a, \"b,c\", 'd]e']\nblock:\n  - one\n  - two\n---\n",
    "---\nnested:\n  inner: 1\n  deeper:\n    leaf: x\n---\n",
    "---\nempty:\nnulled: ~\nzero: 0\nfloat: 1.10\nbool: yes\n---\n",
    "---\nitems:\n- name: one\n- name: two\ntitle: t\n---\n",
    "---\nnote: \"first\nkey: not a key\"\ntitle: t\n---\n",
    "---\nanchored: &base\n  k: 1\nreferenced: *base\n---\n",
    "---\na: &x 1\nb: *x\n---\nbody\n",
    "---\n<<: {a: 1}\ntitle: t\n---\n",
    "---\nbase: &b {title: x}\n<<: *b\ntitle: t\n---\n",
    "---\nratio: .nan\nup: .inf\ndown: -.inf\ntitle: t\n---\nbody\n",
    "---   \ntitle: loose opener\n---\nbody\n",
    "---\ntitle: loose closer\n---   \nbody\n",
    "---\t\ntitle: both loose\n---\t\nbody\n",
    "---\r\ntitle: t\r\n---\r\n## Alpha\r\n\r\none\r\ntwo\r\n\r\n## Beta\r\nb\r\n",
    "---\ntext: |+\n  a\n\n# a standing comment\nother: x\n---\n",
    "---\ntext: | # a note with a + in it\n  a\n\n# a standing comment\nother: x\n---\n",
    "---\ntitle: t\n---\nAlpha\n=====\n\nbody\n\n## Beta\n\n^block-id\n",
    "---\ntitle: t\n---\n## Tail",
    "---\nunclosed: hello\nno closing fence\n",
    "---\nbroken: : :\n---\nbody\n",
    "---\n1: not a string key\ntitle: t\n---\n",
    "---\n- a root sequence\n- second\n---\nbody\n",
    "---\ntitle: t\n---\n\n\n\n",
    "---\ntitle: t\n---",
];

fn generated_documents() -> Vec<String> {
    let mut documents = Vec::new();
    for (profile, seed) in [("tiny", 7_u64), ("small", 11), ("ambiguous", 13)] {
        let generated = generated::documents(profile, seed)
            .unwrap_or_else(|error| panic!("generating `{profile}`: {error}"));
        assert!(
            !generated.is_empty(),
            "`{profile}` generated no documents, so this suite would assert nothing"
        );
        documents.extend(generated.into_iter().map(|document| document.text));
    }
    documents
}

fn reading_loses_nothing(source: &str, label: &str) -> usize {
    let document = Document::parse(source);
    assert_eq!(
        format!("{}{}", &source[..document.body_start()], document.body()),
        source,
        "{label}: the body and its offset do not reassemble the document"
    );
    if let Some(range) = document.frontmatter_range() {
        assert!(
            range.end <= source.len(),
            "{label}: the block range overruns"
        );
        let opener = source[..range.start]
            .trim_end_matches(['\r', '\n'])
            .trim_end_matches([' ', '\t']);
        assert!(
            opener.ends_with("---"),
            "{label}: the block does not begin after an opening fence"
        );
    }
    let mut checked = 1;
    for field in document.fields() {
        checked += 1;
        let range = document
            .frontmatter_range()
            .expect("a field implies a block");
        assert!(
            range.start <= field.line_range.start && field.line_range.end <= range.end,
            "{label}: field {:?} runs outside the block",
            field.name
        );
        if let Some(value) = &field.value_range {
            assert!(
                field.line_range.start <= value.start && value.end <= field.line_range.end,
                "{label}: field {:?} has a value outside its own entry",
                field.name
            );
        }
    }
    checked
}

fn writing_a_value_back_changes_nothing(source: &str, label: &str) -> usize {
    let document = Document::parse(source);
    let Some(Value::Map(map)) = document.frontmatter() else {
        return 0;
    };
    let mut checked = 0;
    for field in document.fields() {
        let Some(current) = map.get(&field.name) else {
            continue;
        };
        if field.value_range.is_none() || !matches!(current, Value::String(_)) {
            continue;
        }
        assert_eq!(
            document.set_field(&field.name, current).as_deref(),
            Ok(source),
            "{label}: rewriting {:?} with its own value changed the document",
            field.name
        );
        checked += 1;
    }
    checked
}

fn an_edit_is_a_one_construct_diff(source: &str, label: &str) -> usize {
    let document = Document::parse(source);
    let Some(Value::Map(map)) = document.frontmatter() else {
        return 0;
    };
    let mut checked = 0;
    for field in document.fields() {
        if let (Some(range), Ok(edited)) = (
            field.value_range.clone(),
            document.set_field(&field.name, &Value::String("sentinel".into())),
        ) {
            assert_eq!(
                &edited[..range.start],
                &source[..range.start],
                "{label}: setting {:?} moved bytes before the value",
                field.name
            );
            let tail = source.len() - range.end;
            assert_eq!(
                &edited[edited.len() - tail..],
                &source[range.end..],
                "{label}: setting {:?} moved bytes after the value",
                field.name
            );
            checked += 1;
        }

        if let Ok(edited) = document.remove_field(&field.name) {
            let line = field.line_range.clone();
            assert_eq!(
                edited,
                format!("{}{}", &source[..line.start], &source[line.end..]),
                "{label}: removing {:?} moved bytes outside its entry",
                field.name
            );
            let mut expected = map.clone();
            expected.remove(&field.name);
            let reread = Document::parse(&edited);
            match reread.frontmatter() {
                Some(Value::Map(after)) => assert_eq!(
                    after, &expected,
                    "{label}: removing {:?} changed another field",
                    field.name
                ),
                Some(Value::Null) => assert!(
                    expected.is_empty(),
                    "{label}: removing {:?} emptied a block that still had fields",
                    field.name
                ),
                other => panic!("{label}: removing {:?} produced {other:?}", field.name),
            }
            checked += 1;
        }
    }
    checked
}

fn frontmatter_blocks(source: &str) -> usize {
    let document = Document::parse(source);
    if document.frontmatter_range().is_none() {
        return 0;
    }
    1 + frontmatter_blocks(document.body())
}

fn fence_lines(source: &str) -> usize {
    source
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| line.trim_end_matches(['\r', ' ', '\t']) == "---")
        .count()
}

fn headings_of(source: &str) -> Vec<(u8, String)> {
    Document::parse(source)
        .scan_body()
        .headings()
        .iter()
        .map(|heading| (heading.level, heading.text.clone()))
        .collect()
}

fn an_accepted_edit_keeps_one_block_and_every_heading(source: &str, label: &str) -> usize {
    let document = Document::parse(source);
    let headings_before = headings_of(source);
    let fences_before = fence_lines(source);
    let mut checked = 0;
    let judge = |edited: &str, what: &str| {
        assert_eq!(
            frontmatter_blocks(edited),
            1,
            "{label}: {what} left {} frontmatter blocks",
            frontmatter_blocks(edited)
        );
        let fences_after = fence_lines(edited);
        let synthesized = fences_after.saturating_sub(fences_before);
        assert!(
            synthesized == 0 || (synthesized == 2 && fences_before == 0),
            "{label}: {what} wrote {synthesized} fence lines into a document that had \
             {fences_before}"
        );
        let after = headings_of(edited);
        for heading in &headings_before {
            assert!(
                after.contains(heading),
                "{label}: {what} lost the heading {heading:?}"
            );
        }
    };
    for name in ["title", "status", "a brand new field"] {
        if let Ok(edited) = document.set_field(name, &Value::String("sentinel".into())) {
            judge(&edited, "setting a field");
            checked += 1;
        }
    }
    for field in document.fields() {
        if let Ok(edited) = document.remove_field(&field.name) {
            judge(&edited, "removing a field");
            checked += 1;
        }
    }
    checked
}

fn writing_a_section_back_changes_nothing(source: &str, label: &str) -> usize {
    let document = Document::parse(source);
    let scan = document.scan_body();
    let mut seen: Vec<&str> = Vec::new();
    let mut checked = 0;
    for heading in scan.headings() {
        if seen.contains(&heading.text.as_str()) {
            continue;
        }
        seen.push(&heading.text);
        let Ok(span) = scan.resolve_section(heading.text.as_str().into()) else {
            continue;
        };
        let content = &document.body()[span.content_start..span.content_end];
        assert_eq!(
            document
                .replace_section(heading.text.as_str(), content)
                .as_deref(),
            Ok(source),
            "{label}: rewriting section {:?} with its own content changed the document",
            heading.text
        );
        checked += 1;
    }
    checked
}

#[test]
fn adversarial_documents_reassemble_and_round_trip_idempotently() {
    let mut reassembled = 0;
    let mut values = 0;
    let mut sections = 0;
    for source in ADVERSARIAL {
        let label = format!("{source:?}");
        reassembled += reading_loses_nothing(source, &label);
        values += writing_a_value_back_changes_nothing(source, &label);
        sections += writing_a_section_back_changes_nothing(source, &label);
    }
    assert!(
        reassembled >= 60,
        "only {reassembled} reassembly checks ran"
    );
    assert!(values >= 15, "only {values} value rewrites ran");
    assert!(sections >= 3, "only {sections} section rewrites ran");
}

#[test]
fn adversarial_document_edits_are_one_construct_diffs_keeping_one_block_and_headings() {
    let mut diffs = 0;
    let mut structural = 0;
    for source in ADVERSARIAL {
        let label = format!("{source:?}");
        diffs += an_edit_is_a_one_construct_diff(source, &label);
        structural += an_accepted_edit_keeps_one_block_and_every_heading(source, &label);
    }
    assert!(diffs >= 40, "only {diffs} one-construct edits ran");
    assert!(
        structural >= 60,
        "only {structural} accepted edits were judged"
    );
}

#[test]
fn generated_documents_read_cleanly_and_hold_all_round_trip_properties() {
    let documents = generated_documents();
    assert!(
        documents.len() > 50,
        "the corpora are too small to say much"
    );
    let mut checked = 0;
    for (index, source) in documents.iter().enumerate() {
        let label = format!("generated document {index}");
        let document = Document::parse(source);
        assert_eq!(
            document.diagnostics(),
            &[],
            "generated document {index} was not read cleanly"
        );
        let map = document
            .frontmatter()
            .and_then(Value::as_map)
            .unwrap_or_else(|| panic!("generated document {index} has no frontmatter mapping"));
        assert_eq!(
            document.fields().len(),
            map.len(),
            "generated document {index} has fields the span layer could not locate"
        );

        checked += reading_loses_nothing(source, &label);
        checked += writing_a_value_back_changes_nothing(source, &label);
        checked += an_edit_is_a_one_construct_diff(source, &label);
        checked += an_accepted_edit_keeps_one_block_and_every_heading(source, &label);
        checked += writing_a_section_back_changes_nothing(source, &label);
    }
    assert!(
        checked > 1000,
        "only {checked} checks ran over the generated corpora"
    );
}
