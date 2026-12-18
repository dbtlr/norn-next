//! `norn serve --prepare`'s process entry: the host-owned step a version
//! change runs after the operator reviewed `serve --check`'s report and
//! before the executable is replaced (the rules in `norn-host`'s `transition`
//! module).
//!
//! **What goes in is the reviewed report and its approvals; what comes out
//! is a `norn-wire` receipt or refusal.** The entry runs from the build that
//! is to be installed. It refuses `serve/report-stale` where the report was
//! made by another build, or where this build's own check, run again now,
//! describes any registration other than the report did — its fields, class
//! or planned work — so an approval binds only what was shown. A report whose
//! verdict is blocked, or a discard left unapproved, refuses before anything
//! is sent. Then the one typed [`TransitionRequest`] goes to whichever host
//! owns the channel, and never to two:
//!
//! 1. **`serve.lock` taken**: no host serves the channel, and
//!    `norn-host`'s preparation runs in this process under the lock, which
//!    is freed when it returns. No port is bound, no token minted, no
//!    watcher started, nothing attached and no database opened.
//! 2. **The lock held**: the endpoint is dialed with the start's dial bound
//!    and verification (`start::find_owner`), and a verified `serving` host
//!    gets `transition_prepare` behind the bearer. A draining host, or no
//!    verified answer, is polled as a start polls, within the release bound,
//!    and the step then ends as a start's step 4 does, naming what it saw.
//! 3. **A host that does not know the verb** answers `serve/unknown-verb`,
//!    refused here as `serve/host-unprepared` naming its build: nothing was
//!    written. A timeout or a dropped connection after the request was sent
//!    is `serve/outcome-unknown`.
//!
//! The settings and directories are read as a start's step 1 reads them; a
//! refusal there, a lock refused, or a wait that found no owner ends the step
//! as [`Prepared::Unreached`], exit 1.

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::time::Instant;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::CONTENT_TYPE;
use hyper::{Method, Request};
use norn_config::machine::settings::{ServingSettings, SettingsSource};
use norn_config::{Channel, ConfigDirs};
use norn_wire::{
    CheckFinding, CheckLevel, CheckVerdict, Compatibility, CompatibilityReport, ErrorDetail,
    ErrorEnvelope, HelloChannel, ReasonCode, RootIdentity, TransitionReceipt,
    TransitionRegistration, TransitionRequest, TransitionWithheld, VaultName, Verb,
};

use crate::bounds::PREPARE_ANSWER_BOUND;
use crate::dial::Verified;
use crate::start::{self, Owner, Pace};
use crate::{Launch, Serve};

/// What `norn serve --prepare` was asked: the settings file and port a start
/// reads, the reviewed report and the approvals its flags grant.
#[derive(Clone, Debug)]
pub struct Prepare {
    pub port: Option<NonZeroU16>,
    pub config: Option<PathBuf>,
    /// The `serve --check` report the operator reviewed.
    pub report: CompatibilityReport,
    /// `--allow-offline`: an unavailable root may be marked dirty on a
    /// downgrade or an unknown transition.
    pub allow_offline: bool,
    /// `--approve-regeneration NAME`, once per vault: the discard the report
    /// names for that vault is approved.
    pub approve_regeneration: Vec<VaultName>,
}

/// How preparation ended.
#[derive(Clone, Debug)]
pub enum Prepared {
    /// Every pending record was written, as the receipt names them.
    Receipt(TransitionReceipt),
    /// A refusal, in the wire vocabulary: from this entry before anything
    /// was sent, or from the host that owns the channel.
    Refused(ErrorEnvelope),
    /// The step could neither take the lock nor reach a verified host, or
    /// could not read what a start reads first: the facts, in one line.
    Unreached(String),
}

/// Prepare the version change to the build `build` that `prepare`'s report
/// describes.
pub fn prepare(build: &str, prepare: &Prepare) -> Prepared {
    let build = build.to_owned();
    let prepare = prepare.clone();
    // The step dials on a runtime of its own, on its own thread: the client
    // calling it already runs one on this thread.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .map_err(|error| format!("starting the I/O runtime failed: {error}"));
        match runtime {
            Ok(runtime) => runtime.block_on(prepared(&build, &prepare)),
            Err(line) => Prepared::Unreached(line),
        }
    })
    .join()
    .unwrap_or_else(|_| Prepared::Unreached("the preparation thread stopped".to_owned()))
}

async fn prepared(build: &str, prepare: &Prepare) -> Prepared {
    let serve = Serve {
        port: prepare.port,
        config: prepare.config.clone(),
        launch: Launch::Explicit,
    };
    let dirs = match ConfigDirs::from_environment() {
        Ok(dirs) => dirs,
        Err(error) => {
            return Prepared::Unreached(format!(
                "{error}; set HOME, or XDG_CONFIG_HOME and XDG_DATA_HOME, to absolute paths"
            ));
        }
    };
    let source = serve
        .config
        .as_deref()
        .map_or(SettingsSource::ChannelDefault, SettingsSource::Explicit);
    let settings = match ServingSettings::read(&dirs, source, serve.port) {
        Ok((settings, _)) => settings,
        Err(error) => return Prepared::Unreached(error.to_string()),
    };
    let request = match request(build, &dirs, &serve, prepare) {
        Ok(request) => request,
        Err(refused) => return refused,
    };
    let channel: HelloChannel = Channel::COMPILED.into();
    let start = start::Start {
        dirs: &dirs,
        endpoint: settings.endpoint.address(),
        channel,
        launch: Launch::Explicit,
    };
    send(&start, &request).await
}

/// The request the reviewed report and its approvals make, or the refusal
/// that stops the step before anything is sent: a report another build made
/// or that no longer describes what stands, a blocked verdict, or a discard
/// left unapproved.
fn request(
    build: &str,
    dirs: &ConfigDirs,
    serve: &Serve,
    prepare: &Prepare,
) -> Result<TransitionRequest, Prepared> {
    let reviewed = &prepare.report;
    if reviewed.target.identity != build {
        return Err(stale(format!(
            "the report was made by build {}, and this is build {build}; run this build's \
             check and review its report",
            reviewed.target.identity
        )));
    }
    let (now, identities) = norn_host::check_installation_with_identities(
        build,
        dirs,
        crate::check::installation_findings(dirs, serve),
    );
    if let Some(reason) = moved(reviewed, &now) {
        return Err(stale(format!(
            "{reason} since the report was made; check again and review the new report"
        )));
    }
    for report in [reviewed, &now] {
        if let Some(blocked) = blocked(report) {
            return Err(blocked);
        }
    }
    let unapproved = unapproved_discards(&now, &prepare.approve_regeneration);
    if !unapproved.is_empty() {
        let names = named(&unapproved);
        return Err(Prepared::Refused(ErrorEnvelope::new(
            format!(
                "opening {names} would discard embeddings the report names, and the discard is \
                 not approved; approve it with --approve-regeneration NAME for each vault, or \
                 migrate the vault first"
            ),
            ErrorDetail::transition_unapproved(unapproved),
        )));
    }
    let registrations = now
        .registrations
        .iter()
        .zip(identities)
        .map(|(registration, identity): (_, Option<RootIdentity>)| {
            TransitionRegistration::of(registration, identity)
                .allowing_offline(prepare.allow_offline)
                .approving_regeneration(prepare.approve_regeneration.contains(&registration.name))
        })
        .collect();
    Ok(TransitionRequest::new(build, registrations))
}

/// Each registration of `report` whose embeddings would be discarded and
/// whose name `approved` does not hold.
fn unapproved_discards(report: &CompatibilityReport, approved: &[VaultName]) -> Vec<VaultName> {
    report
        .registrations
        .iter()
        .filter(|registration| {
            registration.compatibility == Compatibility::EmbeddingsDiscarded
                && !approved.contains(&registration.name)
        })
        .map(|registration| registration.name.clone())
        .collect()
}

fn stale(reason: String) -> Prepared {
    Prepared::Refused(ErrorEnvelope::new(
        format!("the report is stale: {reason}"),
        ErrorDetail::report_stale(reason),
    ))
}

fn named(names: &[VaultName]) -> String {
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// How `now` no longer describes the registrations `reviewed` did: one
/// registered or unregistered since, or one whose fields, class, planned
/// work or last-opening build differ, since the build a vault was last opened
/// by decides the change's direction. `None` where every registration is as
/// reviewed.
fn moved(reviewed: &CompatibilityReport, now: &CompatibilityReport) -> Option<String> {
    let names = |report: &CompatibilityReport| {
        report
            .registrations
            .iter()
            .map(|registration| registration.name.clone())
            .collect::<Vec<_>>()
    };
    if names(reviewed) != names(now) {
        return Some(format!(
            "the registrations are now {}, and the report described {}",
            listed(&names(now)),
            listed(&names(reviewed))
        ));
    }
    reviewed
        .registrations
        .iter()
        .zip(&now.registrations)
        .find_map(|(was, is)| {
            let name = &is.name;
            if (&was.root, &was.schema_source, was.poll_backend)
                != (&is.root, &is.schema_source, is.poll_backend)
            {
                Some(format!("the registration of `{name}` changed"))
            } else if was.compatibility != is.compatibility {
                Some(format!(
                    "`{name}` is now {}, and the report said {}",
                    class_text(is.compatibility),
                    class_text(was.compatibility)
                ))
            } else if was.work != is.work {
                Some(format!("the work `{name}` needs changed"))
            } else if was.activated != is.activated {
                Some(format!(
                    "`{name}` was last opened by {}, and the report said {}",
                    is.activated.as_deref().unwrap_or("no build"),
                    was.activated.as_deref().unwrap_or("no build")
                ))
            } else {
                None
            }
        })
}

fn listed(names: &[VaultName]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        named(names)
    }
}

const fn class_text(class: Compatibility) -> &'static str {
    match class {
        Compatibility::Compatible => "compatible",
        Compatibility::LosslessWork => "lossless_work",
        Compatibility::EmbeddingsDiscarded => "embeddings_discarded",
        Compatibility::Offline => "offline",
        Compatibility::Blocked => "blocked",
    }
}

/// The refusal a blocked report is, in its first blocking finding's own
/// code: a machine file this build refuses in the code its refusal carries
/// at a host, and a blocked registration as the guard withholds one. A
/// serving setting the host cannot use ends the step as it ends a start.
fn blocked(report: &CompatibilityReport) -> Option<Prepared> {
    if report.verdict != CheckVerdict::Blocked {
        return None;
    }
    let refusal = |finding: &&CheckFinding| finding.level == CheckLevel::Refusal;
    if let Some(finding) = report.machine.findings.iter().find(refusal) {
        let message = format!(
            "the report is blocked, so nothing was prepared: {}",
            finding.message
        );
        let detail = match finding.subject.as_str() {
            "transition ledger" => ErrorDetail::transition_ledger_refused(
                finding.path.clone().unwrap_or_default(),
                finding.remedy.clone().unwrap_or_default(),
            ),
            "registry" => ErrorDetail::registry_unwritable(finding.message.clone()),
            "tokens" => ErrorDetail::token_file_unreadable(),
            _ => return Some(Prepared::Unreached(message)),
        };
        return Some(Prepared::Refused(ErrorEnvelope::new(message, detail)));
    }
    report
        .registrations
        .iter()
        .find(|registration| registration.compatibility == Compatibility::Blocked)
        .map(|registration| {
            let name = &registration.name;
            let causes = registration
                .findings
                .iter()
                .filter(refusal)
                .map(|finding| finding.message.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            Prepared::Refused(ErrorEnvelope::new(
                format!(
                    "the report is blocked, so nothing was prepared: `{name}`: {causes}; repair \
                     the file or migrate the vault, then check again"
                ),
                ErrorDetail::transition_withheld(
                    name.clone(),
                    TransitionWithheld::blocked(registration.findings.clone()),
                ),
            ))
        })
}

/// Send `request` to the channel's one owner: this process, under the lock,
/// where no host serves; else the verified serving host.
async fn send(start: &start::Start<'_>, request: &TransitionRequest) -> Prepared {
    match start::try_lock(start.dirs) {
        Ok(Some(lock)) => return stopped(lock, start.dirs, request),
        Ok(None) => {}
        Err(ended) => return Prepared::Unreached(ended.line),
    }
    // The suite takes the channel here, between the first try and the
    // dial, as a start racing this step may.
    #[cfg(feature = "induced-failure")]
    crate::induced_gate("NORN_TEST_PREPARE_RACE_GATE");
    loop {
        match start::find_owner(start, Pace::CHANNEL).await {
            Ok(Owner::Lock(lock)) => return stopped(lock, start.dirs, request),
            Ok(Owner::Serving(mut verified)) => match sent(&mut verified, request).await {
                // Draining since its hello: poll again, as for any draining
                // host; it admitted nothing.
                Sent::Draining => continue,
                Sent::Answered(prepared) => return prepared,
            },
            Err(ended) => return Prepared::Unreached(ended.line),
        }
    }
}

/// Step 1: the host's preparation in this process, under `serve.lock`,
/// which is freed when it returns.
fn stopped(
    lock: norn_config::ChannelLock,
    dirs: &ConfigDirs,
    request: &TransitionRequest,
) -> Prepared {
    // The suite holds the step here, the lock taken, while a start waits.
    #[cfg(feature = "induced-failure")]
    crate::induced_gate("NORN_TEST_PREPARE_HOLD_GATE");
    let prepared = norn_host::prepare_stopped(dirs, request);
    drop(lock);
    match prepared {
        Ok(receipt) => Prepared::Receipt(receipt),
        Err(refusal) => Prepared::Refused(refusal),
    }
}

enum Sent {
    /// The host began draining after its hello, and admitted nothing.
    Draining,
    Answered(Prepared),
}

/// Step 2's request on the verified connection, and what its answer means.
async fn sent(verified: &mut Verified, request: &TransitionRequest) -> Sent {
    let build = verified.answer().facts().build().to_owned();
    let body = serde_json::to_vec(request).expect("a transition request serializes");
    let http = Request::builder()
        .method(Method::POST)
        .uri(format!("/v1/wire/{}", Verb::TransitionPrepare.as_str()))
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .expect("the preparation request is well formed");
    let began = Instant::now();
    let reply = match tokio::time::timeout(PREPARE_ANSWER_BOUND, verified.send(http)).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(_)) => return Sent::Answered(lost("the connection dropped")),
        Err(_) => {
            return Sent::Answered(lost(&format!(
                "no answer came within {} s",
                began.elapsed().as_secs()
            )));
        }
    };
    if reply.status().is_success() {
        return Sent::Answered(match serde_json::from_slice(reply.body()) {
            Ok(receipt) => Prepared::Receipt(receipt),
            Err(_) => lost("the host's answer was not a receipt"),
        });
    }
    let Ok(refusal) = serde_json::from_slice::<ErrorEnvelope>(reply.body()) else {
        return Sent::Answered(lost("the host's refusal did not read"));
    };
    Sent::Answered(match refusal.code() {
        ReasonCode::ServeDraining => return Sent::Draining,
        ReasonCode::ServeUnknownVerb => Prepared::Refused(ErrorEnvelope::new(
            format!(
                "the running host, build {build}, does not know how to prepare a version \
                 change; stop that host and run this step again. Nothing was written"
            ),
            ErrorDetail::host_unprepared(build),
        )),
        _ => Prepared::Refused(refusal),
    })
}

/// A receipt lost after the request was sent: whether the records were
/// written is not known.
fn lost(how: &str) -> Prepared {
    Prepared::Refused(ErrorEnvelope::new(
        format!(
            "{how} after the request was sent, so whether the records were written is not \
             known; inspect `norn vault status` before running this step again"
        ),
        ErrorDetail::outcome_unknown(),
    ))
}

#[cfg(test)]
mod tests {
    use norn_wire::{
        CheckCost, EngineSetting, InstallationsFileState, LedgerFileState, MachineCheck,
        PlannedWork, RegistrationCheck, RegistryFileState, TokenFileState, VaultRoot,
    };

    use super::*;

    fn name(text: &str) -> VaultName {
        VaultName::new(text).unwrap()
    }

    fn registration(text: &str, class: Compatibility) -> RegistrationCheck {
        RegistrationCheck {
            name: name(text),
            root: VaultRoot::new(format!("/vaults/{text}")).unwrap(),
            schema_source: None,
            schema_path: format!("/vaults/{text}/.norn/schema.yaml"),
            poll_backend: None,
            semantic: EngineSetting::Enabled,
            compatibility: class,
            findings: vec![CheckFinding::new(
                CheckLevel::Refusal,
                "config",
                "unreadable",
            )],
            work: Vec::new(),
            activated: None,
        }
    }

    fn report(
        machine: Vec<CheckFinding>,
        registrations: Vec<RegistrationCheck>,
    ) -> CompatibilityReport {
        CompatibilityReport::new(
            "0.2.0+b",
            MachineCheck {
                config_directory: None,
                data_directory: None,
                tokens: TokenFileState::Ready,
                registry: RegistryFileState::Read { registrations: 1 },
                ledger: LedgerFileState::Read { records: 0 },
                installations: InstallationsFileState::Read { copies: 0 },
                findings: machine,
            },
            registrations,
            CheckCost::default(),
        )
    }

    /// Only a discard left unapproved is named; an approval covers only its
    /// own vault.
    #[test]
    fn each_unapproved_discard_is_named_and_only_those() {
        let report = report(
            Vec::new(),
            vec![
                registration("a", Compatibility::EmbeddingsDiscarded),
                registration("b", Compatibility::EmbeddingsDiscarded),
                registration("c", Compatibility::LosslessWork),
            ],
        );
        assert_eq!(unapproved_discards(&report, &[]), [name("a"), name("b")]);
        assert_eq!(unapproved_discards(&report, &[name("b")]), [name("a")]);
        assert!(unapproved_discards(&report, &[name("a"), name("b")]).is_empty());
    }

    /// A registration added or removed, or one whose fields, class, work or
    /// last-opening build differ, moves the report; an identical one does not.
    #[test]
    fn a_report_moves_with_any_registration_field_class_or_work() {
        let was = report(
            Vec::new(),
            vec![registration("a", Compatibility::Compatible)],
        );
        assert_eq!(moved(&was, &was.clone()), None);
        let mut class = was.clone();
        class.registrations[0].compatibility = Compatibility::Offline;
        assert!(moved(&was, &class).unwrap().contains("offline"));
        let mut work = was.clone();
        work.registrations[0].work.push(PlannedWork::BuildIndex);
        assert!(moved(&was, &work).unwrap().contains("work"));
        let mut field = was.clone();
        field.registrations[0].poll_backend = Some(norn_wire::PollBackend::Poll);
        assert!(moved(&was, &field).unwrap().contains("registration"));
        let mut opened = was.clone();
        opened.registrations[0].activated = Some("0.53.0+aaaaaaaa".to_owned());
        assert!(moved(&was, &opened).unwrap().contains("0.53.0+aaaaaaaa"));
        let more = report(
            Vec::new(),
            vec![
                registration("a", Compatibility::Compatible),
                registration("b", Compatibility::Compatible),
            ],
        );
        assert!(moved(&was, &more).unwrap().contains("`b`"));
    }

    /// A blocked report refuses in its first blocking finding's own code: a
    /// machine file this build refuses before a registration, and a blocked
    /// registration as the guard withholds it; a setting ends the step.
    #[test]
    fn a_blocked_report_refuses_in_the_findings_own_code() {
        let code = |prepared: Option<Prepared>| match prepared {
            Some(Prepared::Refused(refusal)) => Some(refusal.code().clone()),
            Some(Prepared::Unreached(_)) => None,
            other => panic!("{other:?}"),
        };
        let registration = vec![registration("a", Compatibility::Blocked)];
        assert_eq!(
            code(blocked(&report(Vec::new(), registration.clone()))),
            Some(ReasonCode::VaultTransitionWithheld)
        );
        for (subject, expected) in [
            (
                "transition ledger",
                Some(ReasonCode::HostTransitionLedgerRefused),
            ),
            ("registry", Some(ReasonCode::HostRegistryUnwritable)),
            ("tokens", Some(ReasonCode::ServeTokenFileUnreadable)),
            ("settings", None),
        ] {
            let finding = CheckFinding::new(CheckLevel::Refusal, subject, "refused");
            assert_eq!(
                code(blocked(&report(vec![finding], registration.clone()))),
                expected,
                "{subject}"
            );
        }
        assert!(blocked(&report(Vec::new(), Vec::new())).is_none());
    }

    /// A ledger this build refuses is named by its path, in the check's
    /// finding and in the refusal the step answers with.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: a ledger open to others.
    fn a_refused_ledger_is_named_by_its_path() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = norn_testkit::scratch::Scratch::new("norn-serve-prepare-ledger-path");
        let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
        let config = dirs.config_dir();
        std::fs::create_dir_all(config).unwrap();
        std::fs::set_permissions(config, std::fs::Permissions::from_mode(0o700)).unwrap();
        let ledger = config.join("transitions.toml");
        std::fs::write(&ledger, "version = 1\n").unwrap();
        std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o644)).unwrap();
        let path = ledger.to_string_lossy().into_owned();

        let report = norn_host::check_installation("0.2.0+b", &dirs, Vec::new());
        let finding = report
            .machine
            .findings
            .iter()
            .find(|finding| finding.subject == "transition ledger")
            .unwrap_or_else(|| panic!("the ledger is refused: {:?}", report.machine));
        assert_eq!(finding.path.as_deref(), Some(path.as_str()));
        match blocked(&report) {
            Some(Prepared::Refused(refusal)) => assert_eq!(
                refusal.detail(),
                &ErrorDetail::transition_ledger_refused(
                    path,
                    finding.remedy.clone().unwrap_or_default()
                )
            ),
            other => panic!("{other:?}"),
        }
    }
}
