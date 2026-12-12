//! Positions: `SourceSpan` clamping and line breaks, document source
//! coordinates vs body coordinates, and frontmatter string byte ranges.

use norn_text::{Document, SourceScan, SourceSpan, Value};

fn texts(source: &str) -> Vec<(String, String, Option<String>)> {
    Document::parse(source)
        .field_texts()
        .into_iter()
        .map(|entry| {
            (
                entry.field.to_string(),
                entry.text.to_string(),
                entry.range.map(|range| source[range].to_string()),
            )
        })
        .collect()
}

#[test]
fn source_span_positions_and_clamping() {
    let content = "hello\nworld\n";
    assert_eq!(
        SourceSpan::at(content, 0),
        SourceSpan {
            line: 1,
            column: 1,
            byte_offset: 0
        }
    );
    let offset = content.find("world").expect("world");
    assert_eq!(
        SourceSpan::at(content, offset),
        SourceSpan {
            line: 2,
            column: 1,
            byte_offset: offset
        }
    );
    assert_eq!(SourceSpan::at("abc def\n", 4).column, 5);

    // Offset past end clamps to end.
    let end_span = SourceSpan::at("ab", 999);
    assert_eq!(end_span.byte_offset, 2);
    assert_eq!(end_span.line, 1);
    assert_eq!(end_span.column, 3);
    assert_eq!(&"ab"[end_span.byte_offset..], "");

    // Offset inside a multi-byte character clamps to its first byte.
    let mb = "aé b";
    let mb_span = SourceSpan::at(mb, 2);
    assert_eq!(mb_span.byte_offset, 1);
    assert_eq!(&mb[mb_span.byte_offset..], "é b");
    assert_eq!(mb_span.column, 2);

    // Empty string always reports (1, 1, 0).
    let empty = SourceSpan::at("", 0);
    assert_eq!(
        empty,
        SourceSpan {
            line: 1,
            column: 1,
            byte_offset: 0
        }
    );
    assert_eq!(SourceSpan::at("", 7), empty);
}

#[test]
fn source_span_lone_cr_and_crlf_clamping() {
    let cr = "one\rtwo\rthree";
    assert_eq!(SourceSpan::at(cr, 4).line, 2);
    assert_eq!(SourceSpan::at(cr, 4).column, 1);
    assert_eq!(SourceSpan::at(cr, 8).line, 3);

    // CRLF is one break, and an offset on `\n` inside `\r\n` clamps to `\r`.
    let crlf = "one\r\ntwo\r\n";
    let inside = SourceSpan::at(crlf, 4);
    assert_eq!(inside.byte_offset, 3);
    assert_eq!(inside.line, 1);
    assert_eq!(inside.column, 4);
    assert_eq!(SourceSpan::at(crlf, 5).line, 2);
    assert_eq!(SourceSpan::at(crlf, 5).column, 1);
    assert_eq!(SourceSpan::at(crlf, 9).line, 2);
    assert_eq!(SourceSpan::at(crlf, crlf.len()).line, 3);
}

#[test]
fn document_constructs_and_source_scan_use_source_coordinates() {
    let source =
        "---\ntitle: t\ntags:\n  - a\n---\n# One\n\nsee [[Target]] and [[Other]] ^a\n\n## Two ^b\n";
    let document = Document::parse(source);
    let scan = document.scan_body();

    let headings = document.headings();
    assert_eq!(headings.len(), 2);
    for (source_side, body_side) in headings.iter().zip(scan.headings()) {
        assert_eq!(
            source_side.span.byte_offset,
            body_side.span.byte_offset + document.body_start()
        );
        assert_eq!(
            source_side.body_offset,
            body_side.body_offset + document.body_start()
        );
        assert!(source[source_side.span.byte_offset..].starts_with('#'));
    }
    assert_eq!(headings[0].text, "One");
    assert_eq!(headings[0].span.line, 6);
    assert_eq!(headings[0].span.column, 1);
    assert_eq!(headings[1].span.line, 10);

    let links = document.wikilinks();
    assert_eq!(links.len(), 2);
    assert_eq!(&source[links[0].range().expect("placed")], "[[Target]]");
    assert_eq!(&source[links[1].range().expect("placed")], "[[Other]]");
    assert_eq!(links[0].span.expect("placed").line, 8);
    assert_eq!(links[0].span.expect("placed").column, 5);

    let block_ids = document.block_ids();
    assert_eq!(block_ids.len(), 2);
    for (source_side, body_side) in block_ids.iter().zip(scan.block_ids()) {
        assert_eq!(source_side.id, body_side.id);
        assert_eq!(
            source_side.span.byte_offset,
            body_side.span.byte_offset + document.body_start()
        );
        assert!(
            source[source_side.span.byte_offset..].starts_with(&format!("^{}", source_side.id))
        );
    }
    assert_eq!(block_ids[0].span.line, 8);
    assert_eq!(block_ids[1].span.line, 10);

    // SourceScan matches every Document accessor in one traversal.
    let multi = "---\ntitle: t\n---\n# One\nsee [[A]] and [b](c.md) #tag ^id\n";
    let doc = Document::parse(multi);
    let view = doc.source_scan();
    assert_eq!(view.headings(), doc.headings());
    assert_eq!(view.wikilinks(), doc.wikilinks());
    assert_eq!(view.links(), doc.links());
    assert_eq!(view.tags(), doc.tags());
    assert_eq!(view.block_ids(), doc.block_ids());
    assert_eq!(view.links().len(), 2);
    assert_eq!(view.tags().len(), 1);
    assert_eq!(view.block_ids().len(), 1);
}

#[test]
fn field_texts_report_exact_value_bytes_across_scalar_and_sequence_shapes() {
    // Value repeating its key reports the value's offset, not the key's.
    let same = "---\nname: name\n---\n";
    let same_doc = Document::parse(same);
    let entry = same_doc.field_texts().remove(0);
    let range = entry.range.expect("a range");
    assert_eq!(&same[range.clone()], "name");
    assert_eq!(range.start, same.find(": name").expect("the value") + 2);

    // Separate fields, trailing comments, escaped scalars, multiline scalars,
    // block/flow sequences, and non-string filtering.
    assert_eq!(
        texts("---\nname: foo\ntitle: name\n---\n"),
        [
            ("name".into(), "foo".into(), Some("foo".into())),
            ("title".into(), "name".into(), Some("name".into())),
        ]
    );
    assert_eq!(
        texts("---\ntitle: hello # hello\n---\n"),
        [("title".into(), "hello".into(), Some("hello".into()))]
    );
    assert_eq!(
        texts("---\ntitle: \"a\\tb\"\n---\n"),
        [("title".into(), "a\tb".into(), Some("\"a\\tb\"".into()))]
    );
    assert_eq!(
        texts("---\ntitle: one\n  two\n---\n"),
        [("title".into(), "one two".into(), None)]
    );
    assert_eq!(
        texts("---\naliases:\n  - one\n  - \"t\\two\"\n  - 'three'\n---\n"),
        [
            ("aliases".into(), "one".into(), Some("one".into())),
            ("aliases".into(), "t\two".into(), Some("\"t\\two\"".into())),
            ("aliases".into(), "three".into(), Some("'three'".into())),
        ]
    );
    assert_eq!(
        texts("---\naliases: [one, two]\n---\n"),
        [
            ("aliases".into(), "one".into(), None),
            ("aliases".into(), "two".into(), None),
        ]
    );
    assert_eq!(
        texts(
            "---\ncount: 3\nflag: true\nnothing:\nnested:\n  inner: x\nmixed:\n  - a\n  - 2\n---\n"
        ),
        [("mixed".into(), "a".into(), Some("a".into()))]
    );
}

#[test]
fn field_texts_bom_untrusted_blocks_and_inert_syntax() {
    // Ranges are absolute past the byte-order mark.
    let marked = "\u{feff}---\ntitle: \"[[Target]]\"\n---\nbody\n";
    let marked_doc = Document::parse(marked);
    let entry = marked_doc.field_texts().remove(0);
    let range = entry.range.expect("a range");
    assert_eq!(&marked[range.clone()], "\"[[Target]]\"");
    assert_eq!(entry.text, "[[Target]]");
    assert!(range.start > 3);

    // A block whose spans are untrusted reports no field texts while still parsing values.
    let untrusted = Document::parse("---\n1: x\ntitle: t\n---\n");
    assert!(untrusted.field_texts().is_empty());
    assert_eq!(
        untrusted.frontmatter(),
        Some(&Value::Map([("title", "t")].into_iter().collect()))
    );

    // Frontmatter values are returned as raw text; only wikilinks parse inside them.
    let syntax =
        Document::parse("---\nsee: \"[[Target|Shown]]\"\nmd: \"[text](target.md)\"\n---\nbody\n");
    let entries = syntax.field_texts();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].text, "[[Target|Shown]]");
    assert_eq!(entries[1].text, "[text](target.md)");
    let links = norn_text::parse_wikilinks_in_text(entries[0].text);
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].target, "Target");
    assert_eq!(links[0].title.as_deref(), Some("Shown"));
    assert!(norn_text::parse_wikilinks_in_text(entries[1].text).is_empty());
}

#[test]
fn stored_body_scan_matches_whole_source_scan() {
    for bom in ["", "\u{feff}"] {
        for ending in ["\n", "\r\n", "\r"] {
            for frontmatter in [
                "",
                "---\ntitle: t\n---\n",
                "---\ntitle: t\n",
                "---\ntitle: t\n---\r",
            ] {
                for body in [
                    "",
                    "# First\n[[Target]] [label](other.md) #tag ^block\n",
                    "> ## Nested\n> [[Other#Heading]] #nested\n\n```\n# hidden\n```\n",
                    "é [[Target]]\n\nSetext\n======\ntext ^id\n",
                ] {
                    let source = format!(
                        "{bom}{}{}",
                        frontmatter.replace('\n', ending),
                        body.replace('\n', ending)
                    );
                    let document = Document::parse(&source);
                    let origin = SourceSpan::at(&source, document.body_start());
                    let stored = SourceScan::over_body(document.body(), origin);
                    let whole = document.source_scan();
                    assert_eq!(stored.headings(), whole.headings(), "{source:?}");
                    assert_eq!(stored.wikilinks(), whole.wikilinks(), "{source:?}");
                    assert_eq!(stored.links(), whole.links(), "{source:?}");
                    assert_eq!(stored.tags(), whole.tags(), "{source:?}");
                    assert_eq!(stored.block_ids(), whole.block_ids(), "{source:?}");

                    let actual: Vec<_> = stored
                        .headings()
                        .iter()
                        .map(|h| h.span)
                        .chain(stored.links().iter().filter_map(|l| l.span))
                        .chain(stored.tags().iter().filter_map(|t| t.span))
                        .chain(stored.block_ids().iter().map(|b| b.span))
                        .collect();
                    let body_scan = document.scan_body();
                    let expected: Vec<_> = body_scan
                        .headings()
                        .iter()
                        .map(|h| h.span)
                        .chain(body_scan.links().iter().filter_map(|l| l.span))
                        .chain(body_scan.tags().iter().filter_map(|t| t.span))
                        .chain(body_scan.block_ids().iter().map(|b| b.span))
                        .map(|at| SourceSpan::at(&source, document.body_start() + at.byte_offset))
                        .collect();
                    assert_eq!(actual, expected, "{source:?}");
                    for (source_heading, body_heading) in stored
                        .headings()
                        .iter()
                        .zip(document.scan_body().headings())
                    {
                        assert_eq!(
                            source_heading.body_offset,
                            document.body_start() + body_heading.body_offset,
                            "{source:?}"
                        );
                    }
                }
            }
        }
    }
}
