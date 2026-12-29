//! `norn self-update`: replace this managed copy with the newest verified
//! release its update preference takes, through the installer's own
//! procedure.
//!
//! **What it updates.** Only the copy this process runs from, and only
//! while that copy is managed: the receipt at its exact path names this
//! user, the file's digest, a released target and this build. A copied,
//! moved, changed or unmanaged executable can `--check` and is told how to
//! install a managed copy, but never replaces itself.
//!
//! **What it selects.** The update preference, recorded per copy in the
//! installations file (`stable` by default, `--channel` records another),
//! decides which releases count: a stable copy takes stable releases only, a
//! nightly copy takes nightlies and any stable release newer than them,
//! without losing its preference. The origin's listing is read by immutable
//! repository ID and each candidate believed only once its signed manifest
//! authenticates ([`super::release`]). A newer verified release is an
//! update; an equal one is no change, unless its signed build differs from
//! the receipt's, which is refused; an older one is ignored, except the one
//! return that goes back: a copy on a nightly whose preference is stable is
//! offered the latest stable release, even an older one.
//!
//! **The stable return.** For a managed copy, `--channel stable` records the
//! preference at once, before the release search, the check or the
//! replacement can refuse, so a declined, unreachable or blocked
//! return leaves the copy on its nightly with the preference already stable,
//! and a later run offers the return again. The return is a downgrade: it
//! needs `--confirm-downgrade VERSION` naming that exact release, after the
//! refusal showed both versions, the affected vaults, their work and the
//! restart advice. There is no prompt and no general force: consent is the
//! same flags `norn install` takes, `--allow-offline` for unavailable roots
//! and `--approve-regeneration NAME` per vault. Before the replacement the
//! origin is asked again whether the release is still its latest stable.
//!
//! **How it replaces.** Through [`super::install::put_in_place`], the one
//! procedure `norn install` uses: the archive authenticated, staged beside
//! the copy, the staged release's own `serve --check` and `serve --prepare`,
//! the recorded replacement, the rename and the receipt. A service unit runs
//! the copy's path, which the rename keeps.
//!
//! **The running host.** An explicit host, a service's or a foreground one,
//! is never displaced: the report says the change is pending its restart.
//! An auto-launched host of the old build is taken over the way any command
//! of a newer build takes one over: asked to drain on a verified connection,
//! waited out within the bound, and replaced by the new copy, launched from
//! its path and verified as the new build. With `--port` or `--config` the
//! update only connects, so the change stays pending and the next command
//! run without them replaces the host.

use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_config::ConfigDirs;
use norn_config::installations::{self, InstallLock, Preference, Receipt, Standing};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_trust::{Class, Target, Version};
use norn_wire::{HelloLaunch, TransitionReceipt};
use serde::Serialize;

use super::connect::{Connection, PathLauncher, Service};
use super::dispatch::shell_word;
use super::install::{
    Consent, Core, Latest, Outcome, ReleaseFiles, Replaced, latest_stable, put_in_place,
    running_host, trust_policy, version_of_build,
};
use super::release::{self, Found, Search, Source};
use super::wait::{Budget, Pace};
use super::{Globals, resolve_endpoint, usage};

/// Why `self-update` declares no `--vault`: the hint under Loom's refusal.
pub(super) const NO_VAULT: &str = "An update replaces the executable, which serves every vault.";

/// The variable a `test-roots` build takes the path it runs from from: the
/// installer suite's disposable releases are small scripts that run the
/// test build, which names the script it was started as.
#[cfg(feature = "test-roots")]
const TEST_CURRENT_EXE: &str = "NORN_TEST_CURRENT_EXE";

const HELP: &str = "Replaces this copy of norn, in place, with the newest release its update \
    preference takes, verified against the trust roots compiled into this binary. Stable is the \
    default preference; --channel nightly records nightly for this copy, which also takes a \
    stable release newer than every nightly, and --channel stable records stable again. \
    --check reports what an update would do and changes nothing, --channel included. Only a \
    managed copy replaces itself: the receipt at its exact path must name this user, its digest, \
    its target and this build. A copied, moved, changed or unmanaged copy can --check and is \
    told how to install a managed one. An older release is never taken, except the return to \
    the latest stable release from a nightly once the preference is stable: --channel stable \
    records the preference at once, and the return needs --confirm-downgrade VERSION naming \
    that release; --allow-offline marks unavailable roots, and --approve-regeneration NAME, \
    once per vault, approves an embeddings discard. No other flag approves either. Before the \
    replacement the release's own executable, staged beside the copy, checks the installation \
    with serve --check and records the change with serve --prepare. A host this channel \
    started on demand is drained and replaced by the new build, unless --port or --config makes \
    the update only connect, when the next command run without them replaces it; a host started \
    explicitly, or by the user service, keeps serving its build until it is restarted. Exits 0 when updated, \
    unchanged or checked, 1 when the origin cannot be reached, 9 when the release's check \
    blocks or cannot run, 10 when no release authenticates, a release is not the build its \
    manifest names or the selected latest stable release cannot be verified at the origin, 22 \
    when a confirmation or approval is missing or a release conflicts with \
    the receipt, 25 when the copy is not managed or the installation state needs attention, \
    and 7 when an outcome is unknown.";

#[derive(Inputs)]
pub(crate) struct UpdateOptions {
    /// Report what an update would do, and change nothing.
    #[option]
    check: bool,
    /// Record the release class this copy follows: stable or nightly.
    #[option(validate = one_of(["stable", "nightly"]))]
    channel: Option<String>,
    /// Confirm returning to this older latest stable version.
    #[option(name = "confirm-downgrade")]
    confirm_downgrade: Option<String>,
    /// Approve marking unavailable roots for a downgrade or a change from an
    /// unknown build.
    #[option(name = "allow-offline")]
    allow_offline: bool,
    /// Approve the embeddings discard the report names for this vault; give
    /// it once per vault.
    #[option(name = "approve-regeneration")]
    approve_regeneration: Vec<String>,
}

/// What the update did, or with `--check` would do.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UpdateOutcome {
    /// `--check`: nothing was changed.
    Checked,
    /// No newer release the preference takes; the copy stays.
    Unchanged,
    /// The copy was replaced.
    Updated,
}

/// What the selected release is to the installed copy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Offer {
    /// A newer release.
    Update,
    /// The return from a nightly to the latest stable release, a downgrade.
    StableReturn,
    /// The release installed now.
    Current,
}

/// The release the preference selects.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Available {
    offer: Offer,
    release: String,
    class: &'static str,
    build: String,
}

/// The copy this runs from, as its receipt names it.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Copy {
    destination: String,
    managed: bool,
    /// Why the copy is not managed, where it is not.
    #[serde(skip_serializing_if = "Option::is_none")]
    unmanaged: Option<String>,
    release: String,
    class: &'static str,
    build: String,
}

/// The update preference this run followed.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct PreferenceReport {
    /// The preference followed: stable or nightly.
    follows: &'static str,
    /// Whether this run recorded it.
    recorded: bool,
}

/// What became of a host still serving the old build.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum HostChange {
    /// The on-demand host of the old build drained, and the new build serves.
    TakenOver { previous: String, serving: String },
    /// A host keeps serving the old build until it is restarted.
    Pending {
        build: String,
        launch: HelloLaunch,
        advice: String,
    },
}

/// `norn self-update`'s report.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Updated {
    outcome: UpdateOutcome,
    copy: Copy,
    preference: PreferenceReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    available: Option<Available>,
    /// What the release search fetched and left.
    search: Search,
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced: Option<Replaced>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovered: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transition: Option<TransitionReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<HostChange>,
    /// What to do next, where something is left to do.
    #[serde(skip_serializing_if = "Option::is_none")]
    advice: Option<String>,
}

pub(super) fn command(
    build: super::Build,
    status: Arc<OnceLock<u8>>,
) -> Command<UpdateOptions, ValueResult<Updated>> {
    Command::new("self-update")
        .description("Update this managed copy of norn to the newest verified release.")
        .extend([
            HELP_COMMAND.value(HelpCommandFacts::new().details(HELP).examples([
                CommandExample::new("self-update --check"),
                CommandExample::new("self-update"),
                CommandExample::new("self-update --channel nightly"),
                CommandExample::new("self-update --channel stable --confirm-downgrade 0.51.0"),
            ])),
        ])
        .inputs::<UpdateOptions>()
        .result(norn_console::report_views(updated_text, Updated::clone))
        .action(
            move |context: Context<UpdateOptions, ValueResult<Updated>>| {
                let status = Arc::clone(&status);
                async move {
                    let globals = context.globals::<Globals>()?;
                    let updated = update(&context, &globals, build, &status).await?;
                    context.out.results(updated).await
                }
            },
        )
}

/// The path this process runs from, as the receipt keys it: its canonical
/// path, so a copy run through a symbolic link (which macOS reports as the
/// link) resolves to the managed file the link names. On Linux a copy
/// already renamed over reports ` (deleted)`, and the managed path is the
/// one without it; where that path no longer exists, its directory's
/// canonical path and its own name.
fn running_path() -> Result<PathBuf, String> {
    #[cfg(feature = "test-roots")]
    if let Some(path) = std::env::var_os(TEST_CURRENT_EXE) {
        return canonical_key(&PathBuf::from(path));
    }
    let current = std::env::current_exe()
        .map_err(|error| format!("the path this executable runs from is unknown: {error}"))?;
    canonical_key(&super::connect::launch_path(current))
}

#[allow(clippy::disallowed_methods)] // The path of the executable itself; nothing is opened.
fn canonical_key(path: &Path) -> Result<PathBuf, String> {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return Ok(resolved);
    }
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(format!("{} names no file in a directory", path.display()));
    };
    let directory = std::fs::canonicalize(directory)
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    Ok(directory.join(name))
}

/// Whether the copy at `destination` is managed for this build: its
/// receipt, or why it is not.
fn ownership(
    dirs: &ConfigDirs,
    destination: &Path,
    build: super::Build,
) -> Result<Result<Receipt, String>, norn_config::ConfigError> {
    let standing = installations::inspect(destination)?;
    let recorded = installations::read(dirs)?
        .get(destination)
        .and_then(|copy| copy.receipt.clone());
    let me = installations::current_user();
    let Some(receipt) = recorded else {
        return Ok(Err(
            "no receipt names its path, as for a copied, moved or hand-unpacked executable"
                .to_owned(),
        ));
    };
    let Standing::File { owner, sha256 } = standing else {
        return Ok(Err("its path does not hold a regular file".to_owned()));
    };
    let why = if receipt.owner != me || owner != me {
        "its receipt or the file belongs to another user".to_owned()
    } else if receipt.sha256 != sha256 {
        "the file has changed since its receipt was written".to_owned()
    } else if receipt.build != build.identity {
        format!(
            "its receipt names build {}, and this executable is build {}",
            receipt.build, build.identity
        )
    } else if Target::from_triple(&receipt.target).is_none() {
        format!(
            "its receipt names {}, which is not a released target",
            receipt.target
        )
    } else if Target::from_triple(build.target).is_some() && receipt.target != build.target {
        format!(
            "its receipt names target {}, and this executable is built for {}",
            receipt.target, build.target
        )
    } else {
        return Ok(Ok(receipt));
    };
    Ok(Err(why))
}

/// The classes a preference takes.
fn takes(preference: Preference, class: Class) -> bool {
    match preference {
        Preference::Stable => class == Class::Stable,
        Preference::Nightly => true,
    }
}

/// What the found release is to the installed copy: `None` when nothing it
/// offers is taken.
fn offer(
    found: &Found,
    installed: &Version,
    installed_class: Class,
    preference: Preference,
) -> Option<Offer> {
    let version = found.version();
    if version > installed {
        return Some(Offer::Update);
    }
    if version == installed {
        return Some(Offer::Current);
    }
    (preference == Preference::Stable
        && installed_class == Class::Nightly
        && found.class() == Class::Stable)
        .then_some(Offer::StableReturn)
}

fn class_word(class: Class) -> &'static str {
    class.as_str()
}

#[allow(clippy::too_many_lines)] // One ordered procedure; its steps are the module documentation's.
async fn update(
    context: &Context<UpdateOptions, ValueResult<Updated>>,
    globals: &Globals,
    build: super::Build,
    status: &OnceLock<u8>,
) -> Result<Updated, Error> {
    let inputs = &context.inputs;
    let requested = inputs.channel.as_deref().and_then(Preference::parse);
    let approve_regeneration = inputs
        .approve_regeneration
        .iter()
        .map(|name| {
            norn_wire::VaultName::new(name)
                .map_err(|error| usage(literal(&format!("--approve-regeneration {name}: {error}"))))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let dirs = super::dispatch::Client::dirs(context)?;
    let destination = running_path().map_err(|why| {
        super::install::refuse(
            status,
            25,
            "self-update/unmanaged",
            &format!("This copy cannot be identified, and nothing was changed: {why}."),
            None::<()>,
        )
    })?;
    let program = shell_word(&destination.to_string_lossy());
    let core = Core {
        command: "self-update",
        status,
        again: format!("run {program} self-update again"),
        confirm: (format!("run {program} self-update"), String::new()),
    };
    let state = |error: norn_config::ConfigError| core.state(&dirs, &error);

    // Changes are serialized with every installer run from here on.
    let lock = if inputs.check {
        None
    } else {
        Some(InstallLock::take(&dirs).map_err(state)?)
    };
    let recovered = if inputs.check {
        None
    } else {
        super::install::recover(&dirs, &destination, &core)?
    };
    let owned = ownership(&dirs, &destination, build).map_err(state)?;
    let stored = installations::read(&dirs)
        .map_err(state)?
        .get(&destination)
        .and_then(|entry| entry.preference);
    let running_version = version_of_build(build.identity);
    let (installed, installed_class, installed_build) = match &owned {
        Ok(receipt) => (
            Version::parse(&receipt.release).ok(),
            if receipt.class == "nightly" {
                Class::Nightly
            } else {
                Class::Stable
            },
            receipt.build.clone(),
        ),
        Err(_) => (
            running_version.clone(),
            if running_version.as_ref().is_some_and(Version::is_nightly) {
                Class::Nightly
            } else {
                Class::Stable
            },
            build.identity.to_owned(),
        ),
    };
    let copy = Copy {
        destination: destination.to_string_lossy().into_owned(),
        managed: owned.is_ok(),
        unmanaged: owned.as_ref().err().cloned(),
        release: installed
            .as_ref()
            .map_or_else(|| build.version.to_owned(), ToString::to_string),
        class: class_word(installed_class),
        build: installed_build.clone(),
    };
    let directory = destination.parent().unwrap_or(Path::new("/")).to_path_buf();
    let manage_advice = |why: &str| {
        format!(
            "This copy is not managed, so it cannot replace itself: {why}. Install a verified \
             release over it with the one-time installer and --replace-unmanaged --bin-dir {}, \
             or install a managed copy into another directory.",
            shell_word(&directory.to_string_lossy())
        )
    };
    if !inputs.check
        && let Err(why) = &owned
    {
        return Err(core.refuse(25, "unmanaged", &manage_advice(why), None::<()>));
    }

    // The preference: recorded at once for a managed copy, before the
    // release search, the check or the replacement can refuse.
    let follows = requested.or(stored).unwrap_or_default();
    let mut recorded_now = false;
    if !inputs.check && requested.is_some() && requested != stored {
        installations::mutate(&dirs, |all| {
            let mut entry = all.get(&destination).cloned().unwrap_or_default();
            entry.preference = Some(follows);
            all.set(&destination, entry);
            Ok(())
        })
        .map_err(state)?;
        recorded_now = true;
    }
    let preference = PreferenceReport {
        follows: follows.as_str(),
        recorded: recorded_now,
    };
    // What a refusal from here on names as changed.
    let changed = Changed {
        recovered: recovered.is_some(),
        recorded: recorded_now.then_some(follows),
    };

    // The target the archive is for: the copy's, or this build's own.
    let target = match &owned {
        Ok(receipt) => Target::from_triple(&receipt.target),
        Err(_) => Target::from_triple(build.target),
    };
    let report = |outcome, available, search, advice| Updated {
        outcome,
        copy: copy.clone(),
        preference: preference.clone(),
        available,
        search,
        replaced: None,
        sha256: None,
        recovered: recovered.clone(),
        transition: None,
        host: None,
        advice,
    };
    let (Some(target), Some(installed)) = (target, installed.clone()) else {
        let advice = match &owned {
            Err(why) => manage_advice(why),
            Ok(_) => "This build's version or target is not a released one, so no release \
                      replaces it."
                .to_owned(),
        };
        return Ok(report(
            UpdateOutcome::Checked,
            None,
            Search::default(),
            Some(advice),
        ));
    };

    // The newest release the preference takes, its manifest authenticated.
    let policy = trust_policy().map_err(|refusal| {
        core.refuse(
            10,
            "untrusted",
            &format!(
                "No release can be authenticated{}: {refusal}",
                unchanged(changed)
            ),
            None::<()>,
        )
    })?;
    let source = Source::configured().map_err(|why| unreachable(&core, &why, changed))?;
    let (found, search) = release::newest(&policy, &source, target, |class| takes(follows, class))
        .map_err(|why| unreachable(&core, &why, changed))?;
    let Some(found) = found else {
        if search.ignored.is_empty() || inputs.check {
            let advice = (!search.ignored.is_empty())
                .then(|| "No listed release authenticated; see the ignored releases.".to_owned());
            let outcome = if inputs.check {
                UpdateOutcome::Checked
            } else {
                UpdateOutcome::Unchanged
            };
            return Ok(report(outcome, None, search, advice));
        }
        return Err(core.refuse(
            10,
            "untrusted",
            &format!(
                "No release the preference takes authenticated{}. If no release can ever be \
                 verified, reinstall from the independently trusted one-time installer.",
                unchanged(changed)
            ),
            Some(&search),
        ));
    };
    let kind = offer(&found, &installed, installed_class, follows);
    let available = kind.map(|offer| Available {
        offer,
        release: found.version().to_string(),
        class: class_word(found.class()),
        build: found.manifest.build.clone(),
    });
    if kind == Some(Offer::Current) && found.manifest.build != installed_build {
        return Err(core.refuse(
            22,
            "digest-conflict",
            &format!(
                "The origin's release {} names build {}, and this copy's receipt names build \
                 {}{}; one release never has two builds, so inspect the release before \
                 replacing the copy.",
                found.version(),
                found.manifest.build,
                installed_build,
                unchanged(changed)
            ),
            None::<()>,
        ));
    }
    if inputs.check {
        let advice = match (&owned, kind) {
            (Err(why), Some(Offer::Update | Offer::StableReturn)) => Some(manage_advice(why)),
            // A return found only under a requested preference other than
            // the stored one is offered only where the command records it.
            (Ok(_), Some(Offer::StableReturn)) => Some(format!(
                "Returning to the latest stable release {} is a downgrade; run {program} \
                 self-update{} to review it.",
                found.version(),
                if requested.is_some() && requested != stored {
                    format!(" --channel {}", follows.as_str())
                } else {
                    String::new()
                }
            )),
            _ => None,
        };
        return Ok(report(UpdateOutcome::Checked, available, search, advice));
    }
    if !matches!(kind, Some(Offer::Update | Offer::StableReturn)) {
        return Ok(report(UpdateOutcome::Unchanged, available, search, None));
    }

    // The archive, then the installer's own replacement of this copy.
    let archive = found
        .archive(&source, target)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::FileTooLarge => core.refuse(
                10,
                "untrusted",
                &format!(
                    "The archive exceeds its size limit{}: {error}",
                    unchanged(changed)
                ),
                None::<()>,
            ),
            _ => unreachable(&core, &error.to_string(), changed),
        })?;
    let files = ReleaseFiles {
        manifest: &found.manifest_bytes,
        signature: &found.signature,
        archive: &archive,
        version: found.version().clone(),
        class: found.class(),
        target,
    };
    let mut ask_origin = || latest_stable(&policy, target);
    let consent = Consent {
        replace_unmanaged: false,
        install_fresh: false,
        confirm_downgrade: inputs.confirm_downgrade.as_deref(),
        allow_offline: inputs.allow_offline,
        approve_regeneration: &approve_regeneration,
        latest: (found.class() == Class::Stable)
            .then_some(&mut ask_origin as &mut (dyn FnMut() -> Latest + Send)),
    };
    let placed = put_in_place(&core, &dirs, globals, &directory, &files, consent).await?;
    drop(lock);
    let replaced_any = placed.outcome == Outcome::Installed;
    let host = if replaced_any {
        take_over(&dirs, globals, &destination, &placed.receipt.build).await
    } else {
        None
    };
    let advice = host.as_ref().and_then(|change| match change {
        HostChange::Pending { advice, .. } => Some(advice.clone()),
        HostChange::TakenOver { .. } => None,
    });
    Ok(Updated {
        outcome: if replaced_any {
            UpdateOutcome::Updated
        } else {
            UpdateOutcome::Unchanged
        },
        copy,
        preference,
        available,
        search,
        replaced: placed.replaced,
        sha256: Some(placed.receipt.sha256),
        recovered: recovered.or(placed.recovered),
        transition: placed.transition,
        host,
        advice,
    })
}

/// What this run changed before a refusal: an interrupted installation it
/// resolved, and the preference it recorded.
#[derive(Clone, Copy)]
struct Changed {
    recovered: bool,
    recorded: Option<Preference>,
}

/// What a refusal left unchanged: everything, or everything but what this run
/// `changed` before it refused.
fn unchanged(changed: Changed) -> String {
    let mut clauses = Vec::new();
    if changed.recovered {
        clauses.push("an interrupted installation was resolved".to_owned());
    }
    if let Some(preference) = changed.recorded {
        clauses.push(format!(
            "the update preference is now {}",
            preference.as_str()
        ));
    }
    if clauses.is_empty() {
        ", and nothing was changed".to_owned()
    } else {
        format!("; {}, and nothing else was changed", clauses.join(", "))
    }
}

/// The refusal for an origin that could not be asked, naming what this run
/// `changed` before it asked.
fn unreachable(core: &Core<'_>, why: &str, changed: Changed) -> Error {
    let changed = unchanged(changed);
    core.refuse(
        1,
        "origin-unreachable",
        &format!("The release origin cannot be reached{changed}: {why}"),
        None::<()>,
    )
}

/// After the replacement: take over an on-demand host of another build, or
/// say that an explicit one keeps serving it until it is restarted.
async fn take_over(
    dirs: &ConfigDirs,
    globals: &Globals,
    destination: &Path,
    installed: &str,
) -> Option<HostChange> {
    let port = globals.port.and_then(NonZeroU16::new);
    let (running, launch) = running_host(dirs, globals.config.as_deref(), port).await?;
    if running == installed {
        return None;
    }
    let pending = |advice: String| HostChange::Pending {
        build: running.clone(),
        launch,
        advice,
    };
    if launch == HelloLaunch::Explicit {
        return Some(pending(format!(
            "A host of build {running} was started explicitly and keeps serving this channel \
             until it is restarted; the change to {installed} is pending its activation. \
             Restart it: norn service restart for the user service, or stop the foreground \
             norn serve and start it again."
        )));
    }
    let Ok((endpoint, _)) = resolve_endpoint(dirs, globals.config.as_deref(), port) else {
        return Some(pending(format!(
            "A host of build {running} started on demand still serves this channel; the \
             change to {installed} is pending its activation, which the next command makes."
        )));
    };
    // The new build's identity, held for the dial as every client holds
    // its own.
    let identity: &'static str = Box::leak(installed.to_owned().into_boxed_str());
    let service = Service::new(
        endpoint.address(),
        dirs.clone(),
        norn_config::Channel::COMPILED.into(),
        identity,
        globals.reach(),
        Arc::new(PathLauncher(destination.to_path_buf())),
        Pace::CHANNEL,
        Budget::new(Instant::now(), globals.timeout),
        Arc::new(Mutex::default()),
    );
    match Connection::open(service).await {
        Ok(connection) => Some(HostChange::TakenOver {
            previous: running,
            serving: connection.facts().build().to_owned(),
        }),
        // A connect-only dial (`--port`, `--config`) cannot launch, and a
        // drain may have ended the old host before the dial failed, so the
        // advice claims neither that it still serves nor a stop command: no
        // command stops an on-demand host, and the next launching command
        // replaces it.
        Err(_) => Some(pending(format!(
            "The host of build {running} that started on demand was not replaced; the \
             change to {installed} is pending its activation. The next norn command run \
             without --port or --config replaces that host with the new build, or starts \
             the new build if the old host has exited."
        ))),
    }
}

fn outcome_words(outcome: UpdateOutcome) -> &'static str {
    match outcome {
        UpdateOutcome::Checked => "Checked",
        UpdateOutcome::Unchanged => "Up to date:",
        UpdateOutcome::Updated => "Updated",
    }
}

fn offer_words(offer: Offer) -> &'static str {
    match offer {
        Offer::Update => "update",
        Offer::StableReturn => "return to the latest stable release",
        Offer::Current => "installed now",
    }
}

/// The report as text.
fn updated_text(updated: &Updated, ctx: &ViewContext) -> Result<String, Error> {
    // The release installed now: after an update, the one it installed. The
    // JSON's `copy` stays the copy the update started from.
    let copy = &updated.copy;
    let (release, class, build) = updated
        .available
        .as_ref()
        .filter(|_| updated.outcome == UpdateOutcome::Updated)
        .map_or((&copy.release, copy.class, &copy.build), |available| {
            (&available.release, available.class, &available.build)
        });
    let mut entries = vec![
        ("Destination", literal(&copy.destination)),
        ("Installed", format!("{} ({class})", literal(release))),
        ("Build", literal(build)),
        (
            "Preference",
            if updated.preference.recorded {
                format!("{} (recorded now)", updated.preference.follows)
            } else {
                updated.preference.follows.to_owned()
            },
        ),
    ];
    if let Some(available) = &updated.available {
        entries.push((
            "Available",
            format!(
                "{} ({}, {})",
                literal(&available.release),
                available.class,
                offer_words(available.offer)
            ),
        ));
        entries.push(("Available build", literal(&available.build)));
    }
    if let Some(sha256) = &updated.sha256 {
        entries.push(("SHA-256", literal(sha256)));
    }
    if let Some(replaced) = &updated.replaced {
        entries.push((
            "Replaced",
            format!(
                "{} ({})\nbuild {}\nSHA-256 {}",
                replaced.words(),
                copy.class,
                literal(&copy.build),
                literal(&replaced.sha256)
            ),
        ));
    }
    if let Some(why) = &copy.unmanaged {
        entries.push(("Unmanaged", literal(why)));
    }
    let mut text = format!(
        "{} norn {}\n\n",
        outcome_words(updated.outcome),
        literal(release)
    );
    text.push_str(&super::check::block(&entries, ctx)?);
    let ignored = updated.search.ignored.iter().map(|ignored| {
        format!(
            "Ignored {}: {}",
            literal(&ignored.tag),
            literal(&ignored.reason)
        )
    });
    let mut lines: Vec<String> = ignored.collect();
    if let Some(recovered) = &updated.recovered {
        lines.push(literal(recovered));
    }
    if let Some(HostChange::TakenOver { previous, serving }) = &updated.host {
        lines.push(format!(
            "The host of build {} drained, and build {} now serves this channel.",
            literal(previous),
            literal(serving)
        ));
    }
    if let Some(advice) = &updated.advice {
        lines.push(literal(advice));
    }
    let transition = updated.transition.as_ref();
    text.push_str(&super::prepare::after_block(transition, &lines, ctx)?);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stable preference takes stable releases only; a nightly one takes
    /// both, so a nightly copy can take a newer stable release.
    #[test]
    fn a_preference_takes_its_classes() {
        assert!(takes(Preference::Stable, Class::Stable));
        assert!(!takes(Preference::Stable, Class::Nightly));
        assert!(takes(Preference::Nightly, Class::Nightly));
        assert!(takes(Preference::Nightly, Class::Stable));
    }
}
