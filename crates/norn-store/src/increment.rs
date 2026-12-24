//! The write-through increment's machinery: the statements one changeset runs,
//! and the tally it reports.
//!
//! The contract — atomicity, the one generation, the ordering rule, the findings
//! maintenance folded in, the rung-2 recovery story and what a streamed
//! changeset costs — is stated at [`crate::Request::apply_increment`], which is
//! where a caller meets it. This module is how it is carried out.

use std::collections::BTreeSet;

use norn_db::rusqlite::{
    CachedStatement, Connection, OptionalExtension, Transaction, params, params_from_iter,
};
use norn_wire::{FindingKind, fold_tag};

use crate::counters::{Counter, DerivationCounters};
use crate::ddl;
use crate::error::{self, StoreError};
use crate::facts::{
    DocumentFacts, FindingFacts, Invalidation, LinkAnchor, Provenance, StoredPathOrder,
};
use crate::fields::{ContentModel, FieldRow, OffsetSpelling};
use crate::hash;
use crate::health::{self, Redecided};
use crate::json;
use crate::link::{address_kind, link_keys};
use crate::path::{ClassKey, DirectoryPrefix, DocumentPath, PathKey, SuffixKey};
use crate::request::{self, DiscardScope, ReadWork};
use crate::store::Store;
use crate::write_path::WriteStatement;

/// One entry in a changeset.
///
/// A path contributes derived facts or names alone, is gone, or is a place
/// emptied of findings that never held a row.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // An upsert is the common entry: boxing it would allocate once per document to shrink the rarer death.
pub enum Change {
    /// A regular vault file admitted by the walk and path grammar. Only its
    /// name is stored; no bytes, hash, fact rows or tombstone belong to it.
    FileBirth { path: DocumentPath },
    /// A provisional document name, admitted only during construction step 1.
    Named { path: DocumentPath },
    /// A document whose bytes cannot be read. Its names stand and every
    /// content-derived fact is cleared in this transaction.
    Unreadable { path: DocumentPath },
    /// Keep descendant names and keys while clearing every fact derived from bytes.
    /// The range follows the store's filesystem path order, preserving readable
    /// case-twin siblings on roots that tell case apart.
    BeneathUnlistable { prefix: DirectoryPrefix },
    /// A vault file no longer admitted at this path. Its class and path keys
    /// re-judge the same link neighborhood a document death reaches.
    FileDeath { path: DocumentPath },
    /// A document as it now stands.
    ///
    /// It replaces the document's row and every parse fact derived from that
    /// path — its links, headings, block ids and tags — and the full-text index
    /// the triggers carry over the body. The row keeps its identity: it is
    /// updated rather than replaced.
    ///
    /// **Written over a readable row it matches, it is an in-place rewrite.**
    /// Where the row it replaces is a readable document — neither names alone
    /// nor provisional — at the same path byte for byte, with the suffix and
    /// path keys and the admitting count this write gives it, the names at
    /// the path stay. The entry then reads the replaced document's heading
    /// readings, heading slugs and block ids before it discards them, and
    /// where they equal the ones it writes, and its `type` stands, it moves
    /// nothing a link in another document reads: the changeset re-decides only
    /// the links it holds ([`IncrementOutcome::affected_classes`]). Where some
    /// differ, it re-decides beside them only the anchored links that could
    /// name the document and name a value that entered or left it, and where
    /// its `type` moved, only the links that could name it and that the rules
    /// hold to a target type. Every other upsert
    /// moves the names at its path.
    ///
    /// **It clears the path's tombstone.** A path being derived is a path that
    /// is alive, so the death it may have outlived goes with the write, and
    /// the two pillars stay disjoint over stored paths: one holds a document
    /// row, or a tombstone, or neither — never both. The clear is
    /// trigger-carried, like the full-text index: `tombstones_clear_on_derive`
    /// fires on the document insert, so every writer of `documents` upholds it
    /// — see the `ddl::tombstones` statements. Within one changeset the order of
    /// entries carries this: a death then a rewrite of one path ends live with
    /// no tombstone, and a rewrite then a death ends dead with one.
    Upsert(DocumentFacts),
    /// A path's death, recorded with how it was learned.
    ///
    /// The document row goes, the cascade takes every fact row derived from it,
    /// and a tombstone records the path, the hash it was last derived at, and
    /// where the news came from — so there is no instant at which a document is
    /// gone and nothing says why.
    ///
    /// The hash is not supplied: it is the one the store last derived the path
    /// at, read out of the row this entry removes. **A path that dies twice
    /// keeps the hash already recorded** — that hash is what move-following
    /// matches a live holder by, and a death learned from an absent file has
    /// nothing better to put in its place. A re-death is the only entry that
    /// reaches a standing tombstone, and it never carries a hash: a tombstone
    /// standing means no document row stands (an insert clears it), so the
    /// delete this entry runs finds nothing to hash. The write's
    /// replace-with-newer arm is therefore vacuous, kept as a defensive
    /// contract. The death prune also removes standing tombstones,
    /// in a transaction of its own, never between two entries of a changeset.
    ///
    /// A death is news about a row, so every producer — a watcher removal, a
    /// heal's prune, a plan's delete, a quarantine — enters one only for a
    /// path it found a stored document row at. This entry does not check, and
    /// given a path no row stands at it records a tombstone without a hash. No
    /// producer does that, because a tombstone there would state the removal of
    /// a document the vault never held. A place no row ever stood
    /// at, whose bytes never decoded, is left by [`Change::Vacated`], which
    /// ends its quarantine. A row whose bytes stop decoding does die, as a
    /// [`Provenance::Quarantine`].
    Death {
        path: DocumentPath,
        provenance: Provenance,
    },
    /// A place that held no document row and is left empty: the quarantine
    /// finding its undecodable bytes left goes, in this transaction, and nothing
    /// else is written.
    ///
    /// **It is not a death.** A death tombstones a path a document row stood
    /// at. A place whose bytes never decoded is one the heal deliberately never
    /// tombstones, so a build from zero over the emptied tree holds no tombstone
    /// there, and a death would leave a state that build does not produce. What
    /// the place holds is a quarantine finding — its bytes are not a document —
    /// and when an act empties the place that finding is about nothing. Ending
    /// it in the act's own transaction is what keeps a read seeing the whole
    /// state before the act or the whole state after it, and what
    /// makes the store equal a build from zero over the emptied tree.
    ///
    /// **It takes the content findings only**
    /// ([`FindingKind::BodyBytesNotUtf8`]), which are the findings the emptied
    /// file's own bytes produced. A place-scoped finding about the path's
    /// spelling stands at a subject that can be the rendering of a different,
    /// unstorable file, which this act did not empty, so it stays.
    ///
    /// **The place must hold no row.** A row at the path is refused
    /// ([`crate::StoreError::VacatedPlaceHoldsRow`]), including one an earlier
    /// entry of the same changeset wrote, because ending the findings about a
    /// document that stands would leave a state no build from zero holds. A
    /// vacated place takes no class or path key for the link-health
    /// re-decision, since no row changes and nothing a link resolves to moves,
    /// and it takes a generation like any other nonempty changeset.
    Vacated { path: DocumentPath },
}

/// One finding a changeset's own act derived, recorded in the changeset's
/// transaction.
///
/// **A finding and the rows it is about land together or not at all.** The act
/// that derives a document concludes both — the facts, and what is wrong with
/// them — and a finding recorded in a second transaction is one a process
/// killed between the two loses with nothing at rest saying it was ever
/// concluded. Handing them over together is what makes the pair one act.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DerivedFinding<'a> {
    /// The finding itself.
    pub facts: FindingFacts,
    /// What recording this finding replaces at its subject, discarded
    /// immediately before it is written, and `None` where it replaces nothing.
    ///
    /// The changeset's own subject discard already ends every finding standing
    /// at a path it writes a row to, so a finding about a path the changeset
    /// names needs none. What names a scope here is a producer filing at a
    /// subject the changeset does not name — a place holding no derivable
    /// document — where discard-then-record has no other door.
    ///
    /// A scope reaching a finding only the store files —
    /// [`DiscardScope::EveryKind`], or a list naming a kind it judges — is
    /// refused ([`crate::StoreError::StoreJudged`]) before the changeset takes
    /// its lock, as [`crate::Request::discard_findings_about`] refuses it.
    pub replaces: Option<DiscardScope<'a>>,
    /// The content hash of the bytes a content finding was judged over, and
    /// `None` for every other finding and for one filed without its bytes.
    ///
    /// It is recorded beside the finding where no document row stands at the
    /// place, so a later reading of the same bytes there knows the place
    /// unchanged
    /// ([`crate::Request::content_quarantine_hash`]), and it ends with the finding.
    /// A hash on any other kind is refused
    /// ([`crate::StoreError::NotAContentFinding`]): nothing would end it.
    pub bytes_hash: Option<String>,
}

/// Where a changeset's post-state came from.
///
/// **This is the changeset's mark, and it is a different concept from
/// [`Provenance`], which is one tombstone's.** A tombstone's provenance says how
/// a single death was learned — a heal prune, a watcher removal, an applied
/// plan. This says how the whole changeset's facts were arrived at, and a
/// changeset carrying deaths carries both.
///
/// **The mark changes no statement the increment runs, and that is the contract
/// rather than an omission.** The store composes supplied facts under either
/// mark and re-derives nothing under either. What the mark changes is what a
/// counter reading is held to: see [`crate::DerivationCounters`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncrementProvenance {
    /// The host read the documents from disk and derived these facts from the
    /// bytes it read. This is the heal and watcher path.
    Derived,
    /// An applier composed the post-state and the store writes it. Nothing here
    /// recomputes any part of what was composed, which is what the write-through
    /// contract means by the worker having already done the work.
    Composed,
}

/// What applying a changeset did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncrementOutcome {
    /// The generation every row the changeset wrote is stamped with, or `None`
    /// for an empty changeset — which writes nothing and takes none.
    pub generation: Option<i64>,
    /// Documents written, counting a path named twice once per entry.
    pub documents_upserted: u64,
    /// Document rows removed. A death for a path nothing had derived removes
    /// none of them and still records a tombstone, so this is not the number of
    /// deaths.
    ///
    /// This and [`IncrementOutcome::documents_upserted`] are per-entry tallies of
    /// what the statements did, never the net change in the table: a changeset
    /// that writes a path and then kills it reports one of each, and `documents`
    /// ends one row shorter than subtracting the two would suggest.
    pub documents_deleted: u64,
    /// Deaths recorded, which is one per [`Change::Death`] entry — never the
    /// net change in the table: a changeset that records a death and then
    /// derives the same path counts the death here and leaves no tombstone,
    /// because the document insert's trigger clears it.
    pub tombstones_recorded: u64,
    /// Every ambiguity class of a path whose names the changeset moved,
    /// normalized by the comparison key, which is the space every finding in
    /// the store is filed in. This is the resolution axis of the findings
    /// maintenance this changeset implies: the classes whose standing
    /// findings the store discarded and whose suffix-addressed links it
    /// re-decided the link health of, with every link one of those findings
    /// was about.
    ///
    /// **Every entry names its class but an in-place rewrite that moves no
    /// anchor value**: a readable document written over a
    /// readable row it matches in its path, kind, keys and admitting count,
    /// holding the same heading readings, heading slugs and block ids. No
    /// link another document holds reads anything such a rewrite moved, so
    /// the class's standing findings are the ones a re-decision would file
    /// again. A rewrite that moves an anchor value or the document's `type`
    /// names no class either: no name moved, and the store re-decided the
    /// anchored links that could name its document and name a moved value,
    /// which the anchored-link index reaches by key and value, and the links
    /// held to a target type that could name it, which `link_target_types`
    /// reaches by key.
    ///
    /// The subject axis carries no field beside it: the paths whose findings
    /// went are the changeset's own entries, which the caller processed one by
    /// one to build it, an in-place rewrite included.
    pub affected_classes: BTreeSet<ClassKey>,
    /// Every path whose names the changeset moved, as the path key it is,
    /// spelled in the same key space as
    /// [`IncrementOutcome::affected_classes`]: each path the changeset writes
    /// or kills, a rename's old path included, since a rename is a death of
    /// the old path beside a write of the new, and an in-place rewrite that
    /// moves no anchor value excepted, as there. This is the path axis of the
    /// findings maintenance this changeset implies — a finding keyed by the
    /// exact path a path-addressed link spells is reached here and by no
    /// class, and the store re-decided the link health of the path-addressed
    /// links spelling each.
    pub affected_paths: BTreeSet<PathKey>,
    /// The findings the changeset discarded on every axis — those recorded
    /// about a changed path, those in [`IncrementOutcome::affected_classes`],
    /// and those keyed by a path in [`IncrementOutcome::affected_paths`]. A
    /// finding more than one reaches is counted once, because the first
    /// discard is what removed it.
    pub invalidated: Invalidation,
}

/// Apply one changeset with the findings its act derived, and report what it
/// did.
///
/// The transaction is taken `IMMEDIATE`, so the write lock is held from the
/// first statement: a deferred transaction that upgrades halfway through can
/// fail after fact rows have already been discarded.
pub(crate) fn apply(
    store: &mut Store,
    counters: &mut DerivationCounters,
    work: &ReadWork,
    changes: impl IntoIterator<Item = Change>,
    findings: &[DerivedFinding<'_>],
    declared: &ContentModel,
) -> Result<IncrementOutcome, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("store.increment");
    crate::construction::close_group(store)?;
    // The first entry is what decides whether the changeset half is an act at
    // all, so it is taken before anything is opened: an empty changeset writes
    // no document row and takes no generation. An act carrying findings and no
    // entries still opens the transaction, because the findings are writes.
    let mut entries = changes.into_iter();
    let first = entries.next();
    if first.is_some()
        && store.steps.as_ref().is_some_and(|steps| {
            matches!(
                steps.step,
                crate::construction::Step::FullText | crate::construction::Step::FullTextComplete
            )
        })
    {
        return Err(crate::construction::refused(
            store,
            "applying an increment",
            "document writes are refused after full text begins and before construction finishes",
        ));
    }
    if first.is_none() && findings.is_empty() {
        return Ok(IncrementOutcome {
            generation: None,
            documents_upserted: 0,
            documents_deleted: 0,
            tombstones_recorded: 0,
            affected_classes: BTreeSet::new(),
            affected_paths: BTreeSet::new(),
            invalidated: Invalidation::default(),
        });
    }
    // Every bound is read before the transaction, so a refused finding costs no
    // lock and leaves nothing half applied.
    check_derived_findings(findings)?;

    // The boundary between two acts: everything before this one has committed
    // whole, and this one has taken no lock and opened no transaction. A build
    // without the `induced-failure` feature carries no check here.
    #[cfg(feature = "induced-failure")]
    crate::faults::abort_if_the_chunk_boundary_is_torn();

    // One clock reading for the changeset, as there is one generation. Nothing
    // orders by it; it is what a person reads in a report.
    let recorded_at = request::unix_seconds();
    let path_order = store.path_order();
    // Findings and changed paths share one comparison key for both axes.
    let class_space = SuffixKey::Comparison;
    let step = store.steps.as_ref().map(|steps| steps.step);
    let store_path = store.path().to_path_buf();
    let transaction = store
        .database
        .immediate_transaction("opening the increment transaction")?;
    // The pin is read in the transaction every row is written in, so no pin
    // lands between the comparisons below and the writes they admit.
    let pinned: Option<String> =
        norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_FINGERPRINT)?;
    let schema_generation: i64 =
        norn_db::meta::get_meta(&transaction, ddl::meta::VAULT_SCHEMA_GENERATION)?.unwrap_or(0);
    refuse_a_declaration_the_store_does_not_pin(declared, pinned.as_deref())?;

    let mut tally = Tally::default();
    let mut generation = None;
    let mut any_written_links_changed = false;
    if let Some(first) = first {
        let stamp = norn_db::meta::next_generation(&transaction)?;
        generation = Some(stamp);
        let mut statements = Statements::prepare(&transaction)?;
        let mut unchanged_links_paths: Vec<DocumentPath> = Vec::new();
        for (index, change) in std::iter::once(first).chain(entries).enumerate() {
            if (matches!(change, Change::Named { .. })
                && !matches!(
                    step,
                    Some(
                        crate::Step::Names
                            | crate::Step::Content
                            | crate::Step::Structure
                            | crate::Step::Relations
                    )
                ))
                || (step.is_some() && matches!(change, Change::Upsert(_)))
            {
                return Err(StoreError::Lifecycle {
                    operation: "applying an increment",
                    path: store_path.clone(),
                    message: "change is not admitted in this construction step".into(),
                });
            }
            if let Change::BeneathUnlistable { prefix } = &change {
                beneath_unlistable(
                    &transaction,
                    prefix,
                    path_order,
                    stamp,
                    recorded_at,
                    &mut tally,
                    step.is_some(),
                )?;
                // `beneath_unlistable` populates `affected_classes` and stamps
                // withheld document rows with `stamp`; keep `written_generation`
                // populated so `redecide` discards standing class findings
                // (`f.generation < stamp`) and stays coherent with mixed entries.
                any_written_links_changed = true;
                continue;
            }
            let subject = subject(&change);
            if step == Some(crate::Step::Relations) {
                tally.documents.insert(subject.clone());
            }
            if matches!(&change, Change::FileBirth { path } if !path.is_vault_file()) {
                continue;
            }
            // Every refusal from here is wrapped in the entry that caused it.
            // A heal streaming fifty thousand entries fails on whichever one is
            // pathological, and the operation alone reads the same for all of
            // them.
            // A vacated place changes no row and no link resolution, so it
            // takes the discard below and nothing else.
            if let Change::Vacated { path } = &change {
                tally.findings_discarded += vacate(&mut statements, path)
                    .map_err(|problem| error::in_entry(index, path, problem))?;
                #[cfg(feature = "induced-failure")]
                crate::faults::abort_if_the_changeset_is_torn(index as u64 + 1);
                continue;
            }
            let applied = match &change {
                Change::FileBirth { path } => statements.upsert_file().and_then(|stmt| {
                    stmt.execute(params![
                        path.as_str(),
                        path.suffix_key(),
                        path.path_key(),
                        declared
                            .ambiguity_ignore()
                            .admitting_segments(path.as_str()) as i64,
                        stamp,
                    ])
                    .map(|_| Reach::Neighborhood)
                    .map_err(|error| error::sql("writing a vault file", error))
                }),
                Change::FileDeath { path } => statements.delete_file().and_then(|stmt| {
                    stmt.execute(params![path.as_str()])
                        .map(|_| Reach::Neighborhood)
                        .map_err(|error| error::sql("deleting a vault file", error))
                }),
                Change::Named { path } => (|| -> Result<Reach, StoreError> {
                    unreadable(&mut statements, stamp, recorded_at, path,
                        declared.ambiguity_ignore().admitting_segments(path.as_str()),
                        declared.exempts(path.as_str(), path_order), &mut tally)?;
                    transaction.execute("INSERT INTO temp.construction_progress(document, stage) SELECT id, 1 FROM documents WHERE path = ?1 ON CONFLICT(document) DO UPDATE SET stage = 1, body_line = NULL, body_column = NULL, frontmatter_links = NULL, frontmatter_tags = NULL", [path.as_str()])
                        .map_err(|e| error::sql("recording a provisional name", e))?;
                    if step != Some(crate::Step::Names) {
                        transaction.execute("INSERT OR IGNORE INTO temp.construction_requeue SELECT id FROM documents WHERE path = ?1", [path.as_str()])
                            .map_err(|e| error::sql("recording requeued document", e))?;
                    }
                    tally.documents_named += 1;
                    Ok(Reach::Neighborhood)
                })(),
                Change::Unreadable { path } => unreadable(
                    &mut statements,
                    stamp,
                    recorded_at,
                    path,
                    declared
                        .ambiguity_ignore()
                        .admitting_segments(path.as_str()),
                    declared.exempts(path.as_str(), path_order),
                    &mut tally,
                )
                .map(|()| Reach::Neighborhood),
                Change::Upsert(facts) => {
                    refuse_typed_values_the_pin_does_not_derive(pinned.as_deref(), facts).and_then(
                        |()| {
                            let admitting = declared
                                .ambiguity_ignore()
                                .admitting_segments(facts.path.as_str());
                            let exempt = declared.exempts(facts.path.as_str(), path_order);
                            upsert(
                                &mut statements,
                                stamp,
                                schema_generation,
                                recorded_at,
                                facts,
                                (admitting, exempt),
                                &mut tally,
                            )
                        },
                    )
                }
                Change::BeneathUnlistable { .. } => {
                    unreachable!("directory ranges are handled above")
                }
                Change::Vacated { .. } => unreachable!("a vacated place is handled above"),
                // The death's own provenance, which is a different thing from
                // the changeset's mark this function was called with.
                Change::Death { path, .. } if step.is_some() => (|| -> Result<Reach, StoreError> {
                    transaction.execute("DELETE FROM temp.construction_requeue WHERE document = (SELECT id FROM documents WHERE path = ?1)", [path.as_str()])
                        .map_err(|e| error::sql("ending requeue progress", e))?;
                    transaction.execute("DELETE FROM temp.construction_progress WHERE document = (SELECT id FROM documents WHERE path = ?1)", [path.as_str()])
                        .map_err(|e| error::sql("ending construction progress", e))?;
                    let removed = statements
                        .delete_document()?
                        .query_row([path.as_str()], |_| Ok(()))
                        .optional()
                        .map_err(|e| error::sql("deleting a construction document", e))?;
                    tally.documents_deleted += u64::from(removed.is_some());
                    Ok(Reach::Neighborhood)
                })(),
                Change::Death { path, provenance } => record_death(
                    &mut statements,
                    stamp,
                    recorded_at,
                    path,
                    *provenance,
                    &mut tally,
                )
                .map(|()| Reach::Neighborhood),
            }
            .and_then(|reach| {
                let discarded = if matches!(reach, Reach::UnchangedLinks) {
                    let params = store_judged_params(subject);
                    request::collect_discarded_directories(
                        statements.discard_subject_non_link()?,
                        params_from_iter(params),
                        &mut tally.directories,
                    )?
                } else {
                    discard_the_subject(
                        statements.discard_subject()?,
                        subject,
                        &mut tally.directories,
                    )?
                };
                Ok((reach, discarded))
            });
            if step.is_some()
                && let Change::Unreadable { path } = &change
            {
                transaction.execute("DELETE FROM temp.construction_requeue WHERE document = (SELECT id FROM documents WHERE path = ?1)", [path.as_str()])
                        .map_err(|e| error::sql("ending requeue progress", e))?;
                transaction.execute("DELETE FROM temp.construction_progress WHERE document = (SELECT id FROM documents WHERE path = ?1)", [path.as_str()]).map_err(|e| error::sql("ending broken progress", e))?;
            }
            let (reach, discarded) =
                applied.map_err(|problem| error::in_entry(index, subject, problem))?;
            tally.findings_discarded += discarded;
            // A document joining a class and one leaving it both name it, and
            // a path written and a path killed both name themselves. An
            // in-place rewrite that moved no anchor value names neither: no
            // link another document holds reads anything it moved, so the
            // subject discard above and the re-decision of its own links are
            // all it owes ([`Reach`]). When its own links are also unchanged,
            // outgoing link-health findings stay intact unless another entry in
            // the same changeset triggers written-link re-decision.
            match reach {
                Reach::Neighborhood => {
                    any_written_links_changed = true;
                    tally
                        .affected_classes
                        .insert(subject.class_key_in(class_space));
                    tally
                        .affected_paths
                        .insert(subject.path_key_in(class_space));
                }
                Reach::Anchors(moved) => {
                    any_written_links_changed = true;
                    for key in crate::link::keys_naming(subject, class_space) {
                        tally
                            .moves
                            .anchors
                            .entry(key)
                            .or_default()
                            .extend(moved.iter().cloned());
                    }
                }
                Reach::OwnLinks => {
                    any_written_links_changed = true;
                }
                Reach::UnchangedLinks => {
                    unchanged_links_paths.push(subject.clone());
                }
            }

            // The point a changeset can be torn at, and the only one: between
            // two entries, with the transaction open and nothing committed. A
            // build without the `induced-failure` feature carries no check here.
            #[cfg(feature = "induced-failure")]
            crate::faults::abort_if_the_changeset_is_torn(index as u64 + 1);
        }
        // If another entry in the same changeset requires written-link
        // re-decision over `generation`, clear link findings for the
        // unchanged-links entries too so `redecide` can re-judge every
        // document stamped with `generation` without colliding on
        // `findings_one_per_link_concern`.
        if any_written_links_changed {
            for path in &unchanged_links_paths {
                let params = store_judged_params(path);
                tally.findings_discarded += request::collect_discarded_directories(
                    statements.discard_subject_link_only()?,
                    params_from_iter(params),
                    &mut tally.directories,
                )?;
            }
        }
        let discarded = if tally.affected_paths.is_empty() {
            0
        } else {
            discard_affected_paths(statements.discard_path()?, &tally.affected_paths)?
        };
        tally.findings_discarded += discarded;
    }

    // The findings the same act derived, after the discards above so that a
    // finding this act still concludes is not taken by them; the class
    // discard, which the re-decision below runs, passes every finding this
    // changeset filed. Each one that
    // names a scope replaces that scope at its subject first, which is
    // discard-then-record for a subject the changeset does not name.
    tally.findings_discarded +=
        write_derived_findings(&transaction, findings, &mut tally.directories)?;

    // Link health, re-decided last, so every fact it reads is the one this
    // changeset leaves: the subject discard took the findings at each written
    // path and the path discard every finding keyed by a path this changeset
    // changed, and the re-decision discards the findings under each class it
    // changed before it files one in that class.
    let run_health = !store.link_health_deferred;
    let written_generation = if any_written_links_changed {
        generation
    } else {
        None
    };
    let needs_health = written_generation.is_some()
        || !tally.affected_classes.is_empty()
        || !tally.affected_paths.is_empty()
        || !tally.directories.is_empty()
        || !tally.moves.is_empty();
    let redecided = if run_health && needs_health {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("store.link_health");
        health::redecide(
            &transaction,
            work,
            declared.ambiguity_ignore(),
            written_generation,
            &tally.affected_classes,
            &tally.affected_paths,
            &tally.directories,
            &tally.moves,
        )?
    } else {
        Redecided::default()
    };

    {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("store.commit");
        transaction
            .commit()
            .map_err(|error| error::sql("committing an increment", error))?;
    }

    // The act is at rest, findings included. A process that ends here has lost
    // nothing: what the transaction carried landed whole, and what it did not
    // carry was never begun.
    #[cfg(feature = "induced-failure")]
    crate::faults::note_the_changeset_committed();

    // Counters record what happened, so they move after the commit that made it
    // happen.
    if let Some(steps) = store.steps.as_mut() {
        steps.increment_commits += 1;
        if steps.step == crate::Step::Relations {
            steps.reach.documents.extend(tally.documents);
            steps
                .reach
                .classes
                .extend(tally.affected_classes.iter().cloned());
            steps
                .reach
                .paths
                .extend(tally.affected_paths.iter().cloned());
            steps.reach.directories.extend(tally.directories);
        }
    }
    counters.add(Counter::DocumentsNamed, tally.documents_named);
    counters.add(Counter::DocumentsUpserted, tally.documents_upserted);
    counters.add(Counter::DocumentsDeleted, tally.documents_deleted);
    counters.add(Counter::TombstonesRecorded, tally.tombstones_recorded);
    counters.add(Counter::FactRowsDiscarded, tally.fact_rows_discarded);
    counters.add(Counter::LinkRowsWritten, tally.link_rows);
    counters.add(Counter::HeadingRowsWritten, tally.heading_rows);
    counters.add(Counter::BlockRowsWritten, tally.block_rows);
    counters.add(Counter::TagRowsWritten, tally.tag_rows);
    counters.add(Counter::FieldRowsWritten, tally.field_rows);
    counters.add(Counter::TrigramRowsWritten, tally.trigram_rows);
    counters.add(Counter::FrontmatterProjections, tally.projections);
    tally.findings_discarded += redecided.discarded;
    counters.add(Counter::FindingsDiscarded, tally.findings_discarded);
    counters.add(
        Counter::FindingsWritten,
        findings.len() as u64 + redecided.findings,
    );
    counters.add(Counter::LinksRedecided, redecided.links);
    counters.add(Counter::LinkHealthKeysResolved, redecided.keys_resolved);
    counters.add(Counter::LinkHealthCandidatesRead, redecided.candidates_read);
    counters.add(Counter::TargetTypesJudged, redecided.target_types);

    Ok(IncrementOutcome {
        generation,
        documents_upserted: tally.documents_upserted,
        documents_deleted: tally.documents_deleted,
        tombstones_recorded: tally.tombstones_recorded,
        affected_classes: tally.affected_classes,
        affected_paths: tally.affected_paths,
        invalidated: Invalidation {
            findings_discarded: tally.findings_discarded,
            typed_values_discarded: 0,
        },
    })
}

/// What one changeset accumulated, to be reported and counted once it committed.
///
/// It grows with the changeset and with nothing else: the counts are scalars,
/// the class set holds one key per distinct stem among the paths whose names
/// moved, and the path set one key per distinct such path.
#[derive(Default)]
struct Tally {
    documents: BTreeSet<DocumentPath>,
    documents_named: u64,
    documents_upserted: u64,
    documents_deleted: u64,
    tombstones_recorded: u64,
    fact_rows_discarded: u64,
    link_rows: u64,
    heading_rows: u64,
    block_rows: u64,
    tag_rows: u64,
    field_rows: u64,
    trigram_rows: u64,
    projections: u64,
    findings_discarded: u64,
    affected_classes: BTreeSet<ClassKey>,
    affected_paths: BTreeSet<PathKey>,
    /// The anchor values and the types in-place rewrites moved, under each key
    /// that could name their documents. No construction step admits an upsert,
    /// so a from-zero build's requeue never carries one.
    moves: crate::anchor::InPlaceMoves,
    directories: BTreeSet<DirectoryPrefix>,
}

/// The statements one changeset runs, prepared lazily on first use and reused
/// for every subsequent entry in the transaction.
///
/// **This is the whole of what lives across entries.** Preparing lazily keeps
/// small single-variant changesets (such as a warm frontmatter edit) from
/// compiling or checking out dozens of unused statements, while holding each
/// prepared `CachedStatement` across the changeset avoids repeated lookups.
pub(crate) struct Statements<'t> {
    transaction: &'t Connection,
    upsert_file: Option<CachedStatement<'t>>,
    delete_file: Option<CachedStatement<'t>>,
    upsert_document: Option<CachedStatement<'t>>,
    update_document_metadata: Option<CachedStatement<'t>>,
    shift_heading_spans: Option<CachedStatement<'t>>,
    shift_block_spans: Option<CachedStatement<'t>>,
    shift_body_link_spans: Option<CachedStatement<'t>>,
    first_heading_line: Option<CachedStatement<'t>>,
    first_block_line: Option<CachedStatement<'t>>,
    first_body_link_line: Option<CachedStatement<'t>>,
    has_frontmatter_links: Option<CachedStatement<'t>>,
    has_link_findings: Option<CachedStatement<'t>>,
    /// One per fact table, in the order [`WriteStatement::FACT_DISCARDS`] names them.
    discard_facts: [Option<CachedStatement<'t>>; WriteStatement::FACT_DISCARDS.len()],
    insert_link: Option<CachedStatement<'t>>,
    insert_link_key: Option<CachedStatement<'t>>,
    insert_link_anchor_key: Option<CachedStatement<'t>>,
    insert_target_types: Option<CachedStatement<'t>>,
    insert_heading: Option<CachedStatement<'t>>,
    insert_block: Option<CachedStatement<'t>>,
    insert_tag: Option<CachedStatement<'t>>,
    insert_field: Option<CachedStatement<'t>>,
    insert_stem_trigram: Option<CachedStatement<'t>>,
    delete_document: Option<CachedStatement<'t>>,
    record_tombstone: Option<CachedStatement<'t>>,
    /// The subject-scoped findings discard, over one changed path at a time.
    discard_subject: Option<CachedStatement<'t>>,
    /// Subject discard keeping the findings the store judges intact.
    discard_subject_non_link: Option<CachedStatement<'t>>,
    /// Subject discard clearing only the findings the store judges.
    discard_subject_link_only: Option<CachedStatement<'t>>,
    /// The path-keyed findings discard, over one path key at a time.
    discard_path: Option<CachedStatement<'t>>,
    /// The content findings a vacated place's emptied bytes left, over one path
    /// at a time.
    discard_vacated: Option<CachedStatement<'t>>,
    /// Whether a document row stands at a path.
    row_at: Option<CachedStatement<'t>>,
    /// The row an upsert replaces, and the anchor values of the document it
    /// held, which tell an in-place rewrite and what it moved.
    replaced_row: Option<CachedStatement<'t>>,
    replaced_readings: Option<CachedStatement<'t>>,
    replaced_slugs: Option<CachedStatement<'t>>,
    replaced_block_ids: Option<CachedStatement<'t>>,
    replaced_type: Option<CachedStatement<'t>>,
}

/// The findings discards an increment prepares, each the text of a plan-seam
/// statement. A closed set, so a statement the plan seam does not explain has
/// no way into the increment through the discard preparer.
#[derive(Clone, Copy)]
enum FindingsDiscard {
    /// [`crate::ExplainedStatement::SubjectDiscard`] over every kind.
    Subject,
    /// [`crate::ExplainedStatement::PathDiscard`].
    Path,
    /// [`crate::ExplainedStatement::SubjectDiscard`] over [`VACATED_DISCARD`].
    Vacated,
}

impl FindingsDiscard {
    fn sql(self) -> String {
        match self {
            Self::Subject => format!("{} RETURNING kind, path", request::SUBJECT_DISCARD_SQL),
            Self::Path => request::PATH_DISCARD_SQL.to_string(),
            Self::Vacated => request::subject_discard_sql(VACATED_DISCARD),
        }
    }
}

fn prepare_registered<'a, 't>(
    slot: &'a mut Option<CachedStatement<'t>>,
    transaction: &'t Connection,
    statement: WriteStatement,
    what: &'static str,
) -> Result<&'a mut CachedStatement<'t>, StoreError> {
    if slot.is_none() {
        crate::counters::count_prepare_cached();
        *slot = Some(
            transaction
                .prepare_cached(statement.sql())
                .map_err(move |error| error::sql(what, error))?,
        );
    }
    Ok(slot.as_mut().expect("prepared statement"))
}

fn prepare_discard<'a, 't>(
    slot: &'a mut Option<CachedStatement<'t>>,
    transaction: &'t Connection,
    statement: FindingsDiscard,
    what: &'static str,
) -> Result<&'a mut CachedStatement<'t>, StoreError> {
    if slot.is_none() {
        crate::counters::count_prepare_cached();
        *slot = Some(
            transaction
                .prepare_cached(&statement.sql())
                .map_err(move |error| error::sql(what, error))?,
        );
    }
    Ok(slot.as_mut().expect("prepared discard statement"))
}

impl<'t> Statements<'t> {
    pub(crate) fn prepare(transaction: &'t Connection) -> Result<Self, StoreError> {
        Ok(Statements {
            transaction,
            upsert_file: None,
            delete_file: None,
            upsert_document: None,
            update_document_metadata: None,
            shift_heading_spans: None,
            shift_block_spans: None,
            shift_body_link_spans: None,
            first_heading_line: None,
            first_block_line: None,
            first_body_link_line: None,
            has_frontmatter_links: None,
            has_link_findings: None,
            discard_facts: std::array::from_fn(|_| None),
            insert_link: None,
            insert_link_key: None,
            insert_link_anchor_key: None,
            insert_target_types: None,
            insert_heading: None,
            insert_block: None,
            insert_tag: None,
            insert_field: None,
            insert_stem_trigram: None,
            delete_document: None,
            record_tombstone: None,
            discard_subject: None,
            discard_subject_non_link: None,
            discard_subject_link_only: None,
            discard_path: None,
            discard_vacated: None,
            row_at: None,
            replaced_row: None,
            replaced_readings: None,
            replaced_slugs: None,
            replaced_block_ids: None,
            replaced_type: None,
        })
    }

    fn upsert_file(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.upsert_file,
            self.transaction,
            WriteStatement::UpsertVaultFile,
            "preparing a vault file birth",
        )
    }

    fn delete_file(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.delete_file,
            self.transaction,
            WriteStatement::DeleteVaultFile,
            "preparing a vault file death",
        )
    }

    fn upsert_document(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.upsert_document,
            self.transaction,
            WriteStatement::UpsertDocument,
            "preparing a document write",
        )
    }

    fn update_document_metadata(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.update_document_metadata,
            self.transaction,
            WriteStatement::UpdateDocumentMetadata,
            "preparing a metadata-only document update",
        )
    }

    fn shift_heading_spans(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.shift_heading_spans,
            self.transaction,
            WriteStatement::ShiftHeadingSpans,
            "preparing a heading span shift",
        )
    }

    fn shift_block_spans(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.shift_block_spans,
            self.transaction,
            WriteStatement::ShiftBlockSpans,
            "preparing a block span shift",
        )
    }

    fn shift_body_link_spans(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.shift_body_link_spans,
            self.transaction,
            WriteStatement::ShiftBodyLinkSpans,
            "preparing a body link span shift",
        )
    }

    fn first_heading_line(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.first_heading_line,
            self.transaction,
            WriteStatement::FirstHeadingLine,
            "preparing a heading line probe",
        )
    }

    fn first_block_line(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.first_block_line,
            self.transaction,
            WriteStatement::FirstBlockLine,
            "preparing a block line probe",
        )
    }

    fn first_body_link_line(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.first_body_link_line,
            self.transaction,
            WriteStatement::FirstBodyLinkLine,
            "preparing a body link line probe",
        )
    }

    fn has_frontmatter_links(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.has_frontmatter_links,
            self.transaction,
            WriteStatement::HasFrontmatterLinks,
            "preparing a frontmatter links probe",
        )
    }

    fn has_link_findings(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.has_link_findings,
            self.transaction,
            WriteStatement::HasLinkFindings,
            "preparing a link findings probe",
        )
    }

    fn discard_fact_table(
        &mut self,
        index: usize,
        document: i64,
        what: &'static str,
    ) -> Result<u64, StoreError> {
        let statement = WriteStatement::FACT_DISCARDS[index];
        let stmt = prepare_registered(
            &mut self.discard_facts[index],
            self.transaction,
            statement,
            "preparing a fact-row discard",
        )?;
        Ok(stmt
            .execute(params![document])
            .map_err(|error| error::sql(what, error))? as u64)
    }

    fn discard_all_facts(
        &mut self,
        document: i64,
        what: &'static str,
    ) -> Result<(u64, u64), StoreError> {
        let mut removed = 0u64;
        let mut links_removed = 0u64;
        for (index, (slot, statement)) in self
            .discard_facts
            .iter_mut()
            .zip(WriteStatement::FACT_DISCARDS)
            .enumerate()
        {
            let stmt = prepare_registered(
                slot,
                self.transaction,
                statement,
                "preparing a fact-row discard",
            )?;
            let count = stmt
                .execute(params![document])
                .map_err(|error| error::sql(what, error))? as u64;
            removed += count;
            if index == 0 {
                links_removed = count;
            }
        }
        Ok((removed, links_removed))
    }

    fn insert_link(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_link,
            self.transaction,
            WriteStatement::InsertLink,
            "preparing a link write",
        )
    }

    fn insert_link_key(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_link_key,
            self.transaction,
            WriteStatement::InsertLinkKey,
            "preparing a link key write",
        )
    }

    fn insert_link_anchor_key(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_link_anchor_key,
            self.transaction,
            WriteStatement::InsertLinkAnchorKey,
            "preparing an anchored-link index write",
        )
    }

    fn insert_target_types(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_target_types,
            self.transaction,
            WriteStatement::InsertTargetTypes,
            "preparing a target type write",
        )
    }

    fn insert_heading(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_heading,
            self.transaction,
            WriteStatement::InsertHeading,
            "preparing a heading write",
        )
    }

    fn insert_block(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_block,
            self.transaction,
            WriteStatement::InsertBlock,
            "preparing a block write",
        )
    }

    fn insert_tag(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_tag,
            self.transaction,
            WriteStatement::InsertTag,
            "preparing a tag write",
        )
    }

    fn insert_field(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_field,
            self.transaction,
            WriteStatement::InsertField,
            "preparing a field write",
        )
    }

    fn insert_stem_trigram(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.insert_stem_trigram,
            self.transaction,
            WriteStatement::InsertStemTrigram,
            "preparing a stem trigram write",
        )
    }

    fn delete_document(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.delete_document,
            self.transaction,
            WriteStatement::DeleteDocument,
            "preparing a document delete",
        )
    }

    fn record_tombstone(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.record_tombstone,
            self.transaction,
            WriteStatement::RecordTombstone,
            "preparing a tombstone write",
        )
    }

    fn discard_subject(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_discard(
            &mut self.discard_subject,
            self.transaction,
            FindingsDiscard::Subject,
            "preparing a path's findings discard",
        )
    }

    fn discard_subject_non_link(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.discard_subject_non_link,
            self.transaction,
            WriteStatement::DiscardSubjectNonLink,
            "preparing a path's non-link findings discard",
        )
    }

    fn discard_subject_link_only(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.discard_subject_link_only,
            self.transaction,
            WriteStatement::DiscardSubjectLinkOnly,
            "preparing a path's link findings discard",
        )
    }

    fn discard_path(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_discard(
            &mut self.discard_path,
            self.transaction,
            FindingsDiscard::Path,
            "preparing a path key's findings discard",
        )
    }

    fn discard_vacated(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_discard(
            &mut self.discard_vacated,
            self.transaction,
            FindingsDiscard::Vacated,
            "preparing a vacated place's findings discard",
        )
    }

    fn row_at(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.row_at,
            self.transaction,
            WriteStatement::RowAt,
            "preparing a row probe",
        )
    }

    fn replaced_row(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.replaced_row,
            self.transaction,
            WriteStatement::ReplacedRow,
            "preparing the read of a replaced row",
        )
    }

    fn replaced_readings(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.replaced_readings,
            self.transaction,
            WriteStatement::ReplacedReadings,
            "preparing the read of replaced heading readings",
        )
    }

    fn replaced_slugs(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.replaced_slugs,
            self.transaction,
            WriteStatement::ReplacedSlugs,
            "preparing the read of replaced heading slugs",
        )
    }

    fn replaced_block_ids(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.replaced_block_ids,
            self.transaction,
            WriteStatement::ReplacedBlockIds,
            "preparing the read of replaced block ids",
        )
    }

    fn replaced_type(&mut self) -> Result<&mut CachedStatement<'t>, StoreError> {
        prepare_registered(
            &mut self.replaced_type,
            self.transaction,
            WriteStatement::ReplacedType,
            "preparing the read of a replaced type",
        )
    }
}

/// Write one document's facts, replacing everything derived from it.
///
/// **The sub-fingerprints are stamped here and nowhere else.** The row states
/// what its body hashes to and what its frontmatter projection hashes to, and
/// each is taken over the value this statement is about to store — so a row at
/// rest cannot carry a hash of something other than what stands beside it. What
/// they buy is a change-feed consumer that triages before it fetches: it reads
/// the fingerprints off the feed and asks for a body only where the one it holds
/// no longer matches. A document with no frontmatter projection carries no
/// projection hash, which is the `NULL` pair [`crate::ddl::documents`] checks.
///
/// **The admitting count is the declaration's**, the one fact on the row the
/// pinned schema shapes: `admitting` is the fewest segments a target spells
/// that keeps this document in its class
/// ([`crate::AmbiguityIgnore::admitting_segments`]), computed by the caller
/// under the declaration the changeset is judged under.
fn upsert(
    statements: &mut Statements<'_>,
    generation: i64,
    schema_generation: i64,
    derived_at: i64,
    facts: &DocumentFacts,
    (admitting, exempt): (usize, bool),
    tally: &mut Tally,
) -> Result<Reach, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("store.upsert");
    refuse_a_document_that_does_not_add_up(facts)?;
    let body = facts.body.as_str();
    let body_hash = hash::sub_fingerprint(body);
    let projection = facts.frontmatter().map(json::canonical_json).transpose()?;
    let projection_hash = projection.as_deref().map(hash::sub_fingerprint);

    // Path is row identity: an edit at a standing path changes no stem.
    let replaced = statements
        .replaced_row()?
        .query_row(params![facts.path.as_str()], |row| {
            Ok(Replaced {
                document: row.get(0)?,
                suffix_key: row.get(1)?,
                path_key: row.get(2)?,
                admitting: row.get(3)?,
                readable: row.get(4)?,
                body_hash: row.get(5)?,
                body_offset: row.get(6)?,
                generation: row.get(7)?,
                exempt: row.get(8)?,
                projection_hash: row.get(9)?,
                unread_block: row.get(10)?,
            })
        })
        .optional()
        .map_err(|error| error::sql("reading the row an upsert replaces", error))?;
    let stood = replaced.is_some();
    let in_place_same_body = replaced.as_ref().filter(|row| {
        row.in_place(facts, admitting, exempt)
            && row.body_hash.as_deref() == Some(body_hash.as_str())
    });

    // When a real derived document replaces itself in place with an identical
    // body hash, its headings, blocks, and body links depend only on the body
    // plus any frontmatter byte/line offset delta. Probe the line delta (if
    // any body rows exist) before updating so missing synthetic rows fall back
    // cleanly to a full rewrite. Require `old_offset == 0 || old_offset >= 7`
    // (the minimum closing frontmatter fence length) as a conservative guard
    // so any non-standard small prefix falls back to a full rewrite.
    let preserved_body_delta: Option<(i64, i64)> = if facts.body_facts_derived
        && let Some(row) = in_place_same_body
        && let Some(old_offset) = row.body_offset
        && (old_offset == 0 || old_offset >= 7)
    {
        let delta_offset = facts.body_offset as i64 - old_offset;
        let line_delta: Option<i64> = if let Some(first) = facts.headings.first() {
            statements
                .first_heading_line()?
                .query_row(params![row.document], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(|error| error::sql("probing stored heading line", error))?
                .map(|old_line| first.span.line as i64 - old_line)
        } else if let Some(line) = facts
            .blocks
            .iter()
            .find_map(|block| block.span.map(|span| span.line))
        {
            statements
                .first_block_line()?
                .query_row(params![row.document], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(|error| error::sql("probing stored block line", error))?
                .map(|old_line| line as i64 - old_line)
        } else if let Some(line) = facts
            .links
            .iter()
            .filter(|link| link.field.is_none())
            .find_map(|link| link.span.map(|span| span.line))
        {
            statements
                .first_body_link_line()?
                .query_row(params![row.document], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(|error| error::sql("probing stored body link line", error))?
                .map(|old_line| line as i64 - old_line)
        } else {
            // When the incoming document holds no headings, blocks, or body
            // links, fall back to a full fact replacement (still skipping
            // `documents.body` / FTS5 via `UpdateDocumentMetadata`) so no
            // unexpected stored body rows can ever survive.
            None
        };
        line_delta.map(|delta_line| (delta_line, delta_offset))
    } else {
        None
    };

    // The comparison reads the replaced document's own rows, before any
    // discard below takes them, and only where its names stay. A body-derived
    // document with an identical body hash cannot move any heading/block anchor.
    let mut reach = match &replaced {
        Some(row) if row.in_place(facts, admitting, exempt) => {
            // What the links held to a type read is beside the reach, not of
            // it: a retyped document's own links stand as they did.
            let reprojected =
                row.projection_hash != projection_hash || row.unread_block != unread_block(facts);
            if reprojected && moved_type(statements, row.document, facts)? {
                tally
                    .moves
                    .types
                    .extend(crate::link::keys_naming(&facts.path, SuffixKey::Comparison));
            }
            if preserved_body_delta.is_some() {
                Reach::OwnLinks
            } else {
                let moved = moved_anchors(statements, row.document, facts)?;
                if moved.is_empty() {
                    Reach::OwnLinks
                } else {
                    Reach::Anchors(moved)
                }
            }
        }
        _ => Reach::Neighborhood,
    };

    let document: i64 = {
        // This includes parameter evaluation and SQLite's triggers, so it is
        // the document-row operation's cost, not isolated SQL execution time.
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("store.document_row");
        if let Some(row) = in_place_same_body {
            // `body` and `body_hash` are byte-for-byte identical: update only
            // metadata/frontmatter columns so SQLite skips re-binding `body`
            // and never fires `documents_fts_update`.
            statements
                .update_document_metadata()?
                .execute(params![
                    row.document,
                    facts.content_hash,
                    facts.byte_length,
                    facts.body_offset,
                    projection,
                    projection_hash,
                    facts.frontmatter_diagnostic_count,
                    generation,
                    derived_at,
                ])
                .map_err(|error| error::sql("updating a document's metadata row", error))?;
            row.document
        } else {
            statements
                .upsert_document()?
                .query_row(
                    params![
                        facts.path.as_str(),
                        facts.path.suffix_key(),
                        facts.path.path_key(),
                        i64::try_from(admitting).expect("a segment count fits i64"),
                        facts.content_hash,
                        facts.byte_length,
                        body,
                        body_hash,
                        facts.body_offset,
                        projection,
                        projection_hash,
                        facts.frontmatter_diagnostic_count,
                        generation,
                        derived_at,
                        exempt,
                    ],
                    |row| row.get(0),
                )
                .map_err(|error| error::sql("writing a document row", error))?
        }
    };

    if !stood {
        for trigram in crate::similarity::trigrams(facts.path.stem()) {
            tally.trigram_rows += statements
                .insert_stem_trigram()?
                .execute(params![trigram, document])
                .map_err(|error| error::sql("writing a stem trigram", error))?
                as u64;
        }
    }

    if let Some((delta_line, delta_offset)) = preserved_body_delta {
        let shifted = delta_line != 0 || delta_offset != 0;
        if shifted {
            if !facts.headings.is_empty() {
                statements
                    .shift_heading_spans()?
                    .execute(params![delta_line, delta_offset, document])
                    .map_err(|error| error::sql("shifting heading spans", error))?;
            }
            if !facts.blocks.is_empty() {
                statements
                    .shift_block_spans()?
                    .execute(params![delta_line, delta_offset, document])
                    .map_err(|error| error::sql("shifting block spans", error))?;
            }
        }
        let has_new_fm_links = facts.links.iter().any(|link| link.field.is_some());
        let has_old_fm_links = if has_new_fm_links {
            true
        } else {
            statements
                .has_frontmatter_links()?
                .query_row(params![document], |row| row.get::<_, bool>(0))
                .map_err(|error| error::sql("probing frontmatter links", error))?
        };
        if !has_new_fm_links && !has_old_fm_links {
            if shifted && !facts.links.is_empty() {
                statements
                    .shift_body_link_spans()?
                    .execute(params![delta_line, delta_offset, document])
                    .map_err(|error| error::sql("shifting body link spans", error))?;
            }
            // Outgoing link health is unchanged only when the replaced row was
            // already judged under the current schema pin (so `pin_vault_schema`
            // did not wipe its standing findings or change `ambiguity_ignore`),
            // and no standing link finding needs its span re-stamped after a
            // frontmatter offset/line shift.
            let judged_under_current_schema =
                in_place_same_body.is_some_and(|row| row.generation >= schema_generation);
            let has_standing_link_findings = if judged_under_current_schema && shifted {
                let params = store_judged_params(&facts.path);
                statements
                    .has_link_findings()?
                    .query_row(params_from_iter(params), |row| row.get::<_, bool>(0))
                    .map_err(|error| error::sql("probing standing link findings", error))?
            } else {
                false
            };
            if judged_under_current_schema && !has_standing_link_findings {
                reach = Reach::UnchangedLinks;
            }
        } else {
            // Frontmatter links exist before or after: replace link rows cleanly.
            tally.fact_rows_discarded +=
                statements.discard_fact_table(0, document, "discarding a document's link rows")?;
            insert_link_rows(statements, document, facts, FactPart::All, 0)?;
            tally.link_rows += facts.links.len() as u64;
        }
        // Always replace tags (index 3) and fields (index 4) to keep exact
        // frontmatter/body tag ordinals and updated field projections.
        tally.fact_rows_discarded +=
            statements.discard_fact_table(3, document, "discarding a document's tag rows")?;
        tally.fact_rows_discarded +=
            statements.discard_fact_table(4, document, "discarding a document's field rows")?;
        insert_tag_rows(statements, document, facts, FactPart::All, 0)?;
        insert_field_rows(statements, document, facts)?;
        tally.tag_rows += facts.tags.len() as u64;
        tally.field_rows += facts.fields().rows().len() as u64;
    } else {
        // A fresh document cannot own facts: their foreign keys cascade on death,
        // and the document insert's triggers write no facts.
        let links_discarded = if stood {
            let (removed, links_removed) =
                statements.discard_all_facts(document, "discarding a document's fact rows")?;
            tally.fact_rows_discarded += removed;
            links_removed
        } else {
            0
        };
        insert_fact_rows(statements, document, facts, FactPart::All, 0, 0)?;
        tally.link_rows += facts.links.len() as u64;
        tally.heading_rows += facts.headings.len() as u64;
        tally.block_rows += facts.blocks.len() as u64;
        tally.tag_rows += facts.tags.len() as u64;
        tally.field_rows += facts.fields().rows().len() as u64;
        // When a derived frontmatter-only in-place rewrite moves no anchors and
        // both its prior and incoming link sets are empty, skip batch-wide
        // link-health re-decision while keeping the full fact-table replacement.
        if facts.body_facts_derived
            && matches!(reach, Reach::OwnLinks)
            && facts.links.is_empty()
            && links_discarded == 0
            && in_place_same_body.is_some_and(|row| row.generation >= schema_generation)
        {
            reach = Reach::UnchangedLinks;
        }
    }

    tally.documents_upserted += 1;
    if projection.is_some() {
        tally.projections += 1;
    }
    Ok(reach)
}

/// What a link another document holds may read of one entry's write, and so
/// which links the changeset re-decides for it.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Reach {
    /// The entry moved the names at its path, or cannot tell: the changeset
    /// discards the findings under its class and path and re-decides every
    /// link they reach.
    Neighborhood,
    /// An in-place rewrite that moved these anchor values: beside its own
    /// links, the changeset re-decides the anchored links that could name
    /// the document and name one of them, which the anchored-link index
    /// reaches by key and value ([`crate::anchor::AnchorMoves`]). No class or
    /// path discard reaches their findings, since no name moved; the
    /// re-decision replaces each at its link's own place.
    Anchors(BTreeSet<crate::anchor::AnchorValue>),
    /// An in-place rewrite that moved no anchor value: every link another
    /// document holds reads the same inputs before and after it, so its
    /// standing findings are the ones a re-decision would file again. Only the
    /// written document's own links are re-decided.
    ///
    /// **A moved `type` is beside this**, whatever the reach: the links the
    /// rules hold to a target type read it, and the entry names them in the
    /// changeset's [`crate::anchor::InPlaceMoves`] itself.
    OwnLinks,
    /// An in-place rewrite whose body and outgoing links are unchanged (with
    /// no shifted standing link findings): neither incoming nor outgoing links
    /// require re-decision.
    UnchangedLinks,
}

/// The row an upsert replaces, as [`WriteStatement::ReplacedRow`] reads it.
struct Replaced {
    document: i64,
    suffix_key: String,
    path_key: String,
    admitting: i64,
    /// Whether it holds a body and its content hash: neither a names-only
    /// row nor a provisional one.
    readable: bool,
    body_hash: Option<String>,
    body_offset: Option<i64>,
    generation: i64,
    /// Whether the declaration the row was derived under exempted it.
    exempt: bool,
    projection_hash: Option<String>,
    /// Whether it holds a frontmatter block nothing read, whose fields are
    /// unknown rather than absent.
    unread_block: bool,
}

impl Replaced {
    /// Whether writing `facts` under `admitting` and `exempt` over this row is an
    /// **in-place rewrite**: a readable document replacing a readable
    /// document that matches it in every fact a row is matched by. The path
    /// matched it byte for byte already, since the row was sought by it; a
    /// respelling only a folding comparison calls the same path seeks no row
    /// and is a birth.
    fn in_place(&self, facts: &DocumentFacts, admitting: usize, exempt: bool) -> bool {
        self.readable
            && self.exempt == exempt
            && self.suffix_key == facts.path.suffix_key()
            && self.path_key == facts.path.path_key()
            && usize::try_from(self.admitting).is_ok_and(|stored| stored == admitting)
    }
}

/// The anchor values that stand on one side of an in-place rewrite and not
/// the other: the heading readings, heading slugs and block ids the stored
/// `document` holds set against those `facts` writes, each read as a set.
///
/// The anchor predicate ([`crate::anchor`]) is an equality over these three
/// sets alone, so while the body stays known a link's missing-anchor verdict
/// can move only where it names one of the values returned. The cost is the
/// written document's rows, one index seek for each set.
fn moved_anchors(
    statements: &mut Statements<'_>,
    document: i64,
    facts: &DocumentFacts,
) -> Result<BTreeSet<crate::anchor::AnchorValue>, StoreError> {
    use crate::anchor::AnchorKind;
    let mut moved = BTreeSet::new();
    let mut compare = |statement: &mut CachedStatement<'_>,
                       kind: AnchorKind,
                       written: BTreeSet<&str>|
     -> Result<(), StoreError> {
        let held: BTreeSet<String> = statement
            .query_map(params![document], |row| row.get(0))
            .and_then(|rows| rows.collect())
            .map_err(|error| error::sql("reading the anchor values an upsert replaces", error))?;
        moved.extend(
            held.iter()
                .filter(|value| !written.contains(value.as_str()))
                .map(|value| (kind, value.clone())),
        );
        moved.extend(
            written
                .iter()
                .filter(|value| !held.contains(**value))
                .map(|value| (kind, (*value).to_string())),
        );
        Ok(())
    };
    let headings = &facts.headings;
    compare(
        statements.replaced_readings()?,
        AnchorKind::Reading,
        headings
            .iter()
            .map(|heading| heading.reading.as_str())
            .collect(),
    )?;
    compare(
        statements.replaced_slugs()?,
        AnchorKind::Slug,
        headings
            .iter()
            .map(|heading| heading.slug.as_str())
            .collect(),
    )?;
    compare(
        statements.replaced_block_ids()?,
        AnchorKind::Block,
        facts
            .blocks
            .iter()
            .map(|block| block.block_id.as_str())
            .collect(),
    )?;
    Ok(moved)
}

/// Whether `facts` carry a frontmatter block nothing read.
fn unread_block(facts: &DocumentFacts) -> bool {
    facts.frontmatter().is_none() && facts.frontmatter_diagnostic_count > 0
}

/// Whether writing `facts` over the stored `document` moves the `type` a
/// target type reads: its value, whether it holds one, or whether it is known
/// at all. A null `type` is none.
///
/// **False where no link in the store is held to a target type**, which one
/// existence seek answers, so a vault whose schema states none compares no
/// type. A link another entry of the changeset writes is judged with that
/// entry's own links, whatever this answers.
fn moved_type(
    statements: &mut Statements<'_>,
    document: i64,
    facts: &DocumentFacts,
) -> Result<bool, StoreError> {
    let replaced: Option<(bool, Option<String>)> = statements
        .replaced_type()?
        .query_row(params![document], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()
        .map_err(|error| error::sql("reading the type an upsert replaces", error))?;
    let Some(replaced) = replaced else {
        return Ok(false);
    };
    let written = match facts.frontmatter() {
        // The last write of a repeated key is the one that stands.
        Some(json::FrontmatterValue::Map(entries)) => entries
            .iter()
            .rev()
            .find(|(key, _)| key == "type")
            .map(|(_, value)| json::canonical_json(value))
            .transpose()?
            .filter(|spelled| spelled != "null"),
        _ => None,
    };
    Ok(replaced != (unread_block(facts), written))
}

/// The from-zero content and structure steps in NORN-467 append facts through
/// these parts. Ordinary upserts keep the caller's complete ordinal order.
#[derive(Clone, Copy)]
pub(crate) enum FactPart {
    All,
    Frontmatter,
    Body,
}

impl FactPart {
    fn frontmatter(self) -> bool {
        matches!(self, Self::All | Self::Frontmatter)
    }
    fn body(self) -> bool {
        matches!(self, Self::All | Self::Body)
    }
    fn links(self, link: &crate::LinkFact) -> bool {
        if link.field.is_some() {
            self.frontmatter()
        } else {
            self.body()
        }
    }
    fn tags(self, tag: &crate::TagFact) -> bool {
        if tag.source == crate::TagSource::Frontmatter {
            self.frontmatter()
        } else {
            self.body()
        }
    }
}

/// Write one derived part using the ordinary row mapping. Offsets put body
/// links and tags after their frontmatter ordinals in from-zero construction.
pub(crate) fn insert_fact_rows(
    statements: &mut Statements<'_>,
    document: i64,
    facts: &DocumentFacts,
    part: FactPart,
    link_offset: usize,
    tag_offset: usize,
) -> Result<(), StoreError> {
    insert_link_rows(statements, document, facts, part, link_offset)?;

    for (ordinal, heading) in facts.headings.iter().filter(|_| part.body()).enumerate() {
        statements
            .insert_heading()?
            .execute(params![
                document,
                ordinal as i64,
                heading.text,
                heading.reading,
                heading.slug,
                heading.level,
                heading.span.line,
                heading.span.column,
                heading.span.byte_offset,
                heading.body_offset,
                heading.inside_container,
            ])
            .map_err(|error| error::sql("writing a heading row", error))?;
    }

    for (ordinal, block) in facts.blocks.iter().filter(|_| part.body()).enumerate() {
        statements
            .insert_block()?
            .execute(params![
                document,
                ordinal as i64,
                block.block_id,
                block.span.map(|span| span.line),
                block.span.map(|span| span.column),
                block.span.map(|span| span.byte_offset),
            ])
            .map_err(|error| error::sql("writing a block row", error))?;
    }

    insert_tag_rows(statements, document, facts, part, tag_offset)?;
    if part.frontmatter() {
        insert_field_rows(statements, document, facts)?;
    }

    Ok(())
}

fn insert_link_rows(
    statements: &mut Statements<'_>,
    document: i64,
    facts: &DocumentFacts,
    part: FactPart,
    link_offset: usize,
) -> Result<(), StoreError> {
    for (ordinal, link) in facts
        .links
        .iter()
        .filter(|link| part.links(link))
        .enumerate()
    {
        let (anchor, readings, block_ref) = match &link.anchor {
            Some(LinkAnchor::Heading { written, readings }) => {
                (Some(written), Some(readings), None)
            }
            Some(LinkAnchor::Block { id }) => (None, None, Some(id)),
            None => (None, None, None),
        };
        let row: i64 = statements
            .insert_link()?
            .insert(params![
                document,
                (link_offset + ordinal) as i64,
                link.family.as_str(),
                link.embed,
                link.protocol,
                link.target,
                link.title,
                anchor,
                readings.map(|readings| &readings.text),
                readings.and_then(|readings| readings.marked.as_ref()),
                block_ref,
                address_kind(link).as_str(),
                link.span.map(|span| span.line),
                link.span.map(|span| span.column),
                link.span.map(|span| span.byte_offset),
                link.field,
            ])
            .map_err(|error| error::sql("writing a link row", error))?;
        let values = crate::anchor::values_of(link.anchor.as_ref());
        for key in link_keys(link, &facts.path) {
            statements
                .insert_link_key()?
                .execute(params![row, document, key.key, key.segments])
                .map_err(|error| error::sql("writing a link key", error))?;
            // The anchored-link index holds the link under this key once per
            // value its anchor is matched by.
            for (kind, value) in &values {
                statements
                    .insert_link_anchor_key()?
                    .execute(params![row, key.key, kind.as_str(), value])
                    .map_err(|error| error::sql("writing an anchored-link index row", error))?;
            }
        }
    }
    if part.frontmatter() {
        for (field, held_to) in &facts.target_types {
            write_target_types(statements.insert_target_types()?, document, field, held_to)?;
        }
    }
    Ok(())
}

/// Hold the links standing in `field` of `document` to `held_to`, once each
/// under every key it is held under.
pub(crate) fn write_target_types(
    insert: &mut CachedStatement<'_>,
    document: i64,
    field: &str,
    held_to: &crate::TargetTypes,
) -> Result<(), StoreError> {
    insert
        .execute(params![
            document,
            field,
            crate::rule_set::spelling(&held_to.allowed)?,
            crate::rule_set::spelling(&held_to.rules)?,
            held_to.severity.as_str(),
        ])
        .map_err(|error| error::sql("writing what a field's links are held to", error))?;
    Ok(())
}

fn insert_tag_rows(
    statements: &mut Statements<'_>,
    document: i64,
    facts: &DocumentFacts,
    part: FactPart,
    tag_offset: usize,
) -> Result<(), StoreError> {
    for (ordinal, tag) in facts.tags.iter().filter(|tag| part.tags(tag)).enumerate() {
        statements
            .insert_tag()?
            .execute(params![
                document,
                (tag_offset + ordinal) as i64,
                facts.path.as_str(),
                tag.name,
                fold_tag(&tag.name),
                tag.source.as_str(),
                tag.span.map(|span| span.line),
                tag.span.map(|span| span.column),
                tag.span.map(|span| span.byte_offset),
            ])
            .map_err(|error| error::sql("writing a tag row", error))?;
    }
    Ok(())
}

fn insert_field_rows(
    statements: &mut Statements<'_>,
    document: i64,
    facts: &DocumentFacts,
) -> Result<(), StoreError> {
    for row in facts.fields().rows() {
        let (container, raw, typed, least_raw, least_typed, offset, folded, value_type) = match row
        {
            FieldRow::Presence { container, .. } => (
                Some(container.as_str()),
                None,
                None,
                false,
                false,
                None,
                None,
                None,
            ),
            FieldRow::Value {
                raw,
                typed,
                offset,
                least_raw,
                least_typed,
                folded,
                value_type,
                ..
            } => (
                None,
                raw.as_deref(),
                typed.as_deref(),
                *least_raw,
                *least_typed,
                *offset,
                folded.as_deref(),
                Some(value_type.as_str()),
            ),
        };
        debug_assert_eq!(
            row.path(),
            facts.path.as_str(),
            "a field row carries the path of the document it was derived for"
        );
        statements
            .insert_field()?
            .execute(params![
                document,
                row.key(),
                row.ordinal(),
                facts.path.as_str(),
                container,
                raw,
                typed,
                least_raw,
                least_typed,
                offset.map(OffsetSpelling::stated),
                folded,
                value_type,
            ])
            .map_err(|error| error::sql("writing a field row", error))?;
    }
    Ok(())
}

/// Check findings before any write lock is taken, including construction's
/// content writes, so a refusal leaves the whole act unapplied.
pub(crate) fn check_derived_findings(findings: &[DerivedFinding<'_>]) -> Result<(), StoreError> {
    for finding in findings {
        request::check_callers_finding(&finding.facts)?;
        if let Some(scope) = finding.replaces {
            request::check_callers_discard(scope)?;
        }
        request::check_finding_bounds(&finding.facts)?;
        request::check_finding_classes(&finding.facts)?;
        request::check_finding_paths(&finding.facts)?;
        if finding.bytes_hash.is_some() {
            request::check_content_finding(&finding.facts)?;
        }
    }
    Ok(())
}

/// Record derived findings after discards, retaining directory marks for the
/// same transaction's maintenance. Construction content uses this seam too.
pub(crate) fn write_derived_findings(
    transaction: &Connection,
    findings: &[DerivedFinding<'_>],
    directories: &mut BTreeSet<DirectoryPrefix>,
) -> Result<u64, StoreError> {
    if findings.is_empty() {
        return Ok(0);
    }
    let fingerprint: String =
        norn_db::meta::get_meta(transaction, ddl::meta::VAULT_SCHEMA_FINGERPRINT)?
            .unwrap_or_default();
    let generation = norn_db::meta::next_generation(transaction)?;
    let mut discarded = 0;
    for DerivedFinding {
        facts,
        replaces,
        bytes_hash,
    } in findings
    {
        if let Some(scope) = replaces {
            discarded += request::discard_about_in(transaction, &facts.path, *scope, directories)?;
        }
        request::write_finding_stamped(transaction, facts, &fingerprint, generation)?;
        request::note_directory(facts.kind.as_str(), facts.path.as_str(), directories)?;
        if let Some(hash) = bytes_hash {
            request::record_content_quarantine(transaction, facts, hash)?;
        }
    }
    Ok(discarded)
}

/// Write the names alone and clear every fact no unread bytes can support.
fn unreadable(
    statements: &mut Statements<'_>,
    generation: i64,
    derived_at: i64,
    path: &DocumentPath,
    admitting: usize,
    exempt: bool,
    tally: &mut Tally,
) -> Result<(), StoreError> {
    let stood: bool = statements
        .row_at()?
        .query_row(params![path.as_str()], |row| row.get(0))
        .map_err(|error| error::sql("probing a document row", error))?;
    let document: i64 = statements
        .upsert_document()?
        .query_row(
            params![
                path.as_str(),
                path.suffix_key(),
                path.path_key(),
                i64::try_from(admitting).expect("a segment count fits i64"),
                Option::<&str>::None,
                Option::<u64>::None,
                Option::<&str>::None,
                Option::<&str>::None,
                Option::<u64>::None,
                Option::<&str>::None,
                Option::<&str>::None,
                0,
                generation,
                derived_at,
                exempt,
            ],
            |row| row.get(0),
        )
        .map_err(|error| error::sql("writing an unreadable document", error))?;
    if stood {
        let (removed, _) =
            statements.discard_all_facts(document, "discarding an unreadable document's facts")?;
        tally.fact_rows_discarded += removed;
    } else {
        for trigram in crate::similarity::trigrams(path.stem()) {
            tally.trigram_rows += statements
                .insert_stem_trigram()?
                .execute(params![trigram, document])
                .map_err(|error| error::sql("writing a stem trigram", error))?
                as u64;
        }
    }
    tally.documents_upserted += 1;
    Ok(())
}

/// Delete one document and record its death.
///
/// The delete and the tombstone read one value between them: the hash comes back
/// from the row that goes, and `COALESCE` in the tombstone write is what keeps
/// the hash already recorded where this death has none. [`Change::Death`] states
/// what the tombstone is for and why both of those hold.
fn record_death(
    statements: &mut Statements<'_>,
    generation: i64,
    recorded_at: i64,
    path: &DocumentPath,
    provenance: Provenance,
    tally: &mut Tally,
) -> Result<(), StoreError> {
    let removed: Option<Option<String>> = statements
        .delete_document()?
        .query_row(params![path.as_str()], |row| row.get(0))
        .optional()
        .map_err(|error| error::sql("deleting a document row", error))?;
    if removed.is_some() {
        tally.documents_deleted += 1;
    }
    let last_content_hash = removed.flatten();

    statements
        .record_tombstone()?
        .execute(params![
            path.as_str(),
            last_content_hash,
            provenance.as_str(),
            generation,
            recorded_at,
            path.suffix_key(),
            path.path_key(),
        ])
        .map_err(|error| error::sql("recording a tombstone", error))?;

    tally.tombstones_recorded += 1;
    Ok(())
}

/// Refuse a document whose frame and body do not account for its size.
///
/// A document is its frontmatter block and then its body: `body_offset` is where
/// the body begins and the body runs to the end of the document, so
/// `body_offset` plus the body's length **is** the document's byte length. That
/// holds for every shape the text layer produces — no block, an unclosed block,
/// a byte-order mark, `CRLF` line endings — because the body it reports is a
/// slice of the document that ends where the document does.
///
/// So the three numbers are checkable against each other, and a set of them that
/// does not add up describes no file: a body offset past the end of the document
/// turns every stored span into an offset outside it, and a byte length that
/// disagrees with the body is a size a heal would compare against. This is the
/// one write path for a document row, so it is where the check belongs.
pub(crate) fn refuse_a_document_that_does_not_add_up(
    facts: &DocumentFacts,
) -> Result<(), StoreError> {
    let accounted = facts.body_offset.saturating_add(facts.body.len() as u64);
    if accounted == facts.byte_length {
        return Ok(());
    }
    let widest = |value: u64| usize::try_from(value).unwrap_or(usize::MAX);
    Err(StoreError::Bound {
        what: "the byte length a document's body offset and body account for",
        limit: widest(accounted),
        given: widest(facts.byte_length),
    })
}

/// Refuse a document whose typed field values, or the folds of a key the
/// schema declares `tags` or `link`, were derived under a schema the store
/// does not pin, which is `pinned`.
///
/// **The typed column holds only what the pinned schema derives.** A pin
/// clears it in the pin's own transaction, and the walk refills it under the
/// new schema, so a typed value derived under any other schema — the one the
/// pin replaced, or a declaration read before it — would stand in an order no
/// read names. The pin is read in the transaction the rows are written in, so
/// no pin can land between the comparison and the write.
///
/// The folds of a key the schema declares `tags` or `link` are cleared by a
/// pin with the typed column, so they answer to the same agreement. Rows
/// carrying neither need none: raw text, presence, the raw marker and the tag
/// carrier's fold are a function of the document alone, and a document derived
/// under no declaration, or under a stale one that types none of its keys,
/// writes the typed column as a pin leaves it — empty — for the walk to fill.
pub(crate) fn refuse_typed_values_the_pin_does_not_derive(
    pinned: Option<&str>,
    facts: &DocumentFacts,
) -> Result<(), StoreError> {
    let typed = facts.fields().rows().iter().any(|row| match row {
        FieldRow::Value {
            typed, folded, key, ..
        } => typed.is_some() || (folded.is_some() && key != crate::TAG_CARRIER),
        FieldRow::Presence { .. } => false,
    });
    if !typed || pinned == facts.fields_schema() {
        return Ok(());
    }
    Err(StoreError::UnpinnedDeclaration {
        what: "typed field values were derived",
        derived_under: facts.fields_schema().map(str::to_string),
        pinned: pinned.map(str::to_string),
    })
}

/// Refuse the declaration a changeset's link health is judged under where it
/// was read from a schema the store does not pin, which is `pinned`.
///
/// **Link-health findings are judged under the pinned schema's
/// ambiguity-ignore globs**, and filed under its fingerprint, so a finding
/// judged under another declaration's globs is one a rebuild under the pinned
/// schema would not file — and one a later pin's discard would not reach as
/// the finding it is.
pub(crate) fn refuse_a_declaration_the_store_does_not_pin(
    declared: &ContentModel,
    pinned: Option<&str>,
) -> Result<(), StoreError> {
    if declared.schema() == pinned {
        return Ok(());
    }
    Err(StoreError::UnpinnedDeclaration {
        what: "the declaration a changeset's link health is judged under was read",
        derived_under: declared.schema().map(str::to_string),
        pinned: pinned.map(str::to_string),
    })
}

/// The path one entry is about, which is the subject its findings are recorded
/// under.
fn subject(change: &Change) -> &DocumentPath {
    match change {
        Change::BeneathUnlistable { .. } => {
            unreachable!("a directory range has no document subject")
        }
        Change::Upsert(facts) => &facts.path,
        Change::Death { path, .. }
        | Change::Vacated { path }
        | Change::FileBirth { path }
        | Change::FileDeath { path }
        | Change::Unreadable { path }
        | Change::Named { path } => path,
    }
}

/// Discard the findings recorded about one changed path, and report how many
/// went.
///
/// A seek over `findings_path` rather than a predicate over the table: the
/// discard costs the path's own findings, and it runs once per entry, so a
/// changeset of fifty thousand entries is fifty thousand seeks rather than fifty
/// thousand scans.
///
/// A path named twice discards twice, and the second run finds nothing: the
/// entry ahead of it took the rows, and the caller records what holds now once
/// the whole changeset has committed.
fn store_judged_params(path: &DocumentPath) -> impl Iterator<Item = &str> {
    std::iter::once(path.as_str()).chain(
        crate::health::STORE_JUDGED_KINDS
            .into_iter()
            .map(|kind| kind.as_str()),
    )
}

fn discard_the_subject(
    statement: &mut CachedStatement<'_>,
    path: &DocumentPath,
    directories: &mut BTreeSet<DirectoryPrefix>,
) -> Result<u64, StoreError> {
    request::collect_discarded_directories(statement, params![path.as_str()], directories)
}

/// What a vacated place's discard takes: the content findings its emptied bytes
/// left, and no finding about the path's spelling ([`Change::Vacated`]). It is
/// the subject discard narrowed by kind, so it is the statement
/// [`crate::ExplainedStatement::SubjectDiscard`] reads back for this scope.
const VACATED_DISCARD: DiscardScope<'static> = DiscardScope::Kinds(&[CONTENT_FINDING_KIND]);

/// The kind of a **content finding**: the finding a place's own bytes produce
/// where they do not decode as a document. It is what a vacated place's
/// discard takes, and the one kind a quarantined place's bytes hash stands
/// beside ([`DerivedFinding::bytes_hash`]).
pub const CONTENT_FINDING_KIND: FindingKind = FindingKind::BodyBytesNotUtf8;

/// End the content findings at a place the changeset empties, and report how
/// many went.
///
/// Refused where a document row stands at the place, which includes a row an
/// earlier entry of this changeset wrote: this is the one entry that discards
/// findings without changing a row, so it is the one that could leave a document
/// standing beside nothing said about it.
fn vacate(statements: &mut Statements<'_>, path: &DocumentPath) -> Result<u64, StoreError> {
    let held: bool = statements
        .row_at()?
        .query_row(params![path.as_str()], |row| row.get(0))
        .map_err(|error| error::sql("probing a vacated place for a row", error))?;
    if held {
        return Err(StoreError::VacatedPlaceHoldsRow);
    }
    Ok(statements
        .discard_vacated()?
        .execute(params_from_iter(request::subject_discard_parameters(
            path,
            VACATED_DISCARD,
        )))
        .map_err(|error| error::sql("discarding a vacated place's findings", error))? as u64)
}

/// Discard the findings keyed by every path the changeset writes or kills, and
/// report how many went.
///
/// One equality seek of `finding_paths_path_key` per path, prepared once and
/// run per key. A path key is matched exactly and never as a prefix, so the
/// findings about links to `glossary/x.md` stand through a change to
/// `glossary/x.md/y.md`. The count is findings rather than rows, because a
/// finding the subject axis already took is found gone rather than counted
/// twice.
fn discard_affected_paths(
    statement: &mut CachedStatement<'_>,
    paths: &BTreeSet<PathKey>,
) -> Result<u64, StoreError> {
    let mut discarded = 0_u64;
    for path in paths {
        discarded += statement
            .execute(params![path.as_str()])
            .map_err(|error| error::sql("discarding a path key's findings", error))?
            as u64;
    }
    Ok(discarded)
}

/// Withdraw all content beneath the denied directory with set-wise indexed writes.
fn beneath_unlistable(
    transaction: &Transaction<'_>,
    prefix: &DirectoryPrefix,
    order: StoredPathOrder,
    generation: i64,
    derived_at: i64,
    tally: &mut Tally,
    construction: bool,
) -> Result<(), StoreError> {
    let lower = format!("{}/", prefix.as_str());
    let upper = format!("{}0", prefix.as_str());
    let folded = matches!(order, StoredPathOrder::AsciiCaseInsensitive);
    for statement in [
        WriteStatement::DiscardLinksBeneath,
        WriteStatement::DiscardHeadingsBeneath,
        WriteStatement::DiscardBlocksBeneath,
        WriteStatement::DiscardTagsBeneath,
        WriteStatement::DiscardFieldsBeneath,
    ] {
        tally.fact_rows_discarded += transaction
            .execute(statement.sql(), params![lower, upper, folded])
            .map_err(|error| {
                error::sql("discarding content beneath an unlistable directory", error)
            })? as u64;
    }
    // Quarantine of the spelling is still supported by the held name. Every
    // other finding about these bytes, outgoing links or nested directories ends.
    tally.findings_discarded += request::discard_collecting_directories(
        transaction,
        WriteStatement::DiscardContentBeneath.sql(),
        params![lower, upper, folded],
        &mut tally.directories,
    )?;
    tally.documents_upserted += transaction
        .execute(
            WriteStatement::WithholdDocuments.sql(),
            params![lower, upper, folded, generation, derived_at],
        )
        .map_err(|error| error::sql("withdrawing content beneath an unlistable directory", error))?
        as u64;
    if construction {
        let collation = if folded { "NOCASE" } else { "BINARY" };
        transaction.execute(&format!("DELETE FROM temp.construction_progress WHERE document IN (SELECT id FROM documents WHERE path >= ?1 COLLATE {collation} AND path < ?2 COLLATE {collation})"), params![lower, upper]).map_err(|e| error::sql("withdrawing unlistable progress", e))?;
    }
    // Names did not move, but anchors on the held names must be re-judged.
    let mut statement = transaction
        .prepare(WriteStatement::WithheldPaths.sql())
        .map_err(|error| error::sql("reading withheld names", error))?;
    let paths = statement
        .query_map(params![lower, upper, folded], |row| row.get::<_, String>(0))
        .map_err(|error| error::sql("reading withheld names", error))?;
    for path in paths {
        let path =
            DocumentPath::new(&path.map_err(|error| error::sql("reading withheld names", error))?)?;
        tally
            .affected_classes
            .insert(path.class_key_in(SuffixKey::Comparison));
        tally
            .affected_paths
            .insert(path.path_key_in(SuffixKey::Comparison));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BlockFact, FrontmatterValue, HeadingFact, LinkFact, LinkFamily, Span, TagFact, TagSource,
    };

    #[test]
    fn frontmatter_then_body_rows_equal_an_ordinary_upsert() {
        let root = norn_testkit::scratch::Scratch::new("norn-store-fact-parts");
        let mut store = Store::open_throwaway(
            root.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            crate::DerivationVersion::new(1),
        )
        .expect("store");
        let mut facts = DocumentFacts::new(
            DocumentPath::new("note.md").expect("path"),
            "hash",
            "# Heading\ntext\n",
            15,
        )
        .with_frontmatter(
            Some(FrontmatterValue::Map(vec![(
                "status".into(),
                FrontmatterValue::String("open".into()),
            )])),
            &ContentModel::none(),
        );
        let at = Span {
            line: 1,
            column: 1,
            byte_offset: 0,
        };
        for (field, target) in [
            (Some("first"), "Front"),
            (Some("second"), "Other"),
            (None, "Body"),
            (None, "Last"),
        ] {
            facts.links.push(LinkFact {
                field: field.map(str::to_string),
                family: LinkFamily::Wikilink,
                embed: false,
                protocol: None,
                target: target.into(),
                title: None,
                anchor: None,
                span: field.is_none().then_some(at),
            });
        }
        for source in [
            TagSource::Frontmatter,
            TagSource::Frontmatter,
            TagSource::Body,
            TagSource::Body,
        ] {
            facts.tags.push(TagFact {
                name: "Repeated".into(),
                source,
                span: (source == TagSource::Body).then_some(at),
            });
        }
        facts.headings.push(HeadingFact {
            level: 1,
            text: "Heading".into(),
            reading: "Heading".into(),
            slug: "heading".into(),
            span: at,
            body_offset: 10,
            inside_container: false,
        });
        facts.blocks.push(BlockFact {
            block_id: "id".into(),
            span: Some(at),
        });
        let document = {
            let transaction = store
                .database
                .immediate_transaction("test upsert")
                .expect("transaction");
            let mut statements = Statements::prepare(&transaction).expect("statements");
            upsert(
                &mut statements,
                1,
                0,
                1,
                &facts,
                (1, false),
                &mut Tally::default(),
            )
            .expect("ordinary upsert");
            let document: i64 = transaction
                .query_row("SELECT id FROM documents", [], |row| row.get(0))
                .expect("document id");
            drop(statements);
            transaction.commit().expect("commit");
            document
        };
        let expected = store
            .begin_request()
            .stored_facts(&facts.path)
            .expect("read")
            .expect("facts");
        {
            let transaction = store
                .database
                .immediate_transaction("test content")
                .expect("transaction");
            let mut statements = Statements::prepare(&transaction).expect("statements");
            statements
                .discard_all_facts(document, "clear facts")
                .expect("clear facts");
            insert_fact_rows(
                &mut statements,
                document,
                &facts,
                FactPart::Frontmatter,
                0,
                0,
            )
            .expect("frontmatter rows");
            drop(statements);
            transaction.commit().expect("commit");
        }
        let content = store
            .begin_request()
            .stored_facts(&facts.path)
            .expect("read")
            .expect("facts");
        assert_eq!(content.links.len(), 2);
        assert_eq!(content.tags.len(), 2);
        assert!(content.headings.is_empty() && content.blocks.is_empty());
        assert_eq!(content.fields, expected.fields);
        {
            let transaction = store
                .database
                .immediate_transaction("test structure")
                .expect("transaction");
            let mut statements = Statements::prepare(&transaction).expect("statements");
            insert_fact_rows(&mut statements, document, &facts, FactPart::Body, 2, 2)
                .expect("body rows");
            drop(statements);
            transaction.commit().expect("commit");
        }
        let composed = store
            .begin_request()
            .stored_facts(&facts.path)
            .expect("read")
            .expect("facts");
        assert_eq!(composed, expected);
    }
}
