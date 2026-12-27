//! What kind of fault a refusal is, read from its code and its detail.
//!
//! **A class answers what the caller should do next**, and nothing finer: change
//! the request, present a credential, name something that is there, re-plan
//! against state that moved, send less, ask again, fix the environment, or
//! report a defect. Every surface reads one class per refusal — the wire
//! route's HTTP status, the command line's exit code — so two surfaces cannot
//! disagree about whether a failure is worth asking again.
//!
//! **The class follows from the code and the detail together.** Most codes
//! carry one class whatever their detail. Ten do not: an untrusted entry is
//! worth asking about again when its watcher or store is being rebuilt, and is
//! not when the environment refused it or its schema does not read; a failed
//! read is retryable when shared count storage was busy and is a defect when
//! the declaration was not the pinned one; a registration withheld across a
//! version change is a conflict while only an approval is missing and an
//! operator matter when the build is blocked; a refused rebuild is a conflict
//! while an approval is missing or stale and an operator matter when it is
//! blocked or cannot regenerate; an audit history that could not save is worth
//! asking about again when it was only busy; a refused recovery of one is a
//! conflict while an approval decides it and follows the history's own cause
//! otherwise, and so is a refused purge of an archive, or one no archive's ID
//! reaches; a refused read of an audit history is missing where no archive has
//! the ID, a conflict where a cursor or an export no longer fits, and follows
//! the history's own cause otherwise; a document whose source was refused
//! is worth asking for again when it changed under the read, is missing when
//! nothing the vault holds stands at its path, is too large past the limit and is
//! an operator matter when the file itself is what refuses; and an apply that did not run takes
//! the class of the cause that kept it from running. So the class is decided
//! here, by a match over [`ErrorDetail`] — which carries exactly one variant
//! per code — and over the detail enums the class depends on, with no wildcard
//! arm: a code, or a variant of those detail enums, minted without a class does
//! not compile. That match is legal only inside this crate, because every one
//! of those enums is `#[non_exhaustive]` to the crates that read them.
//!
//! **[`FaultClass`] is closed, deliberately.** It is not `#[non_exhaustive]`,
//! so a surface mapping a class to a status or an exit code matches it
//! without a wildcard, and a class added here fails to compile at every
//! surface until each one has decided what the new class means to its caller.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::archive::AuditPurgeRefusal;
use crate::audit::AuditFault;
use crate::error::{ErrorDetail, ErrorEnvelope, ReadFailure};
use crate::history::AuditReadRefusal;
use crate::read::cat::SourceRefusal;
use crate::transition::TransitionWithheld;
use crate::trust::UntrustedReason;
use crate::vault::rebuild::RebuildRefusal;
use crate::vault::recover_audit::AuditRecoveryRefusal;

/// What a refusal asks of the caller.
///
/// On the wire a class is the flat string itself: `"request"`,
/// `"unavailable"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultClass {
    /// The caller must change the request: as sent it will be refused
    /// however often it is sent.
    Request,
    /// The request carried no credential the host accepts.
    Unauthorized,
    /// The request names something that is not there.
    Missing,
    /// The request meets state the caller can change, or must re-plan or
    /// re-choose against.
    Conflict,
    /// The request, or the document it asks for whole, is over a size bound.
    TooLarge,
    /// Asking again, with the same request, may succeed.
    Unavailable,
    /// A setting, a file or the environment must change; asking again as is
    /// will not help.
    Operator,
    /// A host defect.
    Defect,
}

impl FaultClass {
    /// Every class, in declaration order.
    pub const ALL: [FaultClass; 8] = [
        FaultClass::Request,
        FaultClass::Unauthorized,
        FaultClass::Missing,
        FaultClass::Conflict,
        FaultClass::TooLarge,
        FaultClass::Unavailable,
        FaultClass::Operator,
        FaultClass::Defect,
    ];
}

impl ErrorEnvelope {
    /// The class of fault this refusal is.
    ///
    /// Read from the detail, which names the same refusal the code does (an
    /// envelope whose two disagree does not parse), and from the detail's own
    /// reason where the class depends on it.
    pub fn fault_class(&self) -> FaultClass {
        self.detail().fault_class()
    }
}

impl ErrorDetail {
    /// The class of fault the refusal this detail belongs to is.
    ///
    /// No arm is a wildcard, here or in the two detail enums below: see the
    /// module documentation.
    pub fn fault_class(&self) -> FaultClass {
        match self {
            ErrorDetail::BadRequest {}
            | ErrorDetail::OutOfBound { .. }
            | ErrorDetail::PartNotTaken { .. }
            | ErrorDetail::CursorNotTaken { .. }
            | ErrorDetail::UnreadableTarget { .. }
            | ErrorDetail::PlanInvalid { .. }
            | ErrorDetail::Unsatisfied { .. }
            | ErrorDetail::UnreadableBound { .. } => FaultClass::Request,
            ErrorDetail::Unauthorized {} | ErrorDetail::HelloRefused {} => {
                FaultClass::Unauthorized
            }
            ErrorDetail::UnknownVerb {}
            | ErrorDetail::UnknownVault { .. }
            | ErrorDetail::UnknownTarget { .. }
            | ErrorDetail::UnknownRule { .. }
            | ErrorDetail::UnknownField { .. }
            | ErrorDetail::TokenUnknownLabel { .. } => FaultClass::Missing,
            ErrorDetail::AmbiguousRoot { .. }
            | ErrorDetail::AmbiguousTarget { .. }
            | ErrorDetail::RegistrationChanged { .. }
            | ErrorDetail::AlreadyServed { .. }
            | ErrorDetail::DuplicateRoot { .. }
            | ErrorDetail::SharedSchema { .. }
            | ErrorDetail::CursorOrderChanged { .. }
            | ErrorDetail::PlanRefused { .. }
            | ErrorDetail::ApprovalRefused { .. }
            | ErrorDetail::RootChanged { .. }
            | ErrorDetail::MigrationRefused { .. }
            | ErrorDetail::EngineNotEnabled { .. }
            | ErrorDetail::DrainRefused {}
            | ErrorDetail::TokenLabelTaken { .. }
            | ErrorDetail::TokenLastToken { .. }
            | ErrorDetail::TransitionUnapproved { .. }
            | ErrorDetail::ReportStale { .. } => FaultClass::Conflict,
            ErrorDetail::RequestTooLarge {} => FaultClass::TooLarge,
            ErrorDetail::EntryNotReady { .. }
            | ErrorDetail::MaintainerContended { .. }
            | ErrorDetail::EntryHeld { .. }
            // Its detail is a string clients do not match on, and its causes
            // — contention past the read's bound, damage being rebuilt — both
            // pass.
            | ErrorDetail::ReaderUnavailable { .. }
            | ErrorDetail::ReloadBusy {}
            // The documented remedy of each of these three is to send the
            // same plan or request again, which finishes or re-plans it.
            | ErrorDetail::ApplyOutcomeUnknown { .. }
            | ErrorDetail::PlanInterrupted { .. }
            | ErrorDetail::OutcomeUnknown {}
            | ErrorDetail::EngineUnavailable { .. }
            | ErrorDetail::Draining {}
            | ErrorDetail::Busy {} => FaultClass::Unavailable,
            ErrorDetail::TokenFileUnreadable {}
            | ErrorDetail::RegistryUnwritable { .. }
            | ErrorDetail::TokenFileUnwritable { .. }
            | ErrorDetail::WriteFailed { .. }
            | ErrorDetail::ReloadFailed { .. }
            | ErrorDetail::RootUnavailable { .. }
            | ErrorDetail::TransitionLedgerRefused { .. }
            | ErrorDetail::HostUnprepared { .. } => FaultClass::Operator,
            ErrorDetail::AuditUnavailable { cause, .. } => audit_fault_class(*cause),
            ErrorDetail::AuditRecoveryRefused { refused, .. } => recovery_refused_class(refused),
            ErrorDetail::AuditPurgeRefused { refused, .. } => purge_refused_class(refused),
            ErrorDetail::AuditReadRefused { refused } => audit_read_class(refused),
            ErrorDetail::TransitionWithheld { withheld, .. } => transition_withheld_class(withheld),
            ErrorDetail::RebuildRefused { refused, .. } => rebuild_refused_class(refused),
            ErrorDetail::SourceRefused { reason, .. } => source_refused_class(reason),
            ErrorDetail::EngineFailed { .. } => FaultClass::Defect,
            ErrorDetail::EntryUntrusted { reason } => untrusted_class(reason),
            ErrorDetail::ReadFailed { failure, .. } => read_failure_class(failure),
            // Nothing was written in any case: the apply is worth sending
            // again exactly when what kept it from running is worth asking
            // about again.
            ErrorDetail::ApplyNotRun { cause, .. } => cause.fault_class(),
        }
    }
}

fn untrusted_class(reason: &UntrustedReason) -> FaultClass {
    match reason {
        UntrustedReason::WatcherOverflow
        | UntrustedReason::WatcherLost { .. }
        | UntrustedReason::StoreDamagedRebuilding { .. }
        | UntrustedReason::StoreDamagedAwaitingDemand { .. } => FaultClass::Unavailable,
        UntrustedReason::EnvironmentalRefusal { .. }
        | UntrustedReason::SchemaUnreadable { .. }
        | UntrustedReason::ControlFileRefused { .. } => FaultClass::Operator,
        UntrustedReason::LegUnwound { .. } => FaultClass::Defect,
    }
}

fn audit_fault_class(cause: AuditFault) -> FaultClass {
    match cause {
        AuditFault::Busy => FaultClass::Unavailable,
        AuditFault::NoSpace
        | AuditFault::NotPermitted
        | AuditFault::Io
        | AuditFault::Damaged
        | AuditFault::Lost
        | AuditFault::NewerFormat => FaultClass::Operator,
    }
}

fn recovery_refused_class(refused: &AuditRecoveryRefusal) -> FaultClass {
    match refused {
        AuditRecoveryRefusal::Unusable { trouble, .. } => audit_fault_class(trouble.cause),
        // The caller approves what stands, or asks for the recovery instead.
        AuditRecoveryRefusal::NewHistoryUnapproved { .. }
        | AuditRecoveryRefusal::ApprovalStale { .. }
        | AuditRecoveryRefusal::RecoveryIsEnough { .. }
        | AuditRecoveryRefusal::NoHistory {} => FaultClass::Conflict,
    }
}

fn transition_withheld_class(withheld: &TransitionWithheld) -> FaultClass {
    match withheld {
        // The caller changes the state by approving the discard or rebuilding.
        TransitionWithheld::RegenerationUnapproved { .. } => FaultClass::Conflict,
        // A rebuild cannot repair what blocks; a file or setting must change.
        TransitionWithheld::Blocked { .. } => FaultClass::Operator,
    }
}

fn rebuild_refused_class(refused: &RebuildRefusal) -> FaultClass {
    match refused {
        // The caller changes the outcome by approving, or by previewing
        // again and approving what stands.
        RebuildRefusal::RegenerationUnapproved { .. } | RebuildRefusal::ApprovalStale { .. } => {
            FaultClass::Conflict
        }
        // A file, a setting or an installed model must change first.
        RebuildRefusal::Blocked { .. } | RebuildRefusal::RegenerationUnavailable { .. } => {
            FaultClass::Operator
        }
    }
}

fn source_refused_class(reason: &SourceRefusal) -> FaultClass {
    match reason {
        // The vault holds no document there, whatever the index still says.
        SourceRefusal::Excluded {} | SourceRefusal::Missing {} | SourceRefusal::NotAFile {} => {
            FaultClass::Missing
        }
        // The file, or who may read it, is what must change.
        SourceRefusal::PermissionDenied {}
        | SourceRefusal::Unreadable { .. }
        | SourceRefusal::NotUtf8 { .. } => FaultClass::Operator,
        SourceRefusal::TooLarge { .. } => FaultClass::TooLarge,
        SourceRefusal::Changed {} => FaultClass::Unavailable,
    }
}

fn purge_refused_class(refused: &AuditPurgeRefusal) -> FaultClass {
    match refused {
        AuditPurgeRefusal::Unknown {} => FaultClass::Missing,
        // The caller approves what stands, or unregisters the vault first.
        AuditPurgeRefusal::Live { .. }
        | AuditPurgeRefusal::Unapproved { .. }
        | AuditPurgeRefusal::ApprovalStale { .. } => FaultClass::Conflict,
        AuditPurgeRefusal::Failed { cause, .. } => audit_fault_class(*cause),
    }
}

fn audit_read_class(refused: &AuditReadRefusal) -> FaultClass {
    match refused {
        AuditReadRefusal::Unknown { .. } => FaultClass::Missing,
        // The caller names the vault, or begins the export again.
        AuditReadRefusal::Live { .. } | AuditReadRefusal::Expired { .. } => FaultClass::Conflict,
        AuditReadRefusal::Unreadable { cause, .. } => audit_fault_class(*cause),
    }
}

fn read_failure_class(failure: &ReadFailure) -> FaultClass {
    match failure {
        ReadFailure::CountCursorExpired {} => FaultClass::Conflict,
        ReadFailure::CountResultCapacity { .. }
        | ReadFailure::CountResultBusy {}
        | ReadFailure::CountResult {}
        | ReadFailure::Statement {}
        | ReadFailure::UnreadableDocument {} => FaultClass::Unavailable,
        ReadFailure::CountResultTooLarge { .. } => FaultClass::Operator,
        ReadFailure::DeclarationNotPinned { .. } => FaultClass::Defect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{AuditTrouble, HistoryId};
    use crate::error::ReasonCode;
    use crate::error::tests::{a_detail, a_name, a_plan};
    use crate::transition::TransitionWithheld;
    use crate::trust::WatcherLossCause;
    use crate::vault::recover_audit::ReplacedHistory;
    use crate::{ControlFile, ControlFileFailure, ReloadStage};

    fn envelope(detail: ErrorDetail) -> ErrorEnvelope {
        ErrorEnvelope::new("refused", detail)
    }

    fn unpurged(refused: AuditPurgeRefusal) -> ErrorEnvelope {
        let history = HistoryId::from_bytes([1; 16]);
        envelope(ErrorDetail::audit_purge_refused(history, refused))
    }

    fn unread(refused: AuditReadRefusal) -> FaultClass {
        envelope(ErrorDetail::audit_read_refused(refused)).fault_class()
    }

    /// The class each code's members fall in, written out independently of
    /// `fault_class`, for the
    /// codes whose class does not depend on their detail. The match carries
    /// no wildcard, so a code minted without a row here does not compile; the
    /// ten whose class depends on the detail answer `None` and are walked
    /// variant by variant below.
    fn stated(code: &ReasonCode) -> Option<FaultClass> {
        use FaultClass::*;
        Some(match code {
            ReasonCode::ServeBadRequest
            | ReasonCode::RequestOutOfBound
            | ReasonCode::RequestPartNotTaken
            | ReasonCode::RequestCursorNotTaken
            | ReasonCode::RequestUnreadableTarget
            | ReasonCode::RequestPlanInvalid
            | ReasonCode::RequestUnsatisfied
            | ReasonCode::VaultUnreadableBound => Request,
            ReasonCode::ServeUnauthorized | ReasonCode::ServeHelloRefused => Unauthorized,
            ReasonCode::ServeUnknownVerb
            | ReasonCode::HostUnknownVault
            | ReasonCode::VaultUnknownTarget
            | ReasonCode::VaultUnknownRule
            | ReasonCode::VaultUnknownField
            | ReasonCode::TokenUnknownLabel => Missing,
            ReasonCode::VaultAmbiguousRoot
            | ReasonCode::VaultAmbiguousTarget
            | ReasonCode::HostRegistrationChanged
            | ReasonCode::HostAlreadyServed
            | ReasonCode::HostDuplicateRoot
            | ReasonCode::HostSharedSchema
            | ReasonCode::VaultCursorOrderChanged
            | ReasonCode::VaultPlanRefused
            | ReasonCode::VaultApprovalRefused
            | ReasonCode::VaultRootChanged
            | ReasonCode::VaultMigrationRefused
            | ReasonCode::EngineNotEnabled
            | ReasonCode::ServeDrainRefused
            | ReasonCode::TokenLabelTaken
            | ReasonCode::TokenLastToken
            | ReasonCode::HostTransitionUnapproved
            | ReasonCode::ServeReportStale => Conflict,
            ReasonCode::ServeRequestTooLarge => TooLarge,
            ReasonCode::HostEntryNotReady
            | ReasonCode::HostMaintainerContended
            | ReasonCode::HostEntryHeld
            | ReasonCode::HostReaderUnavailable
            | ReasonCode::VaultReloadBusy
            | ReasonCode::HostApplyOutcomeUnknown
            | ReasonCode::VaultPlanInterrupted
            | ReasonCode::ServeOutcomeUnknown
            | ReasonCode::EngineUnavailable
            | ReasonCode::ServeDraining
            | ReasonCode::ServeBusy => Unavailable,
            ReasonCode::ServeTokenFileUnreadable
            | ReasonCode::HostRegistryUnwritable
            | ReasonCode::TokenFileUnwritable
            | ReasonCode::VaultWriteFailed
            | ReasonCode::VaultReloadFailed
            | ReasonCode::VaultRootUnavailable
            | ReasonCode::HostTransitionLedgerRefused
            | ReasonCode::ServeHostUnprepared => Operator,
            ReasonCode::EngineFailed => Defect,
            ReasonCode::HostEntryUntrusted
            | ReasonCode::HostReadFailed
            | ReasonCode::HostApplyNotRun
            | ReasonCode::VaultTransitionWithheld
            | ReasonCode::VaultRebuildRefused
            | ReasonCode::VaultSourceRefused
            | ReasonCode::HostAuditUnavailable
            | ReasonCode::VaultAuditRecoveryRefused
            | ReasonCode::HostAuditPurgeRefused
            | ReasonCode::HostAuditReadRefused => return None,
        })
    }

    /// Every untrusted reason, beside the class the table puts it in.
    fn untrusted_reasons() -> Vec<(UntrustedReason, FaultClass)> {
        vec![
            (UntrustedReason::WatcherOverflow, FaultClass::Unavailable),
            (
                UntrustedReason::watcher_lost(WatcherLossCause::Backend, "the stream ended"),
                FaultClass::Unavailable,
            ),
            (
                UntrustedReason::store_damaged_rebuilding("a torn page"),
                FaultClass::Unavailable,
            ),
            (
                UntrustedReason::store_damaged_awaiting_demand("a torn page"),
                FaultClass::Unavailable,
            ),
            (
                UntrustedReason::environmental_refusal("permission denied"),
                FaultClass::Operator,
            ),
            (
                UntrustedReason::schema_unreadable("not yaml"),
                FaultClass::Operator,
            ),
            (
                UntrustedReason::control_file_refused(ControlFileFailure::new(
                    ControlFile::Config,
                    ReloadStage::Parse,
                    "the vault config is invalid",
                )),
                FaultClass::Operator,
            ),
            (
                UntrustedReason::leg_unwound("a worker panicked"),
                FaultClass::Defect,
            ),
        ]
    }

    /// Every read failure, beside the class the table puts it in.
    fn read_failures() -> Vec<(ReadFailure, FaultClass)> {
        vec![
            (ReadFailure::count_cursor_expired(), FaultClass::Conflict),
            (
                ReadFailure::count_result_capacity(Some(500)),
                FaultClass::Unavailable,
            ),
            (ReadFailure::count_result_busy(), FaultClass::Unavailable),
            (ReadFailure::count_result(), FaultClass::Unavailable),
            (ReadFailure::statement(), FaultClass::Unavailable),
            (ReadFailure::unreadable_document(), FaultClass::Unavailable),
            (
                ReadFailure::count_result_too_large(1024),
                FaultClass::Operator,
            ),
            (
                ReadFailure::declaration_not_pinned(Some("a".into()), Some("b".into())),
                FaultClass::Defect,
            ),
        ]
    }

    /// Every code, untrusted reason, read failure, and wrapped apply-not-run
    /// cause resolves to its contracted fault class.
    #[test]
    fn fault_class_mapping_across_codes_untrusted_reads_and_apply_not_run() {
        for code in ReasonCode::ALL {
            let Some(class) = stated(&code) else {
                continue;
            };
            assert_eq!(envelope(a_detail(&code)).fault_class(), class, "{code:?}");
        }
        for (reason, class) in untrusted_reasons() {
            assert_eq!(
                envelope(ErrorDetail::entry_untrusted(reason.clone())).fault_class(),
                class,
                "{reason:?}"
            );
        }
        for cause in AuditFault::ALL {
            let refused = ErrorDetail::audit_unavailable(a_name(), cause, "refused");
            let unrecovered = ErrorDetail::audit_recovery_refused(
                a_name(),
                AuditRecoveryRefusal::unusable(AuditTrouble::new(cause, "refused", "wait"), None),
            );
            let class = match cause {
                AuditFault::Busy => FaultClass::Unavailable,
                _ => FaultClass::Operator,
            };
            assert_eq!(envelope(refused).fault_class(), class, "{cause:?}");
            assert_eq!(envelope(unrecovered).fault_class(), class, "{cause:?}");
            let failed = AuditPurgeRefusal::failed(cause, "refused", true);
            assert_eq!(unpurged(failed).fault_class(), class, "{cause:?}");
            let unreadable = AuditReadRefusal::unreadable(None, None, cause, "refused");
            assert_eq!(unread(unreadable), class, "{cause:?}");
        }
        let id = HistoryId::from_bytes([1; 16]);
        for (refused, class) in [
            (AuditReadRefusal::unknown(id.clone()), FaultClass::Missing),
            (
                AuditReadRefusal::live(id.clone(), vec![a_name()]),
                FaultClass::Conflict,
            ),
            (AuditReadRefusal::expired(id.clone()), FaultClass::Conflict),
        ] {
            assert_eq!(unread(refused), class);
        }
        let replaced = ReplacedHistory::new(
            id.clone(),
            (AuditFault::Lost, "gone".to_owned()),
            ("/data/audit".to_owned(), Vec::new()),
            Vec::new(),
        );
        for refused in [
            AuditRecoveryRefusal::new_history_unapproved(replaced.clone(), "token"),
            AuditRecoveryRefusal::approval_stale(replaced, "token"),
            AuditRecoveryRefusal::recovery_is_enough(id),
            AuditRecoveryRefusal::no_history(),
        ] {
            let refused = ErrorDetail::audit_recovery_refused(a_name(), refused);
            assert_eq!(envelope(refused).fault_class(), FaultClass::Conflict);
        }
        assert_eq!(
            unpurged(AuditPurgeRefusal::unknown()).fault_class(),
            FaultClass::Missing
        );
        for refused in crate::archive::tests::decided_by_the_caller() {
            assert_eq!(unpurged(refused).fault_class(), FaultClass::Conflict);
        }
        for (failure, class) in read_failures() {
            assert_eq!(
                envelope(ErrorDetail::read_failed(failure.clone(), "refused")).fault_class(),
                class,
                "{failure:?}"
            );
        }
        for (withheld, class) in [
            (
                TransitionWithheld::regeneration_unapproved("the embeddings", Vec::new()),
                FaultClass::Conflict,
            ),
            (
                TransitionWithheld::blocked(Vec::new()),
                FaultClass::Operator,
            ),
        ] {
            assert_eq!(
                envelope(ErrorDetail::transition_withheld(a_name(), withheld.clone()))
                    .fault_class(),
                class,
                "{withheld:?}"
            );
        }
        let regeneration = crate::Regeneration::new("0.2.0+b", "/sidecar", "the model", "token");
        for (refused, class) in [
            (
                RebuildRefusal::regeneration_unapproved(regeneration.clone()),
                FaultClass::Conflict,
            ),
            (
                RebuildRefusal::approval_stale(Some(regeneration)),
                FaultClass::Conflict,
            ),
            (RebuildRefusal::approval_stale(None), FaultClass::Conflict),
            (RebuildRefusal::blocked(Vec::new()), FaultClass::Operator),
            (
                RebuildRefusal::regeneration_unavailable("no model"),
                FaultClass::Operator,
            ),
        ] {
            assert_eq!(
                envelope(ErrorDetail::rebuild_refused(a_name(), refused.clone())).fault_class(),
                class,
                "{refused:?}"
            );
        }
        let causes = [
            (ErrorDetail::entry_held(a_name()), FaultClass::Unavailable),
            (
                ErrorDetail::entry_untrusted(UntrustedReason::schema_unreadable("not yaml")),
                FaultClass::Operator,
            ),
            (ErrorDetail::unknown_vault(a_name()), FaultClass::Missing),
            (ErrorDetail::draining(), FaultClass::Unavailable),
        ];
        for (cause, class) in causes {
            let not_run = ErrorDetail::apply_not_run(envelope(cause.clone()), Some(a_plan()));
            assert_eq!(envelope(not_run).fault_class(), class, "{cause:?}");
        }
    }

    /// Every class has a member, so no status or exit code a surface maps a
    /// class to is unreachable.
    #[test]
    fn every_class_has_a_member() {
        let mut reached: Vec<FaultClass> = ReasonCode::ALL
            .iter()
            .filter_map(stated)
            .chain(untrusted_reasons().into_iter().map(|(_, class)| class))
            .chain(read_failures().into_iter().map(|(_, class)| class))
            .collect();
        reached.sort_by_key(|class| FaultClass::ALL.iter().position(|c| c == class));
        reached.dedup();
        assert_eq!(reached, FaultClass::ALL.to_vec());
    }
}
