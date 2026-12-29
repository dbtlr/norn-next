//! Where a vault stands, said to a person: the roll-up's attention reasons,
//! an untrusted state, a control file that refused, and an advisory, each as
//! a sentence that names what happened and what to do next.
//!
//! `vault status` and `doctor` read these. Host-written detail is the host's
//! own account and is shown as it is, quoted as data; the words around it
//! add only the meaning of the kind and the next step. A kind this client
//! does not know is shown as data.
//!
//! A command a next step names starts with the invocation's own globals
//! (`Globals::invocation`), so it reaches the same host; where those cannot
//! be shown faithfully (`None`), the step is said in words.
use loomcli_core::ViewContext;
use norn_console::{literal, tally};

use crate::check::work_words;
use norn_wire::{
    Advisory, Attention, AuditLook, AuditTrouble, ControlFile, ControlFileFailure, Drift,
    ErrorDetail, ErrorEnvelope, PendingTransition, Published, ReloadStage, RollUp,
    TransitionDirection, TrustState, UntrustedReason, VaultName,
};
use serde::Serialize;

/// The registry roll-up's counts as tally rows, under a header that holds the
/// total.
pub(crate) fn roll_up_tally(roll_up: &RollUp, ctx: &ViewContext) -> String {
    let vaults = roll_up.vaults();
    let noun = if vaults == 1 { "vault" } else { "vaults" };
    let rows = [
        ("ready", roll_up.ready()),
        ("warming", roll_up.warming()),
        ("untrusted", roll_up.untrusted()),
        ("parked", roll_up.parked()),
        ("unattached", roll_up.unattached()),
    ]
    .map(|(state, count)| (state.to_owned(), count));
    tally(&format!("{vaults} {noun} by state"), &rows, ctx)
}

/// One message line for each reason a vault in the roll-up wants attention.
/// `command` starts each command a next step names.
pub(crate) fn attention_lines(roll_up: &RollUp, command: Option<&str>) -> String {
    let attention = roll_up.attention().iter();
    attention
        .map(|reason| attention_line(reason, command))
        .collect()
}

/// The registry roll-up on one line, then its attention reasons, as `doctor`
/// shows it.
pub(crate) fn roll_up_lines(roll_up: &RollUp, command: Option<&str>) -> String {
    let counts = format!(
        "Vaults: {} (ready {}, warming {}, untrusted {}, parked {}, unattached {})\n",
        roll_up.vaults(),
        roll_up.ready(),
        roll_up.warming(),
        roll_up.untrusted(),
        roll_up.parked(),
        roll_up.unattached(),
    );
    counts + &attention_lines(roll_up, command)
}

/// One roll-up attention reason: the vault, a short label, and what to do.
fn attention_line(attention: &Attention, command: Option<&str>) -> String {
    let (name, text) = match attention {
        Attention::Untrusted { name, reason, .. } => {
            (name, format!("untrusted. {}", untrusted_text(reason)))
        }
        Attention::Parked { name, code, .. } => (
            name,
            format!(
                "parked. Every request against the vault is refused ({}). Run {} for the \
                 reason.",
                code_text(code),
                follow_up(command, "vault status", name)
            ),
        ),
        Attention::ReadsRefusing { name, detail, .. } => (
            name,
            format!(
                "reads refusing: {}. {READS_REFUSING_NEXT}",
                sentence(&literal(detail))
            ),
        ),
        Attention::AuditUnavailable { name, trouble, .. } => (
            name,
            format!(
                "{}. {}",
                audit_trouble_label(trouble).to_lowercase(),
                audit_trouble_text(name, trouble, command)
            ),
        ),
        Attention::ReloadFailed { name, failure, .. } => (
            name,
            format!(
                "reload failed: {}",
                reload_failed_text(name, failure, None, command)
            ),
        ),
        Attention::ReloadPending { name, .. } => (
            name,
            format!("reload pending. {}", reload_pending_text(name, command)),
        ),
        Attention::EngineSelfDisabled { name, detail, .. } => (
            name,
            format!(
                "search engine stopped. {}",
                engine_stopped_text(&literal(detail))
            ),
        ),
        Attention::TransitionPending {
            name,
            target,
            offline,
            ..
        } => (
            name,
            format!(
                "transition pending. A transition to norn {} is prepared and no safe attach \
                 has consumed it yet.{} Run {} for the record.",
                literal(target),
                if *offline {
                    " The root was unavailable when it was prepared."
                } else {
                    ""
                },
                follow_up(command, "vault status", name)
            ),
        ),
        Attention::Advisory { name, advisory, .. } => {
            (name, advisory_text(name, advisory, command))
        }
        other => return format!("Attention: {}\n", data(other)),
    };
    format!("Attention: {}: {text}\n", literal(name.as_str()))
}

/// What a vault with something wrong in its audit history is in for.
pub(super) fn audit_trouble_label(trouble: &AuditTrouble) -> &'static str {
    match trouble.writes_refused {
        true => "Writes refused",
        false => "Audit history incomplete",
    }
}

/// What is wrong with the audit history of the vault `name`: what the host
/// met, what a look at the files finds now, and what corrects it. The recovery
/// it names reaches the host this invocation did.
pub(super) fn audit_trouble_text(
    name: &VaultName,
    trouble: &AuditTrouble,
    command: Option<&str>,
) -> String {
    let met = literal(&trouble.detail);
    let met = sentence(&met);
    let mut text = match trouble.writes_refused {
        true => format!("The audit history cannot record a change: {met}."),
        false => format!("The audit history records changes, and {met}."),
    };
    match &trouble.look {
        Some(AuditLook::NothingWrong { .. }) => {
            text.push_str(" A look at its files now finds nothing wrong.");
        }
        Some(AuditLook::Trouble { detail, .. }) if *detail != trouble.detail => {
            text.push_str(&format!(
                " A look at its files now finds: {}.",
                sentence(&literal(detail))
            ));
        }
        _ => {}
    }
    let recovery = format!("norn doctor --recover-audit --vault {name}");
    let here = follow_up(command, "doctor --recover-audit", name);
    let remedy = literal(&trouble.remedy).replace(&recovery, &here);
    text.push_str(&format!(
        " To correct it, {}. Reads are not affected.",
        remedy.trim_end_matches('.')
    ));
    text
}

/// What returns a vault whose root moved or was removed to service: no
/// read does, so the step names the commands that do. Every refusal that a
/// root gone or replaced by a file can reach says it.
macro_rules! root_gone_next {
    () => {
        "If the vault's root moved or was removed, restore it, point the registration at its \
         new place with vault set, or remove the registration with vault unregister."
    };
}

/// What returns a vault whose registered root cannot be read to service:
/// the same step the environment's refusal of an attach says, less the disk,
/// so a read through the root's directory and a read by the vault's name
/// agree.
const ROOT_UNREADABLE_NEXT: &str = concat!(
    root_gone_next!(),
    " Otherwise make the path the message names readable, then run any command that reads \
     the vault."
);

/// The next step a refusal about where a vault stands says to a person,
/// where the command refused says none of its own: an untrusted vault's
/// cause and what returns it to service, and a registered root that cannot
/// be read. Every other refusal says nothing here.
pub(crate) fn refusal_next_step(error: &ErrorEnvelope) -> Option<String> {
    match error.detail() {
        ErrorDetail::EntryUntrusted { reason, .. } => Some(untrusted_text(reason)),
        ErrorDetail::RootUnavailable { .. } => Some(ROOT_UNREADABLE_NEXT.to_owned()),
        _ => None,
    }
}

/// What a vault's reads refusing leaves standing, and where to look.
pub(in crate::vault) const READS_REFUSING_NEXT: &str = "Other commands on the vault still work. \
     See the host log for the cause, and restart the host if reads keep refusing.";

/// Why a vault's derived state cannot be trusted, and what returns it to
/// service: the one wording the state line and the roll-up share.
pub(in crate::vault) fn untrusted_text(reason: &UntrustedReason) -> String {
    let (cause, detail, next) = match reason {
        UntrustedReason::WatcherOverflow => (
            "The file watcher missed changes",
            None,
            "The index heals on its own.",
        ),
        UntrustedReason::WatcherLost { detail, .. } => (
            "File watching stopped",
            Some(detail),
            concat!(
                "If the vault's root is in place, the next command that reads the vault heals \
                 the index. ",
                root_gone_next!()
            ),
        ),
        // The refusal reaches a vault never attached, which has no index,
        // and a root that is gone as well as a disk or a permission, so it
        // claims nothing about the index and names the root's step first.
        UntrustedReason::EnvironmentalRefusal { detail, .. } => (
            "The system refused the work",
            Some(detail),
            concat!(
                root_gone_next!(),
                " Otherwise make the path the message names readable, or free disk space, then \
                 run any command that reads the vault."
            ),
        ),
        UntrustedReason::StoreDamagedRebuilding { detail, .. } => (
            "The index is damaged",
            Some(detail),
            "The vault's files are sound, and the index is being rebuilt from them.",
        ),
        UntrustedReason::StoreDamagedAwaitingDemand { detail, .. } => (
            "The index is damaged",
            Some(detail),
            "The vault's files are sound. The next command that reads the vault rebuilds the \
             index from them.",
        ),
        UntrustedReason::SchemaUnreadable { detail, .. } => (
            "This version of norn cannot read the vault's schema",
            Some(detail),
            "Correct the schema or upgrade norn. The next command that reads the vault reads \
             the schema again.",
        ),
        UntrustedReason::ControlFileRefused { failure, .. } => {
            let file = file_name(failure.file);
            let fix = match failure.stage {
                ReloadStage::Read => format!("Make the {file} readable"),
                _ => format!("Fix the {file}"),
            };
            return format!(
                "The {file} was refused: {}. {fix}, then run any command that reads the vault.",
                control_file_failure(failure)
            );
        }
        UntrustedReason::LegUnwound { detail, .. } => (
            "Work on the vault stopped on an internal error",
            Some(detail),
            "The next command that reads the vault starts it again. If this repeats, report \
             it with the host log.",
        ),
        other => return format!("Reason: {}.", data(other)),
    };
    match detail {
        Some(detail) => format!("{cause}: {}. {next}", sentence(&literal(detail))),
        None => format!("{cause}. {next}"),
    }
}

/// A control file that refused at a boundary. The host's words already
/// name the file and what failed, so they are the account; the typed stage
/// speaks only where the host gave no words.
fn control_file_failure(failure: &ControlFileFailure) -> String {
    if !failure.detail.trim().is_empty() {
        return sentence(&literal(&failure.detail)).to_owned();
    }
    let file = file_name(failure.file);
    match failure.stage {
        ReloadStage::Read => format!("the {file} could not be read"),
        ReloadStage::Parse => format!("the {file} does not parse"),
        ReloadStage::Apply => format!("the {file} parsed but could not be put into service"),
        _ => format!("the {file} was refused"),
    }
}

/// A control file's refusal, and what picks up a fix. A vault that is
/// serving takes it on a reload; one that is not (its first attach failed,
/// so it publishes untrusted) refuses a reload, and the next command that
/// reads it reads its control files again. `published` is where the vault
/// stands, where the caller knows it; without it both steps are said.
pub(in crate::vault) fn reload_failed_text(
    name: &VaultName,
    failure: &ControlFileFailure,
    published: Option<&Published>,
    command: Option<&str>,
) -> String {
    let file = file_name(failure.file);
    let reload = follow_up(command, "vault reload", name);
    let read = "the next command that reads it picks the fix up";
    let next = match published {
        Some(Published::State {
            state: TrustState::Ready,
            ..
        }) => format!("Fix the {file}, then run {reload}."),
        Some(Published::State {
            state: TrustState::Untrusted { .. } | TrustState::Unattached,
            ..
        }) => format!("Fix the {file}. The vault is not serving, so {read}."),
        _ => format!("Fix the {file}. If the vault is serving, run {reload}; if not, {read}."),
    };
    format!("{}. {next}", control_file_failure(failure))
}

fn reload_pending_text(name: &VaultName, command: Option<&str>) -> String {
    format!(
        "The vault's control files changed and the changes are not active. Run {} to \
         activate them.",
        follow_up(command, "vault reload", name)
    )
}

/// Where the authored control files stand against the active ones.
pub(in crate::vault) fn drift_text(
    name: &VaultName,
    drift: &Drift,
    published: &Published,
    command: Option<&str>,
) -> String {
    match drift {
        Drift::Inactive {} => "None are active yet.".to_owned(),
        Drift::Current {} => "Current.".to_owned(),
        Drift::ReloadPending {} => reload_pending_text(name, command),
        Drift::Unreadable { failure, .. } => format!(
            "unreadable: {}",
            reload_failed_text(name, failure, Some(published), command)
        ),
        other => data(other),
    }
}

/// The command `verb --vault NAME` on this invocation's endpoint, or, where
/// `command` is `None` because the endpoint cannot be shown faithfully, the
/// same step in words.
pub(crate) fn follow_up(command: Option<&str>, verb: &str, name: &VaultName) -> String {
    match command {
        Some(command) => format!("{command} {verb} --vault {}", literal(name.as_str())),
        None => format!("{verb} with the same endpoint and vault"),
    }
}

/// An advisory about the vault `name`'s serving, and what to do about it.
pub(in crate::vault) fn advisory_text(
    name: &VaultName,
    advisory: &Advisory,
    command: Option<&str>,
) -> String {
    match advisory {
        Advisory::TmpFallbackInUse {
            path, gitignored, ..
        } => {
            let path = literal(path);
            if *gitignored {
                format!(
                    "Writes are staged in {path} inside the vault, because norn's data \
                     directory is on another file system. The vault ignores that directory, \
                     so nothing needs doing."
                )
            } else {
                format!(
                    "Writes are staged in {path} inside the vault, because norn's data \
                     directory is on another file system. Add {path} to the vault's \
                     .gitignore so tools that commit or sync the vault skip it."
                )
            }
        }
        Advisory::SymlinkSkipped { path, .. } => format!(
            "The symbolic link {} was not followed, so nothing behind it is served. Replace \
             the link with the files it points to if they belong in the vault.",
            literal(path)
        ),
        Advisory::VersionTransition {
            previous,
            current,
            direction,
            work,
            ..
        } => {
            let work = match work.is_empty() {
                true => "No work is planned for its first use.".to_owned(),
                false => format!(
                    "On its first use norn will {}.",
                    work.iter().map(work_words).collect::<Vec<_>>().join("; ")
                ),
            };
            format!(
                "norn {} opened this vault after norn {}, {}. {work}",
                literal(current),
                literal(previous),
                match direction {
                    TransitionDirection::Upgrade => "an upgrade",
                    TransitionDirection::Downgrade => "a downgrade",
                    TransitionDirection::SameVersion => "the same version",
                    TransitionDirection::Unknown => "a change that cannot be ordered",
                }
            )
        }
        Advisory::SchemaAbsent { path, .. } => format!(
            "The vault has no schema at {}, so no fields or rules are declared. Run {} to \
             write a starter schema.",
            literal(path),
            follow_up(command, "init", name)
        ),
        other => data(other),
    }
}

/// A prepared transition not yet consumed: the builds it is between, its
/// direction and what was known when it was prepared.
pub(in crate::vault) fn pending_text(pending: &PendingTransition) -> String {
    let previous = match &pending.previous {
        Some(build) => format!("norn {}", literal(build)),
        None => "an unknown build".to_owned(),
    };
    let direction = match pending.direction {
        TransitionDirection::Upgrade => "an upgrade",
        TransitionDirection::Downgrade => "a downgrade",
        TransitionDirection::SameVersion => "the same version",
        TransitionDirection::Unknown => "a change that cannot be ordered",
    };
    format!(
        "from {previous} to norn {}, {direction}.{}{}",
        literal(&pending.target),
        if pending.offline {
            " The root was unavailable when it was prepared."
        } else {
            ""
        },
        if pending.consent_stands {
            " Regeneration consent stands."
        } else {
            " No regeneration consent stands."
        },
    )
}

/// A vault's search engine took itself out of service, with the engine's
/// words for why.
pub(crate) fn engine_stopped_text(detail: &str) -> String {
    format!(
        "The search engine took itself out of service: {}. Searches use the full-text \
         index alone. See the host log for the cause.",
        sentence(detail)
    )
}

/// The control file by its role, as a person names it.
fn file_name(file: ControlFile) -> &'static str {
    match file {
        ControlFile::Schema => "schema",
        ControlFile::Config => "vault config",
    }
}

fn code_text(code: &impl Serialize) -> String {
    let value = serde_json::to_value(code).expect("wire data serializes");
    literal(value.as_str().unwrap_or_default())
}

/// Host words, ready to end a sentence: a trailing period dropped, since the
/// caller adds one.
fn sentence(text: &str) -> &str {
    text.trim_end_matches('.')
}

/// A value of a kind this client does not know, as data.
fn data(value: &impl Serialize) -> String {
    literal(&serde_json::to_string(value).expect("wire data serializes"))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    const COMMAND: Option<&str> = Some("norn --port 47001");

    fn name() -> VaultName {
        VaultName::new("notes").unwrap()
    }

    fn published(state: Value) -> Published {
        serde_json::from_value(json!({"answer": "state", "state": state})).unwrap()
    }

    fn untrusted_reasons() -> Vec<Value> {
        vec![
            json!({"kind": "watcher_overflow"}),
            json!({"kind": "watcher_lost", "cause": "backend", "detail": "inotify gone"}),
            json!({"kind": "environmental_refusal", "detail": "disk full"}),
            json!({"kind": "store_damaged_rebuilding", "detail": "bad page"}),
            json!({"kind": "store_damaged_awaiting_demand", "detail": "bad page"}),
            json!({"kind": "schema_unreadable", "detail": "grammar 9"}),
            json!({"kind": "control_file_refused", "failure":
                {"file": "config", "stage": "parse", "detail": "the vault config is invalid"}}),
            json!({"kind": "leg_unwound", "detail": "panicked"}),
        ]
    }

    fn advisories() -> Vec<(Value, &'static str)> {
        vec![
            (
                json!({"kind": "tmp_fallback_in_use", "path": ".norn/tmp", "gitignored": false}),
                "Add .norn/tmp to the vault's .gitignore",
            ),
            (
                json!({"kind": "tmp_fallback_in_use", "path": ".norn/tmp", "gitignored": true}),
                "nothing needs doing",
            ),
            (
                json!({"kind": "symlink_skipped", "path": "linked"}),
                "The symbolic link linked was not followed",
            ),
            (
                json!({"kind": "schema_absent", "path": ".norn/schema.yaml"}),
                "no schema at .norn/schema.yaml",
            ),
        ]
    }

    fn assert_sentence(text: &str, subject: &str) {
        assert!(text.contains(subject), "{subject}: {text}");
        assert!(!text.contains('{') && !text.contains('_'), "{text}");
    }

    /// Every attention kind is a sentence naming the vault and the subject,
    /// with no raw wire value.
    #[test]
    fn every_attention_kind_is_a_sentence_naming_the_vault() {
        let failure = json!({"file": "schema", "stage": "parse", "detail": "bad key"});
        let mut cases = vec![
            (
                json!({"attention": "parked", "name": "notes", "code": "host/duplicate-root"}),
                "parked. Every request against the vault is refused (host/duplicate-root)",
            ),
            (
                json!({"attention": "reads_refusing", "name": "notes", "detail": "no handle"}),
                "reads refusing: no handle. Other commands",
            ),
            (
                json!({"attention": "audit_unavailable", "name": "notes", "trouble": {
                    "cause": "no_space", "writes_refused": true, "detail": "disk full",
                    "remedy": "run `norn doctor --recover-audit --vault notes`",
                    "look": {"found": "nothing_wrong"}}}),
                "writes refused. The audit history cannot record a change: disk full. A look at \
                 its files now finds nothing wrong. To correct it, run `norn --port 47001 doctor \
                 --recover-audit --vault notes`. Reads",
            ),
            (
                json!({"attention": "audit_unavailable", "name": "notes", "trouble": {
                    "cause": "io", "writes_refused": false, "detail": "its log is gone",
                    "remedy": "act"}}),
                "audit history incomplete. The audit history records changes, and its log is \
                 gone. To correct it, act.",
            ),
            (
                json!({"attention": "reload_failed", "name": "notes", "failure": failure}),
                "reload failed: bad key. Fix the schema. If the vault is serving, run norn \
                 --port 47001 vault reload --vault notes; if not, the next command that reads \
                 it picks the fix up.",
            ),
            (
                json!({"attention": "reload_pending", "name": "notes"}),
                "Run norn --port 47001 vault reload --vault notes to activate them.",
            ),
            (
                json!({"attention": "engine_self_disabled", "name": "notes", "detail": "oom"}),
                "out of service: oom.",
            ),
        ];
        for reason in untrusted_reasons() {
            cases.push((
                json!({"attention": "untrusted", "name": "notes", "reason": reason}),
                "untrusted. ",
            ));
        }
        for (advisory, subject) in advisories() {
            cases.push((
                json!({"attention": "advisory", "name": "notes", "advisory": advisory}),
                subject,
            ));
        }
        for (attention, subject) in cases {
            let line = attention_line(&serde_json::from_value(attention).unwrap(), COMMAND);
            assert!(line.starts_with("Attention: notes: "), "{line}");
            assert!(line.ends_with(".\n"), "{line}");
            assert_sentence(&line, subject);
        }
    }

    /// Each untrusted reason says its cause, carries the host's detail, and
    /// says what returns the vault to service.
    #[test]
    fn every_untrusted_reason_is_a_sentence_with_its_detail() {
        let subjects = [
            "missed changes",
            "File watching stopped: inotify gone",
            "refused the work: disk full. If the vault's root moved or was removed, restore it",
            "damaged: bad page. The vault's files are sound, and the index is being rebuilt",
            "damaged: bad page. The vault's files are sound. The next command",
            "cannot read the vault's schema: grammar 9",
            "The vault config was refused: the vault config is invalid. Fix the vault config",
            "internal error: panicked",
        ];
        for (reason, subject) in untrusted_reasons().into_iter().zip(subjects) {
            let text = untrusted_text(&serde_json::from_value(reason).unwrap());
            assert_sentence(&text, subject);
        }
    }

    #[test]
    fn every_advisory_is_a_sentence_naming_its_path() {
        for (advisory, subject) in advisories() {
            let text = advisory_text(&name(), &serde_json::from_value(advisory).unwrap(), COMMAND);
            assert_sentence(&text, subject);
        }
    }

    #[test]
    fn a_pending_transition_says_the_builds_it_is_between() {
        let pending: PendingTransition = serde_json::from_value(json!({
            "previous": "0.1.0+abc", "target": "0.2.0+def", "direction": "upgrade",
            "offline": true, "consent_stands": false
        }))
        .unwrap();
        assert_eq!(
            pending_text(&pending),
            "from norn 0.1.0+abc to norn 0.2.0+def, an upgrade. The root was unavailable when \
             it was prepared. No regeneration consent stands."
        );
    }

    #[test]
    fn a_version_transition_advisory_and_pending_attention_are_sentences() {
        let advisory = serde_json::from_value(json!({
            "kind": "version_transition", "previous": "0.2.0+abc", "current": "0.1.0+def",
            "direction": "downgrade", "work": [{"work": "build_index"}]
        }))
        .unwrap();
        let text = advisory_text(&name(), &advisory, COMMAND);
        for part in [
            "norn 0.1.0+def opened this vault after norn 0.2.0+abc",
            "a downgrade",
            "build the index",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let line = attention_line(
            &serde_json::from_value(json!({
                "attention": "transition_pending", "name": "notes",
                "target": "0.2.0+def", "offline": false
            }))
            .unwrap(),
            COMMAND,
        );
        assert!(
            line.starts_with("Attention: notes: transition pending."),
            "{line}"
        );
        assert!(
            line.contains("norn 0.2.0+def") && line.contains("vault status --vault notes"),
            "{line}"
        );
    }
    #[test]
    fn every_drift_and_control_file_stage_is_a_sentence() {
        for (drift, subject) in [
            (json!({"state": "inactive"}), "None are active yet."),
            (json!({"state": "current"}), "Current."),
            (
                json!({"state": "reload_pending"}),
                "norn --port 47001 vault reload --vault notes",
            ),
            (
                json!({"state": "unreadable", "failure":
                    {"file": "config", "stage": "read", "detail": "Permission denied."}}),
                "unreadable: Permission denied. Fix the vault config, then run norn --port 47001 \
                 vault reload --vault notes.",
            ),
        ] {
            let ready = published(json!({"state": "ready"}));
            let drift = serde_json::from_value(drift).unwrap();
            let text = drift_text(&name(), &drift, &ready, COMMAND);
            assert_sentence(&text, subject);
        }
        let failure = ControlFileFailure::new(ControlFile::Schema, ReloadStage::Apply, " ");
        assert_sentence(
            &reload_failed_text(&name(), &failure, None, COMMAND),
            "the schema parsed but could not be put into service. Fix the schema",
        );
    }

    /// A vault serving takes a fixed control file on a reload; one whose
    /// first attach failed refuses a reload, and a read picks the fix up.
    /// Where the state is not known, both are said.
    #[test]
    fn a_reload_failure_names_the_step_that_picks_up_the_fix() {
        let failure = ControlFileFailure::new(ControlFile::Schema, ReloadStage::Read, "gone");
        let reload = "run norn --port 47001 vault reload --vault notes";
        let read = "the next command that reads it picks the fix up";
        let text = |state: Option<Value>| {
            let published = state.map(published);
            reload_failed_text(&name(), &failure, published.as_ref(), COMMAND)
        };
        let serving = text(Some(json!({"state": "ready"})));
        assert!(
            serving.ends_with(&format!("Fix the schema, then {reload}.")),
            "{serving}"
        );
        assert!(!serving.contains(read), "{serving}");
        let untrusted = json!({"state": "untrusted", "reason":
            {"kind": "environmental_refusal", "detail": "gone"}});
        for state in [untrusted, json!({"state": "unattached"})] {
            let idle = text(Some(state));
            assert!(
                idle.contains(read) && !idle.contains("vault reload"),
                "{idle}"
            );
        }
        let unknown = text(None);
        assert!(
            unknown.contains(reload) && unknown.contains(read),
            "{unknown}"
        );
    }

    /// A control file that refused the vault's first attach is the file to
    /// fix, never the disk or a path's permissions; a file that could not be
    /// read is made readable. Either way a read picks the fix up.
    #[test]
    fn a_refused_control_file_advises_fixing_that_file() {
        let text = |file: &str, stage: &str| {
            let reason = json!({"kind": "control_file_refused", "failure":
                {"file": file, "stage": stage, "detail": "line 1 does not parse"}});
            untrusted_text(&serde_json::from_value(reason).unwrap())
        };
        let config = text("config", "parse");
        assert_eq!(
            config,
            "The vault config was refused: line 1 does not parse. Fix the vault config, then \
             run any command that reads the vault."
        );
        assert_eq!(
            text("schema", "read"),
            "The schema was refused: line 1 does not parse. Make the schema readable, then \
             run any command that reads the vault."
        );
    }

    /// A refusal for an untrusted vault says its cause and what returns it
    /// to service, and one for a root that cannot be read says the same step
    /// the environment's refusal says. Any other refusal says nothing here.
    #[test]
    fn a_refusal_about_where_a_vault_stands_says_the_next_step() {
        let untrusted: ErrorEnvelope = serde_json::from_value(json!({
            "code": "host/entry-untrusted", "message": "refused",
            "detail": {"code": "host/entry-untrusted", "reason":
                {"kind": "environmental_refusal", "detail": "the root is gone"}}}))
        .unwrap();
        let unreadable: ErrorEnvelope = serde_json::from_value(json!({
            "code": "vault/root-unavailable", "message": "refused",
            "detail": {"code": "vault/root-unavailable", "name": "notes", "root": "/gone"}}))
        .unwrap();
        let untrusted = refusal_next_step(&untrusted).unwrap();
        assert!(
            untrusted.starts_with("The system refused the work: the root is gone."),
            "{untrusted}"
        );
        let step = "make the path the message names readable";
        assert!(untrusted.contains(step), "{untrusted}");
        let unreadable = refusal_next_step(&unreadable).unwrap();
        assert!(unreadable.contains(step), "{unreadable}");
        assert!(unreadable.contains("vault unregister"), "{unreadable}");
        let busy: ErrorEnvelope = serde_json::from_value(
            json!({"code": "serve/busy", "message": "busy", "detail": {"code": "serve/busy"}}),
        )
        .unwrap();
        assert_eq!(refusal_next_step(&busy), None);
    }

    /// **The environment's refusal says only what is true of every case it
    /// covers**: a root that is gone, is a file or does not list, on a vault
    /// that never attached and so has no index, as well as a disk or a
    /// permission. It claims nothing about the index, and it names the step
    /// for a root that moved or was removed, which no read takes.
    #[test]
    fn an_environmental_refusal_claims_no_index_and_says_what_to_do_when_the_root_is_gone() {
        let reason = json!({"kind": "environmental_refusal",
            "detail": "reading the directory /v/notes: No such file or directory"});
        let text = untrusted_text(&serde_json::from_value(reason).unwrap());
        assert!(!text.contains("index"), "{text}");
        assert!(
            text.contains("If the vault's root moved or was removed, restore it")
                && text.contains("vault set")
                && text.contains("vault unregister"),
            "{text}"
        );
        assert!(
            text.contains("Otherwise make the path the message names readable, or free disk"),
            "{text}"
        );
    }

    /// A watcher is also lost when the vault's root moved or was removed, and
    /// no read heals that: the step says what does.
    #[test]
    fn a_lost_watcher_says_what_to_do_when_the_root_is_gone() {
        let reason = json!({"kind": "watcher_lost", "cause": "backend", "detail": "No such file"});
        let text = untrusted_text(&serde_json::from_value(reason).unwrap());
        assert!(
            text.contains("If the vault's root is in place, the next command that reads"),
            "{text}"
        );
        assert!(
            text.contains("vault set") && text.contains("vault unregister"),
            "{text}"
        );
    }

    /// Every command a next step names starts with the invocation's own
    /// globals; without a faithful prefix the step is words and no command.
    #[test]
    fn every_advised_command_keeps_the_invocations_endpoint() {
        let failure = json!({"file": "schema", "stage": "parse", "detail": "bad key"});
        let attentions = [
            json!({"attention": "parked", "name": "notes", "code": "host/duplicate-root"}),
            json!({"attention": "reload_failed", "name": "notes", "failure": failure}),
            json!({"attention": "reload_pending", "name": "notes"}),
            json!({"attention": "advisory", "name": "notes", "advisory":
                {"kind": "schema_absent", "path": ".norn/schema.yaml"}}),
        ];
        for attention in attentions {
            let attention: Attention = serde_json::from_value(attention).unwrap();
            let line = attention_line(&attention, COMMAND);
            assert!(
                line.contains("run norn --port 47001 ") || line.contains("Run norn --port 47001 "),
                "{line}"
            );
            assert_eq!(
                line.matches("--vault notes").count(),
                line.matches("norn --port 47001 ").count(),
                "{line}"
            );
            let words = attention_line(&attention, None);
            assert!(
                words.contains("with the same endpoint and vault") && !words.contains("--vault"),
                "{words}"
            );
        }
    }

    /// Host words are data: control characters in them are quoted.
    #[test]
    fn host_detail_is_quoted_as_data() {
        let line = attention_line(&Attention::reads_refusing(name(), "gone\u{1b}[2J"), COMMAND);
        assert!(!line.contains('\u{1b}'), "{line:?}");
    }
}
