//! The documents one filename stem names, read on a snapshot.
//!
//! **A name matches as link resolution matches it.** The stem opens the
//! ranges a suffix address of one segment opens ([`suffix_probe`]): letter
//! case and Unicode composition are folded, every folder is reached, and a
//! stem written with `.md` is read with the extension and without it. Two
//! things link resolution does are not done here: a document an
//! ambiguity-ignore rule keeps out of a short link's candidates is still a
//! document of that name, so it is answered, and a vault file is none, so it
//! is not.
//!
//! **An unreadable document is answered**, since its name is known: it
//! carries no content hash.
//!
//! The read is one seek per range of `documents_suffix_key`, run through
//! [`Snapshot::run_statement`], so it costs the documents it answers and is
//! counted on the snapshot.

use norn_db::EmittedPlan;
use norn_db::rusqlite::types::Value;

use crate::error::{self, StoreError};
use crate::path::{DocumentPath, suffix_probe};
use crate::read::{Ran, ReadStatement};
use crate::request::range_predicate_from;
use crate::store::Snapshot;

/// A document a stem names, with the content hash the store derived it from:
/// `None` for one whose bytes it could not read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamedDocument {
    pub path: DocumentPath,
    pub content_hash: Option<String>,
}

/// A statement the read ran, with SQLite's plan for it.
#[derive(Clone, Debug)]
pub struct NamedPlan {
    pub statement: ReadStatement,
    pub plan: EmittedPlan,
}

impl Snapshot {
    /// Every document whose filename stem is `stem`, in bytewise path order.
    ///
    /// `stem` is one name: one holding a `/`, or one [`suffix_probe`]
    /// refuses, is refused.
    pub fn documents_named(&self, stem: &str) -> Result<Vec<NamedDocument>, StoreError> {
        self.read_documents_named(stem, &mut Vec::new())
    }

    /// Run [`Snapshot::documents_named`] on this snapshot and explain the very
    /// text and values its statement ran with.
    pub fn documents_named_plans(&self, stem: &str) -> Result<Vec<NamedPlan>, StoreError> {
        let mut record = Vec::new();
        self.read_documents_named(stem, &mut record)?;
        self.explained(record, |statement, _, plan| NamedPlan { statement, plan })
    }

    fn read_documents_named(
        &self,
        stem: &str,
        record: &mut Vec<Ran>,
    ) -> Result<Vec<NamedDocument>, StoreError> {
        if stem.contains('/') {
            return Err(StoreError::Path {
                path: stem.to_string(),
                problem: "it carries a separator, and a stem is one segment",
            });
        }
        let probe = suffix_probe(stem)?;
        let ran = Ran::new(
            ReadStatement::DocumentsNamed,
            (
                format!(
                    "SELECT path, content_hash FROM documents WHERE {} ORDER BY path",
                    range_predicate_from(probe.key().column(), probe.range_count(), 1)
                ),
                probe
                    .ranges()
                    .flat_map(|(lower, upper)| {
                        [
                            Value::Text(lower.to_string()),
                            Value::Text(upper.to_string()),
                        ]
                    })
                    .collect(),
            ),
        );
        self.run_statement(record, ran, |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|problem| error::sql("reading the documents of one name", problem))?
        .into_iter()
        .map(|(path, content_hash)| {
            Ok(NamedDocument {
                path: DocumentPath::new(&path)?,
                content_hash,
            })
        })
        .collect()
    }
}
