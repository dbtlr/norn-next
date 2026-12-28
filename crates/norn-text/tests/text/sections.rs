//! Headings and the sections they own: parsing, boundaries, anchor resolution,
//! setext/ATX handling, separator-preserving edits, and post-image verification.

use norn_text::{
    AnchorReadings, BodyScan, Document, EditError, Heading, SectionAddress, SectionError,
    SectionSpan, Value, anchor_readings, heading_reading, resolve_section as resolve_section_over,
};

fn resolve_section<'a>(
    body: &str,
    address: impl Into<SectionAddress<'a>>,
) -> Result<SectionSpan, SectionError> {
    BodyScan::new(body).resolve_section(address.into())
}

const DOC: &str = "intro\n\n## Alpha\na1\na2\n\n## Beta\nb1\n";

fn anchor_of(link: &str) -> &'static str {
    let mut links = BodyScan::new(link).links().into_iter();
    let parsed = links.next().expect("one link");
    assert!(links.next().is_none(), "one link in {link:?}");
    parsed.anchor.expect("a heading anchor").leak()
}

fn every_section_verb(
    source: &str,
    heading: &'static str,
    content: &str,
) -> Vec<(&'static str, Result<String, EditError>)> {
    let document = Document::parse(source);
    vec![
        ("append", document.append_to_section(heading, content)),
        ("delete", document.delete_section(heading)),
        ("before", document.insert_before_heading(heading, content)),
        ("after", document.insert_after_heading(heading, content)),
    ]
}

#[test]
fn heading_parsing_inline_flattening_atx_closers_fences_and_bom() {
    let body = "# Title\n\n## Section\ntext\n### Sub\n";
    let scan = BodyScan::new(body);
    let seen: Vec<(u8, &str)> = scan
        .headings()
        .iter()
        .map(|h| (h.level, h.text.as_str()))
        .collect();
    assert_eq!(seen, [(1, "Title"), (2, "Section"), (3, "Sub")]);
    let span = scan.headings()[1].span;
    assert!(body[span.byte_offset..].starts_with("## Section"));
    assert_eq!((span.line, span.column), (3, 1));

    assert_eq!(
        BodyScan::new("## Use `norn` *now*\n").headings()[0].text,
        "Use norn now"
    );

    // Fence hides headings from both scan and section resolution.
    let fenced = "## Real\n```\n## Fake\n```\nbody\n";
    let fenced_scan = BodyScan::new(fenced);
    assert_eq!(fenced_scan.headings().len(), 1);
    assert_eq!(fenced_scan.headings()[0].text, "Real");
    assert_eq!(
        resolve_section(fenced, "Fake"),
        Err(SectionError::HeadingNotFound {
            heading: "Fake".into()
        })
    );
    assert_eq!(resolve_section(fenced, "Real").unwrap().end, fenced.len());

    // ATX closing sequences followed by tabs or spaces are stripped; unspaced/escaped hashes stay.
    for source in ["## A ##\t\nb\n", "## A ## \t \nb\n", "## A\t#\t\nb\n"] {
        assert_eq!(BodyScan::new(source).headings()[0].text, "A", "{source:?}");
        assert_eq!(
            Document::parse(source).replace_section("A", "new"),
            Ok(format!(
                "{}new\n",
                &source[..source.find('\n').unwrap() + 1]
            )),
            "{source:?}"
        );
    }
    assert_eq!(BodyScan::new("## C#\t\n").headings()[0].text, "C#");
    assert_eq!(BodyScan::new("## A \\##\t\n").headings()[0].text, "A ##");

    // Heading right after BOM is recognized and all writes keep the BOM first.
    let bom_doc = Document::parse("\u{feff}# A\ntext\n\n# B\nb\n");
    assert_eq!(bom_doc.headings()[0].text, "A");
    assert_eq!(
        bom_doc.replace_section("A", "new"),
        Ok("\u{feff}# A\nnew\n\n# B\nb\n".to_string())
    );
    assert_eq!(
        bom_doc.delete_section("A"),
        Ok("\u{feff}# B\nb\n".to_string())
    );
    assert_eq!(
        bom_doc.insert_before_heading("A", "lead"),
        Ok("\u{feff}lead\n# A\ntext\n\n# B\nb\n".to_string())
    );
}

#[test]
fn section_boundaries_subsections_eof_and_container_endings() {
    let alpha = resolve_section(DOC, "Alpha").expect("Alpha");
    assert_eq!(&DOC[alpha.heading_start..alpha.body_start], "## Alpha\n");
    assert_eq!(&DOC[alpha.body_start..alpha.end], "a1\na2\n\n");

    let beta = resolve_section(DOC, "Beta").expect("Beta");
    assert_eq!(&DOC[beta.body_start..beta.end], "b1\n");
    assert_eq!(beta.end, DOC.len());

    let nested = "## Parent\np\n### Child\nc\n## Sibling\ns\n";
    let parent = resolve_section(nested, "Parent").expect("Parent");
    assert_eq!(&nested[parent.body_start..parent.end], "p\n### Child\nc\n");

    // Section ended by a heading inside a container stops at that line's start,
    // leaving container markers untouched by writes.
    for (body, owned) in [
        ("## A\ntext\n> ## Q\nquoted\n\nafter\n## B\nb\n", "text\n"),
        ("## A\ntext\n- # L\n  item\n## B\nb\n", "text\n"),
        ("## A\ntext\n1. > ## N\n## B\nb\n", "text\n"),
        ("## A\r\rtext\r> ## Q\rquoted\r", "\rtext\r"),
    ] {
        let span = resolve_section(body, "A").expect("A");
        assert_eq!(&body[span.body_start..span.end], owned, "{body:?}");
    }

    for (source, edited) in [
        (
            "## A\ntext\n> ## Q\nquoted\n",
            "## A\nnew\n> ## Q\nquoted\n",
        ),
        ("## A\ntext\n- # L\n  item\n", "## A\nnew\n- # L\n  item\n"),
    ] {
        let written = Document::parse(source)
            .replace_section("A", "new\n")
            .expect("replace");
        assert_eq!(written, edited);
        assert!(
            BodyScan::new(&written)
                .headings()
                .iter()
                .all(|h| h.text == "A" || h.inside_container)
        );
    }
}

#[test]
fn missing_ambiguous_first_and_occurrence_section_addressing() {
    assert_eq!(
        resolve_section(DOC, "Gamma"),
        Err(SectionError::HeadingNotFound {
            heading: "Gamma".into()
        })
    );
    assert_eq!(
        resolve_section(DOC, SectionAddress::first("Gamma")),
        Err(SectionError::HeadingNotFound {
            heading: "Gamma".into()
        })
    );
    assert_eq!(
        resolve_section(DOC, SectionAddress::first("Alpha")),
        resolve_section(DOC, "Alpha")
    );
    assert_eq!(
        resolve_section(DOC, SectionAddress::occurrence("Alpha", 1)),
        resolve_section(DOC, "Alpha")
    );

    let dup = "## Dup\nfirst\n## dup\nsecond\n";
    assert_eq!(
        resolve_section(dup, "DUP"),
        Err(SectionError::HeadingAmbiguous {
            heading: "DUP".into(),
            count: 2
        })
    );
    assert!(Document::parse(dup).replace_section("dup", "x").is_err());

    let first = resolve_section(dup, SectionAddress::first("DUP")).expect("first");
    assert_eq!(&dup[first.content_start..first.content_end], "first\n");
    let second = resolve_section(dup, SectionAddress::occurrence("Dup", 2)).expect("second");
    assert_eq!(&dup[second.content_start..second.content_end], "second\n");

    for occurrence in [0, 3] {
        assert_eq!(
            resolve_section(dup, SectionAddress::occurrence("Dup", occurrence)),
            Err(SectionError::OccurrenceOutOfRange {
                heading: "Dup".into(),
                occurrence,
                count: 2
            })
        );
    }
    assert_eq!(
        resolve_section(dup, SectionAddress::occurrence("Gamma", 1)),
        Err(SectionError::HeadingNotFound {
            heading: "Gamma".into()
        })
    );

    // Occurrence counts across levels in document order while each section owns by level.
    let multi = "## Notes\nshallow\n\n### Notes\ndeep\n\n# Notes\ntop\n";
    assert_eq!(
        resolve_section(multi, "Notes"),
        Err(SectionError::HeadingAmbiguous {
            heading: "Notes".into(),
            count: 3
        })
    );
    for (occurrence, content) in [
        (1, "shallow\n\n### Notes\ndeep\n"),
        (2, "deep\n"),
        (3, "top\n"),
    ] {
        let span = resolve_section(multi, SectionAddress::occurrence("Notes", occurrence)).unwrap();
        assert_eq!(&multi[span.content_start..span.content_end], content);
    }
}

#[test]
fn anchor_folding_ascii_only_case_and_whitespace_and_slug_fallback() {
    let body = "## Design  Notes\nd\n## Other\no\n";
    let named = resolve_section(body, "Design  Notes").unwrap();
    for anchor in ["design notes", "  DESIGN   notes ", "Design\tNotes"] {
        assert_eq!(resolve_section(body, anchor), Ok(named), "{anchor:?}");
    }

    // Case fold is ASCII-only; non-ASCII lowercase still matches via slug.
    let accented = "## Émile\ne\n";
    for anchor in ["Émile", "ÉMILE", "émile"] {
        assert!(resolve_section(accented, anchor).is_ok(), "{anchor:?}");
    }
    assert_eq!(
        resolve_section(accented, "éMILE"),
        Err(SectionError::HeadingNotFound {
            heading: "éMILE".into()
        })
    );

    // Whitespace fold is ASCII-only; NBSP and ideographic space stay distinct.
    let nbsp = "## Intro\u{a0}\nspaced\n## Intro\nplain\n";
    let plain = resolve_section(nbsp, "Intro").unwrap();
    assert_eq!(&nbsp[plain.content_start..plain.content_end], "plain\n");
    let spaced = resolve_section(nbsp, "Intro\u{a0}").unwrap();
    assert_eq!(&nbsp[spaced.content_start..spaced.content_end], "spaced\n");
    assert_eq!(resolve_section(nbsp, " \tINTRO\u{b}\u{c}\r"), Ok(plain));
    assert_eq!(
        Document::parse(nbsp).replace_section("Intro", "new\n"),
        Ok("## Intro\u{a0}\nspaced\n## Intro\nnew\n".to_string())
    );

    let wide_body = "## a\u{3000}b\nwide\n## a b\nnarrow\n";
    let narrow = resolve_section(wide_body, "a  b").unwrap();
    assert_eq!(
        &wide_body[narrow.content_start..narrow.content_end],
        "narrow\n"
    );
    let wide = resolve_section(wide_body, "a\u{3000}b").unwrap();
    assert_eq!(&wide_body[wide.content_start..wide.content_end], "wide\n");

    // Slug matches exact form only when no heading text matches.
    let slug_body = "## What? Really!\nw\n## Dup\nfirst\n## Dup\nsecond\n";
    let by_text = resolve_section(slug_body, "What? Really!").unwrap();
    assert_eq!(resolve_section(slug_body, "what-really"), Ok(by_text));
    let dup2 = resolve_section(slug_body, "dup-1").unwrap();
    assert_eq!(&slug_body[dup2.content_start..dup2.content_end], "second\n");
    assert_eq!(
        resolve_section(slug_body, "What-Really"),
        Err(SectionError::HeadingNotFound {
            heading: "What-Really".into()
        })
    );

    let precedence = "## Foo Bar\nslugged\n## foo-bar\ntexted\n";
    let text_wins = resolve_section(precedence, "foo-bar").unwrap();
    assert_eq!(
        &precedence[text_wins.content_start..text_wins.content_end],
        "texted\n"
    );
}

#[test]
fn resolved_section_heading_index_and_parity_with_heading_facts() {
    let body = "intro\n## Dup\nfirst\n### Deep\nd\n## dup\nsecond\n";
    let scan = BodyScan::new(body);
    for (address, index) in [
        (SectionAddress::first("dup"), 0),
        (SectionAddress::occurrence("DUP", 2), 2),
        (SectionAddress::from("## Deep"), 1),
        (SectionAddress::from("dup-1"), 2),
    ] {
        let span = scan.resolve_section(address).expect("a section");
        assert_eq!(span.heading, index, "{address:?}");
        assert_eq!(
            scan.headings()[span.heading].span.byte_offset,
            span.heading_start
        );
    }

    let parity_body = "intro\n## Alpha\na\n### Deep\nd\n## Beta\nb\n## beta\nc\n";
    let parity_scan = BodyScan::new(parity_body);
    let facts: Vec<Heading> = parity_scan.headings().to_vec();
    for anchor in ["Alpha", "deep", "BETA", "## Alpha", "beta-1", "Gamma"] {
        for address in [SectionAddress::from(anchor), SectionAddress::first(anchor)] {
            assert_eq!(
                resolve_section_over(&facts, parity_body, address),
                parity_scan.resolve_section(address),
                "{address:?}"
            );
        }
    }
}

#[test]
fn setext_headings_multiline_titles_and_eof_headings() {
    let setext = "Alpha\n-----\nbody under alpha.\n\n## Beta\nb\n";
    let span = resolve_section(setext, "Alpha").unwrap();
    assert_eq!(
        &setext[span.heading_start..span.body_start],
        "Alpha\n-----\n"
    );
    assert_eq!(&setext[span.body_start..span.end], "body under alpha.\n\n");
    assert_eq!(
        &setext[span.heading_start..span.end],
        "Alpha\n-----\nbody under alpha.\n\n"
    );

    let multiline = "foo\nbar\n===\n\nunder it\n";
    let scan = BodyScan::new(multiline);
    assert_eq!(scan.headings()[0].text, "foo bar");
    assert_eq!(scan.headings()[0].slug, "foo-bar");
    let ml_span = resolve_section(multiline, "foo bar").unwrap();
    assert_eq!(
        &multiline[ml_span.content_start..ml_span.content_end],
        "under it\n"
    );
    assert_eq!(
        BodyScan::new("foo  \nbar\n===\n").headings()[0].text,
        "foo bar"
    );

    let adjacent = "Alpha\n=====\nBeta\n=====\nb\n";
    let adj_span = resolve_section(adjacent, "Alpha").unwrap();
    assert_eq!(
        &adjacent[adj_span.heading_start..adj_span.body_start],
        "Alpha\n=====\n"
    );
    assert_eq!(&adjacent[adj_span.body_start..adj_span.end], "");

    let eof = "intro\n\n## Tail";
    let tail = resolve_section(eof, "Tail").unwrap();
    assert_eq!((tail.body_start, tail.end), (eof.len(), eof.len()));
    assert_eq!(&eof[tail.heading_start..tail.end], "## Tail");
    assert_eq!(
        Document::parse("---\ntitle: t\n---\nintro\n\n## Tail").replace_section("Tail", "written"),
        Ok("---\ntitle: t\n---\nintro\n\n## Tail\nwritten\n".to_string())
    );
}

#[test]
fn atx_prefixed_anchors_exact_precedence_and_invalid_forms() {
    assert_eq!(
        resolve_section(DOC, "## Alpha"),
        resolve_section(DOC, "Alpha")
    );
    assert_eq!(
        resolve_section(DOC, "## Alpha ##"),
        resolve_section(DOC, "Alpha")
    );
    assert_eq!(
        resolve_section(DOC, "#\tAlpha"),
        resolve_section(DOC, "Alpha")
    );
    assert_eq!(
        resolve_section(DOC, "#### Alpha"),
        resolve_section(DOC, "Alpha")
    );
    assert_eq!(
        resolve_section("### Deep\nbody\n", "## Deep"),
        resolve_section("### Deep\nbody\n", "Deep")
    );
    assert_eq!(
        resolve_section("Overview\n========\nbody\n", "## Overview"),
        resolve_section("Overview\n========\nbody\n", "Overview")
    );
    assert_eq!(
        resolve_section("## Edge\nbody\n", "###### Edge"),
        resolve_section("## Edge\nbody\n", "Edge")
    );

    // Invalid ATX anchors, unspaced hashes, degenerate anchors, and multiline anchors refuse verbatim.
    for anchor in [
        "####### Alpha",
        "#Alpha",
        "## ",
        "##",
        "## Alpha\n## Beta",
        "## Alpha\ntrailing",
        "## Alpha\r\n",
        "## Gamma",
    ] {
        assert_eq!(
            resolve_section(DOC, anchor),
            Err(SectionError::HeadingNotFound {
                heading: anchor.to_string()
            }),
            "{anchor:?}"
        );
    }

    // Exact match wins over ATX strip.
    let verbatim = "#### ## Verbatim\nright body\n\n## Verbatim\nwrong body\n";
    let exact = resolve_section(verbatim, "## Verbatim").unwrap();
    assert_eq!(
        &verbatim[exact.content_start..exact.content_end],
        "right body\n"
    );
    let other = resolve_section(verbatim, "Verbatim").unwrap();
    assert_eq!(
        &verbatim[other.content_start..other.content_end],
        "wrong body\n"
    );
}

#[test]
fn heading_readings_anchor_chains_and_percent_decoding_distinction() {
    assert_eq!(heading_reading("  Design \t Notes "), "design notes");
    assert_eq!(heading_reading("ÉMILE"), "Émile".to_ascii_lowercase());
    assert_eq!(heading_reading("Intro\u{a0}"), "intro\u{a0}");
    assert_eq!(heading_reading(""), "");

    assert_eq!(
        anchor_readings("Design  NOTES"),
        Some(AnchorReadings {
            text: "design notes".into(),
            marked: None,
        })
    );
    assert_eq!(
        anchor_readings("## State ##"),
        Some(AnchorReadings {
            text: "## state ##".into(),
            marked: Some("state".into()),
        })
    );
    assert_eq!(
        anchor_readings("Top#Sub Part"),
        Some(AnchorReadings {
            text: "top#sub part".into(),
            marked: Some("sub part".into()),
        })
    );
    assert_eq!(anchor_readings(""), None);
    assert_eq!(
        resolve_section("#\nempty heading\n## Alpha\na\n", ""),
        Err(SectionError::HeadingNotFound { heading: "".into() })
    );
    assert_eq!(
        anchor_readings("a%FFb").map(|r| r.text),
        Some("a%ffb".into())
    );

    // Wikilink anchors are literal; Markdown fragments decode once before anchor matching.
    let body = "## 100%\npercent\n## 100%25\nencoded\n## My Heading\nmine\n## Über uns\nabout\n## C#\nsharp\n# Top\nt\n## Sub\nsub\n";
    let encoded = resolve_section(body, "100%25").unwrap();
    assert_eq!(
        &body[encoded.content_start..encoded.content_end],
        "encoded\n"
    );
    assert_eq!(
        resolve_section(body, anchor_of("[[n#100%25]]")),
        Ok(encoded)
    );
    assert_eq!(
        resolve_section(body, anchor_of("[x](n.md#100%2525)")),
        Ok(encoded)
    );

    let mine = resolve_section(body, "My Heading").unwrap();
    assert_eq!(
        resolve_section(body, anchor_of("[x](n.md#My%20Heading)")),
        Ok(mine)
    );
    assert!(resolve_section(body, anchor_of("[[n#My%20Heading]]")).is_err());

    let about = resolve_section(body, "Über uns").unwrap();
    for fragment in ["%C3%BCber-uns", "%c3%bcber-uns"] {
        assert_eq!(
            resolve_section(body, anchor_of(&format!("[x](n.md#{fragment})"))),
            Ok(about)
        );
    }

    let sharp = resolve_section(body, "C#").unwrap();
    assert_eq!(
        resolve_section(body, anchor_of("[x](n.md#C%23)")),
        Ok(sharp)
    );
    let sub = resolve_section(body, "Sub").unwrap();
    assert_eq!(
        resolve_section(body, anchor_of("[x](n.md#Top%23Sub)")),
        Ok(sub)
    );
    assert!(resolve_section(body, anchor_of("[[n#Top%23Sub]]")).is_err());

    // Heading chains match on their last segment unless a heading literally contains `#`.
    assert_eq!(resolve_section(body, "Top#Sub"), Ok(sub));
    assert_eq!(resolve_section(body, "Anything#sub"), Ok(sub));
    let three = "# A\na\n## B\nb\n### C\nc\n## D\nd\n";
    assert_eq!(resolve_section(three, "A#B#C"), resolve_section(three, "C"));
    let encoded_chain = "# Top\nt\n## My Sub\nmine\n";
    assert_eq!(
        resolve_section(encoded_chain, anchor_of("[x](n.md#Top#My%20Sub)")),
        resolve_section(encoded_chain, "My Sub")
    );
    let literal_hash = "## C# tips\ntips\n## tips\nplain\n";
    let tips = resolve_section(literal_hash, "C# tips").unwrap();
    assert_eq!(
        &literal_hash[tips.content_start..tips.content_end],
        "tips\n"
    );

    for bad_chain in ["#Alpha", "####### Alpha", "Alpha#", "Alpha# "] {
        assert_eq!(
            resolve_section("## Alpha\na\n", bad_chain),
            Err(SectionError::HeadingNotFound {
                heading: bad_chain.into()
            })
        );
    }
}

#[test]
fn separator_preserving_section_replace_idempotence_and_empty_sections() {
    let body = "## Alpha\n\nbody\n\n## Beta\nb\n";
    let span = resolve_section(body, "Alpha").unwrap();
    assert_eq!(&body[span.body_start..span.end], "\nbody\n\n");
    assert_eq!(&body[span.content_start..span.content_end], "body\n");

    let source = "---\ntitle: t\n---\n## Alpha\n\nbody\n\n## Beta\nb\n";
    let once = Document::parse(source)
        .replace_section("Alpha", "new body")
        .unwrap();
    assert_eq!(
        once,
        "---\ntitle: t\n---\n## Alpha\n\nnew body\n\n## Beta\nb\n"
    );
    assert_eq!(
        Document::parse(&once).replace_section("Alpha", "new body"),
        Ok(once)
    );

    assert_eq!(
        Document::parse("---\ntitle: t\n---\n## Alpha\nbody\n## Beta\nb\n")
            .replace_section("Alpha", "new"),
        Ok("---\ntitle: t\n---\n## Alpha\nnew\n## Beta\nb\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\n\nbody\n\n## Beta\n").replace_section("Alpha", "one\n\ntwo\n"),
        Ok("## Alpha\n\none\n\ntwo\n\n## Beta\n".to_string())
    );
    assert_eq!(
        Document::parse(body).replace_section("Alpha", ""),
        Ok("## Alpha\n\n\n## Beta\nb\n".to_string())
    );

    // Writing into an empty section preserves separators, including above a setext heading.
    assert_eq!(
        Document::parse("## Alpha\n\n\n## Beta\nb\n").replace_section("Alpha", "new"),
        Ok("## Alpha\n\n\nnew\n\n## Beta\nb\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\n## Beta\nb\n").replace_section("Alpha", "new"),
        Ok("## Alpha\nnew\n## Beta\nb\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\n\n").replace_section("Alpha", "new"),
        Ok("## Alpha\n\nnew\n".to_string())
    );
    let above_setext = Document::parse("## Alpha\n\n\nBeta\n====\nb\n")
        .replace_section("Alpha", "new")
        .unwrap();
    assert_eq!(above_setext, "## Alpha\n\n\nnew\n\nBeta\n====\nb\n");
    assert_eq!(
        BodyScan::new(&above_setext)
            .headings()
            .iter()
            .map(|h| h.text.as_str())
            .collect::<Vec<_>>(),
        ["Alpha", "Beta"]
    );

    // Replacing by occurrence touches only that occurrence.
    assert_eq!(
        Document::parse("## Dup\nfirst\n## Dup\nsecond\n")
            .replace_section(SectionAddress::occurrence("Dup", 2), "changed"),
        Ok("## Dup\nfirst\n## Dup\nchanged\n".to_string())
    );
}

#[test]
fn section_replace_subsections_crlf_source_coordinates_and_frontmatter_isolation() {
    assert_eq!(
        Document::parse("# Top\n\nold\n\n## Sub\n\nx\n").replace_section("Top", "new"),
        Ok("# Top\n\nnew\n".to_string())
    );
    let with_sibling = "# Top\n\nold\n\n## Sub\n\nx\n\n# Next\n\ny\n";
    assert_eq!(
        Document::parse(with_sibling).replace_section("Top", "new"),
        Ok("# Top\n\nnew\n\n# Next\n\ny\n".to_string())
    );

    // CRLF replacement normalizes caller LF lines to CRLF; LF normalizes caller CRLF to LF.
    let crlf = "---\r\ntitle: t\r\n---\r\n## Alpha\r\n\r\nold\r\n\r\n## Beta\r\nb\r\n";
    let edited = Document::parse(crlf)
        .replace_section("Alpha", "one\ntwo\n\nthree")
        .unwrap();
    assert_eq!(
        edited,
        "---\r\ntitle: t\r\n---\r\n## Alpha\r\n\r\none\r\ntwo\r\n\r\nthree\r\n\r\n## Beta\r\nb\r\n"
    );
    assert_eq!(edited.matches('\n').count(), edited.matches("\r\n").count());
    assert_eq!(
        Document::parse("## Alpha\n\nold\n\n## Beta\n").replace_section("Alpha", "one\r\ntwo"),
        Ok("## Alpha\n\none\ntwo\n\n## Beta\n".to_string())
    );

    // Document section span is in source coordinates and replace leaves frontmatter byte-identical.
    let source = "---\ntitle: t\ntags:\n  - a\n---\n## Alpha\nbody\n";
    let doc = Document::parse(source);
    let span = doc.resolve_section("Alpha").unwrap();
    assert_eq!(&source[span.heading_start..span.body_start], "## Alpha\n");
    assert_eq!(&source[span.content_start..span.content_end], "body\n");
    assert_eq!(
        doc.scan_body()
            .resolve_section("Alpha".into())
            .unwrap()
            .heading_start
            + doc.body_start(),
        span.heading_start
    );
    let replaced = doc.replace_section("Alpha", "new").unwrap();
    assert_eq!(&replaced[..doc.body_start()], &source[..doc.body_start()]);
    assert_eq!(Document::parse(&replaced).frontmatter(), doc.frontmatter());
    assert_eq!(
        Document::parse(&replaced)
            .frontmatter()
            .and_then(Value::as_map)
            .map(|m| m.keys().collect::<Vec<_>>()),
        Some(vec!["title", "tags"])
    );
}

#[test]
fn section_replace_post_image_guards_unclosed_fences_restated_headings_and_containers() {
    let source = "---\ntitle: t\n---\n## Alpha\n\nbody\n\n## Beta\nb\n\n## Gamma\ng\n";
    for content in ["```", "```rust\nfn main() {}", "~~~"] {
        assert_eq!(
            Document::parse(source).replace_section("Alpha", content),
            Err(EditError::SectionPostImageMismatch {
                heading: "Alpha".to_string()
            }),
            "{content:?}"
        );
    }
    assert_eq!(
        Document::parse(source).replace_section("Alpha", "```\nsample\n```"),
        Ok(
            "---\ntitle: t\n---\n## Alpha\n\n```\nsample\n```\n\n## Beta\nb\n\n## Gamma\ng\n"
                .to_string()
        )
    );
    assert_eq!(
        Document::parse("# Top\n\nold\n\n## Sub\n\nx\n\n# Next\n\ny\n")
            .replace_section("Top", "```"),
        Err(EditError::SectionPostImageMismatch {
            heading: "Top".to_string()
        })
    );

    // Restating the heading makes bare address ambiguous; deeper restatement works via occurrence.
    let pair = "## Alpha\n\nbody\n\n## Beta\nb\n";
    for content in ["## Alpha\n\nnested", "### Alpha\n\nnested"] {
        assert_eq!(
            Document::parse(pair).replace_section("Alpha", content),
            Err(EditError::SectionPostImageMismatch {
                heading: "Alpha".to_string()
            })
        );
    }
    assert_eq!(
        Document::parse(pair).replace_section(
            SectionAddress::occurrence("Alpha", 1),
            "### Alpha\n\nnested"
        ),
        Ok("## Alpha\n\n### Alpha\n\nnested\n\n## Beta\nb\n".to_string())
    );
    assert_eq!(
        Document::parse(pair)
            .replace_section(SectionAddress::occurrence("Alpha", 1), "## Alpha\n\nnested"),
        Err(EditError::SectionPostImageMismatch {
            heading: "Alpha".to_string()
        })
    );

    // Headings inside blockquotes or list items can be read, never replaced.
    for (src, heading) in [
        ("> ## Quoted\n> body\n\nafter\n", "Quoted"),
        ("- ## Listed\n  body\n\nafter\n", "Listed"),
    ] {
        assert!(BodyScan::new(src).resolve_section(heading.into()).is_ok());
        assert_eq!(
            Document::parse(src).replace_section(heading, "new"),
            Err(EditError::SectionInContainer {
                heading: heading.to_string()
            })
        );
    }
}

#[test]
fn section_write_verbs_append_delete_insert_before_and_after() {
    // Append lands below subsections and above separator, normalizes CRLF, and opens line at EOF.
    let source = "---\ntitle: t\n---\n## Alpha\n\na1\n\n### Sub\ns1\n\n## Beta\nb1\n";
    assert_eq!(
        Document::parse(source).append_to_section("Alpha", "added"),
        Ok("---\ntitle: t\n---\n## Alpha\n\na1\n\n### Sub\ns1\nadded\n\n## Beta\nb1\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\r\n\r\na1\r\n\r\n## Beta\r\n")
            .append_to_section("Alpha", "one\ntwo"),
        Ok("## Alpha\r\n\r\na1\r\none\r\ntwo\r\n\r\n## Beta\r\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\na1").append_to_section("Alpha", "added"),
        Ok("## Alpha\na1\nadded\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\n\n\n## Beta\n").append_to_section("Alpha", "added"),
        Ok("## Alpha\n\n\nadded\n\n## Beta\n".to_string())
    );

    // Delete removes heading + body + trailing separator while preserving blank lines above.
    let del_src = "---\ntitle: t\n---\nintro\n\n## Alpha\n\na1\n### Sub\ns1\n\n## Beta\nb1\n";
    assert_eq!(
        Document::parse(del_src).delete_section("Alpha"),
        Ok("---\ntitle: t\n---\nintro\n\n## Beta\nb1\n".to_string())
    );
    assert_eq!(
        Document::parse(del_src).delete_section("Beta"),
        Ok("---\ntitle: t\n---\nintro\n\n## Alpha\n\na1\n### Sub\ns1\n\n".to_string())
    );

    // Insert before / after heading (including EOF and setext headings).
    assert_eq!(
        Document::parse("---\ntitle: t\n---\nintro\n\n## Alpha\n\na1\n")
            .insert_before_heading("Alpha", "## Before\nb"),
        Ok("---\ntitle: t\n---\nintro\n\n## Before\nb\n## Alpha\n\na1\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha\n\na1\n\n## Beta\n").insert_after_heading("Alpha", "lead"),
        Ok("## Alpha\nlead\n\na1\n\n## Beta\n".to_string())
    );
    assert_eq!(
        Document::parse("## Alpha").insert_after_heading("Alpha", "lead"),
        Ok("## Alpha\nlead\n".to_string())
    );
    assert_eq!(
        Document::parse("Alpha\n=====\n\na1\n").insert_after_heading("Alpha", "lead"),
        Ok("Alpha\n=====\nlead\n\na1\n".to_string())
    );

    // All four verbs preserve CRLF and blank lines around headings.
    let crlf = "intro\r\n\r\n## Alpha\r\n\r\na1\r\n\r\n## Beta\r\nb1\r\n";
    let expected = [
        "intro\r\n\r\n## Alpha\r\n\r\na1\r\nx\r\ny\r\n\r\n## Beta\r\nb1\r\n",
        "intro\r\n\r\n## Beta\r\nb1\r\n",
        "intro\r\n\r\nx\r\ny\r\n## Alpha\r\n\r\na1\r\n\r\n## Beta\r\nb1\r\n",
        "intro\r\n\r\n## Alpha\r\nx\r\ny\r\n\r\na1\r\n\r\n## Beta\r\nb1\r\n",
    ];
    for ((verb, result), want) in every_section_verb(crlf, "Alpha", "x\ny")
        .into_iter()
        .zip(expected)
    {
        assert_eq!(result, Ok(want.to_string()), "for {verb}");
    }
}

#[test]
fn section_write_verbs_safety_guards_duplicates_fences_containers_and_structure() {
    // Duplicate across levels refuses every verb.
    for (verb, result) in every_section_verb("# Notes\na\n### Notes\nb\n", "Notes", "x") {
        assert_eq!(
            result,
            Err(EditError::Section(SectionError::HeadingAmbiguous {
                heading: "Notes".into(),
                count: 2
            })),
            "{verb}"
        );
    }

    // Fenced heading never matches any verb; real heading beside fence works.
    for (verb, result) in every_section_verb("## Real\n```\n## Fake\n```\n", "Fake", "x") {
        assert_eq!(
            result,
            Err(EditError::Section(SectionError::HeadingNotFound {
                heading: "Fake".into()
            })),
            "{verb}"
        );
    }
    assert_eq!(
        Document::parse("```\n## Alpha\n```\n\n## Alpha\na1\n").delete_section("Alpha"),
        Ok("```\n## Alpha\n```\n\n".to_string())
    );

    // Container heading refuses every verb.
    for (verb, result) in every_section_verb("> ## Quoted\n> body\n\nafter\n", "Quoted", "x") {
        assert_eq!(
            result,
            Err(EditError::SectionInContainer {
                heading: "Quoted".into()
            }),
            "{verb}"
        );
    }

    // Delete or insert that fuses into a setext heading or creates frontmatter refuses.
    assert_eq!(
        Document::parse("para\n## Alpha\na1\nBeta\n====\n").delete_section("Alpha"),
        Err(EditError::SectionPostImageMismatch {
            heading: "Alpha".into()
        })
    );
    assert_eq!(
        Document::parse("intro\n\nAlpha\n=====\n").insert_before_heading("Alpha", "lead"),
        Err(EditError::SectionPostImageMismatch {
            heading: "Alpha".into()
        })
    );
    for fm_forge in ["---\nt: 2", "---\nt: 2\n---", "---"] {
        assert_eq!(
            Document::parse("# A\nx\n").insert_before_heading("A", fm_forge),
            Err(EditError::SectionPostImageMismatch {
                heading: "A".into()
            }),
            "{fm_forge:?}"
        );
    }

    // Append that swallows structure, turns existing line into setext heading, or leaves section refuses.
    for content in ["```", "==="] {
        assert_eq!(
            Document::parse("## Alpha\na1\n\n## Beta\nb1\n").append_to_section("Alpha", content),
            Err(EditError::SectionPostImageMismatch {
                heading: "Alpha".into()
            })
        );
    }
    for underline in ["---", "-", "==="] {
        assert_eq!(
            Document::parse("# A\ntext\n\n# B\nb\n").append_to_section("A", underline),
            Err(EditError::SectionPostImageMismatch {
                heading: "A".into()
            })
        );
    }
    for escaping in ["## C", "# C", "x\n## C\ny"] {
        assert_eq!(
            Document::parse("## A\ntext\n\n## B\nb\n").append_to_section("A", escaping),
            Err(EditError::SectionPostImageMismatch {
                heading: "A".into()
            })
        );
    }
    assert_eq!(
        Document::parse("## A\ntext\n\n## B\nb\n").append_to_section("A", "### C\nc"),
        Ok("## A\ntext\n### C\nc\n\n## B\nb\n".to_string())
    );
}

/// What the one link in `source` is matched by.
fn link_readings(source: &str) -> (String, Option<String>) {
    let links = Document::parse(source);
    let mut links = links.links().into_iter();
    let link = links.next().expect("one link");
    let readings = link.anchor_readings().expect("a heading anchor");
    (readings.text, readings.marked)
}

/// **A heading anchor cut at an escaped bar is also matched with its
/// backslash**: `\|` is the bar's escape, and a heading may end in the
/// backslash all the same. No other link gains a reading.
#[test]
fn an_anchor_cut_at_an_escaped_bar_is_also_read_with_its_backslash() {
    let read = |text: &str, marked: Option<&str>| (text.to_string(), marked.map(str::to_string));
    for (link, expected) in [
        (r"[[t#Path C:\|x]]", read("path c:", Some(r"path c:\"))),
        (r"![[t#Path C:\|x]]", read("path c:", Some(r"path c:\"))),
        (r"[[t#Path C: \|x]]", read("path c:", Some(r"path c: \"))),
        (r"[[t#Path C:\\|x]]", read(r"path c:\", Some(r"path c:\\"))),
        (r"[[t#Path C:|x]]", read("path c:", None)),
        (r"[[t#Path C:\]]", read(r"path c:\", None)),
        // A `#` in the anchor already reads a second way, which stands.
        (
            r"[[t#Top#Path C:\|x]]",
            read("top#path c:", Some("path c:")),
        ),
        (r"[x](t.md#Path%20C:)", read("path c:", None)),
    ] {
        assert_eq!(link_readings(link), expected, "{link}");
    }
}
