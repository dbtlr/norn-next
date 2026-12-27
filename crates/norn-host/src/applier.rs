//! The one applier: a resolved plan in, checked and staged whole, published
//! through `norn-fs`'s kernel in the contract's order, committed to the store
//! as one changeset, and answered as a typed outcome.
//!
//! **What the applier owns.** Invariant 4 names one plan vocabulary and one
//! applier; this is that applier, and every write — a verb's one operation, a
//! caller's plan, a repair — reaches the vault through it once it is resolved.
//! The flow is five phases, one module each:
//!
//! - [`observe`] — what each target holds now, at the exact spelling the plan
//!   writes: its before-state, its after-state (landed, whichever writer put
//!   it there), or neither (drift). A case-only rename's two transitions are
//!   one unit, published as the kernel's respell.
//! - [`stage`] — the check-and-stage phase. The root identity, every target's
//!   path and state, every condition, the plan's operations run again from its
//!   before-states through the planner's own ordering and composition
//!   ([`recompose`]) — which must give back exactly the plan's transitions, so
//!   a plan whose transitions say anything its operations do not is refused
//!   before anything is staged — every schema violation a composed result
//!   introduces ([`schema`]), which a forced plan lets through and lists on its
//!   forecast and applied report, judged against the document its content came from
//!   (the planner's one [`lineage`](crate::planner::lineage), followed in the
//!   plan's recorded order, which also refuses a content cycle), and a shadow
//!   for every written target, a create included.
//!   A refusal here discards every shadow and publishes nothing.
//! - [`record`] — what the vault's audit history is told: the change, saved
//!   before anything is published, and its ending, saved after the last write
//!   and before the changeset. A change the history cannot take is not made,
//!   whatever force the plan carries. The change is on the disk before the last
//!   look at the vault, so no wait for the disk falls between that look and the
//!   first write.
//! - [`publish`] — creates, then replaces, then removals, each verified again
//!   by the kernel, with every folder a removal left empty removed after
//!   them; a source is never replaced or removed until every target drawing
//!   on it durably landed. Every publication is recorded in the own-write
//!   ledger the moment it lands.
//! - the changeset — what publication left, committed as one changeset marked
//!   composed through the heal's own derivation
//!   ([`crate::production::commit_plan_changeset_with_context`]); exactly the landed
//!   subset when publication stopped part-way. A control file a plan writes
//!   is no document, so the changeset derives nothing for it: the vault takes
//!   a control file into service by a reload, never through the store.
//!
//! **Landed is judged by content, not by author.** A target whose content
//! already matches its after-state is landed whoever put it there, a
//! hand-edited after-state included, so a plan every one of whose targets
//! already holds its after-state answers applied, every target found, and
//! writes no target, though it can remove a folder that a removal left empty
//! (see [`recompose`]). The one exception is a target whose
//! after-state equals its before-state: it is recomposed from the bytes it
//! holds, so an edit made to change nothing there is refused.
//!
//! A refusal answers with a fresh plan ([`refresh`]); a plan whose own shape
//! is wrong answers `request/plan-invalid` with no plan — operations in a
//! cycle or with a broken identifier, or transitions that are not what the
//! operations do, which name every file they disagree at ([`recompose`]) and
//! are a client's fault to fix by previewing again, never vault drift; a root
//! that is not the plan's answers with no plan; an interruption names what
//! landed; an I/O failure before anything landed wrote no target ([`outcome`]).
//!
//! **Memory.** From staging to publication the applier holds the plan — its
//! operations and one fixed-size transition per target — one fixed-size
//! staged record per target, its already-opened vault view (reused by commit
//! deaths), and bounded pre-derived post-state facts (capped at
//! `PRE_DERIVED_BODY_CAP`, never carried moves) so changeset commit skips
//! re-parsing after its disk read-back confirms each hash. The observed and
//! composed raw byte buffers are dropped when staging finishes.
//! A document a move carries byte for byte — by the planner's one rule,
//! `crate::planner::lineage::Carried` — is observed streamed ([`observe`]),
//! recomposed unread, and staged as the write kernel's streamed copy of its
//! source, a create's or a refilled name's replace. **No copy once
//! indexed**: its links are read from the index where the index derived
//! them from the bytes the plan carries; where the index does not vouch for
//! them, the file standing at the plan's hash — the source, or a re-send's
//! landed destination — is read whole once, one copy, as planning reads it
//! where its index lags. A re-sent plan must finish over a vault whose index
//! has not taken in what the vault holds, so a check never
//! refuses a plan for what the index has not yet seen, but one: a match set is
//! a fact only the index can answer, so [`match_set`] refuses where the index
//! cannot vouch for a document that is no landed target of the plan.
//!
//! **Who applies here.** The apply job, which takes the entry's claim,
//! derives the facts delivered by then, plans an authored plan through the
//! planner, and hands the resolved plan here with the entry's vault root,
//! root identity, shadow home, own-write ledger and store, and a question it
//! asks just before the first publication: whether its leg still stands. Yes
//! records the mark from which an apply dropped unanswered may have landed
//! targets; no is a teardown, and the applier removes every shadow and
//! publishes nothing.

mod match_set;
mod observe;
mod outcome;
mod place;
mod publish;
mod recompose;
mod record;
mod refresh;
mod schema;
mod shape;
mod stage;

use norn_fs::ExclusionSpec;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_fs::{Act, OwnWrites, ShadowHome};
use norn_store::audit::DurableRefusal;
use norn_store::{IncrementProvenance, Store};
use norn_wire::{
    AppliedTarget, AuditDetail, ChangesetOutcome, DocumentPath, FolderPath, Forecast,
    InterruptionCause, RefusedCheck, ResolvedPlan, RootIdentity, SchemaViolation, TargetResult,
};

pub(crate) use outcome::{Applied, ApplyOutcome, Interrupted, Unapproved};
pub(crate) use record::{ChangeEnding, ChangeRecorder, PlannedChange, TextOf, observed};

use crate::derivation::Declared;
use crate::planner::control::{SchemaPlace, role_at};
use crate::planner::forecast::forecast;
use crate::planner::match_set::is_match_set;
use crate::planner::view::{TreeView, VaultView};
use crate::production::{PlanEffect, commit_plan_changeset_with_context, pinned_declaration};
#[cfg(feature = "induced-failure")]
pub(crate) use observe::copied_sources;
use place::Ground;
use publish::{Progress, Publisher, Stopped};
use schema::Citations;
pub(crate) use schema::{Held, Holdings, PreDerived, Standing, standing, verdict};
pub(crate) use stage::Links;
#[cfg(test)]
pub(crate) use stage::kernel_refusing;
use stage::{CheckedLinks, Stop};

/// Where a publication act is recorded so the watcher's echo of it is known
/// as the applier's own.
///
/// **Only an act is recorded**, at the moment it lands and ahead of the
/// folder sync behind it: never a landing a re-send merely confirmed, which
/// caused no event (see [`OwnWrites::acted`]).
pub(crate) trait OwnWriteLedger {
    /// Record `act`, whose path is relative to the vault root.
    fn acted(&self, act: &Act<'_>);
}

impl OwnWriteLedger for OwnWrites {
    fn acted(&self, act: &Act<'_>) {
        // The applier records only acts published under the vault root, whose
        // paths are vault-relative and which the ledger always normalizes; a
        // refusal would be a path outside the vault.
        let recorded = OwnWrites::acted(self, act);
        debug_assert!(recorded.is_ok(), "a plan's path is inside its vault");
    }
}

/// The one applier, over one vault.
///
/// Everything it acts on is handed to it: the entry's vault root as it is
/// spelled, the root's identity as the entry proved it, the roots its walk
/// does not enter, its shadow home and its own-write recorder. It holds no
/// state between applies.
pub(crate) struct Applier<'a> {
    /// The vault root, as it is spelled.
    pub(crate) anchor: &'a Path,
    /// The `(device, inode)` of the vault root.
    pub(crate) root: norn_fs::Identity,
    /// The roots the vault's walk does not enter.
    pub(crate) exclusions: &'a ExclusionSpec,
    /// Where the vault schema the registration reads lives, which a schema
    /// write lands at.
    pub(crate) schema: &'a SchemaPlace,
    /// Where written targets are staged.
    pub(crate) shadows: &'a ShadowHome,
    /// Where each publication is recorded.
    pub(crate) own_writes: &'a dyn OwnWriteLedger,
    /// Where the change is saved before anything is published, and its
    /// outcome after.
    pub(crate) recorder: &'a dyn ChangeRecorder,
    /// Asked once, after every target is staged and just before the first
    /// is published, whether publication may begin: the apply job's check
    /// that its leg still stands, which records the progress mark — from
    /// which an apply dropped unanswered may have landed targets — where it
    /// does. An answer of no is a teardown the apply stops at: every shadow
    /// is removed and nothing is published.
    pub(crate) publishing: &'a dyn Fn() -> bool,
    /// Asked of a plan requiring a match set, once every target is staged
    /// and before `publishing`: whether the vault's watcher has observed a
    /// change since the apply's intake. An answer of yes refuses the plan,
    /// since which documents match is then not known.
    pub(crate) overtaken: &'a dyn Fn() -> bool,
    /// Where the plan's resolution change set is computed again: the apply
    /// job's one snapshot, taken after its intake the first time a read asks
    /// for it. Released before a changeset commits, so no read snapshot is
    /// held over the store's write; a refusal publication met before anything
    /// landed is answered while it is still held, or on one taken then, since
    /// nothing has committed since the job's intake.
    pub(crate) links: Links<'a>,
    /// What an approved write is held to, and `None` for any other.
    pub(crate) approving: Option<Approving<'a>>,
}

/// Whether a plan and its forecast are the ones approved, giving back the
/// forecast of one that is not.
pub(crate) type Matches<'a> =
    dyn Fn(&ResolvedPlan, Box<Forecast>) -> Result<(), Box<Forecast>> + 'a;

/// What an approved write is held to between its checks and its staging.
///
/// **The checks that judge an approved plan are the ones that give its
/// forecast**, so the plan is judged once: the forecast is read off them as a
/// preview reads it, handed to `matches`, and the same checked plan is staged
/// where it matches.
///
/// **The plan is a change from its match on.** A stop before it is what the
/// planning gave, and no record of it is saved. One after it, at staging or
/// later, is answered and recorded as any write's is.
///
/// **The write kernel judges a plan that does not match, and not one that
/// does.** A preview asks it to judge every target as staging would meet it.
/// Staging asks the same of a plan that matched, and a plan that did not is
/// about to be answered with an approval of its own, which only a plan that
/// could be written may have.
#[derive(Clone, Copy)]
pub(crate) struct Approving<'a> {
    /// The comparison with the approval.
    pub(crate) matches: &'a Matches<'a>,
    /// Where the judgment of the plan's schema is kept, for a repair to hold
    /// to its claims before `matches` is asked.
    pub(crate) judged: Option<&'a RefCell<Option<Whole>>>,
    /// Set once the plan matched: from here on the write is one like any other.
    pub(crate) accepted: &'a std::cell::Cell<bool>,
}

impl Applier<'_> {
    /// Apply `plan`, committing what lands to `store`.
    ///
    /// **The store is lent in a cell, not held**, because the job's one read
    /// handle may be minted off it while the applier runs: `links` mints it
    /// the first time a read asks — the check of a plan whose planning read
    /// no links, or the fresh plan a refusal resolves — and gives it back
    /// before the changeset commits. The applier borrows the store only for
    /// the statement that reads its pin and for the commit, and no link is
    /// read across either.
    #[cfg(test)]
    pub(crate) fn apply(&self, plan: ResolvedPlan, store: &RefCell<&mut Store>) -> ApplyOutcome {
        self.apply_with_declared(plan, store, None)
    }

    /// Apply `plan`, reusing an already-loaded pinned `declared` model when the
    /// caller (such as the production apply job) already holds it in memory.
    pub(crate) fn apply_with_declared(
        &self,
        plan: ResolvedPlan,
        store: &RefCell<&mut Store>,
        declared: Option<&Declared>,
    ) -> ApplyOutcome {
        // A plan its approval has not been compared with is not yet a change.
        let stopped = |change: &PlannedChange, outcome: ApplyOutcome| match self.approving {
            Some(_) => outcome,
            None => self.stopped(change, outcome),
        };
        let found = self.root_identity();
        if plan.root != found {
            let change = PlannedChange::of(&plan, None, found.clone(), self.schema);
            return stopped(
                &change,
                ApplyOutcome::RootChanged {
                    expected: plan.root,
                    found,
                    healing: Vec::new(),
                },
            );
        }
        let view = match TreeView::open(self.anchor, self.exclusions, self.schema) {
            Ok(view) => view,
            Err(error) => {
                let change = PlannedChange::of(&plan, None, found, self.schema);
                let failed = write_failed(plan, error.to_string(), Vec::new());
                return stopped(&change, failed);
            }
        };
        let mut change = PlannedChange::of(&plan, Some(view.normalizer()), found, self.schema);
        let owned_declared;
        let declared = match declared {
            Some(declared) => declared,
            None => match pinned_declaration(&mut store.borrow_mut()) {
                Ok(loaded) => {
                    owned_declared = loaded;
                    &owned_declared
                }
                Err(failure) => {
                    let failed = write_failed(plan, format!("{failure:?}"), Vec::new());
                    return stopped(&change, failed);
                }
            },
        };
        let stores_text = self.recorder.detail() == AuditDetail::Full;
        let mut citations = Citations::default();
        let refusing = |stop: Stop, plan: ResolvedPlan, citations: Citations| match stop {
            Stop::Refused(checks) => self.refuse(plan, declared, checks, citations),
            Stop::Invalid(fault) => ApplyOutcome::Invalid(fault),
            Stop::RootReplaced => self.root_replaced(plan),
            Stop::Failed(detail) => write_failed(plan, detail, Vec::new()),
            Stop::Unread(refusal) => ApplyOutcome::Unread {
                refusal,
                healing: Vec::new(),
            },
        };
        let mut judged = None;
        let wants_judgment = self.approving.and_then(|approving| approving.judged);
        let checked = stage::check_judging(
            &plan,
            &view,
            declared,
            self.links,
            &mut citations,
            wants_judgment.is_some().then_some(&mut judged),
            stage::Keeping {
                for_apply: true,
                texts: stores_text,
            },
        );
        if let Some(keep) = wants_judgment {
            *keep.borrow_mut() = judged;
        }
        let checked = match checked {
            Ok(checked) => checked,
            Err(unfit) => {
                let outcome = refusing(Stop::from(unfit), plan, citations);
                return stopped(&change, outcome);
            }
        };
        if let Some(approving) = self.approving {
            let matched = forecasted(&plan, &view, &checked, &citations).and_then(|forecast| {
                let matched = (approving.matches)(&plan, Box::new(forecast));
                if matched.is_err() {
                    stage::judge(&self.ground(), &plan, view.normalizer(), &checked)?;
                }
                Ok(matched)
            });
            match matched {
                Ok(Ok(())) => approving.accepted.set(true),
                Ok(Err(forecast)) => {
                    return ApplyOutcome::Unapproved(Box::new(Unapproved { plan, forecast }));
                }
                // The schema passed the plan, so its judgment is not what
                // stops it, and is not answered.
                Err(stop) => {
                    if let Some(keep) = wants_judgment {
                        *keep.borrow_mut() = None;
                    }
                    return refusing(stop, plan, citations);
                }
            }
        }
        let mut staged = match stage::stage(
            &self.ground(),
            self.shadows,
            &plan,
            view.normalizer(),
            checked,
        ) {
            Ok(staged) => staged,
            Err(stop) => {
                let outcome = refusing(stop, plan, citations);
                return self.stopped(&change, outcome);
            }
        };
        let vault = view.into_vault();
        let forced = std::mem::take(&mut staged.forced);
        let links = std::mem::take(&mut staged.links);
        let pre_derived = std::mem::take(&mut staged.pre_derived);
        // The change is on the disk before the last look at the files, so no
        // wait for the disk falls between that look and the first write.
        if let Err(stopped) = self.begin(&plan, &mut change, &mut staged) {
            drop(pre_derived);
            stage::discard_all(&self.ground(), self.shadows, &plan, staged.targets);
            return match stopped {
                Unbegun::Unrecorded(refusal) => ApplyOutcome::Unrecorded {
                    vault: plan.vault.registered_name().clone(),
                    refusal,
                },
                Unbegun::Unread(path) => {
                    let detail = format!(
                        "`{path}` could not be read as the plan has it while its text was being \
                         saved in the audit history"
                    );
                    self.ended_unwritten(&change, write_failed(plan, detail, Vec::new()))
                }
            };
        }
        if plan.conditions.iter().any(is_match_set) && (self.overtaken)() {
            drop(pre_derived);
            stage::discard_all(&self.ground(), self.shadows, &plan, staged.targets);
            let checks = match_set::overtaken(&plan);
            let refused = self.refuse(plan, declared, checks, citations);
            return self.ended_unwritten(&change, refused);
        }
        if !(self.publishing)() {
            drop(pre_derived);
            stage::discard_all(&self.ground(), self.shadows, &plan, staged.targets);
            return self.ended_unwritten(&change, ApplyOutcome::StoodDown);
        }
        let publisher = Publisher {
            ground: self.ground(),
            shadows: self.shadows,
            own_writes: self.own_writes,
        };
        let (progress, stopped) = {
            #[cfg(feature = "induced-failure")]
            let _timing = norn_store::profiling::span("write.apply.publish");
            publisher.publish(&plan, staged)
        };
        // Saved ahead of the changeset, so a host that dies while its index
        // commits has said what became of the files.
        self.recorder
            .finish(record::published(&change, &progress, stopped.as_ref()));
        self.answer(
            plan,
            progress,
            stopped,
            (forced, citations),
            links,
            declared,
            &vault,
            pre_derived,
            store,
        )
    }

    /// `outcome` of `change`, which stopped before it was begun, recorded
    /// where it can be.
    fn stopped(&self, change: &PlannedChange, outcome: ApplyOutcome) -> ApplyOutcome {
        if let Some((why, cause)) = record::unpublished(&outcome) {
            self.recorder.stopped(change, why, &cause);
        }
        outcome
    }

    /// `outcome` of `change`, which was begun and wrote nothing, recorded.
    fn ended_unwritten(&self, change: &PlannedChange, outcome: ApplyOutcome) -> ApplyOutcome {
        if let Some((why, cause)) = record::unpublished(&outcome) {
            self.recorder.finish(change.unwritten(why, cause));
        }
        outcome
    }

    /// Save `change` as pending, with what the check saw of its targets and,
    /// where the history stores it, their text.
    fn begin(
        &self,
        plan: &ResolvedPlan,
        change: &mut PlannedChange,
        staged: &mut stage::StagedPlan,
    ) -> Result<(), Unbegun> {
        let seen = std::mem::take(&mut staged.seen);
        change.changing(&seen.fields);
        if self.recorder.detail() == AuditDetail::Metadata {
            return self
                .recorder
                .begin(change, None)
                .map_err(Unbegun::Unrecorded);
        }
        let texts = record::Texts::new(
            (self.ground(), self.shadows),
            plan,
            change,
            &seen,
            &staged.targets,
        );
        self.recorder
            .begin(change, Some(&mut |entry| texts.of(entry)))
            .map_err(Unbegun::Unrecorded)?;
        match texts.unread() {
            None => Ok(()),
            Some(path) => Err(Unbegun::Unread(path.clone())),
        }
    }

    /// The outcome of a publication that ran as far as `progress`, whose
    /// force let `forced` through citing `citations`, under the declaration
    /// `declared`.
    #[allow(clippy::too_many_arguments)]
    fn answer(
        &self,
        plan: ResolvedPlan,
        progress: Progress,
        stopped: Option<Stopped>,
        (forced, citations): (Vec<SchemaViolation>, Citations),
        links: CheckedLinks,
        declared: &Declared,
        vault: &norn_fs::Vault,
        pre_derived: std::collections::BTreeMap<norn_store::DocumentPath, PreDerived>,
        store: &RefCell<&mut Store>,
    ) -> ApplyOutcome {
        // A control file is no document, so what a plan writing one left is
        // no document the changeset derives: the reload that takes it into
        // service is the host's, never a row of the store.
        let effects: Vec<PlanEffect> = progress
            .effects
            .iter()
            .filter(|effect| role_at(effect.path.as_str()).is_none())
            .cloned()
            .collect();
        let changeset = if effects.is_empty() {
            ChangesetOutcome::Committed
        } else {
            // Nothing reads the plan's links once a target landed, so the
            // snapshot they were read on is given back before the changeset
            // commits over it.
            self.links.release();
            let committed = {
                #[cfg(feature = "induced-failure")]
                let _timing = norn_store::profiling::span("write.apply.commit");
                commit_plan_changeset_with_context(
                    &mut store.borrow_mut(),
                    self.anchor,
                    self.exclusions,
                    &effects,
                    IncrementProvenance::Composed,
                    Some(declared),
                    Some(vault),
                    pre_derived,
                )
            };
            match committed {
                Ok(_) => ChangesetOutcome::Committed,
                Err(_) => ChangesetOutcome::Healing,
            }
        };
        // Each transition's result, indexed once, so both lists below are
        // linear in the plan; a transition published twice keeps its first.
        let mut result_of: Vec<Option<TargetResult>> = vec![None; plan.transitions.len()];
        for &(index, result) in &progress.results {
            result_of[index].get_or_insert(result);
        }
        let landed: Vec<DocumentPath> = plan
            .transitions
            .iter()
            .zip(&result_of)
            .filter(|(_, result)| result.is_some())
            .map(|(transition, _)| transition.path.clone())
            .collect();
        let Some(stopped) = stopped else {
            let targets = plan
                .transitions
                .iter()
                .zip(&result_of)
                .filter_map(|(transition, result)| {
                    Some(AppliedTarget::new(transition.path.clone(), (*result)?))
                })
                .collect();
            return ApplyOutcome::Applied(Applied {
                plan,
                changeset,
                targets,
                folders_made: folder_paths(&progress.folders_made),
                folders_removed: folder_paths(&progress.folders_removed),
                links,
                forced,
                citations,
            });
        };
        if progress.published {
            let cause = match stopped {
                Stopped::ForeignEdit { path, .. } => InterruptionCause::foreign_edit(path),
                Stopped::NameTaken { path } => InterruptionCause::name_taken(path),
                Stopped::RootReplaced => {
                    InterruptionCause::io_failure("the vault root was replaced during publication")
                }
                Stopped::Io(detail) => InterruptionCause::io_failure(detail),
            };
            // What the force let through in a target that did not land is
            // not written; a re-send that lands it lists it then.
            let forced = forced
                .into_iter()
                .filter(|violation| landed.contains(&violation.path))
                .collect();
            return ApplyOutcome::Interrupted(Box::new(Interrupted {
                plan,
                landed,
                cause,
                forced,
                citations,
                changeset,
            }));
        }
        let healing = if changeset == ChangesetOutcome::Healing {
            plan.transitions
                .iter()
                .map(|transition| transition.path.clone())
                .collect()
        } else {
            Vec::new()
        };
        let outcome = match stopped {
            Stopped::ForeignEdit { path, holds } => self.refuse(
                plan,
                declared,
                vec![RefusedCheck::drifted(path, holds)],
                citations,
            ),
            Stopped::NameTaken { path } => self.refuse(
                plan,
                declared,
                vec![RefusedCheck::name_taken(path)],
                citations,
            ),
            Stopped::RootReplaced => self.root_replaced(plan),
            Stopped::Io(detail) => write_failed(plan, detail, Vec::new()),
        };
        outcome.with_confirmed_progress(landed, healing)
    }

    /// Refuse `plan` for `checks`, answering with a fresh plan judged under
    /// `declared`, every violation in the answer citing its rules through
    /// `citations`.
    fn refuse(
        &self,
        plan: ResolvedPlan,
        declared: &Declared,
        checks: Vec<RefusedCheck>,
        citations: Citations,
    ) -> ApplyOutcome {
        match TreeView::open(self.anchor, self.exclusions, self.schema) {
            Ok(view) => {
                refresh::refuse_and_refresh(plan, &view, declared, checks, self.links, citations)
            }
            Err(error) => write_failed(plan, error.to_string(), Vec::new()),
        }
    }

    /// The answer when the root the plan was staged under is no longer the
    /// directory the root's spelling names.
    fn root_replaced(&self, plan: ResolvedPlan) -> ApplyOutcome {
        root_replaced(self.anchor, plan)
    }

    /// The ground the plan's targets land on.
    fn ground(&self) -> Ground<'_> {
        Ground {
            vault: self.anchor,
            root: self.root,
            schema: self.schema,
        }
    }

    /// The vault's root identity, as the wire spells it.
    fn root_identity(&self) -> RootIdentity {
        RootIdentity::from_device_and_inode(self.root.dev, self.root.ino)
    }
}

/// Why a staged change was not begun, so nothing of it is published.
enum Unbegun {
    /// The audit history could not take its record.
    Unrecorded(DurableRefusal),
    /// The history stores text, and this target's could not be read. The
    /// change is recorded as pending.
    Unread(DocumentPath),
}

/// Preview the resolved `plan` over the vault at `anchor`: judge it as an
/// apply would, reading the vault and writing nothing.
///
/// **The judgment is the apply's own**: the root identity, then every check
/// [`stage::check`] runs — each target at its before- or after-state, every
/// condition, the operations recomposed from the before-states, the schema —
/// then the write kernel's own judgment of every written target in the order
/// it publishes, as staging would meet it ([`stage::judge`]): its descent to
/// the target through no link and what stands at the name, staging nothing.
/// Where an apply would go on to stage a shadow, the answer is the same plan
/// with its forecast from what the vault holds, the advisories on its links
/// read off its resolution change set computed again through `links`; where
/// it would not, the answer is the outcome an apply of the plan over the same
/// files ends in — a refusal with its fresh plan, a fault in the plan's
/// shape, a root replaced, or a vault that could not be read, which an apply
/// answers as a write that failed before anything landed. So what a caller
/// previewed is what applies, and a plan an interruption left part-landed
/// previews as itself.
pub(crate) fn preview(
    plan: ResolvedPlan,
    anchor: &Path,
    root: norn_fs::Identity,
    exclusions: &ExclusionSpec,
    schema: &SchemaPlace,
    declared: &Declared,
    links: Links<'_>,
) -> Previewed {
    previewing(
        plan,
        anchor,
        root,
        (exclusions, schema),
        declared,
        links,
        None,
    )
}

/// [`preview`] the resolved `plan`, and judge its schema whole by the same
/// one check: the preview's answer, and, where the schema is the one thing
/// left to stop the plan, what the check concludes of it — the violations
/// it introduces and every finding each document it writes holds
/// ([`Whole`]).
///
/// **One check serves both**, so the answer is exactly [`preview`]'s. Where
/// another check stops the plan first — drift, a failed condition, a shape
/// that is not what its operations do, a link whose resolution moved, a vault
/// or a snapshot that does not read — or the kernel's judgment of its targets
/// stops a plan the schema passed, or its forecast does not read, no
/// judgment is answered, and the answer is that cause, as an apply or a
/// preview of the plan answers it: the judgment is answered only beside the
/// preview it completes.
///
/// A repair reads it (`crate::apply`'s repair) to hold the plan it planned
/// to the plan's own claims, its preview answering from the same check.
pub(crate) fn preview_judged(
    plan: ResolvedPlan,
    anchor: &Path,
    root: norn_fs::Identity,
    exclusions: &ExclusionSpec,
    schema: &SchemaPlace,
    declared: &Declared,
    links: Links<'_>,
) -> (Previewed, Option<Whole>) {
    let mut whole = None;
    let answer = previewing(
        plan,
        anchor,
        root,
        (exclusions, schema),
        declared,
        links,
        Some(&mut whole),
    );
    (answer, whole)
}

/// What a preview of a resolved plan answers: the same plan and its
/// forecast, or the outcome an apply of it would end in.
pub(crate) type Previewed = Result<(ResolvedPlan, Forecast), Box<ApplyOutcome>>;

/// What the applier's check concludes of a plan's schema: the violations it
/// introduces, and every finding each document it writes holds
/// ([`preview_judged`]).
#[derive(Debug, Default)]
pub(crate) struct Whole {
    /// The violations the plan introduces, each citing its rules by this
    /// judgment's own numbering.
    pub(crate) introduced: Vec<SchemaViolation>,
    /// Every finding each document the plan writes holds, by the path it is
    /// written at.
    pub(crate) holdings: Holdings,
    /// The rule sets the violations cite.
    pub(crate) rule_sets: Vec<norn_wire::RuleSet>,
}

/// [`preview`] `plan`, and where `whole` asks, keep what its check concludes
/// of its schema there ([`preview_judged`]).
fn previewing(
    plan: ResolvedPlan,
    anchor: &Path,
    root: norn_fs::Identity,
    (exclusions, schema): (&ExclusionSpec, &SchemaPlace),
    declared: &Declared,
    links: Links<'_>,
    whole: Option<&mut Option<Whole>>,
) -> Previewed {
    let found = RootIdentity::from_device_and_inode(root.dev, root.ino);
    if plan.root != found {
        return Err(Box::new(ApplyOutcome::RootChanged {
            expected: plan.root,
            found,
            healing: Vec::new(),
        }));
    }
    let view = match TreeView::open(anchor, exclusions, schema) {
        Ok(view) => view,
        Err(error) => return Err(Box::new(write_failed(plan, error.to_string(), Vec::new()))),
    };
    let ground = Ground {
        vault: anchor,
        root,
        schema,
    };
    let mut citations = Citations::default();
    let mut judged = None;
    let checked = stage::check_judging(
        &plan,
        &view,
        declared,
        links,
        &mut citations,
        whole.is_some().then_some(&mut judged),
        stage::Keeping::default(),
    );
    let stop = match checked {
        Ok(checked) => match stage::judge(&ground, &plan, view.normalizer(), &checked)
            .and_then(|()| forecasted(&plan, &view, &checked, &citations))
        {
            Ok(forecast) => {
                // The judgment is answered only beside the answer it judged: a
                // forecast that fails answers the write that failed, which the
                // schema did not stop.
                if let Some(whole) = whole {
                    *whole = judged;
                }
                return Ok((plan, forecast));
            }
            // The kernel stops the plan after the schema passed it: the
            // schema is not what stops it, so its judgment is not answered.
            Err(stop) => stop,
        },
        Err(unfit) => {
            // Where the schema alone refuses the plan, the check reached it
            // with nothing else stopping the plan and set `judged`; any
            // other stop left it `None`.
            if let Some(whole) = whole {
                *whole = judged;
            }
            Stop::from(unfit)
        }
    };
    Err(Box::new(match stop {
        Stop::Refused(checks) => {
            refresh::refuse_and_refresh(plan, &view, declared, checks, links, citations)
        }
        Stop::Invalid(fault) => ApplyOutcome::Invalid(fault),
        Stop::RootReplaced => root_replaced(anchor, plan),
        Stop::Failed(detail) => write_failed(plan, detail, Vec::new()),
        Stop::Unread(refusal) => ApplyOutcome::Unread {
            refusal,
            healing: Vec::new(),
        },
    }))
}

/// What `plan`, which `checked` passed, would do beyond its transitions. The one
/// forecast there is: a preview answers it, and an approved write is held to
/// it.
fn forecasted(
    plan: &ResolvedPlan,
    view: &TreeView,
    checked: &stage::Checked,
    citations: &Citations,
) -> Result<Forecast, Stop> {
    let forecasted = forecast(&plan.transitions, view).map_err(|error| error.to_string());
    #[cfg(test)]
    let forecasted = match FORECAST_FAILS.with(std::cell::Cell::get) {
        true => Err("the forecast failed, as a case asked".to_string()),
        false => forecasted,
    };
    let mut forecast = forecasted.map_err(Stop::Failed)?;
    forecast.landed = checked
        .landed
        .iter()
        .map(|&index| plan.transitions[index].path.clone())
        .collect();
    forecast.incomplete_link_holders = checked.links.incomplete_holders.clone();
    Ok(forecast
        .with_forced(checked.forced.clone(), citations.cited_by(&checked.forced))
        .with_links(checked.links.advisories.clone()))
}

#[cfg(test)]
thread_local! {
    /// Whether a preview's forecast fails on this thread, as a vault that
    /// stops reading after the check passed the plan would make it: a stop
    /// after the schema judgment, which a repair's guard must answer as the
    /// applier answers it.
    static FORECAST_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `run`, with every preview's forecast on this thread failing.
#[cfg(test)]
pub(crate) fn forecast_failing<T>(run: impl FnOnce() -> T) -> T {
    FORECAST_FAILS.with(|fails| fails.set(true));
    let ran = run();
    FORECAST_FAILS.with(|fails| fails.set(false));
    ran
}

/// The answer when the root at `anchor` the plan was judged under is no
/// longer the directory the root's spelling names.
fn root_replaced(anchor: &Path, plan: ResolvedPlan) -> ApplyOutcome {
    match norn_fs::path_identity(anchor) {
        Ok(Some(now)) => ApplyOutcome::RootChanged {
            expected: plan.root,
            found: RootIdentity::from_device_and_inode(now.dev, now.ino),
            healing: Vec::new(),
        },
        _ => write_failed(plan, "the vault root was replaced".to_string(), Vec::new()),
    }
}

fn write_failed(plan: ResolvedPlan, detail: String, landed: Vec<DocumentPath>) -> ApplyOutcome {
    ApplyOutcome::WriteFailed {
        plan,
        detail,
        landed,
        healing: Vec::new(),
    }
}

/// Folders as the wire names them.
fn folder_paths(folders: &BTreeSet<PathBuf>) -> Vec<FolderPath> {
    folders
        .iter()
        .filter_map(|folder| FolderPath::new(folder.to_str()?).ok())
        .collect()
}

#[cfg(all(test, feature = "induced-failure"))]
mod induced;
#[cfg(test)]
mod tests;
