//! `norn install`: put a verified release's executable at a destination,
//! with a receipt, after the release's own build has judged the installation
//! it inherits.
//!
//! **Who runs this.** The one-time installer (`scripts/release/install.sh`)
//! downloads a release, verifies it with the independently pinned bootstrap
//! verifier, extracts only this executable into a private directory and runs
//! it as `norn install`. The command can also be run by hand from an unpacked
//! release, which is how a manually unpacked copy is enrolled.
//!
//! **The order, and why.** Nothing from the archive is believed before
//! `norn-trust` authenticates the manifest, its signature and the archive
//! bytes under this binary's compiled-in roots. The executable installed is
//! the one in those authenticated bytes, extracted by the system `tar` from
//! memory into a staged file beside the destination; it is never this
//! process's own file. Then, under the channel's installation lock:
//!
//! 1. an interrupted earlier replacement is resolved by the digest at the
//!    destination, and a third file is refused;
//! 2. the destination is judged: absent, a managed copy matching its receipt,
//!    the same bytes unmanaged (enrolled without replacement, once step 4's
//!    downgrade judgment allows its version), or another unmanaged file,
//!    which needs `--replace-unmanaged`;
//! 3. the staged release judges the shared state: the staged executable
//!    itself runs `serve --check --format json`, and a blocked verdict, a
//!    report it cannot give, or a build other than the one its manifest names
//!    refuses;
//! 4. the requested version is compared with the destination's receipt and
//!    with the builds the check reports as having last opened each vault, so
//!    neither a fresh pin, an enrolment nor another path bypasses a
//!    downgrade: an older version is refused unless it is the latest stable,
//!    confirmed with `--confirm-downgrade VERSION`;
//! 5. the staged executable runs the host-owned preparation, `serve --prepare
//!    --report -` over the report it gave, which records the transition, with
//!    `--allow-offline` for offline roots on a downgrade and
//!    `--approve-regeneration NAME` per vault, and no other approval;
//! 6. the replacement is recorded, the staged file renamed into place and
//!    the receipt written.
//!
//! It never reads or writes the registry or the transition ledger, never
//! edits a shell file, creates no service and starts no host. It appends to
//! `GITHUB_PATH` only with `--github-actions`.
//!
//! **Which build judges.** The release about to be installed, never the
//! process running this command: the installation it inherits is evaluated
//! with its own readers, and the transition is prepared for its build. So a
//! `norn install` started from whichever `norn` `PATH` finds checks the same
//! way as the release's own executable, and the receipt's build, the check's
//! target and the ledger's target name one build. The staged executable runs
//! only after the release authenticated, from the staged file that is not yet
//! at the destination, with this process's environment and its `--config`
//! and `--port`.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_config::ConfigDirs;
use norn_config::installations::{
    self, ActivateError, Copy, InstallLock, Receipt, Replacing, Standing,
};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal, record};
use norn_trust::{Class, Expectation, Target, TrustPolicy, Version};
use norn_wire::{
    CheckVerdict, CompatibilityReport, ErrorDetail, ErrorEnvelope, HelloLaunch, PlannedWork,
    TransitionReceipt,
};
use serde::{Deserialize, Serialize};

use super::dispatch::shell_word;
use super::prepare::PrepareOutcome;
use super::{Globals, NativePath, resolve_endpoint, usage};

/// Why `install` declares no `--vault`: the hint under Loom's refusal of it.
pub(super) const NO_VAULT: &str = "An installation serves every vault.";

/// The archive entries a release may hold: the executable, the license, the
/// manual page and the completion scripts. Anything else refuses the archive.
/// `scripts/release/install.sh` holds the same list.
const ARCHIVE_ENTRIES: [&str; 7] = [
    "norn",
    "LICENSE",
    "norn.1",
    "completions/",
    "completions/norn.bash",
    "completions/_norn",
    "completions/norn.fish",
];

/// The variable a GitHub Actions step appends a `PATH` directory to.
const GITHUB_PATH: &str = "GITHUB_PATH";

const HELP: &str = "Run by the one-time installer with the release files it downloaded and \
    verified, or by hand from an unpacked release. The release is authenticated against the \
    trust roots compiled into this binary before anything is written. The executable from the \
    archive is installed as norn in --bin-dir, ~/.local/bin by default, with a receipt in the \
    channel's config directory; a copy already there without a matching receipt is replaced \
    only with --replace-unmanaged, and the same bytes are enrolled without replacement. Before \
    the replacement the release's own executable, staged beside the destination, checks the \
    installation it inherits with serve --check and records the change with serve --prepare, \
    whichever norn runs this command. An older version than the installed copy \
    or than the build that last opened a vault is refused, except the latest stable release \
    confirmed with --confirm-downgrade VERSION; --allow-offline marks unavailable roots, and \
    --approve-regeneration NAME, once per vault, approves an embeddings discard. No other flag \
    approves either. Shell files are never edited: when the directory is not on PATH, the \
    command prints the line to add. --github-actions appends the directory to GITHUB_PATH for \
    the steps after this one. No service is created and no host is started; a running host \
    keeps serving its build until it is restarted. Exits 0 when installed, 9 when the check \
    blocks or cannot run, 10 when the release is not authenticated, its archive cannot be read \
    or its executable is not the build its manifest names, 22 when a confirmation or approval \
    is missing, 25 when the destination needs attention, 1 when the preparation can neither \
    take the channel lock nor reach a running host, and 7 when an outcome is unknown: the \
    replacement may not have been recorded (run it again with the same release), or the \
    preparation's outcome is unknown and nothing was replaced (check vault status first).";

#[derive(Inputs)]
pub(crate) struct InstallOptions {
    /// The release manifest the installer downloaded.
    #[option(validate = NativePath::FromProcess)]
    manifest: Option<PathBuf>,
    /// The manifest's SSH signature.
    #[option(validate = NativePath::FromProcess)]
    signature: Option<PathBuf>,
    /// This platform's release archive.
    #[option(validate = NativePath::FromProcess)]
    archive: Option<PathBuf>,
    /// The release version selected; a -nightly. version is a nightly.
    #[option]
    release: Option<String>,
    /// The archive's target triple, by default this binary's own.
    #[option]
    target: Option<String>,
    /// The version is the release origin's latest stable release.
    #[option]
    latest: bool,
    /// The directory to install norn into (default ~/.local/bin).
    #[option(name = "bin-dir", validate = NativePath::FromProcess)]
    bin_dir: Option<PathBuf>,
    /// Replace a norn at the destination that has no matching receipt.
    #[option(name = "replace-unmanaged")]
    replace_unmanaged: bool,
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
    /// Append the directory to GITHUB_PATH for later workflow steps.
    #[option(name = "github-actions")]
    github_actions: bool,
}

/// What an installation did.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// The executable was put at the destination.
    Installed,
    /// The same bytes stood there unmanaged; a receipt now manages them.
    Enrolled,
    /// The managed copy already was this release.
    Unchanged,
}

/// What stood at the destination before, where something did.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Replaced {
    /// Whether a receipt managed it.
    managed: bool,
    /// Its release, where its receipt named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    release: Option<String>,
    sha256: String,
}

/// How a shell finds the installed executable.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct PathAdvice {
    on_path: bool,
    /// The executable `PATH` runs first, when it is not the destination.
    #[serde(skip_serializing_if = "Option::is_none")]
    shadowed_by: Option<String>,
    /// The line to add to a shell's startup file, when the directory is not
    /// on `PATH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    guidance: Option<String>,
}

/// A host still serving the channel, which keeps its build until restarted.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct RunningHost {
    build: String,
    launch: HelloLaunch,
    advice: String,
}

/// `norn install`'s report.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Installed {
    outcome: Outcome,
    destination: String,
    release: String,
    build: String,
    class: &'static str,
    target: &'static str,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    replaced: Option<Replaced>,
    /// How an interrupted earlier replacement was resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    recovered: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transition: Option<TransitionReceipt>,
    path: PathAdvice,
    #[serde(skip_serializing_if = "Option::is_none")]
    github_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<RunningHost>,
}

/// A refusal of the installation, in one machine shape.
#[derive(Serialize)]
struct Refusal<'a, D: Serialize> {
    error: RefusalBody<'a, D>,
}

#[derive(Serialize)]
struct RefusalBody<'a, D: Serialize> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<D>,
}

/// End the command with `code`, its exit `exit` and `message`, carrying
/// `detail` in the machine form. Nothing past the refusal ran.
fn refuse<D: Serialize>(
    status: &OnceLock<u8>,
    exit: u8,
    code: &str,
    message: &str,
    detail: Option<D>,
) -> Error {
    let _ = status.set(exit);
    norn_console::refusal(
        message,
        Refusal {
            error: RefusalBody {
                code,
                message,
                detail,
            },
        },
        None::<&()>,
    )
}

/// The trust policy this binary verifies releases under: the compiled-in
/// production roots.
///
/// A build with the `test-roots` feature, which only test builds turn on and
/// the release driver refuses, reads disposable roots from
/// `NORN_TEST_TRUST_ROOTS` instead: one `<class> <fingerprint> <key>` line
/// per root.
fn trust_policy() -> Result<TrustPolicy, norn_trust::Refusal> {
    #[cfg(feature = "test-roots")]
    if let Some(text) = std::env::var_os("NORN_TEST_TRUST_ROOTS") {
        let text = text.to_string_lossy().into_owned();
        let mut stable = Vec::new();
        let mut nightly = Vec::new();
        for line in text.lines() {
            let mut words = line.splitn(3, ' ');
            let (Some(class), Some(fingerprint), Some(key)) =
                (words.next(), words.next(), words.next())
            else {
                continue;
            };
            let pin = norn_trust::Pin { key, fingerprint };
            match class {
                "stable" => stable.push(pin),
                "nightly" => nightly.push(pin),
                _ => {}
            }
        }
        return TrustPolicy::for_tests(&stable, &nightly, &[]);
    }
    TrustPolicy::production()
}

/// The version a build identity names: `0.52.0+0123abcd` is `0.52.0`.
fn version_of_build(build: &str) -> Option<Version> {
    Version::parse(build.split('+').next()?).ok()
}

/// The newest version the destination or the shared state has run, and
/// where it was recorded.
fn newest_known(
    destination: Option<&Receipt>,
    report: &CompatibilityReport,
) -> Option<(Version, String)> {
    let mut newest: Option<(Version, String)> = None;
    let mut consider = |version: Option<Version>, source: String| {
        if let Some(version) = version
            && newest.as_ref().is_none_or(|(known, _)| version > *known)
        {
            newest = Some((version, source));
        }
    };
    if let Some(receipt) = destination {
        consider(
            Version::parse(&receipt.release).ok(),
            "the installed copy".to_owned(),
        );
    }
    for registration in &report.registrations {
        if let Some(build) = &registration.activated {
            consider(
                version_of_build(build),
                format!("vault `{}`, last opened by {build}", registration.name),
            );
        }
    }
    newest
}

/// Whether a version change from `newest` to `target` may proceed: `None`
/// when it may, or the refusal's code and message.
fn downgrade_refusal(
    target: &Version,
    class: Class,
    latest: bool,
    confirmed: Option<&str>,
    newest: &(Version, String),
    report: &CompatibilityReport,
    bin_dir: &Path,
) -> Option<(&'static str, String)> {
    let (known, source) = newest;
    if target >= known {
        return None;
    }
    if class != Class::Stable || !latest {
        return Some((
            "install/downgrade-refused",
            format!(
                "{target} is older than {known} ({source}). Only a return to the latest stable \
                 release can go back; install the latest stable without a version pin, or keep \
                 {known}."
            ),
        ));
    }
    match confirmed {
        Some(version) if version == target.as_str() => None,
        Some(version) => Some((
            "install/downgrade-unconfirmed",
            format!(
                "--confirm-downgrade names {version}, and the selected release is {target}; \
                 review the change again"
            ),
        )),
        None => {
            let affected: Vec<String> = report
                .registrations
                .iter()
                .map(|registration| {
                    let work = registration
                        .work
                        .iter()
                        .map(work_words)
                        .collect::<Vec<_>>()
                        .join(", ");
                    if work.is_empty() {
                        format!("`{}`", registration.name)
                    } else {
                        format!("`{}` ({work})", registration.name)
                    }
                })
                .collect();
            let affected = if affected.is_empty() {
                "No vaults are registered.".to_owned()
            } else {
                format!("Affected vaults: {}.", affected.join("; "))
            };
            Some((
                "install/downgrade-unconfirmed",
                format!(
                    "Returning to the latest stable release {target} from {known} ({source}) is \
                     a downgrade. {affected} Restart a running host or service afterwards. To \
                     confirm this downgrade, run the installer again with --confirm-downgrade \
                     {target} --bin-dir {}.",
                    shell_word(&bin_dir.to_string_lossy())
                ),
            ))
        }
    }
}

fn work_words(work: &PlannedWork) -> String {
    match work {
        PlannedWork::BuildIndex => "index built".to_owned(),
        PlannedWork::RebuildIndex { .. } => "index rebuilt".to_owned(),
        PlannedWork::ComputeEmbeddings => "embeddings computed".to_owned(),
        PlannedWork::DiscardEmbeddings { .. } => "embeddings discarded and recomputed".to_owned(),
    }
}

/// The line that puts `directory` on `PATH` for a POSIX shell, quoted so a
/// space or a quote in it survives.
fn path_guidance(directory: &Path) -> String {
    format!(
        "export PATH={}:\"$PATH\"",
        shell_word(&directory.to_string_lossy())
    )
}

/// The default destination directory: `~/.local/bin`.
fn default_bin_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    home.is_absolute().then(|| home.join(".local").join("bin"))
}

/// What a finished child process left: its exit code, where it exited
/// rather than being stopped by a signal, and what it wrote.
struct Ran {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Run `program` with `args`, feeding `input` on stdin, and collect its exit
/// and both streams. Fails only when the process cannot be started or waited
/// for.
fn run<A: AsRef<OsStr>>(
    program: impl AsRef<OsStr>,
    args: impl IntoIterator<Item = A>,
    input: &[u8],
) -> std::io::Result<Ran> {
    let mut child = Process::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let bytes = input.to_vec();
    // A child that stops reading early ends the feed; its exit says why.
    let feeder = std::thread::spawn(move || {
        let _ = stdin.write_all(&bytes);
    });
    let output = child.wait_with_output();
    let _ = feeder.join();
    let output = output?;
    Ok(Ran {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

/// Run the system `tar` over `archive` with `args`, feeding the bytes on
/// stdin, and return its stdout.
fn tar(archive: &[u8], args: &[&str]) -> Result<Vec<u8>, String> {
    let ran = run("tar", args, archive).map_err(|error| format!("cannot run tar: {error}"))?;
    if ran.code == Some(0) {
        Ok(ran.stdout)
    } else {
        Err(format!(
            "tar failed: {}",
            String::from_utf8_lossy(&ran.stderr).trim()
        ))
    }
}

/// Check the archive's entries against [`ARCHIVE_ENTRIES`]: regular files
/// and the completions directory only, each once, with the executable
/// present. Links, other names, traversal and duplicates refuse.
fn checked_entries(archive: &[u8]) -> Result<(), String> {
    let listing = tar(archive, &["-tvJf", "-"])?;
    let listing = String::from_utf8_lossy(&listing);
    let mut seen = Vec::new();
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let name = line.split_whitespace().last().unwrap_or_default();
        let kind = line.chars().next().unwrap_or('?');
        let expected = if name.ends_with('/') { 'd' } else { '-' };
        if !ARCHIVE_ENTRIES.contains(&name) || kind != expected {
            return Err(format!("the archive holds an entry it may not: {line}"));
        }
        if seen.contains(&name) {
            return Err(format!("the archive holds {name} twice"));
        }
        seen.push(name);
    }
    if !seen.contains(&"norn") {
        return Err("the archive holds no norn executable".to_owned());
    }
    Ok(())
}

/// The verified running host of this channel, if one answers: its build and
/// how it was started. Never launches one, and gives up quickly.
async fn running_host(
    dirs: &ConfigDirs,
    config: Option<&Path>,
    port: Option<NonZeroU16>,
) -> Option<(String, HelloLaunch)> {
    let (endpoint, _) = resolve_endpoint(dirs, config, port).ok()?;
    let tokens = norn_config::machine::tokens::read(dirs).ok()?;
    let channel = norn_config::Channel::COMPILED.into();
    let verified = tokio::time::timeout(
        Duration::from_secs(5),
        super::hello::dial(endpoint.address(), channel, &tokens),
    )
    .await
    .ok()?
    .ok()?;
    let facts = verified.answer().facts();
    Some((facts.build().to_owned(), facts.launch()))
}

pub(super) fn command(
    build: super::Build,
    status: Arc<OnceLock<u8>>,
) -> Command<InstallOptions, ValueResult<Installed>> {
    Command::new("install")
        .description("Install a verified release of norn with a receipt.")
        .extend([
            HELP_COMMAND.value(HelpCommandFacts::new().details(HELP).examples([
                CommandExample::new(
                    "install --manifest norn-release-manifest --signature norn-release-manifest.sig --archive norn-x86_64-unknown-linux-musl.tar.xz --release 0.51.0",
                ),
                CommandExample::new(
                    "install --manifest norn-release-manifest --signature norn-release-manifest.sig --archive norn-x86_64-unknown-linux-musl.tar.xz --release 0.51.0 --bin-dir ~/bin --github-actions",
                ),
            ])),
        ])
        .inputs::<InstallOptions>()
        .result(norn_console::report_views(installed_text, Installed::clone))
        .action(move |context: Context<InstallOptions, ValueResult<Installed>>| {
            let status = Arc::clone(&status);
            async move {
                let globals = context.globals::<Globals>()?;
                let installed = install(&context, &globals, build, &status).await?;
                context.out.results(installed).await
            }
        })
}

/// The release files the options name, read whole once: the archive bytes
/// authenticated are the bytes extracted.
async fn read_release(path: &Path, what: &str) -> Result<Vec<u8>, Error> {
    tokio::fs::read(path).await.map_err(|error| {
        usage(literal(&format!(
            "Cannot read the {what} {}: {error}",
            path.display()
        )))
    })
}

/// What the options select, checked before any file is read.
struct Selection {
    manifest: PathBuf,
    signature: PathBuf,
    archive: PathBuf,
    version: Version,
    class: Class,
    target: Target,
    bin_dir: PathBuf,
    approve_regeneration: Vec<norn_wire::VaultName>,
    github_path: Option<PathBuf>,
}

fn selection(inputs: &InstallOptions, build: super::Build) -> Result<Selection, Error> {
    let required = |value: &Option<PathBuf>, flag: &str| {
        value
            .clone()
            .ok_or_else(|| usage(format!("install needs --{flag} FILE.")))
    };
    let version_text = inputs
        .release
        .clone()
        .ok_or_else(|| usage("install needs --release VERSION, the release selected."))?;
    let version = Version::parse(&version_text)
        .map_err(|error| usage(literal(&format!("--release {version_text}: {error}"))))?;
    let class = if version.is_nightly() {
        Class::Nightly
    } else if version.is_prerelease() {
        return Err(usage(literal(&format!(
            "--release {version}: a release is stable or a -nightly. prerelease."
        ))));
    } else {
        Class::Stable
    };
    let triple = inputs.target.as_deref().unwrap_or(build.target);
    let target = Target::from_triple(triple).ok_or_else(|| {
        usage(literal(&format!(
            "{triple} is not a released target; name the archive's with --target."
        )))
    })?;
    let approve_regeneration = inputs
        .approve_regeneration
        .iter()
        .map(|name| {
            norn_wire::VaultName::new(name)
                .map_err(|error| usage(literal(&format!("--approve-regeneration {name}: {error}"))))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bin_dir = match &inputs.bin_dir {
        Some(directory) => directory.clone(),
        None => default_bin_dir().ok_or_else(|| {
            usage("HOME is not an absolute path; name the directory with --bin-dir.")
        })?,
    };
    let github_path = if inputs.github_actions {
        let file = std::env::var_os(GITHUB_PATH).filter(|value| !value.is_empty());
        Some(PathBuf::from(file.ok_or_else(|| {
            usage(
                "--github-actions appends to the file GITHUB_PATH names, and GITHUB_PATH is not \
                 set; run it in a GitHub Actions step, or leave the flag off.",
            )
        })?))
    } else {
        None
    };
    Ok(Selection {
        manifest: required(&inputs.manifest, "manifest")?,
        signature: required(&inputs.signature, "signature")?,
        archive: required(&inputs.archive, "archive")?,
        version,
        class,
        target,
        bin_dir,
        approve_regeneration,
        github_path,
    })
}

/// How the destination stood when it was judged.
struct Judged {
    standing: Standing,
    /// The receipt that manages the copy there, where one does.
    managed: Option<Receipt>,
    /// The digest of the file there, where one stands.
    current: Option<String>,
    /// Whether a receipt names the path at all, matching or not.
    recorded: bool,
}

#[allow(clippy::too_many_lines)] // One ordered procedure; its steps are the module documentation's.
async fn install(
    context: &Context<InstallOptions, ValueResult<Installed>>,
    globals: &Globals,
    build: super::Build,
    status: &OnceLock<u8>,
) -> Result<Installed, Error> {
    let inputs = &context.inputs;
    let chosen = selection(inputs, build)?;
    let dirs = super::dispatch::Client::dirs(context)?;
    let port = globals.port.and_then(NonZeroU16::new);

    // Authenticate before anything from the release is written or run.
    let manifest = read_release(&chosen.manifest, "manifest").await?;
    let signature = read_release(&chosen.signature, "signature").await?;
    let archive = read_release(&chosen.archive, "archive").await?;
    let untrusted = |message: String| {
        refuse(
            status,
            10,
            "install/untrusted",
            &format!("The release was not authenticated, and nothing was installed: {message}"),
            None::<()>,
        )
    };
    let policy = trust_policy().map_err(|refusal| untrusted(refusal.to_string()))?;
    let expectation = Expectation {
        class: chosen.class,
        version: chosen.version.clone(),
        target: chosen.target,
        minimum: None,
    };
    let verified =
        norn_trust::authenticate(&policy, &expectation, &manifest, &signature, &archive[..])
            .map_err(|refusal| untrusted(refusal.to_string()))?;
    checked_entries(&archive).map_err(untrusted)?;
    let executable = tar(&archive, &["-xJOf", "-", "norn"]).map_err(untrusted)?;
    let staged = installations::stage(&chosen.bin_dir, &executable[..]).map_err(|error| {
        refuse(
            status,
            25,
            "install/unwritable",
            &format!(
                "Cannot write the executable into {}: {error}. Nothing was installed; choose a \
                 directory you can write with --bin-dir.",
                chosen.bin_dir.display()
            ),
            None::<()>,
        )
    })?;
    // The staged file sits in the directory's canonical path: one copy has
    // one receipt key, however the directory was spelled.
    let destination = staged.path().with_file_name("norn");
    let new_receipt = Receipt {
        owner: installations::current_user(),
        target: chosen.target.triple().to_owned(),
        class: chosen.class.as_str().to_owned(),
        release: chosen.version.to_string(),
        build: verified.manifest.build.clone(),
        sha256: staged.sha256().to_owned(),
    };

    // Under the installation lock: resolve, judge, check, prepare, replace.
    let state = |error: norn_config::ConfigError| {
        refuse(
            status,
            25,
            "install/state-unreadable",
            &format!(
                "The installation state cannot be read: {error}. Nothing was installed; repair \
                 or move aside {}.",
                installations::path(&dirs).display()
            ),
            None::<()>,
        )
    };
    let _lock = InstallLock::take(&dirs).map_err(state)?;
    let recovered = recover(&dirs, &destination, status)?;
    let judged =
        judge(&dirs, &destination, status).map_err(|error| error.unwrap_or_else(&state))?;

    // No downgrade without the verified latest-stable return, whether the
    // copy is replaced or enrolled.
    let refuse_downgrade = |report: &CompatibilityReport| match newest_known(
        judged.managed.as_ref(),
        report,
    )
    .and_then(|newest| {
        downgrade_refusal(
            &chosen.version,
            chosen.class,
            inputs.latest,
            inputs.confirm_downgrade.as_deref(),
            &newest,
            report,
            &chosen.bin_dir,
        )
    }) {
        Some((code, message)) => Err(refuse(status, 22, code, &message, None::<()>)),
        None => Ok(()),
    };

    let mut replaced = None;
    let mut transition = None;
    let outcome = if judged.current.as_deref() == Some(staged.sha256()) {
        // The same bytes: enrolled, or already this managed release.
        if judged.managed.is_none() {
            refuse_downgrade(&staged_check(staged.path(), globals, status)?.0)?;
        }
        drop(staged);
        if judged.managed.as_ref() == Some(&new_receipt) {
            Outcome::Unchanged
        } else {
            installations::mutate(&dirs, |all| {
                all.set(
                    &destination,
                    Copy {
                        receipt: Some(new_receipt.clone()),
                        replacing: None,
                    },
                );
                Ok(())
            })
            .map_err(state)?;
            if judged.managed.is_some() {
                Outcome::Unchanged
            } else {
                Outcome::Enrolled
            }
        }
    } else {
        refuse_unmanaged(inputs, &judged, &new_receipt, &destination, status)?;

        // The staged release's own judgment of the shared state.
        let (report, report_json) = staged_check(staged.path(), globals, status)?;
        if report.target.identity != new_receipt.build {
            return Err(refuse(
                status,
                10,
                "install/build-mismatch",
                &format!(
                    "The release's executable reports build {}, and its authenticated manifest \
                     names {}. Nothing was installed: the archive does not hold the build its \
                     manifest names.",
                    report.target.identity, new_receipt.build
                ),
                None::<()>,
            ));
        }
        refuse_unsafe_state(&report, &judged, &destination, status)?;

        refuse_downgrade(&report)?;

        // The staged release's host-owned preparation records the
        // transition first.
        if !report.registrations.is_empty() {
            let outcome = staged_prepare(
                staged.path(),
                globals,
                &report_json,
                inputs.allow_offline,
                &chosen.approve_regeneration,
            );
            transition = Some(super::prepare::finished(outcome, status)?);
        }

        replace(&dirs, staged, &destination, &judged, &new_receipt, status)?;
        replaced = judged.current.clone().map(|sha256| Replaced {
            managed: judged.managed.is_some(),
            release: judged
                .managed
                .as_ref()
                .map(|receipt| receipt.release.clone()),
            sha256,
        });
        Outcome::Installed
    };

    // After the installation: PATH, GitHub Actions, and a host still serving.
    let resolution =
        installations::resolve_on_path(&std::env::var_os("PATH").unwrap_or_default(), &destination);
    let path = PathAdvice {
        on_path: resolution.on_path,
        shadowed_by: resolution
            .first
            .filter(|_| !resolution.first_is_destination)
            .map(|first| first.to_string_lossy().into_owned()),
        guidance: (!resolution.on_path).then(|| path_guidance(&chosen.bin_dir)),
    };
    let github_path = match &chosen.github_path {
        Some(file) => {
            installations::append_github_path(file, &chosen.bin_dir).map_err(|error| {
                refuse(
                    status,
                    25,
                    "install/github-path",
                    &format!(
                        "norn was installed at {}, and appending its directory to GITHUB_PATH \
                         failed: {error}",
                        destination.display()
                    ),
                    None::<()>,
                )
            })?;
            Some(chosen.bin_dir.to_string_lossy().into_owned())
        }
        None => None,
    };
    let host = running_host(&dirs, globals.config.as_deref(), port)
        .await
        .filter(|(running, _)| *running != new_receipt.build)
        .map(|(running, launch)| pending_activation(running, launch, &new_receipt.build));
    Ok(Installed {
        outcome,
        destination: destination.to_string_lossy().into_owned(),
        release: new_receipt.release,
        build: new_receipt.build,
        class: chosen.class.as_str(),
        target: chosen.target.triple(),
        sha256: new_receipt.sha256,
        replaced,
        recovered,
        transition,
        path,
        github_path,
        host,
    })
}

/// The advice for a host that still serves another build after the
/// replacement: it keeps serving it until it is restarted.
fn pending_activation(running: String, launch: HelloLaunch, installed: &str) -> RunningHost {
    let restart = match launch {
        HelloLaunch::Explicit => {
            "stop that host, or restart the service that runs it, and start it again"
        }
        HelloLaunch::Auto => {
            "the next command that finds it replaces it, or stop it now so the next command \
             starts the new build"
        }
    };
    RunningHost {
        advice: format!(
            "A host of build {running} still serves this channel and keeps serving it until it \
             is restarted; the change to {installed} is pending its activation: {restart}."
        ),
        build: running,
        launch,
    }
}

/// What stands at the destination, and whether a receipt manages it. A link
/// or a non-file refuses: a redirected destination is never followed.
fn judge(
    dirs: &ConfigDirs,
    destination: &Path,
    status: &OnceLock<u8>,
) -> Result<Judged, Result<Error, norn_config::ConfigError>> {
    let standing = installations::inspect(destination).map_err(Err)?;
    let recorded = installations::read(dirs)
        .map_err(Err)?
        .get(destination)
        .and_then(|copy| copy.receipt.clone());
    let me = installations::current_user();
    let (managed, current) = match &standing {
        Standing::Link | Standing::Other => {
            return Err(Ok(refuse(
                status,
                25,
                "install/destination-conflict",
                &format!(
                    "{} is a link or not a regular file, and the installer never follows or \
                     replaces one. Nothing was installed; remove it, or choose another directory \
                     with --bin-dir.",
                    destination.display()
                ),
                None::<()>,
            )));
        }
        Standing::Absent => (None, None),
        Standing::File { owner, sha256 } => {
            let managed = recorded
                .as_ref()
                .filter(|receipt| receipt.owner == me && *owner == me && receipt.sha256 == *sha256)
                .cloned();
            (managed, Some(sha256.clone()))
        }
    };
    Ok(Judged {
        standing,
        managed,
        current,
        recorded: recorded.is_some(),
    })
}

/// Refuse a replacement the destination's judgment does not permit: the same
/// release with another digest, or an unmanaged file without consent.
fn refuse_unmanaged(
    inputs: &InstallOptions,
    judged: &Judged,
    new_receipt: &Receipt,
    destination: &Path,
    status: &OnceLock<u8>,
) -> Result<(), Error> {
    if let Some(receipt) = &judged.managed
        && receipt.release == new_receipt.release
        && receipt.target == new_receipt.target
    {
        return Err(refuse(
            status,
            22,
            "install/digest-conflict",
            &format!(
                "The managed copy at {} is release {} with another digest than this \
                 authenticated release. Nothing was installed; the same release never has two \
                 digests, so inspect the copy before replacing it.",
                destination.display(),
                receipt.release
            ),
            None::<()>,
        ));
    }
    if judged.current.is_some() && judged.managed.is_none() && !inputs.replace_unmanaged {
        let why = if judged.recorded {
            "it has changed since its receipt was written"
        } else {
            "no receipt names it"
        };
        return Err(refuse(
            status,
            22,
            "install/unmanaged",
            &format!(
                "{} is not a copy this installer manages: {why}. Nothing was installed, and it \
                 was not run to identify it. Run the installer again with --replace-unmanaged to \
                 replace it, or choose another directory with --bin-dir to keep it.",
                destination.display()
            ),
            None::<()>,
        ));
    }
    Ok(())
}

/// The global options a staged run inherits: the settings file and port
/// this invocation names, attached so an option-like path stays one value.
fn inherited(globals: &Globals) -> Vec<OsString> {
    let mut args = Vec::new();
    if let Some(config) = &globals.config {
        let mut arg = OsString::from("--config=");
        arg.push(config);
        args.push(arg);
    }
    if let Some(port) = globals.port {
        args.push(format!("--port={port}").into());
    }
    args
}

/// What a failed child said: the message of its machine error line, or its
/// stderr, or its exit.
fn failure_words(ran: &Ran) -> String {
    #[derive(Deserialize)]
    struct Line {
        error: Message,
    }
    #[derive(Deserialize)]
    struct Message {
        message: String,
    }
    if let Ok(line) = serde_json::from_slice::<Line>(&ran.stderr) {
        return line.error.message;
    }
    let text = String::from_utf8_lossy(&ran.stderr).trim().to_owned();
    if !text.is_empty() {
        return text;
    }
    match ran.code {
        Some(code) => format!("it exited {code} and wrote nothing to stderr"),
        None => "a signal stopped it".to_owned(),
    }
}

/// The staged release's installation check, `serve --check --format json`,
/// run as the staged executable: its report and the report's bytes, which
/// the preparation receives unchanged. A check that cannot run, gives no
/// report or exits other than its verdict refuses with exit 9: nothing
/// established that the installation is safe to inherit.
fn staged_check(
    staged: &Path,
    globals: &Globals,
    status: &OnceLock<u8>,
) -> Result<(CompatibilityReport, Vec<u8>), Error> {
    let failed = |why: String| {
        refuse(
            status,
            CheckVerdict::Blocked.exit_status(),
            "install/check-failed",
            &format!(
                "The release's executable could not check the installation it would inherit, \
                 and nothing was installed: {why}"
            ),
            None::<()>,
        )
    };
    let mut args: Vec<OsString> = ["serve", "--check", "--format", "json"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.extend(inherited(globals));
    let ran = run(staged, &args, &[]).map_err(|error| failed(format!("cannot run it: {error}")))?;
    let Ok(report) = serde_json::from_slice::<CompatibilityReport>(&ran.stdout) else {
        return Err(failed(failure_words(&ran)));
    };
    if ran.code != Some(i32::from(report.verdict.exit_status())) {
        return Err(failed(failure_words(&ran)));
    }
    Ok((report, ran.stdout))
}

/// The staged release's preparation, `serve --prepare --report -` over the
/// report its check gave, with the approvals given here and no others, run
/// as the staged executable. Its receipt or its typed refusal is the
/// outcome, so the refusal ends this command with the exit it ends its own
/// with. One that a signal stopped, or that exited 0 without a receipt, may
/// have written its records: an unknown outcome. Anything else is a
/// preparation that was not reached.
fn staged_prepare(
    staged: &Path,
    globals: &Globals,
    report: &[u8],
    allow_offline: bool,
    approve_regeneration: &[norn_wire::VaultName],
) -> PrepareOutcome {
    #[derive(Deserialize)]
    struct Refused {
        error: ErrorEnvelope,
    }
    let mut args: Vec<OsString> = ["serve", "--prepare", "--report", "-", "--format", "json"]
        .into_iter()
        .map(OsString::from)
        .collect();
    if allow_offline {
        args.push("--allow-offline".into());
    }
    for name in approve_regeneration {
        args.push(format!("--approve-regeneration={}", name.as_str()).into());
    }
    args.extend(inherited(globals));
    let ran = match run(staged, &args, report) {
        Ok(ran) => ran,
        Err(error) => {
            return PrepareOutcome::Unreached(format!(
                "the release's executable could not run its preparation: {error}"
            ));
        }
    };
    if ran.code == Some(0)
        && let Ok(receipt) = serde_json::from_slice::<TransitionReceipt>(&ran.stdout)
    {
        return PrepareOutcome::Receipt(receipt);
    }
    if let Ok(refused) = serde_json::from_slice::<Refused>(&ran.stderr) {
        return PrepareOutcome::Refused(refused.error);
    }
    if matches!(ran.code, None | Some(0)) {
        return PrepareOutcome::Refused(ErrorEnvelope::new(
            format!(
                "the release's preparation did not finish ({}), so whether it recorded the \
                 transition is not known, and nothing was replaced; check `norn vault status \
                 --vault NAME` before running the installer again",
                failure_words(&ran)
            ),
            ErrorDetail::outcome_unknown(),
        ));
    }
    PrepareOutcome::Unreached(format!(
        "the release's preparation did not finish: {}",
        failure_words(&ran)
    ))
}

/// Refuse a blocked check, and an unmanaged replacement over state whose
/// build nothing records.
fn refuse_unsafe_state(
    report: &CompatibilityReport,
    judged: &Judged,
    destination: &Path,
    status: &OnceLock<u8>,
) -> Result<(), Error> {
    if report.verdict == CheckVerdict::Blocked {
        return Err(refuse(
            status,
            CheckVerdict::Blocked.exit_status(),
            "install/blocked",
            "This release's installation check blocks, and nothing was installed. Each finding \
             names its path and remedy; run the release's norn serve --check to see them \
             again.",
            Some(report),
        ));
    }
    if judged.current.is_none() || judged.managed.is_some() {
        return Ok(());
    }
    let unknown: Vec<String> = report
        .registrations
        .iter()
        .filter(|registration| {
            registration.activated.is_none()
                && !registration.work.contains(&PlannedWork::BuildIndex)
        })
        .map(|registration| format!("`{}`", registration.name))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(refuse(
        status,
        25,
        "install/identity-unknown",
        &format!(
            "The unmanaged copy at {} is never run to identify it, and no build is recorded for \
             the state of {}. Nothing was installed. Install into another directory with \
             --bin-dir and private XDG_CONFIG_HOME, XDG_DATA_HOME and XDG_STATE_HOME, then \
             migrate the vaults with agent assistance.",
            destination.display(),
            unknown.join(", ")
        ),
        None::<()>,
    ))
}

/// Record the replacement, rename the staged executable into place, and
/// write its receipt.
fn replace(
    dirs: &ConfigDirs,
    staged: installations::Staged,
    destination: &Path,
    judged: &Judged,
    new_receipt: &Receipt,
    status: &OnceLock<u8>,
) -> Result<(), Error> {
    let state = |error: norn_config::ConfigError| {
        refuse(
            status,
            25,
            "install/state-unreadable",
            &format!("The installation state cannot be written: {error}. Nothing was installed."),
            None::<()>,
        )
    };
    installations::mutate(dirs, |all| {
        let mut copy = all.get(destination).cloned().unwrap_or_default();
        copy.receipt = judged.managed.clone();
        copy.replacing = Some(Replacing {
            from_sha256: judged.current.clone(),
            to: new_receipt.clone(),
        });
        all.set(destination, copy);
        Ok(())
    })
    .map_err(state)?;
    if let Err(failed) = installations::activate(staged, destination, &judged.standing) {
        let reason = match failed {
            ActivateError::Unconfirmed(error) => {
                return Err(uncertain(status, destination, &error.to_string()));
            }
            ActivateError::Moved { .. } => {
                "the destination changed while the installer was checking it".to_owned()
            }
            ActivateError::Refused(error) => error.to_string(),
        };
        let _ = installations::mutate(dirs, |all| {
            let mut copy = all.get(destination).cloned().unwrap_or_default();
            copy.replacing = None;
            all.set(destination, copy);
            Ok(())
        });
        return Err(refuse(
            status,
            25,
            "install/not-replaced",
            &format!(
                "{} was not replaced: {reason}. The copy there is unchanged; run the installer \
                 again.",
                destination.display()
            ),
            None::<()>,
        ));
    }
    installations::mutate(dirs, |all| {
        all.set(
            destination,
            Copy {
                receipt: Some(new_receipt.clone()),
                replacing: None,
            },
        );
        Ok(())
    })
    .map_err(|error| uncertain(status, destination, &error.to_string()))?;
    let _ = installations::release_previous(destination);
    Ok(())
}

/// The refusal for a replacement that may have landed without its receipt.
fn uncertain(status: &OnceLock<u8>, destination: &Path, why: &str) -> Error {
    refuse(
        status,
        7,
        "install/outcome-unknown",
        &format!(
            "The new executable may be at {} without its receipt: {why}. Run the installer \
             again with the same release: it compares the digest at the path with the old and \
             new copies and completes or abandons the recorded replacement.",
            destination.display()
        ),
        None::<()>,
    )
}

/// Resolve a replacement an earlier run recorded and did not confirm, by the
/// digest that stands at the destination now.
fn recover(
    dirs: &ConfigDirs,
    destination: &Path,
    status: &OnceLock<u8>,
) -> Result<Option<String>, Error> {
    let unreadable = |error: norn_config::ConfigError| {
        refuse(
            status,
            25,
            "install/state-unreadable",
            &format!("The installation state cannot be read: {error}."),
            None::<()>,
        )
    };
    let Some(copy) = installations::read(dirs)
        .map_err(unreadable)?
        .get(destination)
        .cloned()
    else {
        return Ok(None);
    };
    let Some(replacing) = copy.replacing.clone() else {
        return Ok(None);
    };
    let standing = installations::inspect(destination).map_err(unreadable)?;
    let digest = match &standing {
        Standing::File { sha256, .. } => Some(sha256.clone()),
        _ => None,
    };
    let (resolved, words) = if digest.as_deref() == Some(replacing.to.sha256.as_str()) {
        (
            Copy {
                receipt: Some(replacing.to.clone()),
                replacing: None,
            },
            format!(
                "An interrupted installation had put release {} in place; its receipt is now \
                 written.",
                replacing.to.release
            ),
        )
    } else if matches!(standing, Standing::Absent)
        || (digest == replacing.from_sha256 && matches!(standing, Standing::File { .. }))
    {
        // An empty path holds no executable to accept, whatever stood there
        // before: the replacement is abandoned and the path judged as empty.
        (
            Copy {
                receipt: copy.receipt.clone(),
                replacing: None,
            },
            format!(
                "An interrupted installation of release {} never replaced the copy; it was \
                 abandoned.",
                replacing.to.release
            ),
        )
    } else {
        return Err(refuse(
            status,
            25,
            "install/replacement-uncertain",
            &format!(
                "An interrupted installation left {} holding neither the copy it replaced nor \
                 release {} it installed. Nothing was changed. Where a previous copy was kept, \
                 it is at {}. Inspect the file, restore or remove it, then run the installer \
                 again.",
                destination.display(),
                replacing.to.release,
                installations::previous_path(destination).display()
            ),
            None::<()>,
        ));
    };
    installations::mutate(dirs, |all| {
        all.set(destination, resolved);
        Ok(())
    })
    .map_err(unreadable)?;
    let _ = installations::release_previous(destination);
    Ok(Some(words))
}

fn outcome_words(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Installed => "Installed",
        Outcome::Enrolled => "Enrolled the existing copy of",
        Outcome::Unchanged => "Already installed:",
    }
}

/// The report as text.
fn installed_text(installed: &Installed, ctx: &ViewContext) -> Result<String, Error> {
    let mut entries = vec![
        ("Destination", literal(&installed.destination)),
        ("Build", literal(&installed.build)),
        ("Target", installed.target.to_owned()),
        ("SHA-256", installed.sha256.clone()),
    ];
    if let Some(replaced) = &installed.replaced {
        entries.push((
            "Replaced",
            match &replaced.release {
                Some(release) => format!("managed release {}", literal(release)),
                None => "an unmanaged copy".to_owned(),
            },
        ));
    }
    let mut text = format!(
        "{} norn {} ({})\n",
        outcome_words(installed.outcome),
        literal(&installed.release),
        installed.class
    );
    text.push_str(&record("Destination", &entries, ctx)?);
    if let Some(recovered) = &installed.recovered {
        text.push_str(&format!("{}\n", literal(recovered)));
    }
    if let Some(transition) = &installed.transition {
        text.push_str(&super::prepare::prepared(transition, ctx)?);
    }
    if let Some(shadow) = &installed.path.shadowed_by {
        text.push_str(&format!(
            "PATH runs {} first, not the installed copy.\n",
            literal(shadow)
        ));
    }
    if let Some(line) = &installed.path.guidance {
        text.push_str(&format!(
            "The directory is not on PATH. Add this line to your shell's startup file, or run \
             it for this shell:\n  {}\n",
            literal(line)
        ));
    }
    if let Some(directory) = &installed.github_path {
        text.push_str(&format!(
            "Appended {} to GITHUB_PATH for the steps after this one.\n",
            literal(directory)
        ));
    }
    if let Some(host) = &installed.host {
        text.push_str(&format!("{}\n", literal(&host.advice)));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::{
        CheckCost, InstallationsFileState, LedgerFileState, MachineCheck, RegistryFileState,
        TokenFileState,
    };

    fn report(activated: &[Option<&str>]) -> CompatibilityReport {
        let registrations =
            activated
                .iter()
                .enumerate()
                .map(|(index, build)| norn_wire::RegistrationCheck {
                    name: norn_wire::VaultName::new(format!("v{index}")).unwrap(),
                    root: norn_wire::VaultRoot::new(format!("/vaults/v{index}")).unwrap(),
                    schema_source: None,
                    schema_path: String::new(),
                    poll_backend: None,
                    semantic: norn_wire::EngineSetting::Absent,
                    compatibility: norn_wire::Compatibility::Compatible,
                    findings: Vec::new(),
                    work: Vec::new(),
                    activated: build.map(str::to_owned),
                });
        CompatibilityReport::new(
            "0.0.0+test",
            MachineCheck {
                config_directory: None,
                data_directory: None,
                tokens: TokenFileState::Absent,
                registry: RegistryFileState::Read { registrations: 0 },
                ledger: LedgerFileState::Read { records: 0 },
                installations: InstallationsFileState::Read { copies: 0 },
                findings: Vec::new(),
            },
            registrations,
            CheckCost::default(),
        )
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    /// The newest version is taken over the destination and every vault's
    /// last build, so neither a fresh destination nor a pin escapes it.
    #[test]
    fn the_newest_known_version_spans_the_copy_and_the_state() {
        let receipt = Receipt {
            owner: 1,
            target: "t".into(),
            class: "stable".into(),
            release: "0.51.0".into(),
            build: "0.51.0+aaaaaaaa".into(),
            sha256: "a".repeat(64),
        };
        let state = report(&[Some("0.52.0-nightly.20261217.1+bbbbbbbb"), None]);
        let (newest, source) = newest_known(Some(&receipt), &state).unwrap();
        assert_eq!(newest, v("0.52.0-nightly.20261217.1"));
        assert!(source.contains("v0"), "{source}");
        assert_eq!(newest_known(None, &report(&[None])), None);
    }

    /// A downgrade proceeds only as the confirmed return to the latest
    /// stable; a pin, a nightly or an unconfirmed default refuses.
    #[test]
    fn only_a_confirmed_latest_stable_return_goes_back() {
        let state = report(&[Some("0.52.0+bbbbbbbb")]);
        let newest = (v("0.52.0"), "vault".to_owned());
        let bin = Path::new("/home/a b/bin");
        let decide = |target: &str, class, latest, confirm: Option<&str>| {
            downgrade_refusal(&v(target), class, latest, confirm, &newest, &state, bin)
                .map(|(code, _)| code)
        };
        assert_eq!(decide("0.53.0", Class::Stable, false, None), None);
        assert_eq!(decide("0.52.0", Class::Stable, false, None), None);
        assert_eq!(
            decide("0.51.0", Class::Stable, false, Some("0.51.0")),
            Some("install/downgrade-refused")
        );
        assert_eq!(
            decide(
                "0.51.0-nightly.20261201.1",
                Class::Nightly,
                true,
                Some("0.51.0-nightly.20261201.1")
            ),
            Some("install/downgrade-refused")
        );
        assert_eq!(
            decide("0.51.0", Class::Stable, true, None),
            Some("install/downgrade-unconfirmed")
        );
        assert_eq!(
            decide("0.51.0", Class::Stable, true, Some("0.50.0")),
            Some("install/downgrade-unconfirmed")
        );
        assert_eq!(decide("0.51.0", Class::Stable, true, Some("0.51.0")), None);
        let (_, message) = downgrade_refusal(
            &v("0.51.0"),
            Class::Stable,
            true,
            None,
            &newest,
            &state,
            bin,
        )
        .unwrap();
        assert!(
            message.contains("--confirm-downgrade 0.51.0 --bin-dir '/home/a b/bin'"),
            "{message}"
        );
    }

    /// The PATH line survives spaces and quotes in the directory.
    #[test]
    fn path_guidance_is_shell_quoted() {
        assert_eq!(
            path_guidance(Path::new("/home/o'neil/my bin")),
            "export PATH='/home/o'\\''neil/my bin':\"$PATH\""
        );
    }
}
