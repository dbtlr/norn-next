//! The statements the write path runs: one registry, read by the code that
//! prepares them and by the plan seam that explains them.
//!
//! **A write statement is spelled here once.** [`WriteStatement::sql`] is the
//! only place these statements' text is written, and [`crate::increment`]'s
//! preparation and [`crate::Request::emitted_plan`] both take it from there, so
//! a plan bar over one of these is a plan of the SQL the increment executes.
//! [`WriteStatement::all`] is the census the plan bar walks, and it is declared
//! with the enum by one macro, so a variant cannot be left out of it.
//!
//! The registry holds the write statements no other
//! [`crate::ExplainedStatement`] names. The increment's remaining statements
//! are explained through their own variants, and the increment prepares them
//! from a closed set rather than from text it is handed.
//!
//! # What is registered
//!
//! The increment's prepared statements — the document upsert, the per-table fact
//! discards and inserts, the stem-trigram insert a newly created row takes, the
//! document delete, the tombstone record, the row probe and the reads of the
//! row and anchor values an upsert replaces — the findings
//! writes and directory-mark probe, the rule-set writes a finding citing rules makes, the generation and
//! pinned-scalar writes, and the discards a schema pin runs over findings
//! stamped under another fingerprint and over the target types the previous
//! schema's rules held links to. One registered
//! statement is run by a trigger rather than prepared:
//! [`WriteStatement::CollectRuleSet`] is the body of
//! `findings_collect_rule_set`, and [`WriteStatement::EndContentQuarantine`] the body
//! of `content_quarantines_end_with_their_finding`, which the DDL builds from this
//! text, so each one's bar is a plan of what its trigger runs. The
//! findings discards an increment runs are
//! [`crate::ExplainedStatement::SubjectDiscard`] and
//! [`crate::ExplainedStatement::PathDiscard`], which carry their own bars, and the
//! pin's typed-value clear is [`crate::ExplainedStatement::TypedValueDiscard`].
//!
//! # What a plan here covers
//!
//! A plan reports how a statement reaches its rows, and it reports the
//! first-level foreign-key actions beside it as searches of the child tables.
//! The bar reads every step a plan shows, those included: none may read a table
//! end to end. A seek by a foreign-key action is not asserted positively, so a
//! cascade that is missing from a plan is not noticed. A plan does not report
//! the triggers a write fires — the full-text maintenance on `documents` and the
//! tombstone clear — or a cascade below the first level, so neither is covered.
//! An `INSERT` reports no search of its own table; for most inserts the plan is
//! empty, and the bar over an empty plan cannot fail. The verification reads
//! that scan by design (`Store::verify_integrity` and the derived-rows digest)
//! are not write-path statements and are not registered.

use norn_db::meta::{NEXT_GENERATION_SQL, PUT_META_SQL};

// Both filesystem orders keep their indexed range; the folded arm runs only
// for a store opened under ASCII-insensitive identity.
macro_rules! directory_documents {
    () => {
        "SELECT id FROM documents WHERE path >= ?1 AND path < ?2
         UNION ALL
         SELECT id FROM documents WHERE ?3 AND path COLLATE NOCASE >= ?1 AND path COLLATE NOCASE < ?2"
    };
}

/// Declares [`WriteStatement`] and its census from one list of variants, so a
/// statement the enum names is in [`WriteStatement::all`] by construction.
macro_rules! registry {
    ($($(#[$doc:meta])* $variant:ident),+ $(,)?) => {
        /// One statement the write path prepares or executes.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum WriteStatement {
            $($(#[$doc])* $variant,)+
        }

        /// How many statements [`WriteStatement::all`] holds.
        pub const WRITE_STATEMENTS: usize = [$(WriteStatement::$variant),+].len();

        impl WriteStatement {
            /// Every statement the write path registers, in declaration order.
            pub fn all() -> [Self; WRITE_STATEMENTS] {
                [$(Self::$variant),+]
            }
        }
    };
}

registry! {
    /// A name-only vault file, with a negative identity disjoint from documents.
    UpsertVaultFile,
    /// A vault file dies without a tombstone.
    DeleteVaultFile,
    /// The document row's upsert: updated on a path conflict, so the row keeps
    /// its identity across a re-derivation.
    UpsertDocument,
    /// In-place metadata/frontmatter update of a standing document whose
    /// `body_hash` is unchanged, avoiding rewriting `documents.body` and
    /// triggering FTS5 re-tokenization.
    UpdateDocumentMetadata,
    /// Shift stored heading spans in place after a body-unchanged frontmatter edit.
    ShiftHeadingSpans,
    /// Shift stored block spans in place after a body-unchanged frontmatter edit.
    ShiftBlockSpans,
    /// Shift stored body link spans in place after a body-unchanged frontmatter edit.
    ShiftBodyLinkSpans,
    /// Read the first stored heading's line to compute frontmatter line delta.
    FirstHeadingLine,
    /// Read the first stored block's line to compute frontmatter line delta.
    FirstBlockLine,
    /// Read the first stored body link's line to compute frontmatter line delta.
    FirstBodyLinkLine,
    /// Whether a standing document holds any frontmatter-sourced links.
    HasFrontmatterLinks,
    /// Whether a standing document holds any finding the store judges about its links.
    HasLinkFindings,
    /// Subject discard excluding the kinds the store judges, for body- and
    /// link-unchanged upserts.
    DiscardSubjectNonLink,
    /// Subject discard targeting only the kinds the store judges, for
    /// mixed-batch fallback.
    DiscardSubjectLinkOnly,
    /// The replacement of a standing document's link rows, discarded before
    /// they are written. The five fact discards below are one per table.
    DiscardLinks,
    DiscardHeadings,
    DiscardBlocks,
    DiscardTags,
    DiscardFields,
    /// One link row.
    InsertLink,
    /// One key a link is held under.
    InsertLinkKey,
    /// One value an anchored link's anchor is matched by, under one of its
    /// keys: a row of the anchored-link index.
    InsertLinkAnchorKey,
    /// What the rules hold the notes one field's links reach to, under every
    /// key each of those links is held under.
    InsertTargetTypes,
    InsertHeading,
    InsertBlock,
    InsertTag,
    InsertField,
    /// One distinct trigram of a newly created document's folded padded stem.
    InsertStemTrigram,
    /// The death of a document: the row removed, its content hash returned for
    /// the tombstone.
    DeleteDocument,
    /// A tombstone, updated on a path conflict.
    RecordTombstone,
    /// Whether a document row stands at a path.
    RowAt,
    /// The row an upsert replaces, read before it is written: its identity,
    /// the facts a row is matched by — its keys and its admitting count — and
    /// whether it is readable, so the increment can tell an in-place rewrite.
    ReplacedRow,
    /// The heading readings of the document an in-place rewrite replaces.
    ReplacedReadings,
    /// The heading slugs of the document an in-place rewrite replaces.
    ReplacedSlugs,
    /// The block ids of the document an in-place rewrite replaces.
    ReplacedBlockIds,
    /// The `type` of the document an in-place rewrite replaces, where any link
    /// in the store is held to a target type; no row where none is.
    ReplacedType,
    /// Whether a directory's unreadable finding already stands at its subject.
    DirectoryMarkAt,
    /// One finding row, stamped with the generation and fingerprint it lands
    /// under.
    InsertFinding,
    /// One candidate of a finding's head.
    InsertFindingCandidate,
    /// One class a finding is a member of.
    InsertFindingClass,
    /// One path key a finding is held under.
    InsertFindingPath,
    /// A directory finding indexed by its subject comparison key.
    InsertDirectoryMark,
    /// Set-wise content withdrawal in the store's filesystem path order.
    WithholdDocuments,
    /// Outgoing links held beneath the unlistable directory.
    DiscardLinksBeneath,
    /// Headings held beneath the unlistable directory.
    DiscardHeadingsBeneath,
    /// Block ids held beneath the unlistable directory.
    DiscardBlocksBeneath,
    /// Tags held beneath the unlistable directory.
    DiscardTagsBeneath,
    /// Fields held beneath the unlistable directory.
    DiscardFieldsBeneath,
    /// Content and outgoing-link findings; spelling findings survive.
    DiscardContentBeneath,
    /// Held names whose incoming links and anchors need re-decision.
    WithheldPaths,
    /// The rule set of a fingerprint holding exactly the names a finding
    /// cites, where one stands.
    FindRuleSet,
    /// A rule set a finding cites and none of its fingerprint holds yet,
    /// held as its canonical spelling.
    InsertRuleSet,
    /// One rule a finding cites, with the finding's key copied beside it in
    /// the order a validate selecting by rule seeks.
    InsertFindingRule,
    /// The hash of the bytes a content finding was judged over, replacing the
    /// one its place held, where no document row stands at the place.
    RecordContentQuarantine,
    /// The end of a place's hash, which the trigger
    /// `content_quarantines_end_with_their_finding` runs as a content finding about
    /// the place is deleted, the deleted finding's subject bound in place of
    /// `?1`.
    EndContentQuarantine,
    /// The discard a schema pin runs over findings stamped under another
    /// fingerprint.
    DiscardStaleFindings,
    /// The discard a schema pin runs over what the previous schema's rules held
    /// links to.
    DiscardTargetTypes,
    /// In-DB schema reload: discard schema-derived findings (rules, target
    /// types and undeclared tags) under the previous fingerprint.
    DiscardReloadSchemaFindings,
    /// In-DB schema reload: discard link-health findings under the previous
    /// fingerprint when `ambiguity_ignore` changed.
    DiscardReloadLinkFindings,
    /// In-DB schema reload: re-stamp schema-independent structural and file
    /// findings to the new fingerprint and generation in place.
    RestampPreservedStructuralFindings,
    /// In-DB schema reload: re-stamp link-health findings to the new
    /// fingerprint and generation in place when `ambiguity_ignore` is unchanged.
    RestampPreservedLinkFindings,
    /// In-DB schema reload: page live documents in primary-key order for rule
    /// and tag re-evaluation without reading bodies.
    ReloadDocumentPage,
    /// In-DB schema reload: page live documents in primary-key order when only
    /// undeclared-tag evaluation is needed, skipping frontmatter columns.
    ReloadDocumentPageTagOnly,
    /// In-DB schema reload: read stored tags for one primary-key range of
    /// documents in document and ordinal order.
    ReloadDocumentTagsRange,
    /// In-DB schema reload: advance generation and derived timestamp for one
    /// primary-key range of documents.
    ReloadBumpDocumentGenerationRange,
    /// In-DB schema reload: advance generation and derived timestamp for every
    /// document past a primary-key floor when no rules or undeclared-tag checks
    /// need reading rows.
    ReloadBumpAllDocumentGenerations,
    /// In-DB schema reload: page live document paths and admitting counts in
    /// primary-key order when `ambiguity_ignore` changed.
    ReloadDocumentAdmittingPage,
    /// In-DB schema reload: update one document's admitting segment count by
    /// primary key.
    ReloadUpdateDocumentAdmitting,
    /// In-DB schema reload: page live document paths and validation
    /// exemptions in primary-key order when `validation_exempt` changed.
    ReloadDocumentExemptPage,
    /// In-DB schema reload: set one document's validation exemption by
    /// primary key.
    ReloadUpdateDocumentExempt,
    /// In-DB schema reload: discard the link-health findings standing at one
    /// document that the reload exempted from validation.
    DiscardLinkFindingsAt,
    /// In-DB schema reload: page vault file paths and admitting counts in
    /// primary-key order when `ambiguity_ignore` changed.
    ReloadVaultFileAdmittingPage,
    /// In-DB schema reload: update one vault file's admitting segment count by
    /// primary key.
    ReloadUpdateVaultFileAdmitting,
    /// In-DB schema reload: advance generation for every vault file so warm
    /// attaches and heals recognize them as judged under the new schema pin.
    ReloadBumpAllVaultFileGenerations,
    /// In-DB schema reload: refill one field value row's typed columns by
    /// primary key.
    ReloadUpdateFieldTyped,
    /// In-DB schema reload: refill one field value row's folded column by
    /// primary key.
    ReloadUpdateFieldFolded,
    /// The collection of a rule set no finding cites any longer, which the
    /// trigger `findings_collect_rule_set` runs as each finding citing a set
    /// is deleted, the deleted finding's citation bound in place of `?1`.
    CollectRuleSet,
    /// The write generation's increment, which takes and records it in one
    /// statement.
    NextGeneration,
    /// A pinned scalar's upsert, which a schema pin writes three of.
    PutMeta,
}

impl WriteStatement {
    /// The fact discards, one per fact table, in the order the increment runs
    /// them.
    pub const FACT_DISCARDS: [Self; 5] = [
        Self::DiscardLinks,
        Self::DiscardHeadings,
        Self::DiscardBlocks,
        Self::DiscardTags,
        Self::DiscardFields,
    ];

    /// The statement's text: the one spelling the write path prepares and the
    /// plan seam explains.
    pub(crate) fn sql(self) -> &'static str {
        match self {
            Self::UpsertVaultFile => {
                "INSERT INTO vault_files
                (id, path, suffix_key, path_key, admitting_segments, generation)
                VALUES ((SELECT coalesce(min(id), 0) - 1 FROM vault_files), ?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(path) DO UPDATE SET
                    admitting_segments = excluded.admitting_segments,
                    generation = excluded.generation"
            }
            Self::DeleteVaultFile => "DELETE FROM vault_files WHERE path = ?1",
            Self::UpsertDocument => {
                "INSERT INTO documents (
                     path, suffix_key, path_key, admitting_segments, content_hash,
                     byte_length, body, body_hash, body_offset, frontmatter,
                     frontmatter_projection_hash, frontmatter_diagnostic_count, generation,
                     derived_at, validation_exempt
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(path) DO UPDATE SET
                     suffix_key                   = excluded.suffix_key,
                     path_key            = excluded.path_key,
                     admitting_segments           = excluded.admitting_segments,
                     validation_exempt            = excluded.validation_exempt,
                     content_hash                 = excluded.content_hash,
                     byte_length                  = excluded.byte_length,
                     body                         = excluded.body,
                     body_hash                    = excluded.body_hash,
                     body_offset                  = excluded.body_offset,
                     frontmatter                  = excluded.frontmatter,
                     frontmatter_projection_hash  = excluded.frontmatter_projection_hash,
                     frontmatter_diagnostic_count = excluded.frontmatter_diagnostic_count,
                     generation                   = excluded.generation,
                     derived_at                   = excluded.derived_at
                 RETURNING id"
            }
            Self::UpdateDocumentMetadata => {
                "UPDATE documents SET
                     content_hash                 = ?2,
                     byte_length                  = ?3,
                     body_offset                  = ?4,
                     frontmatter                  = ?5,
                     frontmatter_projection_hash  = ?6,
                     frontmatter_diagnostic_count = ?7,
                     generation                   = ?8,
                     derived_at                   = ?9
                 WHERE id = ?1"
            }
            Self::ShiftHeadingSpans => {
                "UPDATE headings
                 SET span_line = span_line + ?1,
                     span_offset = span_offset + ?2,
                     body_offset = body_offset + ?2
                 WHERE document = ?3"
            }
            Self::ShiftBlockSpans => {
                "UPDATE blocks
                 SET span_line = span_line + ?1, span_offset = span_offset + ?2
                 WHERE document = ?3"
            }
            Self::ShiftBodyLinkSpans => {
                "UPDATE links
                 SET span_line = span_line + ?1, span_offset = span_offset + ?2
                 WHERE document = ?3 AND field IS NULL"
            }
            Self::FirstHeadingLine => {
                "SELECT span_line FROM headings WHERE document = ?1 AND ordinal = 0"
            }
            Self::FirstBlockLine => {
                "SELECT span_line FROM blocks WHERE document = ?1 AND span_line IS NOT NULL ORDER BY ordinal LIMIT 1"
            }
            Self::FirstBodyLinkLine => {
                "SELECT span_line FROM links WHERE document = ?1 AND field IS NULL AND span_line IS NOT NULL ORDER BY ordinal LIMIT 1"
            }
            Self::HasFrontmatterLinks => {
                "SELECT EXISTS (SELECT 1 FROM links WHERE document = ?1 AND field IS NOT NULL)"
            }
            Self::HasLinkFindings => {
                "SELECT EXISTS (SELECT 1 FROM findings WHERE path = ?1 AND kind IN (?2, ?3, ?4, ?5, ?6, ?7))"
            }
            Self::DiscardSubjectNonLink => {
                "DELETE FROM findings WHERE path = ?1 AND kind NOT IN (?2, ?3, ?4, ?5, ?6, ?7) RETURNING kind, path"
            }
            Self::DiscardSubjectLinkOnly => {
                "DELETE FROM findings WHERE path = ?1 AND kind IN (?2, ?3, ?4, ?5, ?6, ?7) RETURNING kind, path"
            }
            Self::DiscardLinks => "DELETE FROM links WHERE document = ?1",
            Self::DiscardHeadings => "DELETE FROM headings WHERE document = ?1",
            Self::DiscardBlocks => "DELETE FROM blocks WHERE document = ?1",
            Self::DiscardTags => "DELETE FROM document_tags WHERE document = ?1",
            Self::DiscardFields => "DELETE FROM document_fields WHERE document = ?1",
            Self::InsertLink => {
                "INSERT INTO links (
                     document, ordinal, family, embed, protocol, target, title, anchor,
                     anchor_text, anchor_marked, block_ref, address, span_line, span_column,
                     span_offset, field
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
            }
            Self::InsertLinkKey => {
                "INSERT INTO link_keys (link, document, key, segments)
                 VALUES (?1, ?2, ?3, ?4)"
            }
            Self::InsertLinkAnchorKey => {
                "INSERT INTO link_anchor_keys (link, key, kind, value) VALUES (?1, ?2, ?3, ?4)"
            }
            Self::InsertTargetTypes => {
                "INSERT INTO link_target_types (link, key, allowed, rules, severity)
                 SELECT k.link, k.key, ?3, ?4, ?5
                 FROM links AS l CROSS JOIN link_keys AS k
                 WHERE l.document = ?1 AND l.field = ?2 AND k.link = l.id"
            }
            Self::InsertHeading => {
                "INSERT INTO headings (
                     document, ordinal, text, reading, slug, level, span_line, span_column,
                     span_offset, body_offset, inside_container
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"
            }
            Self::InsertBlock => {
                "INSERT INTO blocks (
                     document, ordinal, block_id, span_line, span_column, span_offset
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            }
            Self::InsertTag => {
                "INSERT INTO document_tags (
                     document, ordinal, path, name, folded_name, source, span_line, span_column,
                     span_offset
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
            }
            Self::InsertField => {
                "INSERT INTO document_fields (
                     document, key, ordinal, path, container, raw, typed, least_raw,
                     least_typed, offset_stated, folded, value_type
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
            }
            // The hash the tombstone carries comes back from the row this
            // removes, so the delete and the record read one value between them.
            Self::DeleteDocument => "DELETE FROM documents WHERE path = ?1 RETURNING content_hash",
            Self::RecordTombstone => {
                "INSERT INTO tombstones (
                     path, last_content_hash, provenance, generation, recorded_at,
                     suffix_key, path_key
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(path) DO UPDATE SET
                     last_content_hash = COALESCE(
                         excluded.last_content_hash, tombstones.last_content_hash
                     ),
                     provenance        = excluded.provenance,
                     generation        = excluded.generation,
                     recorded_at       = excluded.recorded_at"
            }
            Self::InsertStemTrigram => {
                "INSERT INTO document_trigrams (trigram, document) VALUES (?1, ?2)"
            }
            Self::RowAt => "SELECT EXISTS (SELECT 1 FROM documents WHERE path = ?1)",
            // A readable row holds a body and its content hash; a names-only
            // or provisional row holds neither.
            Self::ReplacedRow => {
                "SELECT id, suffix_key, path_key, admitting_segments,
                        body IS NOT NULL AND content_hash IS NOT NULL,
                        body_hash, body_offset, generation, validation_exempt,
                        frontmatter_projection_hash,
                        frontmatter IS NULL AND frontmatter_diagnostic_count > 0
                 FROM documents WHERE path = ?1"
            }
            Self::ReplacedReadings => "SELECT reading FROM headings WHERE document = ?1",
            Self::ReplacedSlugs => "SELECT slug FROM headings WHERE document = ?1",
            Self::ReplacedBlockIds => "SELECT block_id FROM blocks WHERE document = ?1",
            // The value's canonical JSON, a null one read as none, beside
            // whether a block nothing read leaves it unknown.
            Self::ReplacedType => {
                "SELECT frontmatter IS NULL AND frontmatter_diagnostic_count > 0,
                        nullif(frontmatter -> '$.type', 'null')
                 FROM documents
                 WHERE id = ?1 AND EXISTS (SELECT 1 FROM link_target_types WHERE link > 0)"
            }
            Self::InsertFinding => {
                "INSERT INTO findings (
                     vault_schema_fingerprint, generation, kind, severity, path, target,
                     span_line, span_column, span_offset, candidates_total, message, detail,
                     ordinal, rule_set, value_head, value_bytes, value_hash, target_type
                 ) VALUES (
                     ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18
                 )"
            }
            Self::InsertFindingCandidate => {
                "INSERT INTO finding_candidates (finding, rank, path, suffix)
                 VALUES (?1, ?2, ?3, ?4)"
            }
            Self::InsertFindingClass => {
                "INSERT INTO finding_classes (finding, class_key) VALUES (?1, ?2)"
            }
            Self::InsertFindingPath => {
                "INSERT INTO finding_paths (finding, path_key) VALUES (?1, ?2)"
            }
            Self::WithholdDocuments => concat!(
                "UPDATE documents SET content_hash=NULL, byte_length=NULL,
                 body=NULL, body_hash=NULL, body_offset=NULL, frontmatter=NULL,
                 frontmatter_projection_hash=NULL, frontmatter_diagnostic_count=0,
                 generation=?4, derived_at=?5 WHERE id IN (", directory_documents!(), ")"),
            Self::DiscardLinksBeneath => concat!("DELETE FROM links WHERE document IN (", directory_documents!(), ")"),
            Self::DiscardHeadingsBeneath => concat!("DELETE FROM headings WHERE document IN (", directory_documents!(), ")"),
            Self::DiscardBlocksBeneath => concat!("DELETE FROM blocks WHERE document IN (", directory_documents!(), ")"),
            Self::DiscardTagsBeneath => concat!("DELETE FROM document_tags WHERE document IN (", directory_documents!(), ")"),
            Self::DiscardFieldsBeneath => concat!("DELETE FROM document_fields WHERE document IN (", directory_documents!(), ")"),
            Self::DiscardContentBeneath => {
                "DELETE FROM findings WHERE id IN (
                    SELECT id FROM findings WHERE path >= ?1 AND path < ?2
                        AND kind NOT IN ('document/path-bytes-not-utf8', 'document/path-names-no-document')
                    UNION ALL
                    SELECT id FROM findings WHERE ?3 AND path COLLATE NOCASE >= ?1 AND path COLLATE NOCASE < ?2
                        AND kind NOT IN ('document/path-bytes-not-utf8', 'document/path-names-no-document'))"
            }
            Self::WithheldPaths => concat!("SELECT path FROM documents WHERE id IN (", directory_documents!(), ")"),
            Self::DirectoryMarkAt => "SELECT EXISTS (SELECT 1 FROM findings WHERE path = ?1 AND kind = 'directory/unreadable')",
            Self::InsertDirectoryMark => {
                "INSERT INTO directory_marks (finding, path_key) VALUES (?1, ?2)"
            }
            Self::FindRuleSet => {
                "SELECT id FROM rule_sets WHERE vault_schema_fingerprint = ?1 AND rules = ?2"
            }
            Self::InsertRuleSet => {
                "INSERT INTO rule_sets (vault_schema_fingerprint, rules) VALUES (?1, ?2)
                 RETURNING id"
            }
            // The finding's key is copied from the row just written rather than
            // bound again, so the copy the rule's index orders by is the row's.
            Self::InsertFindingRule => {
                "INSERT INTO finding_rules (
                     finding, rule, vault_schema_fingerprint, kind, severity, path, position
                 )
                 SELECT id, ?2, vault_schema_fingerprint, kind, severity, path, position
                 FROM findings WHERE id = ?1"
            }
            // Recorded only where no document row stands, so no hash ever says
            // a place is unchanged beside the row that describes it.
            Self::RecordContentQuarantine => {
                "INSERT INTO content_quarantines (path, content_hash)
                 SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM documents WHERE path = ?1)
                 ON CONFLICT(path) DO UPDATE SET content_hash = excluded.content_hash"
            }
            Self::EndContentQuarantine => "DELETE FROM content_quarantines WHERE path = ?1",
            // Two open ranges rather than `<>`: an inequality is not a predicate
            // an index can answer, so it would read every finding in the table
            // on every pin — including the pins that discard nothing.
            Self::DiscardStaleFindings => {
                "DELETE FROM findings
                 WHERE vault_schema_fingerprint < ?1 OR vault_schema_fingerprint > ?1"
            }
            Self::DiscardTargetTypes => "DELETE FROM link_target_types WHERE link > 0",
            Self::DiscardReloadSchemaFindings => {
                "DELETE FROM findings
                 WHERE vault_schema_fingerprint = ?1
                   AND kind IN (
                       'document/undeclared-tag',
                       'document/misplaced',
                       'document/rules-conflict',
                       'field/required-missing',
                       'field/forbidden',
                       'field/not-one-of',
                       'field/too-long',
                       'field/wrong-target-type',
                       'field/type-mismatch',
                       'field/shape-mismatch',
                       'field/rules-conflict'
                   )"
            }
            Self::DiscardReloadLinkFindings => {
                "DELETE FROM findings
                 WHERE vault_schema_fingerprint = ?1
                   AND kind IN (
                       'link/broken',
                       'link/ambiguous',
                       'link/missing-heading',
                       'link/missing-block',
                       'link/vault-scheme'
                   )"
            }
            Self::RestampPreservedStructuralFindings => {
                "UPDATE findings
                 SET vault_schema_fingerprint = ?2, generation = ?3
                 WHERE vault_schema_fingerprint = ?1
                   AND rule_set IS NULL
                   AND kind IN (
                       'directory/unreadable',
                       'document/path-bytes-not-utf8',
                       'document/path-names-no-document',
                       'document/body-bytes-not-utf8',
                       'document/unreadable',
                       'document/frontmatter-too-large',
                       'document/frontmatter-unclosed',
                       'document/frontmatter-unreadable'
                   )"
            }
            Self::RestampPreservedLinkFindings => {
                "UPDATE findings
                 SET vault_schema_fingerprint = ?2, generation = ?3
                 WHERE vault_schema_fingerprint = ?1
                   AND rule_set IS NULL
                   AND kind IN (
                       'link/broken',
                       'link/ambiguous',
                       'link/missing-heading',
                       'link/missing-block',
                       'link/vault-scheme'
                   )"
            }
            Self::ReloadDocumentPage => {
                "SELECT id, path, content_hash IS NOT NULL, frontmatter,
                        frontmatter_diagnostic_count
                 FROM documents
                 WHERE id > ?1
                 ORDER BY id
                 LIMIT ?2"
            }
            Self::ReloadDocumentPageTagOnly => {
                "SELECT id, path, content_hash IS NOT NULL
                 FROM documents
                 WHERE id > ?1
                 ORDER BY id
                 LIMIT ?2"
            }
            Self::ReloadDocumentTagsRange => {
                "SELECT document, name, source
                 FROM document_tags
                 WHERE document >= ?1 AND document <= ?2
                 ORDER BY document, ordinal"
            }
            Self::ReloadBumpDocumentGenerationRange => {
                "UPDATE documents
                 SET generation = ?1, derived_at = ?2
                 WHERE id >= ?3 AND id <= ?4"
            }
            Self::ReloadBumpAllDocumentGenerations => {
                "UPDATE documents
                 SET generation = ?1, derived_at = ?2
                 WHERE id > ?3"
            }
            Self::ReloadDocumentAdmittingPage => {
                "SELECT id, path, admitting_segments
                 FROM documents
                 WHERE id > ?1
                 ORDER BY id
                 LIMIT ?2"
            }
            Self::ReloadUpdateDocumentAdmitting => {
                "UPDATE documents SET admitting_segments = ?1 WHERE id = ?2"
            }
            Self::ReloadDocumentExemptPage => {
                "SELECT id, path, validation_exempt
                 FROM documents
                 WHERE id > ?1
                 ORDER BY id
                 LIMIT ?2"
            }
            Self::ReloadUpdateDocumentExempt => {
                "UPDATE documents SET validation_exempt = ?1 WHERE id = ?2"
            }
            Self::DiscardLinkFindingsAt => {
                "DELETE FROM findings
                 WHERE path = ?1
                   AND kind IN (
                       'link/broken',
                       'link/ambiguous',
                       'link/missing-heading',
                       'link/missing-block',
                       'link/vault-scheme'
                   )"
            }
            Self::ReloadVaultFileAdmittingPage => {
                "SELECT id, path, admitting_segments
                 FROM vault_files
                 WHERE id > ?1
                 ORDER BY id
                 LIMIT ?2"
            }
            Self::ReloadUpdateVaultFileAdmitting => {
                "UPDATE vault_files SET admitting_segments = ?1 WHERE id = ?2"
            }
            Self::ReloadBumpAllVaultFileGenerations => {
                "UPDATE vault_files SET generation = ?1 WHERE id < 0"
            }
            Self::ReloadUpdateFieldTyped => {
                "UPDATE document_fields
                 SET typed = ?1, least_typed = ?2, offset_stated = ?3
                 WHERE document = ?4 AND key = ?5 AND ordinal = ?6"
            }
            Self::ReloadUpdateFieldFolded => {
                "UPDATE document_fields
                 SET folded = ?1
                 WHERE document = ?2 AND key = ?3 AND ordinal = ?4"
            }
            // The set goes only where no finding cites it any longer, which
            // is one seek of the citation's index.
            Self::CollectRuleSet => {
                "DELETE FROM rule_sets
                 WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM findings WHERE rule_set = ?1)"
            }
            Self::NextGeneration => NEXT_GENERATION_SQL,
            Self::PutMeta => PUT_META_SQL,
        }
    }

    /// How many values the statement binds: the highest `?n` its text names.
    ///
    /// Read off the text so it cannot drift from it. The plan seam binds that
    /// many nulls, because a plan is a report about the statement and not a run
    /// of it, and no write statement's text branches on what it is bound to.
    pub(crate) fn parameter_count(self) -> usize {
        let sql = self.sql();
        sql.match_indices('?')
            .map(|(at, _)| {
                sql[at + 1..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
                    .parse::<usize>()
                    .expect("every placeholder a write statement names is numbered")
            })
            .max()
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_statements_parameter_count_is_its_highest_placeholder() {
        assert_eq!(WriteStatement::UpsertDocument.parameter_count(), 15);
        assert_eq!(WriteStatement::InsertLink.parameter_count(), 16);
        assert_eq!(WriteStatement::DiscardStaleFindings.parameter_count(), 1);
        assert_eq!(WriteStatement::PutMeta.parameter_count(), 2);
        assert_eq!(WriteStatement::ReloadUpdateFieldTyped.parameter_count(), 6);
        assert_eq!(WriteStatement::ReloadUpdateFieldFolded.parameter_count(), 4);
    }

    #[test]
    fn reload_finding_kind_statements_partition_every_finding_kind() {
        use norn_wire::FindingKind;

        let schema_sql = WriteStatement::DiscardReloadSchemaFindings.sql();
        let link_discard_sql = WriteStatement::DiscardReloadLinkFindings.sql();
        let link_restamp_sql = WriteStatement::RestampPreservedLinkFindings.sql();
        let structural_sql = WriteStatement::RestampPreservedStructuralFindings.sql();

        for kind in FindingKind::ALL {
            let quoted = format!("'{}'", kind.as_str());
            let in_schema = schema_sql.contains(&quoted);
            let in_link_discard = link_discard_sql.contains(&quoted);
            let in_link_restamp = link_restamp_sql.contains(&quoted);
            let in_structural = structural_sql.contains(&quoted);

            assert_eq!(
                in_link_discard, in_link_restamp,
                "link discard and restamp statements disagree on {kind:?}"
            );
            let expected = match kind {
                FindingKind::UnreadableDirectory
                | FindingKind::PathBytesNotUtf8
                | FindingKind::PathNamesNoDocument
                | FindingKind::BodyBytesNotUtf8
                | FindingKind::UnreadableDocument
                | FindingKind::FrontmatterTooLarge
                | FindingKind::FrontmatterUnclosed
                | FindingKind::FrontmatterUnreadable => (false, false, true),
                FindingKind::Broken
                | FindingKind::Ambiguous
                | FindingKind::MissingHeading
                | FindingKind::MissingBlock
                | FindingKind::VaultScheme => (false, true, false),
                FindingKind::UndeclaredTag
                | FindingKind::Misplaced
                | FindingKind::DocumentRulesConflict
                | FindingKind::RequiredMissing
                | FindingKind::Forbidden
                | FindingKind::NotOneOf
                | FindingKind::TooLong
                | FindingKind::WrongTargetType
                | FindingKind::TypeMismatch
                | FindingKind::ShapeMismatch
                | FindingKind::FieldRulesConflict => (true, false, false),
                other => panic!("unclassified FindingKind variant: {other:?}"),
            };
            assert_eq!(
                (in_schema, in_link_discard, in_structural),
                expected,
                "unexpected reload finding partition for {kind:?}"
            );
        }
    }
}
