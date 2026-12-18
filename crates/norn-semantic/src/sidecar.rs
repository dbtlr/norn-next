//! Opening the sidecar: what the open ceremony's verdict means for this
//! engine, and the model gate on top of it.
//!
//! The ceremony is [`norn_db::open`] — connect, read the pinned scalars,
//! compare the version, the DDL fingerprint and the schema digest, and either
//! adopt what is there or remove it and create from zero. What this module
//! owns is the sidecar's half of it: the statement list, the model the sidecar
//! records inside the create transaction, and the verdict over that model once
//! the mechanics call the database usable.
//!
//! A sidecar rebuild is always safe: every row is a projection of lane-1
//! records and the feed cursors reset with the epoch, so the next drain
//! recomputes exactly what a fresh sidecar is missing. That is why every
//! verdict short of a broken environment resolves to a rebuild rather than a
//! refusal.

use std::path::Path;

use norn_db::rusqlite::Connection;
use norn_db::{Adoption, OpenOutcome as SidecarOutcome};
use norn_embed::Model;

use crate::ddl;
use crate::error::EngineError;
use crate::progress::{self, Unread};

/// Open, or create, the sidecar at `path` for `model`.
pub(crate) fn open(
    path: &Path,
    model: &Model,
) -> Result<(Connection, SidecarOutcome), EngineError> {
    norn_db::open(path, &sidecar_schema(), &SidecarClient { model })
}

/// Remove the sidecar and create it again from the statement list.
///
/// The route an owner takes deliberately, over damage an open cannot see. The
/// open reaches the same act by itself where the file it met is not one this
/// build wrote.
pub(crate) fn rebuild(path: &Path, model: &Model) -> Result<Connection, EngineError> {
    norn_db::rebuild(path, &sidecar_schema(), &SidecarClient { model })
}

impl crate::Engine {
    /// What an engine's open under `model` would do with the sidecar at
    /// `path`, judged without doing it: keep it, create it, or rebuild it from
    /// zero and so discard the embeddings it holds — for the installation
    /// check, which must change nothing. The open's own verdicts run over a
    /// connection that only reads and makes no file beside the sidecar.
    pub fn inspect_at_rest(path: &Path, model: &Model) -> Result<norn_db::AtRest, EngineError> {
        norn_db::inspect_at_rest(path, &sidecar_schema(), &SidecarClient { model })
    }
}

/// The statement list this build writes, and what the ceremony calls it.
fn sidecar_schema() -> norn_db::Schema {
    norn_db::Schema {
        operations: norn_db::schema_operations!("sidecar schema"),
        version: ddl::ENGINE_SCHEMA_VERSION,
        statements: ddl::statements(),
    }
}

/// What the open ceremony asks this crate, once it has judged the mechanics.
///
/// The sidecar's own pinned keys are the model it embeds with. The ceremony
/// writes neither and reads neither — it hands the create transaction over for
/// them, and hands the database over to be judged by them.
struct SidecarClient<'a> {
    model: &'a Model,
}

impl norn_db::Client for SidecarClient<'_> {
    type Error = EngineError;

    fn record(&self, transaction: &Connection) -> Result<(), EngineError> {
        norn_db::meta::put_meta(transaction, ddl::meta::ENGINE_MODEL_ID, self.model.id())?;
        norn_db::meta::put_meta(
            transaction,
            ddl::meta::ENGINE_MODEL_VERSION,
            self.model.version(),
        )?;
        // The revision starts at zero: a created sidecar has committed no
        // mutation of its own yet.
        norn_db::meta::put_meta(transaction, norn_db::meta::WRITE_GENERATION, 0_i64)?;
        // An empty census counts nothing.
        crate::census::Counts::default().put(transaction)?;
        Ok(())
    }

    /// A shape this build wrote, holding another model's rows and cursors, is
    /// rebuilt from zero, and so is one whose recorded progress — the revision,
    /// the two watermarks and the census counts — will not read, or records no
    /// revision or no counts.
    ///
    /// The cursors are model-blind — the drained feed is drained for whichever
    /// model was embedding — so adopting them under a new model would skip
    /// everything the old one consumed. A moved model is resolved by the
    /// wholesale-rebuild floor: fresh sidecar, full recompute.
    ///
    /// A model key that will not read at all reaches the same floor. The value
    /// is part of the shape, so a key holding something no reader of this build
    /// wrote says the file came from somewhere else — and the only reading that
    /// leaves the sidecar in place is one the environment refused.
    fn adopt(&self, connection: &Connection, _path: &Path) -> Result<Adoption, EngineError> {
        let recorded_id = match read_model_key(connection, ddl::meta::ENGINE_MODEL_ID) {
            Reading::Value(value) => value,
            Reading::Damaged(detail) => return Ok(Adoption::Rebuild { detail }),
            Reading::Refused(error) => return Err(error),
        };
        let recorded_version = match read_model_key(connection, ddl::meta::ENGINE_MODEL_VERSION) {
            Reading::Value(value) => value,
            Reading::Damaged(detail) => return Ok(Adoption::Rebuild { detail }),
            Reading::Refused(error) => return Err(error),
        };
        if recorded_id.as_deref() != Some(self.model.id())
            || recorded_version.as_deref() != Some(self.model.version())
        {
            return Ok(Adoption::Rebuild {
                detail: format!(
                    "the sidecar was written for model {}/{} and this engine embeds with {}/{}",
                    recorded_id.as_deref().unwrap_or("nothing"),
                    recorded_version.as_deref().unwrap_or("nothing"),
                    self.model.id(),
                    self.model.version(),
                ),
            });
        }
        match progress::read(connection) {
            Ok(_) => Ok(Adoption::Keep),
            Err(Unread::Damaged(detail)) => Ok(Adoption::Rebuild { detail }),
            Err(Unread::Refused(error)) => Err(error.into()),
        }
    }
}

/// What reading one of the sidecar's own pinned keys produced.
enum Reading {
    /// The value the key holds, or `None` where the key is not set.
    Value(Option<String>),
    /// The key holds something no reader of this build wrote, named as the
    /// detail a rebuild carries.
    Damaged(String),
    /// The environment refused the read.
    Refused(EngineError),
}

/// Read one of the sidecar's own pinned keys under the same damage policy the
/// mechanics verdict is taken under.
///
/// A value the column cannot produce is part of the shape, so it says the file
/// was written by something else and resolves as a rebuild. A busy database, a
/// revoked permission or an I/O error says nothing about the shape and is
/// reported as the refused read it was.
fn read_model_key(connection: &Connection, key: &str) -> Reading {
    match norn_db::meta::read_meta::<String>(connection, key) {
        Ok(value) => Reading::Value(value),
        Err(error) => match norn_db::damage_or_fail("reading the sidecar schema", error) {
            Ok(detail) => Reading::Damaged(detail),
            Err(refused) => Reading::Refused(refused.into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::scratch::Scratch;

    /// The installation check's reading of a sidecar: kept under the model
    /// that wrote it, rebuilt with the open's own reason under another, and
    /// absent where none stands — and the file is left byte for byte as it
    /// was, with no log or shared-memory file beside it.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: observing the files the inspection must leave alone.
    fn an_at_rest_inspection_names_a_model_change_and_writes_nothing() {
        let scratch = Scratch::new("semantic-at-rest");
        let path = scratch.join("semantic.sqlite3");
        let model = Model::new("stub", "1");
        let other = Model::new("stub", "2");
        assert_eq!(
            crate::Engine::inspect_at_rest(&path, &model).unwrap(),
            norn_db::AtRest::Absent
        );
        drop(open(&path, &model).unwrap());
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            crate::Engine::inspect_at_rest(&path, &model).unwrap(),
            norn_db::AtRest::Kept
        );
        assert_eq!(
            crate::Engine::inspect_at_rest(&path, &other).unwrap(),
            norn_db::AtRest::Rebuilt(norn_db::RebuildReason::Client {
                detail: "the sidecar was written for model stub/1 and this engine embeds with \
                         stub/2"
                    .to_string()
            })
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!scratch.join("semantic.sqlite3-wal").exists());
        assert!(!scratch.join("semantic.sqlite3-shm").exists());
    }
}
