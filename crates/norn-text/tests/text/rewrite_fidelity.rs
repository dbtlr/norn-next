//! Rewrite fidelity: a wikilink rewrite writes over the stem's bytes and
//! nothing else.

use norn_text::{
    AddressRewrite, Document, Link, LinkFamily, RewriteSkip, RewrittenLinks,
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

fn respelled(raw: &str, stem: &str) -> RewrittenLinks {
    let link = only(raw);
    let address = |stem: &str| match &link.protocol {
        Some(protocol) => format!("{protocol}://{stem}"),
        None => stem.to_string(),
    };
    Document::parse(raw)
        .rewrite_links(&[AddressRewrite::new(
            LinkFamily::Wikilink,
            address(&link.target),
            address(stem),
        )])
        .expect("a batch proven within its reads")
}

fn rewritten(raw: &str, stem: &str) -> String {
    let out = respelled(raw, stem);
    assert_eq!(out.rewritten, 1, "rewriting {raw:?} to {stem:?}");
    out.text
}

#[test]
fn stem_span_and_byte_preservation_across_wikilink_shapes() {
    for raw in [
        "[[Target]]",
        "![[Target]]",
        "[[ Target | Shown ]]",
        "[[vault://Target#Heading|Shown]]",
        "[[Target#^blk]]",
        "[[#Heading]]",
    ] {
        let link = only(raw);
        let stem = link.stem_range.clone().expect("a wikilink has a stem span");
        assert_eq!(&link.raw[stem], link.target, "stem span of {raw:?}");
    }

    // Every byte outside the stem survives a rewrite, including padding, titles,
    // embeds, fragments, pipes in titles, and multibyte characters.
    for (raw, new_stem, expected) in [
        ("[[Old]]", "New", "[[New]]"),
        ("![[Old]]", "New", "![[New]]"),
        ("[[Old|Shown]]", "New", "[[New|Shown]]"),
        ("![[Old|Shown]]", "New", "![[New|Shown]]"),
        ("[[ Old | Title ]]", "New", "[[ New | Title ]]"),
        ("[[  Old  ]]", "New", "[[  New  ]]"),
        ("[[ Old|  Shown  ]]", "New", "[[ New|  Shown  ]]"),
        ("[[Old#Heading]]", "New", "[[New#Heading]]"),
        ("![[Old#Heading]]", "New", "![[New#Heading]]"),
        ("[[ Old #Heading]]", "New", "[[ New #Heading]]"),
        (
            "![[ Old #Head | Title ]]",
            "NEW",
            "![[ NEW #Head | Title ]]",
        ),
        (
            "[[ Old#Heading | Shown ]]",
            "New",
            "[[ New#Heading | Shown ]]",
        ),
        ("[[Old#^blk]]", "New", "[[New#^blk]]"),
        ("![[ Old#^blk | Shown ]]", "New", "![[ New#^blk | Shown ]]"),
        ("[[vault://Old]]", "New", "[[vault://New]]"),
        (
            "[[ vault://Old#Heading | Shown ]]",
            "New",
            "[[ vault://New#Heading | Shown ]]",
        ),
        (
            "[[Old|Shown | With | Pipes]]",
            "New",
            "[[New|Shown | With | Pipes]]",
        ),
        ("[[ 日本語 | 表示 ]]", "New", "[[ New | 表示 ]]"),
        ("[[Old]]", "日本語", "[[日本語]]"),
    ] {
        assert_eq!(rewritten(raw, new_stem), expected, "rewriting {raw:?}");
    }
}

#[test]
fn rewrite_to_same_target_is_byte_identity() {
    for raw in [
        "[[Target]]",
        "![[Target]]",
        "[[Target|Title]]",
        "![[ Target | Shown ]]",
        "[[ Target #Heading]]",
        "[[Target#Heading|Title]]",
        "[[vault://Target#^blk|Shown]]",
        "[[Target|  odd   spacing  ]]",
    ] {
        assert_eq!(
            rewritten(raw, &only(raw).target),
            raw,
            "rewriting {raw:?} to itself"
        );
    }
}

#[test]
fn unrepresentable_stems_are_refused_in_tokens_tables_and_blockquotes() {
    let raw = "[[ Old | Shown ]]";
    for bad in [
        "a|b",
        "a#b",
        "a[b",
        "a]b",
        "a[[b",
        "a]]b",
        "",
        "   ",
        "\t",
        "\n",
        "a\nb",
        "a\r\nb",
        "vault://x",
        "https://example.com",
        "a://b",
        " New ",
        "New ",
        "\tNew",
        "New\n",
    ] {
        let out = respelled(raw, bad);
        assert_eq!(out.text, raw, "rewriting with {bad:?}");
        assert_eq!(
            out.skipped
                .iter()
                .map(|skip| skip.reason)
                .collect::<Vec<_>>(),
            [RewriteSkip::Unrepresentable],
            "rewriting with {bad:?}"
        );
    }

    for fine in ["a^b", "note:draft", "HTTPS://x", "vault:/x", "a b"] {
        assert_eq!(
            rewritten(raw, fine),
            format!("[[ {fine} | Shown ]]"),
            "{fine:?}"
        );
    }

    for body in [
        "| a | b |\n| --- | --- |\n| [[old]] | x |\n",
        "> quoted [[old]] here\n> still quoted\n",
    ] {
        for bad in ["a\nb", "", " padded "] {
            let out = Document::parse(body)
                .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, "old", bad)])
                .expect("a batch proven within its reads");
            assert_eq!(out.text, body, "rewriting {body:?} to {bad:?}");
            assert_eq!(out.rewritten, 0, "rewriting {body:?} to {bad:?}");
        }
    }
}

#[test]
fn multiline_wikilink_token_refuses_every_rewrite() {
    for raw in [
        "[[Target\nOther]]",
        "[[Target\r\nOther]]",
        "[[ Target\nOther | Shown ]]",
    ] {
        for stem in ["New", only(raw).target.as_str()] {
            let out = respelled(raw, stem);
            assert_eq!(out.text, raw, "rewriting {raw:?} to {stem:?}");
            assert_eq!(
                out.skipped
                    .iter()
                    .map(|skip| skip.reason)
                    .collect::<Vec<_>>(),
                [RewriteSkip::LinkNotRewritable],
                "rewriting {raw:?} to {stem:?}"
            );
        }
    }
}
