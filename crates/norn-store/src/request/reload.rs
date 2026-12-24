//! In-database schema reload: pinning a new vault schema while preserving
//! schema-independent findings and re-deriving only schema-dependent columns
//! and findings directly from stored rows.

use std::collections::{BTreeMap, BTreeSet};

use norn_db::rusqlite::types::Value;
use norn_db::rusqlite::{Connection, params, params_from_iter};

use crate::counters::Counter;
use crate::ddl;
use crate::error::{self, StoreError};
use crate::facts::{FindingFacts, TagSource, TargetTypes};
use crate::fields::{ContentModel, FieldContainer, OffsetSpelling, TAG_CARRIER};
use crate::health;
use crate::increment::{refuse_a_declaration_the_store_does_not_pin, write_target_types};
use crate::path::DocumentPath;
use crate::write_path::WriteStatement;

use super::{
    Invalidation, Request, SchemaPin, TYPED_VALUE_DISCARD_SQL, count_redecision,
    discard_collecting_directories, discard_target_types, folded_value_discard_sql,
    redecide_directories, unix_seconds, write_finding_stamped,
};

/// Page size when streaming stored documents, vault files, or field presence
/// rows during an in-DB schema reload, keeping working memory bounded regardless
/// of vault size.
const RELOAD_PAGE_SIZE: i64 = 512;

/// Number of document ids batched into one primary-key lookup when refilling
/// raw field values for a changed declared key.
pub(crate) const RELOAD_KEY_RAW_CHUNK: usize = 64;

/// Check whether any document row still stands at or below a schema pin's
/// generation, seeking the leading `generation` column of `documents_change_feed`.
pub(crate) const RELOAD_HAS_UNJUDGED_DOCUMENTS_SQL: &str =
    "SELECT EXISTS (SELECT 1 FROM documents WHERE generation <= ?1)";

/// Read raw values for one declared field key across a bounded chunk of
/// document ids off the `document_fields` primary key in `(document, ordinal)` order.
pub(crate) fn reload_key_raw_values_sql(ids: usize) -> String {
    let placeholders = (0..ids)
        .map(|i| format!("?{}", i + 2))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "SELECT document, ordinal, raw
         FROM document_fields
         WHERE document IN ({placeholders}) AND key = ?1 AND ordinal > 0"
    )
}

/// Clear the typed columns for one declared field key using the partial
/// `document_fields_typed` index.
pub(crate) const KEY_TYPED_VALUE_DISCARD_SQL: &str =
    "UPDATE document_fields SET typed = NULL, least_typed = 0, offset_stated = NULL
     WHERE key = ?1 AND typed IS NOT NULL";

/// Clear the folded column for one non-carrier declared field key using the
/// partial `document_fields_folded` index.
pub(crate) const KEY_FOLDED_VALUE_DISCARD_SQL: &str = "UPDATE document_fields SET folded = NULL
     WHERE key = ?1 AND folded IS NOT NULL";

/// Page documents carrying a declared key in one value-bearing container
/// (`scalar` or `sequence`) off the covering `document_fields_presence` index,
/// in answer path order, bounded to `RELOAD_PAGE_SIZE` documents per page.
pub(crate) const RELOAD_KEY_CONTAINER_PAGE_SQL: &str = "SELECT document, path
     FROM document_fields
     WHERE key = ?1 AND ordinal = 0 AND container = ?2
       AND (path, path) > (?3 COLLATE NOCASE, ?4)
     ORDER BY path COLLATE NOCASE, path
     LIMIT ?5";

/// Count names-only unreadable document rows (`content_hash IS NULL`) off the
/// leading `NULL` prefix of `documents_content_hash`.
pub(crate) const RELOAD_UNREADABLE_COUNT_SQL: &str =
    "SELECT count(*) FROM documents WHERE content_hash IS NULL";

/// Inputs to [`Request::pin_vault_schema_for_reload`].
///
/// `old_model` is the previously pinned model built from the host's canonical
/// `FieldType` orders and link keys. When present and matching the store's
/// currently pinned fingerprint, the reload preserves link-health findings if
/// `ambiguity_ignore` did not change and skips clearing or refilling field keys
/// whose typed order and fold rule did not change. When `None` (or mismatched),
/// the reload clears and refills all typed/folding keys and re-judges links.
pub struct SchemaReloadPlan<'a> {
    pub bytes: &'a [u8],
    pub fingerprint: &'a str,
    pub old_model: Option<&'a ContentModel>,
    pub new_model: &'a ContentModel,
}

/// What [`Request::pin_vault_schema_for_reload`] committed and what
/// [`Request::apply_schema_reload`] still needs to refill.
#[derive(Clone, Debug)]
pub struct SchemaReloadPin {
    pub pin: SchemaPin,
    /// Whether existing link-health findings were preserved in place because
    /// `ambiguity_ignore` did not change.
    pub preserve_link_health: bool,
    /// Whether the documents the declaration exempts from validation may
    /// have moved, so [`Request::apply_schema_reload`] reads every row's
    /// exemption again: the validation-exempt globs changed, or the
    /// declaration the store was derived under is not known.
    pub(crate) exemption_moved: bool,
    pub(crate) typed_keys_to_fill: Vec<String>,
    pub(crate) folded_keys_to_fill: Vec<String>,
}

/// One stored document row handed to the host during [`Request::apply_schema_reload`].
#[derive(Clone, Debug)]
pub struct ReloadDocument {
    pub id: i64,
    pub path: DocumentPath,
    /// Whether the document has a readable body/content hash (`false` for
    /// names-only unreadable document rows).
    pub readable: bool,
    pub frontmatter: Option<String>,
    pub frontmatter_diagnostic_count: u32,
    pub tags: Vec<(String, TagSource)>,
}

/// What the host concludes of one [`ReloadDocument`] under the new schema.
#[derive(Clone, Debug, Default)]
pub struct ReloadJudgment {
    pub findings: Vec<FindingFacts>,
    /// What the notes each field's links reach are held to, as
    /// [`crate::DocumentFacts::target_types`] holds it.
    pub target_types: BTreeMap<String, TargetTypes>,
}

/// Summary of work performed by [`Request::apply_schema_reload`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SchemaReloadOutcome {
    pub documents_visited: u64,
    pub readable_documents: u64,
    pub findings_written: u64,
    pub admitting_updated: u64,
    /// Documents whose validation exemption the reload moved.
    pub exemptions_updated: u64,
    pub fields_updated: u64,
}

/// Failure from [`Request::apply_schema_reload`].
#[derive(Debug)]
pub enum SchemaReloadError<E> {
    Store(StoreError),
    Evaluate(E),
}

impl<E> From<StoreError> for SchemaReloadError<E> {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl<E> From<norn_db::DbError> for SchemaReloadError<E> {
    fn from(error: norn_db::DbError) -> Self {
        Self::Store(StoreError::from(error))
    }
}

impl Request<'_> {
    /// Pin a new vault schema for an in-database reload.
    ///
    /// Unlike [`Request::pin_vault_schema`], this preserves schema-independent
    /// structural/file findings (keeping `directory_marks` and
    /// `content_quarantines` intact) by re-stamping their fingerprint and
    /// generation in place, preserves link-health findings when
    /// `ambiguity_ignore` did not change, and clears only field keys whose
    /// typed order or non-carrier folding rule changed. What the previous
    /// schema's rules held links to goes with the findings that judged it.
    ///
    /// Refused while the store is still under construction or has deferred
    /// link-health judgment, or when `plan.new_model` does not carry
    /// `plan.fingerprint`.
    pub fn pin_vault_schema_for_reload(
        &mut self,
        plan: &SchemaReloadPlan<'_>,
    ) -> Result<SchemaReloadPin, StoreError> {
        self.refuse_in_db_reload_during_construction("pinning a schema for in-DB reload")?;
        refuse_a_declaration_the_store_does_not_pin(plan.new_model, Some(plan.fingerprint))?;

        let transaction = self
            .store
            .database
            .immediate_transaction("opening the schema-pin transaction")?;

        let pinned_fingerprint: Option<String> =
            norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_FINGERPRINT)?;
        let pinned_bytes: Option<Vec<u8>> =
            norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_BYTES)?;
        if pinned_fingerprint.as_deref() == Some(plan.fingerprint)
            && pinned_bytes.as_deref() == Some(plan.bytes)
        {
            let generation: i64 =
                norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_GENERATION)?
                    .unwrap_or_default();
            let pending_reload: Option<i64> =
                norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_RELOAD_PENDING)?;
            let has_unjudged: bool = pending_reload.is_some()
                || transaction
                    .prepare_cached(RELOAD_HAS_UNJUDGED_DOCUMENTS_SQL)
                    .and_then(|mut stmt| stmt.query_row(params![generation], |row| row.get(0)))
                    .map_err(|error| {
                        error::sql("checking for unjudged documents under standing pin", error)
                    })?;
            if !has_unjudged {
                return Ok(SchemaReloadPin {
                    pin: SchemaPin {
                        generation,
                        repinned: false,
                        invalidated: Invalidation::default(),
                    },
                    preserve_link_health: true,
                    exemption_moved: false,
                    typed_keys_to_fill: Vec::new(),
                    folded_keys_to_fill: Vec::new(),
                });
            }
            // A previous reload pinned this schema but failed before
            // `apply_schema_reload` finished. Advance the pin generation (which
            // also invalidates any stale token), mark the retry pending, clear
            // schema/link findings, target types and typed/folded columns
            // idempotently, and return a full refill plan.
            discard_target_types(&transaction)?;
            let retry_generation = norn_db::meta::next_generation(&transaction)?;
            norn_db::meta::put_meta(
                &transaction,
                ddl::meta::VAULT_SCHEMA_GENERATION,
                retry_generation,
            )?;
            norn_db::meta::put_meta(
                &transaction,
                ddl::meta::VAULT_SCHEMA_RELOAD_PENDING,
                retry_generation,
            )?;
            let mut discarded = transaction
                .prepare_cached(WriteStatement::DiscardReloadSchemaFindings.sql())
                .and_then(|mut stmt| stmt.execute(params![plan.fingerprint]))
                .map_err(|error| error::sql("discarding schema findings on reload retry", error))?
                as u64;
            discarded += transaction
                .prepare_cached(WriteStatement::DiscardReloadLinkFindings.sql())
                .and_then(|mut stmt| stmt.execute(params![plan.fingerprint]))
                .map_err(|error| error::sql("discarding link findings on reload retry", error))?
                as u64;
            let typed_discarded = transaction
                .execute(TYPED_VALUE_DISCARD_SQL, [])
                .map_err(|error| error::sql("clearing typed values on reload retry", error))?
                as u64
                + transaction
                    .execute(&folded_value_discard_sql(), [])
                    .map_err(|error| error::sql("clearing folded values on reload retry", error))?
                    as u64;
            transaction
                .commit()
                .map_err(|error| error::sql("committing a schema reload retry pin", error))?;
            self.counters.add(Counter::VaultSchemaPins, 1);
            self.counters.add(Counter::FindingsDiscarded, discarded);
            self.counters
                .add(Counter::TypedValuesDiscarded, typed_discarded);
            return Ok(SchemaReloadPin {
                pin: SchemaPin {
                    generation: retry_generation,
                    repinned: true,
                    invalidated: Invalidation {
                        findings_discarded: discarded,
                        typed_values_discarded: typed_discarded,
                    },
                },
                preserve_link_health: false,
                exemption_moved: true,
                typed_keys_to_fill: plan.new_model.typed_keys(),
                folded_keys_to_fill: plan.new_model.non_carrier_folding_keys(),
            });
        }

        let generation = norn_db::meta::next_generation(&transaction)?;
        norn_db::meta::put_meta(&transaction, ddl::meta::VAULT_SCHEMA_BYTES, plan.bytes)?;
        norn_db::meta::put_meta(
            &transaction,
            ddl::meta::VAULT_SCHEMA_FINGERPRINT,
            plan.fingerprint,
        )?;
        norn_db::meta::put_meta(&transaction, ddl::meta::VAULT_SCHEMA_GENERATION, generation)?;
        norn_db::meta::put_meta(
            &transaction,
            ddl::meta::VAULT_SCHEMA_RELOAD_PENDING,
            generation,
        )?;

        discard_target_types(&transaction)?;
        let old_matches_pin = pinned_fingerprint.is_some()
            && plan
                .old_model
                .is_some_and(|old| old.schema() == pinned_fingerprint.as_deref());
        let preserve_link_health = old_matches_pin
            && plan
                .old_model
                .is_some_and(|old| old.ambiguity_ignore() == plan.new_model.ambiguity_ignore());
        // An exemption change moves no name, so link health is kept and only
        // the links of the documents whose exemption moved are re-decided.
        let exemption_moved = !old_matches_pin
            || plan
                .old_model
                .is_none_or(|old| old.validation_exempt() != plan.new_model.validation_exempt());

        // Findings filed before any schema was pinned carry the empty
        // fingerprint `""`, so handle unpinned stores the same way.
        let old_fp = pinned_fingerprint.as_deref().unwrap_or("");
        let mut discarded = transaction
            .prepare_cached(WriteStatement::DiscardReloadSchemaFindings.sql())
            .and_then(|mut stmt| stmt.execute(params![old_fp]))
            .map_err(|error| error::sql("discarding schema-derived findings on reload", error))?
            as u64;

        if preserve_link_health {
            transaction
                .prepare_cached(WriteStatement::RestampPreservedStructuralFindings.sql())
                .and_then(|mut stmt| stmt.execute(params![old_fp, plan.fingerprint, generation]))
                .map_err(|error| error::sql("re-stamping structural findings on reload", error))?;
            transaction
                .prepare_cached(WriteStatement::RestampPreservedLinkFindings.sql())
                .and_then(|mut stmt| stmt.execute(params![old_fp, plan.fingerprint, generation]))
                .map_err(|error| error::sql("re-stamping link-health findings on reload", error))?;
        } else {
            discarded += transaction
                .prepare_cached(WriteStatement::DiscardReloadLinkFindings.sql())
                .and_then(|mut stmt| stmt.execute(params![old_fp]))
                .map_err(|error| error::sql("discarding link-health findings on reload", error))?
                as u64;
            transaction
                .prepare_cached(WriteStatement::RestampPreservedStructuralFindings.sql())
                .and_then(|mut stmt| stmt.execute(params![old_fp, plan.fingerprint, generation]))
                .map_err(|error| error::sql("re-stamping structural findings on reload", error))?;
        }

        // Safety sweep: if any finding stood under a third fingerprint (or a
        // structural finding somehow carried a rule set), clear it cleanly so
        // every surviving finding carries `plan.fingerprint`.
        let mut directories = BTreeSet::new();
        let swept = discard_collecting_directories(
            &transaction,
            WriteStatement::DiscardStaleFindings.sql(),
            params![plan.fingerprint],
            &mut directories,
        )?;
        discarded += swept;
        let redecided = redecide_directories(
            &transaction,
            &self.read_work,
            &directories,
            self.store.link_health_deferred,
        )?;

        let (typed_discarded, typed_keys_to_fill, folded_keys_to_fill) = if old_matches_pin {
            let old = plan.old_model.expect("checked above");
            clear_changed_field_keys(&transaction, old, plan.new_model)?
        } else {
            let cleared = transaction
                .execute(TYPED_VALUE_DISCARD_SQL, [])
                .map_err(|error| error::sql("clearing the typed field values", error))?
                as u64
                + transaction
                    .execute(&folded_value_discard_sql(), [])
                    .map_err(|error| {
                        error::sql("clearing the declared tag and link keys' folds", error)
                    })? as u64;
            (
                cleared,
                plan.new_model.typed_keys(),
                plan.new_model.non_carrier_folding_keys(),
            )
        };

        transaction
            .commit()
            .map_err(|error| error::sql("committing a schema reload pin", error))?;
        self.counters.add(Counter::VaultSchemaPins, 1);
        count_redecision(&mut self.counters, &redecided);
        self.counters.add(Counter::FindingsDiscarded, discarded);
        self.counters
            .add(Counter::TypedValuesDiscarded, typed_discarded);

        Ok(SchemaReloadPin {
            pin: SchemaPin {
                generation,
                repinned: true,
                invalidated: Invalidation {
                    findings_discarded: discarded + redecided.discarded,
                    typed_values_discarded: typed_discarded,
                },
            },
            preserve_link_health,
            exemption_moved,
            typed_keys_to_fill,
            folded_keys_to_fill,
        })
    }

    /// Re-derive all schema-dependent columns and findings in SQLite from
    /// stored rows after [`Request::pin_vault_schema_for_reload`].
    ///
    /// Runs in a single atomic write transaction: updates `admitting_segments`
    /// when `ambiguity_ignore` changed, refills changed typed/folded field
    /// columns in bounded pages, streams documents (without bodies) to
    /// `evaluate_document`, files returned rule/tag findings, holds each
    /// document's links to the target types returned, advances
    /// `documents.generation` and `vault_files.generation`, and runs one
    /// single-pass link judgment: of every link when link health was not
    /// preserved, and of the links held to a target type when it was.
    ///
    /// When `pin.pin.repinned` is `false`, returns an empty outcome immediately
    /// without re-filing duplicate findings.
    pub fn apply_schema_reload<E>(
        &mut self,
        declared: &ContentModel,
        pin: &SchemaReloadPin,
        read_frontmatter_and_rules: bool,
        read_tags: bool,
        mut evaluate_document: impl FnMut(&ReloadDocument) -> Result<ReloadJudgment, E>,
        mut on_progress: impl FnMut(u64),
    ) -> Result<SchemaReloadOutcome, SchemaReloadError<E>> {
        self.refuse_in_db_reload_during_construction("applying an in-DB schema reload")?;
        if !pin.pin.repinned {
            return Ok(SchemaReloadOutcome::default());
        }

        let order = self.store.path_order();
        let transaction = self
            .store
            .database
            .immediate_transaction("opening the schema-reload derivation transaction")?;
        let pinned: Option<String> =
            norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_FINGERPRINT)?;
        refuse_a_declaration_the_store_does_not_pin(declared, pinned.as_deref())?;
        let pinned_generation: Option<i64> =
            norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_GENERATION)?;
        if pinned_generation != Some(pin.pin.generation) {
            drop(transaction);
            return Err(StoreError::Lifecycle {
                operation: "applying an in-DB schema reload",
                path: self.store.path().to_path_buf(),
                message: "schema reload token does not match the pinned schema generation".into(),
            }
            .into());
        }
        let pending_generation: Option<i64> =
            norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_RELOAD_PENDING)?;
        if pending_generation != Some(pin.pin.generation) {
            // Token was already completed and committed; treat replay as a
            // zero-work no-op without re-evaluating or bumping generations.
            return Ok(SchemaReloadOutcome::default());
        }
        let fingerprint = pinned.as_deref().unwrap_or_default();

        let derive_generation = norn_db::meta::next_generation(&transaction)?;
        let now = unix_seconds();

        let mut outcome = SchemaReloadOutcome::default();
        let mut holds_target_types = false;

        if !pin.preserve_link_health {
            outcome.admitting_updated = update_admitting_segments(&transaction, declared)?;
        }
        let exemption = if pin.exemption_moved {
            update_validation_exempt(&transaction, declared, order)?
        } else {
            ExemptionMoved::default()
        };
        outcome.exemptions_updated = (exemption.exempted.len() + exemption.unexempted.len()) as u64;

        // Advance every non-Markdown vault file's generation past the new
        // schema pin so subsequent warm attaches and heals recognize them as
        // judged under the active pin.
        transaction
            .prepare_cached(WriteStatement::ReloadBumpAllVaultFileGenerations.sql())
            .and_then(|mut stmt| stmt.execute(params![derive_generation]))
            .map_err(|error| error::sql("advancing vault_files generations on reload", error))?;

        outcome.fields_updated = refill_changed_field_keys(
            &transaction,
            declared,
            &pin.typed_keys_to_fill,
            &pin.folded_keys_to_fill,
        )?;

        if !read_frontmatter_and_rules && !read_tags {
            let updated = transaction
                .prepare_cached(WriteStatement::ReloadBumpAllDocumentGenerations.sql())
                .and_then(|mut stmt| stmt.execute(params![derive_generation, now, 0i64]))
                .map_err(|error| error::sql("advancing document generations on reload", error))?
                as u64;
            let unreadable: u64 = transaction
                .prepare_cached(RELOAD_UNREADABLE_COUNT_SQL)
                .and_then(|mut stmt| stmt.query_row([], |row| row.get::<_, i64>(0)))
                .map_err(|error| error::sql("counting unreadable documents on reload", error))?
                as u64;
            outcome.documents_visited = updated;
            outcome.readable_documents = updated.saturating_sub(unreadable);
            on_progress(outcome.documents_visited);
        } else {
            let mut after_id = 0i64;
            loop {
                let mut page =
                    read_reload_document_page(&transaction, after_id, read_frontmatter_and_rules)?;
                if page.is_empty() {
                    break;
                }
                let first_id = page.first().expect("non-empty page").id;
                let last_id = page.last().expect("non-empty page").id;
                if read_tags {
                    attach_tags_for_page(&transaction, first_id, last_id, &mut page)?;
                }
                for doc in &page {
                    outcome.documents_visited += 1;
                    if doc.readable {
                        outcome.readable_documents += 1;
                    }
                    let judgment = evaluate_document(doc).map_err(SchemaReloadError::Evaluate)?;
                    for (field, held_to) in &judgment.target_types {
                        holds_target_types = true;
                        let mut insert = transaction
                            .prepare_cached(WriteStatement::InsertTargetTypes.sql())
                            .map_err(|error| error::sql("preparing a target type write", error))?;
                        write_target_types(&mut insert, doc.id, field, held_to)?;
                    }
                    for finding in &judgment.findings {
                        write_finding_stamped(
                            &transaction,
                            finding,
                            fingerprint,
                            derive_generation,
                        )?;
                        outcome.findings_written += 1;
                    }
                }
                transaction
                    .prepare_cached(WriteStatement::ReloadBumpDocumentGenerationRange.sql())
                    .and_then(|mut stmt| {
                        stmt.execute(params![derive_generation, now, first_id, last_id])
                    })
                    .map_err(|error| {
                        error::sql("advancing page document generations on reload", error)
                    })?;
                on_progress(outcome.documents_visited);
                after_id = last_id;
                if (page.len() as i64) < RELOAD_PAGE_SIZE {
                    break;
                }
            }
        }

        let link_redecided = if !pin.preserve_link_health {
            let visited = outcome.documents_visited;
            let mut checkpoint = || on_progress(visited);
            Some(health::judge_every_link_in_transaction(
                &transaction,
                &self.read_work,
                declared.ambiguity_ignore(),
                fingerprint,
                derive_generation,
                &mut checkpoint,
            )?)
        } else if !exemption.is_empty() {
            // Link health is kept, so only the documents whose exemption moved
            // owe anything: a newly exempt one's link findings go, and a newly
            // judged one's links are judged, each at its own cost.
            let mut discarded = 0u64;
            let mut discard = transaction
                .prepare_cached(WriteStatement::DiscardLinkFindingsAt.sql())
                .map_err(|error| error::sql("preparing an exempt document's discard", error))?;
            for path in &exemption.exempted {
                discarded += discard
                    .execute(params![path.as_str()])
                    .map_err(|error| error::sql("discarding an exempt document's links", error))?
                    as u64;
            }
            let mut judged = health::judge_documents_in_transaction(
                &transaction,
                &self.read_work,
                declared.ambiguity_ignore(),
                &exemption.unexempted,
                fingerprint,
                derive_generation,
            )?;
            judged.discarded += discarded;
            Some(judged)
        } else {
            None
        };
        // Every wrong target type went with the pin, so the links held to one
        // now are judged for it, after the documents whose exemption moved: a
        // link both reach is judged twice and filed once.
        let target_types_judged = if pin.preserve_link_health && holds_target_types {
            let visited = outcome.documents_visited;
            let mut checkpoint = || on_progress(visited);
            Some(health::judge_target_types_in_transaction(
                &transaction,
                &self.read_work,
                declared.ambiguity_ignore(),
                fingerprint,
                derive_generation,
                &mut checkpoint,
            )?)
        } else {
            None
        };

        norn_db::meta::delete_meta(&transaction, ddl::meta::VAULT_SCHEMA_RELOAD_PENDING)?;
        {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("store.commit");
            transaction
                .commit()
                .map_err(|error| error::sql("committing the schema reload derivation", error))?;
        }

        self.counters
            .add(Counter::FindingsWritten, outcome.findings_written);
        for judged in [link_redecided, target_types_judged].into_iter().flatten() {
            self.counters.add(Counter::LinksJudged, judged.links);
            self.counters
                .add(Counter::FindingsDiscarded, judged.discarded);
            self.counters.add(Counter::FindingsWritten, judged.findings);
            self.counters
                .add(Counter::LinkHealthKeysResolved, judged.keys_resolved);
            self.counters
                .add(Counter::LinkHealthCandidatesRead, judged.candidates_read);
            self.counters
                .add(Counter::TargetTypesJudged, judged.target_types);
        }

        Ok(outcome)
    }

    fn refuse_in_db_reload_during_construction(
        &self,
        operation: &'static str,
    ) -> Result<(), StoreError> {
        if self.store.under_construction() || self.store.link_health_deferred {
            return Err(StoreError::Lifecycle {
                operation,
                path: self.store.path().to_path_buf(),
                message: "in-DB schema reload requires a finished store with all indexes built"
                    .into(),
            });
        }
        Ok(())
    }
}

/// Clear only the `document_fields` keys whose typed order or non-carrier
/// folding rule changed between `old` and `new`, returning the cleared row
/// count and the keys that must be refilled under `new`.
fn clear_changed_field_keys(
    transaction: &Connection,
    old: &ContentModel,
    new: &ContentModel,
) -> Result<(u64, Vec<String>, Vec<String>), StoreError> {
    let all_keys: BTreeSet<&str> = old.keys().chain(new.keys()).collect();
    let mut typed_to_clear = Vec::new();
    let mut typed_to_fill = Vec::new();
    let mut folded_to_clear = Vec::new();
    let mut folded_to_fill = Vec::new();

    for key in all_keys {
        let old_typed = old.typed_kind(key);
        let new_typed = new.typed_kind(key);
        if old_typed != new_typed {
            if old_typed.is_some() {
                typed_to_clear.push(key);
            }
            if new_typed.is_some() {
                typed_to_fill.push(key.to_string());
            }
        }
        let old_fold = old.non_carrier_fold_kind(key);
        let new_fold = new.non_carrier_fold_kind(key);
        if old_fold != new_fold {
            if old_fold.is_some() {
                folded_to_clear.push(key);
            }
            if new_fold.is_some() {
                folded_to_fill.push(key.to_string());
            }
        }
    }

    let mut cleared = 0u64;
    if !typed_to_clear.is_empty() {
        let mut stmt = transaction
            .prepare_cached(KEY_TYPED_VALUE_DISCARD_SQL)
            .map_err(|error| error::sql("preparing key typed-value clear", error))?;
        for key in typed_to_clear {
            cleared += stmt
                .execute(params![key])
                .map_err(|error| error::sql("clearing typed field values for a key", error))?
                as u64;
        }
    }
    if !folded_to_clear.is_empty() {
        let mut stmt = transaction
            .prepare_cached(KEY_FOLDED_VALUE_DISCARD_SQL)
            .map_err(|error| error::sql("preparing key folded-value clear", error))?;
        for key in folded_to_clear {
            debug_assert_ne!(key, TAG_CARRIER, "tag carrier folds are schema-independent");
            cleared += stmt
                .execute(params![key])
                .map_err(|error| error::sql("clearing folded field values for a key", error))?
                as u64;
        }
    }

    Ok((cleared, typed_to_fill, folded_to_fill))
}

/// The documents an in-database reload moved across the validation
/// exemption, by path.
#[derive(Debug, Default)]
struct ExemptionMoved {
    /// Documents the new declaration exempts and the old one judged.
    exempted: Vec<DocumentPath>,
    /// Documents the new declaration judges and the old one exempted.
    unexempted: Vec<DocumentPath>,
}

impl ExemptionMoved {
    fn is_empty(&self) -> bool {
        self.exempted.is_empty() && self.unexempted.is_empty()
    }
}

/// Update `documents.validation_exempt` where `declared` exempts a row
/// differently under `order`'s glob fold, and answer which rows moved.
///
/// It reads every document's path once, a page of [`RELOAD_PAGE_SIZE`] at a
/// time, and writes only the rows whose exemption moved: the glob work
/// follows the documents, and every other cost follows the ones that moved.
fn update_validation_exempt(
    transaction: &Connection,
    declared: &ContentModel,
    order: crate::StoredPathOrder,
) -> Result<ExemptionMoved, StoreError> {
    let mut moved = ExemptionMoved::default();
    let mut after_id = 0i64;
    loop {
        let rows: Vec<(i64, String, bool)> = {
            let mut stmt = transaction
                .prepare_cached(WriteStatement::ReloadDocumentExemptPage.sql())
                .map_err(|error| error::sql("preparing reload document exemption page", error))?;
            let mapped = stmt
                .query_map(params![after_id, RELOAD_PAGE_SIZE], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .map_err(|error| error::sql("paging documents for exemption update", error))?;
            mapped
                .collect::<Result<_, _>>()
                .map_err(|error| error::sql("reading document exemption row", error))?
        };
        let Some(&(last, _, _)) = rows.last() else {
            break;
        };
        let mut update = transaction
            .prepare_cached(WriteStatement::ReloadUpdateDocumentExempt.sql())
            .map_err(|error| error::sql("preparing document exemption update", error))?;
        for (id, path, was) in rows.iter() {
            let now = declared.exempts(path, order);
            if now == *was {
                continue;
            }
            update
                .execute(params![now, id])
                .map_err(|error| error::sql("updating document validation_exempt", error))?;
            let path = DocumentPath::new(path).map_err(|_| StoreError::Damaged {
                what: format!("stored document path is invalid: {path:?}"),
            })?;
            if now {
                moved.exempted.push(path);
            } else {
                moved.unexempted.push(path);
            }
        }
        after_id = last;
        if (rows.len() as i64) < RELOAD_PAGE_SIZE {
            break;
        }
    }
    Ok(moved)
}

/// Update `documents.admitting_segments` and `vault_files.admitting_segments`
/// where `declared.ambiguity_ignore()` yields a different value.
fn update_admitting_segments(
    transaction: &Connection,
    declared: &ContentModel,
) -> Result<u64, StoreError> {
    let ignore = declared.ambiguity_ignore();
    let mut updated = 0u64;

    // 1. Live documents (positive integer primary keys).
    let mut after_id = 0i64;
    loop {
        let rows: Vec<(i64, String, u64)> = {
            let mut stmt = transaction
                .prepare_cached(WriteStatement::ReloadDocumentAdmittingPage.sql())
                .map_err(|error| error::sql("preparing reload document admitting page", error))?;
            let mapped = stmt
                .query_map(params![after_id, RELOAD_PAGE_SIZE], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u64>(2)?,
                    ))
                })
                .map_err(|error| error::sql("paging documents for admitting update", error))?;
            let mut batch = Vec::new();
            for item in mapped {
                batch.push(
                    item.map_err(|error| error::sql("reading document admitting row", error))?,
                );
            }
            batch
        };
        if rows.is_empty() {
            break;
        }
        let mut update = transaction
            .prepare_cached(WriteStatement::ReloadUpdateDocumentAdmitting.sql())
            .map_err(|error| error::sql("preparing document admitting update", error))?;
        for &(id, ref path, old_admitting) in &rows {
            let doc_path = DocumentPath::new(path).map_err(|_| StoreError::Damaged {
                what: format!("stored document path is invalid: {path:?}"),
            })?;
            let new_admitting = ignore.admitting_segments(doc_path.as_str()) as u64;
            if new_admitting != old_admitting {
                update
                    .execute(params![new_admitting as i64, id])
                    .map_err(|error| error::sql("updating document admitting_segments", error))?;
                updated += 1;
            }
        }
        after_id = rows.last().expect("non-empty batch").0;
        if (rows.len() as i64) < RELOAD_PAGE_SIZE {
            break;
        }
    }

    // 2. Non-Markdown vault files (negative integer primary keys).
    let mut after_file_id = i64::MIN;
    loop {
        let rows: Vec<(i64, String, u64)> = {
            let mut stmt = transaction
                .prepare_cached(WriteStatement::ReloadVaultFileAdmittingPage.sql())
                .map_err(|error| {
                    error::sql("preparing reload vault_files admitting page", error)
                })?;
            let mapped = stmt
                .query_map(params![after_file_id, RELOAD_PAGE_SIZE], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u64>(2)?,
                    ))
                })
                .map_err(|error| error::sql("paging vault_files for admitting update", error))?;
            let mut batch = Vec::new();
            for item in mapped {
                batch.push(
                    item.map_err(|error| error::sql("reading vault_file admitting row", error))?,
                );
            }
            batch
        };
        if rows.is_empty() {
            break;
        }
        let mut update = transaction
            .prepare_cached(WriteStatement::ReloadUpdateVaultFileAdmitting.sql())
            .map_err(|error| error::sql("preparing vault_file admitting update", error))?;
        for &(id, ref path, old_admitting) in &rows {
            let file_path = DocumentPath::new(path).map_err(|_| StoreError::Damaged {
                what: format!("stored vault_file path is invalid: {path:?}"),
            })?;
            let new_admitting = ignore.admitting_segments(file_path.as_str()) as u64;
            if new_admitting != old_admitting {
                update
                    .execute(params![new_admitting as i64, id])
                    .map_err(|error| error::sql("updating vault_file admitting_segments", error))?;
                updated += 1;
            }
        }
        after_file_id = rows.last().expect("non-empty batch").0;
        if (rows.len() as i64) < RELOAD_PAGE_SIZE {
            break;
        }
    }

    Ok(updated)
}

/// Refill typed and non-carrier folded columns in `document_fields` for keys
/// whose schema declaration changed, streaming documents in bounded pages of
/// `RELOAD_PAGE_SIZE` so working memory stays O(working set).
fn refill_changed_field_keys(
    transaction: &Connection,
    declared: &ContentModel,
    typed_keys: &[String],
    folded_keys: &[String],
) -> Result<u64, StoreError> {
    let mut updated = 0u64;

    for key in typed_keys {
        let Some(order) = declared.typed_order(key) else {
            continue;
        };
        for_each_key_document_page(transaction, key, |doc_ids| {
            let mut update_typed = transaction
                .prepare_cached(WriteStatement::ReloadUpdateFieldTyped.sql())
                .map_err(|error| error::sql("preparing reload typed field update", error))?;

            for chunk in doc_ids.chunks(RELOAD_KEY_RAW_CHUNK) {
                let by_doc = read_chunk_key_raw_values(transaction, key, chunk)?;
                for (doc_id, values) in by_doc {
                    let parsed: Vec<_> = values
                        .into_iter()
                        .map(|(ordinal, raw)| (ordinal, order.read(&raw)))
                        .collect();
                    // Values arrive in ascending `ordinal` order from the PK
                    // seek, so `min()` breaks ties on the earliest ordinal,
                    // matching `FieldRows::derive`.
                    let least_index = parsed
                        .iter()
                        .enumerate()
                        .filter_map(|(index, (_, value))| {
                            value.as_ref().map(|(typed, _)| (typed.as_str(), index))
                        })
                        .min()
                        .map(|(_, index)| index);
                    for (index, (ordinal, value)) in parsed.into_iter().enumerate() {
                        let Some((typed, offset)) = value else {
                            continue;
                        };
                        let least_typed = i64::from(least_index == Some(index));
                        let offset_stated = offset.map(|spelling| match spelling {
                            OffsetSpelling::Stated => 1i64,
                            OffsetSpelling::Unstated => 0i64,
                        });
                        update_typed
                            .execute(params![
                                typed,
                                least_typed,
                                offset_stated,
                                doc_id,
                                key,
                                i64::from(ordinal),
                            ])
                            .map_err(|error| error::sql("updating typed field value", error))?;
                        updated += 1;
                    }
                }
            }
            Ok(())
        })?;
    }

    for key in folded_keys {
        debug_assert_ne!(key, TAG_CARRIER, "tag carrier folds are schema-independent");
        for_each_key_document_page(transaction, key, |doc_ids| {
            let mut update_folded = transaction
                .prepare_cached(WriteStatement::ReloadUpdateFieldFolded.sql())
                .map_err(|error| error::sql("preparing reload folded field update", error))?;

            for chunk in doc_ids.chunks(RELOAD_KEY_RAW_CHUNK) {
                let by_doc = read_chunk_key_raw_values(transaction, key, chunk)?;
                for (doc_id, values) in by_doc {
                    for (ordinal, raw) in values {
                        if let Some(folded) = declared.fold(key, &raw) {
                            update_folded
                                .execute(params![folded, doc_id, key, i64::from(ordinal)])
                                .map_err(|error| {
                                    error::sql("updating folded field value", error)
                                })?;
                            updated += 1;
                        }
                    }
                }
            }
            Ok(())
        })?;
    }

    Ok(updated)
}

/// Stream document ids carrying `key` in value-bearing containers (`scalar` and
/// `sequence`) in bounded pages of `RELOAD_PAGE_SIZE`.
fn for_each_key_document_page(
    transaction: &Connection,
    key: &str,
    mut on_page: impl FnMut(&[i64]) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    for container in [FieldContainer::Scalar, FieldContainer::Sequence] {
        let mut after_path = String::new();
        loop {
            let (doc_ids, next_path): (Vec<i64>, Option<String>) = {
                let mut stmt = transaction
                    .prepare_cached(RELOAD_KEY_CONTAINER_PAGE_SQL)
                    .map_err(|error| error::sql("preparing reload key presence page", error))?;
                let rows = stmt
                    .query_map(
                        params![
                            key,
                            container.as_str(),
                            after_path.as_str(),
                            after_path.as_str(),
                            RELOAD_PAGE_SIZE
                        ],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                    )
                    .map_err(|error| error::sql("paging documents for field key refill", error))?;
                let mut ids = Vec::new();
                let mut last_path = None;
                for item in rows {
                    let (doc_id, path) =
                        item.map_err(|error| error::sql("reading field presence row", error))?;
                    ids.push(doc_id);
                    last_path = Some(path);
                }
                (ids, last_path)
            };
            if doc_ids.is_empty() {
                break;
            }
            let full_page = (doc_ids.len() as i64) >= RELOAD_PAGE_SIZE;
            on_page(&doc_ids)?;
            if !full_page {
                break;
            }
            after_path = next_path.expect("non-empty page carries a last path");
        }
    }
    Ok(())
}

fn read_chunk_key_raw_values(
    transaction: &Connection,
    key: &str,
    doc_ids: &[i64],
) -> Result<BTreeMap<i64, Vec<(u32, String)>>, StoreError> {
    if doc_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let sql = reload_key_raw_values_sql(doc_ids.len());
    let mut stmt = transaction
        .prepare_cached(&sql)
        .map_err(|error| error::sql("preparing batched reload raw field values read", error))?;
    let mut bound = Vec::with_capacity(doc_ids.len() + 1);
    bound.push(Value::Text(key.to_string()));
    bound.extend(doc_ids.iter().copied().map(Value::Integer));
    let rows = stmt
        .query_map(params_from_iter(bound), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|error| error::sql("reading batched document raw field values", error))?;
    let mut by_doc: BTreeMap<i64, Vec<(u32, String)>> = BTreeMap::new();
    for item in rows {
        let (doc_id, ordinal, raw) =
            item.map_err(|error| error::sql("decoding batched document raw field value", error))?;
        if let Some(raw) = raw {
            by_doc.entry(doc_id).or_default().push((ordinal, raw));
        }
    }
    for values in by_doc.values_mut() {
        if values.len() > 1 {
            values.sort_unstable_by_key(|(ordinal, _)| *ordinal);
        }
    }
    Ok(by_doc)
}

fn read_reload_document_page(
    transaction: &Connection,
    after_id: i64,
    read_frontmatter: bool,
) -> Result<Vec<ReloadDocument>, StoreError> {
    let mut page = Vec::new();
    if read_frontmatter {
        let mut stmt = transaction
            .prepare_cached(WriteStatement::ReloadDocumentPage.sql())
            .map_err(|error| error::sql("preparing reload document page", error))?;
        let rows = stmt
            .query_map(params![after_id, RELOAD_PAGE_SIZE], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, u32>(4)?,
                ))
            })
            .map_err(|error| error::sql("paging documents for schema reload", error))?;
        for item in rows {
            let (id, path, readable, frontmatter, frontmatter_diagnostic_count) =
                item.map_err(|error| error::sql("reading reload document row", error))?;
            let doc_path = DocumentPath::new(&path).map_err(|_| StoreError::Damaged {
                what: format!("stored document path is invalid: {path:?}"),
            })?;
            page.push(ReloadDocument {
                id,
                path: doc_path,
                readable,
                frontmatter,
                frontmatter_diagnostic_count,
                tags: Vec::new(),
            });
        }
    } else {
        let mut stmt = transaction
            .prepare_cached(WriteStatement::ReloadDocumentPageTagOnly.sql())
            .map_err(|error| error::sql("preparing tag-only reload document page", error))?;
        let rows = stmt
            .query_map(params![after_id, RELOAD_PAGE_SIZE], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })
            .map_err(|error| error::sql("paging documents for tag-only schema reload", error))?;
        for item in rows {
            let (id, path, readable) =
                item.map_err(|error| error::sql("reading tag-only reload document row", error))?;
            let doc_path = DocumentPath::new(&path).map_err(|_| StoreError::Damaged {
                what: format!("stored document path is invalid: {path:?}"),
            })?;
            page.push(ReloadDocument {
                id,
                path: doc_path,
                readable,
                frontmatter: None,
                frontmatter_diagnostic_count: 0,
                tags: Vec::new(),
            });
        }
    }
    Ok(page)
}

fn attach_tags_for_page(
    transaction: &Connection,
    first_id: i64,
    last_id: i64,
    page: &mut [ReloadDocument],
) -> Result<(), StoreError> {
    let mut stmt = transaction
        .prepare_cached(WriteStatement::ReloadDocumentTagsRange.sql())
        .map_err(|error| error::sql("preparing reload tags range read", error))?;
    let rows = stmt
        .query_map(params![first_id, last_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| error::sql("reading document tags for schema reload", error))?;
    let mut doc_index = 0usize;
    for item in rows {
        let (doc_id, name, source_str) =
            item.map_err(|error| error::sql("decoding reload tag row", error))?;
        let source = TagSource::from_str(&source_str).ok_or_else(|| StoreError::Damaged {
            what: format!("unrecognized tag source in document_tags: {source_str:?}"),
        })?;
        while doc_index < page.len() && page[doc_index].id < doc_id {
            doc_index += 1;
        }
        if doc_index < page.len() && page[doc_index].id == doc_id {
            page[doc_index].tags.push((name, source));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{DerivationVersion, DocumentFacts, StoredPathOrder};
    use crate::fields::{FieldDeclaration, FieldRow, LinkKey, TypedOrder};
    use crate::increment::{Change, DerivedFinding, IncrementProvenance};
    use crate::json::FrontmatterValue;
    use crate::store::Store;
    use norn_wire::{FindingKind, Severity};

    fn number_order() -> TypedOrder {
        TypedOrder::new(|raw| {
            let n: i64 = raw.parse().ok()?;
            Some(format!("{:020}", n + 1_000_000_000))
        })
    }

    fn date_order() -> TypedOrder {
        TypedOrder::dated(|raw| {
            if let Some(stem) = raw.strip_suffix('Z') {
                Some((stem.to_string(), OffsetSpelling::Stated))
            } else if raw.starts_with("2026-") {
                Some((raw.to_string(), OffsetSpelling::Unstated))
            } else {
                None
            }
        })
    }

    fn simple_link_key() -> LinkKey {
        LinkKey::new(|raw| {
            raw.strip_prefix("[[")
                .and_then(|s| s.strip_suffix("]]"))
                .map(|inner| inner.split('|').next().unwrap_or(inner).to_lowercase())
        })
    }

    fn open_store(label: &str) -> (norn_testkit::scratch::Scratch, Store) {
        let scratch = norn_testkit::scratch::Scratch::new(label);
        let mut store = Store::open(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .expect("open store");
        store.finish_construction().expect("finish construction");
        (scratch, store)
    }

    #[test]
    fn reload_apis_refuse_construction_and_mismatched_new_model_and_handle_noop_repins() {
        // A freshly created store is still under construction until
        // `finish_construction`, so in-DB reload must refuse it.
        let scratch = norn_testkit::scratch::Scratch::new("reload-guards");
        let mut building = Store::open(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .expect("open fresh store");

        let model = ContentModel::under("fp-1");
        let plan = SchemaReloadPlan {
            bytes: b"v1",
            fingerprint: "fp-1",
            old_model: None,
            new_model: &model,
        };
        assert!(matches!(
            building.begin_request().pin_vault_schema_for_reload(&plan),
            Err(StoreError::Lifecycle { .. })
        ));

        // Finished store: mismatched new_model is refused.
        let (_scratch2, mut store) = open_store("reload-guards-finished");
        let wrong_model = ContentModel::under("other-fp");
        let bad_plan = SchemaReloadPlan {
            bytes: b"v1",
            fingerprint: "fp-1",
            old_model: None,
            new_model: &wrong_model,
        };
        assert!(matches!(
            store.begin_request().pin_vault_schema_for_reload(&bad_plan),
            Err(StoreError::UnpinnedDeclaration { .. })
        ));

        // First pin repins; after applying it, an identical second pin is a
        // no-op and apply_schema_reload skips evaluation without duplicating
        // findings.
        let pin1 = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan)
            .unwrap();
        assert!(pin1.pin.repinned);
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model,
                &pin1,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();

        let pin2 = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan)
            .unwrap();
        assert!(!pin2.pin.repinned);
        let mut called = 0usize;
        let outcome = store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model,
                &pin2,
                true,
                true,
                |_| {
                    called += 1;
                    Ok(ReloadJudgment::default())
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(called, 0);
        assert_eq!(outcome, SchemaReloadOutcome::default());
    }

    #[test]
    fn retry_same_schema_resumes_unjudged_derivation_and_rejects_stale_tokens() {
        let (_scratch, mut store) = open_store("reload-retry-and-stale-token");
        let model0 = ContentModel::under("fp-0");
        store
            .begin_request()
            .pin_vault_schema(b"v0", "fp-0")
            .unwrap();
        let doc_path = DocumentPath::new("note.md").unwrap();
        let fm = FrontmatterValue::Map(vec![("n".into(), FrontmatterValue::Int(42))]);
        let facts = DocumentFacts::new(doc_path.clone(), "hash-1", "body", 4)
            .with_frontmatter(Some(fm), &model0);
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(facts)],
                &[],
                &model0,
            )
            .unwrap();

        // Pin `model1` (typed `n`) and simulate `apply_schema_reload` failing
        // before commit (document remains at generation < pin1.generation).
        let model1 = ContentModel::under("fp-1")
            .declare_field("n", FieldDeclaration::number(number_order()));
        let plan1 = SchemaReloadPlan {
            bytes: b"v1",
            fingerprint: "fp-1",
            old_model: Some(&model0),
            new_model: &model1,
        };
        let pin1 = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan1)
            .unwrap();
        assert!(pin1.pin.repinned);

        // Retrying the same schema while documents are still unjudged must
        // resume derivation (repinned = true) and invalidate `pin1`.
        let retry_pin = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan1)
            .unwrap();
        assert!(retry_pin.pin.repinned);
        assert!(retry_pin.pin.generation > pin1.pin.generation);

        // Stale token (`pin1`) must be rejected by `apply_schema_reload`.
        let stale = store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model1,
                &pin1,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            );
        assert!(matches!(
            stale,
            Err(SchemaReloadError::Store(StoreError::Lifecycle { .. }))
        ));

        // Applying the retry token finishes derivation and refills `n`'s typed value.
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model1,
                &retry_pin,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();
        let fields = store
            .begin_request()
            .stored_facts(&doc_path)
            .unwrap()
            .unwrap()
            .fields;
        assert!(fields.rows().iter().any(|row| {
            matches!(
                row,
                FieldRow::Value {
                    key,
                    typed: Some(_),
                    least_typed: true,
                    ..
                } if key == "n"
            )
        }));

        // Now that all documents are judged past the pin, a repeat pin is a no-op
        // and replaying the committed `retry_pin` token is also a zero-work no-op.
        let gen_before_replay = store
            .begin_request()
            .stored_document(&doc_path)
            .unwrap()
            .unwrap()
            .generation;
        let mut replay_calls = 0usize;
        let replay_outcome = store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model1,
                &retry_pin,
                true,
                true,
                |_| {
                    replay_calls += 1;
                    Ok(ReloadJudgment::default())
                },
                |_| {},
            )
            .unwrap();
        assert_eq!(replay_calls, 0);
        assert_eq!(replay_outcome, SchemaReloadOutcome::default());
        assert_eq!(
            store
                .begin_request()
                .stored_document(&doc_path)
                .unwrap()
                .unwrap()
                .generation,
            gen_before_replay,
            "replaying a committed reload token must not bump document generations"
        );

        let noop_pin = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan1)
            .unwrap();
        assert!(!noop_pin.pin.repinned);
    }

    #[test]
    fn vault_file_only_store_resumes_interrupted_same_schema_reload() {
        let (_scratch, mut store) = open_store("reload-vault-file-only-retry");
        let model0 = ContentModel::under("fp-0");
        store
            .begin_request()
            .pin_vault_schema(b"v0", "fp-0")
            .unwrap();
        let asset = DocumentPath::new("archive/asset.png").unwrap();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::FileBirth {
                    path: asset.clone(),
                }],
                &[],
                &model0,
            )
            .unwrap();

        let model1 = ContentModel::under("fp-1")
            .declare_ambiguity_ignore(norn_wire::Pattern::parse("archive/**").unwrap());
        let plan1 = SchemaReloadPlan {
            bytes: b"v1",
            fingerprint: "fp-1",
            old_model: Some(&model0),
            new_model: &model1,
        };
        // Pin without applying (simulating an interrupted reload on a
        // vault containing only non-Markdown files).
        let pin1 = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan1)
            .unwrap();
        assert!(pin1.pin.repinned);

        // Retrying the same schema must detect pending work even with zero
        // documents and update `admitting_segments` + `generation` on `vault_files`.
        let retry = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan1)
            .unwrap();
        assert!(retry.pin.repinned);
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model1,
                &retry,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();

        let (admitting, file_gen): (i64, i64) = store
            .connection()
            .query_row(
                "SELECT admitting_segments, generation FROM vault_files WHERE path = ?1",
                params![asset.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(admitting, 2);
        assert!(file_gen > retry.pin.generation);

        // Subsequent repeat pin is now a clean no-op.
        let done = store
            .begin_request()
            .pin_vault_schema_for_reload(&plan1)
            .unwrap();
        assert!(!done.pin.repinned);
    }

    #[test]
    fn unpinned_store_preserves_structural_findings_and_bumps_vault_file_generations() {
        let (_scratch, mut store) = open_store("reload-unpinned-preserve");
        let bad_path = DocumentPath::new("bad.md").unwrap();
        let locked_dir = DocumentPath::new("locked").unwrap();
        let asset_path = DocumentPath::new("asset.png").unwrap();

        let quarantine = DerivedFinding {
            facts: FindingFacts {
                kind: FindingKind::BodyBytesNotUtf8,
                severity: Severity::Error,
                message: "not utf8".into(),
                path: bad_path.clone(),
                class_keys: BTreeSet::new(),
                path_keys: BTreeSet::new(),
                target: None,
                span: None,
                ordinal: None,
                candidates: Vec::new(),
                candidates_total: 0,
                detail: None,
                rules: BTreeSet::new(),
                value: None,
                target_type: None,
            },
            replaces: None,
            bytes_hash: Some("hash-bad".into()),
        };
        let dir_mark = DerivedFinding {
            facts: FindingFacts {
                kind: FindingKind::UnreadableDirectory,
                severity: Severity::Error,
                message: "denied".into(),
                path: locked_dir.clone(),
                class_keys: BTreeSet::new(),
                path_keys: BTreeSet::new(),
                target: None,
                span: None,
                ordinal: None,
                candidates: Vec::new(),
                candidates_total: 0,
                detail: None,
                rules: BTreeSet::new(),
                value: None,
                target_type: None,
            },
            replaces: None,
            bytes_hash: None,
        };
        let none = ContentModel::none();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::FileBirth {
                    path: asset_path.clone(),
                }],
                &[quarantine, dir_mark],
                &none,
            )
            .unwrap();

        let model1 = ContentModel::under("fp-1");
        let pin1 = store
            .begin_request()
            .pin_vault_schema_for_reload(&SchemaReloadPlan {
                bytes: b"v1",
                fingerprint: "fp-1",
                old_model: None,
                new_model: &model1,
            })
            .unwrap();
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model1,
                &pin1,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();
        store.verify_integrity().unwrap();

        // Both structural findings and the content quarantine survive under `fp-1`.
        assert_eq!(
            store
                .begin_request()
                .content_quarantine_hash(&bad_path)
                .unwrap()
                .as_deref(),
            Some("hash-bad")
        );
        let bad_findings = store.begin_request().stored_findings(&bad_path).unwrap();
        assert_eq!(bad_findings.len(), 1);
        assert_eq!(bad_findings[0].vault_schema_fingerprint, "fp-1");
        let dir_findings = store.begin_request().stored_findings(&locked_dir).unwrap();
        assert_eq!(dir_findings.len(), 1);
        assert_eq!(dir_findings[0].vault_schema_fingerprint, "fp-1");

        // Reload again with unchanged ambiguity_ignore and verify vault_files.generation > pin2.
        let model2 = ContentModel::under("fp-2");
        let pin2 = store
            .begin_request()
            .pin_vault_schema_for_reload(&SchemaReloadPlan {
                bytes: b"v2",
                fingerprint: "fp-2",
                old_model: Some(&model1),
                new_model: &model2,
            })
            .unwrap();
        assert!(pin2.preserve_link_health);
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model2,
                &pin2,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();
        let file_gen: i64 = store
            .connection()
            .query_row(
                "SELECT generation FROM vault_files WHERE path = ?1",
                params![asset_path.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            file_gen > pin2.pin.generation,
            "vault_files.generation ({file_gen}) must exceed pin generation ({})",
            pin2.pin.generation
        );
    }

    #[test]
    fn field_refill_handles_carrier_typing_least_typed_ties_offsets_and_mismatched_old_model() {
        let (_scratch, mut store) = open_store("reload-field-refill");
        let model0 = ContentModel::under("fp-0");
        store
            .begin_request()
            .pin_vault_schema(b"v0", "fp-0")
            .unwrap();

        let doc_path = DocumentPath::new("note.md").unwrap();
        let fm = FrontmatterValue::Map(vec![
            (
                "tags".into(),
                FrontmatterValue::Sequence(vec![
                    FrontmatterValue::String("#Alpha".into()),
                    FrontmatterValue::Int(20),
                    FrontmatterValue::Int(5),
                    FrontmatterValue::Int(5),
                ]),
            ),
            (
                "when".into(),
                FrontmatterValue::Sequence(vec![
                    FrontmatterValue::String("2026-01-02T09:00:00Z".into()),
                    FrontmatterValue::String("2026-01-02T08:00:00".into()),
                ]),
            ),
            (
                "rel".into(),
                FrontmatterValue::String("[[Target|Alias]]".into()),
            ),
        ]);
        let facts = DocumentFacts::new(doc_path.clone(), "hash-1", "body", 4)
            .with_frontmatter(Some(fm), &model0);

        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(facts)],
                &[],
                &model0,
            )
            .unwrap();

        // Reload declaring `tags` as number (carrier fold must stay intact!),
        // `when` as date (with both offset spellings), and `rel` as link,
        // passing a mismatched old_model to exercise the full clear/refill fallback.
        let stale_old = ContentModel::under("stale-fp");
        let model1 = ContentModel::under("fp-1")
            .declare_field("tags", FieldDeclaration::number(number_order()))
            .declare_field("when", FieldDeclaration::date(date_order()))
            .declare_field("rel", FieldDeclaration::link(simple_link_key()));
        let pin1 = store
            .begin_request()
            .pin_vault_schema_for_reload(&SchemaReloadPlan {
                bytes: b"v1",
                fingerprint: "fp-1",
                old_model: Some(&stale_old),
                new_model: &model1,
            })
            .unwrap();
        assert!(!pin1.preserve_link_health);
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model1,
                &pin1,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();
        store.verify_integrity().unwrap();

        let stored_fields = store
            .begin_request()
            .stored_facts(&doc_path)
            .unwrap()
            .unwrap()
            .fields;
        // Check `tags`: carrier `folded` preserved on all 4 rows, `least_typed`
        // breaks the 5 vs 5 tie on the earliest ordinal (ordinal 3, not 4).
        let tag_values: Vec<_> = stored_fields
            .rows()
            .iter()
            .filter_map(|row| match row {
                FieldRow::Value {
                    key,
                    ordinal,
                    typed,
                    folded,
                    least_typed,
                    ..
                } if key == "tags" => {
                    Some((*ordinal, typed.is_some(), folded.clone(), *least_typed))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            tag_values,
            vec![
                (1, false, Some("alpha".into()), false),
                (2, true, Some("20".into()), false),
                (3, true, Some("5".into()), true),
                (4, true, Some("5".into()), false),
            ]
        );

        // Check `when`: Stated vs Unstated offsets and least_typed on 08:00.
        let when_values: Vec<_> = stored_fields
            .rows()
            .iter()
            .filter_map(|row| match row {
                FieldRow::Value {
                    key,
                    ordinal,
                    offset,
                    least_typed,
                    ..
                } if key == "when" => Some((*ordinal, *offset, *least_typed)),
                _ => None,
            })
            .collect();
        assert_eq!(
            when_values,
            vec![
                (1, Some(OffsetSpelling::Stated), false),
                (2, Some(OffsetSpelling::Unstated), true),
            ]
        );

        // Check `rel`: folded to `"target"`.
        let rel_folded: Vec<_> = stored_fields
            .rows()
            .iter()
            .filter_map(|row| match row {
                FieldRow::Value { key, folded, .. } if key == "rel" => Some(folded.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(rel_folded, vec![Some("target".into())]);

        // Reload again changing `tags` to link & removing `when`/`rel` while
        // keeping `ambiguity_ignore` equal: carrier `tags` fold stays `alpha`
        // (not cleared/rewritten as link), `when` typed clears, `rel` fold clears.
        let model2 = ContentModel::under("fp-2")
            .declare_field("tags", FieldDeclaration::link(simple_link_key()));
        let pin2 = store
            .begin_request()
            .pin_vault_schema_for_reload(&SchemaReloadPlan {
                bytes: b"v2",
                fingerprint: "fp-2",
                old_model: Some(&model1),
                new_model: &model2,
            })
            .unwrap();
        assert!(pin2.preserve_link_health);
        store
            .begin_request()
            .apply_schema_reload::<std::convert::Infallible>(
                &model2,
                &pin2,
                false,
                false,
                |_| Ok(ReloadJudgment::default()),
                |_| {},
            )
            .unwrap();
        store.verify_integrity().unwrap();

        let stored_fields = store
            .begin_request()
            .stored_facts(&doc_path)
            .unwrap()
            .unwrap()
            .fields;
        for row in stored_fields.rows() {
            if let FieldRow::Value {
                key,
                typed,
                offset,
                least_typed,
                folded,
                ..
            } = row
            {
                assert_eq!(*typed, None, "key {key} should have cleared typed");
                assert_eq!(*offset, None, "key {key} should have cleared offset");
                assert!(!*least_typed, "key {key} should have cleared least_typed");
                if key == "tags" {
                    assert!(folded.is_some(), "carrier tags fold must stay intact");
                } else {
                    assert_eq!(*folded, None, "non-carrier {key} fold should be cleared");
                }
            }
        }
    }
}
