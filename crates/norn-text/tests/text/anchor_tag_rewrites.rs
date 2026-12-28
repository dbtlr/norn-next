//! Document-local anchor and tag edits prove the bytes they write.

use norn_text::{AnchorRewrite, Document, LinkFamily, RewriteSkip, TagRewrite};

#[test]
fn anchor_rewrite_matches_exact_family_target_and_percent_encoding() {
    let source = "![[vault://a#Old|Shown]] [[vault://a#Old]] [[a#Old]] [[vault://b#Old]] [Shown](vault://a#Old) [[vault://a#Other]] [[vault://a#^Old]]\n";
    let rewritten = Document::parse(source)
        .rewrite_anchors(&[AnchorRewrite::new(
            LinkFamily::Wikilink,
            "vault://a",
            "Old",
            "New",
        )])
        .expect("a proven edit");
    assert_eq!(rewritten.rewritten, [Ok(2)]);
    assert_eq!(
        rewritten.text,
        "![[vault://a#New|Shown]] [[vault://a#New]] [[a#Old]] [[vault://b#Old]] [Shown](vault://a#Old) [[vault://a#Other]] [[vault://a#^Old]]\n"
    );

    // Encoded Markdown fragments keep their written spelling while proving decoded anchor.
    let encoded = Document::parse("[x](t.md#a%20b)")
        .rewrite_anchors(&[AnchorRewrite::new(
            LinkFamily::Markdown,
            "t.md",
            "a%20b",
            "c%20d",
        )])
        .expect("a proven edit");
    assert_eq!(encoded.rewritten, [Ok(1)]);
    assert_eq!(encoded.text, "[x](t.md#c%20d)");
}

#[test]
fn anchor_rewrite_refusals_syntax_newline_and_table_pipe() {
    // Anchor bytes that become link syntax cannot read back.
    assert_eq!(
        Document::parse("[[a#Old|Shown]]").rewrite_anchors(&[AnchorRewrite::new(
            LinkFamily::Wikilink,
            "a",
            "Old",
            "New|Other"
        )]),
        Err(RewriteSkip::Unrepresentable)
    );

    // Newline in written anchor breaks line boundaries.
    assert_eq!(
        Document::parse("[[a#Old]]")
            .rewrite_anchors(&[AnchorRewrite::new(
                LinkFamily::Wikilink,
                "a",
                "Old",
                "New\r\nz"
            )])
            .unwrap()
            .rewritten,
        [Err(RewriteSkip::Unrepresentable)]
    );

    // Pipe in Markdown anchor inside a GFM table cell splits the cell.
    assert_eq!(
        Document::parse("| [x](t.md#old) | b |\n")
            .rewrite_anchors(&[AnchorRewrite::new(
                LinkFamily::Markdown,
                "t.md",
                "old",
                "a|b"
            )])
            .unwrap()
            .rewritten,
        [Err(RewriteSkip::Unrepresentable)]
    );
}

#[test]
fn anchor_batch_non_chaining_conflicts_and_nesting() {
    let result = Document::parse("[[a#old]] [[a#new]] [[a#bad]] [[a#conflict]]")
        .rewrite_anchors(&[
            AnchorRewrite::new(LinkFamily::Wikilink, "a", "old", "new"),
            AnchorRewrite::new(LinkFamily::Wikilink, "a", "new", "done"),
            AnchorRewrite::new(LinkFamily::Wikilink, "a", "bad", "bad\nline"),
            AnchorRewrite::new(LinkFamily::Wikilink, "a", "conflict", "one"),
            AnchorRewrite::new(LinkFamily::Wikilink, "a", "conflict", "two"),
        ])
        .unwrap();
    assert_eq!(result.text, "[[a#new]] [[a#done]] [[a#bad]] [[a#conflict]]");
    assert_eq!(
        result.rewritten,
        [
            Ok(1),
            Ok(1),
            Err(RewriteSkip::Unrepresentable),
            Err(RewriteSkip::ConflictingRewrites),
            Err(RewriteSkip::ConflictingRewrites)
        ]
    );
    assert_eq!(
        Document::parse("[x](t#[[a#old]])").rewrite_anchors(&[
            AnchorRewrite::new(LinkFamily::Markdown, "t", "[[a#old]]", "clean"),
            AnchorRewrite::new(LinkFamily::Wikilink, "a", "old", "new"),
        ]),
        Err(RewriteSkip::Unrepresentable)
    );
}

#[test]
fn tag_rewrite_body_frontmatter_flow_and_headings() {
    // Whole folded name selects body and block frontmatter together.
    let source = "---\ntags:\n  - Work\n  - '#WORK'\n  - work/child\n  - prefix-work\n---\n#work #WORK #work/child #prefix-work\n";
    let rewritten = Document::parse(source)
        .rewrite_tags(&[TagRewrite::new("work", "Place")], str::to_lowercase)
        .expect("a proven edit");
    assert_eq!(rewritten.rewritten, [Ok(4)]);
    assert_eq!(
        rewritten.text,
        "---\ntags:\n  - Place\n  - '#Place'\n  - work/child\n  - prefix-work\n---\n#Place #Place #work/child #prefix-work\n"
    );

    // A flow-list tags entry is edited item by item beside the body edit.
    let flow = Document::parse("---\ntags: [darft, other]\n---\n#darft\n")
        .rewrite_tags(&[TagRewrite::new("darft", "draft")], str::to_lowercase)
        .expect("a proven edit");
    assert_eq!(flow.rewritten, [Ok(2)]);
    assert_eq!(flow.text, "---\ntags: [draft, other]\n---\n#draft\n");
    let commented = Document::parse("---\ntags: ['darft', \"other\"] # note\n---\n")
        .rewrite_tags(&[TagRewrite::new("darft", "draft")], str::to_lowercase)
        .expect("a proven edit");
    assert_eq!(
        commented.text,
        "---\ntags: ['draft', \"other\"] # note\n---\n"
    );

    // Heading edits land at each tag's own position past similar non-tag text.
    for (heading_src, expected) in [
        ("# #darftx and #darft\n", "# #darftx and #draft\n"),
        ("# C#darft and #darft\n", "# C#darft and #draft\n"),
    ] {
        let out = Document::parse(heading_src)
            .rewrite_tags(&[TagRewrite::new("darft", "draft")], str::to_lowercase)
            .expect("a proven edit");
        assert_eq!(out.text, expected);
        assert_eq!(out.rewritten, [Ok(1)]);
    }
}

#[test]
fn tag_rewrite_refusals_folded_escaped_boolean_and_case_only() {
    for source in [
        "---\ntags:\n  - >-\n    darft\n  - other\n---\n#darft\n",
        "---\ntags:\n  - \"darf\\u0074\"\n  - other\n---\n#darft\n",
    ] {
        assert_eq!(
            Document::parse(source)
                .rewrite_tags(&[TagRewrite::new("darft", "draft")], str::to_lowercase),
            Err(RewriteSkip::Unrepresentable),
            "{source:?}"
        );
    }

    // Plain scalar reading as a boolean cannot carry the requested tag.
    assert_eq!(
        Document::parse("---\ntags: work\n---\n#work")
            .rewrite_tags(&[TagRewrite::new("work", "true")], str::to_lowercase),
        Err(RewriteSkip::WouldCorruptFrontmatter)
    );

    // Case-only respelling of the same folded name is refused.
    assert_eq!(
        Document::parse("#darft")
            .rewrite_tags(&[TagRewrite::new("darft", "DARFT")], str::to_lowercase)
            .unwrap()
            .rewritten,
        [Err(RewriteSkip::Unrepresentable)]
    );
}

#[test]
fn tag_batch_non_chaining_and_refusals() {
    let result = Document::parse("#old #new #bad #conflict")
        .rewrite_tags(
            &[
                TagRewrite::new("old", "new"),
                TagRewrite::new("new", "done"),
                TagRewrite::new("bad", "BAD"),
                TagRewrite::new("conflict", "one"),
                TagRewrite::new("conflict", "two"),
            ],
            str::to_lowercase,
        )
        .unwrap();
    assert_eq!(result.text, "#new #done #bad #conflict");
    assert_eq!(
        result.rewritten,
        [
            Ok(1),
            Ok(1),
            Err(RewriteSkip::Unrepresentable),
            Err(RewriteSkip::ConflictingRewrites),
            Err(RewriteSkip::ConflictingRewrites)
        ]
    );
}

#[test]
fn anchor_rewrite_keeps_the_escaped_bar_of_a_table_cell() {
    let table = |heading: &str| {
        format!(
            "| a | b |\n| --- | --- |\n\
             | [[t#{heading}\\|text]] | [[t#{heading} \\| text]] |\n"
        )
    };
    let rewritten = Document::parse(&table("Old Part"))
        .rewrite_anchors(&[AnchorRewrite::new(
            LinkFamily::Wikilink,
            "t",
            "Old Part",
            "New Part",
        )])
        .expect("a proven edit");
    assert_eq!(rewritten.rewritten, [Ok(2)]);
    assert_eq!(rewritten.text, table("New Part"));

    // A plain bar directly after the heading takes one backslash ending it as
    // its escape, so the heading's own is written beside it. An escaped bar can
    // stand in a table, where the doubled backslash would end the cell. Padding
    // between the two keeps them apart.
    let unrepresentable = Err(RewriteSkip::Unrepresentable);
    for (source, expected, text) in [
        ("[[t#a\\|text]]", unrepresentable, "[[t#a\\|text]]"),
        ("[[t#a|text]]", Ok(1), "[[t#b\\\\|text]]"),
        ("[[t#a |text]]", Ok(1), "[[t#b\\ |text]]"),
        ("[[t#a \\|text]]", Ok(1), "[[t#b\\ \\|text]]"),
        ("[[t#a]]", Ok(1), "[[t#b\\]]"),
    ] {
        let rewritten = Document::parse(source)
            .rewrite_anchors(&[AnchorRewrite::new(LinkFamily::Wikilink, "t", "a", "b\\")])
            .expect("a proven edit");
        assert_eq!(rewritten.rewritten, [expected], "{source}");
        assert_eq!(rewritten.text, text, "{source}");
    }
}

/// **A heading ending in a backslash is written before a plain bar**, which
/// gains the backslash that keeps the heading's own.
#[test]
fn anchor_rewrite_writes_a_heading_ending_in_a_backslash_before_a_plain_bar() {
    let source = "[[a#Old|x]] [[a#Old]] [[a#Old |x]]\n\n## Head [[a#Old|y]]\n";
    let rewritten = Document::parse(source)
        .rewrite_anchors(&[AnchorRewrite::new(
            LinkFamily::Wikilink,
            "a",
            "Old",
            "Path C:\\",
        )])
        .expect("a proven edit");
    assert_eq!(rewritten.rewritten, [Ok(4)]);
    assert_eq!(
        rewritten.text,
        "[[a#Path C:\\\\|x]] [[a#Path C:\\]] [[a#Path C:\\ |x]]\n\n## Head [[a#Path C:\\\\|y]]\n"
    );
    for link in Document::parse(&rewritten.text).links() {
        assert_eq!(link.anchor.as_deref(), Some("Path C:\\"), "{}", link.raw);
    }
}
