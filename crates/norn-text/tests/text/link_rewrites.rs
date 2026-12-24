//! Rewriting a document's links: body wikilinks, frontmatter wikilinks,
//! Markdown links, code opacity, read-back verification, batches, and shared bytes.

use norn_text::{
    AddressRewrite, Document, FRONTMATTER_MAX_BYTES, LinkFamily, RewriteSkip, RewrittenLinks,
};

fn rewrite(source: &str, family: LinkFamily, from: &str, to: &str) -> RewrittenLinks {
    batch(source, &[(family, from, to)])
}

fn batch(source: &str, rewrites: &[(LinkFamily, &str, &str)]) -> RewrittenLinks {
    let rewrites: Vec<AddressRewrite> = rewrites
        .iter()
        .map(|&(family, from, to)| AddressRewrite::new(family, from, to))
        .collect();
    Document::parse(source)
        .rewrite_links(&rewrites)
        .expect("a batch proven within its reads")
}

fn reasons(rewritten: &RewrittenLinks) -> Vec<RewriteSkip> {
    rewritten.skipped.iter().map(|skip| skip.reason).collect()
}

fn assert_skipped_as_unrepresentable(source: &str, family: LinkFamily, to: &str) {
    let out = rewrite(source, family, "a", to);
    assert_eq!(out.text, source, "to {to:?} in {source:?}");
    assert_eq!(out.rewritten, 0, "to {to:?} in {source:?}");
    assert_eq!(
        reasons(&out),
        [RewriteSkip::Unrepresentable],
        "to {to:?} in {source:?}"
    );
}

#[test]
fn body_wikilink_and_markdown_family_isolation() {
    let source = "prose [[Old]] and ![[ Old | Shown ]] and [[Old#Heading]]\n\
                  and ![[ Old #^blk|t ]] and [[Older]] and [[keep|Old]]\n\
                  and [t](Old) too\n";
    let out = rewrite(source, LinkFamily::Wikilink, "Old", "New");
    assert_eq!(
        out.text,
        "prose [[New]] and ![[ New | Shown ]] and [[New#Heading]]\n\
         and ![[ New #^blk|t ]] and [[Older]] and [[keep|Old]]\n\
         and [t](Old) too\n"
    );
    assert_eq!(out.rewritten, 4);
    assert!(out.skipped.is_empty());

    let md = rewrite(
        "[[old.md]] and [t](old.md)\n",
        LinkFamily::Markdown,
        "old.md",
        "new.md",
    );
    assert_eq!(md.text, "[[old.md]] and [t](new.md)\n");
    assert_eq!(md.rewritten, 1);
}

#[test]
fn links_inside_code_are_never_rewritten_for_either_family() {
    let source = "```\n[[Old]] [t](Old)\n```\n\n    [[Old]] [t](Old)\n\n\
                  `[[Old]]` and `[t](Old)` and [[Old]] and [t](Old)\n";
    for (family, tail) in [
        (
            LinkFamily::Wikilink,
            "`[[Old]]` and `[t](Old)` and [[New]] and [t](Old)\n",
        ),
        (
            LinkFamily::Markdown,
            "`[[Old]]` and `[t](Old)` and [[Old]] and [t](New)\n",
        ),
    ] {
        let out = rewrite(source, family, "Old", "New");
        assert_eq!(
            out.text,
            format!("```\n[[Old]] [t](Old)\n```\n\n    [[Old]] [t](Old)\n\n{tail}"),
            "{family:?}"
        );
        assert_eq!(out.rewritten, 1, "{family:?}");
        assert!(out.skipped.is_empty(), "{family:?}");
    }
}

#[test]
fn frontmatter_wikilinks_rewrite_in_place_while_markdown_stays_body_only() {
    let source = "---\n\
                  title: '[[Old]]'  # kept\n\
                  up: \"[[Old|Parent]]\"\n\
                  plain: see [[Old]] and [[Old#Part]] and [[Other]]\n\
                  related:\n  - \"[[Old]]\"\n  - see [[ Old ]]\n  - '[[Other]]'\n\
                  ---\n\
                  body [[Old]]\n";
    let out = rewrite(source, LinkFamily::Wikilink, "Old", "New");
    assert_eq!(
        out.text,
        "---\n\
         title: '[[New]]'  # kept\n\
         up: \"[[New|Parent]]\"\n\
         plain: see [[New]] and [[New#Part]] and [[Other]]\n\
         related:\n  - \"[[New]]\"\n  - see [[ New ]]\n  - '[[Other]]'\n\
         ---\n\
         body [[New]]\n"
    );
    assert_eq!(out.rewritten, 7);
    assert!(out.skipped.is_empty());

    let md = rewrite(
        "---\nsee: '[t](old.md)'\n---\n[t](old.md)\n",
        LinkFamily::Markdown,
        "old.md",
        "new.md",
    );
    assert_eq!(md.text, "---\nsee: '[t](old.md)'\n---\n[t](new.md)\n");
    assert_eq!(md.rewritten, 1);
}

#[test]
fn frontmatter_quoting_corruption_skips_offending_property_and_keeps_body() {
    for (source, to) in [
        ("---\nup: \"[[Old]]\"\n---\n[[Old]]\n", "a\"b"),
        ("---\nup: \"[[Old]]\"\n---\n[[Old]]\n", "a\\tb"),
        ("---\nup: '[[Old]]'\n---\n[[Old]]\n", "it's"),
        ("---\nup: see [[Old]]\n---\n[[Old]]\n", "a: b"),
        ("---\nup:\n  - see [[Old]]\n---\n[[Old]]\n", "a: b"),
    ] {
        let out = rewrite(source, LinkFamily::Wikilink, "Old", to);
        let (block, _) = source.split_at(source.find("---\n[[").expect("a body") + 4);
        assert_eq!(
            out.text,
            format!("{block}[[{to}]]\n"),
            "{source:?} to {to:?}"
        );
        assert_eq!(out.rewritten, 1);
        assert_eq!(reasons(&out), [RewriteSkip::WouldCorruptFrontmatter]);
        assert_eq!(
            &source[out.skipped[0].link.range().expect("placed")],
            "[[Old]]"
        );
    }

    // One link refused inside a multi-link frontmatter string still rewrites the other.
    let partial = batch(
        "---\nup: '[[a]] [[b]]'\n---\n",
        &[
            (LinkFamily::Wikilink, "a", "it's"),
            (LinkFamily::Wikilink, "b", "c"),
        ],
    );
    assert_eq!(partial.text, "---\nup: '[[a]] [[c]]'\n---\n");
    assert_eq!(partial.rewritten, 1);
    assert_eq!(reasons(&partial), [RewriteSkip::WouldCorruptFrontmatter]);
}

#[test]
fn frontmatter_size_bound_keeps_first_fit_and_orders_skips() {
    let to = "b".repeat(200);
    let pad = "x".repeat(FRONTMATTER_MAX_BYTES - 32 - (to.len() - 1) - 100);
    let source = format!("---\npad: \"{pad}\"\na1: \"[[a]]\"\na2: \"[[a]]\"\n---\n[[a|x\ny]]\n");
    let out = rewrite(&source, LinkFamily::Wikilink, "a", &to);
    assert_eq!(
        out.text,
        format!("---\npad: \"{pad}\"\na1: \"[[{to}]]\"\na2: \"[[a]]\"\n---\n[[a|x\ny]]\n")
    );
    assert_eq!(out.rewritten, 1);
    assert_eq!(
        reasons(&out),
        [
            RewriteSkip::WouldCorruptFrontmatter,
            RewriteSkip::LinkNotRewritable
        ]
    );
    let at: Vec<&str> = out
        .skipped
        .iter()
        .map(|skip| &source[skip.link.range().expect("placed")])
        .collect();
    assert_eq!(at, ["[[a]]", "[[a|x\ny]]"]);
    assert!(source[..out.skipped[0].link.span.unwrap().byte_offset].ends_with("a2: \""));
}

#[test]
fn unplaced_frontmatter_links_and_alias_interactions() {
    let unplaced_src =
        "---\nflow: [\"[[Old]]\"]\nescaped: \"\\x5B[Old]]\"\nnested:\n  at: \"[[Old]]\"\n---\n";
    let unplaced = rewrite(unplaced_src, LinkFamily::Wikilink, "Old", "New");
    assert_eq!(unplaced.text, unplaced_src);
    assert_eq!(unplaced.rewritten, 0);
    assert_eq!(reasons(&unplaced), [RewriteSkip::Unplaced; 3]);
    assert!(unplaced.skipped.iter().all(|skip| skip.link.span.is_none()));

    // Placed link beside an unplaced one still rewrites, keeping skips in document order.
    let mixed = rewrite(
        "---\nsee:\n  - \"\\x5B[Old]]\"\n  - \"[[Old]]\"\n---\n[[Old|x\ny]] and [[Old]]\n",
        LinkFamily::Wikilink,
        "Old",
        "New",
    );
    assert_eq!(
        mixed.text,
        "---\nsee:\n  - \"\\x5B[Old]]\"\n  - \"[[New]]\"\n---\n[[Old|x\ny]] and [[New]]\n"
    );
    assert_eq!(mixed.rewritten, 2);
    assert_eq!(
        reasons(&mixed),
        [RewriteSkip::Unplaced, RewriteSkip::LinkNotRewritable]
    );

    // Placed skip before an unplaced skip stays in document order.
    let ordered = rewrite(
        "---\nup: \"[[a]]\"\nsee: [\"[[a]]\"]\n---\nbody\n",
        LinkFamily::Wikilink,
        "a",
        "a\"b",
    );
    assert_eq!(
        reasons(&ordered),
        [RewriteSkip::WouldCorruptFrontmatter, RewriteSkip::Unplaced]
    );

    // Anchored sequence aliased elsewhere refuses because editing the placed copy mutates the alias.
    let aliased_src = "---\na:\n  &s\n  - \"[[A]]\"\nb: *s\n---\n";
    let aliased = rewrite(aliased_src, LinkFamily::Wikilink, "A", "B");
    assert_eq!(aliased.text, aliased_src);
    assert_eq!(aliased.rewritten, 0);
    assert_eq!(
        reasons(&aliased),
        [RewriteSkip::WouldCorruptFrontmatter, RewriteSkip::Unplaced]
    );
}

#[test]
fn unrepresentable_wikilink_targets_multiline_tokens_and_empty_from() {
    let source = "---\nup: '[[Old]]'\n---\n[[Old]] and ![[ Old | t ]]\n";
    for to in ["a|b", "a#b", "a[b", "a]b", "a\nb", "", " New ", "https://x"] {
        let out = rewrite(source, LinkFamily::Wikilink, "Old", to);
        assert_eq!(out.text, source, "to {to:?}");
        assert_eq!(out.rewritten, 0, "to {to:?}");
        assert_eq!(
            reasons(&out),
            [RewriteSkip::Unrepresentable; 3],
            "to {to:?}"
        );
    }

    let multiline = rewrite(
        "[[Old|Shown\nmore]] and [[Old]]\n",
        LinkFamily::Wikilink,
        "Old",
        "New",
    );
    assert_eq!(multiline.text, "[[Old|Shown\nmore]] and [[New]]\n");
    assert_eq!(multiline.rewritten, 1);
    assert_eq!(reasons(&multiline), [RewriteSkip::LinkNotRewritable]);
    assert_eq!(multiline.skipped[0].link.span.unwrap().byte_offset, 0);

    // Empty `from` never matches same-document anchors.
    let anchor_only = "[[#Heading]] and [t](#frag) and [[Old]]\n";
    for family in [LinkFamily::Wikilink, LinkFamily::Markdown] {
        let out = rewrite(anchor_only, family, "", "New");
        assert_eq!(out.text, anchor_only);
        assert_eq!(out.rewritten, 0);
        assert!(out.skipped.is_empty());
    }
}

#[test]
fn protocol_addressing_independence_external_refusal_and_protocol_change_skips() {
    // External protocol links never match.
    let external = "[[https://Old|Docs]] [[Old]]\n";
    for from in ["Old", "https://Old"] {
        let out = rewrite(external, LinkFamily::Wikilink, from, "New");
        assert_eq!(out.rewritten, usize::from(from == "Old"));
        assert!(out.text.starts_with("[[https://Old|Docs]]"));
        assert!(out.skipped.is_empty());
    }

    // Bare and `vault://` addresses key independently in both families.
    let both = "[[vault://Old|t]] [[Old]] [b](vault://x/old.md) [c](x/old.md)\n";
    assert_eq!(
        rewrite(both, LinkFamily::Wikilink, "Old", "Sub/New").text,
        "[[vault://Old|t]] [[Sub/New]] [b](vault://x/old.md) [c](x/old.md)\n"
    );
    assert_eq!(
        rewrite(both, LinkFamily::Wikilink, "vault://Old", "vault://New").text,
        "[[vault://New|t]] [[Old]] [b](vault://x/old.md) [c](x/old.md)\n"
    );
    assert_eq!(
        rewrite(
            both,
            LinkFamily::Markdown,
            "vault://x/old.md",
            "vault://y/new.md"
        )
        .text,
        "[[vault://Old|t]] [[Old]] [b](vault://y/new.md) [c](x/old.md)\n"
    );
    assert_eq!(
        rewrite(both, LinkFamily::Markdown, "x/old.md", "../y/new.md").text,
        "[[vault://Old|t]] [[Old]] [b](vault://x/old.md) [c](../y/new.md)\n"
    );

    // Changing a link's protocol is refused as unrepresentable.
    for (family, source, from, to) in [
        (LinkFamily::Wikilink, "[[Old]]\n", "Old", "vault://New"),
        (
            LinkFamily::Wikilink,
            "[[vault://Old]]\n",
            "vault://Old",
            "New",
        ),
        (
            LinkFamily::Markdown,
            "[t](old.md)\n",
            "old.md",
            "vault://new.md",
        ),
        (
            LinkFamily::Markdown,
            "[t](vault://old.md)\n",
            "vault://old.md",
            "new.md",
        ),
        (
            LinkFamily::Markdown,
            "[t](old.md)\n",
            "old.md",
            "https://x/new.md",
        ),
    ] {
        let out = rewrite(source, family, from, to);
        assert_eq!(out.text, source);
        assert_eq!(out.rewritten, 0);
        assert_eq!(reasons(&out), [RewriteSkip::Unrepresentable]);
    }
}

#[test]
fn markdown_destination_rewrites_images_percent_encoding_and_angle_brackets() {
    let basic = "[text](old.md \"Tip\") and [t](old.md#Heading) and [t]( old.md#^blk )\n\
                 and ![see [here](old.md)](pic.png) and [t](older.md)\n";
    let out = rewrite(basic, LinkFamily::Markdown, "old.md", "../new.md");
    assert_eq!(
        out.text,
        "[text](../new.md \"Tip\") and [t](../new.md#Heading) and [t]( ../new.md#^blk )\n\
         and ![see [here](../new.md)](pic.png) and [t](older.md)\n"
    );
    assert_eq!(out.rewritten, 4);

    // Inline images keep `!`, alt text, angle brackets, fragments, and nested links.
    let imgs = "![a *b*](old.md#Part) and ![](<old.md>) and [![x](old.md)](old.md) \
                and ![a [b] c](old.md \"Tip\")\n";
    let img_out = rewrite(imgs, LinkFamily::Markdown, "old.md", "../new.md");
    assert_eq!(
        img_out.text,
        "![a *b*](../new.md#Part) and ![](<../new.md>) and [![x](../new.md)](../new.md) \
         and ![a [b] c](../new.md \"Tip\")\n"
    );
    assert_eq!(img_out.rewritten, 5);

    // Percent-encoded destinations match literally; decoded `from` does not match.
    let encoded = "[t](my%20note.md#Part)\n";
    assert_eq!(
        rewrite(
            encoded,
            LinkFamily::Markdown,
            "my%20note.md",
            "your%20note.md"
        )
        .text,
        "[t](your%20note.md#Part)\n"
    );
    assert_eq!(
        rewrite(encoded, LinkFamily::Markdown, "my note.md", "x.md").rewritten,
        0
    );

    // Angle-bracketed destinations keep spaces raw and percent-encode `<` / `>`.
    let angled = "[t](<my note.md#Part> \"Tip\")\n";
    assert_eq!(
        rewrite(angled, LinkFamily::Markdown, "my note.md", "your note.md").text,
        "[t](<your note.md#Part> \"Tip\")\n"
    );
    for (to, expected) in [("a>b", "a%3Eb"), ("a<b", "a%3Cb")] {
        let out = rewrite(angled, LinkFamily::Markdown, "my note.md", to);
        assert_eq!(out.text, format!("[t](<{expected}#Part> \"Tip\")\n"));
        assert_eq!(out.rewritten, 1);
    }
}

#[test]
fn markdown_pipe_encoding_escaped_skips_unrepresentable_and_non_fact_forms() {
    for source in [
        "| h | i |\n|---|---|\n| [x](old.md) | y |\n",
        "[t](old.md)\n",
        "[t](<old.md>)\n",
    ] {
        let out = rewrite(source, LinkFamily::Markdown, "old.md", "a|b.md");
        assert_eq!(out.text, source.replace("old.md", "a%7Cb.md"), "{source:?}");
        assert_eq!(out.rewritten, 1);
    }

    for to in ["a#b", "https://x", ""] {
        let out = rewrite(
            "[t](old.md) and [u](old.md)\n",
            LinkFamily::Markdown,
            "old.md",
            to,
        );
        assert_eq!(out.rewritten, 0);
        assert_eq!(reasons(&out), [RewriteSkip::Unrepresentable; 2]);
    }

    // Escaped destination has no stem span and is skipped as LinkNotRewritable.
    let escaped = rewrite(
        "[t](note\\#draft.md)\n",
        LinkFamily::Markdown,
        "note#draft.md",
        "new.md",
    );
    assert_eq!(escaped.text, "[t](note\\#draft.md)\n");
    assert_eq!(reasons(&escaped), [RewriteSkip::LinkNotRewritable]);

    // Autolinks and reference links produce no link facts and are never touched.
    let non_facts = "<old.md> [t][ref] [ref] ![alt][ref]\n\n[ref]: old.md\n";
    let untouched = rewrite(non_facts, LinkFamily::Markdown, "old.md", "new.md");
    assert_eq!(untouched.text, non_facts);
    assert_eq!(untouched.rewritten, 0);
    assert!(untouched.skipped.is_empty());
}

#[test]
fn rewritten_document_reads_back_identically_and_is_idempotent() {
    let source = "---\nup: '[[Old]]'\nsee: '[[Other]]'\n---\n\
                  # Head\n[[Old#Head|t]] [t](Old) [[#Head]] ![[Old]] [[Other]]\n";
    let before = Document::parse(source);
    let to_new = [AddressRewrite::new(LinkFamily::Wikilink, "Old", "Sub/New")];
    let out = before.rewrite_links(&to_new).expect("proven");
    assert_eq!(out.rewritten, 3);

    let after = Document::parse(&out.text);
    let was: Vec<_> = before
        .frontmatter_wikilinks()
        .into_iter()
        .chain(before.links())
        .collect();
    let is: Vec<_> = after
        .frontmatter_wikilinks()
        .into_iter()
        .chain(after.links())
        .collect();
    assert_eq!(was.len(), is.len());
    for (was, is) in was.iter().zip(&is) {
        let expected = if was.family == LinkFamily::Wikilink && was.target == "Old" {
            "Sub/New"
        } else {
            was.target.as_str()
        };
        assert_eq!(is.target, expected);
        assert_eq!(
            (is.family, is.embed, &is.anchor, &is.block_ref, &is.title),
            (
                was.family,
                was.embed,
                &was.anchor,
                &was.block_ref,
                &was.title
            )
        );
    }

    let again = after.rewrite_links(&to_new).expect("proven");
    assert_eq!(again.text, out.text);
    assert_eq!(again.rewritten, 0);
}

#[test]
fn contextual_read_back_skips_only_positions_that_corrupt_surrounding_syntax() {
    // Backtick pairs with a later code span only at the first occurrence.
    let out = rewrite(
        "[[Old]] then `code` and [[Old]]\n",
        LinkFamily::Wikilink,
        "Old",
        "a`b",
    );
    assert_eq!(out.text, "[[Old]] then `code` and [[a`b]]\n");
    assert_eq!(out.rewritten, 1);
    assert_eq!(reasons(&out), [RewriteSkip::Unrepresentable]);
    assert_eq!(out.skipped[0].link.span.unwrap().byte_offset, 0);

    // Every structural side effect is caught and refused by read-back proof.
    for (source, to) in [
        ("see [[a]] and #tag here -->\n", "<!--"),
        ("x <!-- [[a]] #hidden -->\n", "-->"),
        ("see [[a]] then `rm -rf` -->\n", "<!--"),
        ("[[a]] #tag `code` \">\n", "<x y=\""),
        ("[[a]](dest)\n", "x\\"),
        ("[x]: [[a]]\n===\n", "b c"),
        ("# See [[a]] and b*\n", "*x"),
        ("# See [[a]] and b_\n", "_x"),
        ("# See [[a]] and b**\n", "**x"),
        ("# See [[a]]\n", "x\\"),
        ("[see [[a]] and b*](d)\n", "*x"),
    ] {
        assert_skipped_as_unrepresentable(source, LinkFamily::Wikilink, to);
    }
}

#[test]
fn headings_and_link_titles_holding_rewritten_links_read_back_cleanly() {
    let source = "# See [[a]] #tag\n\nText [[a]] ^blk\n\n## After\n";
    let out = rewrite(source, LinkFamily::Wikilink, "a", "Longer/Name");
    assert_eq!(
        out.text,
        "# See [[Longer/Name]] #tag\n\nText [[Longer/Name]] ^blk\n\n## After\n"
    );
    assert_eq!(out.rewritten, 2);
    let headings = Document::parse(&out.text).headings();
    assert_eq!(headings[0].text, "See [[Longer/Name]] #tag");
    assert_eq!(headings[0].slug, "see-longername-tag");

    let both = rewrite(
        "# See [[a]] here\n\n[see [[a]] too](d)\n",
        LinkFamily::Wikilink,
        "a",
        "b",
    );
    assert_eq!(both.text, "# See [[b]] here\n\n[see [[b]] too](d)\n");
    let doc = Document::parse(&both.text);
    assert_eq!(doc.headings()[0].text, "See [[b]] here");
    assert_eq!(doc.headings()[0].slug, "see-b-here");
    assert_eq!(
        doc.links()
            .into_iter()
            .find(|l| l.family == LinkFamily::Markdown)
            .unwrap()
            .title
            .as_deref(),
        Some("see [[b]] too")
    );

    // Markdown links in ATX/setext headings and beside/sharing brackets with wikilinks.
    for (src, family, from, to, expected, heading) in [
        (
            "# See [t](a)\n",
            LinkFamily::Markdown,
            "a",
            "b",
            "# See [t](b)\n",
            ("See t", "see-t"),
        ),
        (
            "## Guide [the guide](a.md) here\n",
            LinkFamily::Markdown,
            "a.md",
            "b.md",
            "## Guide [the guide](b.md) here\n",
            ("Guide the guide here", "guide-the-guide-here"),
        ),
        (
            "See [t](a)\n===\n",
            LinkFamily::Markdown,
            "a",
            "b",
            "See [t](b)\n===\n",
            ("See t", "see-t"),
        ),
        (
            "# [[a]] [t](a)\n",
            LinkFamily::Markdown,
            "a",
            "b",
            "# [[a]] [t](b)\n",
            ("[[a]] t", "a-t"),
        ),
        (
            "# [[a]](b)\n",
            LinkFamily::Wikilink,
            "a",
            "x",
            "# [[x]](b)\n",
            ("[x]", "x"),
        ),
    ] {
        let out = rewrite(src, family, from, to);
        assert_eq!(out.text, expected, "{src:?}");
        assert_eq!(out.rewritten, 1);
        assert!(out.skipped.is_empty());
        let h = &Document::parse(&out.text).headings()[0];
        assert_eq!((h.text.as_str(), h.slug.as_str()), heading, "{src:?}");
    }
}

#[test]
fn noop_empty_batch_crlf_and_bom_preservation() {
    let source = "\u{feff}---\r\nup: \"[[Old]]\"\r\n---\r\n[[Old]] [t](Old)\r\n";
    let missing = rewrite(source, LinkFamily::Wikilink, "Missing", "New");
    assert_eq!(missing.text, source);
    assert_eq!(missing.rewritten, 0);
    assert!(missing.skipped.is_empty());

    let same = rewrite(source, LinkFamily::Wikilink, "Old", "Old");
    assert_eq!(same.text, source);
    assert!(same.skipped.is_empty());

    let empty = Document::parse(source).rewrite_links(&[]).expect("proven");
    assert_eq!(empty.text, source);
    assert_eq!(empty.rewritten, 0);
    assert!(empty.skipped.is_empty());

    let changed = rewrite(source, LinkFamily::Wikilink, "Old", "New");
    assert_eq!(
        changed.text,
        "\u{feff}---\r\nup: \"[[New]]\"\r\n---\r\n[[New]] [t](Old)\r\n"
    );
    assert_eq!(changed.rewritten, 2);
}

#[test]
fn batch_rewrites_never_chain_and_support_swaps_cycles_and_mixed_keys() {
    let up = (LinkFamily::Markdown, "../index.md", "index.md");
    let down = (LinkFamily::Markdown, "index.md", "e/index.md");
    for rewrites in [[up, down], [down, up]] {
        let out = batch("[p](../index.md) and [s](index.md)\n", &rewrites);
        assert_eq!(out.text, "[p](index.md) and [s](e/index.md)\n");
        assert_eq!(out.rewritten, 2);
        assert!(out.skipped.is_empty());
    }

    let swap = batch(
        "---\nup: '[[a]] [[b]]'\n---\n[[a]] [[b]]\n",
        &[
            (LinkFamily::Wikilink, "a", "b"),
            (LinkFamily::Wikilink, "b", "a"),
        ],
    );
    assert_eq!(swap.text, "---\nup: '[[b]] [[a]]'\n---\n[[b]] [[a]]\n");
    assert_eq!(swap.rewritten, 4);

    let cycle = batch(
        "[[a]] [[b]] [[c]] [[d]]\n",
        &[
            (LinkFamily::Wikilink, "a", "b"),
            (LinkFamily::Wikilink, "b", "c"),
            (LinkFamily::Wikilink, "c", "a"),
        ],
    );
    assert_eq!(cycle.text, "[[b]] [[c]] [[a]] [[d]]\n");
    assert_eq!(cycle.rewritten, 3);

    let mixed = batch(
        "[[Old]] [[vault://Old]] [t](Old) [u](vault://Old)\n",
        &[
            (LinkFamily::Wikilink, "Old", "W"),
            (LinkFamily::Wikilink, "vault://Old", "vault://V"),
            (LinkFamily::Markdown, "Old", "m.md"),
            (LinkFamily::Markdown, "vault://Old", "vault://v.md"),
        ],
    );
    assert_eq!(
        mixed.text,
        "[[W]] [[vault://V]] [t](m.md) [u](vault://v.md)\n"
    );
    assert_eq!(mixed.rewritten, 4);
}

#[test]
fn duplicate_and_conflicting_batch_rewrites() {
    let repeated = batch(
        "[[a]] and [[a|t]]\n",
        &[
            (LinkFamily::Wikilink, "a", "b"),
            (LinkFamily::Wikilink, "a", "b"),
        ],
    );
    assert_eq!(repeated.text, "[[b]] and [[b|t]]\n");
    assert_eq!(repeated.rewritten, 2);
    assert!(repeated.skipped.is_empty());

    let source = "---\nup: '[[a]]'\n---\n[[a]] [[c]] [[a|x\ny]] [t](a)\n";
    let conflicting = batch(
        source,
        &[
            (LinkFamily::Wikilink, "a", "b"),
            (LinkFamily::Wikilink, "c", "d"),
            (LinkFamily::Markdown, "a", "m.md"),
            (LinkFamily::Wikilink, "a", "e"),
        ],
    );
    assert_eq!(
        conflicting.text,
        "---\nup: '[[a]]'\n---\n[[a]] [[d]] [[a|x\ny]] [t](m.md)\n"
    );
    assert_eq!(conflicting.rewritten, 2);
    assert_eq!(reasons(&conflicting), [RewriteSkip::ConflictingRewrites; 3]);
    let at: Vec<&str> = conflicting
        .skipped
        .iter()
        .map(|skip| &source[skip.link.range().expect("placed")])
        .collect();
    assert_eq!(at, ["[[a]]", "[[a]]", "[[a|x\ny]]"]);
}

#[test]
fn links_sharing_brackets_rewrite_cleanly_while_nested_stems_refuse() {
    let wikilink_only = rewrite("[[Old]](x.md)\n", LinkFamily::Wikilink, "Old", "New");
    assert_eq!(wikilink_only.text, "[[New]](x.md)\n");
    assert_eq!(
        Document::parse(&wikilink_only.text)
            .links()
            .into_iter()
            .find(|l| l.family == LinkFamily::Markdown)
            .unwrap()
            .title
            .as_deref(),
        Some("[New]")
    );

    let both = batch(
        "[[a]](b)\n",
        &[
            (LinkFamily::Wikilink, "a", "x"),
            (LinkFamily::Markdown, "b", "y"),
        ],
    );
    assert_eq!(both.text, "[[x]](y)\n");
    assert_eq!(both.rewritten, 2);

    for (src, expected) in [
        ("![[a]](b.md)\n", "![[z]](b.md)\n"),
        ("![[a|al]](b.md)\n", "![[z|al]](b.md)\n"),
        (
            "![[a#H|al]](b.md) and [[a]](b.md)\n",
            "![[z#H|al]](b.md) and [[z]](b.md)\n",
        ),
    ] {
        let out = rewrite(src, LinkFamily::Wikilink, "a", "z");
        assert_eq!(out.text, expected, "{src:?}");
        assert!(out.skipped.is_empty());
    }

    let embed_and_img = batch(
        "![[a]](a.md)\n",
        &[
            (LinkFamily::Wikilink, "a", "z"),
            (LinkFamily::Markdown, "a.md", "z.md"),
        ],
    );
    assert_eq!(embed_and_img.text, "![[z]](z.md)\n");
    assert_eq!(embed_and_img.rewritten, 2);

    // Nested stems (`[t]([[b]])`) cannot be spliced twice; both skip as unrepresentable.
    let nested_src = "[t]([[b]])\n";
    let nested = batch(
        nested_src,
        &[
            (LinkFamily::Markdown, "[[b]]", "c.md"),
            (LinkFamily::Wikilink, "b", "d"),
        ],
    );
    assert_eq!(nested.text, nested_src);
    assert_eq!(nested.rewritten, 0);
    assert_eq!(reasons(&nested), [RewriteSkip::Unrepresentable; 2]);
    let at: Vec<&str> = nested
        .skipped
        .iter()
        .map(|skip| &nested_src[skip.link.range().expect("placed")])
        .collect();
    assert_eq!(at, ["[t]([[b]])", "[[b]]"]);
}

/// A rewrite writes over the address alone, so the `\|` a table cell needs
/// stands as written and the row keeps its cells.
#[test]
fn an_escaped_bar_survives_every_address_rewrite() {
    let table = |name: &str| {
        format!(
            "| a | b |\n| --- | --- |\n\
             | [[{name}\\|text]] | [[{name}#Heading\\|text]] |\n\
             | [[ {name} \\| text ]] | ![[{name}#^block\\|200]] |\n"
        )
    };
    let out = rewrite(&table("Old"), LinkFamily::Wikilink, "Old", "dir/New note");
    assert_eq!(out.text, table("dir/New note"));
    assert_eq!(out.rewritten, 4);
    assert!(out.skipped.is_empty());

    // A heading and a Markdown link's text read the token with the bar
    // unescaped, and the read-back follows them.
    for source in [
        "# See [[Old\\|text]]\n",
        "[see [[Old\\|text]] here](d.md)\n",
        "[[Old\\|text]](d.md)\n",
    ] {
        let out = rewrite(source, LinkFamily::Wikilink, "Old", "New");
        assert_eq!(out.text, source.replace("Old", "New"));
        assert_eq!(out.rewritten, 1, "{source:?}");
    }
}

/// A bar would take a backslash ending the name before it as its escape, so
/// such a name is refused rather than written into a table's cell.
#[test]
fn a_target_ending_in_a_backslash_is_refused() {
    for source in ["[[a|text]]\n", "| [[a\\|text]] | b |\n", "[[a]]\n"] {
        assert_skipped_as_unrepresentable(source, LinkFamily::Wikilink, "x\\");
    }
}
