//! Inline Markdown links: fact shape, protocol-first resolution, fragments,
//! frontmatter parity, inline images, nesting, and CommonMark scope fences.

use norn_text::{AddressRewrite, BodyScan, Document, Link, LinkFamily, Resolution};

fn markdown_links(body: &str) -> Vec<Link> {
    BodyScan::new(body)
        .links()
        .into_iter()
        .filter(|link| link.family == LinkFamily::Markdown)
        .collect()
}

fn only(body: &str) -> Link {
    let mut links = markdown_links(body).into_iter();
    let link = links.next().expect("one markdown link");
    assert!(
        links.next().is_none(),
        "expected exactly one markdown link in {body:?}"
    );
    link
}

fn targets(links: &[Link]) -> Vec<&str> {
    links.iter().map(|link| link.target.as_str()).collect()
}

#[test]
fn inline_link_decomposition_resolution_raw_destination_and_titles() {
    let link = only("abc [Title](./note.md) def\n");
    assert_eq!(link.family, LinkFamily::Markdown);
    assert_eq!(link.raw, "[Title](./note.md)");
    assert_eq!(link.target, "./note.md");
    assert_eq!(link.title.as_deref(), Some("Title"));
    assert_eq!(link.anchor, None);
    assert_eq!(link.block_ref, None);
    assert_eq!(link.protocol, None);
    assert!(!link.embed);
    assert_eq!(
        &"abc [Title](./note.md) def\n"[link.range().expect("placed")],
        "[Title](./note.md)"
    );
    assert_eq!(link.span.expect("placed").line, 1);
    assert_eq!(link.span.expect("placed").column, 5);

    // Resolution is form-based without protocol, protocol-first when written.
    assert_eq!(
        BodyScan::new("[[norn-links]]\n").wikilinks()[0].resolution(),
        Resolution::Form
    );
    assert_eq!(link.resolution(), Resolution::Form);
    assert_eq!(
        only("[Home](https://example.com)\n").resolution(),
        Resolution::Protocol("https")
    );
    assert_eq!(
        BodyScan::new("[[https://x|Docs]]\n").wikilinks()[0].resolution(),
        Resolution::Protocol("https")
    );
    assert_eq!(
        BodyScan::new("[[vault://Note]]\n").wikilinks()[0].resolution(),
        Resolution::Protocol("vault")
    );

    // Destinations are recorded verbatim.
    for (body, target) in [
        ("[t](note.md)\n", "note.md"),
        ("[t](./note.md)\n", "./note.md"),
        ("[t](../up/note.md)\n", "../up/note.md"),
        ("[t](/rooted/note.md)\n", "/rooted/note.md"),
        ("[t](folder/note.md)\n", "folder/note.md"),
        ("[t](../../way/up.md)\n", "../../way/up.md"),
        ("[t](note%20with%20spaces.md)\n", "note%20with%20spaces.md"),
    ] {
        assert_eq!(only(body).target, target, "target of {body:?}");
    }

    // Bracket text is flattened into title; CommonMark tooltip attribute is ignored.
    assert_eq!(only("[Shown](x.md)\n").title.as_deref(), Some("Shown"));
    assert_eq!(only("[ Padded ](x.md)\n").title.as_deref(), Some("Padded"));
    assert_eq!(only("[](x.md)\n").title.as_deref(), Some(""));
    assert_eq!(
        only("[Use `norn` **now**](x.md)\n").title.as_deref(),
        Some("Use norn now")
    );
    let with_tooltip = only("[Shown](x.md \"Tooltip\")\n");
    assert_eq!(with_tooltip.title.as_deref(), Some("Shown"));
    assert_eq!(with_tooltip.target, "x.md");
    assert_eq!(with_tooltip.raw, "[Shown](x.md \"Tooltip\")");
}

#[test]
fn fragment_splitting_and_single_percent_decoding() {
    let anchored = only("[t](./note.md#Heading)\n");
    assert_eq!(anchored.target, "./note.md");
    assert_eq!(anchored.anchor.as_deref(), Some("Heading"));
    assert_eq!(anchored.block_ref, None);

    let referenced = only("[t](./note.md#^blk)\n");
    assert_eq!(referenced.target, "./note.md");
    assert_eq!(referenced.anchor, None);
    assert_eq!(referenced.block_ref.as_deref(), Some("blk"));

    let same_doc = only("[t](#Heading)\n");
    assert_eq!(same_doc.target, "");
    assert_eq!(same_doc.anchor.as_deref(), Some("Heading"));

    assert_eq!(only("[t](x.md#a#b)\n").anchor.as_deref(), Some("a#b"));

    // Percent-encoded hash in destination is not a fragment.
    let encoded_hash = only("[t](note%23draft.md)\n");
    assert_eq!(encoded_hash.target, "note%23draft.md");
    assert_eq!(encoded_hash.anchor, None);
    assert_eq!(encoded_hash.block_ref, None);

    // Markdown fragments decode once; wikilink fragments stay literal.
    for (written, anchor) in [
        ("[t](x.md#My%20Heading)\n", "My Heading"),
        ("[t](x.md#%c3%bcber)\n", "über"),
        ("[t](x.md#%C3%BCber)\n", "über"),
        ("[t](x.md#100%2525)\n", "100%25"),
        ("[t](x.md#50%-off)\n", "50%-off"),
        ("[t](x.md#a%FFb)\n", "a%FFb"),
        ("[t](%20x.md#a%20b)\n", "a b"),
    ] {
        assert_eq!(only(written).anchor.as_deref(), Some(anchor), "{written:?}");
    }
    assert_eq!(only("[t](%20x.md#a)\n").target, "%20x.md");
    assert_eq!(only("[t](x.md#^a%2Db)\n").block_ref.as_deref(), Some("a-b"));
    assert_eq!(
        BodyScan::new("[[x#My%20Heading]]\n").wikilinks()[0]
            .anchor
            .as_deref(),
        Some("My%20Heading")
    );
}

#[test]
fn code_opacity_document_order_source_coordinates_and_wikilink_rewrite_isolation() {
    assert_eq!(
        targets(&markdown_links("`[t](hidden.md)` and [t](real.md)\n")),
        ["real.md"]
    );
    assert_eq!(
        targets(&markdown_links(
            "[t](real.md)\n\n```\n[t](fenced.md)\n```\n\n    [t](indented.md)\n"
        )),
        ["real.md"]
    );

    let scan = BodyScan::new("[Md](./a.md) then [[Wiki]] then [Md2](./b.md)\n");
    let links = scan.links();
    assert_eq!(targets(&links), ["./a.md", "Wiki", "./b.md"]);
    assert_eq!(
        links.iter().map(|link| link.family).collect::<Vec<_>>(),
        [
            LinkFamily::Markdown,
            LinkFamily::Wikilink,
            LinkFamily::Markdown
        ]
    );
    assert_eq!(targets(&scan.wikilinks()), ["Wiki"]);

    let source = "---\ntitle: Note\n---\n\n[Md](./a.md) and [[Wiki]]\n";
    let doc_links = Document::parse(source).links();
    assert_eq!(targets(&doc_links), ["./a.md", "Wiki"]);
    for link in &doc_links {
        assert_eq!(&source[link.range().expect("placed")], link.raw);
        assert_eq!(link.span.expect("placed").line, 5);
    }

    // Wikilink rewrites never touch Markdown links even when stems are nameable.
    assert_eq!(only("[t](./old.md)\n").stem_range, Some(4..12));
    let out = Document::parse("[t](./old.md) and [[./old.md]]\n")
        .rewrite_links(&[AddressRewrite::new(LinkFamily::Wikilink, "./old.md", "new")])
        .expect("a batch proven within its reads");
    assert_eq!(out.text, "[t](./old.md) and [[new]]\n");
}

/// Carrier of the regression registry's `one-parser-authority-for-link-text` case.
#[test]
fn the_link_universe_is_the_same_whichever_accessor_computes_it() {
    let body = "\
[Md](./a.md) then [[Wiki]] then [[a]](b) and [see [[Inner]] here](./out.md)\n\
\n\
`[[incode]]` and `[t](incode.md)` and a real [[Tight|Shown]]\n\
\n\
```\n[[fenced]]\n[t](fenced.md)\n```\n\
\n\
\x20\x20\x20\x20[[indented]]\n\
\n\
![alt](picture.png) and <https://example.com> and [text][label]\n\
\n\
[label]: ./definition.md#faq\n\
\n\
[t](note\\#draft.md) and [t](<a#b.md>) and [[vault://Proto#H|T]]\n\
\n\
[[日本語#見出し]] and [多字節](./路径.md#锚) and ![[ Padded | Title ]]\n\
\n\
[[Straddling\nAcross]] and [[a^b]] and [t](x.md \"Tooltip\")\n";
    let source = format!("---\ntitle: Note\ntags:\n  - alpha\n---\n\n{body}");
    let offset = source.len() - body.len();

    let scan = BodyScan::new(body);
    let document = Document::parse(&source);

    let universe = [
        (LinkFamily::Markdown, "./a.md"),
        (LinkFamily::Wikilink, "Wiki"),
        (LinkFamily::Wikilink, "a"),
        (LinkFamily::Markdown, "b"),
        (LinkFamily::Markdown, "./out.md"),
        (LinkFamily::Wikilink, "Inner"),
        (LinkFamily::Wikilink, "Tight"),
        (LinkFamily::Markdown, "picture.png"),
        (LinkFamily::Markdown, "note#draft.md"),
        (LinkFamily::Markdown, "a"),
        (LinkFamily::Wikilink, "Proto"),
        (LinkFamily::Wikilink, "日本語"),
        (LinkFamily::Markdown, "./路径.md"),
        (LinkFamily::Wikilink, "Padded"),
        (LinkFamily::Wikilink, "Straddling\nAcross"),
        (LinkFamily::Wikilink, "a^b"),
        (LinkFamily::Markdown, "x.md"),
    ];
    let facts = |links: &[Link]| -> Vec<(LinkFamily, String)> {
        links
            .iter()
            .map(|link| (link.family, link.target.clone()))
            .collect()
    };
    let expected: Vec<(LinkFamily, String)> = universe
        .iter()
        .map(|(family, target)| (*family, (*target).to_string()))
        .collect();
    assert_eq!(facts(&scan.links()), expected, "BodyScan::links");

    let mut both = scan.wikilinks();
    both.extend(
        scan.links()
            .into_iter()
            .filter(|link| link.family == LinkFamily::Markdown),
    );
    both.sort_by_key(|link| link.span.expect("a body link names its bytes").byte_offset);
    assert_eq!(scan.links(), both, "links() is its two families");

    let rebase = |mut link: Link| {
        let span = link.span.as_mut().expect("a body link names its bytes");
        span.byte_offset += offset;
        span.line += source[..offset].lines().count();
        link
    };
    let expected: Vec<Link> = scan.links().into_iter().map(rebase).collect();
    let from_document = document.links();
    assert_eq!(
        from_document
            .iter()
            .map(|link| (
                &link.raw,
                link.family,
                link.span.expect("a placed link").byte_offset
            ))
            .collect::<Vec<_>>(),
        expected
            .iter()
            .map(|link| (
                &link.raw,
                link.family,
                link.span.expect("a placed link").byte_offset
            ))
            .collect::<Vec<_>>(),
        "Document::links is BodyScan::links rebased"
    );
    for link in &from_document {
        assert_eq!(&source[link.range().expect("a placed link")], link.raw);
    }

    assert_eq!(
        document
            .wikilinks()
            .iter()
            .map(|link| link.span.expect("a placed link").byte_offset)
            .collect::<Vec<_>>(),
        scan.wikilinks()
            .iter()
            .map(|link| link.span.expect("a placed link").byte_offset + offset)
            .collect::<Vec<_>>(),
        "Document::wikilinks is BodyScan::wikilinks rebased"
    );
    assert_eq!(
        document
            .links()
            .into_iter()
            .filter(|link| link.family == LinkFamily::Wikilink)
            .collect::<Vec<_>>(),
        document.wikilinks(),
        "the wikilinks in links() are the wikilinks"
    );
}

#[test]
fn frontmatter_parity_wikilinks_only_keys_ignored_and_source_spans() {
    let source = "---\ntitle: Note\nsource: \"[Title](./note.md)\"\nrelated: \"[[Other]]\"\nsee:\n  - \"[[A]]\"\n  - \"[Md](./x.md) and [[B]]\"\n---\n\n[Body](./b.md) [[BodyWiki]]\n";
    let document = Document::parse(source);

    let links = document.frontmatter_wikilinks();
    assert_eq!(targets(&links), ["Other", "A", "B"]);
    for link in &links {
        assert_eq!(&source[link.range().expect("placed")], link.raw);
        assert_eq!(link.family, LinkFamily::Wikilink);
    }
    assert_eq!(
        links
            .iter()
            .map(|l| l.span.unwrap().line)
            .collect::<Vec<_>>(),
        [4, 6, 7]
    );
    assert_eq!(targets(&document.links()), ["./b.md", "BodyWiki"]);

    // Keys spelled as wikilinks are not links.
    let key_doc = Document::parse("---\n\"[[K]]\": v\nsee:\n  \"[[N]]\": \"[[A]]\"\n---\n");
    assert_eq!(targets(&key_doc.frontmatter_wikilinks()), ["A"]);

    // Refused split still reports frontmatter wikilinks unplaced.
    let refused = Document::parse("---\n1: x\nsee: \"[[A]]\"\n---\n");
    assert!(refused.split_refusal().is_some());
    let refused_links = refused.frontmatter_wikilinks();
    assert_eq!(targets(&refused_links), ["A"]);
    assert!(refused_links[0].span.is_none());
}

#[test]
fn frontmatter_unplaced_links_and_escaped_token_isolation() {
    for (source, expected) in [
        ("---\nsee: [\"[[A]]\", \"[[B]]\"]\n---\n", &["A", "B"][..]),
        ("---\nsee: {inner: \"[[A]]\"}\n---\n", &["A"]),
        ("---\nsee: \"[[\\u0041]] and [[B]]\"\n---\n", &["A", "B"]),
        ("---\nsee: \"a\\tb [[A]]\"\n---\n", &["A"]),
        ("---\nsee: 'it''s [[A]]'\n---\n", &["A"]),
        ("---\nsee: |\n  [[A]]\n---\n", &["A"]),
        ("---\nsee: >\n  [[A]]\n---\n", &["A"]),
        ("---\nsee: \"one\n  two [[A]]\"\n---\n", &["A"]),
        ("---\nsee:\n  inner: \"[[A]]\"\n---\n", &["A"]),
        (
            "---\nsee:\n  - inner: \"[[A]]\"\n  - [\"[[B]]\"]\n---\n",
            &["A", "B"],
        ),
        ("---\nsee:\n  a:\n    b:\n      - \"[[A]]\"\n---\n", &["A"]),
    ] {
        let links = Document::parse(source).frontmatter_wikilinks();
        assert_eq!(targets(&links), expected, "in {source:?}");
        assert!(
            links
                .iter()
                .all(|link| link.span.is_none() && link.range().is_none()),
            "in {source:?}"
        );
    }

    // Escaped token cannot steal a later literal token's bytes; two literal tokens get distinct spans.
    let stolen = Document::parse("---\na: \"[[\\u0058]] and [[X]]\"\n---\n");
    let stolen_links = stolen.frontmatter_wikilinks();
    assert_eq!(targets(&stolen_links), ["X", "X"]);
    assert!(stolen_links.iter().all(|link| link.span.is_none()));

    let literal_src = "---\na: \"[[X]] and [[X]]\"\n---\n";
    let literal_links = Document::parse(literal_src).frontmatter_wikilinks();
    assert_eq!(targets(&literal_links), ["X", "X"]);
    assert_ne!(literal_links[0].span, literal_links[1].span);
    for link in &literal_links {
        assert_eq!(&literal_src[link.range().expect("placed")], "[[X]]");
    }
}

#[test]
fn frontmatter_placed_unplaced_order_and_field_attribution() {
    let source = "---\na: \"[[One]]\"\nb: [\"[[Two]]\"]\nc:\n  - \"[[Three]]\"\n  \
                  - \"\\x5B[Four]]\"\nd:\n  e: \"[[Five]]\"\nf: '[[Six]]'\n---\n";
    let links = Document::parse(source).frontmatter_wikilinks();
    assert_eq!(
        targets(&links),
        ["One", "Two", "Three", "Four", "Five", "Six"]
    );
    assert_eq!(
        links
            .iter()
            .map(|link| link.span.is_some())
            .collect::<Vec<_>>(),
        [true, false, true, false, false, true]
    );
    for link in links.iter().filter(|link| link.span.is_some()) {
        assert_eq!(&source[link.range().expect("placed")], link.raw);
    }

    let field_src = "---\na: \"[[One]]\"\nb: [\"[[Two]]\"]\nc:\n  - \"[[Three]]\"\nd:\n  e: \"[[Five]]\"\n---\n[[Body]]\n";
    let doc = Document::parse(field_src);
    let held = doc.frontmatter_field_wikilinks();
    let fields: Vec<(&str, &str, bool)> = held
        .iter()
        .map(|h| (h.field, h.link.target.as_str(), h.link.span.is_some()))
        .collect();
    assert_eq!(
        fields,
        [
            ("a", "One", true),
            ("b", "Two", false),
            ("c", "Three", true),
            ("d", "Five", false),
        ]
    );
    assert_eq!(
        held.into_iter().map(|h| h.link).collect::<Vec<_>>(),
        doc.frontmatter_wikilinks()
    );
}

#[test]
fn inline_images_embed_spans_and_source_coordinates() {
    let link = only("see ![Alt text](./pics/note.md#Part) here\n");
    assert_eq!(link.family, LinkFamily::Markdown);
    assert!(link.embed);
    assert_eq!(link.raw, "![Alt text](./pics/note.md#Part)");
    assert_eq!(link.target, "./pics/note.md");
    assert_eq!(link.anchor.as_deref(), Some("Part"));
    assert_eq!(link.title.as_deref(), Some("Alt text"));
    assert_eq!(link.protocol, None);
    assert_eq!(link.resolution(), Resolution::Form);
    assert_eq!(link.span.expect("placed").column, 5);

    let mixed = markdown_links("[a](x.md) ![](y.md) ![b](<z w.md>)\n");
    assert_eq!(targets(&mixed), ["x.md", "y.md", "z w.md"]);
    assert_eq!(
        mixed.iter().map(|l| l.embed).collect::<Vec<_>>(),
        [false, true, true]
    );
    assert_eq!(mixed[1].raw, "![](y.md)");
    assert_eq!(mixed[1].title.as_deref(), Some(""));
    assert_eq!(mixed[2].raw, "![b](<z w.md>)");

    let doc_src = "---\ntitle: Note\n---\n\nLead ![d](../img/pic.png) end\n";
    let doc_links = Document::parse(doc_src).links();
    assert_eq!(doc_links.len(), 1);
    assert_eq!(
        &doc_src[doc_links[0].range().expect("placed")],
        "![d](../img/pic.png)"
    );
    assert_eq!(doc_links[0].span.expect("placed").line, 5);
    assert!(doc_links[0].embed);
}

#[test]
fn nested_images_and_links_keep_independent_facts_and_spans() {
    // Image inside link.
    let img_in_link = "[![alt](i.png)](./target.md)\n";
    let links = BodyScan::new(img_in_link).links();
    assert_eq!(targets(&links), ["./target.md", "i.png"]);
    assert_eq!(links[0].raw, "[![alt](i.png)](./target.md)");
    assert_eq!(links[0].title.as_deref(), Some("alt"));
    assert!(!links[0].embed);
    assert_eq!(links[1].raw, "![alt](i.png)");
    assert!(links[1].embed);
    for link in &links {
        assert_eq!(&img_in_link[link.range().expect("placed")], link.raw);
    }

    // Link inside image alt text.
    let link_in_img = "![see [here](a.md)](i.png)\n";
    let inner = BodyScan::new(link_in_img).links();
    assert_eq!(targets(&inner), ["i.png", "a.md"]);
    assert_eq!(inner[0].raw, "![see [here](a.md)](i.png)");
    assert_eq!(inner[0].title.as_deref(), Some("see here"));
    assert!(inner[0].embed);
    assert_eq!(inner[1].raw, "[here](a.md)");
    assert_eq!(inner[1].title.as_deref(), Some("here"));
    assert!(!inner[1].embed);
    for link in &inner {
        assert_eq!(&link_in_img[link.range().expect("placed")], link.raw);
        let stem = link.stem_range.clone().expect("nameable stem");
        assert_eq!(&link.raw[stem], link.target);
    }

    // Reference construct inside image alt text leaves the image whole.
    let ref_in_img = "![a [b][ref] ![c][ref]](i.png)\n\n[ref]: other.md\n";
    let refs = BodyScan::new(ref_in_img).links();
    assert_eq!(targets(&refs), ["i.png"]);
    assert_eq!(refs[0].raw, "![a [b][ref] ![c][ref]](i.png)");
}

#[test]
fn scope_fence_excludes_autolinks_reference_links_images_and_definitions() {
    for body in [
        "<https://example.com>\n",
        "<person@example.com>\n",
        "see <https://example.com>\n",
        "[text][label]\n\n[label]: ./target.md\n",
        "[label][]\n\n[label]: ./target.md\n",
        "[label]\n\n[label]: ./target.md\n",
        "![alt][ref] and ![ref][] and ![ref]\n\n[ref]: picture.png\n",
        "[label]: ./target.md\n",
        "[text][missing]\n",
        "[missing]\n",
    ] {
        assert!(markdown_links(body).is_empty(), "in {body:?}");
        assert!(BodyScan::new(body).links().is_empty(), "in {body:?}");
    }
    assert!(
        BodyScan::new("[label]: ./target.md\n")
            .headings()
            .is_empty()
    );
}

#[test]
fn destination_escapes_angle_brackets_stem_spans_and_overlapping_grammars() {
    // Angle-bracketed literal destination keeps stem_range; escaped destinations withhold it.
    let angled = only("[t](<my file.md>)\n");
    assert_eq!(angled.target, "my file.md");
    assert_eq!(angled.raw, "[t](<my file.md>)");
    assert_eq!(angled.stem_range, Some(5..15));

    let escaped = only("[t](note\\#draft.md)\n");
    assert_eq!(escaped.target, "note#draft.md");
    assert_eq!(escaped.anchor, None);
    assert_eq!(escaped.block_ref, None);
    assert_eq!(escaped.stem_range, None);

    let escaped_angled = only("[t](<my\\_file.md>)\n");
    assert_eq!(escaped_angled.target, "my_file.md");
    assert_eq!(escaped_angled.stem_range, None);

    // Fragment split reads the author's unescaped `#`.
    let angled_frag = only("[t](<a#b.md>)\n");
    assert_eq!(angled_frag.target, "a");
    assert_eq!(angled_frag.anchor.as_deref(), Some("b.md"));

    let escaped_then_frag = only("[t](a\\#b#c)\n");
    assert_eq!(escaped_then_frag.target, "a#b");
    assert_eq!(escaped_then_frag.anchor.as_deref(), Some("c"));

    // Literal destinations expose exact stem sub-spans.
    for (body, stem) in [
        ("[t](./note.md#Heading)\n", "./note.md"),
        ("[t](note.md)\n", "note.md"),
        ("[t](note%23draft.md)\n", "note%23draft.md"),
        ("[Home](https://example.com/page#top)\n", "example.com/page"),
        ("[t](x.md \"Tooltip\")\n", "x.md"),
        ("[t](#frag)\n", ""),
    ] {
        let link = only(body);
        let range = link.stem_range.clone().expect("stem span");
        assert_eq!(&link.raw[range], stem, "stem span of {body:?}");
        assert_eq!(link.target, stem, "target of {body:?}");
    }

    // Overlapping and nested wikilink + Markdown link grammars report both facts in order.
    let overlap = BodyScan::new("[[a]](b)\n").links();
    assert_eq!(targets(&overlap), ["a", "b"]);
    assert_eq!(
        overlap.iter().map(|l| l.family).collect::<Vec<_>>(),
        [LinkFamily::Wikilink, LinkFamily::Markdown]
    );
    assert_eq!(overlap[0].range(), Some(0..5));
    assert_eq!(overlap[1].range(), Some(0..8));

    let nested = BodyScan::new("[see [[Inner]] here](./out.md)\n").links();
    assert_eq!(targets(&nested), ["./out.md", "Inner"]);
    assert_eq!(nested[0].range(), Some(0..30));
    assert_eq!(nested[1].range(), Some(5..14));
}
