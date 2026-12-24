//! The parse-fact tables: what a document write puts at rest, and what a delete
//! takes with it.
//!
//! Every table's shape is exercised by writing rows and reading them back, so a
//! column that does not hold what it claims fails here rather than at the first
//! query that needed it. The fact types go in and come back, which is what makes
//! the comparison a statement about the store rather than about the assertion.

use std::collections::BTreeSet;

use crate::common::{
    Scratch, document, document_with_every_fact, path, record_death, span, write_document,
    written_links, written_tags,
};
use norn_store::{
    BlockFact, Change, ContentModel, DocumentFacts, FrontmatterValue, HeadingFact,
    IncrementProvenance, LinkFact, LinkFamily, Provenance, StoreError, StoredLinkKey, TagFact,
    TagSource, ddl, induced_failure,
};
use norn_wire::{LinkAddressKind, LinkHealth};

/// One of every fact shape, derived path forms, and `byte_length` vs
/// `body_offset` all survive the round trip unchanged.
#[test]
fn every_fact_shape_path_forms_and_byte_length_survive_round_trip() {
    let scratch = Scratch::new("round-trip");
    let mut store = scratch.open();
    let facts = document_with_every_fact("docs/norn/glossary.md", "hash-1");
    assert!(
        facts.byte_length > facts.body_offset,
        "the fixture stores a document shorter than the frame its body starts at"
    );
    assert_eq!(
        facts.byte_length,
        facts.body_offset + facts.body.len() as u64
    );

    let mut request = store.begin_request();
    write_document(&mut request, &facts);
    let stored = request
        .stored_facts(&facts.path)
        .expect("reading a document")
        .expect("a document that was just written");

    assert_eq!(stored.document.path, facts.path);
    assert_eq!(stored.document.path.suffix_key(), "glossary/norn/docs/");
    assert_eq!(stored.document.path.stem(), "glossary");
    assert_eq!(stored.document.path.depth(), 3);
    assert_eq!(
        stored.document.content_hash,
        Some(facts.content_hash.clone())
    );
    assert_eq!(stored.document.byte_length, Some(facts.byte_length));
    assert_eq!(stored.document.body_offset, Some(facts.body_offset));
    assert_eq!(
        stored.document.frontmatter_diagnostic_count,
        facts.frontmatter_diagnostic_count
    );
    assert_eq!(stored.body, Some(facts.body.clone()));
    assert_eq!(written_links(&stored), facts.links);
    assert_eq!(stored.headings, facts.headings);
    assert_eq!(stored.blocks, facts.blocks);
    assert_eq!(written_tags(&stored), facts.tags);

    // The projection is the one thing that does not come back as it went in: it
    // is JSON, and it is canonical.
    assert_eq!(
        stored.document.frontmatter.as_deref(),
        Some(r#"{"draft":false,"title":"Norn"}"#)
    );

    request.finish();
    store.verify_integrity().expect("a store just written to");
}

/// A document with no frontmatter block projects `NULL`, and one with an empty
/// block projects `{}`. They are different documents and the column says so.
#[test]
fn an_absent_frontmatter_block_and_an_empty_one_are_different_values() {
    let scratch = Scratch::new("frontmatter");
    let mut store = scratch.open();
    let absent = document("absent.md", "hash-1", "a body\n");
    let mut empty = document("empty.md", "hash-2", "a body\n");
    empty = empty.with_frontmatter(
        Some(FrontmatterValue::Map(Vec::new())),
        &ContentModel::none(),
    );

    let mut request = store.begin_request();
    write_document(&mut request, &absent);
    write_document(&mut request, &empty);

    assert_eq!(
        request
            .stored_document(&absent.path)
            .expect("reading a document")
            .expect("a document")
            .frontmatter,
        None
    );
    assert_eq!(
        request
            .stored_document(&empty.path)
            .expect("reading a document")
            .expect("a document")
            .frontmatter
            .as_deref(),
        Some("{}")
    );

    // Only the projection that exists was made.
    assert_eq!(request.counters().get("frontmatter_projections"), Some(1));
}

/// **A refused frontmatter projection stays a refusal all the way out of the
/// scope that took it.** The changeset owns the entry it was handed, so a value
/// nested past the bound is refused and freed inside the refusal — and freeing
/// it is a walk with an explicit stack, because a recursive drop would abort the
/// process at the far end of the call that refused.
#[test]
fn a_frontmatter_value_past_the_bound_is_refused_and_its_facts_freed() {
    let scratch = Scratch::new("deep-frontmatter");
    let mut store = scratch.open();
    let mut facts = document("docs/deep.md", "hash-1", "a body\n");
    let mut value = FrontmatterValue::Null;
    for _ in 0..100_000 {
        value = FrontmatterValue::Sequence(vec![value]);
    }
    facts = facts.with_frontmatter(Some(value), &ContentModel::none());
    let subject = facts.path.clone();

    let error = store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(facts)],
            &[],
            &norn_store::ContentModel::none(),
        )
        .expect_err("a document whose frontmatter nests past the bound");
    let StoreError::Entry {
        index,
        path,
        problem,
    } = &error
    else {
        panic!("the refusal does not say which entry it came from: {error:?}");
    };
    assert_eq!(*index, 0);
    assert_eq!(path, subject.as_str());
    let StoreError::Bound { what, .. } = &**problem else {
        panic!("the nesting depth was not refused as a bound: {problem:?}");
    };
    assert!(what.contains("nesting"), "{what}");
    // Nothing was written, and the changeset freed what it was refusing rather
    // than leaking it past the error.
    assert_eq!(
        store
            .begin_request()
            .stored_document(&subject)
            .expect("reading a document"),
        None
    );
}

/// A re-derivation replaces a document's fact rows wholesale and keeps the
/// document's own row. Nothing accumulates, and nothing is merged.
#[test]
fn a_re_derivation_replaces_fact_rows_wholesale() {
    let scratch = Scratch::new("replace");
    let mut store = scratch.open();
    let first = document_with_every_fact("docs/norn/glossary.md", "hash-1");

    let mut request = store.begin_request();
    write_document(&mut request, &first);
    let before = request
        .stored_document(&first.path)
        .expect("reading a document")
        .expect("a document");

    let mut second = document("docs/norn/glossary.md", "hash-2", "a shorter body\n");
    second.headings = vec![HeadingFact {
        level: 2,
        text: "Only one".to_string(),
        reading: "only one".to_string(),
        slug: "only-one".to_string(),
        span: span(1, 1, 0),
        body_offset: 10,
        inside_container: false,
    }];
    write_document(&mut request, &second);

    let after = request
        .stored_facts(&second.path)
        .expect("reading a document")
        .expect("a document");
    assert_eq!(after.links, Vec::new(), "the old links are still there");
    assert_eq!(after.headings, second.headings);
    assert_eq!(after.blocks, Vec::new());
    assert_eq!(after.tags, Vec::new());
    assert_eq!(after.document.content_hash.as_deref(), Some("hash-2"));
    assert_eq!(after.body, Some(second.body.clone()));
    assert_eq!(
        after.document.frontmatter, None,
        "the old projection outlived the block it projected"
    );
    assert!(
        after.fields.is_empty(),
        "the old field rows outlived the frontmatter they were derived from"
    );

    // Twelve fact rows went in and were discarded — eight token rows and the
    // four field rows two keys derive; the generation moved and the document is
    // still one document.
    assert_eq!(request.counters().get("fact_rows_discarded"), Some(12));
    assert!(after.document.generation > before.generation);
    assert_eq!(request.pillars().expect("a pillar report").documents, 1);

    request.finish();
    store.verify_integrity().expect("a re-derived store");
}

/// A link written with `family` and `protocol` to `target`.
fn link(family: LinkFamily, protocol: Option<&str>, target: &str) -> LinkFact {
    LinkFact {
        field: None,
        family,
        embed: false,
        protocol: protocol.map(str::to_string),
        target: target.to_string(),
        title: None,
        anchor: None,
        span: Some(span(1, 1, 0)),
    }
}

/// **A link's stored address kind is the reading its health is judged by.**
/// Over both families, with and without a protocol, and targets that name a
/// document, a vault file, a dotted name and a scheme, `links.address` is
/// `elsewhere` exactly where [`LinkHealth::of_link`] never judges the link,
/// and `vault` where a link resolving to nothing is broken. A document
/// extension in any case is a document's, so `note.md` and `note.MD` are
/// no vault files.
#[test]
fn a_links_address_column_agrees_with_link_health_of_link() {
    let targets = [
        "",
        "note",
        "note.md",
        "note.MD",
        "dir/note.md",
        "pic.png",
        "dir/pic.PNG",
        ".hidden",
        "dir/.hidden",
        "v1.2",
        "a.b/c",
        "a.b/c.md",
        "/rooted.md",
        "/rooted.pdf",
        "note.md?view=raw",
        "pic.png?view=raw",
        "?view=raw",
        "notes%2Fx.md",
        "mailto:hi@example.com",
        "https://example.com/page.md",
    ];
    let protocols = [None, Some("vault"), Some("https"), Some("obsidian")];
    let mut facts = document("holder.md", "hash-1", "");
    for family in [LinkFamily::Wikilink, LinkFamily::Markdown] {
        for protocol in protocols {
            for target in targets {
                facts.links.push(link(family, protocol, target));
            }
        }
    }
    let scratch = Scratch::new("address-kind");
    let mut store = scratch.open();
    let mut request = store.begin_request();
    write_document(&mut request, &facts);
    let stored = request
        .stored_facts(&facts.path)
        .expect("reading a document")
        .expect("a document that was just written");

    let mut seen = BTreeSet::new();
    for stored in &stored.links {
        let link = &stored.fact;
        let health = |targets: u64| {
            LinkHealth::of_link(
                match link.family {
                    LinkFamily::Wikilink => norn_wire::LinkFamily::Wikilink,
                    LinkFamily::Markdown => norn_wire::LinkFamily::Markdown,
                },
                link.protocol.as_deref(),
                &link.target,
                targets,
            )
        };
        let expected = match (health(0), health(1)) {
            (LinkHealth::NotJudged, LinkHealth::NotJudged) => LinkAddressKind::Elsewhere,
            (LinkHealth::Broken, LinkHealth::Healthy) => LinkAddressKind::Vault,
            other => panic!("{link:?} is judged {other:?}, which no address kind reads"),
        };
        assert_eq!(stored.address, expected, "{link:?}");
        seen.insert(expected.as_str());
    }
    assert_eq!(
        seen,
        BTreeSet::from(["elsewhere", "vault"]),
        "the links do not exercise every address kind"
    );
    store.verify_integrity().expect("a store just written to");
}

/// **Links are held under normalized suffix or complete-path keys, replaced on
/// re-derivation, and constrained at rest to belong to
/// their own link's document.**
#[test]
fn link_keys_follow_resolution_seeks_and_belong_to_their_document() {
    // Normalized suffix and path keys + replacement on re-derivation.
    {
        let scratch = Scratch::new("link-keys");
        let mut store = scratch.open();
        let mut facts = document("a/b/doc.md", "hash-1", "a body\n");
        facts.links = vec![
            link(LinkFamily::Wikilink, None, "norn/Glossary.md"),
            link(LinkFamily::Wikilink, None, "Notes"),
            link(LinkFamily::Markdown, None, "../x/My%20Note.md"),
            link(LinkFamily::Markdown, None, "foo"),
            link(LinkFamily::Markdown, None, "/top.md"),
            link(LinkFamily::Markdown, None, "../../../escape.md"),
            link(LinkFamily::Wikilink, None, ""),
            link(LinkFamily::Markdown, Some("https"), "example.com/page.md"),
            link(LinkFamily::Wikilink, None, "picture.png"),
            link(LinkFamily::Wikilink, None, "../relative"),
            link(LinkFamily::Markdown, Some("vault"), "notes/X.md?raw=1"),
            link(LinkFamily::Markdown, None, "mailto:someone@example.com"),
            link(LinkFamily::Markdown, None, "sub%2Fc.md"),
            link(LinkFamily::Markdown, None, "q.md?x=1"),
            link(LinkFamily::Wikilink, Some("vault"), "Notes/v1.2"),
        ];
        let mut request = store.begin_request();
        write_document(&mut request, &facts);
        let stored = request
            .stored_facts(&facts.path)
            .expect("reading a document")
            .expect("a document");
        let key = |link: u64, _folded: &str, segments: Option<u64>| StoredLinkKey {
            link,
            key: _folded.to_string(),
            segments,
            target_types: None,
        };
        assert_eq!(
            stored.link_keys,
            vec![
                key(0, "glossary.md/norn/", Some(2)),
                key(0, "glossary/norn/", Some(2)),
                key(1, "notes/", Some(1)),
                key(2, "a/x/my note.md", None),
                key(2, "a/x/my note.md.md", None),
                key(3, "foo/", Some(1)),
                key(4, "top.md", None),
                key(4, "top.md.md", None),
                key(6, "a/b/doc.md", None),
                key(8, "picture.png/", Some(1)),
                key(9, "a/relative.md", None),
                key(10, "notes/x.md", None),
                key(10, "notes/x.md.md", None),
                key(13, "q.md/", Some(1)),
                key(13, "q/", Some(1)),
                key(14, "notes/v1.2", None),
                key(14, "notes/v1.2.md", None),
            ]
        );

        facts.links.truncate(1);
        write_document(&mut request, &facts);
        let again = request
            .stored_facts(&facts.path)
            .expect("reading a document")
            .expect("a document");
        assert_eq!(again.link_keys.len(), 2, "{:?}", again.link_keys);
        request.finish();
        store.verify_integrity().expect("a store holding link keys");
    }

    // A link key belongs to its link's document at rest.
    {
        let scratch = Scratch::new("link-key-document");
        let mut store = scratch.open();
        let mut holder = document("a.md", "hash-a", "a body\n");
        holder.links = vec![link(LinkFamily::Wikilink, None, "b")];
        let other = document("b.md", "hash-b", "a body\n");
        let mut request = store.begin_request();
        write_document(&mut request, &holder);
        write_document(&mut request, &other);
        request.finish();
        let other_document = "(SELECT id FROM documents WHERE path = 'b.md')";
        induced_failure::execute_out_of_band(
            &mut store,
            "UPDATE link_keys SET document = document",
        )
        .expect("a key on its own link's document is kept");
        induced_failure::execute_out_of_band(
            &mut store,
            &format!("UPDATE link_keys SET document = {other_document}"),
        )
        .expect_err("a key moved onto another document is kept");
        induced_failure::execute_out_of_band(
            &mut store,
            &format!(
                "INSERT INTO link_keys (link, document, key, segments)
                 SELECT link, {other_document}, 'c/', 1 FROM link_keys"
            ),
        )
        .expect_err("a key written for another document's link is kept");
    }
}

/// **Fact emission ordinals, tag homes/folding, spanless blocks, and
/// monotonically ascending write generations all round-trip cleanly.**
#[test]
fn fact_ordinals_tags_blocks_and_write_generations_round_trip() {
    let scratch = Scratch::new("fact-round-trips");
    let mut store = scratch.open();
    let mut request = store.begin_request();

    // Link emission ordinals (idempotent on re-write).
    let mut link_doc = document("notes.md", "hash-1", "a body\n");
    link_doc.links = (0..8)
        .map(|index| LinkFact {
            field: None,
            family: if index % 2 == 0 {
                LinkFamily::Wikilink
            } else {
                LinkFamily::Markdown
            },
            embed: false,
            protocol: None,
            target: format!("target-{index}"),
            title: None,
            anchor: None,
            span: Some(span(1, 1, 0)),
        })
        .collect();
    write_document(&mut request, &link_doc);
    let stored = request
        .stored_facts(&link_doc.path)
        .expect("reading a document")
        .expect("a document");
    assert_eq!(written_links(&stored), link_doc.links);
    write_document(&mut request, &link_doc);
    let again = request
        .stored_facts(&link_doc.path)
        .expect("reading a document")
        .expect("a document");
    assert_eq!(written_links(&again), link_doc.links);

    // Tags stored as written with their home and fold.
    let mut tag_doc = document("tags.md", "hash-1", "a body\n");
    tag_doc.tags = vec![
        TagFact {
            name: "Work".to_string(),
            source: TagSource::Body,
            span: Some(span(1, 1, 0)),
        },
        TagFact {
            name: "work".to_string(),
            source: TagSource::Frontmatter,
            span: None,
        },
        TagFact {
            name: "Area/Sub-Project".to_string(),
            source: TagSource::Body,
            span: Some(span(2, 3, 20)),
        },
        TagFact {
            name: "Über".to_string(),
            source: TagSource::Body,
            span: Some(span(3, 1, 40)),
        },
    ];
    write_document(&mut request, &tag_doc);
    let stored_tags = request
        .stored_facts(&tag_doc.path)
        .expect("reading a document")
        .expect("a document");
    assert_eq!(written_tags(&stored_tags), tag_doc.tags);
    assert_eq!(
        stored_tags
            .tags
            .iter()
            .map(|tag| tag.folded_name.as_str())
            .collect::<Vec<&str>>(),
        ["work", "work", "area/sub-project", "über"]
    );

    // Block ids with and without spans.
    let mut block_doc = document("blocks.md", "hash-1", "a body\n");
    block_doc.blocks = vec![
        BlockFact {
            block_id: "with".to_string(),
            span: Some(span(4, 1, 30)),
        },
        BlockFact {
            block_id: "without".to_string(),
            span: None,
        },
    ];
    write_document(&mut request, &block_doc);
    let stored_blocks = request
        .stored_facts(&block_doc.path)
        .expect("reading a document")
        .expect("a document");
    assert_eq!(stored_blocks.blocks, block_doc.blocks);

    // Generations ascend across consecutive writes.
    let mut generations = Vec::new();
    for (index, name) in ["one.md", "two.md", "three.md"].iter().enumerate() {
        write_document(
            &mut request,
            &document(name, &format!("hash-{index}"), "a body\n"),
        );
        generations.push(
            request
                .stored_document(&path(name))
                .expect("reading a document")
                .expect("a document")
                .generation,
        );
    }
    assert!(
        generations.windows(2).all(|pair| pair[0] < pair[1]),
        "{generations:?} is not ascending"
    );
}

/// **DDL structural invariants: link-key suffix check, unique ordinals per
/// fact table, candidate-rank bound, finding class/path tables, and whole
/// nullable span triples.**
#[test]
fn ddl_check_constraints_ordinals_spans_and_finding_key_tables() {
    let declared = ddl::statements();

    // Link key segments <-> suffix separator check.
    let link_keys = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE link_keys"))
        .expect("the link key table");
    assert!(
        link_keys.contains("CHECK ((segments IS NULL) = (substr(key, -1) <> '/'))"),
        "{link_keys}"
    );

    // Unique (document, ordinal) on every fact table.
    let unique_indexes: Vec<&String> = declared
        .iter()
        .filter(|statement| statement.contains("UNIQUE INDEX"))
        .collect();
    for table in ["links", "headings", "blocks", "document_tags"] {
        let needle = format!("ON {table}(document, ordinal)");
        assert!(
            unique_indexes
                .iter()
                .any(|statement| statement.contains(&needle)),
            "`{table}` does not declare `{needle}`: {unique_indexes:?}"
        );
    }

    // Candidate rank check built from CANDIDATE_HEAD.
    let candidates = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE finding_candidates"))
        .expect("the candidate table");
    assert!(
        candidates.contains(&format!(
            "CHECK (rank BETWEEN 0 AND {})",
            norn_store::CANDIDATE_HEAD - 1
        )),
        "{candidates}"
    );

    // Finding class memberships and path keys live in dedicated WITHOUT ROWID
    // cascading tables with indexes.
    let findings = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE findings "))
        .expect("the findings table");
    assert!(
        !findings.contains("class_key"),
        "`findings` carries a single-valued class column: {findings}"
    );
    let membership = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE finding_classes "))
        .expect("the class membership table");
    assert!(
        membership.contains("PRIMARY KEY (finding, class_key)")
            && membership.contains("WITHOUT ROWID")
            && membership.contains("REFERENCES findings(id) ON DELETE CASCADE")
            && !membership.contains("path_key"),
        "{membership}"
    );
    let paths = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE finding_paths "))
        .expect("the path-key table");
    assert!(
        paths.contains("PRIMARY KEY (finding, path_key)")
            && paths.contains("WITHOUT ROWID")
            && paths.contains("REFERENCES findings(id) ON DELETE CASCADE"),
        "{paths}"
    );
    assert!(
        declared
            .iter()
            .any(|statement| statement.contains("INDEX finding_classes_class_key "))
    );
    assert!(
        declared
            .iter()
            .any(|statement| statement.contains("INDEX finding_paths_path_key "))
    );

    // Nullable span triples are all-or-none.
    for table in ["blocks", "document_tags", "findings"] {
        let statement = declared
            .iter()
            .find(|statement| statement.contains(&format!("CREATE TABLE {table} ")))
            .unwrap_or_else(|| panic!("`{table}` has no create statement"));
        assert!(
            statement.contains("(span_line IS NULL) = (span_column IS NULL)")
                && statement.contains("(span_line IS NULL) = (span_offset IS NULL)"),
            "`{table}` does not declare its span triple whole: {statement}"
        );
    }
}

/// Whether `declared` names `column` as one of its own tokens.
///
/// Punctuation and whitespace are both boundaries, so the check does not
/// depend on how a `CREATE TABLE` statement happens to be indented, and it
/// does not fire on a column whose name merely contains `column` as a
/// substring — `system` does not carry a `stem` column.
fn declares_column(declared: &str, column: &str) -> bool {
    declared
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|token| token == column)
}

/// The columns an index is declared over and the partial predicate it holds,
/// whitespace folded, so the reading does not depend on how the statement is
/// wrapped. `None` is an index over every row of its table.
fn index_shape(declared: &[String], index: &str) -> (String, Option<String>) {
    let statement = declared
        .iter()
        .find(|statement| statement.contains(&format!("INDEX {index} ")))
        .unwrap_or_else(|| panic!("`{index}` has no create statement"));
    let folded = statement
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    let open = folded.find('(').expect("an index names its columns");
    let close = open + folded[open..].find(')').expect("the column list closes");
    let columns = folded[open + 1..close].trim().to_string();
    let predicate = folded[close..]
        .split_once(" WHERE ")
        .map(|(_, predicate)| predicate.to_string());
    (columns, predicate)
}

/// **Field-pillar partial indexes hold only matching rows, derived path forms
/// live in one home, and only read indexes are declared.**
#[test]
fn ddl_field_partial_indexes_and_single_home_derived_columns() {
    let declared = ddl::statements();
    assert_eq!(
        index_shape(&declared, "documents_path"),
        ("path".to_string(), None),
        "the index reader finds a predicate on an index that declares none"
    );
    for (index, columns, predicate) in [
        (
            "document_fields_raw",
            "key, raw, path COLLATE NOCASE, path",
            "raw IS NOT NULL",
        ),
        (
            "document_fields_typed",
            "key, typed, path COLLATE NOCASE, path",
            "typed IS NOT NULL",
        ),
        (
            "document_fields_folded",
            "key, folded, path COLLATE NOCASE, path",
            "folded IS NOT NULL",
        ),
        (
            "document_fields_least_raw",
            "key, raw, path COLLATE NOCASE, path",
            "least_raw = 1",
        ),
        (
            "document_fields_least_typed",
            "key, typed, path COLLATE NOCASE, path",
            "least_typed = 1",
        ),
        (
            "document_fields_presence",
            "key, container, path COLLATE NOCASE, path",
            "ordinal = 0",
        ),
    ] {
        assert_eq!(
            index_shape(&declared, index),
            (columns.to_string(), Some(predicate.to_string())),
            "`{index}` is not declared over `({columns}) WHERE {predicate}`"
        );
    }

    let documents = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE documents "))
        .expect("the documents table");
    assert!(
        declares_column(documents, "path"),
        "the column detector cannot find `path`, which `documents` does carry: {documents}"
    );
    for absent in ["stem", "depth"] {
        assert!(
            !declares_column(documents, absent),
            "`documents` carries a `{absent}` column: {documents}"
        );
    }
    let tombstones = declared
        .iter()
        .find(|statement| statement.contains("CREATE TABLE tombstones "))
        .expect("the tombstones table");
    assert!(
        !declares_column(tombstones, "stem"),
        "`tombstones` carries a `stem` column: {tombstones}"
    );
    for absent in [
        "documents_stem",
        "tombstones_stem",
        "tombstones_generation",
        "links_target",
        "headings_document_text",
        "findings_generation",
        "findings_document",
        "document_tags_name",
    ] {
        assert!(
            !declared
                .iter()
                .any(|statement| statement.contains(&format!("INDEX {absent} "))),
            "`{absent}` is declared, and no statement in this build reads it"
        );
    }
    for present in [
        "document_tags_folded_name",
        "documents_suffix_key",
        "documents_path_key",
        "documents_path_nocase",
        "documents_change_feed",
        "tombstones_change_feed",
        "finding_classes_class_key",
        "finding_paths_path_key",
        "findings_fingerprint_kind_nocase",
        "link_keys_link",
        "link_keys_key",
        "tombstones_path_key",
        "headings_document_reading",
        "headings_document_slug",
        "blocks_document_block_id",
    ] {
        assert!(
            declared
                .iter()
                .any(|statement| statement.contains(&format!("INDEX {present} "))),
            "`{present}` is not declared, and a statement in this build reads it"
        );
    }
}

/// **Hard deletes cascade derived rows and record tombstones, including for
/// underived paths and quarantine provenance.**
#[test]
fn deletes_underived_deaths_and_quarantine_provenance_record_tombstones() {
    // Hard delete cascades derived rows and leaves tombstone with hash.
    {
        let scratch = Scratch::new("delete");
        let mut store = scratch.open();
        let facts = document_with_every_fact("docs/norn/glossary.md", "hash-1");

        let mut request = store.begin_request();
        write_document(&mut request, &facts);
        let deletion = record_death(&mut request, &facts.path, Provenance::HealPrune);
        assert_eq!(deletion.documents_deleted, 1);
        assert_eq!(deletion.tombstones_recorded, 1);

        assert_eq!(
            request
                .stored_facts(&facts.path)
                .expect("reading a document"),
            None
        );
        let tombstone = request
            .stored_tombstone(&facts.path)
            .expect("reading a tombstone")
            .expect("a tombstone");
        assert_eq!(tombstone.path, facts.path);
        assert_eq!(tombstone.last_content_hash.as_deref(), Some("hash-1"));
        assert_eq!(tombstone.provenance, Provenance::HealPrune);
        assert_eq!(Some(tombstone.generation), deletion.generation);

        let pillars = request.pillars().expect("a pillar report");
        assert_eq!(pillars.documents, 0);
        assert_eq!(pillars.tombstones, 1);

        request.finish();
        store.verify_integrity().expect("a store after a delete");
    }

    // Underived path death records a hash-less tombstone with documents_deleted = 0.
    {
        let scratch = Scratch::new("unknown-delete");
        let mut store = scratch.open();
        let missing = path("never/derived.md");

        let mut request = store.begin_request();
        let deletion = record_death(&mut request, &missing, Provenance::WatcherRemoval);
        assert_eq!(deletion.documents_deleted, 0);
        assert_eq!(deletion.tombstones_recorded, 1);

        let tombstone = request
            .stored_tombstone(&missing)
            .expect("reading a tombstone")
            .expect("a tombstone");
        assert_eq!(tombstone.last_content_hash, None);
        assert_eq!(tombstone.provenance, Provenance::WatcherRemoval);
        assert_eq!(request.counters().get("documents_deleted"), Some(0));
        assert_eq!(request.counters().get("tombstones_recorded"), Some(1));
    }

    // Quarantine death records under Provenance::Quarantine and passes integrity.
    {
        let scratch = Scratch::new("quarantine-provenance");
        let mut store = scratch.open();
        let subject = path("undecodable.md");

        let mut request = store.begin_request();
        write_document(&mut request, &document(subject.as_str(), "hash-1", "one\n"));
        record_death(&mut request, &subject, Provenance::Quarantine);

        let tombstone = request
            .stored_tombstone(&subject)
            .expect("reading a tombstone")
            .expect("a tombstone");
        assert_eq!(tombstone.provenance, Provenance::Quarantine);
        assert_eq!(tombstone.last_content_hash.as_deref(), Some("hash-1"));

        request.finish();
        store
            .verify_integrity()
            .expect("a store after a quarantine");
    }
}

/// **Tombstones hold the most recent death, retain the recorded hash across a
/// hash-less re-death, and are cleared by an upsert.**
#[test]
fn tombstone_re_death_hash_retention_and_upsert_clear() {
    let scratch = Scratch::new("re-death");
    let mut store = scratch.open();
    let subject = path("glossary.md");

    let mut request = store.begin_request();
    write_document(&mut request, &document(subject.as_str(), "hash-1", "one\n"));
    let first = record_death(&mut request, &subject, Provenance::WatcherRemoval);

    // Hash-less re-death keeps the recorded hash while updating provenance & generation.
    let again = record_death(&mut request, &subject, Provenance::HealPrune);
    assert_eq!(again.documents_deleted, 0);
    let retained = request
        .stored_tombstone(&subject)
        .expect("reading a tombstone")
        .expect("a tombstone");
    assert_eq!(retained.last_content_hash.as_deref(), Some("hash-1"));
    assert_eq!(retained.provenance, Provenance::HealPrune);
    assert_eq!(Some(retained.generation), again.generation);
    assert!(again.generation > first.generation);

    // Revival clears the tombstone; subsequent death records the new hash.
    write_document(&mut request, &document(subject.as_str(), "hash-2", "two\n"));
    assert!(
        request
            .stored_document(&subject)
            .expect("reading a document")
            .is_some()
    );
    assert!(
        request
            .stored_tombstone(&subject)
            .expect("reading a tombstone")
            .is_none()
    );
    assert_eq!(request.pillars().expect("a pillar report").tombstones, 0);

    let second = record_death(&mut request, &subject, Provenance::PlanDelete);
    let tombstone = request
        .stored_tombstone(&subject)
        .expect("reading a tombstone")
        .expect("a tombstone");
    assert_eq!(tombstone.last_content_hash.as_deref(), Some("hash-2"));
    assert_eq!(tombstone.provenance, Provenance::PlanDelete);
    assert_eq!(Some(tombstone.generation), second.generation);
    assert!(second.generation > again.generation);
    assert_eq!(request.pillars().expect("a pillar report").tombstones, 1);

    write_document(
        &mut request,
        &document(subject.as_str(), "hash-3", "three\n"),
    );
    assert!(
        request
            .stored_tombstone(&subject)
            .expect("reading a tombstone")
            .is_none()
    );
    assert_eq!(request.pillars().expect("a pillar report").tombstones, 0);
}

/// **Documents with mismatched frame/body byte lengths and unnormalized paths
/// are refused.**
#[test]
fn invalid_document_sizes_and_unnormalized_paths_are_refused() {
    assert!(norn_store::DocumentPath::new("../escape.md").is_err());
    let ok = DocumentFacts::new(path("docs/note.md"), "hash-1", "a body\n", 7);
    assert_eq!(ok.byte_length, 7);

    let scratch = Scratch::new("document-size");
    let mut store = scratch.open();
    let subject = path("docs/norn/glossary.md");

    for (body_offset, byte_length) in [(1_000, 3), (0, 4_096), (4, 5)] {
        let mut facts = document(subject.as_str(), "hash-1", "a body\n");
        facts.body_offset = body_offset;
        facts.byte_length = byte_length;
        let error = store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(facts)],
                &[],
                &norn_store::ContentModel::none(),
            )
            .expect_err("a document whose numbers do not add up");
        let StoreError::Entry { problem, .. } = &error else {
            panic!("the refusal does not say which entry it came from: {error:?}");
        };
        let StoreError::Bound { what, .. } = &**problem else {
            panic!("body_offset {body_offset} and byte_length {byte_length}: {problem:?}");
        };
        assert!(what.contains("byte length"), "{what}");
    }

    assert_eq!(
        store
            .begin_request()
            .stored_document(&subject)
            .expect("reading a document"),
        None,
        "a refused document reached the table"
    );
}
