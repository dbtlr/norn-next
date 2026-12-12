//! `#tag` syntax: what a tag is made of, where a marker counts, and the two
//! homes (body and frontmatter) that share the one grammar.

use norn_text::{BodyScan, Document, Tag};

fn names(tags: &[Tag]) -> Vec<&str> {
    tags.iter().map(|tag| tag.name.as_str()).collect()
}

fn body_tags(body: &str) -> Vec<Tag> {
    BodyScan::new(body).tags()
}

#[test]
fn tag_name_character_set_termination_and_case() {
    assert_eq!(
        names(&body_tags("prose #alpha and #beta here\n")),
        ["alpha", "beta"]
    );
    assert_eq!(
        names(&body_tags("#Work and #work and #WORK\n")),
        ["Work", "work", "WORK"]
    );
    for (body, expected) in [
        ("#tag.\n", "tag"),
        ("#tag, next\n", "tag"),
        ("(#tag)\n", "tag"),
        ("#tag's\n", "tag"),
        ("#tag\n", "tag"),
        ("a #tag!\n", "tag"),
        ("#tag:value\n", "tag"),
        ("#area/project/sub\n", "area/project/sub"),
        ("#snake_case-kebab\n", "snake_case-kebab"),
        ("#v2\n", "v2"),
        ("#1a\n", "1a"),
        ("#2026-07\n", "2026-07"),
        ("#---\n", "---"),
        ("#_\n", "_"),
    ] {
        assert_eq!(names(&body_tags(body)), [expected], "in {body:?}");
    }
}

#[test]
fn tag_unicode_alphabets_combining_marks_and_zwj() {
    for (body, expected) in [
        ("#日本語 prose\n", "日本語"),
        ("#Ünicode\n", "Ünicode"),
        ("#проект/задача\n", "проект/задача"),
        ("#हिन्दी prose\n", "हिन्दी"),
        ("#עִבְרִית\n", "עִבְרִית"),
        ("#café\n", "café"),
        ("#cafe\u{301}\n", "cafe\u{301}"),
        // Zero-width joiner is a format character, so it terminates the run.
        ("#a\u{200D}b\n", "a"),
    ] {
        assert_eq!(names(&body_tags(body)), [expected], "in {body:?}");
    }

    // Unicode numerals alone are not tags; a marker after a combining mark is mid-word.
    for non_tag in ["#٠١٢\n", "#Ⅻ\n", "cafe\u{301}#tag\n"] {
        assert!(body_tags(non_tag).is_empty(), "in {non_tag:?}");
    }
}

#[test]
fn tag_rejection_for_digits_bare_marker_and_word_boundaries() {
    for empty in [
        "#123\n",
        "issue #42 is open\n",
        "a # b\n",
        "##\n",
        "foo#bar\n",
        "issue1#tag\n",
        "snake_case#tag\n",
        "א#tag\n",
    ] {
        assert!(body_tags(empty).is_empty(), "in {empty:?}");
    }

    for valid in [
        "#tag\n",
        "a #tag\n",
        "(#tag)\n",
        "—#tag\n",
        "a-#tag\n",
        "«#tag»\n",
        "。#tag\n",
    ] {
        assert_eq!(names(&body_tags(valid)), ["tag"], "in {valid:?}");
    }
}

#[test]
fn tag_interaction_with_headings_and_code() {
    let lead = BodyScan::new("#tag\n\n# Heading\n");
    assert_eq!(names(&lead.tags()), ["tag"]);
    assert_eq!(lead.headings().len(), 1);
    assert_eq!(lead.headings()[0].text, "Heading");

    let in_heading = BodyScan::new("## Planning #status/active\n");
    assert_eq!(names(&in_heading.tags()), ["status/active"]);
    assert_eq!(in_heading.headings()[0].text, "Planning #status/active");

    // Inline code, fenced code, and indented code are opaque.
    assert_eq!(
        names(&body_tags("before `#ignored` after #real\n")),
        ["real"]
    );
    assert_eq!(
        names(&body_tags("#real\n\n```\n#in-code\n```\n\n#real2\n")),
        ["real", "real2"]
    );
    assert!(body_tags("prose\n\n    #indented\n\nafter\n").is_empty());
}

#[test]
fn hashes_inside_links_autolinks_images_and_reference_constructs_are_not_tags() {
    for body in [
        "[[#Heading]]\n",
        "[[Note#Heading]]\n",
        "![[Note#^blk]]\n",
        "[text](#frag)\n",
        "[text](./note.md#Heading)\n",
        "[[Note#Heading|#Shown]]\n",
        "<https://example.com/#install>\n",
        "<mailto:person@example.com/#note>\n",
        "![alt](./pics/#frag)\n",
        "[label]: ./target/#faq\n",
        "[text][sec-#faq]\n\n[sec-#faq]: ./target/#faq\n",
        "[sec-#faq][]\n\n[sec-#faq]: ./target/#faq\n",
        "[sec-#faq]\n\n[sec-#faq]: ./target/#faq\n",
    ] {
        assert!(body_tags(body).is_empty(), "in {body:?}");
    }

    assert_eq!(names(&body_tags("[[Note#H]] #real\n")), ["real"]);
    assert_eq!(
        names(&body_tags("<https://example.com/#install> #real\n")),
        ["real"]
    );
    // Characterized limitation: bare URL in prose still mints a tag from its fragment.
    assert_eq!(names(&body_tags("see https://x/#setup\n")), ["setup"]);
}

#[test]
fn definition_lines_containers_line_breaks_raw_html_and_footnotes() {
    for body in [
        "> [label]: ./target/#faq\n",
        ">> [label]: ./target/#faq\n",
        "- [label]: ./target/#faq\n",
        "* [label]: ./target/#faq\n",
        "1. [label]: ./target/#faq\n",
        "1) [label]: ./target/#faq\n",
        "> - [label]: ./target/#faq\n",
        "<a href=\"https://x/#frag\">link</a>\n",
        "<img src=\"./p/#frag\">\n",
        "<!-- a comment about #tag -->\n",
        "<div>\n  <a href=\"./p/#frag\">x</a>\n</div>\n",
        "[^fn]: prose with #tag\n",
    ] {
        assert!(body_tags(body).is_empty(), "in {body:?}");
    }

    assert_eq!(names(&body_tags("-[label] #real\n")), ["real"]);
    assert_eq!(names(&body_tags("> a note about #real\n")), ["real"]);
    assert_eq!(names(&body_tags("<b>bold</b> and #real\n")), ["real"]);
    assert_eq!(names(&body_tags("text[^fn] and #real\n")), ["real"]);

    // Definition line mask honors all three line-break styles.
    for break_style in ["\n", "\r\n", "\r"] {
        let leading = format!("[label]: http://x/y{break_style}plain #realtag{break_style}");
        assert_eq!(names(&body_tags(&leading)), ["realtag"], "in {leading:?}");

        let trailing = format!("plain text{break_style}[label]: http://x/#frag{break_style}");
        assert!(body_tags(&trailing).is_empty(), "in {trailing:?}");
    }
}

#[test]
fn body_tag_spans_in_body_and_document_source_coordinates() {
    let body = "line one\nprose #alpha here\n";
    let tags = body_tags(body);
    let span = tags[0].span.expect("a body tag carries a span");
    assert_eq!(span.line, 2);
    assert_eq!(span.column, 7);
    assert_eq!(&body[span.byte_offset..span.byte_offset + 6], "#alpha");

    let source = "---\ntitle: Note\n---\n\n#alpha\n";
    let document = Document::parse(source);
    let doc_tags = document.tags();
    assert_eq!(names(&doc_tags), ["alpha"]);
    let doc_span = doc_tags[0].span.expect("a body tag carries a span");
    assert_eq!(doc_span.line, 5);
    assert_eq!(
        &source[doc_span.byte_offset..doc_span.byte_offset + 6],
        "#alpha"
    );
}

#[test]
fn frontmatter_tags_marker_stripping_character_set_and_scalar_form() {
    let list_doc = Document::parse(
        "---\ntags:\n  - alpha\n  - \"#beta\"\n  - area/project\n  - snake_case-kebab\n  - 日本語\n  - 2026-07\n---\nbody\n",
    );
    assert_eq!(
        names(&list_doc.frontmatter_tags()),
        [
            "alpha",
            "beta",
            "area/project",
            "snake_case-kebab",
            "日本語",
            "2026-07"
        ]
    );

    // Scalar `tags` field holds one tag, with or without leading `#`.
    assert_eq!(
        names(&Document::parse("---\ntags: alpha\n---\n").frontmatter_tags()),
        ["alpha"]
    );
    assert_eq!(
        names(&Document::parse("---\ntags: \"#alpha\"\n---\n").frontmatter_tags()),
        ["alpha"]
    );
}

#[test]
fn frontmatter_entries_are_judged_whole_without_diagnostics() {
    for entry in ["a.b", "tag,", "tag ", " tag", "a b"] {
        let source = format!("---\ntags:\n  - \"{entry}\"\n---\n");
        let document = Document::parse(&source);
        assert!(
            document.frontmatter_tags().is_empty(),
            "frontmatter entry {entry:?}"
        );
    }
    assert_eq!(names(&body_tags("#a.b\n")), ["a"]);
    assert_eq!(names(&body_tags("#tag, next\n")), ["tag"]);

    for scalar in ["a, b", "a b", "\"#a #b\""] {
        let source = format!("---\ntags: {scalar}\n---\n");
        let document = Document::parse(&source);
        assert!(
            document.frontmatter_tags().is_empty(),
            "scalar tags field {scalar:?}"
        );
        assert!(document.diagnostics().is_empty(), "for {scalar:?}");
    }

    let mixed =
        Document::parse("---\ntags:\n  - good\n  - not a tag\n  - 123\n  - \"\"\n  - \"#\"\n---\n");
    assert_eq!(names(&mixed.frontmatter_tags()), ["good"]);
    assert!(mixed.diagnostics().is_empty());
}

#[test]
fn frontmatter_tag_spans_block_vs_flow() {
    let source = "---\ntags:\n  - alpha\n  - beta\n---\n";
    let document = Document::parse(source);
    let tags = document.frontmatter_tags();
    let first = tags[0].span.expect("a block sequence item has a span");
    assert_eq!(first.line, 3);
    assert_eq!(&source[first.byte_offset..first.byte_offset + 5], "alpha");
    assert_eq!(tags[1].span.expect("a span").line, 4);

    let flow = Document::parse("---\ntags: [alpha, \"#beta\"]\n---\n");
    let flow_tags = flow.frontmatter_tags();
    assert_eq!(names(&flow_tags), ["alpha", "beta"]);
    assert!(flow_tags.iter().all(|tag| tag.span.is_none()));
}

#[test]
fn frontmatter_and_body_tags_stay_separate_and_other_fields_are_not_scanned() {
    let document = Document::parse(
        "---\ntitle: Notes on #alpha\nsummary: \"see #beta\"\ncategories:\n  - gamma\ntags:\n  - declared\n---\n\
         prose #written\n",
    );
    assert_eq!(names(&document.frontmatter_tags()), ["declared"]);
    assert_eq!(names(&document.tags()), ["written"]);
}
