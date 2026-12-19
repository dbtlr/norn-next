//! `vault rebuild`: discard one vault's main index and build it again from
//! the vault, over a healthy registration or one a version change withheld.
//!
//! **One judgment decides it.** A rebuild judges its vault with the
//! installation check's own per-registration judgment
//! ([`crate::compatibility::judge_registration`]), the one the first-use guard
//! runs, so the rebuild, the check and the guard never disagree about what an
//! open would discard. The judgment runs twice for a rebuild that starts:
//! once before the entry is withdrawn, so a refusal leaves a serving vault
//! serving, and again under the vault's maintainer lock, with the entry
//! withdrawn and detached, which is the judgment the discard acts on. Each
//! reads one root, two control files and at most two databases' metadata,
//! never a document.
//!
//! **What the judgment refuses, nothing is discarded for.** An offline root
//! is `vault/root-unavailable`. Authored state this build cannot read, and
//! derived state it cannot judge, are `vault/rebuild-refused` (`blocked`): a
//! rebuild cannot repair either, so the findings name the file and the
//! remedy. A ledger this build refuses is `host/transition-ledger-refused`.
//!
//! **A discard of embeddings needs its own approval.** Where the judgment
//! finds the sidecar written for a model or a format this build does not
//! read (`embeddings_discarded`), the rebuild reports a [`Regeneration`]
//! whose `approval` is a digest of the registration's three fields, the
//! root's identity, this build, the sidecar's path and the discard. Only that
//! token, given back, approves the discard: none given is
//! `regeneration_unapproved`, another one, or one given where no discard is
//! owed, is `approval_stale`. Before it is accepted the regeneration's
//! resources are verified ([`RegenerationResources`]), and a missing model
//! is `regeneration_unavailable`; nothing is downloaded.
//!
//! **A started rebuild discards only the main index.** Under the maintainer
//! lock it gives back the engine slot, discards the store and its journal,
//! and, where the attach it starts would run the first-use guard, records the
//! approved regeneration as consent for this build in the transition ledger
//! ([`crate::transition::consent_for_rebuild`]), so the guard proceeds where
//! it would otherwise withhold. The sidecar stays: a kept sidecar is
//! reconciled by model and input hash, and a discarded one is rebuilt by the
//! engine's own open on the background lane. Authored files are never
//! written. The attach, the heal and the drain then run as any attach of a
//! vault with no store does; the report says the rebuild started, never that
//! the vault is ready.
//!
//! **A failure keeps what it can.** A refusal before the discard leaves the
//! derived state, the ledger and the registry as they were. A regeneration
//! that fails on the lane before the engine opens — its model setup refused —
//! opens nothing, so the sidecar it would have replaced stands, the engine
//! reports itself disabled with the cause, and the next rebuild, approving
//! the same discard, runs it again.

use norn_fs::ContentHash;
use norn_wire::{
    CheckCost, Compatibility, EngineSetting, ErrorDetail, ErrorEnvelope, PlannedWork,
    RebuildParams, RebuildReason, RebuildRefusal, RebuildReport, Regeneration, VaultName,
    VectorImpact,
};

use crate::Registration;
use crate::lifecycle::{EntryOps, Host, HostError};
use crate::semantic::SIDECAR_FILE;

/// Whether a regeneration's resources are available here: what a rebuild
/// verifies before it accepts a discard of embeddings.
///
/// **A dormant carrier for real model acquisition.** This build embeds with
/// the stub embedder, which needs no local model, so production answers
/// available; the consuming layer is the one that installs real embedding
/// models, which checks here that the model the regeneration needs is
/// installed, and never downloads it. Tests stand a missing model in.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RegenerationResources {
    /// Every resource the regeneration needs is here.
    #[default]
    Available,
    /// The embedding model is not installed locally.
    ModelMissing,
}

impl RegenerationResources {
    /// `Ok` where the regeneration may run, and otherwise what is missing.
    fn verify(self, model: &str) -> Result<(), String> {
        match self {
            RegenerationResources::Available => Ok(()),
            RegenerationResources::ModelMissing => Err(format!(
                "the embedding model `{model}` is not installed on this machine, and a rebuild \
                 never downloads one; install it, then ask again"
            )),
        }
    }
}

/// What a rebuild's judgment decided: the report, and the consent a started
/// rebuild records for the discard it was approved for.
pub(crate) struct Judged {
    pub(crate) report: RebuildReport,
    /// The approved discard, with the root identity it was judged at, where
    /// the rebuild discards embeddings.
    pub(crate) consent: Option<(norn_fs::Identity, String)>,
}

/// Judge `registration` for a rebuild by `build`, with `approval` the token
/// the caller gave back. `gate` refuses what a started rebuild refuses: an
/// approval missing, stale or given where none is owed, and a regeneration
/// whose resources are not here. A dry run passes `false` and is refused only
/// for what a rebuild cannot act on at all.
pub(crate) fn judge(
    ledger: &crate::transition::HostLedger,
    build: &str,
    registration: &Registration,
    approval: Option<&str>,
    gate: bool,
    resources: RegenerationResources,
    cost: &mut CheckCost,
) -> Result<Judged, ErrorEnvelope> {
    let name = &registration.name;
    let dirs = ledger.dirs();
    let reason = if ledger
        .read(|ledger| {
            crate::transition::rebuild_meets_its_first_use(dirs, build, registration, ledger)
        })
        .map_err(|park| park.answer())?
    {
        RebuildReason::VersionTransition
    } else {
        RebuildReason::Requested
    };
    let (check, identity) = crate::compatibility::judge_registration(dirs, registration, cost);
    match check.compatibility {
        Compatibility::Offline => {
            return Err(ErrorEnvelope::new(
                format!(
                    "nothing stands at the root of `{name}`, so there is nothing to rebuild it \
                     from; reconnect or restore the root, then ask again"
                ),
                ErrorDetail::root_unavailable(name.clone(), registration.root.clone()),
            ));
        }
        Compatibility::Blocked => {
            let causes = refusal_causes(&check.findings);
            return Err(refused(
                name,
                format!(
                    "`{name}` was not rebuilt: {causes}; a rebuild cannot repair what this \
                     build cannot read, so repair the file or migrate the vault, then ask again"
                ),
                RebuildRefusal::blocked(check.findings),
            ));
        }
        Compatibility::Compatible
        | Compatibility::LosslessWork
        | Compatibility::EmbeddingsDiscarded => {}
    }
    let regeneration = match (check.compatibility, identity) {
        (Compatibility::EmbeddingsDiscarded, Some(identity)) => {
            let sidecar = dirs.derived_dir(name).join(SIDECAR_FILE);
            let sidecar = sidecar.to_string_lossy().into_owned();
            let discard = check.discard().unwrap_or_default().to_owned();
            let approval = approval_token(registration, identity, build, &sidecar, &discard);
            Some((
                identity,
                Regeneration::new(build, sidecar, discard, approval),
            ))
        }
        _ => None,
    };
    if gate {
        gate_approval(
            name,
            approval,
            regeneration.as_ref().map(|(_, regeneration)| regeneration),
            resources,
        )?;
    }
    let work = rebuild_work(&check.work);
    let vectors = match (&check.semantic, &regeneration) {
        (_, Some(_)) => VectorImpact::Regenerated,
        (EngineSetting::Enabled, None) if work.contains(&PlannedWork::ComputeEmbeddings) => {
            VectorImpact::Computed
        }
        (EngineSetting::Enabled, None) => VectorImpact::Kept,
        _ => VectorImpact::None,
    };
    let consent = regeneration
        .as_ref()
        .map(|(identity, regeneration)| (*identity, regeneration.discard.clone()));
    Ok(Judged {
        report: RebuildReport::new(
            check,
            reason,
            work,
            vectors,
            regeneration.map(|(_, regeneration)| regeneration),
        ),
        consent,
    })
}

/// Refuse a started rebuild whose approval does not match the regeneration
/// standing, or whose regeneration cannot run here.
fn gate_approval(
    name: &VaultName,
    approval: Option<&str>,
    regeneration: Option<&Regeneration>,
    resources: RegenerationResources,
) -> Result<(), ErrorEnvelope> {
    match (regeneration, approval) {
        (None, None) => Ok(()),
        (None, Some(_)) => Err(refused(
            name,
            format!(
                "the regeneration approval given for `{name}` no longer matches: no embeddings \
                 would be discarded now; run the dry run again and review it"
            ),
            RebuildRefusal::approval_stale(None),
        )),
        (Some(regeneration), None) => Err(refused(
            name,
            format!(
                "rebuilding `{name}` would discard its embeddings ({}) and compute them again, \
                 and semantic search over it would cover nothing until that finishes; approve \
                 exactly this with --approve-regeneration {}",
                regeneration.discard, regeneration.approval
            ),
            RebuildRefusal::regeneration_unapproved(regeneration.clone()),
        )),
        (Some(regeneration), Some(given)) if given != regeneration.approval => Err(refused(
            name,
            format!(
                "the regeneration approval given for `{name}` no longer matches what stands: \
                 the vault, its root, this build or the discard changed since it was reported; \
                 run the dry run again and review it"
            ),
            RebuildRefusal::approval_stale(Some(regeneration.clone())),
        )),
        (Some(_), Some(_)) => resources
            .verify(&crate::semantic::embedding_model())
            .map_err(|detail| {
                refused(
                    name,
                    format!("`{name}` was not rebuilt: {detail}"),
                    RebuildRefusal::regeneration_unavailable(detail),
                )
            }),
    }
}

fn refused(name: &VaultName, message: String, refused: RebuildRefusal) -> ErrorEnvelope {
    ErrorEnvelope::new(message, ErrorDetail::rebuild_refused(name.clone(), refused))
}

fn refusal_causes(findings: &[norn_wire::CheckFinding]) -> String {
    findings
        .iter()
        .filter(|finding| finding.level == norn_wire::CheckLevel::Refusal)
        .map(|finding| finding.message.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The work a rebuild does: the main index built again from the vault — for
/// the judgment's own reason where it already owed one — and the embedding
/// work the judgment names.
fn rebuild_work(judged: &[PlannedWork]) -> Vec<PlannedWork> {
    let index = judged
        .iter()
        .find(|work| {
            matches!(
                work,
                PlannedWork::BuildIndex | PlannedWork::RebuildIndex { .. }
            )
        })
        .cloned()
        .unwrap_or_else(|| PlannedWork::RebuildIndex {
            reason: "a rebuild was asked for".to_string(),
        });
    std::iter::once(index)
        .chain(
            judged
                .iter()
                .filter(|work| {
                    matches!(
                        work,
                        PlannedWork::ComputeEmbeddings | PlannedWork::DiscardEmbeddings { .. }
                    )
                })
                .cloned(),
        )
        .collect()
}

/// The approval of one regeneration: a digest of what it is bound to — the
/// registration's fields, the root's identity, the build that answers, the
/// sidecar and the discard — so a change to any of them makes a token given
/// for the old one stale.
fn approval_token(
    registration: &Registration,
    identity: norn_fs::Identity,
    build: &str,
    sidecar: &str,
    discard: &str,
) -> String {
    let bound = format!(
        "vault_rebuild regeneration\0{}\0{}\0{:?}\0{:?}\0{}\0{}\0{}\0{}",
        registration.name,
        registration.root.as_path().display(),
        registration.schema_source,
        registration.poll_backend,
        crate::transition::identity_text(identity),
        build,
        sidecar,
        discard,
    );
    let digest = ContentHash::of(bound.as_bytes()).to_hex();
    format!("regenerate-{}", &digest[..16])
}

impl<O: EntryOps> Host<O> {
    /// Answer a `vault rebuild`: judge the vault, and unless `dry_run`
    /// discard its main index and start the attach that builds it again.
    ///
    /// A dry run selects the vault as every vault request does and judges it
    /// with nothing withdrawn, held or written. A rebuild judges it first in
    /// the same way, refusing before anything changes, then withdraws the
    /// entry as a registration edit does (`Host::rebuild_entry`) and lets
    /// the ops judge it again under the maintainer lock and discard. A park
    /// the first-use guard raised is admitted and withdrawn; the registry's
    /// parks and an entry a request or work holds refuse in their own terms.
    ///
    /// `Err(HostError)` is a host shutting down; nothing about the vault was
    /// learned.
    pub fn vault_rebuild(
        &self,
        params: &RebuildParams,
    ) -> Result<Result<RebuildReport, ErrorEnvelope>, HostError> {
        let approval = params.approve_regeneration.as_deref();
        let registration = match self.selected_registration(&params.vault) {
            Ok(registration) => registration,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let judged =
            self.ops()
                .rebuild_registration(&registration, approval, !params.dry_run, false);
        if params.dry_run || judged.is_err() {
            return Ok(judged);
        }
        self.rebuild_entry(&params.vault, |registration| {
            self.ops()
                .rebuild_registration(registration, approval, true, true)
        })
    }
}

#[cfg(test)]
mod tests {
    use norn_wire::{VaultName, VaultRoot};

    use super::*;

    fn registration() -> Registration {
        Registration::new(
            VaultName::new("notes").unwrap(),
            VaultRoot::new("/vaults/notes").unwrap(),
        )
    }

    const IDENTITY: norn_fs::Identity = norn_fs::Identity { dev: 1, ino: 2 };

    /// **The approval binds every part of the scope**: the registration's
    /// fields, the root's identity, the build, the sidecar and the discard.
    #[test]
    fn an_approval_changes_with_every_part_of_its_scope() {
        let base = approval_token(&registration(), IDENTITY, "0.2.0+b", "/s", "model x");
        assert_eq!(
            base,
            approval_token(&registration(), IDENTITY, "0.2.0+b", "/s", "model x")
        );
        assert!(base.starts_with("regenerate-"), "{base}");
        let mut moved = registration();
        moved.poll_backend = Some(norn_config::registry::PollBackend::Poll);
        let elsewhere = norn_fs::Identity { dev: 1, ino: 3 };
        for other in [
            approval_token(&moved, IDENTITY, "0.2.0+b", "/s", "model x"),
            approval_token(&registration(), elsewhere, "0.2.0+b", "/s", "model x"),
            approval_token(&registration(), IDENTITY, "0.3.0+c", "/s", "model x"),
            approval_token(&registration(), IDENTITY, "0.2.0+b", "/t", "model x"),
            approval_token(&registration(), IDENTITY, "0.2.0+b", "/s", "model y"),
        ] {
            assert_ne!(other, base);
        }
    }

    /// **A rebuild's work is the index again, then the embedding work the
    /// judgment names**, keeping the judgment's own reason where it owed one.
    #[test]
    fn the_work_is_the_index_and_the_judged_embedding_work() {
        let asked = PlannedWork::RebuildIndex {
            reason: "a rebuild was asked for".into(),
        };
        assert_eq!(rebuild_work(&[]), vec![asked.clone()]);
        assert_eq!(
            rebuild_work(&[PlannedWork::BuildIndex, PlannedWork::ComputeEmbeddings]),
            vec![PlannedWork::BuildIndex, PlannedWork::ComputeEmbeddings]
        );
        let discard = PlannedWork::DiscardEmbeddings {
            reason: "model".into(),
        };
        assert_eq!(
            rebuild_work(std::slice::from_ref(&discard)),
            vec![asked, discard]
        );
    }

    /// **Only the reported token approves**, and a missing model refuses an
    /// approved regeneration.
    #[test]
    fn the_gate_admits_only_the_matching_approval_with_its_resources() {
        let name = registration().name;
        let regeneration = Regeneration::new("b", "/s", "model x", "regenerate-aa");
        let kind = |result: Result<(), ErrorEnvelope>| match result {
            Ok(()) => "ok".to_string(),
            Err(refusal) => match refusal.detail() {
                ErrorDetail::RebuildRefused { refused, .. } => serde_json::to_value(refused)
                    .unwrap()["kind"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                other => panic!("{other:?}"),
            },
        };
        let here = RegenerationResources::Available;
        let missing = RegenerationResources::ModelMissing;
        let given = Some(&regeneration);
        assert_eq!(kind(gate_approval(&name, None, None, here)), "ok");
        assert_eq!(
            kind(gate_approval(&name, Some("regenerate-aa"), None, here)),
            "approval_stale"
        );
        assert_eq!(
            kind(gate_approval(&name, None, given, here)),
            "regeneration_unapproved"
        );
        assert_eq!(
            kind(gate_approval(&name, Some("regenerate-bb"), given, here)),
            "approval_stale"
        );
        assert_eq!(
            kind(gate_approval(&name, Some("regenerate-aa"), given, here)),
            "ok"
        );
        assert_eq!(
            kind(gate_approval(&name, Some("regenerate-aa"), given, missing)),
            "regeneration_unavailable"
        );
    }
}
