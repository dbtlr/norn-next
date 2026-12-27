//! The `vault migrate` verb: a registered vault's control files brought up
//! to the versions this build reads, planned and applied through the one
//! planner and the one applier.
//!
//! **What a migration reads, and what it plans.** It reads the vault schema
//! where the registration reads it — the default `.norn/schema.yaml`, or the
//! registration's `schema_source` — and the vault config, each as it stands
//! on disk now, and walks each up its ladder ([`norn_config::migration`]).
//! A file at the version this build reads plans nothing, and so does a file
//! that is not there: a migration never creates one. Each file behind is one
//! `write_control_file` of its rewritten text, which lands where the file was
//! read, a `schema_source` outside the vault included, and where
//! the vault's shadow home cannot publish into that source's folder the plan
//! does not resolve, naming why. The rewrites of both files are one plan,
//! previewed through the one `apply` seam as an apply would plan and judge
//! it. Where no file is behind, the vault is already current.
//! A file whose version cannot be read, one ahead of this build or with no
//! step from its version, and a rewrite that would lose a comment are refused
//! `vault/migration-refused`, naming the file, before anything is planned.
//!
//! **A rewrite is composed from the bytes it replaces, and guarded by
//! them.** A plan's before-state is read again when it is previewed, so a
//! file another writer changed between the migration's read and the preview
//! is refused as changed rather than planned over: its rewrite was composed
//! from bytes the file no longer holds. A direct apply sends that resolved
//! plan. One that carries an approval has the migration planned again inside
//! its job and held to the approval ([`crate::approval`]). What stops it before
//! it matches is answered `vault/approval-refused`, and a refusal in it holds
//! the fresh plan where a full answer was asked for. A file changed after the
//! match, before anything landed, refuses the apply by drift, which a
//! migration answers as changed too, never with the refusal's fresh plan,
//! whose whole-file content was composed from the bytes that drifted and
//! would replace the other writer's edit with it. A file changed after the
//! other file's rewrite landed is no refusal: the apply is answered as the
//! applier answers it, `vault/plan-interrupted` naming what landed, since a
//! migration refusal would hide a rewrite that stands on disk.
//!
//! **The vault is reloaded under what landed**, as `init` reloads it: the
//! watcher's control-file facts are discarded by design, and the migration is
//! the caller's explicit act on both files, so once its apply lands it takes
//! the boundary `vault reload` takes, in the same call. A reload that refuses
//! is answered beside the landing.
//!
//! **What a migration costs.** A vault already current costs a read of each
//! control file and its version, and no plan. One behind adds a step per
//! version, the comment comparison of each rewrite with its file, and the
//! preview of one plan over at most two files; an apply that lands adds the
//! reload's re-pin where the schema changed.

use norn_config::migration::Ladder;
use norn_store::Snapshot;
use norn_wire::{
    ApplyMode, AuthoredPlan, ContentHash, ControlFile, ErrorDetail, ErrorEnvelope, MigrateParams,
    MigrateReport, MigrationRefusal, Operation, OperationKind, RefusedCheck, VaultAddress,
    VaultName, Verb,
};

use crate::apply::{Nothing, PlanGround, PlanSnapshot, Resolved, operations, unreadable};
use crate::approval::{Asked, Asking, Planning, WorkedOut};
use crate::clock::OneReading;
use crate::lifecycle::{EntryOps, Host, ReadSource, SnapshotSource};
use crate::planner::control::{SchemaPlace, control_path, role_at};
use crate::planner::view::{Entry, TreeView, VaultView, identity_of, wire_hash};
use crate::refusal::PageRefused;

/// The ladder each control file is walked up.
#[derive(Clone, Debug)]
pub(crate) struct Ladders {
    schema: Ladder,
    config: Ladder,
}

impl Ladders {
    fn of(&self, file: ControlFile) -> &Ladder {
        match file {
            ControlFile::Schema => &self.schema,
            ControlFile::Config => &self.config,
        }
    }
}

/// One control file as a migration read it: its bytes' hash, which the
/// plan's before-state must name, and its rewrite.
struct Rewrite {
    file: ControlFile,
    read: ContentHash,
    content: String,
}

/// A control file standing where the vault reads it: its bytes, and their
/// hash, which a plan's before-state names.
struct Standing {
    bytes: Vec<u8>,
    hash: ContentHash,
}

/// Plan the migration of the vault `vault` pins: each control file
/// read where the vault reads it and walked up its ladder, the rewrites
/// of those behind made one plan, and the plan's before-states held to the
/// bytes each rewrite was composed from.
///
/// The schema is read where a plan over that ground reads it
/// ([`PlanGround::schema`]), never by the registry's record, which may
/// name a file the coverage has not taken in yet: the bytes a rewrite is
/// composed from and the before-state its plan names are one file's.
/// The default schema and the config are read as the planner reads a
/// control target ([`VaultView::control_entry`]); a `schema_source` is
/// read as a reload reads it, which refuses a source naming nothing.
/// Something at a control file's path that is no file reads as no
/// version, which the migration refuses naming it.
pub(crate) fn migration(
    vault: VaultAddress,
    ladders: &Ladders,
    (name, ground): (&VaultName, &PlanGround),
    snapshot: &PlanSnapshot<'_>,
    clock: &OneReading<'_>,
    worked_out: &mut WorkedOut,
) -> Result<Result<Resolved, Nothing>, PageRefused> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_store::profiling::span("write.migrate.plan");
    let mut rewrites = Vec::new();
    for (file, read) in [
        (ControlFile::Schema, schema_standing(name, ground)?),
        (
            ControlFile::Config,
            in_vault(name, ground, ControlFile::Config)?,
        ),
    ] {
        let Some(standing) = read else {
            continue;
        };
        match ladders.of(file).migrate(&standing.bytes) {
            Ok(None) => {}
            Ok(Some(content)) => rewrites.push(Rewrite {
                file,
                read: standing.hash,
                content,
            }),
            Err(reason) => return Err(PageRefused::Answered(refused(file, reason))),
        }
    }
    if rewrites.is_empty() {
        return Ok(Err(Nothing::Current));
    }
    let writes = rewrites
        .iter()
        .map(|rewrite| {
            Operation::new(OperationKind::write_control_file(
                rewrite.file,
                rewrite.content.clone(),
            ))
        })
        .collect();
    let authored = AuthoredPlan::new(vault, writes);
    let resolved = operations(authored, (name, ground), snapshot, clock, worked_out)?;
    // A file another writer changed since the migration read it makes
    // the rewrite one composed from bytes it no longer holds.
    for rewrite in &rewrites {
        let path = control_path(rewrite.file);
        let read_again = resolved
            .plan
            .transitions
            .iter()
            .find(|transition| transition.path == *path)
            .and_then(|transition| transition.before.hash());
        if read_again != Some(&rewrite.read) {
            let changed = refused(rewrite.file, MigrationRefusal::changed());
            return Err(PageRefused::Answered(changed));
        }
    }
    Ok(Ok(resolved))
}

/// The refusal of `file`, for `reason`, with a message saying so.
fn refused(file: ControlFile, reason: MigrationRefusal) -> ErrorEnvelope {
    let role = match file {
        ControlFile::Schema => "schema",
        ControlFile::Config => "config",
    };
    ErrorEnvelope::new(
        format!("the vault {role} cannot be migrated as it stands, so nothing was planned"),
        ErrorDetail::migration_refused(file, reason),
    )
}

/// The refusal an apply of a migration's own plan answers where `refusal`
/// says a control file drifted after it was planned and before anything
/// landed: the file changed, and the migration composed from what it held
/// is not sent on. Any other answer is given as it is — an interruption
/// after a rewrite landed included, which names what landed.
fn changed_since(refusal: ErrorEnvelope) -> ErrorEnvelope {
    let ErrorDetail::PlanRefused { checks, .. } = refusal.detail() else {
        return refusal;
    };
    let drifted = checks.iter().find_map(|check| match check {
        RefusedCheck::Drifted { path, .. } => role_at(path.as_str()),
        _ => None,
    });
    let Some(file) = drifted else {
        return refusal;
    };
    let changed = refused(file, MigrationRefusal::changed());
    match refusal.record() {
        Some(record) => changed.with_record(record.clone()),
        None => changed,
    }
}

impl<O> Host<O>
where
    O: EntryOps,
    <O::Attachment as SnapshotSource>::Reader: ReadSource<Snapshot = Snapshot>,
{
    /// Answer a `vault migrate`: preview or apply the rewrite of every
    /// control file of the registered vault `params` names that is behind
    /// the version this build reads, or answer that none is.
    ///
    /// An apply sends its own resolved plan, or has the migration planned again
    /// and held to the approval it carries, then reloads the vault under what
    /// landed.
    /// A reload that refuses is answered beside the landing, the files on
    /// disk and reported as a reload pending.
    ///
    /// **Answered synchronously**, as `init` is: the call waits for its apply
    /// and its reload, and answers once both have.
    pub fn vault_migrate(&self, params: &MigrateParams) -> Result<MigrateReport, ErrorEnvelope> {
        self.migrate_up(
            params,
            Ladders {
                schema: Ladder::schema(),
                config: Ladder::config(),
            },
        )
    }

    /// Answer a `vault migrate` over the ladders `schema` and `config`
    /// rather than the ones this build ships.
    ///
    /// **Behind `induced-failure`, with the rest of the harness-reachable
    /// surface.** The shipped ladders hold no step, so no vault a suite can
    /// build is behind them; a suite reaches a real rewrite — planned,
    /// applied, reloaded and run again — through ladders of its own.
    #[cfg(feature = "induced-failure")]
    pub fn vault_migrate_with_ladders(
        &self,
        params: &MigrateParams,
        schema: &Ladder,
        config: &Ladder,
    ) -> Result<MigrateReport, ErrorEnvelope> {
        let (schema, config) = (schema.clone(), config.clone());
        self.migrate_up(params, Ladders { schema, config })
    }

    fn migrate_up(
        &self,
        params: &MigrateParams,
        ladders: Ladders,
    ) -> Result<MigrateReport, ErrorEnvelope> {
        let Asking {
            mode,
            form,
            approve,
        } = Asking::of(params.mode, params.answer, params.approve.clone()).checked()?;
        let vault = self.pinned(&params.vault)?;
        let name = vault.registered_name();
        let planning = Planning::Migration(vault.clone(), Box::new(ladders));
        let asked = if approve.is_some() {
            Asked::to_write(planning, approve, form)
        } else {
            let planned = match self.plan_on_hold(planning, form)?.1 {
                Ok(planned) => planned,
                Err(Nothing::Current) => return Ok(MigrateReport::already_current()),
                Err(Nothing::SetUp(_) | Nothing::Elsewhere(_)) => {
                    unreachable!("only a starter finds a schema standing")
                }
            };
            let report = planned.previewed?;
            match planned.sent_on {
                Some(plan) if mode == ApplyMode::Apply => Asked::planned_here(plan, form),
                _ => return Ok(MigrateReport::migrated(report)),
            }
        };
        let applied = self
            .admit_apply(name, Verb::VaultMigrate, asked)?
            .wait()
            .map_err(changed_since)?;
        // What landed stands whatever the reload answers, so a
        // refused reload is answered beside the landing; a host gone
        // before its reload ran answers the landing alone, since the
        // next attach reads what the apply wrote. The apply's own
        // writes, seen back by the watcher before this reload is
        // admitted, can leave the entry warming over their reconcile;
        // the reload is then refused not ready with nothing of it run,
        // and the caller's `vault reload` is what activates them.
        if let Ok(Err(refused)) = self.selected_reload(&vault, false) {
            return Ok(MigrateReport::migrated_reload_refused(
                applied.report,
                refused,
            ));
        }
        Ok(MigrateReport::migrated(applied.report))
    }
}

/// The control file `file` at the path its role lives at in the vault on
/// `ground`, read as the planner reads one.
fn in_vault(
    name: &VaultName,
    ground: &PlanGround,
    file: ControlFile,
) -> Result<Option<Standing>, ErrorEnvelope> {
    let view = TreeView::open(&ground.root, &ground.exclusions, &ground.schema)
        .map_err(|error| unreadable(name, error))?;
    let path = control_path(file);
    let identity = identity_of(view.normalizer(), path);
    match view
        .control_entry(&identity)
        .map_err(|error| unreadable(name, error))?
    {
        Entry::Document { hash, body, .. } => Ok(Some(Standing {
            bytes: body.held().expect("a control file is read whole").to_vec(),
            hash,
        })),
        Entry::Absent { .. } => Ok(None),
        Entry::Folder => Err(refused(
            file,
            MigrationRefusal::unreadable(format!("a folder stands at `{path}`")),
        )),
        Entry::Blocked { detail, .. } => Err(refused(file, MigrationRefusal::unreadable(detail))),
    }
}

/// The schema of the vault on `ground`, read where a plan over that ground
/// reads and writes it ([`PlanGround::schema`]): the default as the planner
/// reads a control target, nothing where none stands; a `schema_source`,
/// inside the vault or outside it, as a reload reads one, refused where it
/// names nothing.
fn schema_standing(
    name: &VaultName,
    ground: &PlanGround,
) -> Result<Option<Standing>, ErrorEnvelope> {
    let unreadable_source =
        |detail: String| refused(ControlFile::Schema, MigrationRefusal::unreadable(detail));
    let (anchor, file) = match &ground.schema {
        place if *place == SchemaPlace::default() => {
            return in_vault(name, ground, ControlFile::Schema);
        }
        SchemaPlace::InVault(relative) => (ground.root.as_path(), relative.as_path()),
        SchemaPlace::Outside { folder, name, .. } => (folder.as_path(), name.as_path()),
        SchemaPlace::NoFile(source) => {
            return Err(unreadable_source(format!(
                "the schema source `{}` names no file",
                source.display()
            )));
        }
    };
    let read = norn_fs::read_and_hash(anchor, file).map_err(|refusal| {
        unreadable_source(format!("the schema source cannot be read: {refusal}"))
    })?;
    let (bytes, hash) = read.into_parts();
    Ok(Some(Standing {
        bytes,
        hash: wire_hash(hash),
    }))
}

#[cfg(test)]
mod tests {
    use norn_wire::{FileState, Forecast, ResolvedPlan, RootIdentity};

    use super::*;

    fn refused_by(checks: Vec<RefusedCheck>) -> ErrorEnvelope {
        let vault = VaultAddress::name(VaultName::new("notes").expect("a name"));
        ErrorEnvelope::new(
            "refused",
            ErrorDetail::plan_refused(
                ResolvedPlan::new(
                    vault,
                    RootIdentity::from_device_and_inode(1, 2),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ),
                Forecast::new(Vec::new(), Vec::new(), Vec::new()),
                checks,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
        )
    }

    /// **An apply of a migration refused for a control file that drifted is
    /// answered as that file changed**, never with the refusal's fresh plan,
    /// whose content was composed from the bytes that drifted; a refusal
    /// naming no drifted control file is answered as it is.
    #[test]
    fn a_drifted_control_file_is_answered_as_changed() {
        for file in [ControlFile::Schema, ControlFile::Config] {
            let drifted = refused_by(vec![RefusedCheck::drifted(
                control_path(file).clone(),
                FileState::absent(),
            )]);
            assert_eq!(
                changed_since(drifted).detail(),
                &ErrorDetail::migration_refused(file, MigrationRefusal::changed())
            );
        }
        let elsewhere = refused_by(vec![RefusedCheck::name_taken(
            norn_wire::DocumentPath::new("a.md").expect("a path"),
        )]);
        assert_eq!(changed_since(elsewhere.clone()), elsewhere);
        let unwritten = ErrorEnvelope::new("held", ErrorDetail::reload_busy());
        assert_eq!(changed_since(unwritten.clone()), unwritten);
    }
}
