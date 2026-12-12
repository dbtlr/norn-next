//! Anchor addressing: what a heading's slug is, how two headings with the
//! same text are told apart, how link families record fragments raw, and
//! which block a `^id` marker names.

use norn_text::{BodyScan, Link, LinkFamily, slugify};

fn slugs(body: &str) -> Vec<String> {
    BodyScan::new(body)
        .headings()
        .iter()
        .map(|heading| heading.slug.clone())
        .collect()
}

fn only_wikilink(body: &str) -> Link {
    BodyScan::new(body).wikilinks().remove(0)
}

fn only_markdown(body: &str) -> Link {
    BodyScan::new(body)
        .links()
        .into_iter()
        .find(|link| link.family == LinkFamily::Markdown)
        .expect("a markdown link")
}

fn block_of<'a>(body: &'a str, id: &str) -> &'a str {
    let scan = BodyScan::new(body);
    let definition = scan
        .block_ids()
        .into_iter()
        .find(|block| block.id == id)
        .unwrap_or_else(|| panic!("no definition of `{id}` in {body:?}"));
    &body[scan.block_extent(definition.span.byte_offset)]
}

#[test]
fn slug_normalization_unicode_combining_and_whitespace() {
    // ASCII lowercasing, punctuation stripping, runs preserved, padding trimmed.
    for (input, expected) in [
        ("What? Really!", "what-really"),
        ("Hello, World", "hello-world"),
        ("Heading 1.2.3", "heading-123"),
        ("snake_case and kebab-case", "snake_case-and-kebab-case"),
        ("  padded  ", "padded"),
        ("HELLO   WORLD", "hello---world"),
        ("---", "---"),
        // Letters in every alphabet survive intact.
        ("日本語", "日本語"),
        ("한국어", "한국어"),
        ("Café Münster", "café-münster"),
        ("Проект", "проект"),
        // Combining marks survive, including lowercased dotted İ.
        ("हिन्दी", "हिन्दी"),
        ("İstanbul", "i\u{307}stanbul"),
        ("cafe\u{301}", "cafe\u{301}"),
        // Only ASCII space turns into a hyphen; tab and NBSP are dropped.
        ("A B", "a-b"),
        ("A\tB", "ab"),
        ("A\u{A0}B", "ab"),
    ] {
        assert_eq!(slugify(input), expected, "slugify({input:?})");
    }
    assert_ne!(slugify("日本語"), slugify("한국어"));

    // Headings carry the slug of their flattened text (ATX and setext).
    assert_eq!(slugs("## What? Really!\n"), ["what-really"]);
    assert_eq!(slugs("## Use `norn` **now**\n"), ["use-norn-now"]);
    assert_eq!(slugs("Setext Title\n===\n"), ["setext-title"]);
    assert_eq!(slugs("## A\u{A0}B\n"), ["ab"]);
}

#[test]
fn slug_document_order_deduplication_and_collision_stepping() {
    assert_eq!(
        slugs("# Notes\n\n# Notes\n\n# Notes\n"),
        ["notes", "notes-1", "notes-2"]
    );
    // A suffixed slug already issued is stepped past rather than duplicated.
    assert_eq!(slugs("# a\n\n# a\n\n# a-1\n"), ["a", "a-1", "a-1-1"]);
    // Free function is the unsuffixed base form; scan deduplicates.
    assert_eq!(slugify("Notes"), "notes");
    assert_eq!(slugify("Notes"), slugify("Notes"));
    assert_eq!(slugs("# Notes\n\n# Notes\n"), ["notes", "notes-1"]);
    // Unsluggable headings are still distinguished.
    assert_eq!(slugs("# ???\n\n# !!!\n"), ["", "-1"]);
}

#[test]
fn link_family_anchors_and_block_refs() {
    let body = "## What? Really!\n\n[[Note#What? Really!]] and [t](./note.md#what-really)\n";
    let scan = BodyScan::new(body);
    let heading = &scan.headings()[0];
    assert_eq!(heading.text, "What? Really!");
    assert_eq!(heading.slug, "what-really");
    assert_eq!(
        scan.wikilinks().remove(0).anchor.as_deref(),
        Some("What? Really!")
    );
    assert_eq!(
        only_markdown(body).anchor.as_deref(),
        Some(heading.slug.as_str())
    );

    // Wikilink anchors are never slugged.
    for (raw, anchor) in [
        ("[[Note#What? Really!]]\n", "What? Really!"),
        ("[[Note#Mixed Case Heading]]\n", "Mixed Case Heading"),
        ("[[Note#日本語]]\n", "日本語"),
        ("[[Note#  padded  ]]\n", "  padded"),
    ] {
        assert_eq!(
            only_wikilink(raw).anchor.as_deref(),
            Some(anchor),
            "anchor of {raw:?}"
        );
    }

    // Markdown fragments are recorded as written after one percent-decode.
    for (raw, anchor) in [
        ("[t](./note.md#what-really)\n", "what-really"),
        ("[t](./note.md#What%20Really)\n", "What Really"),
        ("[t](./note.md#日本語)\n", "日本語"),
    ] {
        assert_eq!(
            only_markdown(raw).anchor.as_deref(),
            Some(anchor),
            "anchor of {raw:?}"
        );
    }

    // Block references split identically in both families.
    let wikilink = only_wikilink("[[Note#^blk]]\n");
    let markdown = only_markdown("[t](./note.md#^blk)\n");
    assert_eq!(wikilink.block_ref.as_deref(), Some("blk"));
    assert_eq!(markdown.block_ref.as_deref(), Some("blk"));
    assert_eq!(wikilink.anchor, None);
    assert_eq!(markdown.anchor, None);
}

#[test]
fn block_extent_for_paragraphs_headings_tables_and_html() {
    assert_eq!(
        block_of("intro\n\nfirst line\nsecond line ^para\n\nafter\n", "para"),
        "first line\nsecond line ^para"
    );
    assert_eq!(block_of("only ^solo", "solo"), "only ^solo");
    assert_eq!(
        block_of("> quoted line\n> more ^q\n\nafter\n", "q"),
        "quoted line\n> more ^q"
    );
    assert_eq!(
        block_of(
            "intro\n\n| a | b |\n|---|---|\n| c | d | ^t\n\nafter\n",
            "t"
        ),
        "| a | b |\n|---|---|\n| c | d | ^t"
    );
    assert_eq!(block_of("<div>\ntext ^hb\n</div>\n", "hb"), "text ^hb");
    assert_eq!(block_of("## Title ^h\nbody\n", "h"), "## Title ^h");
}

#[test]
fn block_extent_for_list_items_and_inline_markup() {
    assert_eq!(
        block_of("- one\n- two ^item\n- three\n", "item"),
        "two ^item"
    );
    assert_eq!(
        block_of("- one\n\n- two ^item\n\n- three\n", "item"),
        "two ^item"
    );
    let nested = "- parent ^top\n  - child ^deep\n- sibling\n";
    assert_eq!(block_of(nested, "top"), "parent ^top");
    assert_eq!(block_of(nested, "deep"), "child ^deep");

    // Tight list item opening with inline markup keeps the markup.
    for (body, id, held) in [
        ("- **bold** ^b1\n", "b1", "**bold** ^b1"),
        ("- *em* ^e1\n- other\n", "e1", "*em* ^e1"),
        ("- [link](x.md) tail ^l1\n", "l1", "[link](x.md) tail ^l1"),
        ("- `code` ^c1\n", "c1", "`code` ^c1"),
        ("1. **bold** ^o1\n2. two\n", "o1", "**bold** ^o1"),
        ("- one\n  - *deep* ^d1\n", "d1", "*deep* ^d1"),
    ] {
        assert_eq!(block_of(body, id), held, "for {body:?}");
    }

    // Heading or fence inside a list item stays distinct from the item's text.
    let with_heading = "- intro\n  # H ^mx\n  tail ^tl\n";
    assert_eq!(block_of(with_heading, "mx"), "# H ^mx");
    assert_eq!(block_of(with_heading, "tl"), "tail ^tl");

    let with_fence = "- intro ^i\n  ```\n  x\n  ```\n  tail ^t\n- sib ^sib\n";
    assert_eq!(block_of(with_fence, "i"), "intro ^i");
    assert_eq!(block_of(with_fence, "t"), "tail ^t");
    assert_eq!(block_of(with_fence, "sib"), "sib ^sib");
}

#[test]
fn block_extent_for_marker_after_closing_fence() {
    for (body, id, held) in [
        (
            "intro\n\n```rust\nfn main() {}\n```\n^code\n\nafter\n",
            "code",
            "```rust\nfn main() {}\n```",
        ),
        ("```\nx\n```\n\n^loose\n", "loose", "^loose"),
        ("```\nx\n```\ntext ^pa\n", "pa", "text ^pa"),
        ("```\nx\n```\n\u{a0}^nb\n", "nb", "\u{a0}^nb"),
        ("> ```\n> x\n> ```\n> ^qf\n", "qf", "```\n> x\n> ```"),
        (
            "- item\n  ```\n  x\n  ```\n  ^lf\n",
            "lf",
            "```\n  x\n  ```",
        ),
        ("- ```\n  x\n  ```\n- ^s\n", "s", "^s"),
        ("> ```\n> x\n> ```\n> > ^nq\n", "nq", "^nq"),
        ("> ```\n> x\n> ```\n>\n> ^gap\n", "gap", "^gap"),
    ] {
        assert_eq!(block_of(body, id), held, "for {body:?}");
    }
}

#[test]
fn block_extent_on_lone_cr_body() {
    let lf = "intro\n\nfirst\nsecond ^para\n\n- a\n- b ^item\n";
    let cr = lf.replace('\n', "\r");
    assert_eq!(block_of(&cr, "para"), "first\rsecond ^para");
    assert_eq!(block_of(&cr, "item"), "b ^item");
}
