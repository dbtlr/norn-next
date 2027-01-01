//! `norn install` and the one-time installer, as real processes over
//! disposable releases.
//!
//! Every release here is signed by an Ed25519 identity generated when the case
//! runs and handed to this test build through `NORN_TEST_TRUST_ROOTS` (the
//! `test-roots` feature) and, for the launcher, through a copy of the
//! bootstrap verifier beside its own `trust/` pins. No production root, no
//! network and no real installation is involved: every destination, home,
//! config, cache and `GITHUB_PATH` file is inside the case's sandbox, and the
//! launcher's `curl` is a stub serving the case's release directory.
//!
//! The executable a release carries is a small script that prints its
//! release, so what was installed is visible by running it, and hands
//! `serve` to the binary under test running as the release's build
//! (`NORN_TEST_BUILD_IDENTITY`, the `test-roots` feature). `norn install`
//! runs the staged release for the installation check and the preparation,
//! so each release judges as itself while its bytes stay a few lines; the
//! binary under test running `install` is never the release installed.
use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::process::Command;

use norn_testkit::process::{Outcome, Run, RunStatus};
use sha2::{Digest, Sha256};
use ssh_key::private::Ed25519Keypair;
use ssh_key::{HashAlg, LineEnding, PrivateKey};

use super::cli::cli;
use super::*;

pub(super) const SOURCE: &str = "0123456789abcdef0123456789abcdef01234567";
pub(super) const NAMESPACE: &str = "norn-release-manifest";
const TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
];

/// The target the launcher detects on this machine.
pub(super) fn this_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", _) => "x86_64-apple-darwin",
        (_, "aarch64") => "aarch64-unknown-linux-musl",
        _ => "x86_64-unknown-linux-musl",
    }
}

/// A disposable signing identity.
pub(super) struct Identity {
    key: PrivateKey,
    line: String,
    fingerprint: String,
}

impl Identity {
    pub(super) fn new() -> Identity {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("operating system randomness");
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        let public = key.public_key();
        Identity {
            line: public.to_openssh().unwrap(),
            fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
            key,
        }
    }

    pub(super) fn sign(&self, bytes: &[u8]) -> Vec<u8> {
        let signature = self.key.sign(NAMESPACE, HashAlg::Sha512, bytes).unwrap();
        signature.to_pem(LineEnding::LF).unwrap().into_bytes()
    }
}

/// The two release identities a case trusts.
pub(super) struct Signers {
    pub(super) stable: Identity,
    pub(super) nightly: Identity,
}

impl Signers {
    pub(super) fn new() -> Signers {
        Signers {
            stable: Identity::new(),
            nightly: Identity::new(),
        }
    }

    /// The roots as `NORN_TEST_TRUST_ROOTS` spells them.
    pub(super) fn roots(&self) -> String {
        format!(
            "stable {} {}\nnightly {} {}\n",
            self.stable.fingerprint, self.stable.line, self.nightly.fingerprint, self.nightly.line
        )
    }

    pub(super) fn for_version(&self, version: &str) -> &Identity {
        if version.contains("-nightly.") {
            &self.nightly
        } else {
            &self.stable
        }
    }
}

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A release as the origin publishes it, in `<work>/releases/v<version>/`.
pub(super) struct Release {
    pub(super) dir: PathBuf,
    pub(super) version: String,
    pub(super) executable: Vec<u8>,
}

impl Release {
    pub(super) fn manifest(&self) -> PathBuf {
        self.dir.join("norn-release-manifest")
    }
    pub(super) fn signature(&self) -> PathBuf {
        self.dir.join("norn-release-manifest.sig")
    }
    pub(super) fn archive(&self) -> PathBuf {
        self.dir.join(format!("norn-{}.tar.xz", this_target()))
    }
}

/// The variable the binary under test takes its build identity from.
pub(super) const BUILD_IDENTITY: &str = "NORN_TEST_BUILD_IDENTITY";

/// The build a release's manifest names.
pub(super) fn build_of(version: &str) -> String {
    format!("{version}+{}", &SOURCE[..8])
}

/// The script a release installs: it prints its release when it runs, and
/// runs `serve` as the binary under test with the release's build.
pub(super) fn script(fixture: &Fixture, version: &str) -> Vec<u8> {
    format!(
        "#!/bin/sh\nif [ \"$1\" = serve ]; then\n    {BUILD_IDENTITY}='{}' exec '{}' \"$@\"\nfi\n\
         echo \"norn release {version}\"\n",
        build_of(version),
        fixture.binary.display()
    )
    .into_bytes()
}

/// Publish `version` with `executable` as its `norn`, signed by `signer`,
/// with `extra` arranged in the archive's content directory first.
pub(super) fn publish_with(
    fixture: &Fixture,
    signer: &Identity,
    version: &str,
    executable: &[u8],
    extra: impl FnOnce(&Path),
) -> Release {
    let dir = fixture
        .sandbox
        .work_dir()
        .join("releases")
        .join(format!("v{version}"));
    let content = fixture
        .sandbox
        .work_dir()
        .join("content")
        .join(format!("{version}-{}", digest(executable)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&content).unwrap();
    let norn = content.join("norn");
    std::fs::write(&norn, executable).unwrap();
    std::fs::set_permissions(&norn, std::fs::Permissions::from_mode(0o755)).unwrap();
    extra(&content);
    let mut names: Vec<String> = std::fs::read_dir(&content)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let archive_path = dir.join(format!("norn-{}.tar.xz", this_target()));
    let status = Command::new("tar")
        .arg("-cJf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&content)
        .args(&names)
        .status()
        .unwrap();
    assert!(status.success(), "tar");
    let release = Release {
        dir,
        version: version.to_owned(),
        executable: executable.to_vec(),
    };
    sign_archive(&release, signer);
    release
}

pub(super) fn sign_archive(release: &Release, signer: &Identity) {
    let version = &release.version;
    let archive = std::fs::read(release.archive()).unwrap();
    let class = if version.contains("-nightly.") {
        "nightly"
    } else {
        "stable"
    };
    let mut manifest = format!(
        "norn-release-manifest 1\nproduct norn\norigin https://github.com/dbtlr/norn/releases\n\
         repository-id 1314137500\nclass {class}\nversion {version}\ntag v{version}\n\
         source {SOURCE}\nbuild {}\n",
        build_of(version)
    );
    for target in TARGETS {
        let placeholder = format!("the {target} archive\n");
        let bytes = if target == this_target() {
            &archive[..]
        } else {
            placeholder.as_bytes()
        };
        manifest.push_str(&format!(
            "archive norn-{target}.tar.xz {} {}\n",
            bytes.len(),
            digest(bytes)
        ));
    }
    std::fs::write(release.manifest(), &manifest).unwrap();
    std::fs::write(release.signature(), signer.sign(manifest.as_bytes())).unwrap();
}

pub(super) fn publish(fixture: &Fixture, signers: &Signers, version: &str) -> Release {
    publish_with(
        fixture,
        signers.for_version(version),
        version,
        &script(fixture, version),
        |_| {},
    )
}

/// A `file:` URL for `path`, every byte but the unreserved ones and `/`
/// percent-encoded, so a sandbox path with spaces stays one URL.
pub(super) fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_str().unwrap().bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            url.push(byte as char);
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// The variable a test build reads its release listing's URL from.
pub(super) const RELEASE_SOURCE: &str = "NORN_TEST_RELEASE_SOURCE";

/// Where the case's origin listing is: a case that installs with
/// `--latest` writes it with [`listing`] first, and without one the lookup
/// finds no listing, as an unreachable origin.
pub(super) fn listing_url(fixture: &Fixture) -> String {
    file_url(
        &fixture
            .sandbox
            .work_dir()
            .join("releases")
            .join("listing.json"),
    )
}

/// Write the origin's listing of `releases`, newest first as GitHub gives
/// it, each with the files its release directory holds as assets, and
/// return the listing's URL.
pub(super) fn listing(fixture: &Fixture, releases: &[&Release]) -> String {
    let entries: Vec<Value> = releases
        .iter()
        .map(|release| {
            let mut names: Vec<String> = std::fs::read_dir(&release.dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            let assets: Vec<Value> = names
                .iter()
                .map(|name| {
                    serde_json::json!({
                        "name": name,
                        "browser_download_url": file_url(&release.dir.join(name)),
                    })
                })
                .collect();
            serde_json::json!({
                "tag_name": format!("v{}", release.version),
                "draft": false,
                "prerelease": release.version.contains('-'),
                "assets": assets,
            })
        })
        .collect();
    let path = fixture
        .sandbox
        .work_dir()
        .join("releases")
        .join("listing.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, serde_json::to_vec(&entries).unwrap()).unwrap();
    listing_url(fixture)
}

/// `norn install` of `release` in the fixture's sandbox, with `extra`,
/// exiting `exit`.
pub(super) fn install(
    fixture: &Fixture,
    signers: &Signers,
    release: &Release,
    extra: &[&str],
    exit: i32,
) -> Outcome {
    install_in(fixture, signers, release, extra, exit, &[])
}

pub(super) fn install_in(
    fixture: &Fixture,
    signers: &Signers,
    release: &Release,
    extra: &[&str],
    exit: i32,
    env: &[(&str, &str)],
) -> Outcome {
    let mut run = Run::new(&fixture.sandbox, &fixture.binary)
        .env("NORN_TEST_TRUST_ROOTS", signers.roots())
        .env(RELEASE_SOURCE, listing_url(fixture))
        .arg("install")
        .arg("--manifest")
        .arg(release.manifest())
        .arg("--signature")
        .arg(release.signature())
        .arg("--archive")
        .arg(release.archive())
        .args(["--release", &release.version, "--target", this_target()])
        .args(["--format", "json"])
        .args(extra);
    for (name, value) in env {
        run = run.env(*name, value);
    }
    let out = run.wait().unwrap();
    assert_eq!(
        out.status,
        RunStatus::Exited(exit),
        "{extra:?}: {} {}",
        out.stdout_text(),
        out.stderr_text()
    );
    out
}

pub(super) fn report(out: &Outcome) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {} {}", out.stdout_text(), out.stderr_text()))
}

/// The refusal's machine line, from whichever stream carries it.
pub(super) fn refusal(out: &Outcome) -> Value {
    serde_json::from_slice(&out.stderr)
        .or_else(|_| serde_json::from_slice(&out.stdout))
        .unwrap_or_else(|_| panic!("not JSON: {} {}", out.stdout_text(), out.stderr_text()))
}

pub(super) fn home(fixture: &Fixture) -> PathBuf {
    PathBuf::from(&fixture.sandbox.environment()["HOME"])
}

pub(super) fn installations(fixture: &Fixture) -> PathBuf {
    fixture.dirs().config_dir().join("installations.toml")
}

/// Every file under `dir` with its bytes, and every directory, so a created
/// or removed entry shows as well as a changed one.
pub(super) fn tree(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_dir() {
            out.insert(path.clone(), None);
            out.extend(tree(&path));
        } else if kind.is_symlink() {
            out.insert(
                path.clone(),
                Some(
                    std::fs::read_link(&path)
                        .unwrap()
                        .into_os_string()
                        .into_encoded_bytes(),
                ),
            );
        } else {
            out.insert(path.clone(), Some(std::fs::read(&path).unwrap()));
        }
    }
    out
}

/// What the installer must leave alone: the home directory but the default
/// destination, the cache, data and state directories, and the config base
/// but the channel's own directory, where receipts live.
pub(super) fn untouchable(fixture: &Fixture) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let environment = fixture.sandbox.environment();
    let bin = home(fixture).join(".local/bin");
    let channel = fixture.dirs().config_dir().to_path_buf();
    let mut all = BTreeMap::new();
    for variable in [
        "HOME",
        "XDG_CACHE_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CONFIG_HOME",
    ] {
        all.extend(tree(Path::new(&environment[variable])));
    }
    all.retain(|path, _| {
        !path.starts_with(&bin) && !bin.starts_with(path) && !path.starts_with(&channel)
    });
    all
}

/// Shell startup files, a user service directory and a legacy cache, as a
/// real home has them.
pub(super) fn lived_in(fixture: &Fixture) {
    let environment = fixture.sandbox.environment();
    let home = home(fixture);
    for (name, text) in [
        (".profile", "export EDITOR=vi\n"),
        (".bashrc", "alias ll='ls -l'\n"),
        (".zshrc", "setopt autocd\n"),
        (".config/fish/config.fish", "set -x EDITOR vi\n"),
    ] {
        let path = home.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let config = PathBuf::from(&environment["XDG_CONFIG_HOME"]);
    std::fs::create_dir_all(config.join("systemd/user")).unwrap();
    std::fs::write(
        config.join("systemd/user/other.service"),
        "[Service]\nExecStart=/bin/true\n",
    )
    .unwrap();
    let cache = PathBuf::from(&environment["XDG_CACHE_HOME"]);
    std::fs::create_dir_all(cache.join("norn/index")).unwrap();
    std::fs::write(cache.join("norn/index/legacy.db"), "legacy cache bytes").unwrap();
    std::fs::create_dir_all(home.join("Library/Caches/norn")).unwrap();
    std::fs::write(
        home.join("Library/Caches/norn/legacy.db"),
        "legacy cache bytes",
    )
    .unwrap();
}

/// Record `vaults` in the registry file, as a host that registered them
/// would have.
pub(super) fn registered(fixture: &Fixture, vaults: &[(&str, &Path)]) {
    let mut text = String::from("version = 1\n");
    for (name, root) in vaults {
        text.push_str(&format!(
            "\n[vaults.{name}]\nroot = {:?}\n",
            root.to_str().unwrap()
        ));
    }
    std::fs::write(fixture.config_dir().join("registry.toml"), text).unwrap();
}

/// A transition ledger recording `build` as the last to open each of
/// `vaults`.
pub(super) fn activated(fixture: &Fixture, vaults: &[(&str, &Path)], build: &str) {
    let mut text = String::from("version = 1\n");
    for (name, root) in vaults {
        text.push_str(&format!(
            "\n[vaults.{name}]\nroot = {:?}\nactivated = \"{build}\"\n",
            root.to_str().unwrap()
        ));
    }
    let ledger = fixture.config_dir().join("transitions.toml");
    std::fs::write(&ledger, text).unwrap();
    std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(0o600)).unwrap();
}

pub(super) fn ledger_text(fixture: &Fixture) -> String {
    std::fs::read_to_string(fixture.dirs().config_dir().join("transitions.toml"))
        .unwrap_or_default()
}

/// Whatever is in `dir` named like a staged executable.
pub(super) fn staged_leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with(".norn.staged-"))
                .collect()
        })
        .unwrap_or_default()
}

/// **A clean install.** The authenticated archive's executable lands at the
/// default `~/.local/bin/norn` with a receipt binding owner, destination,
/// target, release and digest; the PATH line is shell-quoted; shell files,
/// services and caches are untouched; nothing listens and `GITHUB_PATH` is
/// left alone without the flag. A second run changes nothing.
#[test]
fn a_clean_install_puts_the_verified_executable_in_place_with_a_receipt() {
    let fixture = Fixture::new("install-clean");
    lived_in(&fixture);
    let signers = Signers::new();
    let release = publish(&fixture, &signers, "0.51.0");
    let github_path = fixture.sandbox.work_dir().join("github path");
    std::fs::write(&github_path, "/already/there\n").unwrap();
    let before = untouchable(&fixture);
    let roots = signers.roots();

    let out = Run::new(&fixture.sandbox, &fixture.binary)
        .env("NORN_TEST_TRUST_ROOTS", &roots)
        .env("GITHUB_PATH", &github_path)
        .args(["install", "--manifest"])
        .arg(release.manifest())
        .arg("--signature")
        .arg(release.signature())
        .arg("--archive")
        .arg(release.archive())
        .args([
            "--release",
            "0.51.0",
            "--target",
            this_target(),
            "--format",
            "json",
        ])
        .wait()
        .unwrap();
    assert_eq!(out.status, RunStatus::Exited(0), "{}", out.stderr_text());
    let installed = report(&out);
    let destination = home(&fixture).join(".local/bin/norn");
    assert_eq!(installed["outcome"], "installed", "{installed}");
    assert_eq!(installed["destination"], destination.to_str().unwrap());
    assert_eq!(installed["release"], "0.51.0");
    assert_eq!(installed["build"], format!("0.51.0+{}", &SOURCE[..8]));
    assert_eq!(installed["class"], "stable");
    assert_eq!(std::fs::read(&destination).unwrap(), release.executable);
    assert_eq!(
        std::fs::metadata(&destination)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    assert_eq!(installed["sha256"], digest(&release.executable));
    assert_eq!(installed["path"]["on_path"], false);
    assert_eq!(
        installed["path"]["guidance"],
        format!(
            "export PATH='{}':\"$PATH\"",
            destination.parent().unwrap().display()
        )
    );
    let receipts = std::fs::read_to_string(installations(&fixture)).unwrap();
    for fact in [
        format!("[copies.\"{}\"]", destination.display()),
        format!("owner = {}", std::fs::metadata(&destination).unwrap().uid()),
        format!("target = \"{}\"", this_target()),
        "release = \"0.51.0\"".to_owned(),
        format!("sha256 = \"{}\"", digest(&release.executable)),
    ] {
        assert!(receipts.contains(&fact), "{fact} not in {receipts}");
    }
    assert!(!receipts.contains("replacing"), "{receipts}");
    assert_eq!(
        untouchable(&fixture),
        before,
        "the install touched files it must not"
    );
    assert_eq!(
        std::fs::read_to_string(&github_path).unwrap(),
        "/already/there\n"
    );
    assert!(!fixture.tokens_file().exists(), "a host minted a token");
    assert!(staged_leftovers(destination.parent().unwrap()).is_empty());

    let again = install(&fixture, &signers, &release, &[], 0);
    assert_eq!(report(&again)["outcome"], "unchanged");
    assert_eq!(
        std::fs::read_to_string(installations(&fixture)).unwrap(),
        receipts
    );
}

/// **Nothing unauthenticated runs or lands.** A release signed by a key no
/// root pins, a manifest naming another release, and archives holding a link
/// or an extra entry are refused with exit 10 before anything is written.
#[test]
fn an_unauthenticated_or_malformed_release_installs_nothing() {
    let fixture = Fixture::new("install-untrusted");
    let signers = Signers::new();
    let bin = fixture.sandbox.work_dir().join("bin");
    let bin_dir = bin.to_str().unwrap();
    let stranger = Identity::new();
    let forged = publish_with(
        &fixture,
        &stranger,
        "0.51.0",
        &script(&fixture, "0.51.0"),
        |_| {},
    );
    let out = install(&fixture, &signers, &forged, &["--bin-dir", bin_dir], 10);
    assert_eq!(refusal(&out)["error"]["code"], "install/untrusted");

    let linked = publish_with(
        &fixture,
        &signers.stable,
        "0.52.0",
        &script(&fixture, "0.52.0"),
        |dir| {
            std::os::unix::fs::symlink("/etc/passwd", dir.join("LICENSE")).unwrap();
        },
    );
    install(&fixture, &signers, &linked, &["--bin-dir", bin_dir], 10);
    let extra = publish_with(
        &fixture,
        &signers.stable,
        "0.53.0",
        &script(&fixture, "0.53.0"),
        |dir| {
            std::fs::write(dir.join("postinstall.sh"), "#!/bin/sh\n").unwrap();
        },
    );
    install(&fixture, &signers, &extra, &["--bin-dir", bin_dir], 10);

    let nightly = publish(&fixture, &signers, "0.54.0-nightly.20261217.1");
    let mut wrong = Release {
        version: "0.54.0".to_owned(),
        dir: nightly.dir.clone(),
        executable: nightly.executable.clone(),
    };
    install(&fixture, &signers, &wrong, &["--bin-dir", bin_dir], 10);
    wrong.version = "0.54.0-nightly.20261218.1".to_owned();
    install(&fixture, &signers, &wrong, &["--bin-dir", bin_dir], 10);

    assert!(!bin.join("norn").exists());
    assert!(staged_leftovers(&bin).is_empty());
    assert!(!installations(&fixture).exists());
}

/// **A legacy layout.** An unmanaged executable at the destination is never
/// run and never replaced without consent; another directory keeps it beside
/// the new copy; with `--replace-unmanaged` it is replaced in one rename.
/// Legacy caches, shell files and services stay as they were.
#[test]
fn a_legacy_copy_is_kept_or_replaced_only_with_consent() {
    let fixture = Fixture::new("install-legacy");
    lived_in(&fixture);
    let signers = Signers::new();
    let release = publish(&fixture, &signers, "0.51.0");
    let marker = fixture.sandbox.work_dir().join("legacy-ran");
    let legacy = format!("#!/bin/sh\necho ran > '{}'\n", marker.display());
    let bin = home(&fixture).join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let destination = bin.join("norn");
    std::fs::write(&destination, &legacy).unwrap();
    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755)).unwrap();
    let before = untouchable(&fixture);

    let out = install(&fixture, &signers, &release, &[], 22);
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "install/unmanaged", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--replace-unmanaged")
    );
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), legacy);

    let beside = fixture.sandbox.work_dir().join("side by side");
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", beside.to_str().unwrap()],
        0,
    );
    assert_eq!(report(&out)["outcome"], "installed");
    assert_eq!(
        std::fs::read(beside.join("norn")).unwrap(),
        release.executable
    );
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), legacy);

    let out = install(&fixture, &signers, &release, &["--replace-unmanaged"], 0);
    let installed = report(&out);
    assert_eq!(installed["replaced"]["managed"], false, "{installed}");
    assert_eq!(std::fs::read(&destination).unwrap(), release.executable);
    assert!(
        !bin.join(".norn.previous").exists(),
        "the previous copy outlived the receipt"
    );
    assert!(!marker.exists(), "the legacy executable was run");
    assert_eq!(untouchable(&fixture), before);
}

/// **An unmanaged copy over state no build is recorded for.** Its build
/// cannot be established without running it, and a registered vault's index
/// was written by a build the ledger does not name, so the replacement is
/// refused with the isolated-install advice; the copy stays.
#[test]
fn an_unmanaged_copy_over_unidentified_state_is_refused() {
    let (fixture, served, port, bearer) = host("install-unknown", "");
    let notes = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    cli(
        &fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        0,
    );
    assert_eq!(served.terminate().0.code(), Some(0));
    std::fs::remove_file(fixture.dirs().config_dir().join("transitions.toml")).unwrap();
    let signers = Signers::new();
    let release = publish(&fixture, &signers, "0.51.0");
    let bin = fixture.sandbox.work_dir().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("norn"),
        "#!/bin/sh
echo unknown
",
    )
    .unwrap();
    let out = install(
        &fixture,
        &signers,
        &release,
        &[
            "--bin-dir",
            bin.to_str().unwrap(),
            "--replace-unmanaged",
            "--port",
            &port.to_string(),
        ],
        25,
    );
    let refused = refusal(&out);
    assert_eq!(
        refused["error"]["code"], "install/identity-unknown",
        "{refused}"
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("XDG_CONFIG_HOME")
    );
    assert_eq!(
        std::fs::read_to_string(bin.join("norn")).unwrap(),
        "#!/bin/sh
echo unknown
"
    );
}

/// **A manually unpacked copy is enrolled.** The same bytes at the
/// destination gain a receipt without being replaced.
#[test]
fn the_same_bytes_unmanaged_are_enrolled_without_replacement() {
    let fixture = Fixture::new("install-enroll");
    let signers = Signers::new();
    let release = publish(&fixture, &signers, "0.51.0");
    let bin = fixture.sandbox.work_dir().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("norn"), &release.executable).unwrap();
    let inode = std::fs::metadata(bin.join("norn")).unwrap().ino();
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap()],
        0,
    );
    assert_eq!(report(&out)["outcome"], "enrolled");
    assert_eq!(std::fs::metadata(bin.join("norn")).unwrap().ino(), inode);
    assert!(
        std::fs::read_to_string(installations(&fixture))
            .unwrap()
            .contains("0.51.0")
    );
}

/// **Conflicting files and unwritable paths.** A directory or a link at the
/// destination is never replaced or followed, and a directory the user
/// cannot write refuses before anything changes.
#[test]
fn a_conflicting_or_unwritable_destination_refuses() {
    let fixture = Fixture::new("install-conflict");
    let signers = Signers::new();
    let release = publish(&fixture, &signers, "0.51.0");
    let work = fixture.sandbox.work_dir();

    let directory = work.join("dir");
    std::fs::create_dir_all(directory.join("norn")).unwrap();
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", directory.to_str().unwrap()],
        25,
    );
    assert_eq!(
        refusal(&out)["error"]["code"],
        "install/destination-conflict"
    );
    assert!(directory.join("norn").is_dir());

    let linked = work.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    let elsewhere = work.join("package-manager-norn");
    std::fs::write(&elsewhere, "managed by a package manager").unwrap();
    std::os::unix::fs::symlink(&elsewhere, linked.join("norn")).unwrap();
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", linked.to_str().unwrap()],
        25,
    );
    assert_eq!(
        refusal(&out)["error"]["code"],
        "install/destination-conflict"
    );
    assert_eq!(
        std::fs::read_to_string(&elsewhere).unwrap(),
        "managed by a package manager"
    );
    assert!(staged_leftovers(&linked).is_empty());

    let locked = work.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(locked.join("probe"), "").is_err() {
        let out = install(
            &fixture,
            &signers,
            &release,
            &["--bin-dir", locked.to_str().unwrap()],
            25,
        );
        assert_eq!(refusal(&out)["error"]["code"], "install/unwritable");
        assert_eq!(std::fs::read_dir(&locked).unwrap().count(), 0);
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!installations(&fixture).exists());
}

/// **A moved or changed copy is unmanaged.** A receipt never speaks for
/// another path, so a moved executable needs consent where it now stands,
/// and its old path takes a fresh install; an edited receipt or executable
/// no longer matches and is refused without consent.
#[test]
fn a_moved_copy_or_a_changed_receipt_loses_its_management() {
    let fixture = Fixture::new("install-moved");
    let signers = Signers::new();
    let old = publish(&fixture, &signers, "0.51.0");
    let new = publish(&fixture, &signers, "0.52.0");
    let work = fixture.sandbox.work_dir();
    let (first, second) = (work.join("first"), work.join("second"));
    install(
        &fixture,
        &signers,
        &old,
        &["--bin-dir", first.to_str().unwrap()],
        0,
    );
    std::fs::create_dir_all(&second).unwrap();
    std::fs::rename(first.join("norn"), second.join("norn")).unwrap();

    let out = install(
        &fixture,
        &signers,
        &new,
        &["--bin-dir", second.to_str().unwrap()],
        22,
    );
    assert!(
        refusal(&out)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no receipt names it")
    );
    let out = install(
        &fixture,
        &signers,
        &new,
        &["--bin-dir", first.to_str().unwrap()],
        0,
    );
    assert_eq!(report(&out)["outcome"], "installed");
    assert!(report(&out).get("replaced").is_none());

    let file = installations(&fixture);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        text.replace(&digest(&new.executable), &"0".repeat(64)),
    )
    .unwrap();
    let newer = publish(&fixture, &signers, "0.53.0");
    let out = install(
        &fixture,
        &signers,
        &newer,
        &["--bin-dir", first.to_str().unwrap()],
        22,
    );
    assert!(
        refusal(&out)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("changed since its receipt"),
        "{}",
        out.stderr_text()
    );
    assert_eq!(std::fs::read(first.join("norn")).unwrap(), new.executable);
}

/// **A directory reached through a link is one destination.** A bin
/// directory that is a link to another names the same copy and its receipt,
/// so a pin through the link is the same refused downgrade, and
/// `--replace-unmanaged` gives no downgrade consent.
#[test]
fn a_linked_bin_directory_names_the_same_managed_copy() {
    let fixture = Fixture::new("install-aliased");
    let signers = Signers::new();
    let newer = publish(&fixture, &signers, "0.52.0");
    let older = publish(&fixture, &signers, "0.51.0");
    let work = fixture.sandbox.work_dir();
    let real = work.join("real bin");
    std::fs::create_dir_all(&real).unwrap();
    let alias = work.join("alias bin");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let out = install(
        &fixture,
        &signers,
        &newer,
        &["--bin-dir", alias.to_str().unwrap()],
        0,
    );
    assert_eq!(
        report(&out)["destination"],
        real.join("norn").to_str().unwrap()
    );
    let receipts = std::fs::read_to_string(installations(&fixture)).unwrap();

    for extra in [&[][..], &["--replace-unmanaged"][..]] {
        let mut args = vec!["--bin-dir", alias.to_str().unwrap()];
        args.extend_from_slice(extra);
        let out = install(&fixture, &signers, &older, &args, 22);
        assert_eq!(
            refusal(&out)["error"]["code"],
            "install/downgrade-refused",
            "{extra:?}"
        );
    }
    assert_eq!(std::fs::read(real.join("norn")).unwrap(), newer.executable);
    assert_eq!(
        std::fs::read_to_string(installations(&fixture)).unwrap(),
        receipts
    );
}

/// **An interrupted replacement is resolved by digest.** A recorded
/// replacement whose new copy stands completes its receipt; one whose old
/// copy stands is abandoned and the install proceeds; a third file is
/// reported and never accepted.
#[test]
fn an_interrupted_replacement_is_completed_abandoned_or_refused_by_digest() {
    let fixture = Fixture::new("install-interrupted");
    let signers = Signers::new();
    let old = publish(&fixture, &signers, "0.51.0");
    let new = publish(&fixture, &signers, "0.52.0");
    let bin = fixture.sandbox.work_dir().join("bin");
    let bin_dir = bin.to_str().unwrap();
    install(&fixture, &signers, &old, &["--bin-dir", bin_dir], 0);
    let file = installations(&fixture);
    let receipt = std::fs::read_to_string(&file).unwrap();
    let owner = std::fs::metadata(bin.join("norn")).unwrap().uid();
    let interrupted = format!(
        "{receipt}\n[copies.\"{}\".replacing]\nfrom_sha256 = \"{}\"\nowner = {owner}\n\
         target = \"{}\"\nclass = \"stable\"\nrelease = \"0.52.0\"\nbuild = \"0.52.0+{}\"\n\
         sha256 = \"{}\"\n",
        bin.join("norn").display(),
        digest(&old.executable),
        this_target(),
        &SOURCE[..8],
        digest(&new.executable)
    );

    // Interrupted after the rename: the new copy stands.
    std::fs::write(&file, &interrupted).unwrap();
    std::fs::write(bin.join("norn"), &new.executable).unwrap();
    let out = install(&fixture, &signers, &new, &["--bin-dir", bin_dir], 0);
    let installed = report(&out);
    assert_eq!(installed["outcome"], "unchanged", "{installed}");
    assert!(
        installed["recovered"]
            .as_str()
            .unwrap()
            .contains("receipt is now written")
    );

    // Interrupted before the rename: the old copy stands.
    std::fs::write(&file, &interrupted).unwrap();
    std::fs::write(bin.join("norn"), &old.executable).unwrap();
    let out = install(&fixture, &signers, &new, &["--bin-dir", bin_dir], 0);
    let installed = report(&out);
    assert_eq!(installed["outcome"], "installed", "{installed}");
    assert!(
        installed["recovered"]
            .as_str()
            .unwrap()
            .contains("abandoned")
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), new.executable);

    // A third file stands: reported, nothing changed.
    std::fs::write(&file, &interrupted).unwrap();
    std::fs::write(bin.join("norn"), "someone else's bytes").unwrap();
    let out = install(&fixture, &signers, &new, &["--bin-dir", bin_dir], 25);
    assert_eq!(
        refusal(&out)["error"]["code"],
        "install/replacement-uncertain"
    );
    assert_eq!(
        std::fs::read_to_string(bin.join("norn")).unwrap(),
        "someone else's bytes"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), interrupted);

    // The refusal's remedy: with the third file removed, the path is empty,
    // the replacement is abandoned and the next run installs.
    std::fs::remove_file(bin.join("norn")).unwrap();
    let out = install(&fixture, &signers, &new, &["--bin-dir", bin_dir], 0);
    let installed = report(&out);
    assert_eq!(installed["outcome"], "installed", "{installed}");
    assert!(
        installed["recovered"]
            .as_str()
            .unwrap()
            .contains("abandoned")
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), new.executable);
    let state = std::fs::read_to_string(&file).unwrap();
    assert!(!state.contains("replacing"), "{state}");
}

/// **Downgrades.** Over a newer managed copy, a pinned older release is
/// refused; the latest stable is refused until `--confirm-downgrade` names
/// it, and a confirmation of another version is refused too. A fresh
/// destination does not escape: a vault last opened by a newer build refuses
/// the same pin. The refusals leave the copy and its receipt in place.
#[test]
fn a_downgrade_needs_the_confirmed_latest_stable_return() {
    let fixture = Fixture::new("install-downgrade");
    let signers = Signers::new();
    let nightly = publish(&fixture, &signers, "0.52.0-nightly.20261217.1");
    let stable = publish(&fixture, &signers, "0.51.0");
    listing(&fixture, &[&nightly, &stable]);
    let bin = fixture.sandbox.work_dir().join("bin dir");
    let bin_dir = bin.to_str().unwrap();
    install(&fixture, &signers, &nightly, &["--bin-dir", bin_dir], 0);
    let receipts = std::fs::read_to_string(installations(&fixture)).unwrap();

    let out = install(&fixture, &signers, &stable, &["--bin-dir", bin_dir], 22);
    assert_eq!(refusal(&out)["error"]["code"], "install/downgrade-refused");
    let out = install(
        &fixture,
        &signers,
        &stable,
        &["--bin-dir", bin_dir, "--latest"],
        22,
    );
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "install/downgrade-unconfirmed");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("--confirm-downgrade 0.51.0 --bin-dir '{bin_dir}'")),
        "{message}"
    );
    install(
        &fixture,
        &signers,
        &stable,
        &[
            "--bin-dir",
            bin_dir,
            "--latest",
            "--confirm-downgrade",
            "0.50.0",
        ],
        22,
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), nightly.executable);
    assert_eq!(
        std::fs::read_to_string(installations(&fixture)).unwrap(),
        receipts
    );

    let out = install(
        &fixture,
        &signers,
        &stable,
        &[
            "--bin-dir",
            bin_dir,
            "--latest",
            "--confirm-downgrade",
            "0.51.0",
        ],
        0,
    );
    assert_eq!(
        report(&out)["replaced"]["release"],
        "0.52.0-nightly.20261217.1"
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), stable.executable);

    // A fresh destination and a pin: the shared state still decides.
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    activated(&fixture, &[("notes", &notes)], "0.53.0+aaaaaaaa");
    let fresh = fixture.sandbox.work_dir().join("fresh");
    let out = install(
        &fixture,
        &signers,
        &stable,
        &["--bin-dir", fresh.to_str().unwrap()],
        22,
    );
    let message = refusal(&out)["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        message.contains("vault `notes`, last opened by 0.53.0+aaaaaaaa"),
        "{message}"
    );
    assert!(!fresh.join("norn").exists());

    // The same bytes unpacked there by hand: enrolment is judged the same.
    std::fs::create_dir_all(&fresh).unwrap();
    std::fs::write(fresh.join("norn"), &stable.executable).unwrap();
    let fresh_dir = fresh.to_str().unwrap();
    let receipts = std::fs::read_to_string(installations(&fixture)).unwrap();
    let out = install(&fixture, &signers, &stable, &["--bin-dir", fresh_dir], 22);
    assert_eq!(refusal(&out)["error"]["code"], "install/downgrade-refused");
    let out = install(
        &fixture,
        &signers,
        &stable,
        &["--bin-dir", fresh_dir, "--latest"],
        22,
    );
    assert_eq!(
        refusal(&out)["error"]["code"],
        "install/downgrade-unconfirmed"
    );
    assert_eq!(
        std::fs::read_to_string(installations(&fixture)).unwrap(),
        receipts,
        "no receipt for the unconfirmed copy"
    );
    let out = install(
        &fixture,
        &signers,
        &stable,
        &[
            "--bin-dir",
            fresh_dir,
            "--latest",
            "--confirm-downgrade",
            "0.51.0",
        ],
        0,
    );
    assert_eq!(report(&out)["outcome"], "enrolled");
}

/// **`--latest` is verified at the origin, never taken on the caller's
/// word.** A confirmed downgrade to an older stable that the caller calls
/// latest is refused while the origin lists a newer stable release, and
/// with no reachable origin it cannot be verified; either way the copy and
/// its receipt stay. The origin's own latest stable goes back once
/// confirmed.
#[test]
fn a_claimed_latest_stable_is_verified_at_the_origin_before_a_downgrade() {
    let fixture = Fixture::new("install-latest-verified");
    let signers = Signers::new();
    let newer = publish(&fixture, &signers, "0.52.0");
    let latest_stable = publish(&fixture, &signers, "0.51.0");
    let old = publish(&fixture, &signers, "0.50.0");
    let bin = fixture.sandbox.work_dir().join("bin");
    let bin_dir = bin.to_str().unwrap();
    install(&fixture, &signers, &newer, &["--bin-dir", bin_dir], 0);
    let receipts = std::fs::read_to_string(installations(&fixture)).unwrap();
    let claim = |version: &'static str| {
        [
            "--bin-dir",
            bin_dir,
            "--latest",
            "--confirm-downgrade",
            version,
        ]
    };

    // No origin answers: the claim cannot be verified.
    let out = install(&fixture, &signers, &old, &claim("0.50.0"), 10);
    assert_eq!(refusal(&out)["error"]["code"], "install/latest-unverified");

    // The origin lists a newer stable than the claimed one.
    listing(&fixture, &[&newer, &latest_stable, &old]);
    let out = install(&fixture, &signers, &old, &claim("0.50.0"), 22);
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "install/not-latest");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("the origin's latest stable release, authenticated, is 0.52.0"),
        "{message}"
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), newer.executable);
    assert_eq!(
        std::fs::read_to_string(installations(&fixture)).unwrap(),
        receipts
    );

    // Once the newest stable is withdrawn, 0.51.0 is the latest and returns.
    listing(&fixture, &[&latest_stable, &old]);
    let out = install(&fixture, &signers, &old, &claim("0.50.0"), 22);
    assert_eq!(refusal(&out)["error"]["code"], "install/not-latest");
    install(&fixture, &signers, &latest_stable, &claim("0.51.0"), 0);
    assert_eq!(
        std::fs::read(bin.join("norn")).unwrap(),
        latest_stable.executable
    );
}

/// **Offline roots and regeneration need their own approvals.** On a
/// confirmed downgrade a registered root that is unavailable refuses without
/// `--allow-offline`; an embeddings discard refuses under every other flag until
/// `--approve-regeneration` names the vault. Each refusal writes nothing,
/// and the approvals land in the host's ledger, not in a receipt.
#[test]
fn offline_roots_and_regeneration_take_distinct_approvals() {
    let fixture = Fixture::new("install-approvals");
    let signers = Signers::new();
    let stable = publish(&fixture, &signers, "0.51.0");
    listing(&fixture, &[&stable]);
    let bin = fixture.sandbox.work_dir().join("bin");
    let bin_dir = bin.to_str().unwrap();
    let away = fixture.sandbox.work_dir().join("unmounted");
    registered(&fixture, &[("away", &away)]);
    activated(&fixture, &[("away", &away)], "0.52.0+aaaaaaaa");
    let confirmed = [
        "--bin-dir",
        bin_dir,
        "--latest",
        "--confirm-downgrade",
        "0.51.0",
    ];

    let out = install(&fixture, &signers, &stable, &confirmed, 22);
    assert_eq!(
        refusal(&out)["error"]["code"],
        "host/transition-unapproved",
        "{}",
        out.stderr_text()
    );
    assert!(!bin.join("norn").exists());
    assert!(!ledger_text(&fixture).contains("pending"));
    let mut forced = confirmed.to_vec();
    forced.push("--allow-offline");
    let out = install(&fixture, &signers, &stable, &forced, 0);
    let records = &report(&out)["transition"]["records"];
    assert_eq!(records[0]["name"], "away", "{records}");
    assert_eq!(records[0]["offline"], true);
    assert!(ledger_text(&fixture).contains("offline = true"));

    // A vault whose embeddings another model wrote.
    let notes = a_vault(&fixture, "notes");
    std::fs::create_dir_all(notes.join(".norn")).unwrap();
    std::fs::write(
        notes.join(".norn/config.toml"),
        "[engine.semantic]\nenabled = true\n",
    )
    .unwrap();
    registered(&fixture, &[("notes", &notes)]);
    std::fs::write(
        fixture.config_dir().join("transitions.toml"),
        "version = 1\n",
    )
    .unwrap();
    let derived = fixture
        .dirs()
        .derived_dir(&norn_wire::VaultName::new("notes").unwrap());
    std::fs::create_dir_all(&derived).unwrap();
    let embedder = norn_embed::StubEmbedder::with_model(
        norn_embed::Model::new("other", "9"),
        std::num::NonZeroUsize::new(8).unwrap(),
    )
    .unwrap();
    drop(
        norn_semantic::Engine::open(
            derived.join("semantic.sqlite3"),
            std::sync::Arc::new(embedder),
        )
        .unwrap(),
    );
    let newer = publish(&fixture, &signers, "0.53.0");
    for flags in [&[][..], &["--replace-unmanaged"][..]] {
        let mut args = vec!["--bin-dir", bin_dir];
        args.extend_from_slice(flags);
        let out = install(&fixture, &signers, &newer, &args, 22);
        assert_eq!(refusal(&out)["error"]["code"], "host/transition-unapproved");
        assert_eq!(std::fs::read(bin.join("norn")).unwrap(), stable.executable);
    }
    let out = install(
        &fixture,
        &signers,
        &newer,
        &["--bin-dir", bin_dir, "--approve-regeneration", "notes"],
        0,
    );
    assert_eq!(report(&out)["transition"]["records"][0]["consent"], true);
    assert!(ledger_text(&fixture).contains("[vaults.notes.pending.consent]"));
    assert!(
        !std::fs::read_to_string(installations(&fixture))
            .unwrap()
            .contains("notes")
    );
}

/// **The release judges as itself.** The reviewed reproduction: `norn
/// install` run by a build other than the release, here the binary under
/// test with its own development build, as a bare `norn install` from `PATH`
/// runs the installed copy. The staged release checks and prepares, so the
/// receipt's build, the prepared transition and the ledger's pending record
/// all name the release's build, and the change is judged from the vault's
/// last build to it.
#[test]
fn the_staged_release_checks_and_prepares_for_its_own_build() {
    let fixture = Fixture::new("install-own-build");
    let signers = Signers::new();
    let bin = fixture.sandbox.work_dir().join("bin");
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    activated(&fixture, &[("notes", &notes)], "0.50.0+aaaaaaaa");
    let release = publish(&fixture, &signers, "0.51.0");

    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap()],
        0,
    );
    let installed = report(&out);
    let build = build_of("0.51.0");
    assert_eq!(installed["build"], build.as_str(), "{installed}");
    assert_eq!(installed["transition"]["target"], build.as_str());
    let record = &installed["transition"]["records"][0];
    assert_eq!(record["name"], "notes", "{installed}");
    assert_eq!(record["previous"], "0.50.0+aaaaaaaa");
    assert_eq!(record["target"], build.as_str());
    assert_eq!(record["direction"], "upgrade");
    let ledger = ledger_text(&fixture);
    assert!(
        ledger.contains(&format!("target = \"{build}\"")),
        "{ledger}"
    );
}

/// **The staged release's verdict decides.** A release whose own check
/// blocks is refused with exit 9 and its report, though the build running
/// `install` finds the same installation ready; nothing reaches the
/// destination and no transition is prepared.
#[test]
fn a_release_whose_own_check_blocks_is_refused_though_the_installer_passes() {
    let fixture = Fixture::new("install-staged-blocks");
    let signers = Signers::new();
    let bin = fixture.sandbox.work_dir().join("bin");
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    activated(&fixture, &[("notes", &notes)], "0.50.0+aaaaaaaa");
    let ledger = ledger_text(&fixture);
    let own = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["serve", "--check", "--format", "json"])
        .wait()
        .unwrap();
    assert_eq!(own.status, RunStatus::Exited(0), "{}", own.stdout_text());

    // A release whose readers block what this build's accept.
    let binary = fixture.binary.display();
    let strict = format!(
        "#!/bin/sh\nexport {BUILD_IDENTITY}='{}'\nif [ \"$1 $2\" = 'serve --check' ]; then\n    \
         '{binary}' \"$@\" | sed 's/\"verdict\": \"[a-z_]*\"/\"verdict\": \"blocked\"/'\n    \
         exit 9\nfi\nexec '{binary}' \"$@\"\n",
        build_of("0.51.0")
    );
    let release = publish_with(
        &fixture,
        &signers.stable,
        "0.51.0",
        strict.as_bytes(),
        |_| {},
    );
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap()],
        9,
    );
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "install/blocked", "{refused}");
    let detail = &refused["error"]["detail"];
    assert_eq!(detail["verdict"], "blocked", "{refused}");
    assert_eq!(detail["target"]["identity"], build_of("0.51.0").as_str());
    assert!(!bin.join("norn").exists());
    assert!(staged_leftovers(&bin).is_empty());
    assert_eq!(ledger_text(&fixture), ledger);
    assert!(!installations(&fixture).exists());
}

/// **An executable that is not its manifest's build, or cannot check,
/// installs nothing.** One that reports another build than the signed
/// manifest names is refused with exit 10; one that gives no report is
/// refused with exit 9 and what it said. Neither reaches the destination,
/// and no transition is prepared.
#[test]
fn a_staged_executable_that_is_another_build_or_cannot_check_installs_nothing() {
    let fixture = Fixture::new("install-staged-other");
    let signers = Signers::new();
    let bin = fixture.sandbox.work_dir().join("bin");
    let bin_dir = bin.to_str().unwrap();
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    activated(&fixture, &[("notes", &notes)], "0.50.0+aaaaaaaa");
    let ledger = ledger_text(&fixture);

    // The binary under test as itself: a development build, not 0.51.0's.
    let other = format!("#!/bin/sh\nexec '{}' \"$@\"\n", fixture.binary.display());
    let release = publish_with(
        &fixture,
        &signers.stable,
        "0.51.0",
        other.as_bytes(),
        |_| {},
    );
    let out = install(&fixture, &signers, &release, &["--bin-dir", bin_dir], 10);
    let refused = refusal(&out);
    assert_eq!(
        refused["error"]["code"], "install/build-mismatch",
        "{refused}"
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&build_of("0.51.0")),
        "{refused}"
    );

    let broken = "#!/bin/sh\necho 'unknown command serve' >&2\nexit 3\n";
    let release = publish_with(
        &fixture,
        &signers.stable,
        "0.52.0",
        broken.as_bytes(),
        |_| {},
    );
    let out = install(&fixture, &signers, &release, &["--bin-dir", bin_dir], 9);
    let refused = refusal(&out);
    assert_eq!(
        refused["error"]["code"], "install/check-failed",
        "{refused}"
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown command serve"),
        "{refused}"
    );

    assert!(!bin.join("norn").exists());
    assert!(staged_leftovers(&bin).is_empty());
    assert_eq!(ledger_text(&fixture), ledger);
    assert!(!installations(&fixture).exists());
}

/// **A vault opened between the check and the preparation.** Another build's
/// host opens the vault after the staged check reported it, standing here in
/// the release's own script: the preparation finds the report stale and
/// refuses with exit 22, so the upgrade the check judged never becomes an
/// unconfirmed downgrade. Nothing is installed and no transition recorded.
#[test]
fn a_vault_opened_after_the_check_makes_the_report_stale() {
    let fixture = Fixture::new("install-opened-between");
    let signers = Signers::new();
    let bin = fixture.sandbox.work_dir().join("bin");
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    activated(&fixture, &[("notes", &notes)], "0.53.0+aaaaaaaa");
    let opened = fixture.sandbox.work_dir().join("opened.toml");
    std::fs::write(&opened, ledger_text(&fixture)).unwrap();
    activated(&fixture, &[("notes", &notes)], "0.50.0+aaaaaaaa");
    let ledger = fixture.config_dir().join("transitions.toml");

    let binary = fixture.binary.display();
    let opening = format!(
        "#!/bin/sh\nexport {BUILD_IDENTITY}='{}'\nif [ \"$1 $2\" = 'serve --check' ]; then\n    \
         '{binary}' \"$@\"\n    status=$?\n    cat '{}' > '{}'\n    exit $status\nfi\n\
         exec '{binary}' \"$@\"\n",
        build_of("0.51.0"),
        opened.display(),
        ledger.display()
    );
    let release = publish_with(
        &fixture,
        &signers.stable,
        "0.51.0",
        opening.as_bytes(),
        |_| {},
    );
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap()],
        22,
    );
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "serve/report-stale", "{refused}");
    assert!(!bin.join("norn").exists());
    assert!(!ledger_text(&fixture).contains("pending"));
}

/// **A preparation stopped by a signal has an unknown outcome.** The staged
/// release's preparation runs, then a signal ends it: whether it recorded the
/// transition is not known, so the install exits 7 and says to check `vault
/// status`; nothing is replaced.
#[test]
fn a_preparation_ended_by_a_signal_is_an_unknown_outcome() {
    let fixture = Fixture::new("install-prepare-signal");
    let signers = Signers::new();
    let bin = fixture.sandbox.work_dir().join("bin");
    let notes = a_vault(&fixture, "notes");
    registered(&fixture, &[("notes", &notes)]);
    activated(&fixture, &[("notes", &notes)], "0.50.0+aaaaaaaa");

    let binary = fixture.binary.display();
    let killed = format!(
        "#!/bin/sh\nexport {BUILD_IDENTITY}='{}'\nif [ \"$1 $2\" = 'serve --prepare' ]; then\n    \
         '{binary}' \"$@\"\n    kill -KILL $$\nfi\nexec '{binary}' \"$@\"\n",
        build_of("0.51.0")
    );
    let release = publish_with(
        &fixture,
        &signers.stable,
        "0.51.0",
        killed.as_bytes(),
        |_| {},
    );
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap()],
        7,
    );
    let refused = refusal(&out);
    assert_eq!(
        refused["error"]["code"], "serve/outcome-unknown",
        "{refused}"
    );
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("norn vault status"), "{message}");
    assert!(!bin.join("norn").exists());
    assert!(!installations(&fixture).exists());
}

/// **A running host keeps its build until restarted.** The install prepares
/// through it and says the change is pending its activation; the host keeps
/// serving.
#[test]
fn a_running_host_gets_pending_activation_advice() {
    let (fixture, served, port, bearer) = host("install-running", "");
    let signers = Signers::new();
    let notes = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    let release = publish(&fixture, &signers, "0.51.0");
    let bin = fixture.sandbox.work_dir().join("bin");
    let port_text = port.to_string();
    let out = install(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap(), "--port", &port_text],
        0,
    );
    let installed = report(&out);
    assert_eq!(
        installed["transition"]["records"][0]["name"], "notes",
        "{installed}"
    );
    let host = &installed["host"];
    assert_eq!(host["launch"], "explicit", "{installed}");
    let advice = host["advice"].as_str().unwrap();
    assert!(advice.contains("pending its activation"), "{advice}");
    assert!(
        advice.contains(&format!("0.51.0+{}", &SOURCE[..8])),
        "{advice}"
    );
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_ok(),
        "the host stopped"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **GitHub Actions.** With `--github-actions` the directory is appended to
/// `GITHUB_PATH` once, and a later step, whose `PATH` the runner prefixes
/// with those lines, runs the installed copy even where another `norn` comes
/// first on the original `PATH`; the shadowing is reported.
#[test]
fn a_later_github_actions_step_resolves_the_installed_copy() {
    let fixture = Fixture::new("install-actions");
    let signers = Signers::new();
    let release = publish(&fixture, &signers, "0.51.0");
    let work = fixture.sandbox.work_dir();
    let bin = work.join("tool cache/norn bin");
    let shadow = work.join("shadow");
    std::fs::create_dir_all(&shadow).unwrap();
    std::fs::write(shadow.join("norn"), "#!/bin/sh\necho shadow\n").unwrap();
    std::fs::set_permissions(shadow.join("norn"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let github_path = work.join("github_path");
    std::fs::write(&github_path, "").unwrap();
    let path = format!(
        "{}:{}",
        shadow.display(),
        fixture.sandbox.environment()["PATH"].to_string_lossy()
    );
    let out = install_in(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap(), "--github-actions"],
        0,
        &[
            ("GITHUB_PATH", github_path.to_str().unwrap()),
            ("PATH", &path),
        ],
    );
    let installed = report(&out);
    assert_eq!(installed["github_path"], bin.to_str().unwrap());
    assert_eq!(
        installed["path"]["shadowed_by"],
        shadow.join("norn").to_str().unwrap()
    );
    let lines = std::fs::read_to_string(&github_path).unwrap();
    assert_eq!(lines, format!("{}\n", bin.display()));

    // The runner prepends each line, latest first, for the next step.
    let mut next_path: Vec<String> = lines.lines().rev().map(str::to_owned).collect();
    next_path.push(path.clone());
    let step = Command::new("sh")
        .args(["-c", "command -v norn && norn"])
        .env_clear()
        .env("PATH", next_path.join(":"))
        .output()
        .unwrap();
    let text = String::from_utf8(step.stdout).unwrap();
    assert_eq!(
        text,
        format!("{}\nnorn release 0.51.0\n", bin.join("norn").display())
    );

    let out = install_in(
        &fixture,
        &signers,
        &release,
        &["--bin-dir", bin.to_str().unwrap()],
        0,
        &[("GITHUB_PATH", github_path.to_str().unwrap())],
    );
    assert!(report(&out).get("github_path").is_none());
    assert_eq!(std::fs::read_to_string(&github_path).unwrap(), lines);
    install_in(&fixture, &signers, &release, &["--github-actions"], 2, &[]);
}

/// The launcher, from a copy of its distribution with this case's pins, with
/// a `curl` that serves the case's release directory and logs every URL.
pub(super) struct Launcher {
    script: PathBuf,
    stubs: PathBuf,
    pub(super) log: PathBuf,
}

impl Launcher {
    pub(super) fn new(fixture: &Fixture, signers: &Signers, latest: &str) -> Launcher {
        let work = fixture.sandbox.work_dir();
        let dist = work.join("dist");
        let trust = dist.join("trust");
        std::fs::create_dir_all(&trust).unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for name in ["install.sh", "bootstrap-verify.sh"] {
            std::fs::copy(repo.join("scripts/release").join(name), dist.join(name)).unwrap();
        }
        for (class, id) in [("stable", &signers.stable), ("nightly", &signers.nightly)] {
            std::fs::write(
                trust.join(format!("{class}.allowed_signers")),
                format!("norn-{class} namespaces=\"{NAMESPACE}\" {}\n", id.line),
            )
            .unwrap();
        }
        std::fs::write(trust.join("revoked_keys"), "").unwrap();
        let stubs = work.join("stubs");
        std::fs::create_dir_all(&stubs).unwrap();
        let log = work.join("curl.log");
        let releases = work.join("releases");
        let curl = format!(
            r#"#!/bin/sh
out='' write=''
while [ $# -gt 0 ]; do
    case $1 in
        -o) out=$2; shift 2 ;;
        -w) write=$2; shift 2 ;;
        -*) shift ;;
        *) url=$1; shift ;;
    esac
done
echo "$url" >> '{log}'
origin=https://github.com/dbtlr/norn/releases
case $url in
    "$origin/latest") printf '%s' "$origin/tag/v{latest}" ;;
    "$origin/download/"*)
        file='{releases}'/${{url#"$origin/download/"}}
        [ -f "$file" ] || exit 22
        # Read before writing like curl. GNU cat can attempt another file
        # copy at EOF and hit the size limit even for an exact fit.
        dd if="$file" of="$out" bs=65536 2>/dev/null || exit $?
        case $file in *.tar.xz) echo received >> '{log}' ;; esac ;;
    *) exit 6 ;;
esac
"#,
            log = log.display(),
            releases = releases.display(),
        );
        std::fs::write(stubs.join("curl"), curl).unwrap();
        std::fs::set_permissions(stubs.join("curl"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        Launcher {
            script: dist.join("install.sh"),
            stubs,
            log,
        }
    }

    pub(super) fn run(
        &self,
        fixture: &Fixture,
        signers: &Signers,
        args: &[&str],
        exit: i32,
    ) -> Outcome {
        // The stub shares the archive download's file size limit. Keep
        // one invocation's trace so a tiny fixture can log its URLs.
        std::fs::write(&self.log, "").unwrap();
        let path = format!(
            "{}:{}",
            self.stubs.display(),
            fixture.sandbox.environment()["PATH"].to_string_lossy()
        );
        let out = Run::new(&fixture.sandbox, "sh")
            .arg(&self.script)
            .args(args)
            .env("PATH", path)
            .env("NORN_TEST_TRUST_ROOTS", signers.roots())
            .wait()
            .unwrap();
        assert_eq!(
            out.status,
            RunStatus::Exited(exit),
            "{args:?}: {} {}",
            out.stdout_text(),
            out.stderr_text()
        );
        out
    }
}

/// The executable a launcher release of `version` carries: it hands its
/// arguments to the binary under test running as the release's build, and
/// leaves a marker whenever it runs.
pub(super) fn agent(fixture: &Fixture, marker: &Path, version: &str) -> Vec<u8> {
    format!(
        "#!/bin/sh\necho ran >> '{}'\n{BUILD_IDENTITY}='{}' exec '{}' \"$@\"\n",
        marker.display(),
        build_of(version),
        fixture.binary.display()
    )
    .into_bytes()
}

/// **The one-time installer.** It resolves the latest stable release from
/// the origin, verifies it with the bootstrap verifier, and hands over to the
/// release's own executable, which installs it at a path with spaces. A
/// release the bootstrap verifier refuses is never extracted or run.
#[test]
fn the_launcher_verifies_before_it_runs_anything_and_installs_the_latest_stable() {
    let fixture = Fixture::new("install-launcher");
    lived_in(&fixture);
    let signers = Signers::new();
    let marker = fixture.sandbox.work_dir().join("agent-ran");
    let release = publish_with(
        &fixture,
        &signers.stable,
        "0.51.0",
        &agent(&fixture, &marker, "0.51.0"),
        |_| {},
    );
    let launcher = Launcher::new(&fixture, &signers, "0.51.0");
    let bin = fixture.sandbox.work_dir().join("my tools");
    let before = untouchable(&fixture);

    let out = launcher.run(&fixture, &signers, &["--bin-dir", bin.to_str().unwrap()], 0);
    assert!(
        out.stdout_text()
            .contains("Installed norn 0.51.0 (stable)\n\ndestination  "),
        "{}",
        out.stdout_text()
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), release.executable);
    let log = std::fs::read_to_string(&launcher.log).unwrap();
    assert!(
        log.starts_with("https://github.com/dbtlr/norn/releases/latest\n"),
        "{log}"
    );
    assert!(!log.contains("nightly"), "{log}");
    assert_eq!(untouchable(&fixture), before);

    // Signed by a key no pin names: refused before the archive is opened.
    std::fs::remove_file(&marker).unwrap();
    let stranger = Identity::new();
    publish_with(
        &fixture,
        &stranger,
        "0.52.0",
        &agent(&fixture, &marker, "0.52.0"),
        |_| {},
    );
    let out = launcher.run(
        &fixture,
        &signers,
        &["--version", "0.52.0", "--bin-dir", bin.to_str().unwrap()],
        10,
    );
    assert!(
        out.stderr_text().contains("refused"),
        "{}",
        out.stderr_text()
    );
    assert!(!marker.exists(), "an unverified executable ran");
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), release.executable);
}
