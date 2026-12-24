//! One line break, everywhere: `\n`, `\r\n`, or a lone `\r`, plus YAML Unicode
//! breaks (U+0085, U+2028, U+2029) and the static guard that no crate module
//! decides lines on `\n` alone.

use norn_text::{
    AddressRewrite, BodyScan, Document, LineEnding, LinkFamily, Mapping, SectionAddress, Value,
    render_document,
};

const TEMPLATE: &str = "# Alpha\n\nprose [[Note|shown]] and [text](./t.md) and #atag ^aid\n\n```\nfenced [[Hidden]] #hidden ^hid\n```\n\n## Beta\ntail #btag\n";

const CR_ONLY: &str = "---\rtitle: hello\rother: x\r---\r# Alpha\rprose\r";

fn mixed(template: &str) -> String {
    let styles = ["\n", "\r\n", "\r"];
    let mut out = String::new();
    for (index, line) in template.split_inclusive('\n').enumerate() {
        let content = line.trim_end_matches('\n');
        let mut style = styles[index % styles.len()];
        if content.is_empty() && style == "\n" && out.ends_with('\r') {
            style = "\r";
        }
        out.push_str(content);
        out.push_str(style);
    }
    out
}

fn facts_by_slicing(document: &str) -> Vec<String> {
    let scan = BodyScan::new(document);
    let mut facts = Vec::new();
    let mut record = |kind: &str, span: norn_text::SourceSpan, expected: &str| {
        let at = span.byte_offset;
        assert!(
            document[at..].starts_with(expected),
            "a {kind} span points at {:?}, not at {expected:?}",
            &document[at..(at + expected.len()).min(document.len())]
        );
        facts.push(format!("{kind} {expected} @{}:{}", span.line, span.column));
    };
    for heading in scan.headings() {
        record(
            "heading",
            heading.span,
            &"#".repeat(usize::from(heading.level)),
        );
    }
    for link in scan.links() {
        let raw = link.raw.clone();
        record(
            "link",
            link.span.expect("a body link names its bytes"),
            &raw,
        );
    }
    for tag in scan.tags() {
        let name = format!("#{}", tag.name);
        record("tag", tag.span.expect("a body tag names its bytes"), &name);
    }
    for block_id in scan.block_ids() {
        let id = format!("^{}", block_id.id);
        record("block-id", block_id.span, &id);
    }
    facts
}

#[test]
fn spans_and_fence_opacity_hold_across_lf_crlf_cr_and_mixed_breaks() {
    let lf = TEMPLATE.to_string();
    let crlf = TEMPLATE.replace('\n', "\r\n");
    let cr = TEMPLATE.replace('\n', "\r");
    let mixed_doc = mixed(TEMPLATE);

    let expected = facts_by_slicing(&lf);
    assert_eq!(
        expected,
        [
            "heading # @1:1",
            "heading ## @9:1",
            "link [[Note|shown]] @3:7",
            "link [text](./t.md) @3:26",
            "tag #atag @3:45",
            "tag #btag @10:6",
            "block-id ^aid @3:51",
        ]
    );
    for (label, doc) in [("cr", &cr), ("crlf", &crlf), ("mixed", &mixed_doc)] {
        let facts = facts_by_slicing(doc);
        assert_eq!(facts, expected, "{label}");
        for hidden in ["[[Hidden]]", "#hidden", "^hid"] {
            assert!(
                !facts.iter().any(|fact| fact.contains(hidden)),
                "{hidden} leaked out of the fence in {label}: {facts:?}"
            );
        }
    }
}

#[test]
fn lone_cr_frontmatter_fences_splitting_and_comment_preservation() {
    // Closing fence after lone CR closes the block cleanly.
    let closed = Document::parse("---\ntitle: x\r---\nbody\n");
    assert!(closed.frontmatter_refusal().is_none());
    assert_eq!(
        closed.frontmatter(),
        Some(&Value::Map([("title", "x")].into_iter().collect()))
    );
    assert_eq!(closed.body(), "body\n");

    // Lone CR frontmatter block splits into all fields and edits cleanly.
    let split = Document::parse("---\na: 1\rb: 2\nc: 3\n---\nbody\n");
    assert!(split.split_refusal().is_none());
    assert_eq!(
        split
            .fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    let edited = split.set_field("b", &Value::Int(9)).expect("editable");
    assert!(edited.contains("b: 9") && edited.contains("a: 1") && edited.contains("c: 3"));

    // Comments survive field removal across all lone-CR separator shapes.
    for source in [
        "---\ntitle: x\ntags: y\r# keep me\nkeep: z\n---\nbody\n",
        "---\ntags: y\r\r# keep me\rkeep: z\n---\nbody\n",
        "---\ntags:\r  - a\r\r# keep me\rkeep: z\n---\nbody\n",
        "---\ntags:\r  - a\r# keep me\rkeep: z\n---\nbody\n",
    ] {
        let removed = Document::parse(source)
            .remove_field("tags")
            .unwrap_or_else(|error| panic!("{source:?} refused: {error:?}"));
        assert!(
            removed.contains("# keep me")
                && removed.contains("keep: z")
                && !removed.contains("tags:"),
            "for {source:?}: {removed:?}"
        );
    }

    // Lone CR block sequence reports ranges for every item.
    for source in [
        "---\ntags:\n  - one\n  - two\n---\nbody\n",
        "---\ntags:\r  - one\r  - two\n---\nbody\n",
    ] {
        let doc = Document::parse(source);
        assert!(doc.split_refusal().is_none(), "{source:?}");
        let slices: Vec<_> = doc
            .field_texts()
            .into_iter()
            .map(|t| source[t.range.expect("placed")].to_string())
            .collect();
        assert_eq!(slices, ["one", "two"], "{source:?}");
    }
}

#[test]
fn section_bounds_and_replacements_honor_document_line_terminators() {
    // Section content bounds trim blank lines on LF and lone CR alike.
    for (body, expected) in [
        ("## A\n\nc1\n\n\n## B\n", "c1\n"),
        ("## A\r\rc1\r\r\r## B\r", "c1\r"),
    ] {
        let span = BodyScan::new(body)
            .resolve_section(SectionAddress::from("A"))
            .expect("resolves");
        assert_eq!(&body[span.content_start..span.content_end], expected);
    }

    // Section replace writes the document's terminator over every caller break.
    assert_eq!(
        Document::parse("# A\nold\n")
            .replace_section("A", "one\rtwo\r\nthree")
            .expect("holds"),
        "# A\none\ntwo\nthree\n"
    );
    assert_eq!(
        Document::parse("# A\r\nold\r\n")
            .replace_section("A", "one\rtwo\nthree")
            .expect("holds"),
        "# A\r\none\r\ntwo\r\nthree\r\n"
    );
    assert_eq!(
        Document::parse("# A\rold\r")
            .replace_section("A", "one\ntwo\r\nthree")
            .expect("holds"),
        "# A\rone\rtwo\rthree\r"
    );

    // Post-image check reads lone CR as a break and preserves CR heading line byte-for-byte.
    let lf_from_cr = Document::parse("# A\nold\n")
        .replace_section("A", "one\rtwo")
        .expect("holds");
    let span = Document::parse(&lf_from_cr)
        .resolve_section(SectionAddress::from("A"))
        .expect("resolves");
    assert_eq!(
        &lf_from_cr[span.content_start..span.content_end],
        "one\ntwo\n"
    );

    let cr_kept = Document::parse("# A\rold\r")
        .replace_section("A", "one\rtwo")
        .expect("holds");
    assert_eq!(cr_kept, "# A\rone\rtwo\r");

    // Rendering adds no extra terminator to a body.
    let empty = Mapping::default();
    assert_eq!(
        render_document(&empty, "prose\n", LineEnding::Lf).unwrap(),
        "---\n---\nprose\n"
    );
    assert_eq!(
        render_document(&empty, "prose\r", LineEnding::Lf).unwrap(),
        "---\n---\nprose\r"
    );
    assert_eq!(
        render_document(&empty, "prose", LineEnding::Lf).unwrap(),
        "---\n---\nprose"
    );
}

#[test]
fn yaml_unicode_line_breaks_preserve_item_and_key_ranges_and_rewrites() {
    // Unicode breaks inside block sequences never shift item ranges onto nested content.
    for source in [
        "---\na:\n  - |\n    - \"[[A]]\"\n  -\u{85}    \"[[A]]\"\n---\n",
        "---\na:\n  - k:\n      - \"[[A]]\": v\n  -\u{2028}    \"[[A]]\"\n---\n",
        "---\na:\n  - k:\n      - \"[[A]]\": v\n  -\u{2029}    \"[[A]]\"\n---\n",
    ] {
        let document = Document::parse(source);
        let placed: Vec<_> = document
            .field_texts()
            .into_iter()
            .filter(|text| text.text == "[[A]]")
            .map(|text| text.range)
            .collect();
        assert_eq!(placed, [None], "{source:?}");
        assert!(
            document
                .frontmatter_wikilinks()
                .iter()
                .all(|link| link.span.is_none()),
            "{source:?}"
        );
    }

    for brk in ['\u{85}', '\u{2028}', '\u{2029}'] {
        // Items on either side of a YAML Unicode break report their own bytes.
        let seq_src = format!("---\na:\n  - \"[[A]]\"{brk}  - \"[[B]]\"\n---\n");
        let seq_slices: Vec<_> = Document::parse(&seq_src)
            .field_texts()
            .into_iter()
            .map(|t| seq_src[t.range.expect("placed")].to_string())
            .collect();
        assert_eq!(seq_slices, ["\"[[A]]\"", "\"[[B]]\""], "{brk:?}");

        // Top-level keys separated by a YAML Unicode break report their own ranges.
        let key_src = format!("---\na: \"[[A]]\"{brk}b: \"[[B]]\"\n---\n");
        let key_slices: Vec<_> = Document::parse(&key_src)
            .field_texts()
            .into_iter()
            .map(|t| {
                (
                    t.field.to_string(),
                    key_src[t.range.expect("placed")].to_string(),
                )
            })
            .collect();
        assert_eq!(
            key_slices,
            [
                ("a".into(), "\"[[A]]\"".into()),
                ("b".into(), "\"[[B]]\"".into())
            ],
            "{brk:?}"
        );

        // Pushed items keep the YAML Unicode break the list uses.
        let list_src = format!("---\ntags:{brk}  - a{brk}  - b{brk}c: 1\n---\n");
        assert_eq!(
            Document::parse(&list_src)
                .push_to_list("tags", &"z".into())
                .expect("spliced"),
            format!("---\ntags:{brk}  - a{brk}  - b{brk}  - z{brk}c: 1\n---\n"),
            "{brk:?}"
        );
    }

    // Rewrite lands on the item after a YAML Unicode break without touching the block scalar.
    let rw_src = "---\na:\n  - |\n    - \"[[B]]\"\n  - \"[[A]]\"\u{85}  - \"[[B]]\"\n---\n";
    let rewritten = Document::parse(rw_src)
        .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, "B", "C")])
        .expect("proven");
    assert_eq!(
        rewritten.text,
        "---\na:\n  - |\n    - \"[[B]]\"\n  - \"[[A]]\"\u{85}  - \"[[C]]\"\n---\n"
    );
}

#[test]
fn cr_only_document_read_edit_remove_section_replace_and_mixed_classification() {
    let document = Document::parse(CR_ONLY);
    assert!(document.frontmatter_refusal().is_none());
    assert_eq!(
        document.frontmatter(),
        Some(&Value::Map(
            [("title", "hello"), ("other", "x")].into_iter().collect()
        ))
    );
    assert_eq!(document.body(), "# Alpha\rprose\r");
    assert_eq!(document.line_ending(), LineEnding::Cr);

    let updated = document
        .set_field("title", &Value::String("new".into()))
        .expect("editable");
    assert_eq!(updated, "---\rtitle: new\rother: x\r---\r# Alpha\rprose\r");
    assert!(!updated.contains('\n'));

    let added = document
        .set_field("added", &Value::Int(7))
        .expect("addable");
    assert!(added.contains("added: 7\r") && !added.contains('\n'));
    assert_eq!(added.matches("---\r").count(), 2);

    let removed = document.remove_field("title").expect("removable");
    assert_eq!(removed, "---\rother: x\r---\r# Alpha\rprose\r");
    assert!(!removed.contains('\n'));

    let replaced = document
        .replace_section("Alpha", "one\ntwo\n")
        .expect("resolves");
    assert_eq!(
        replaced,
        "---\rtitle: hello\rother: x\r---\r# Alpha\rone\rtwo\r"
    );
    assert!(!replaced.contains('\n'));

    // First break classifies mixed documents.
    assert_eq!(Document::parse("a\rb\nc\r\n").line_ending(), LineEnding::Cr);
    assert_eq!(Document::parse("a\nb\rc\r\n").line_ending(), LineEnding::Lf);
    assert_eq!(
        Document::parse("a\r\nb\rc\n").line_ending(),
        LineEnding::Crlf
    );
}

// ── Static guard: one line-break rule across the crate ───────────────────

const SOURCES: &[(&str, &str)] = &[
    ("src/body.rs", include_str!("../../src/body.rs")),
    ("src/diagnostic.rs", include_str!("../../src/diagnostic.rs")),
    ("src/document.rs", include_str!("../../src/document.rs")),
    (
        "src/frontmatter/extract.rs",
        include_str!("../../src/frontmatter/extract.rs"),
    ),
    (
        "src/frontmatter/fields.rs",
        include_str!("../../src/frontmatter/fields.rs"),
    ),
    (
        "src/frontmatter/items.rs",
        include_str!("../../src/frontmatter/items.rs"),
    ),
    (
        "src/frontmatter/list.rs",
        include_str!("../../src/frontmatter/list.rs"),
    ),
    (
        "src/frontmatter/mod.rs",
        include_str!("../../src/frontmatter/mod.rs"),
    ),
    (
        "src/frontmatter/render.rs",
        include_str!("../../src/frontmatter/render.rs"),
    ),
    ("src/heading.rs", include_str!("../../src/heading.rs")),
    ("src/lib.rs", include_str!("../../src/lib.rs")),
    (
        "src/line_ending.rs",
        include_str!("../../src/line_ending.rs"),
    ),
    ("src/link.rs", include_str!("../../src/link.rs")),
    ("src/rewrite.rs", include_str!("../../src/rewrite.rs")),
    ("src/section.rs", include_str!("../../src/section.rs")),
    ("src/span.rs", include_str!("../../src/span.rs")),
    ("src/tag.rs", include_str!("../../src/tag.rs")),
    ("src/value.rs", include_str!("../../src/value.rs")),
];

const RULE_OWNERS: &[(&str, &str)] = &[("src/span.rs", "defines the crate's line break rule")];

const EXEMPT_LINES: &[(&str, &str, &str)] = &[
    (
        "src/frontmatter/render.rs",
        r#"'\n' => out.push_str("\\n"),"#,
        "an escape table entry: it spells a newline into a quoted scalar",
    ),
    (
        "src/frontmatter/fields.rs",
        r"'n' => '\n',",
        "an unescape table entry: it reads \\n back out of a quoted scalar",
    ),
    (
        "src/frontmatter/fields.rs",
        r"let trailing = text.bytes().rev().take_while(|byte| *byte == b'\n').count();",
        "counts breaks in a value YAML already decoded, where every break is \\n",
    ),
    (
        "src/line_ending.rs",
        r#"LineEnding::Lf => "\n","#,
        "a terminator spelling an edit writes, not a rule for where a line ends",
    ),
];

const NEWLINE_LITERALS: &[&str] = &[r"'\n'", r#""\n""#, r"b'\n'"];
const NAMED_RULES: &[&str] = &[".lines()", ".lines_any()", ".split_lines()"];

fn reconciles_with_carriage_return(line: &str) -> bool {
    line.contains(r"\r")
}

fn despaced(line: &str) -> String {
    line.chars().filter(|ch| !ch.is_whitespace()).collect()
}

#[test]
fn no_source_outside_the_rule_owners_decides_a_line_on_lf_alone() {
    let mut found = Vec::new();
    let mut excused: Vec<(&str, &str)> = Vec::new();
    for (file, source) in SOURCES {
        if RULE_OWNERS.iter().any(|(owner, _)| owner == file) {
            continue;
        }
        for line in source.lines() {
            let text = line.trim();
            let named = NAMED_RULES.iter().any(|rule| despaced(line).contains(rule));
            let literal = NEWLINE_LITERALS.iter().any(|shape| line.contains(shape))
                && !reconciles_with_carriage_return(line);
            if !(named || literal) {
                continue;
            }
            match EXEMPT_LINES.iter().find(|(excused_file, excused_line, _)| {
                excused_file == file && *excused_line == text
            }) {
                Some((excused_file, excused_line, _)) => excused.push((excused_file, excused_line)),
                None => found.push(format!("{text}   in {file}")),
            }
        }
    }
    assert_eq!(
        found,
        Vec::<String>::new(),
        "decide the line with `span::split_lines_inclusive` or `span::LineCursor`, \
         or add the line to EXEMPT_LINES with the reason it is exempt"
    );
    for (file, line, _) in EXEMPT_LINES {
        assert!(
            excused.contains(&(file, line)),
            "EXEMPT_LINES excuses `{line}` in {file}, which is no longer there"
        );
    }
}

#[test]
fn lf_only_scan_negative_control() {
    let sees = |planted: &str| {
        let named = NAMED_RULES
            .iter()
            .any(|rule| despaced(planted).contains(rule));
        let literal = NEWLINE_LITERALS.iter().any(|shape| planted.contains(shape))
            && !reconciles_with_carriage_return(planted);
        named || literal
    };
    for planted in [
        r"for line in text.split_inclusive('\n') { drop(line); }",
        r#"let (head, tail) = text.split_once("\n")?;"#,
        r"let mut parts = text.splitn(2, '\n');",
        r"for chunk in text.as_bytes().split(|byte| *byte == b'\n') { drop(chunk); }",
        r"if !text.ends_with('\n') { out.push('x'); }",
        r"while let Some(at) = text[from..].find('\n') { from += at + 1; }",
        r"for line in text.lines() { drop(line); }",
        r"for line in text . lines () { drop(line); }",
    ] {
        assert!(sees(planted), "the scan is blind to {planted:?}");
    }
    assert!(!sees(r"let text = line.trim_end_matches(['\r', '\n']);"));
}

#[test]
fn pinned_sources_cover_every_declared_module_in_crate() {
    fn find_outside_a_string(text: &str, needle: &str) -> Option<usize> {
        let bytes = text.as_bytes();
        let mut in_string = false;
        let mut at = 0;
        while at < bytes.len() {
            if !in_string && bytes[at..].starts_with(needle.as_bytes()) {
                return Some(at);
            }
            match bytes[at] {
                b'\\' if in_string => at += 1,
                b'"' => in_string = !in_string,
                _ => {}
            }
            at += 1;
        }
        None
    }

    fn strip_trailing_comment(line: &str) -> &str {
        match find_outside_a_string(line, "//") {
            Some(at) => line[..at].trim_end(),
            None => line,
        }
    }

    fn declares_a_module(line: &str) -> bool {
        let Some(rest) = strip_trailing_comment(line).strip_suffix(';') else {
            return false;
        };
        let Some(at) = rest.find("mod ") else {
            return false;
        };
        let name = rest[at + "mod ".len()..].trim();
        if name.is_empty() || !name.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
            return false;
        }
        let mut before = rest[..at].trim();
        while let Some(attribute) = before.strip_prefix("#[") {
            let Some(close) = find_outside_a_string(attribute, "]") else {
                return false;
            };
            before = attribute[close + 1..].trim();
        }
        before.is_empty()
            || before == "pub"
            || (before.starts_with("pub(") && before.ends_with(')'))
    }

    fn declared(file: &str, source: &str) -> Vec<String> {
        let mut modules = Vec::new();
        for line in source.lines().map(str::trim).map(strip_trailing_comment) {
            let read = line
                .strip_prefix("mod ")
                .or_else(|| line.strip_prefix("pub mod "))
                .or_else(|| line.strip_prefix("pub(crate) mod "))
                .or_else(|| line.strip_prefix("pub(super) mod "))
                .and_then(|rest| rest.strip_suffix(';'));
            match read {
                Some(module) => modules.push(module.to_string()),
                None => assert!(
                    !declares_a_module(line),
                    "{file} declares a module as `{line}`, a spelling the coverage walk cannot read"
                ),
            }
        }
        modules
    }

    assert!(declares_a_module("mod x; // reason"));
    assert_eq!(
        declared("test", "mod x; // reason\n"),
        vec!["x".to_string()]
    );
    assert!(declares_a_module(r#"#[doc = "x]y"] mod foo;"#));
    assert!(declares_a_module(r#"#[doc = "see a//b"] mod foo;"#));
    assert!(declares_a_module("mod café; // é"));
    assert!(!declares_a_module("/* é */ let x = 1;"));

    let text = |file: &str| {
        SOURCES
            .iter()
            .find(|(pinned, _)| *pinned == file)
            .map(|(_, source)| *source)
    };
    fn module_directory(file: &str) -> String {
        if file == "src/lib.rs" || file.ends_with("/mod.rs") {
            file.rsplit_once('/').expect("parent").0.to_string()
        } else {
            file.strip_suffix(".rs").expect(".rs").to_string()
        }
    }

    let mut reached = std::collections::BTreeSet::from(["src/lib.rs".to_string()]);
    let mut pending = vec!["src/lib.rs".to_string()];
    while let Some(file) = pending.pop() {
        let source = text(&file).expect("a reached file is pinned");
        assert!(
            !source.contains("#[path"),
            "{file} moves a module with #[path]; the coverage walk cannot follow it"
        );
        let directory = module_directory(&file);
        for module in declared(&file, source) {
            let leaf = format!("{directory}/{module}.rs");
            let nested = format!("{directory}/{module}/mod.rs");
            let resolved = if text(&leaf).is_some() {
                leaf
            } else if text(&nested).is_some() {
                nested
            } else {
                panic!(
                    "`mod {module};` in {file} is pinned in SOURCES as neither {leaf} nor {nested}"
                )
            };
            if reached.insert(resolved.clone()) {
                pending.push(resolved);
            }
        }
    }
    let pinned: std::collections::BTreeSet<String> = SOURCES
        .iter()
        .map(|(file, _)| (*file).to_string())
        .collect();
    assert_eq!(
        pinned, reached,
        "SOURCES and the crate's module declarations name different files"
    );
}
