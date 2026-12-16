//! Disk-backed ordering for opaque observations of one rolling walk.

use super::*;

/// Fixed batch width for clearing superseded keys from `temp.rolling_revisit`
/// in one cached primary-key `DELETE` statement.
const REVISIT_CLEAR_BATCH: usize = 64;

const DELETE_REVISIT_BATCH_SQL: &str = "DELETE FROM temp.rolling_revisit WHERE key IN (\
    ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,\
    ?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,\
    ?33,?34,?35,?36,?37,?38,?39,?40,?41,?42,?43,?44,?45,?46,?47,?48,\
    ?49,?50,?51,?52,?53,?54,?55,?56,?57,?58,?59,?60,?61,?62,?63,?64)";

fn has_revisit_rows(tx: &rusqlite::Connection) -> Result<bool, StoreError> {
    tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM temp.rolling_revisit)")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get(0)))
        .map_err(|error| error::sql("checking walk revisit table", error))
}

/// Clear up to `REVISIT_CLEAR_BATCH` superseded normal keys from
/// `temp.rolling_revisit` in one cached statement, returning the deleted count.
/// Unused parameter slots bind `NULL`, which never matches `key NOT NULL`.
fn flush_revisit_clears(
    tx: &rusqlite::Connection,
    keys: &mut Vec<&[u8]>,
) -> Result<usize, StoreError> {
    debug_assert!(!keys.is_empty() && keys.len() <= REVISIT_CLEAR_BATCH);
    let mut padded: [Option<&[u8]>; REVISIT_CLEAR_BATCH] = [None; REVISIT_CLEAR_BATCH];
    for (slot, key) in padded.iter_mut().zip(keys.iter().copied()) {
        *slot = Some(key);
    }
    let deleted = tx
        .prepare_cached(DELETE_REVISIT_BATCH_SQL)
        .and_then(|mut stmt| stmt.execute(rusqlite::params_from_iter(padded)))
        .map_err(|error| error::sql("clearing superseded walk revisits", error))?;
    keys.clear();
    Ok(deleted)
}

/// One path-order key and the opaque name observation stored under it.
pub type InventoryEntry = (Vec<u8>, Vec<u8>);

/// Opaque ordered observations, held in SQLite's disk-backed temporary
/// database rather than the lane-1 schema. They do not change its generation
/// or fingerprint and disappear when the writer connection closes.
impl Request<'_> {
    /// A full recovery supersedes an incomplete background inventory.
    pub fn reset_inventory(&mut self) -> Result<(), StoreError> {
        self.store
            .connection()
            .execute_batch(
                "DROP TABLE IF EXISTS temp.rolling_inventory;
                 DROP TABLE IF EXISTS temp.rolling_revisit;
                 DROP TABLE IF EXISTS temp.rolling_account;",
            )
            .map_err(|error| error::sql("discarding a superseded walk inventory", error))?;
        Ok(())
    }

    pub fn prepare_inventory(&mut self) -> Result<(), StoreError> {
        let connection = self.store.connection();
        connection
            .execute_batch(crate::death_prune::TEMPORARY_STORAGE)
            .map_err(|error| error::sql("preparing the rolling inventory", error))?;
        connection
            .execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS rolling_inventory (
                     key BLOB PRIMARY KEY NOT NULL, value BLOB NOT NULL
                 ) WITHOUT ROWID;
                 CREATE TEMP TABLE IF NOT EXISTS rolling_revisit (
                     key BLOB PRIMARY KEY NOT NULL, value BLOB NOT NULL
                 ) WITHOUT ROWID;
                 CREATE TEMP TABLE IF NOT EXISTS rolling_account (
                     path TEXT PRIMARY KEY NOT NULL, flags INTEGER NOT NULL
                 ) WITHOUT ROWID;",
            )
            .map_err(|error| error::sql("preparing the rolling inventory", error))?;
        Ok(())
    }

    pub fn inventory_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), StoreError> {
        self.inventory_record_batch(&[(key, value, false)])
    }

    /// Insert one slice's inventoried records into the temporary inventory
    /// tables in a single transaction, also recording entries tagged
    /// `needs_revisit` in `temp.rolling_revisit`.
    pub fn inventory_record_batch(
        &mut self,
        records: &[(&[u8], &[u8], bool)],
    ) -> Result<(), StoreError> {
        if records.is_empty() {
            return Ok(());
        }
        let tx = self
            .store
            .database
            .deferred_transaction("beginning a walk inventory batch")?;
        {
            let mut has_revisit = has_revisit_rows(&tx)?;
            let mut insert_inv = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO temp.rolling_inventory (key, value) VALUES (?1, ?2)",
                )
                .map_err(|error| error::sql("preparing walk inventory insert", error))?;
            let mut insert_revisit = None;
            // Batch normal observations that may supersede an earlier revisit
            // key into fixed-width 64-key primary-key deletes so one revisit
            // row does not add a per-row DELETE for every subsequent normal
            // file on a mostly clean vault.
            let mut clear_keys: Vec<&[u8]> = Vec::new();
            for &(key, value, needs_revisit) in records {
                insert_inv
                    .execute(params![key, value])
                    .map_err(|error| error::sql("ordering a walk observation", error))?;
                if needs_revisit {
                    if !clear_keys.is_empty() {
                        flush_revisit_clears(&tx, &mut clear_keys)?;
                    }
                    let stmt = match &mut insert_revisit {
                        Some(stmt) => stmt,
                        None => insert_revisit.insert(
                            tx.prepare_cached(
                                "INSERT OR REPLACE INTO temp.rolling_revisit (key, value) VALUES (?1, ?2)",
                            )
                            .map_err(|error| {
                                error::sql("preparing walk revisit insert", error)
                            })?,
                        ),
                    };
                    stmt.execute(params![key, value])
                        .map_err(|error| error::sql("tagging a walk revisit observation", error))?;
                    has_revisit = true;
                } else if has_revisit {
                    clear_keys.push(key);
                    if clear_keys.len() == REVISIT_CLEAR_BATCH
                        && flush_revisit_clears(&tx, &mut clear_keys)? > 0
                    {
                        has_revisit = has_revisit_rows(&tx)?;
                    }
                }
            }
            if !clear_keys.is_empty() {
                flush_revisit_clears(&tx, &mut clear_keys)?;
            }
        }
        tx.commit()
            .map_err(|error| error::sql("committing a walk inventory batch", error))?;
        Ok(())
    }

    /// Tag entries discovered as non-normal during `Phase::Healing` replay so
    /// `Phase::Revisit` re-checks them in one batched transaction.
    pub fn inventory_mark_revisit_batch(
        &mut self,
        records: &[(&[u8], &[u8])],
    ) -> Result<(), StoreError> {
        if records.is_empty() {
            return Ok(());
        }
        let tx = self
            .store
            .database
            .deferred_transaction("beginning a walk revisit batch")?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT OR REPLACE INTO temp.rolling_revisit (key, value) VALUES (?1, ?2)",
                )
                .map_err(|error| error::sql("preparing walk revisit insert", error))?;
            for &(key, value) in records {
                stmt.execute(params![key, value])
                    .map_err(|error| error::sql("tagging a walk revisit observation", error))?;
            }
        }
        tx.commit()
            .map_err(|error| error::sql("committing a walk revisit batch", error))?;
        Ok(())
    }

    /// Page through only the entries tagged for `Phase::Revisit`.
    pub fn inventory_revisit_after(
        &self,
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<InventoryEntry>, StoreError> {
        if limit == 0 || limit > MAX_PAGE {
            return Err(StoreError::Bound {
                what: "an inventory revisit page",
                limit: MAX_PAGE,
                given: limit,
            });
        }
        self.read_all(
            "SELECT key, value FROM temp.rolling_revisit
            WHERE key > COALESCE(?1, x'') ORDER BY key LIMIT ?2",
            params![after, limit as i64],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
            "reading a walk revisit page",
        )
    }

    pub fn inventory_clear_revisit(&mut self, limit: usize) -> Result<usize, StoreError> {
        if limit == 0 || limit > MAX_PAGE {
            return Err(StoreError::Bound {
                what: "a rolling revisit cleanup",
                limit: MAX_PAGE,
                given: limit,
            });
        }
        self.store
            .connection()
            .execute(
                "DELETE FROM temp.rolling_revisit WHERE key IN
            (SELECT key FROM temp.rolling_revisit ORDER BY key LIMIT ?1)",
                params![limit as i64],
            )
            .map_err(|error| error::sql("retiring rolling revisit observations", error))
    }

    pub fn inventory_after(
        &self,
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<InventoryEntry>, StoreError> {
        if limit == 0 || limit > MAX_PAGE {
            return Err(StoreError::Bound {
                what: "an inventory page",
                limit: MAX_PAGE,
                given: limit,
            });
        }
        self.read_all(
            "SELECT key, value FROM temp.rolling_inventory
            WHERE key > COALESCE(?1, x'') ORDER BY key LIMIT ?2",
            params![after, limit as i64],
            |row| Ok(Ok((row.get(0)?, row.get(1)?))),
            "reading a walk inventory page",
        )
    }

    /// Accumulate a pass-local account of a subject or a withheld root.
    pub fn inventory_account(&mut self, path: &str, flags: u32) -> Result<(), StoreError> {
        self.inventory_account_batch(&[(path, flags)])
    }

    /// Accumulate a slice's pass-local accounts in one temporary transaction.
    pub fn inventory_account_batch(&mut self, entries: &[(&str, u32)]) -> Result<(), StoreError> {
        if entries.is_empty() {
            return Ok(());
        }
        let tx = self
            .store
            .database
            .deferred_transaction("beginning a rolling account batch")?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO temp.rolling_account(path, flags) VALUES (?1, ?2)
                     ON CONFLICT(path) DO UPDATE SET flags = flags | excluded.flags",
                )
                .map_err(|error| error::sql("preparing rolling walk account insert", error))?;
            for &(path, flags) in entries {
                stmt.execute(params![path, flags])
                    .map_err(|error| error::sql("recording a rolling walk account", error))?;
            }
        }
        tx.commit()
            .map_err(|error| error::sql("committing a rolling account batch", error))?;
        Ok(())
    }

    pub fn inventory_flags(&self, path: &str) -> Result<u32, StoreError> {
        let mut stmt = self
            .store
            .connection()
            .prepare_cached("SELECT flags FROM temp.rolling_account WHERE path = ?1")
            .map_err(|error| error::sql("preparing a rolling walk account read", error))?;
        stmt.query_row(params![path], |row| row.get(0))
            .optional()
            .map(|flags| flags.unwrap_or(0))
            .map_err(|error| error::sql("reading a rolling walk account", error))
    }

    pub fn inventory_clear_accounts(&mut self, limit: usize) -> Result<usize, StoreError> {
        if limit == 0 || limit > MAX_PAGE {
            return Err(StoreError::Bound {
                what: "a rolling account cleanup",
                limit: MAX_PAGE,
                given: limit,
            });
        }
        self.store
            .connection()
            .execute(
                "DELETE FROM temp.rolling_account WHERE path IN
            (SELECT path FROM temp.rolling_account ORDER BY path LIMIT ?1)",
                params![limit as i64],
            )
            .map_err(|error| error::sql("retiring rolling walk accounts", error))
    }

    /// Drive cleanup by every subject, including subjects still holding rows,
    /// so a sparse match cannot turn one background page into a vault scan.
    pub fn finding_subjects_after(
        &self,
        after: Option<&DocumentPath>,
        limit: usize,
    ) -> Result<Vec<DocumentPath>, StoreError> {
        if limit == 0 || limit > MAX_PAGE {
            return Err(StoreError::Bound {
                what: "a finding subject page",
                limit: MAX_PAGE,
                given: limit,
            });
        }
        self.read_all(
            "SELECT DISTINCT path FROM findings WHERE path > COALESCE(?1, '')
            ORDER BY path LIMIT ?2",
            params![after.map(DocumentPath::as_str), limit as i64],
            |row| {
                let path: String = row.get(0)?;
                Ok(DocumentPath::new(&path))
            },
            "reading all finding subjects",
        )
    }

    /// The caller bounds this deletion by the records it just consumed.
    pub fn inventory_discard_through(&mut self, through: &[u8]) -> Result<(), StoreError> {
        self.store
            .connection()
            .execute(
                "DELETE FROM temp.rolling_inventory WHERE key <= ?1",
                params![through],
            )
            .map_err(|error| error::sql("retiring walk observations", error))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{DerivationVersion, Store, StoredPathOrder};

    #[test]
    fn window_pages_seek_both_bounds_instead_of_filtering_unrelated_rows() {
        use crate::{
            Change, ContentModel, DocumentFacts, DocumentPath, IncrementProvenance, SubjectScope,
        };
        let scratch = norn_testkit::scratch::Scratch::new("window-cost");
        let mut store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let facts = (0..1000).map(|index| {
            Change::Upsert(DocumentFacts::new(
                DocumentPath::new(&format!("z{index:05}.md")).unwrap(),
                "hash",
                "body",
                4,
            ))
        });
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                facts,
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        for order in [
            StoredPathOrder::Sensitive,
            StoredPathOrder::AsciiCaseInsensitive,
        ] {
            for (after, through, cursor) in [
                (b"".as_slice(), b"a".as_slice(), None),
                (
                    b"a".as_slice(),
                    b"z00998.md".as_slice(),
                    Some(DocumentPath::new("z00995.md").unwrap()),
                ),
            ] {
                let request = store.begin_request();
                request
                    .stored_documents_in_range_after_ordered(
                        SubjectScope::Window {
                            after,
                            through: Some(through),
                        },
                        cursor.as_ref(),
                        3,
                        order,
                    )
                    .unwrap();
                assert!(
                    request.read_steps() < 500,
                    "{order:?}: {} steps",
                    request.read_steps()
                );
            }
        }
    }

    #[test]
    fn path_windows_seek_past_the_lower_bound_and_stop_at_the_upper_bound() {
        use crate::{
            Change, ContentModel, DocumentFacts, DocumentPath, IncrementProvenance, SubjectScope,
        };
        let scratch = norn_testkit::scratch::Scratch::new("window-pages");
        let mut store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        let facts = ["a.md", "b.md", "c.md", "d.md"].map(|path| {
            Change::Upsert(DocumentFacts::new(
                DocumentPath::new(path).unwrap(),
                "hash",
                "body",
                4,
            ))
        });
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                facts,
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        for order in [
            StoredPathOrder::Sensitive,
            StoredPathOrder::AsciiCaseInsensitive,
        ] {
            let page = store
                .begin_request()
                .stored_documents_in_range_after_ordered(
                    SubjectScope::Window {
                        after: b"a.md",
                        through: Some(b"c.md"),
                    },
                    None,
                    1,
                    order,
                )
                .unwrap();
            assert_eq!(page[0].path.as_str(), "b.md");
            let tail = store
                .begin_request()
                .stored_documents_in_range_after_ordered(
                    SubjectScope::Window {
                        after: b"a.md",
                        through: Some(b"c.md"),
                    },
                    Some(&page[0].path),
                    5,
                    order,
                )
                .unwrap();
            assert_eq!(
                tail.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(),
                ["c.md"]
            );
        }
    }

    #[test]
    fn inventory_orders_opaque_records_and_drains_only_the_requested_page() {
        let scratch = norn_testkit::scratch::Scratch::new("ordered-inventory");
        let mut store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::Sensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        store.begin_request().prepare_inventory().unwrap();
        for key in [b"z", b"a", b"m"] {
            store.begin_request().inventory_record(key, key).unwrap();
        }
        let first = store.begin_request().inventory_after(None, 2).unwrap();
        assert_eq!(
            first,
            vec![
                (b"a".to_vec(), b"a".to_vec()),
                (b"m".to_vec(), b"m".to_vec())
            ]
        );
        store
            .begin_request()
            .inventory_discard_through(b"m")
            .unwrap();
        assert_eq!(
            store.begin_request().inventory_after(None, 2).unwrap(),
            vec![(b"z".to_vec(), b"z".to_vec())]
        );
        store
            .begin_request()
            .inventory_discard_through(b"z")
            .unwrap();
        assert!(
            store
                .begin_request()
                .inventory_after(None, 1)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn superseded_inventory_key_clears_obsolete_revisit_row() {
        let scratch = norn_testkit::scratch::Scratch::new("inventory-revisit-supersede");
        let mut store = Store::open_throwaway(
            scratch.join("store.sqlite3"),
            StoredPathOrder::AsciiCaseInsensitive,
            DerivationVersion::new(1),
        )
        .unwrap();
        store.begin_request().prepare_inventory().unwrap();
        store
            .begin_request()
            .inventory_record_batch(&[(b"note.md", b"Note\\bad.md", true)])
            .unwrap();
        assert_eq!(
            store
                .begin_request()
                .inventory_revisit_after(None, 10)
                .unwrap(),
            vec![(b"note.md".to_vec(), b"Note\\bad.md".to_vec())]
        );
        // A later normal spelling under the same key replaces the inventory
        // row and clears the obsolete revisit entry, even inside a >64-row
        // batch that also introduces a new revisit row later in the same batch.
        let mut filler_keys: Vec<Vec<u8>> = (0..70)
            .map(|i| format!("clean-{i:03}.md").into_bytes())
            .collect();
        filler_keys.push(b"note.md".to_vec());
        let mut mixed: Vec<(&[u8], &[u8], bool)> = filler_keys
            .iter()
            .map(|k| (k.as_slice(), k.as_slice(), false))
            .collect();
        // Same-batch ordering: normal observation followed by a later revisit
        // observation on `again.md` must keep `again.md` in `rolling_revisit`.
        mixed.push((b"again.md", b"again.md", false));
        mixed.push((b"again.md", b"Again\\bad.md", true));
        store
            .begin_request()
            .inventory_record_batch(&mixed)
            .unwrap();
        assert_eq!(
            store
                .begin_request()
                .inventory_revisit_after(None, 10)
                .unwrap(),
            vec![(b"again.md".to_vec(), b"Again\\bad.md".to_vec())]
        );
        // Clearing the final revisit key leaves `rolling_revisit` empty.
        store
            .begin_request()
            .inventory_record_batch(&[(b"again.md", b"again.md", false)])
            .unwrap();
        assert!(
            store
                .begin_request()
                .inventory_revisit_after(None, 10)
                .unwrap()
                .is_empty()
        );
    }
}
