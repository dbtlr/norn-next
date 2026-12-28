//! The native wire route: wire params in, wire reports out, dispatched to
//! `norn-host`.
//!
//! `POST /v1/wire/{verb}`, where `{verb}` is [`Verb`]'s wire name and the body
//! is that verb's params as JSON. An answer is 200 with the verb's report as
//! JSON, or a non-2xx status with an `ErrorEnvelope` as JSON.
//!
//! **One route table, and no verb logic.** [`dispatch`] maps each verb to its
//! params type and the typed `norn-host` method that answers it: parse, call,
//! encode. The token commands are the exception to `norn-host`: they are
//! answered from the channel's token file by `token_verbs`, since the host
//! process is the mint site and `norn-host` holds no credential.
//! `transition_prepare` is not among them: it is routed to `norn-host`'s
//! preparation like any verb. [`lane`] says which pool a verb runs on —
//! reads on the read pool, and mutations (every write verb, the registration
//! verbs, `init`, `vault migrate` and `vault reload`) on the mutation pool,
//! keyed by the vault whose turn they take; a token change, the purge of an
//! audit archive and `transition_prepare` run on the mutation pool under no vault's turn, since
//! their files' own locks (and, for preparation, the registration lock)
//! serialize them. Because [`Verb`] is `#[non_exhaustive]` to this
//! crate, each match over it needs a wildcard arm, so a new verb is caught by
//! a test rather than the compiler: the route table's test walks [`Verb::ALL`]
//! and holds each verb to being routed or on [`NOT_SERVED`], whose verbs answer
//! 404 `serve/unknown-verb` until their phase lands.
//!
//! **A host-death error has a code.** `vault_reload` answers
//! `Result<Result<_, ErrorEnvelope>, HostError>`, and its outer error — the
//! host's worker is gone — carries no wire code. It is answered
//! `serve/outcome-unknown`, since whether the reload took effect is not known,
//! and it stops the process (`stop.rs`).
//!
//! **An apply waits for its answer or the drain's deadline**, whichever comes
//! first, and holds no thread meanwhile (`request.rs`). Once the deadline has
//! passed it abandons the apply ([`PendingApply::abandon`]) with a
//! `serve/draining` cause, and answers what the abandonment returns: the
//! answer that arrived, `host/apply-outcome-unknown` with the plan once
//! publication began, or `host/apply-not-run` with the plan where planning
//! finished. The abandoned mark and the job's check before publication are
//! one lock's two holds, so an apply answered not run never publishes.
//!
//! **Nothing reaches the vault before that check.** An apply plans and stages
//! first: staging writes each target's shadow in the shadow home, which is
//! the derived directory's own temporary directory, or — where the data
//! directory sits on another filesystem — a dot-directory beneath the vault
//! root that the walk excludes wholesale and no reading surface shows. The
//! folders a create needs are made at publication, after the check. An apply
//! that stands down at the check removes every shadow it staged; a removal
//! that fails leaves an inert shadow to the shadow home's sweep. So "not run"
//! is also "no document and no folder was written".

use std::task::{Context, Waker};

use norn_host::{Host, HostError, PendingApply, ProductionEntryOps};
use norn_wire::{
    Addressing, ApplyMode, ApplyParams, AuditArchivesParams, AuditExportParams, AuditParams,
    AuditPurgeParams, CatParams, CountParams, DeleteParams, DescribeParams, DoctorRegistryParams,
    EditParams, ErrorEnvelope, FindParams, GetParams, InitParams, ListParams, MigrateParams,
    MoveParams, NewParams, RebuildParams, RegisterParams, ReloadParams, RepairParams,
    ResolveParams, RewriteWikilinkParams, SearchParams, SetParams, StatusParams, TokenAddParams,
    TokenListParams, TokenRevokeParams, TransitionRequest, UnregisterParams, ValidateParams,
    VaultAddress, VaultName, VaultRecoverAuditParams, VaultSetAuditParams, VaultSetParams, Verb,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use norn_config::ConfigDirs;

use crate::request::{AtBound, Dispatch, Dispatched, Lane};
use crate::token_verbs;

/// The verbs the wire route does not serve in this phase. The token commands
/// are served; the later installation-scoped verbs (`service`,
/// `self-update`, `completions`, `manpage`) are not in the vocabulary yet,
/// and each joins this list when it is, until its phase routes it.
pub(crate) const NOT_SERVED: &[Verb] = &[];

/// Which pool a routed verb runs on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Runs {
    Read,
    Mutation,
}

impl Runs {
    pub(crate) fn request_lane(self, verb: Verb, body: &[u8]) -> Result<Lane, String> {
        match self {
            Runs::Read => Ok(Lane::Read),
            // A token change mutates the installation, not a vault, and
            // takes no vault's turn. No vault has an archive.
            Runs::Mutation
                if verb.addressing() == Addressing::Installation || verb == Verb::AuditPurge =>
            {
                Ok(Lane::Installation)
            }
            Runs::Mutation => mutation_vault(verb, body).map(Lane::Mutation),
        }
    }
}

/// The pool `verb` runs on, or nothing for a verb this route does not serve.
pub(crate) fn lane(verb: Verb) -> Option<Runs> {
    if NOT_SERVED.contains(&verb) {
        return None;
    }
    // A host of a build before the verb, for the process suite: the route
    // answers `transition_prepare` as it answers any verb it does not serve.
    #[cfg(feature = "induced-failure")]
    if verb == Verb::TransitionPrepare
        && std::env::var("NORN_TEST_PREPARE_UNSERVED").as_deref() == Ok("1")
    {
        return None;
    }
    match verb {
        Verb::Find
        | Verb::Search
        | Verb::Get
        | Verb::Cat
        | Verb::Count
        | Verb::Validate
        | Verb::Describe
        | Verb::VaultList
        | Verb::Audit
        | Verb::AuditExport
        | Verb::AuditArchives
        | Verb::VaultResolve
        | Verb::VaultStatus
        | Verb::DoctorRegistry
        | Verb::TokenList => Some(Runs::Read),
        Verb::Apply
        | Verb::Set
        | Verb::Edit
        | Verb::New
        | Verb::Move
        | Verb::Delete
        | Verb::RewriteWikilink
        | Verb::Repair
        | Verb::Init
        | Verb::VaultRegister
        | Verb::VaultUnregister
        | Verb::VaultSet
        | Verb::VaultSetAudit
        | Verb::VaultRecoverAudit
        | Verb::AuditPurge
        | Verb::VaultReload
        | Verb::VaultRebuild
        | Verb::VaultMigrate
        | Verb::TokenAdd
        | Verb::TokenRevoke
        | Verb::TransitionPrepare => Some(Runs::Mutation),
        // A verb minted after this table; its test fails until it is routed
        // or listed as not served.
        _ => None,
    }
}

/// What the drain does with `verb` still running at its bound: a read's
/// connection closes with the process, an apply is abandoned, and a
/// synchronous mutation — the registration verbs, the token changes, a
/// recovery or a purge of an audit history, `transition_prepare`, `init`, `vault migrate`, an activating
/// `vault reload` and a started `vault rebuild` — is answered
/// `serve/outcome-unknown`. A dry-run reload or rebuild and an `init` or
/// `vault migrate` preview change nothing, so each is cut off as a read is.
pub(crate) fn at_bound(verb: Verb, body: &[u8]) -> AtBound {
    at_bound_as(verb, body, None)
}

/// [`at_bound`] for a body that carries no `mode` of its own, with `mode`
/// standing in for it: an MCP call's arguments, whose tool fixes the
/// mode. With `None` the body's own `mode` is read, as on the wire route.
/// Everything else — the `dry_run` of `vault reload` and `vault rebuild`
/// included — is read from the body either way.
pub(crate) fn at_bound_as(verb: Verb, body: &[u8], mode: Option<ApplyMode>) -> AtBound {
    #[derive(Deserialize)]
    struct DryRun {
        #[serde(default)]
        dry_run: bool,
    }
    #[derive(Deserialize)]
    struct Mode {
        mode: Option<ApplyMode>,
    }
    let previews = || match mode {
        Some(mode) => mode == ApplyMode::Preview,
        None => serde_json::from_slice::<Mode>(body)
            .is_ok_and(|params| params.mode == Some(ApplyMode::Preview)),
    };
    match lane(verb) {
        Some(Runs::Read) | None => AtBound::CloseWithProcess,
        Some(Runs::Mutation) => match verb {
            Verb::Init | Verb::VaultMigrate => {
                if previews() {
                    AtBound::CloseWithProcess
                } else {
                    AtBound::OutcomeUnknown
                }
            }
            Verb::VaultRegister
            | Verb::VaultUnregister
            | Verb::VaultSet
            | Verb::VaultSetAudit
            | Verb::TokenAdd
            | Verb::TokenRevoke
            | Verb::TransitionPrepare => AtBound::OutcomeUnknown,
            Verb::VaultRecoverAudit => {
                match serde_json::from_slice::<VaultRecoverAuditParams>(body) {
                    Ok(params) if !params.changes() => AtBound::CloseWithProcess,
                    _ => AtBound::OutcomeUnknown,
                }
            }
            // Asked without an approval it can still finish an approved
            // purge, which the same request finishes again.
            Verb::AuditPurge => match serde_json::from_slice::<AuditPurgeParams>(body) {
                Ok(params) if params.approve.is_none() => AtBound::CloseWithProcess,
                _ => AtBound::OutcomeUnknown,
            },
            Verb::VaultReload | Verb::VaultRebuild => {
                if serde_json::from_slice::<DryRun>(body).is_ok_and(|asked| asked.dry_run) {
                    AtBound::CloseWithProcess
                } else {
                    AtBound::OutcomeUnknown
                }
            }
            _ => AtBound::Abandon,
        },
    }
}

/// The vault a mutation's turn is taken on, read off its body before the
/// body is parsed whole: the address a vault verb names, the plan's address
/// for an apply, the registration's name for the registration verbs.
///
/// Read on the I/O thread, which has already touched every byte of the body
/// to read it; everything but the one field is skipped unparsed, and the
/// whole body is parsed on the mutation pool.
pub(crate) fn mutation_vault(verb: Verb, body: &[u8]) -> Result<VaultName, String> {
    #[derive(Deserialize)]
    struct Addressed {
        vault: VaultAddress,
    }
    #[derive(Deserialize)]
    struct Planned {
        plan: Addressed,
    }
    #[derive(Deserialize)]
    struct Named {
        name: VaultName,
    }
    #[derive(Deserialize)]
    struct Changing {
        name: norn_wire::RegistrationTarget,
    }
    #[derive(Deserialize)]
    struct Registered {
        registration: Named,
    }
    fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, String> {
        serde_json::from_slice(body).map_err(|error| error.to_string())
    }
    match verb {
        Verb::Apply => {
            read::<Planned>(body).map(|planned| planned.plan.vault.registered_name().clone())
        }
        Verb::VaultRegister => {
            read::<Registered>(body).map(|registered| registered.registration.name)
        }
        Verb::VaultUnregister | Verb::VaultSet | Verb::VaultSetAudit | Verb::VaultRecoverAudit => {
            read::<Changing>(body).map(|target| target.name.registered_name().clone())
        }
        _ => read::<Addressed>(body).map(|addressed| addressed.vault.registered_name().clone()),
    }
}

/// **The route table**: parse `body` as `verb`'s params, call the host method
/// that answers it, and encode what it answered. The token commands are
/// answered from `dirs`, the channel's config directory, by `token_verbs`:
/// the host process mints, and `norn-host` holds no credential.
pub(crate) fn dispatch(
    host: &Host<ProductionEntryOps>,
    dirs: &ConfigDirs,
    verb: Verb,
    body: &[u8],
) -> Dispatched {
    match verb {
        Verb::Find => call(body, |params: FindParams| {
            answered_for(&params.vault, host.find(&params))
        }),
        Verb::Search => call(body, |params: SearchParams| {
            answered_for(&params.vault, host.search(&params))
        }),
        Verb::Get => call(body, |params: GetParams| {
            answered_for(&params.vault, host.get(&params))
        }),
        Verb::Cat => call(body, |params: CatParams| {
            answered_for(&params.vault, host.cat(&params))
        }),
        Verb::Count => call(body, |params: CountParams| {
            answered_for(&params.vault, host.count(&params))
        }),
        Verb::Validate => call(body, |params: ValidateParams| {
            answered_for(&params.vault, host.validate(&params))
        }),
        Verb::Describe => call(body, |params: DescribeParams| {
            answered_for(&params.vault, host.describe(&params))
        }),
        Verb::Apply => call(body, |params: ApplyParams| applied(host.apply(params))),
        Verb::Set => call(body, |params: SetParams| applied(host.set(params))),
        Verb::Edit => call(body, |params: EditParams| applied(host.edit(params))),
        Verb::New => call(body, |params: NewParams| applied(host.new_document(params))),
        Verb::Move => call(body, |params: MoveParams| applied(host.move_path(params))),
        Verb::Delete => call(body, |params: DeleteParams| applied(host.delete(params))),
        Verb::RewriteWikilink => call(body, |params: RewriteWikilinkParams| {
            applied(host.rewrite_wikilink(params))
        }),
        Verb::Repair => call(body, |params: RepairParams| applied(host.repair(params))),
        Verb::Init => call(body, |params: InitParams| encoded(host.init(&params))),
        Verb::VaultRegister => call(body, |params: RegisterParams| {
            encoded(host.vault_register(&params))
        }),
        Verb::VaultUnregister => call(body, |params: UnregisterParams| {
            encoded(host.vault_unregister(&params))
        }),
        Verb::VaultList => call(body, |params: ListParams| {
            encoded(Ok(host.vault_list(&params)))
        }),
        Verb::VaultSet => call(body, |params: VaultSetParams| {
            encoded(host.vault_set(&params))
        }),
        Verb::VaultSetAudit => call(body, |params: VaultSetAuditParams| {
            encoded(host.vault_set_audit(&params))
        }),
        Verb::VaultRecoverAudit => call(body, |params: VaultRecoverAuditParams| {
            encoded(host.vault_recover_audit(&params))
        }),
        Verb::Audit => call(body, |params: AuditParams| encoded(host.audit(&params))),
        Verb::AuditExport => call(body, |params: AuditExportParams| {
            encoded(host.audit_export(&params))
        }),
        Verb::AuditArchives => call(body, |params: AuditArchivesParams| {
            encoded(host.audit_archives(&params))
        }),
        Verb::AuditPurge => call(body, |params: AuditPurgeParams| {
            encoded(host.audit_purge(&params))
        }),
        Verb::VaultResolve => call(body, |params: ResolveParams| {
            let answer = host.vault_resolve(&params);
            #[cfg(feature = "induced-failure")]
            pause_after_resolution();
            encoded(answer)
        }),
        Verb::VaultStatus => call(body, |params: StatusParams| {
            encoded(host.vault_status(&params))
        }),
        Verb::VaultReload => call(body, |params: ReloadParams| {
            host_answered(host.vault_reload(&params))
        }),
        Verb::VaultRebuild => call(body, |params: RebuildParams| {
            host_answered(host.vault_rebuild(&params))
        }),
        Verb::VaultMigrate => call(body, |params: MigrateParams| {
            #[cfg(feature = "induced-failure")]
            if std::env::var("NORN_TEST_MIGRATION_LADDERS").as_deref() == Ok("1") {
                use norn_host::migration_fixture::{config_ladder, schema_ladder};
                return encoded(host.vault_migrate_with_ladders(
                    &params,
                    &schema_ladder(),
                    &config_ladder(),
                ));
            }
            encoded(host.vault_migrate(&params))
        }),
        Verb::DoctorRegistry => call(body, |params: DoctorRegistryParams| {
            encoded(Ok(host.doctor_registry(&params)))
        }),
        Verb::TokenAdd => call(body, |params: TokenAddParams| {
            encoded(token_verbs::add(dirs, &params))
        }),
        Verb::TokenList => call(body, |params: TokenListParams| {
            encoded(token_verbs::list(dirs, &params))
        }),
        Verb::TokenRevoke => call(body, |params: TokenRevokeParams| {
            encoded(token_verbs::revoke(dirs, &params))
        }),
        Verb::TransitionPrepare => call(body, |params: TransitionRequest| {
            let receipt = host.transition_prepare(&params);
            #[cfg(feature = "induced-failure")]
            lose_the_answer();
            encoded(receipt)
        }),
        // Not routed: `lane` refuses it before any dispatch, so nothing
        // reaches here but a verb minted after this table.
        _ => Dispatched::Refused(ErrorEnvelope::new(
            format!("this host does not serve `{verb}` on the wire route"),
            norn_wire::ErrorDetail::unknown_verb(),
        )),
    }
}

/// The process suite can finish a registration change while the old
/// resolution is in hand.
#[cfg(feature = "induced-failure")]
fn pause_after_resolution() {
    crate::induced_gate("NORN_TEST_RESOLVED_PORT");
}

/// The process suite's lost acknowledgment: with
/// `NORN_TEST_PREPARE_LOSE_ANSWER=1` the host exits once preparation has
/// written, before its answer is sent, so the connection drops under the
/// caller.
#[cfg(feature = "induced-failure")]
fn lose_the_answer() {
    if std::env::var("NORN_TEST_PREPARE_LOSE_ANSWER").as_deref() == Ok("1") {
        crate::sys::exit_now(1);
    }
}

/// Parse `body` as `P`, then answer it with `answer`.
fn call<P: DeserializeOwned>(body: &[u8], answer: impl FnOnce(P) -> Dispatched) -> Dispatched {
    match serde_json::from_slice::<P>(body) {
        Ok(params) => answer(params),
        Err(error) => Dispatched::BadRequest(error.to_string()),
    }
}

/// A report or a refusal, encoded.
fn encoded<R: serde::Serialize>(answer: Result<R, ErrorEnvelope>) -> Dispatched {
    match answer {
        Ok(report) => Dispatched::Report(serde_json::to_vec(&report).expect("a report serializes")),
        Err(envelope) => Dispatched::Refused(envelope),
    }
}

/// A read's answer, carrying the decoded vault name on warming refusals so the
/// async retry loop can scope stance wakes without re-parsing the request body.
fn answered_for<R: serde::Serialize, W>(
    vault: &VaultAddress,
    answer: Result<norn_host::Answered<R, W>, ErrorEnvelope>,
) -> Dispatched {
    match answer {
        Ok(answered) => {
            Dispatched::Report(serde_json::to_vec(&answered.answer).expect("a report serializes"))
        }
        Err(envelope) if crate::request::is_warming(&envelope) => Dispatched::Warming {
            envelope,
            vault: vault.registered_name().clone(),
        },
        Err(envelope) => Dispatched::Refused(envelope),
    }
}

/// An admitted apply, whose answer the route waits for, or the answer of one
/// that has it already, as a preview does.
fn applied(pending: Result<PendingApply, ErrorEnvelope>) -> Dispatched {
    match pending {
        Ok(mut pending) => {
            let mut now = Context::from_waker(Waker::noop());
            if pending.poll_answered(&mut now).is_ready() {
                finished(pending, false)
            } else {
                Dispatched::Applying(pending)
            }
        }
        Err(envelope) => Dispatched::Refused(envelope),
    }
}

/// The answer `pending` has, or, where the drain's deadline has `passed`, what
/// abandoning it answers.
pub(crate) fn finished(pending: PendingApply, passed: bool) -> Dispatched {
    encoded(if passed {
        pending.abandon(ErrorEnvelope::new(
            "the host stopped before this apply could run, and drained without running it",
            norn_wire::ErrorDetail::draining(),
        ))
    } else {
        pending.wait()
    })
}

/// An answer behind a host-death error.
fn host_answered<R: serde::Serialize>(
    answer: Result<Result<R, ErrorEnvelope>, HostError>,
) -> Dispatched {
    match answer {
        Ok(answer) => encoded(answer),
        Err(error) => Dispatched::HostStopped(error.to_string()),
    }
}

/// Broadcast buffer for per-vault stance transition notifications.
const STANCE_CHANNEL_CAPACITY: usize = 128;

/// The production dispatcher: the route table over this process's host.
pub(crate) struct HostRoute {
    pub(crate) host: Host<ProductionEntryOps>,
    /// The channel's config directory, whose token file the token commands
    /// change.
    pub(crate) dirs: ConfigDirs,
    stance: tokio::sync::broadcast::Sender<VaultName>,
    /// Closes once the host has gone. Fields drop in order, so it stays last.
    _gone: tokio::sync::oneshot::Sender<()>,
}

impl HostRoute {
    /// The route over `host`, and what ends once the host has gone. A request
    /// can keep the route past the context that serves it.
    pub(crate) fn new(
        host: Host<ProductionEntryOps>,
        dirs: ConfigDirs,
    ) -> (Self, tokio::sync::oneshot::Receiver<()>) {
        let (stance, _) = tokio::sync::broadcast::channel(STANCE_CHANNEL_CAPACITY);
        let sender = stance.clone();
        host.set_stance_listener(std::sync::Arc::new(move |vault: &VaultName| {
            let _ = sender.send(vault.clone());
        }));
        let (_gone, host_gone) = tokio::sync::oneshot::channel();
        let route = Self {
            host,
            dirs,
            stance,
            _gone,
        };
        (route, host_gone)
    }
}

impl Dispatch for HostRoute {
    fn dispatch(&self, verb: Verb, body: &[u8]) -> Dispatched {
        // Under the counters feature each call is measured alone on the
        // thread that runs it, into the host's request totals.
        #[cfg(feature = "counters")]
        return self
            .host
            .tallied(|| dispatch(&self.host, &self.dirs, verb, body))
            .0;
        #[cfg(not(feature = "counters"))]
        dispatch(&self.host, &self.dirs, verb, body)
    }

    #[cfg(feature = "counters")]
    fn finish(&self, pending: PendingApply, passed: bool) -> Dispatched {
        self.host.tallied_rest(|| finished(pending, passed))
    }

    fn stance_receiver(&self) -> Option<tokio::sync::broadcast::Receiver<VaultName>> {
        Some(self.stance.subscribe())
    }

    /// The untrusted state `vault` publishes, read without a demand, where
    /// the attach or recovery that failed into it began after the request
    /// arrived. Any other standing, a park included, and a failure of work
    /// begun before the request arrived, are the next dispatch's to answer.
    fn standing_refusal(
        &self,
        vault: &VaultName,
        arrived: std::time::Instant,
    ) -> Option<Dispatched> {
        self.host
            .refusal_of_work_begun_since(vault, arrived)
            .map(Dispatched::Refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every verb in the vocabulary is routed to a pool or listed as not
    /// served, never both: a verb minted without a row here fails this test.
    #[test]
    fn every_verb_is_routed_or_listed_as_not_served() {
        for verb in Verb::ALL {
            let routed = lane(verb).is_some();
            let listed = NOT_SERVED.contains(&verb);
            assert!(
                routed != listed,
                "`{verb}`: routed {routed}, listed {listed}"
            );
        }
    }

    /// The mutations are exactly the verbs that change something: every
    /// write verb, the registration verbs, `init`, `vault migrate`,
    /// `vault reload` and the token changes.
    #[test]
    fn the_mutation_pool_takes_exactly_the_verbs_that_change_something() {
        let mutations: Vec<Verb> = Verb::ALL
            .into_iter()
            .filter(|verb| lane(*verb) == Some(Runs::Mutation))
            .collect();
        assert_eq!(
            mutations,
            [
                Verb::Apply,
                Verb::Set,
                Verb::Edit,
                Verb::New,
                Verb::Move,
                Verb::Delete,
                Verb::RewriteWikilink,
                Verb::Repair,
                Verb::Init,
                Verb::VaultRegister,
                Verb::VaultUnregister,
                Verb::VaultSet,
                Verb::VaultSetAudit,
                Verb::VaultRecoverAudit,
                Verb::AuditPurge,
                Verb::VaultReload,
                Verb::VaultRebuild,
                Verb::VaultMigrate,
                Verb::TokenAdd,
                Verb::TokenRevoke,
                Verb::TransitionPrepare,
            ]
        );
    }

    /// Every verb's kind at the drain's bound: reads close with the process,
    /// the write verbs and `repair` are abandoned, and the synchronous
    /// mutations are answered `serve/outcome-unknown`, a dry-run reload
    /// aside.
    #[test]
    fn each_verb_is_answered_at_the_drain_bound_by_its_kind() {
        for verb in Verb::ALL {
            let kind = at_bound(verb, b"{}");
            let expected = match verb {
                Verb::Init
                | Verb::VaultRegister
                | Verb::VaultUnregister
                | Verb::VaultSet
                | Verb::VaultSetAudit
                | Verb::VaultRecoverAudit
                | Verb::AuditPurge
                | Verb::VaultMigrate
                | Verb::VaultReload
                | Verb::VaultRebuild
                | Verb::TokenAdd
                | Verb::TokenRevoke
                | Verb::TransitionPrepare => AtBound::OutcomeUnknown,
                Verb::Apply
                | Verb::Set
                | Verb::Edit
                | Verb::New
                | Verb::Move
                | Verb::Delete
                | Verb::RewriteWikilink
                | Verb::Repair => AtBound::Abandon,
                _ => AtBound::CloseWithProcess,
            };
            assert_eq!(kind, expected, "{verb}");
        }
        for verb in [Verb::VaultReload, Verb::VaultRebuild] {
            assert_eq!(
                at_bound(verb, br#"{"vault":{},"dry_run":true}"#),
                AtBound::CloseWithProcess,
                "{verb} dry run"
            );
            assert_eq!(
                at_bound(verb, br#"{"vault":{},"dry_run":false}"#),
                AtBound::OutcomeUnknown,
                "{verb}"
            );
        }
        // Asking what a new history would mean changes nothing.
        for (recovery, expected) in [
            (r#"{"mode":"recover"}"#, AtBound::OutcomeUnknown),
            (r#"{"mode":"start_new"}"#, AtBound::CloseWithProcess),
            (
                r#"{"mode":"start_new","approve":"t"}"#,
                AtBound::OutcomeUnknown,
            ),
        ] {
            let body = format!(r#"{{"name":"notes","recovery":{recovery}}}"#);
            let kind = at_bound(Verb::VaultRecoverAudit, body.as_bytes());
            assert_eq!(kind, expected, "{recovery}");
        }
        // Nor does asking what a purge would delete.
        let id = "01".repeat(16);
        let body = format!(r#"{{"history":"{id}"}}"#);
        assert_eq!(
            at_bound(Verb::AuditPurge, body.as_bytes()),
            AtBound::CloseWithProcess
        );
        let body = format!(r#"{{"history":"{id}","approve":"t"}}"#);
        assert_eq!(
            at_bound(Verb::AuditPurge, body.as_bytes()),
            AtBound::OutcomeUnknown
        );
        for verb in [Verb::Init, Verb::VaultMigrate] {
            assert_eq!(
                at_bound(verb, br#"{"vault":{},"mode":"preview"}"#),
                AtBound::CloseWithProcess,
                "{verb} preview"
            );
            assert_eq!(
                at_bound(verb, br#"{"vault":{},"mode":"apply"}"#),
                AtBound::OutcomeUnknown,
                "{verb} apply"
            );
        }
    }

    /// **`init` and `vault migrate` are classified at the bound as the host
    /// parses them.** A body cut off with the process is one the verb's own
    /// params read as a preview, and every other body, one they refuse
    /// included, is answered unknown: `"bogus"` names no mode, and
    /// `{"preview":null}` is serde's map spelling of the preview variant.
    #[test]
    fn an_init_or_migrate_mode_is_classified_as_its_params_parse_it() {
        let preview_by_params = |verb: Verb, body: &[u8]| match verb {
            Verb::Init => serde_json::from_slice::<norn_wire::InitParams>(body)
                .map(|params| params.mode == ApplyMode::Preview),
            Verb::VaultMigrate => serde_json::from_slice::<norn_wire::MigrateParams>(body)
                .map(|params| params.mode == ApplyMode::Preview),
            _ => unreachable!("{verb} is neither init nor vault migrate"),
        };
        let vault = r#""vault":{"by":"name","name":"notes"}"#;
        for verb in [Verb::Init, Verb::VaultMigrate] {
            let bogus = format!(r#"{{{vault},"mode":"bogus"}}"#);
            assert!(
                preview_by_params(verb, bogus.as_bytes()).is_err(),
                "{verb}: `bogus` parsed"
            );
            assert_eq!(
                at_bound(verb, bogus.as_bytes()),
                AtBound::OutcomeUnknown,
                "{verb} bogus"
            );
            let mapped = format!(r#"{{{vault},"mode":{{"preview":null}}}}"#);
            assert_eq!(
                preview_by_params(verb, mapped.as_bytes()).ok(),
                Some(true),
                "{verb}: the map spelling is not read as a preview"
            );
            assert_eq!(
                at_bound(verb, mapped.as_bytes()),
                AtBound::CloseWithProcess,
                "{verb} {{\"preview\":null}}"
            );
        }
    }

    /// A mutation's vault is read off each shape a mutation's params take.
    #[test]
    fn a_mutations_vault_is_read_off_its_body() {
        let address = r#"{"by":"name","name":"notes"}"#;
        let cases = [
            (
                Verb::Set,
                format!(r#"{{"vault":{address},"mode":"apply"}}"#),
            ),
            (
                Verb::Apply,
                format!(r#"{{"mode":"apply","plan":{{"plan":"operations","vault":{address}}}}}"#),
            ),
            (
                Verb::VaultRegister,
                r#"{"registration":{"name":"notes","root":"/v"}}"#.to_string(),
            ),
            (Verb::VaultUnregister, r#"{"name":"notes"}"#.to_string()),
            (Verb::VaultSet, r#"{"name":"notes"}"#.to_string()),
            (Verb::VaultSetAudit, r#"{"name":"notes"}"#.to_string()),
            (Verb::VaultRecoverAudit, r#"{"name":"notes"}"#.to_string()),
        ];
        for (verb, body) in cases {
            assert_eq!(
                mutation_vault(verb, body.as_bytes()),
                Ok(VaultName::new("notes").unwrap()),
                "{verb}: {body}"
            );
        }
        // A purge names no vault, so it takes no vault's turn.
        let lane = Runs::Mutation.request_lane(Verb::AuditPurge, b"{}");
        assert!(matches!(lane, Ok(Lane::Installation)));
        assert!(mutation_vault(Verb::Set, b"{}").is_err());
        assert!(
            mutation_vault(Verb::Set, br#"{"vault":{"by":"name","name":"Not A Name"}}"#).is_err()
        );
    }
}

#[cfg(test)]
mod effect_tests {
    #[test]
    fn read_effect_matches_the_read_lane() {
        for verb in norn_wire::Verb::ALL {
            if super::NOT_SERVED.contains(&verb) {
                continue;
            }
            assert_eq!(
                verb.effect() == norn_wire::VerbEffect::Reads,
                super::lane(verb) == Some(super::Runs::Read),
                "{verb}"
            );
        }
    }
}

/// Every served verb's report is a JSON object: `/mcp` carries it verbatim as
/// `structuredContent`, which both MCP revisions require to be an object. A
/// report is a struct, whose schema's root is `"type": "object"`, or an
/// internally tagged enum, whose root is a `oneOf` of such objects.
///
/// Each report type is read off the signature of the `norn-host` method
/// [`dispatch`] calls for the verb, not restated: a read encodes its
/// [`Answered`](norn_host::Answered)'s `answer`, a write the answer
/// [`PendingApply::wait`] gives, and the rest their method's own report. So
/// a method whose report changes moves this test with it.
#[cfg(test)]
mod report_tests {
    use norn_host::{Answered, Host, HostError, PendingApply, ProductionEntryOps};
    use norn_wire::{ErrorEnvelope, VaultAnswer, Verb};
    use schemars::{JsonSchema, Schema, schema_for};
    use serde_json::{Value, json};

    use super::{NOT_SERVED, token_verbs};

    type ServedHost = Host<ProductionEntryOps>;

    /// A read's report: the `answer` its `Answered` carries.
    fn read<P, R: JsonSchema, W>(
        _: impl Fn(&ServedHost, &P) -> Result<Answered<R, W>, ErrorEnvelope>,
    ) -> Schema {
        schema_for!(VaultAnswer<R>)
    }

    /// A write's report: what its pending apply is answered with.
    fn write<P>(_: impl Fn(&ServedHost, P) -> Result<PendingApply, ErrorEnvelope>) -> Schema {
        fn answered<R: JsonSchema>(_: impl Fn(PendingApply) -> Result<R, ErrorEnvelope>) -> Schema {
            schema_for!(R)
        }
        answered(PendingApply::wait)
    }

    /// A report the method answers or refuses.
    fn encoded<P, R: JsonSchema>(
        _: impl Fn(&ServedHost, &P) -> Result<R, ErrorEnvelope>,
    ) -> Schema {
        schema_for!(R)
    }

    /// A report the method always answers.
    fn infallible<P, R: JsonSchema>(_: impl Fn(&ServedHost, &P) -> R) -> Schema {
        schema_for!(R)
    }

    /// A token command's report, answered from the config directory.
    fn token<P, R: JsonSchema>(
        _: impl Fn(&norn_config::ConfigDirs, &P) -> Result<R, ErrorEnvelope>,
    ) -> Schema {
        schema_for!(R)
    }

    /// A report behind a host-death error.
    fn behind_host_death<P, R: JsonSchema>(
        _: impl Fn(&ServedHost, &P) -> Result<Result<R, ErrorEnvelope>, HostError>,
    ) -> Schema {
        schema_for!(R)
    }

    /// The schema of the report `verb`'s wire answer encodes, as
    /// [`dispatch`](super::dispatch) answers it. `Verb` is
    /// `#[non_exhaustive]` to this crate, so the match needs a wildcard: a
    /// served verb minted without a row here fails this test instead.
    fn report_schema(verb: Verb) -> Schema {
        match verb {
            Verb::Find => read(ServedHost::find),
            Verb::Search => read(ServedHost::search),
            Verb::Get => read(ServedHost::get),
            Verb::Cat => read(ServedHost::cat),
            Verb::Count => read(ServedHost::count),
            Verb::Validate => read(ServedHost::validate),
            Verb::Describe => read(ServedHost::describe),
            Verb::Apply => write(ServedHost::apply),
            Verb::Set => write(ServedHost::set),
            Verb::Edit => write(ServedHost::edit),
            Verb::New => write(ServedHost::new_document),
            Verb::Move => write(ServedHost::move_path),
            Verb::Delete => write(ServedHost::delete),
            Verb::RewriteWikilink => write(ServedHost::rewrite_wikilink),
            Verb::Repair => write(ServedHost::repair),
            Verb::Init => encoded(ServedHost::init),
            Verb::VaultRegister => encoded(ServedHost::vault_register),
            Verb::VaultUnregister => encoded(ServedHost::vault_unregister),
            Verb::VaultList => infallible(ServedHost::vault_list),
            Verb::VaultSet => encoded(ServedHost::vault_set),
            Verb::VaultSetAudit => encoded(ServedHost::vault_set_audit),
            Verb::VaultRecoverAudit => encoded(ServedHost::vault_recover_audit),
            Verb::Audit => encoded(ServedHost::audit),
            Verb::AuditExport => encoded(ServedHost::audit_export),
            Verb::AuditArchives => encoded(ServedHost::audit_archives),
            Verb::AuditPurge => encoded(ServedHost::audit_purge),
            Verb::VaultResolve => encoded(ServedHost::vault_resolve),
            Verb::VaultStatus => encoded(ServedHost::vault_status),
            Verb::VaultReload => behind_host_death(ServedHost::vault_reload),
            Verb::VaultRebuild => behind_host_death(ServedHost::vault_rebuild),
            Verb::VaultMigrate => encoded(ServedHost::vault_migrate),
            Verb::DoctorRegistry => infallible(ServedHost::doctor_registry),
            Verb::TokenAdd => token(token_verbs::add),
            Verb::TokenList => token(token_verbs::list),
            Verb::TokenRevoke => token(token_verbs::revoke),
            Verb::TransitionPrepare => encoded(ServedHost::transition_prepare),
            _ => panic!("`{verb}` is served, and its report is not listed here"),
        }
    }

    /// Whether `schema` admits only JSON objects: a struct's `"type":
    /// "object"`, or an internally tagged enum's `oneOf` (or `anyOf`) whose
    /// every branch does, each branch inline or a `$ref` into `defs`.
    fn is_object(schema: &Value, defs: Option<&Value>) -> bool {
        if let Some(target) = schema.get("$ref").and_then(Value::as_str) {
            let resolved = target
                .strip_prefix("#/$defs/")
                .and_then(|name| defs?.get(name));
            return resolved.is_some_and(|resolved| is_object(resolved, defs));
        }
        if schema.get("type") == Some(&json!("object")) {
            return true;
        }
        ["oneOf", "anyOf"].into_iter().any(|key| {
            schema
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(|branches| {
                    !branches.is_empty() && branches.iter().all(|branch| is_object(branch, defs))
                })
        })
    }

    #[test]
    fn every_served_verbs_report_has_an_object_root() {
        let not_objects: Vec<Verb> = Verb::ALL
            .into_iter()
            .filter(|verb| !NOT_SERVED.contains(verb))
            .filter(|verb| {
                let schema = report_schema(*verb).to_value();
                !is_object(&schema, schema.get("$defs"))
            })
            .collect();
        assert!(
            not_objects.is_empty(),
            "reports not an object at their root: {not_objects:?}"
        );
    }

    /// The check refuses a root that admits anything but an object.
    #[test]
    fn the_object_check_refuses_what_is_not_an_object() {
        for schema in [
            schema_for!(String),
            schema_for!(Vec<norn_wire::ListReport>),
            schema_for!(Option<norn_wire::ListReport>),
        ] {
            let schema = schema.to_value();
            assert!(!is_object(&schema, schema.get("$defs")), "{schema}");
        }
    }
}
