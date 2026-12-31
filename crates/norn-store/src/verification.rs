//! The store's verification of its own consistency, in two halves.
//!
//! A store has eleven kinds of consistency to lose, and the verification asks
//! after each: the pages themselves, the foreign keys that carry cascade
//! deletion, the full-text index against the column it is an index of, the
//! frontmatter projection against being JSON at all, the closed vocabularies
//! against the values a reader will accept, the rule rows against the
//! findings whose key they copy, the rule sets against the findings citing
//! them (`Checks::rule_sets`: each set's spelling, the fingerprint it is held under,
//! its names against its citers' rule rows, and a set no finding cites), the
//! document and tombstone pillars against each other, each
//! content-quarantined place's hash against the finding it stands beside, and
//! each document's sub-fingerprints against the columns they are hashes of.
//!
//! The third is what an external-content FTS5 table can lose without anything
//! else noticing, which is exactly why the index is maintained by triggers —
//! and it is asked at **rank 1**, which checks the index against
//! `documents.body` rather than only against itself. The fourth is the
//! projection's own claim, checked by the JSON1 reader that will be asked to
//! query it. The fifth closes the gap between "the doctor says healthy" and a
//! read that fails: a value outside a closed vocabulary is damage the reader
//! reports, so the verification has to see it too. The sixth is the copy of a
//! finding's key each rule row carries, which the write takes from the
//! finding's own row and nothing structural keeps equal after it; a rule row
//! that disagrees would page its finding under another kind or place. The
//! seventh holds the names a finding reports, read off its set, equal to the
//! rule rows a validate selects it by. The eighth is the disjointness the
//! `tombstones_clear_on_derive` trigger maintains — nothing structural holds
//! it, so it is checked at rest rather than trusted, the same ruling the
//! vocabularies get. The ninth is the same ruling over the trigger
//! `content_quarantines_end_with_their_finding`: a content-quarantined
//! place's hash stands only beside a content finding at that place, where no
//! document row stands.
//!
//! The tenth is a **recompute at rest**, for the reason the stored suffix key
//! gets one: a sub-fingerprint is a derived column, and every read that would
//! notice one drifting from the column it hashes is a read that has already
//! trusted it. A change-feed consumer triages on these values and fetches
//! nothing where they match, so a body hash that stopped describing its body
//! is a document that stops being re-derived and reports nothing wrong. The
//! check reads one row at a time, so what it costs in memory is one document
//! rather than the table.
//!
//! The eleventh is the index's own config table, which holds the format
//! version FTS5 reads the index under. FTS5 reads that table once per
//! connection and keeps it, so a version it does not accept fails every
//! full-text read as an ordinary "invalid fts5 file format" error, which the
//! driver does not describe as a damaged file, and a connection that read the
//! config before it was damaged keeps answering. The check therefore reads
//! the table's rows directly and holds the `version` row to the one value the
//! store's tables are written with. It checks that row alone: the store never
//! writes another, but it has no list of the rows SQLite may add, so a
//! different row is not called damage here.
//!
//! **The full-text check is a write, and the periodic verification runs it on
//! a copy.** It is an `INSERT` into the index's command column, so it takes
//! the write lock on any connection that runs it. The whole verification a
//! from-zero build closes with ([`crate::Store::verify_integrity`]) runs every
//! check on the store's writer, which that build holds anyway. The periodic
//! verification runs through a [`VerificationSource`] and never holds the
//! writer: the read-only checks over short write-ahead-log snapshots of a
//! read-only connection of its own (releasing between independent checks and
//! sub-fingerprint pages so WAL checkpoints advance), then a `VACUUM INTO`
//! through another read-only connection that writes a copy of the store beside
//! it, and the full-text check on that copy. The copy is the store as one
//! snapshot reads it, so a verdict about the copy's index is a verdict about
//! the store lifetime the copy was taken from.
//!
//! **Every check classifies a failure the one way.** Only a driver error that
//! describes the file's own contents, or a check that finds the contents
//! disagreeing with themselves, is reported as damage; every other failure is
//! the refused operation it was. A verdict of damage is what authorizes
//! discarding the database, so the classification decides which failures
//! schedule a rebuild.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use norn_db::rusqlite::{self, Connection, InterruptHandle};
use norn_wire::{FindingKind, LinkAddressKind, Severity};

use crate::error::{self, StoreError};
use crate::facts::{LinkFamily, Provenance, TagSource};
use crate::hash;
use crate::store::Store;

/// How many virtual-machine steps a verification's statement takes between
/// two readings of its stop mark.
///
/// A stop that lands between the mark's last reading before a statement and
/// the interrupt that follows it would escape both, so the connection reads
/// the mark itself every this many steps. A step is a few nanoseconds of
/// work, so a statement stops within microseconds of the mark being set, and
/// the reading costs nothing a scan would notice.
const STOP_MARK_INTERVAL: i32 = 1_000;

/// How many documents each snapshot of the chunked sub-fingerprint recompute
/// hashes before releasing its WAL read mark so checkpoints can advance.
const SUB_FINGERPRINT_PAGE: usize = 256;

/// Sub-fingerprint recompute query for the first page (in `documents_path` order).
const SUB_FINGERPRINT_FIRST_SQL: &str =
    "SELECT path, body, body_hash, frontmatter, frontmatter_projection_hash
     FROM documents ORDER BY path LIMIT ?1";

/// Sub-fingerprint recompute query for subsequent pages after `path > ?1`.
const SUB_FINGERPRINT_AFTER_SQL: &str =
    "SELECT path, body, body_hash, frontmatter, frontmatter_projection_hash
     FROM documents WHERE path > ?1 ORDER BY path LIMIT ?2";

/// The disjointness check: tombstones standing at a path that holds a
/// document row.
///
/// **It is driven from `documents`.** `CROSS JOIN` fixes the join order in
/// SQLite, so the check steps the live documents once and seeks
/// `tombstones_path` for each, and its cost follows the vault's live
/// documents rather than the deaths the store holds. Left to the planner
/// with no `ANALYZE` data, the join is driven from `tombstones` and probes
/// `documents_path` per death, which measured fourteen times slower on a
/// store holding many more deaths than documents.
pub(crate) const DISJOINTNESS_SQL: &str =
    "SELECT count(*) FROM documents CROSS JOIN tombstones ON tombstones.path = documents.path";

/// What a [`VerificationSource`]'s verification came to.
#[derive(Debug)]
pub enum Verification {
    /// Every check passed: the read-only checks over the store's snapshots,
    /// and the full-text check over a copy of it.
    Sound,
    /// The verification was stopped before it reached a verdict. It says
    /// nothing about the store, damage least of all.
    Interrupted,
    /// A check failed: [`StoreError::Damaged`] where the store's own contents
    /// are wrong, and the refused operation otherwise — the file gone, the
    /// environment refusing an open, another store lifetime at the path, the
    /// copy's directory refusing the copy or a disk too full to hold it.
    Failed(StoreError),
}

/// Where a verification is when it meets a point at which a stop is met, as
/// [`VerificationSource::verify`] hands it to its caller's hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerificationPoint {
    /// Before a statement of the read-only checks. Each independent check
    /// group runs in a short WAL snapshot that closes before the next begins.
    Check,
    /// Before a row the sub-fingerprint recompute reads.
    Row,
    /// Before the copy is written: the read-only checks have passed and
    /// their snapshot is closed.
    Copy,
    /// After the copy is written, before its full-text check.
    CopyCheck,
}

/// Why the checks stopped short of their end.
enum Halt {
    /// The stop mark was set.
    Stopped,
    /// A check failed.
    Failed(StoreError),
}

impl From<StoreError> for Halt {
    fn from(error: StoreError) -> Self {
        Halt::Failed(error)
    }
}

/// The checks of one verification over one connection, with the point a stop
/// is met at: before each statement, and before each row the recompute reads.
struct Checks<'a> {
    connection: &'a Connection,
    mark: Option<&'a StopMark>,
    between: &'a mut dyn FnMut(VerificationPoint),
}

/// A point between two steps of a verification: the caller's hook runs, then
/// a set stop mark ends the verification here.
fn point(
    mark: Option<&StopMark>,
    between: &mut dyn FnMut(VerificationPoint),
    at: VerificationPoint,
) -> Result<(), Halt> {
    between(at);
    match mark {
        Some(mark) if mark.stopped.load(Ordering::SeqCst) => Err(Halt::Stopped),
        _ => Ok(()),
    }
}

/// The FTS5 format version the store's `documents_fts` table is created
/// under, as its config table records it.
const FTS5_FORMAT_VERSION: i64 = 4;

impl Checks<'_> {
    fn point(&mut self) -> Result<(), Halt> {
        point(self.mark, self.between, VerificationPoint::Check)
    }

    /// One `count(*)` the verification asks, behind a point.
    fn count(&mut self, sql: &str, operation: &'static str) -> Result<i64, Halt> {
        self.point()?;
        Ok(self
            .connection
            .query_row(sql, [], |row| row.get(0))
            .map_err(|error| error::sql(operation, error))?)
    }

    /// The full-text config and the database pages check (`PRAGMA integrity_check`).
    fn config_and_pages(&mut self) -> Result<(), Halt> {
        // First, because the page check below reads the full-text index too
        // and, on a connection that has not cached the config, fails on a
        // damaged one with the same unclassified error.
        self.full_text_config()?;

        self.point()?;
        let report: String = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("verify.integrity_check");
            self.connection
                .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .map_err(|error| error::sql("checking database integrity", error))?
        };
        if report != "ok" {
            return Err(StoreError::Damaged { what: report }.into());
        }
        Ok(())
    }

    /// The foreign-key check (`pragma_foreign_key_check`).
    fn foreign_keys(&mut self) -> Result<(), Halt> {
        let orphans = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("verify.foreign_keys");
            self.count(
                "SELECT count(*) FROM pragma_foreign_key_check",
                "checking foreign keys",
            )?
        };
        if orphans != 0 {
            return Err(StoreError::Damaged {
                what: format!("{orphans} rows reference a row that is not there"),
            }
            .into());
        }
        Ok(())
    }

    /// The full-text config, the pages and the foreign keys: the checks the
    /// whole verification asks ahead of the full-text check.
    fn pages_and_keys(&mut self) -> Result<(), Halt> {
        self.config_and_pages()?;
        self.foreign_keys()
    }

    /// The full-text index's config: a `version` row holding the format
    /// version the store's tables are written with. A missing row or any other
    /// value fails every full-text read, and the full-text check reports that
    /// failure as a refused operation, so it is called damage here.
    ///
    /// The value is read untyped, so text or a real where the integer belongs
    /// is a wrong value like any other rather than a conversion the read
    /// refuses.
    ///
    /// It takes no point of its own: it reads a few bytes, so a stop has no
    /// statement here worth interrupting, and the page check that follows
    /// stands at the first point.
    fn full_text_config(&mut self) -> Result<(), Halt> {
        let version: Option<rusqlite::types::Value> = self
            .connection
            .query_row(
                "SELECT v FROM documents_fts_config WHERE k = 'version'",
                [],
                |row| row.get(0),
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })
            .map_err(|error| error::sql("checking the full-text config", error))?;
        if version != Some(rusqlite::types::Value::Integer(FTS5_FORMAT_VERSION)) {
            return Err(StoreError::Damaged {
                what: format!(
                    "the full-text index's config holds version {version:?}, not {FTS5_FORMAT_VERSION}"
                ),
            }
            .into());
        }
        Ok(())
    }

    /// Frontmatter JSON validity and closed column vocabularies.
    fn frontmatter_and_vocabularies(&mut self) -> Result<(), Halt> {
        let unreadable = self.count(
            "SELECT count(*) FROM documents
             WHERE frontmatter IS NOT NULL AND json_valid(frontmatter) = 0",
            "checking the frontmatter projection",
        )?;
        if unreadable != 0 {
            return Err(StoreError::Damaged {
                what: format!(
                    "{unreadable} documents carry a frontmatter projection that is not JSON"
                ),
            }
            .into());
        }

        for (table, column, vocabulary) in [
            (
                "links",
                "family",
                quoted(LinkFamily::ALL.iter().map(|value| value.as_str())),
            ),
            (
                "links",
                "address",
                quoted(LinkAddressKind::ALL.iter().map(|value| value.as_str())),
            ),
            (
                "document_tags",
                "source",
                quoted(TagSource::ALL.iter().map(|value| value.as_str())),
            ),
            (
                "tombstones",
                "provenance",
                quoted(Provenance::ALL.iter().map(|value| value.as_str())),
            ),
            (
                "findings",
                "kind",
                quoted(FindingKind::ALL.iter().map(FindingKind::as_str)),
            ),
            (
                "findings",
                "severity",
                quoted(Severity::ALL.iter().map(Severity::as_str)),
            ),
            (
                "finding_rules",
                "kind",
                quoted(FindingKind::ALL.iter().map(FindingKind::as_str)),
            ),
            (
                "finding_rules",
                "severity",
                quoted(Severity::ALL.iter().map(Severity::as_str)),
            ),
        ] {
            let outside = self.count(
                &format!("SELECT count(*) FROM {table} WHERE {column} NOT IN ({vocabulary})"),
                "checking a closed vocabulary",
            )?;
            if outside != 0 {
                return Err(StoreError::Damaged {
                    what: format!(
                        "{outside} rows hold a `{table}.{column}` outside the values this schema \
                         writes"
                    ),
                }
                .into());
            }
        }
        Ok(())
    }

    /// Findings-to-`finding_rules` key alignment and `rule_sets` consistency
    /// (must share one snapshot).
    fn findings_and_rule_sets(&mut self) -> Result<(), Halt> {
        // A rule row carries its finding's key so a validate by rule seeks it
        // in the findings' order; a copy that disagrees with its finding
        // would page that finding under another kind, severity or place.
        let strayed = self.count(
            "SELECT count(*) FROM finding_rules AS fr JOIN findings AS f ON f.id = fr.finding
             WHERE fr.vault_schema_fingerprint IS NOT f.vault_schema_fingerprint
                OR fr.kind IS NOT f.kind OR fr.severity IS NOT f.severity
                OR fr.path IS NOT f.path OR fr.position IS NOT f.position",
            "checking the rules findings cite",
        )?;
        if strayed != 0 {
            return Err(StoreError::Damaged {
                what: format!("{strayed} rule rows disagree with the finding they cite a rule of"),
            }
            .into());
        }
        self.rule_sets()
    }

    /// Pillar disjointness (`documents` vs `tombstones`) and content-quarantine
    /// finding alignment (must share one snapshot).
    fn pillars_and_quarantines(&mut self) -> Result<(), Halt> {
        let undead = self.count(DISJOINTNESS_SQL, "checking the pillars are disjoint")?;
        if undead != 0 {
            return Err(StoreError::Damaged {
                what: format!("{undead} tombstones stand at a path that holds a document row"),
            }
            .into());
        }

        let unfounded = self.count(
            &format!(
                "SELECT count(*) FROM content_quarantines
                 WHERE EXISTS (SELECT 1 FROM documents WHERE documents.path = content_quarantines.path)
                    OR NOT EXISTS (
                        SELECT 1 FROM findings
                        WHERE findings.path = content_quarantines.path AND findings.kind = '{}'
                    )",
                crate::increment::CONTENT_FINDING_KIND.as_str()
            ),
            "checking each quarantined hash's finding",
        )?;
        if unfounded != 0 {
            return Err(StoreError::Damaged {
                what: format!(
                    "{unfounded} quarantined hashes stand without their content finding or beside \
                     a document row"
                ),
            }
            .into());
        }
        Ok(())
    }

    /// The read-only checks the whole verification asks after the full-text
    /// check.
    fn rows(&mut self) -> Result<(), Halt> {
        self.frontmatter_and_vocabularies()?;
        self.findings_and_rule_sets()?;
        self.pillars_and_quarantines()?;
        self.recompute_the_sub_fingerprints()
    }

    /// Hold every copy of a finding's rules equal to the one the wire reports.
    ///
    /// A finding's rules are the set its row cites, read back off the set's
    /// spelling; `finding_rules` holds them a second time, one row per rule,
    /// for a validate selecting by rule to seek. Nothing structural keeps the
    /// two equal after the write, so each way they can come apart is damage
    /// here: a spelling that is no set this crate wrote — not JSON, empty, out
    /// of order, named twice or spelled other than canonically — a set held
    /// under another fingerprint than a finding citing it, and a finding whose
    /// rule rows are not exactly the names of its set, which includes rule rows
    /// for a finding citing no set and a set's name with no row. And a set no
    /// finding cites, which `findings_collect_rule_set` deletes with its last
    /// citer, so only a write out of band leaves one standing.
    fn rule_sets(&mut self) -> Result<(), Halt> {
        let unreadable = self.count(
            "SELECT count(*) FROM rule_sets WHERE json_valid(rules) = 0",
            "checking the rule sets' spellings",
        )?;
        if unreadable != 0 {
            return Err(StoreError::Damaged {
                what: format!("{unreadable} rule sets are spelled as something other than JSON"),
            }
            .into());
        }
        self.point()?;
        crate::counters::count_prepare_uncached();
        let walked = self
            .connection
            .prepare(&format!(
                "SELECT rs.id, {} FROM rule_sets AS rs
                 LEFT JOIN json_each(rs.rules) AS j ORDER BY rs.id",
                crate::rule_set::walked_columns("rs", "j")
            ))
            .and_then(|mut read| {
                read.query_map([], |row| crate::rule_set::walked(row, 0, 1))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|error| error::sql("reading the rule sets", error))?;
        crate::rule_set::owned_sets(walked)?;

        let elsewhere = self.count(
            "SELECT count(*) FROM findings AS f JOIN rule_sets AS rs ON rs.id = f.rule_set
             WHERE rs.vault_schema_fingerprint IS NOT f.vault_schema_fingerprint",
            "checking the fingerprint a rule set is held under",
        )?;
        if elsewhere != 0 {
            return Err(StoreError::Damaged {
                what: format!(
                    "{elsewhere} findings cite a rule set held under another fingerprint"
                ),
            }
            .into());
        }

        let unheld = self.count(
            "SELECT count(*) FROM finding_rules AS fr JOIN findings AS f ON f.id = fr.finding
             WHERE NOT EXISTS (
                 SELECT 1 FROM rule_sets AS rs, json_each(rs.rules) AS j
                 WHERE rs.id = f.rule_set AND j.value = fr.rule
             )",
            "checking the rule rows against their finding's set",
        )?;
        let unrowed = self.count(
            "SELECT count(*) FROM findings AS f JOIN rule_sets AS rs ON rs.id = f.rule_set,
                 json_each(rs.rules) AS j
             WHERE NOT EXISTS (
                 SELECT 1 FROM finding_rules AS fr WHERE fr.finding = f.id AND fr.rule = j.value
             )",
            "checking a finding's set against its rule rows",
        )?;
        if unheld + unrowed != 0 {
            return Err(StoreError::Damaged {
                what: format!(
                    "{unheld} rule rows name a rule their finding's rule set does not hold, and \
                     {unrowed} rules a finding's set holds have no rule row"
                ),
            }
            .into());
        }

        let uncited = self.count(
            "SELECT count(*) FROM rule_sets AS rs
             WHERE NOT EXISTS (SELECT 1 FROM findings AS f WHERE f.rule_set = rs.id)",
            "checking every rule set is cited",
        )?;
        if uncited != 0 {
            return Err(StoreError::Damaged {
                what: format!("{uncited} rule sets stand that no finding cites"),
            }
            .into());
        }
        Ok(())
    }

    /// Recompute one bounded page of sub-fingerprints in `documents_path`
    /// order, one row at a time so memory stays O(one document). Returns
    /// `Some(last_path)` when a full page was read and another page may follow.
    fn recompute_sub_fingerprint_page(
        &mut self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Option<String>, Halt> {
        let operation = "recomputing a document's sub-fingerprints";
        let mut statement = match after {
            None => self
                .connection
                .prepare_cached(SUB_FINGERPRINT_FIRST_SQL)
                .map_err(|error| error::sql(operation, error))?,
            Some(_) => self
                .connection
                .prepare_cached(SUB_FINGERPRINT_AFTER_SQL)
                .map_err(|error| error::sql(operation, error))?,
        };
        crate::counters::count_prepare_cached();
        let mut rows = match after {
            None => statement.query(norn_db::rusqlite::params![limit as i64]),
            Some(cursor) => statement.query(norn_db::rusqlite::params![cursor, limit as i64]),
        }
        .map_err(|error| error::sql(operation, error))?;
        let read = |row: &rusqlite::Row<'_>| -> rusqlite::Result<RecomputedRow> {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        };
        let mut seen = 0usize;
        let mut last_path = None;
        while let Some(row) = rows.next().map_err(|error| error::sql(operation, error))? {
            seen += 1;
            let (path, body, body_hash, frontmatter, projection_hash) =
                read(row).map_err(|error| error::sql(operation, error))?;
            if let Some(body) = body {
                point(self.mark, self.between, VerificationPoint::Row)?;
                let body_agrees = body_hash
                    .as_deref()
                    .is_some_and(|recorded| hash::sub_fingerprint(&body) == recorded);
                if !body_agrees {
                    return Err(StoreError::Damaged {
                        what: format!(
                            "`{path}` records a body hash its stored body does not produce"
                        ),
                    }
                    .into());
                }
                let agrees = match (&frontmatter, &projection_hash) {
                    (None, None) => true,
                    (Some(projection), Some(recorded)) => {
                        hash::sub_fingerprint(projection) == *recorded
                    }
                    // The `CHECK` on the table refuses this pair, so reaching it is
                    // damage rather than a shape a write produces.
                    (Some(_), None) | (None, Some(_)) => false,
                };
                if !agrees {
                    return Err(StoreError::Damaged {
                        what: format!(
                            "`{path}` records a frontmatter projection hash its stored projection \
                             does not produce"
                        ),
                    }
                    .into());
                }
            }
            last_path = Some(path);
        }
        Ok((seen == limit).then_some(last_path).flatten())
    }

    /// Recompute every document's sub-fingerprints from the columns they are
    /// hashes of, and report the first row that disagrees (whole-connection
    /// path used by `Store::verify_integrity`).
    fn recompute_the_sub_fingerprints(&mut self) -> Result<(), Halt> {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("verify.sub_fingerprints");
        self.point()?;
        let mut after: Option<String> = None;
        loop {
            match self.recompute_sub_fingerprint_page(after.as_deref(), SUB_FINGERPRINT_PAGE)? {
                Some(next) => after = Some(next),
                None => return Ok(()),
            }
        }
    }
}

/// One row the sub-fingerprint recompute reads: the path a failure names, then
/// each hashed column beside the hash it has to produce.
type RecomputedRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn quoted<'a>(values: impl Iterator<Item = &'a str>) -> String {
    values
        .map(|value| format!("'{value}'"))
        .collect::<Vec<String>>()
        .join(", ")
}

/// The whole verification on the store's writer: the pages and the foreign
/// keys, the full-text check, then the rest of the read-only checks.
pub(crate) fn whole(connection: &Connection) -> Result<(), StoreError> {
    let mut nothing = |_| {};
    let mut checks = Checks {
        connection,
        mark: None,
        between: &mut nothing,
    };
    let checked = checks
        .pages_and_keys()
        .and_then(|()| full_text(connection).map_err(Halt::from))
        .and_then(|()| checks.rows());
    match checked {
        Ok(()) => Ok(()),
        Err(Halt::Failed(error)) => Err(error),
        Err(Halt::Stopped) => unreachable!("a verification with no stop mark was stopped"),
    }
}

/// The full-text check: the index against `documents.body`, at rank 1.
///
/// **It is a write**, so it fails where the database cannot be written to at
/// all. Only the driver saying the index disagrees with what it indexes is
/// damage; any other failure is the refused operation.
pub(crate) fn full_text(connection: &Connection) -> Result<(), StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("verify.fts_check");
    connection
        .execute(
            "INSERT INTO documents_fts(documents_fts, rank) VALUES ('integrity-check', 1)",
            [],
        )
        .map(|_| ())
        .map_err(|error| {
            if norn_db::is_damaged(&error) {
                StoreError::Damaged {
                    what: format!(
                        "the full-text index disagrees with the documents it indexes: {error}"
                    ),
                }
            } else {
                error::sql("checking the full-text index", error)
            }
        })
}

impl Store {
    /// Mint the source this store lifetime's periodic verification runs
    /// through.
    ///
    /// **The mint opens no database and runs no SQL**, as the feed source's
    /// mint does, so it can run wherever the store is held. Its connections
    /// open when [`VerificationSource::verify`] runs, read-only, bound to this
    /// store's epoch, and close before it returns. The source holds nothing of
    /// the store itself, so the writer is never borrowed by it.
    pub fn verification_source(&self) -> VerificationSource {
        let path = self.database.path().to_path_buf();
        VerificationSource {
            copy: verification_copy(&path),
            path,
            epoch: self.epoch().to_string(),
            mark: Arc::new(StopMark::default()),
        }
    }
}

/// Where the verification of the store at `store` writes its copy: beside the
/// store, in the directory that holds it, so the copy is on the store's own
/// machine and filesystem and never in the vault.
pub(crate) fn verification_copy(store: &Path) -> PathBuf {
    store.with_extension("verification-copy")
}

/// One store lifetime's periodic verification: a source that opens its
/// read-only connections when it verifies, outside every read budget, and
/// closes them when the verification returns.
///
/// **An establishment against another store lifetime is refused**, as a feed
/// source's is, so a source that outlived the store it was minted from — the
/// file discarded and built again at the same path — reaches no verdict
/// about the new one.
///
/// **It can be stopped from another thread** through its
/// [`VerificationStop`]: a stopped verification reaches no verdict. The stop
/// is the store lifetime's retirement mark; a source is minted per lifetime,
/// so a stop is never undone.
///
/// The database file it reads is not reachable from it, for the reason
/// [`crate::SnapshotReader`] gives.
pub struct VerificationSource {
    path: PathBuf,
    copy: PathBuf,
    epoch: String,
    mark: Arc<StopMark>,
}

impl std::fmt::Debug for VerificationSource {
    /// The epoch and whether it is stopped; never the path.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VerificationSource")
            .field("epoch", &self.epoch)
            .field("stopped", &self.mark.stopped.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// A verification's stop: the mark it reads, and the interrupt of the
/// connection it runs on while one is open.
#[derive(Default)]
struct StopMark {
    stopped: AtomicBool,
    /// The interrupt of the verification's open connection, set while one is
    /// open and taken back before it closes. A leaf lock: held only to set,
    /// take or fire the handle.
    interrupt: Mutex<Option<InterruptHandle>>,
}

impl StopMark {
    fn interrupt(&self) -> std::sync::MutexGuard<'_, Option<InterruptHandle>> {
        self.interrupt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// Install the stop check through the sealed database handle.
fn arm<'a>(mark: &'a Arc<StopMark>, database: &mut norn_db::Database) -> Result<Armed<'a>, Halt> {
    let reading = Arc::clone(mark);
    database
        .interrupt_when(STOP_MARK_INTERVAL, move || reading.stopped())
        .map_err(|error| error::sql("arming the verification's stop", error))?;
    arm_interrupt(mark, database.connection())
}

/// The writable scratch copy has no database handle.
fn arm_copy<'a>(mark: &'a Arc<StopMark>, connection: &mut Connection) -> Result<Armed<'a>, Halt> {
    let reading = Arc::clone(mark);
    connection
        .progress_handler(STOP_MARK_INTERVAL, Some(move || reading.stopped()))
        .map_err(|error| error::sql("arming the verification's stop", error))?;
    arm_interrupt(mark, connection)
}

/// Check the mark under the interrupt's lock, so a stop is either met here
/// or finds the handle. The progress check covers statements begun later.
fn arm_interrupt<'a>(mark: &'a StopMark, connection: &Connection) -> Result<Armed<'a>, Halt> {
    let mut interrupt = mark.interrupt();
    if mark.stopped() {
        return Err(Halt::Stopped);
    }
    *interrupt = Some(connection.get_interrupt_handle());
    Ok(Armed(mark))
}

/// Takes a connection's interrupt back out of the stop mark before the
/// connection closes, on every way out.
struct Armed<'a>(&'a StopMark);

impl Drop for Armed<'_> {
    fn drop(&mut self) {
        *self.0.interrupt() = None;
    }
}

/// The verification's copy of the store, removed with its journal files on
/// every way out of the verification that wrote it: a verdict, a refusal, a
/// stop and an unwind alike.
struct ScratchCopy<'a>(&'a Path);

impl<'a> ScratchCopy<'a> {
    /// Clear `path` for a copy: a copy a crash left there is removed first,
    /// so the copy written is the one this verification takes. A removal the
    /// environment refuses is the refused operation.
    fn clear(path: &'a Path) -> Result<Self, Halt> {
        norn_db::remove_database(path).map_err(StoreError::from)?;
        Ok(ScratchCopy(path))
    }
}

impl Drop for ScratchCopy<'_> {
    fn drop(&mut self) {
        let _ = norn_db::remove_database(self.0);
    }
}

/// The handle that stops a [`VerificationSource`]'s verification from
/// another thread.
#[derive(Clone)]
pub struct VerificationStop(Arc<StopMark>);

impl std::fmt::Debug for VerificationStop {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VerificationStop")
            .field("stopped", &self.0.stopped())
            .finish()
    }
}

impl VerificationStop {
    /// Stop the verification, whatever it is doing, and every one after it.
    ///
    /// **The mark is set first, then the statement in flight is
    /// interrupted** — a read-only check, the copy or the copy's full-text
    /// check. A verification reads the mark at each of its points, and each
    /// of its connections reads it every few thousand steps of a statement,
    /// so a statement that starts between the verification's last reading and
    /// the interrupt is stopped too. The verification returns
    /// [`Verification::Interrupted`] within one such interval, or one
    /// document's recompute, of this call.
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        if let Some(handle) = self.0.interrupt().as_ref() {
            handle.interrupt();
        }
    }

    /// Whether this verification has been stopped.
    pub fn is_stopped(&self) -> bool {
        self.0.stopped()
    }
}

impl VerificationSource {
    /// The store lifetime this source was minted from.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// The handle that stops this source's verification.
    pub fn stop_handle(&self) -> VerificationStop {
        VerificationStop(Arc::clone(&self.mark))
    }

    /// Remove a copy a verification of this store left behind, as a crash
    /// leaves one: the clearing an attach runs. A verification clears the
    /// copy's place itself before it writes, so this is cleanup and never a
    /// precondition.
    pub fn discard_copy(&self) -> Result<(), StoreError> {
        Ok(norn_db::remove_database(&self.copy)?)
    }

    /// Run every check of the verification without holding the store's
    /// writer, and report the first failure.
    ///
    /// 1. The read-only checks, in the whole verification's order, over short
    ///    snapshots of a read-only connection of the source's own, releasing
    ///    between independent checks and sub-fingerprint chunks so WAL
    ///    checkpoints can advance.
    /// 2. A `VACUUM INTO` through a second read-only connection, which writes
    ///    a copy of the store, as one snapshot reads it, beside the store.
    /// 3. The full-text check on the copy, through a connection to the copy
    ///    alone.
    ///
    /// `between` runs at each point a stop is met, and says which: before
    /// each read-only check and each row the recompute reads, before the copy
    /// and before the copy's check.
    ///
    /// The connections open here and close before this returns, and the copy
    /// is removed on every way out, an unwind included. The file gone, the
    /// environment refusing an open, another store lifetime at the path and a
    /// copy its directory or disk refused are refusals, never damage. A
    /// `VACUUM INTO` the store's own contents fail is damage, and so is a
    /// copy's index that disagrees with the copy's documents: the copy is
    /// what the store held. A stop, wherever it lands, is
    /// [`Verification::Interrupted`], whatever the checks had found.
    pub fn verify(&self, mut between: impl FnMut(VerificationPoint)) -> Verification {
        if self.mark.stopped() {
            return Verification::Interrupted;
        }
        let checked = self
            .read_only_checks(&mut between)
            .and_then(|()| self.full_text_on_a_copy(&mut between));
        if self.mark.stopped() {
            return Verification::Interrupted;
        }
        match checked {
            Ok(()) => Verification::Sound,
            Err(Halt::Stopped) => Verification::Interrupted,
            Err(Halt::Failed(error)) => Verification::Failed(error),
        }
    }

    /// Refuse `database` where it is another store lifetime than the one the
    /// source was minted from.
    fn same_lifetime(&self, database: &norn_db::Database) -> Result<(), Halt> {
        if database.epoch() == self.epoch {
            return Ok(());
        }
        Err(StoreError::Sql {
            operation: "opening a verification source",
            condition: None,
            message: "the store at the source's path is another lifetime than the source was \
                      minted from"
                .to_string(),
        }
        .into())
    }

    /// Run one independent read-only check step inside a short WAL snapshot,
    /// releasing the snapshot immediately afterward so WAL checkpoints advance
    /// between checks.
    fn in_snapshot<T>(
        &self,
        database: &mut norn_db::Database,
        between: &mut dyn FnMut(VerificationPoint),
        run: impl FnOnce(&mut Checks<'_>) -> Result<T, Halt>,
    ) -> Result<T, Halt> {
        database.open_snapshot().map_err(StoreError::from)?;
        let mut checks = Checks {
            connection: database.connection(),
            mark: Some(&self.mark),
            between,
        };
        let result = run(&mut checks);
        crate::counters::observe_verification_wal_bytes(norn_db::wal_bytes(&self.path));
        let closed = database.close_snapshot().map_err(StoreError::from);
        match (result, closed) {
            (Err(halt), _) => Err(halt),
            (Ok(_), Err(error)) => Err(error.into()),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    /// The read-only checks on a connection of their own, releasing and
    /// re-establishing WAL snapshots between independent checks and between
    /// bounded chunks of sub-fingerprint recomputation so concurrent writers
    /// can checkpoint the WAL without being pinned for the whole pass.
    fn read_only_checks(&self, between: &mut dyn FnMut(VerificationPoint)) -> Result<(), Halt> {
        #[cfg(feature = "induced-failure")]
        let _timing = norn_db::profiling::span("verify.read_only");
        crate::counters::observe_verification_wal_bytes(norn_db::wal_bytes(&self.path));
        let mut database =
            norn_db::open_read_only_to_verify(&self.path).map_err(StoreError::from)?;
        self.same_lifetime(&database)?;
        let armed = arm(&self.mark, &mut database)?;
        let checked = (|| -> Result<(), Halt> {
            self.in_snapshot(&mut database, between, |checks| checks.config_and_pages())?;
            self.in_snapshot(&mut database, between, |checks| checks.foreign_keys())?;
            self.in_snapshot(&mut database, between, |checks| {
                checks.frontmatter_and_vocabularies()
            })?;
            self.in_snapshot(&mut database, between, |checks| {
                checks.findings_and_rule_sets()
            })?;
            self.in_snapshot(&mut database, between, |checks| {
                checks.pillars_and_quarantines()
            })?;
            #[cfg(feature = "induced-failure")]
            let _sub_timing = norn_db::profiling::span("verify.sub_fingerprints");
            point(Some(&self.mark), between, VerificationPoint::Check)?;
            let mut after: Option<String> = None;
            loop {
                let next = self.in_snapshot(&mut database, between, |checks| {
                    checks.recompute_sub_fingerprint_page(after.as_deref(), SUB_FINGERPRINT_PAGE)
                })?;
                match next {
                    Some(cursor) => after = Some(cursor),
                    None => break,
                }
            }
            Ok(())
        })();
        drop(armed);
        checked
    }

    /// Copy the store beside itself through a read-only connection, and run
    /// the full-text check on the copy.
    fn full_text_on_a_copy(&self, between: &mut dyn FnMut(VerificationPoint)) -> Result<(), Halt> {
        point(Some(&self.mark), between, VerificationPoint::Copy)?;
        let copy = ScratchCopy::clear(&self.copy)?;
        {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_db::profiling::span("verify.vacuum_into");
            let mut source =
                norn_db::open_read_only_to_copy(&self.path, copy.0).map_err(StoreError::from)?;
            self.same_lifetime(&source)?;
            let armed = arm(&self.mark, &mut source)?;
            source.copy_into(copy.0).map_err(StoreError::from)?;
            crate::counters::observe_verification_wal_bytes(norn_db::wal_bytes(&self.path));
            drop(armed);
        }
        point(Some(&self.mark), between, VerificationPoint::CopyCheck)?;
        let mut connection = match norn_db::connect(copy.0).map_err(StoreError::from)? {
            norn_db::Attempt::Connected(connection) => connection,
            norn_db::Attempt::Unreadable { detail } => {
                // The copy was just written, so a copy that reads as no
                // database is the disk refusing it rather than the store's
                // contents: those were read whole to write it.
                return Err(StoreError::Sql {
                    operation: "opening the verification's copy",
                    condition: None,
                    message: detail,
                }
                .into());
            }
        };
        let armed = arm_copy(&self.mark, &mut connection)?;
        // The copy's verdict stands for the store because `VACUUM INTO` keeps
        // every rowid this check compares: `documents` keys its rowid as `id`,
        // the index's content rowid, and each FTS5 shadow table keys its rows
        // explicitly or is `WITHOUT ROWID`. A schema change that dropped the
        // rowid alias would let the copy renumber documents under an index
        // that still names the old rowids, so it must move this check back
        // onto the store. Page damage does not survive the rewrite; the
        // snapshot's `integrity_check` is what meets it.
        let checked = full_text(&connection);
        drop(armed);
        drop(connection);
        drop(copy);
        Ok(checked?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The disjointness check steps the documents and seeks the deaths.**
    /// A store holding many more deaths than documents is what the death
    /// prune exists to stop growing, so the check's cost has to follow the
    /// documents: the outer loop reads `documents` through an index, and each
    /// document seeks `tombstones_path` by its path. Neither table is read
    /// row by row and nothing sorts.
    #[test]
    fn the_disjointness_check_is_driven_from_the_documents() {
        use crate::{DerivationVersion, StoredPathOrder};
        let scratch = norn_testkit::scratch::Scratch::new("disjointness-plan");
        let store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let plan = store.database.emitted_plan(DISJOINTNESS_SQL, []).unwrap();
        let details: Vec<&str> = plan.steps.iter().map(|step| step.detail.as_str()).collect();
        assert_eq!(details.len(), 2, "{details:?}");
        assert!(
            details[0].starts_with("SCAN documents USING COVERING INDEX "),
            "the check is not driven from the documents' index: {details:?}"
        );
        assert_eq!(
            details[1], "SEARCH tombstones USING COVERING INDEX tombstones_path (path=?)",
            "each document does not seek its death by path: {details:?}"
        );
    }

    /// **The chunked sub-fingerprint query walks `documents_path` in order
    /// without a temporary B-tree.**
    #[test]
    fn sub_fingerprint_pages_walk_documents_path_without_temp_btree() {
        use crate::{DerivationVersion, StoredPathOrder};
        let scratch = norn_testkit::scratch::Scratch::new("sub-fingerprint-plan");
        let store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let first = store
            .database
            .emitted_plan(
                SUB_FINGERPRINT_FIRST_SQL,
                norn_db::rusqlite::params![256_i64],
            )
            .unwrap();
        let first_details: Vec<&str> = first
            .steps
            .iter()
            .map(|step| step.detail.as_str())
            .collect();
        assert_eq!(
            first_details,
            vec!["SCAN documents USING INDEX documents_path"],
            "{first_details:?}"
        );
        let after = store
            .database
            .emitted_plan(
                SUB_FINGERPRINT_AFTER_SQL,
                norn_db::rusqlite::params!["a.md", 256_i64],
            )
            .unwrap();
        let after_details: Vec<&str> = after
            .steps
            .iter()
            .map(|step| step.detail.as_str())
            .collect();
        assert_eq!(
            after_details,
            vec!["SEARCH documents USING INDEX documents_path (path>?)"],
            "{after_details:?}"
        );
    }

    /// **The connection reads the mark itself.** A statement that starts
    /// after the mark is set, past every point the verification reads it at,
    /// is stopped by the connection's own reading of it before it ends.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: a connection with no file behind it.
    fn a_statement_begun_after_the_mark_is_set_is_stopped_by_the_connection() {
        let mut connection = Connection::open_in_memory().unwrap();
        let mark = Arc::new(StopMark::default());
        let armed =
            arm_copy(&mark, &mut connection).unwrap_or_else(|_| panic!("a mark nothing set"));
        assert_reads_stop_mark(&mark, &connection);
        drop(armed);
    }

    #[test]
    fn a_sealed_verification_reader_also_stops_inside_a_statement() {
        use crate::{DerivationVersion, StoredPathOrder};
        let scratch = norn_testkit::scratch::Scratch::new("verification-progress");
        let store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let mut database = norn_db::open_read_only_to_verify(store.database.path()).unwrap();
        let mark = Arc::new(StopMark::default());
        let armed = arm(&mark, &mut database).unwrap_or_else(|_| panic!("a mark nothing set"));
        assert_reads_stop_mark(&mark, database.connection());
        drop(armed);
    }

    fn assert_reads_stop_mark(mark: &StopMark, connection: &Connection) {
        let counted = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n \
                       WHERE i < 1000000) SELECT count(*) FROM n";
        let all: i64 = connection.query_row(counted, [], |row| row.get(0)).unwrap();
        assert_eq!(all, 1_000_000);

        // The mark alone, with no interrupt fired: what stops the statement
        // is the connection's own reading of it.
        mark.stopped.store(true, Ordering::SeqCst);
        let error = connection
            .query_row(counted, [], |row| row.get::<_, i64>(0))
            .expect_err("a statement begun after the stop");
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::OperationInterrupted),
            "{error:?}"
        );
    }
}
