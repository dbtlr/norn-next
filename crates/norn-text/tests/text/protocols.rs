//! Protocol recognition: which target prefixes are read as a protocol, which
//! are ordinary bytes, and what recognition is forbidden from changing.

use norn_text::{
    AddressRewrite, BodyScan, Document, Link, LinkFamily, Resolution, RewriteSkip, RewrittenLinks,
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

fn rewrite(raw: &str, from: &str, to: &str) -> RewrittenLinks {
    Document::parse(raw)
        .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, from, to)])
        .expect("a batch proven within its reads")
}

fn only_markdown(body: &str) -> Link {
    let mut links = BodyScan::new(body)
        .links()
        .into_iter()
        .filter(|link| link.family == LinkFamily::Markdown);
    let link = links.next().expect("one markdown link");
    assert!(
        links.next().is_none(),
        "expected exactly one markdown link in {body:?}"
    );
    link
}

#[test]
fn valid_lowercase_schemes_and_first_sentinel_split() {
    for (raw, protocol, target) in [
        ("[[vault://Note]]", "vault", "Note"),
        ("[[https://example.com]]", "https", "example.com"),
        ("[[a://b]]", "a", "b"),
        ("[[svn+ssh://host/repo]]", "svn+ssh", "host/repo"),
        ("[[view-source://x]]", "view-source", "x"),
        ("[[z39.50r://x]]", "z39.50r", "x"),
        // Only the first sentinel splits; the rest belongs to the stem.
        (
            "[[vault://https://example.com]]",
            "vault",
            "https://example.com",
        ),
    ] {
        let link = only(raw);
        assert_eq!(link.family, LinkFamily::Wikilink);
        assert_eq!(
            link.protocol.as_deref(),
            Some(protocol),
            "protocol of {raw}"
        );
        assert_eq!(link.target, target, "target of {raw}");
    }

    // Recognition reports protocol without resolving or supplying `vault://`.
    let internal = only("[[vault://Note]]");
    let external = only("[[https://example.com]]");
    assert_eq!(internal.resolution(), Resolution::Protocol("vault"));
    assert_eq!(external.resolution(), Resolution::Protocol("https"));

    let bare = only("[[Note]]");
    assert_eq!(bare.protocol, None);
    assert_eq!(bare.target, internal.target);
    assert_ne!(bare, internal);
    assert_eq!(bare.raw, "[[Note]]");
    assert_eq!(internal.raw, "[[vault://Note]]");
    assert_eq!(only("[[vault:Note]]").protocol, None);
    assert_eq!(rewrite("[[Note]]", "Note", "Other").text, "[[Other]]");
}

#[test]
fn single_colon_uppercase_malformed_and_empty_stem_are_ordinary_targets() {
    for (raw, target) in [
        ("[[note:draft]]", "note:draft"),
        ("[[todo: buy milk]]", "todo: buy milk"),
        ("[[mailto:person@example.com]]", "mailto:person@example.com"),
        ("[[doi:10.1000/182]]", "doi:10.1000/182"),
        ("[[vault:/Note]]", "vault:/Note"),
        ("[[10:30 standup]]", "10:30 standup"),
        ("[[vault://]]", "vault://"),
        ("[[HTTPS://example.com]]", "HTTPS://example.com"),
        ("[[Vault://Note]]", "Vault://Note"),
        ("[[vaulT://Note]]", "vaulT://Note"),
        ("[[://Note]]", "://Note"),
        ("[[1vault://Note]]", "1vault://Note"),
        ("[[_vault://Note]]", "_vault://Note"),
        ("[[va ult://Note]]", "va ult://Note"),
        ("[[vau_lt://Note]]", "vau_lt://Note"),
    ] {
        let link = only(raw);
        assert_eq!(link.protocol, None, "protocol of {raw}");
        assert_eq!(link.target, target, "target of {raw}");
    }
}

#[test]
fn protocol_composes_with_padding_fragments_titles_embeds_and_markdown() {
    // Whitespace behind the sentinel is padding, not stem, and survives rewrites.
    let link = only("[[vault:// Note]]");
    assert_eq!(link.protocol.as_deref(), Some("vault"));
    assert_eq!(link.target, "Note");
    assert_eq!(
        rewrite("[[vault:// Note]]", "vault://Note", "vault://Note").text,
        "[[vault:// Note]]"
    );
    assert_eq!(
        rewrite("[[vault:// Note]]", "vault://Note", "vault://Renamed").text,
        "[[vault:// Renamed]]"
    );

    let padded = only("[[ vault://  Note #Head | Shown ]]");
    assert_eq!(padded.target, "Note");
    assert_eq!(padded.anchor.as_deref(), Some("Head"));
    assert_eq!(
        rewrite(
            "[[ vault://  Note #Head | Shown ]]",
            "vault://Note",
            "vault://New"
        )
        .text,
        "[[ vault://  New #Head | Shown ]]"
    );

    // Fragments, block refs, titles, and embeds compose with protocols.
    let anchored = only("[[vault://Note#Heading|Shown]]");
    assert_eq!(anchored.protocol.as_deref(), Some("vault"));
    assert_eq!(anchored.target, "Note");
    assert_eq!(anchored.anchor.as_deref(), Some("Heading"));
    assert_eq!(anchored.title.as_deref(), Some("Shown"));

    let referenced = only("[[atlas://Note#^blk]]");
    assert_eq!(referenced.protocol.as_deref(), Some("atlas"));
    assert_eq!(referenced.block_ref.as_deref(), Some("blk"));

    let embedded = only("![[vault://Image.png]]");
    assert!(embedded.embed);
    assert_eq!(embedded.protocol.as_deref(), Some("vault"));
    assert_eq!(embedded.target, "Image.png");

    // Inline Markdown destinations follow the same protocol grammar.
    let external = only_markdown("[Home](https://example.com/page#top)\n");
    assert_eq!(external.protocol.as_deref(), Some("https"));
    assert_eq!(external.target, "example.com/page");
    assert_eq!(external.anchor.as_deref(), Some("top"));

    let relative = only_markdown("[Note](./note.md)\n");
    assert_eq!(relative.protocol, None);
    assert_eq!(relative.target, "./note.md");

    let colon = only_markdown("[Mail](mailto:person@example.com)\n");
    assert_eq!(colon.protocol, None);
    assert_eq!(colon.target, "mailto:person@example.com");
}

#[test]
fn protocol_identity_and_vault_stem_rewrites_preserve_bytes() {
    for raw in [
        "[[vault://Note]]",
        "![[vault://Note]]",
        "[[ vault://Note | Shown ]]",
        "[[vault://Note#Heading|Shown]]",
    ] {
        let out = rewrite(raw, "vault://Note", "vault://Note");
        assert_eq!(out.text, raw, "rewriting {raw:?} to itself");
        assert_eq!(out.rewritten, 1, "rewriting {raw:?} to itself");
    }

    assert_eq!(
        rewrite("[[vault://Old|Shown]]", "vault://Old", "vault://New").text,
        "[[vault://New|Shown]]"
    );
    assert_eq!(
        rewrite("[[ vault://Old #Heading]]", "vault://Old", "vault://New").text,
        "[[ vault://New #Heading]]"
    );
}

#[test]
fn non_vault_protocols_never_rewrite_and_protocol_bearing_stems_are_refused() {
    for raw in [
        "[[https://Old Note|Docs]]",
        "[[https://example.com/page]]",
        "[[https://example.com/a/b#frag]]",
        "![[atlas://Image.png]]",
        "[[svn+ssh://host/repo]]",
    ] {
        let link = only(raw);
        assert!(link.stem_range.is_some(), "stem span of {raw:?}");
        let from = format!("{}://{}", link.protocol.expect("a protocol"), link.target);
        let out = rewrite(raw, &from, "Renamed");
        assert_eq!(out.text, raw, "rewriting {raw:?}");
        assert_eq!(out.rewritten, 0, "rewriting {raw:?}");
        assert!(out.skipped.is_empty(), "rewriting {raw:?}");
    }

    // Single-colon targets are ordinary targets and rewrite normally.
    assert_eq!(
        rewrite("[[note:draft]]", "note:draft", "New").text,
        "[[New]]"
    );

    // A stem that would re-parse as a protocol is refused.
    for bad in ["vault://x", "https://example.com", "a://b"] {
        let out = rewrite("[[Old]]", "Old", bad);
        assert_eq!(out.text, "[[Old]]", "rewriting with {bad:?}");
        assert_eq!(
            out.skipped
                .iter()
                .map(|skip| skip.reason)
                .collect::<Vec<_>>(),
            [RewriteSkip::Unrepresentable],
            "rewriting with {bad:?}"
        );
    }

    for fine in ["note:draft", "HTTPS://x", "vault:/x"] {
        assert_eq!(
            rewrite("[[Old]]", "Old", fine).text,
            format!("[[{fine}]]"),
            "{fine:?}"
        );
    }
}
