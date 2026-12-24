//! Wikilink syntax: what a `[[…]]` token decomposes into, where code makes it
//! invisible, block-id definitions, and what survives a target rewrite.

use norn_text::{
    AddressRewrite, BlockId, BodyScan, Document, Link, LinkFamily, RewriteSkip, SourceSpan,
    parse_wikilinks_in_text,
};

fn only(text: &str) -> Link {
    let mut links = parse_wikilinks_in_text(text).into_iter();
    let link = links.next().expect("one link");
    assert!(
        links.next().is_none(),
        "expected exactly one link in {text:?}"
    );
    link
}

fn targets(links: &[Link]) -> Vec<&str> {
    links.iter().map(|link| link.target.as_str()).collect()
}

fn ids(block_ids: &[BlockId]) -> Vec<&str> {
    block_ids.iter().map(|block| block.id.as_str()).collect()
}

#[test]
fn wikilink_decomposition_parts_embed_spans_and_verbatim_targets() {
    let plain = only("abc [[Target]] def\n");
    assert_eq!(plain.raw, "[[Target]]");
    assert!(!plain.embed);
    assert_eq!(plain.target, "Target");
    assert_eq!(plain.title, None);
    assert_eq!(plain.anchor, None);
    assert_eq!(plain.block_ref, None);
    assert_eq!(
        &"abc [[Target]] def\n"[plain.range().expect("placed")],
        "[[Target]]"
    );
    assert_eq!(plain.span.expect("placed").line, 1);
    assert_eq!(plain.span.expect("placed").column, 5);

    let titled = only("[[Target| Display Name ]]\n");
    assert_eq!(titled.target, "Target");
    assert_eq!(titled.title.as_deref(), Some("Display Name"));

    let embedded = only("![[Image.png]]\n");
    assert!(embedded.embed);
    assert_eq!(embedded.target, "Image.png");
    assert_eq!(embedded.raw, "![[Image.png]]");

    let same_note = only("[[#Heading]]\n");
    assert_eq!(same_note.target, "");
    assert_eq!(same_note.anchor.as_deref(), Some("Heading"));

    assert_eq!(
        targets(&parse_wikilinks_in_text("[[a]] and [[b]] and [[c]]\n")),
        ["a", "b", "c"]
    );

    // Targets are reported verbatim with no extension stripping.
    for raw in [
        "[[Note.md]]",
        "[[folder/Note.md]]",
        "[[v1.2]]",
        "[[Note.markdown]]",
    ] {
        assert_eq!(
            only(raw).target,
            &raw[2..raw.len() - 2],
            "target of {raw:?}"
        );
    }
}

#[test]
fn degenerate_wikilink_tokens_and_rewriting_empty_parts() {
    assert!(parse_wikilinks_in_text("[[]]").is_empty());
    assert!(parse_wikilinks_in_text("![[]]").is_empty());

    let blank = only("[[   ]]");
    assert_eq!(blank.target, "");
    assert_eq!(blank.title, None);
    assert_eq!(blank.anchor, None);

    let piped = only("[[|]]");
    assert_eq!(piped.target, "");
    assert_eq!(piped.title.as_deref(), Some(""));
    assert_eq!(piped.anchor, None);

    let anchored = only("[[a#]]");
    assert_eq!(anchored.target, "a");
    assert_eq!(anchored.anchor.as_deref(), Some(""));

    let titled = only("[[a|]]");
    assert_eq!(titled.target, "a");
    assert_eq!(titled.title.as_deref(), Some(""));

    for (raw, expected) in [("[[a#]]", "[[new#]]"), ("[[a|]]", "[[new|]]")] {
        let out = Document::parse(raw)
            .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, "a", "new")])
            .expect("a batch proven within its reads");
        assert_eq!(out.text, expected, "rewriting {raw:?}");
    }
}

#[test]
fn soft_breaks_and_unclosed_multiline_tokens_refuse_rewrites() {
    assert_eq!(
        targets(&BodyScan::new("see [[Target]]\nand [[Other]] too\n").wikilinks()),
        ["Target", "Other"]
    );

    let straddling = "before [[Target\nOther]] after\n";
    let link = only(straddling);
    assert_eq!(link.target, "Target\nOther");
    for to in ["new", link.target.as_str()] {
        let out = Document::parse(straddling)
            .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, &link.target, to)])
            .expect("a batch proven within its reads");
        assert_eq!(out.text, straddling, "rewriting to {to:?}");
        assert_eq!(
            out.skipped
                .iter()
                .map(|skip| skip.reason)
                .collect::<Vec<_>>(),
            [RewriteSkip::LinkNotRewritable],
            "rewriting to {to:?}"
        );
    }

    // An unclosed `[[` that swallows two paragraphs is never rewritten.
    let swallowed_body = "an unclosed [[link here\n\nand a later ]] closer\n\nplus [[Real]]\n";
    let swallowed = BodyScan::new(swallowed_body).wikilinks().remove(0);
    let out = Document::parse(swallowed_body)
        .rewrite_links(&[AddressRewrite::new(
            LinkFamily::Wikilink,
            &swallowed.target,
            "new",
        )])
        .expect("a batch proven within its reads");
    assert_eq!(out.text, swallowed_body);
    assert_eq!(out.rewritten, 0);
    assert_eq!(out.skipped.len(), 1);
}

#[test]
fn hash_splitting_block_refs_and_bare_carets() {
    // Only the first `#` splits; `#^` is a block ref; bare `^` is ordinary target text.
    let hashes = only("[[Note#Heading#With#Hashes]]");
    assert_eq!(hashes.target, "Note");
    assert_eq!(hashes.anchor.as_deref(), Some("Heading#With#Hashes"));
    assert_eq!(hashes.block_ref, None);

    let block = only("[[Note#^block-id]]");
    assert_eq!(block.target, "Note");
    assert_eq!(block.anchor, None);
    assert_eq!(block.block_ref.as_deref(), Some("block-id"));

    let caret = only("[[a^b]]");
    assert_eq!(caret.target, "a^b");
    assert_eq!(caret.block_ref, None);
    let rewrite = |from: &str, to: &str| {
        Document::parse("[[a^b]]")
            .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, from, to)])
            .expect("a batch proven within its reads")
            .text
    };
    assert_eq!(rewrite("a^b", "renamed"), "[[renamed]]");
    assert_eq!(rewrite("a^b", "c^d"), "[[c^d]]");

    // Characterized asymmetry: `#^id` records non-ASCII raw while `^id` definitions are ASCII.
    assert_eq!(only("[[N#^ünicode]]").block_ref.as_deref(), Some("ünicode"));
    assert!(
        BodyScan::new("a paragraph ^ünicode\n")
            .block_ids()
            .is_empty()
    );
}

#[test]
fn code_opacity_across_inline_fenced_indented_and_raw_text() {
    assert_eq!(
        targets(&BodyScan::new("before `[[ignored]]` after [[real]]\n").wikilinks()),
        ["real"]
    );
    assert_eq!(
        targets(
            &BodyScan::new("outside [[real]]\n\n```\n[[in code]]\n```\n\nafter [[real2]]\n")
                .wikilinks()
        ),
        ["real", "real2"]
    );
    assert_eq!(
        targets(&BodyScan::new("prose [[real]]\n\n    [[indented]]\n\nmore\n").wikilinks()),
        ["real"]
    );

    // Raw text parser has no Markdown code opacity.
    assert_eq!(
        targets(&parse_wikilinks_in_text("`[[still parsed]]`")),
        ["still parsed"]
    );

    // One fence is opaque to headings, wikilinks, and block ids alike.
    let body =
        "outside [[real-link]]\n\n```\n# Fake Heading\n[[fake-wikilink]]\n^fake-block-id\n```\n";
    let scan = BodyScan::new(body);
    assert_eq!(targets(&scan.wikilinks()), ["real-link"]);
    assert!(scan.block_ids().is_empty());
    assert!(scan.headings().is_empty());
}

#[test]
fn block_id_detection_and_spans_across_line_break_styles() {
    assert_eq!(
        BodyScan::new("Some paragraph. ^block-1\n").block_ids(),
        [BlockId {
            id: "block-1".to_string(),
            span: SourceSpan {
                line: 1,
                column: 17,
                byte_offset: 16,
            },
        }]
    );
    assert_eq!(ids(&BodyScan::new("^block-2\n").block_ids()), ["block-2"]);
    assert_eq!(ids(&BodyScan::new("hello ^ok  \n").block_ids()), ["ok"]);
    assert!(BodyScan::new("hello ^bad.id\n").block_ids().is_empty());

    let lf = BodyScan::new("first ^a\nsecond ^b\nthird\n").block_ids();
    let crlf = BodyScan::new("first ^a\r\nsecond ^b\r\nthird\r\n").block_ids();
    let cr = BodyScan::new("first ^a\rsecond ^b\rthird\r").block_ids();

    assert_eq!(ids(&lf), ["a", "b"]);
    assert_eq!(ids(&crlf), ["a", "b"]);
    assert_eq!(ids(&cr), ["a", "b"]);
    assert_eq!(
        lf[1].span,
        SourceSpan {
            line: 2,
            column: 8,
            byte_offset: 16
        }
    );
    assert_eq!(
        crlf[1].span,
        SourceSpan {
            line: 2,
            column: 8,
            byte_offset: 17
        }
    );
    assert_eq!(
        cr[1].span,
        SourceSpan {
            line: 2,
            column: 8,
            byte_offset: 16
        }
    );
}

#[test]
fn block_ids_inside_code_and_on_line_after_closing_fence() {
    assert_eq!(
        ids(&BodyScan::new("real ^outside\n\n```\n^incode\n```\n").block_ids()),
        ["outside"]
    );
    assert!(BodyScan::new("prose\n`^incode`\n").block_ids().is_empty());

    // A `^id` on the line after a closing fence is live and keeps exact line counts.
    let after_fence = BodyScan::new("```\n^incode\n```\n^after-fence\n").block_ids();
    assert_eq!(ids(&after_fence), ["after-fence"]);
    assert_eq!(
        after_fence[0].span,
        SourceSpan {
            line: 4,
            column: 1,
            byte_offset: 16,
        }
    );
}

#[test]
fn lone_cr_backtick_and_tilde_fences_are_opaque_to_every_family() {
    assert!(BodyScan::new("```\nfoo ^a\n```\n").block_ids().is_empty());
    assert!(
        BodyScan::new("```\r\nfoo ^a\r\n```\r\n")
            .block_ids()
            .is_empty()
    );
    assert!(BodyScan::new("~~~\rfoo ^a\r~~~\r").block_ids().is_empty());

    assert!(BodyScan::new("```\rfoo ^a\r```\r").block_ids().is_empty());
    assert!(BodyScan::new("```\r[[X]]\r```\r").wikilinks().is_empty());
    assert!(BodyScan::new("```\r#tagme\r```\r").tags().is_empty());

    assert_eq!(
        ids(&BodyScan::new("```\rfoo ^a\r```\rafter ^b\r").block_ids()),
        ["b"]
    );
}

#[test]
fn token_parser_scope_excludes_markdown_links_and_tags() {
    assert!(parse_wikilinks_in_text("[text](target.md)").is_empty());
    let scan = BodyScan::new("prose with #tag and #another\n");
    assert!(scan.wikilinks().is_empty());
    assert!(scan.headings().is_empty());
    assert_eq!(scan.tags().len(), 2);
}

/// A table cell writes the bar before an alias or a size as `\|`, so that it
/// does not end the cell. The backslash belongs to the bar and to no part of
/// the address or the title.
#[test]
fn an_escaped_bar_separates_the_title_and_stays_out_of_the_address() {
    let body = "| a | b |\n| --- | --- |\n\
                | [[note\\|text]] | [[note#Heading\\|text]] |\n\
                | [[note#^block\\|text]] | ![[image.png\\|200]] |\n";
    let scan = BodyScan::new(body);
    let read: Vec<_> = scan
        .wikilinks()
        .into_iter()
        .map(|link| {
            let stem = link.stem_range.clone().expect("a wikilink's stem");
            assert_eq!(link.raw[stem], link.target);
            assert_eq!(&body[link.range().expect("placed")], link.raw);
            (
                link.target,
                link.anchor,
                link.block_ref,
                link.title.expect("a title"),
            )
        })
        .collect();
    let some = |text: &str| Some(text.to_string());
    assert_eq!(
        read,
        [
            ("note".into(), None, None, "text".into()),
            ("note".into(), some("Heading"), None, "text".into()),
            ("note".into(), None, some("block"), "text".into()),
            ("image.png".into(), None, None, "200".into()),
        ]
    );

    let heading = only("[[note#Heading \\| text]]");
    assert_eq!(heading.anchor.as_deref(), Some("Heading"));
    assert_eq!(
        &heading.raw[heading.heading_anchor_range().expect("a fragment")],
        "Heading"
    );

    for (raw, target, title) in [
        ("[[ note \\| text ]]", "note", Some("text")),
        // The first bar separates; a later one is the title's, as written.
        ("[[note\\|a\\|b]]", "note", Some("a\\|b")),
        ("[[note|a\\|b]]", "note", Some("a\\|b")),
        // One backslash escapes the bar, and only one touching it.
        ("[[note\\\\|text]]", "note\\", Some("text")),
        ("[[note\\ |text]]", "note\\", Some("text")),
        // With no bar there is nothing to escape.
        ("[[note\\]]", "note\\", None),
        ("[[\\|text]]", "", Some("text")),
        ("[[vault://note\\|text]]", "note", Some("text")),
    ] {
        let link = only(raw);
        assert_eq!(link.target, target, "{raw}");
        assert_eq!(link.title.as_deref(), title, "{raw}");
    }

    // No table is read here, so the form means the same outside one.
    assert_eq!(only("prose [[note\\|text]] prose").target, "note");
}
