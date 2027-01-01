//! `norn self-update` as real processes over a fixture release origin.
//!
//! The origin is a listing file in the case's sandbox, in the shape the
//! GitHub API gives, whose assets are `file:` URLs into the case's release
//! directories; the test build reads it through `NORN_TEST_RELEASE_SOURCE`
//! (the `test-roots` feature) and fetches it with the system `curl`, which
//! that build lets fetch nothing but `file:` URLs. No network, production
//! root or real installation is involved.
//!
//! Each release carries a small script as its `norn`: it runs the binary
//! under test as the release's own build (`NORN_TEST_BUILD_IDENTITY`) and
//! names itself as the path that binary runs from (`NORN_TEST_CURRENT_EXE`),
//! so the installed copy updating itself is the copy the receipt names, and
//! two releases are two real builds by identity: each checks, prepares,
//! serves and answers as itself.
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;

use norn_testkit::process::{Outcome, Run, RunStatus};

use super::install_cli::{
    BUILD_IDENTITY, Launcher, Release, SOURCE, Signers, activated, agent, build_of, install,
    installations, listing, publish_with, refusal, registered, report, sign_archive, tree,
};
use super::*;

/// The variable a test build takes the path it runs from from.
const CURRENT_EXE: &str = "NORN_TEST_CURRENT_EXE";

/// The script a release installs for these cases: every command runs the
/// binary under test as the release's build, from the script's own path.
fn updater(fixture: &Fixture, version: &str) -> Vec<u8> {
    format!(
        "#!/bin/sh\n{CURRENT_EXE}=\"$0\" {BUILD_IDENTITY}='{}' exec '{}' \"$@\"\n",
        build_of(version),
        fixture.binary.display()
    )
    .into_bytes()
}

fn release(fixture: &Fixture, signers: &Signers, version: &str) -> Release {
    publish_with(
        fixture,
        signers.for_version(version),
        version,
        &updater(fixture, version),
        |_| {},
    )
}

/// A case: its fixture, signers, and the managed copy's directory.
struct Case {
    fixture: Fixture,
    signers: Signers,
    bin: PathBuf,
}

impl Case {
    fn new(label: &str) -> Case {
        let fixture = Fixture::new(label);
        let bin = fixture.sandbox.work_dir().join("my bin");
        Case {
            fixture,
            signers: Signers::new(),
            bin,
        }
    }

    fn release(&self, version: &str) -> Release {
        release(&self.fixture, &self.signers, version)
    }

    fn copy(&self) -> PathBuf {
        self.bin.join("norn")
    }

    /// Install `release` as the managed copy with `norn install`.
    fn install(&self, release: &Release) {
        install(
            &self.fixture,
            &self.signers,
            release,
            &["--bin-dir", self.bin.to_str().unwrap()],
            0,
        );
    }

    /// `<program> self-update ARGS --format json`, exiting `exit`.
    fn run_as(&self, program: &Path, args: &[&str], exit: i32) -> Outcome {
        let out = Run::new(&self.fixture.sandbox, program)
            .env("NORN_TEST_TRUST_ROOTS", self.signers.roots())
            .env(
                super::install_cli::RELEASE_SOURCE,
                super::install_cli::listing_url(&self.fixture),
            )
            .arg("self-update")
            .args(args)
            .args(["--format", "json"])
            .wait()
            .unwrap();
        assert_eq!(
            out.status,
            RunStatus::Exited(exit),
            "self-update {args:?}: {} {}",
            out.stdout_text(),
            out.stderr_text()
        );
        out
    }

    /// The managed copy's `self-update ARGS`, exiting `exit`.
    fn update(&self, args: &[&str], exit: i32) -> Outcome {
        self.run_as(&self.copy(), args, exit)
    }

    fn installed(&self) -> Vec<u8> {
        std::fs::read(self.copy()).unwrap()
    }

    fn receipts(&self) -> String {
        std::fs::read_to_string(installations(&self.fixture)).unwrap()
    }
}

/// Try the same signed release through all three entry points. The marker
/// catches even the launcher running the agent to ask it to install itself.
fn refuse_archive(case: &Case, release: &Release, marker: &Path, reason: &str) -> Launcher {
    let original = case.installed();
    let receipts = case.receipts();
    let bin = case.bin.to_str().unwrap();
    let unchanged = |out: &Outcome| {
        assert!(!marker.exists(), "the refused executable ran");
        assert_eq!(case.installed(), original);
        assert_eq!(case.receipts(), receipts);
        assert!(
            out.stderr_text().contains(reason) || out.stdout_text().contains(reason),
            "{} {}",
            out.stderr_text(),
            out.stdout_text()
        );
    };

    unchanged(&install(
        &case.fixture,
        &case.signers,
        release,
        &["--bin-dir", bin],
        10,
    ));
    listing(&case.fixture, &[release]);
    unchanged(&case.update(&[], 10));
    let launcher = Launcher::new(&case.fixture, &case.signers, &release.version);
    unchanged(&launcher.run(&case.fixture, &case.signers, &["--bin-dir", bin], 10));
    launcher
}

const ARCHIVE_LIMIT: u64 = 64 << 20;
const MEMBER_LIMIT: u64 = 128 << 20;

/// Keep the real script or XZ stream as a prefix. XZ accepts zero padding
/// in multiples of four, so the exact archive limit is still a valid XZ file.
#[allow(clippy::disallowed_types)] // Sparse files inside the disposable release.
fn pad_to(path: &Path, length: u64) {
    std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap()
        .set_len(length)
        .unwrap();
}

#[test]
fn an_oversized_member_refuses_the_whole_release_before_the_agent_runs() {
    let case = Case::new("oversized-member");
    case.install(&case.release("0.51.0"));
    let marker = case.fixture.sandbox.work_dir().join("ran");
    // The fixture sorts names, so norn.1 also checks a member that comes
    // after the executable.
    for (version, name) in [
        ("0.52.0", "LICENSE"),
        ("0.53.0", "norn"),
        ("0.54.0", "norn.1"),
    ] {
        let release = publish_with(
            &case.fixture,
            &case.signers.stable,
            version,
            &agent(&case.fixture, &marker, version),
            |dir| pad_to(&dir.join(name), MEMBER_LIMIT + 1),
        );
        refuse_archive(&case, &release, &marker, "134217728");
    }
}

#[test]
fn both_archive_limits_are_inclusive_for_install_bootstrap_and_update() {
    let case = Case::new("archive-at-limits");
    case.install(&case.release("0.51.0"));
    let version = "0.52.0";
    let release = publish_with(
        &case.fixture,
        &case.signers.stable,
        version,
        &updater(&case.fixture, version),
        |dir| pad_to(&dir.join("norn.1"), MEMBER_LIMIT),
    );
    pad_to(&release.archive(), ARCHIVE_LIMIT);
    sign_archive(&release, &case.signers.stable);
    listing(&case.fixture, &[&release]);
    assert_eq!(report(&case.update(&[], 0))["outcome"], "updated");
    assert_eq!(case.installed(), release.executable);
    let launcher = Launcher::new(&case.fixture, &case.signers, version);
    let bin = case.fixture.sandbox.work_dir().join("bootstrap");
    launcher.run(
        &case.fixture,
        &case.signers,
        &["--bin-dir", bin.to_str().unwrap()],
        0,
    );
    assert_eq!(std::fs::read(bin.join("norn")).unwrap(), release.executable);
}

#[test]
fn a_signed_length_over_the_limit_refuses_before_reading_the_archive() {
    let case = Case::new("oversized-archive");
    case.install(&case.release("0.51.0"));
    let marker = case.fixture.sandbox.work_dir().join("ran");
    let version = "0.52.0";
    let release = publish_with(
        &case.fixture,
        &case.signers.stable,
        version,
        &agent(&case.fixture, &marker, version),
        |_| {},
    );
    pad_to(&release.archive(), ARCHIVE_LIMIT + 1);
    sign_archive(&release, &case.signers.stable);
    let launcher = refuse_archive(&case, &release, &marker, "67108864");
    assert!(
        !std::fs::read_to_string(launcher.log)
            .unwrap()
            .contains(".tar.xz")
    );

    // The same refusal must win over a missing local file or failed fetch.
    std::fs::remove_file(release.archive()).unwrap();
    install(&case.fixture, &case.signers, &release, &[], 10);
    case.update(&[], 10);
}

#[test]
fn the_exact_length_and_digest_still_have_to_match_the_signed_record() {
    let case = Case::new("signed-archive");
    case.install(&case.release("0.51.0"));
    let marker = case.fixture.sandbox.work_dir().join("ran");
    let version = "0.52.0";
    let release = publish_with(
        &case.fixture,
        &case.signers.stable,
        version,
        &agent(&case.fixture, &marker, version),
        |_| {},
    );
    // Align with the shell file limit. Even if the file on disk has the
    // exact signed bytes after truncation, a failed download must refuse.
    pad_to(&release.archive(), 4096);
    sign_archive(&release, &case.signers.stable);
    pad_to(&release.archive(), 4097);
    refuse_archive(&case, &release, &marker, "4096");

    let mut modified = std::fs::read(release.archive()).unwrap();
    modified.truncate(4096);
    modified[0] ^= 1;
    std::fs::write(release.archive(), modified).unwrap();
    refuse_archive(&case, &release, &marker, "archive digest");
}

/// A valid signed prefix followed by excess input. Keep the producer's
/// completion marker separate from the agent's execution marker: refusing
/// after buffering the entire stream would leave only the former.
#[test]
fn archive_readers_stop_the_producer_when_the_stream_exceeds_the_signed_length() {
    let case = Case::new("archive-stream");
    let fixture = &case.fixture;
    let work = fixture.sandbox.work_dir();
    let marker = work.join("ran");
    let received = work.join("received");
    case.install(&case.release("0.51.0"));
    let original = case.installed();
    let receipts = case.receipts();
    let version = "0.52.0";
    let release = publish_with(
        fixture,
        &case.signers.stable,
        version,
        &agent(fixture, &marker, version),
        |_| {},
    );
    // Never re-sign this growth. It also exceeds the capacity of a pipe.
    pad_to(&release.archive(), ARCHIVE_LIMIT + 1);
    let refused = |out: Outcome| {
        assert!(!received.exists(), "consumed the entire archive");
        assert_eq!(out.status, RunStatus::Exited(10), "{}", out.stderr_text());
        assert!(!marker.exists(), "ran the agent");
        assert_eq!(case.installed(), original);
        assert_eq!(case.receipts(), receipts);
    };
    let local = Run::new(&fixture.sandbox, "sh")
        .env("NORN_TEST_TRUST_ROOTS", case.signers.roots())
        .args([
            "-c",
            r#"file=$1; shift; (cat "$file" && : > received) | "$@""#,
            "install",
        ])
        .arg(release.archive())
        .arg(&fixture.binary)
        .args(["install", "--manifest"])
        .arg(release.manifest())
        .arg("--signature")
        .arg(release.signature())
        .args([
            "--archive",
            "/dev/stdin",
            "--release",
            version,
            "--target",
            super::install_cli::this_target(),
        ])
        .arg("--bin-dir")
        .arg(&case.bin)
        .wait()
        .unwrap();
    refused(local);

    // Emulate a curl that does not enforce --max-filesize on a stream
    // without a known length. Use the real curl for the other files.
    let path = &fixture.sandbox.environment()["PATH"];
    let curl = work.join("curl");
    std::fs::write(
        &curl,
        format!(
            r#"#!/bin/sh
for url do :; done
case $url in
    *.tar.xz) cat '{}' && : > received ;;
    *) PATH=${{PATH#*:}} exec curl "$@" ;;
esac
"#,
            release.archive().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let update = Run::new(&fixture.sandbox, case.copy())
        .env("NORN_TEST_TRUST_ROOTS", case.signers.roots())
        .env(
            super::install_cli::RELEASE_SOURCE,
            listing(fixture, &[&release]),
        )
        .env(
            "PATH",
            format!("{}:{}", work.display(), path.to_string_lossy()),
        )
        .arg("self-update")
        .wait()
        .unwrap();
    refused(update);

    let launcher = Launcher::new(fixture, &case.signers, version);
    refused(launcher.run(
        fixture,
        &case.signers,
        &["--bin-dir", case.bin.to_str().unwrap()],
        10,
    ));
    let log = std::fs::read_to_string(launcher.log).unwrap();
    assert!(!log.lines().any(|line| line == "received"), "{log}");
}

/// **Stable is the default, and an update takes the newest stable release
/// only.** `--check` reports the update and changes nothing; the update
/// installs the newest stable release, never a newer nightly; a second run
/// finds it current and changes nothing; an older release is never offered.
#[test]
fn a_stable_copy_takes_the_newest_stable_release_and_never_a_nightly() {
    let case = Case::new("self-update-stable");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    let nightly = case.release("0.53.0-nightly.20261217.1");
    let ancient = case.release("0.50.0");
    case.install(&old);
    listing(&case.fixture, &[&nightly, &newer, &old, &ancient]);

    let before = tree(&case.fixture.sandbox.root().join("config"));
    let checked = report(&case.update(&["--check"], 0));
    assert_eq!(checked["outcome"], "checked");
    assert_eq!(checked["copy"]["managed"], true);
    assert_eq!(checked["copy"]["release"], "0.51.0");
    assert_eq!(checked["preference"]["follows"], "stable");
    assert_eq!(checked["available"]["offer"], "update");
    assert_eq!(checked["available"]["release"], "0.52.0");
    assert_eq!(checked["search"]["manifests_fetched"], 1);
    assert_eq!(case.installed(), old.executable);
    assert_eq!(
        tree(&case.fixture.sandbox.root().join("config")),
        before,
        "--check changed a file"
    );

    let updated = report(&case.update(&[], 0));
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(updated["replaced"]["release"], "0.51.0");
    assert_eq!(case.installed(), newer.executable);
    assert!(case.receipts().contains("release = \"0.52.0\""));
    assert!(
        !case.receipts().contains("preference"),
        "{}",
        case.receipts()
    );

    let again = report(&case.update(&[], 0));
    assert_eq!(again["outcome"], "unchanged");
    assert_eq!(again["available"]["offer"], "current");
    assert_eq!(case.installed(), newer.executable);
}

/// **A nightly preference is recorded once and persists.** `--check
/// --channel nightly` records nothing; `--channel nightly` records the
/// preference and takes the newest nightly; a later stable release newer
/// than every nightly is taken without losing the preference.
#[test]
fn a_nightly_preference_takes_the_newest_nightly_and_a_newer_stable() {
    let case = Case::new("self-update-nightly");
    let stable = case.release("0.51.0");
    let early = case.release("0.52.0-nightly.20261216.1");
    let late = case.release("0.52.0-nightly.20261217.2");
    case.install(&stable);
    listing(&case.fixture, &[&late, &early, &stable]);

    let checked = report(&case.update(&["--check", "--channel", "nightly"], 0));
    assert_eq!(checked["preference"]["follows"], "nightly");
    assert_eq!(checked["preference"]["recorded"], false);
    assert_eq!(checked["available"]["release"], "0.52.0-nightly.20261217.2");
    assert!(!case.receipts().contains("preference"));

    let updated = report(&case.update(&["--channel", "nightly"], 0));
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(updated["preference"]["recorded"], true);
    assert_eq!(case.installed(), late.executable);
    assert!(case.receipts().contains("preference = \"nightly\""));

    // The final release outranks its nightlies, and the preference stays.
    let final_release = case.release("0.52.0");
    listing(&case.fixture, &[&final_release, &late, &early, &stable]);
    let updated = report(&case.update(&[], 0));
    assert_eq!(updated["available"]["release"], "0.52.0", "{updated}");
    assert_eq!(updated["preference"]["follows"], "nightly");
    assert_eq!(case.installed(), final_release.executable);
    assert!(case.receipts().contains("preference = \"nightly\""));
    assert!(case.receipts().contains("class = \"stable\""));
}

/// **The return to stable.** `--channel stable` on a nightly copy records
/// the preference at once and refuses the downgrade until
/// `--confirm-downgrade` names the latest stable release, showing both
/// versions and the command; no generic approval downgrades. A retry with
/// the preference already stable is offered again; a confirmation the origin
/// has since moved past is stale and refused; the current one installs it.
#[test]
fn the_stable_return_records_the_preference_and_needs_its_exact_confirmation() {
    let case = Case::new("self-update-stable-return");
    let stable = case.release("0.51.0");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    listing(&case.fixture, &[&nightly, &stable]);
    case.update(&["--channel", "nightly"], 0);

    let out = case.update(&["--channel", "stable"], 22);
    let refused = refusal(&out);
    assert_eq!(
        refused["error"]["code"],
        "self-update/downgrade-unconfirmed"
    );
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(
            "Returning to the latest stable release 0.51.0 from 0.52.0-nightly.20261217.1"
        ),
        "{message}"
    );
    let program = case.copy().to_str().unwrap().to_owned();
    assert!(
        message.contains(&format!(
            "run '{program}' self-update --confirm-downgrade 0.51.0."
        )),
        "{message}"
    );
    assert_eq!(
        case.installed(),
        nightly.executable,
        "declined, not replaced"
    );
    assert!(case.receipts().contains("preference = \"stable\""));

    // No approval but the exact confirmation downgrades.
    for generic in [
        &["--allow-offline"][..],
        &["--approve-regeneration", "notes"],
        &["--confirm-downgrade", "0.50.0"],
    ] {
        let out = case.update(generic, 22);
        assert_eq!(
            refusal(&out)["error"]["code"],
            "self-update/downgrade-unconfirmed",
            "{generic:?}"
        );
        assert_eq!(case.installed(), nightly.executable, "{generic:?}");
    }
    let checked = report(&case.update(&["--check"], 0));
    assert_eq!(checked["available"]["offer"], "stable_return");

    // The origin moves on: the reviewed version is stale.
    let patched = case.release("0.51.1");
    listing(&case.fixture, &[&nightly, &patched, &stable]);
    let out = case.update(&["--confirm-downgrade", "0.51.0"], 22);
    let message = refusal(&out)["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        message.contains("--confirm-downgrade names 0.51.0, and the selected release is 0.51.1"),
        "{message}"
    );
    assert_eq!(case.installed(), nightly.executable);

    let returned = report(&case.update(&["--confirm-downgrade", "0.51.1"], 0));
    assert_eq!(returned["outcome"], "updated", "{returned}");
    assert_eq!(returned["available"]["offer"], "stable_return");
    assert_eq!(case.installed(), patched.executable);
    assert!(case.receipts().contains("preference = \"stable\""));
}

/// **A return to stable through `norn install` records stable.** A nightly
/// copy that the installer returns to the latest stable release, verified
/// and confirmed, follows stable afterwards: the next `self-update` keeps it
/// on stable rather than taking the nightly again.
#[test]
fn a_stable_return_through_the_installer_records_the_stable_preference() {
    let case = Case::new("self-update-installer-return");
    let stable = case.release("0.51.0");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    listing(&case.fixture, &[&nightly, &stable]);
    case.update(&["--channel", "nightly"], 0);

    install(
        &case.fixture,
        &case.signers,
        &stable,
        &[
            "--bin-dir",
            case.bin.to_str().unwrap(),
            "--latest",
            "--confirm-downgrade",
            "0.51.0",
        ],
        0,
    );
    assert_eq!(case.installed(), stable.executable);
    assert!(
        case.receipts().contains("preference = \"stable\""),
        "{}",
        case.receipts()
    );

    let next = report(&case.update(&[], 0));
    assert_eq!(next["preference"]["follows"], "stable", "{next}");
    assert_eq!(next["outcome"], "unchanged", "{next}");
    assert_eq!(case.installed(), stable.executable);
}

/// **An interrupted return to stable through `norn install` is recovered
/// with the stable preference.** With the stable copy in place, the nightly
/// receipt and preference still recorded and the replacement recorded with
/// the preference it commits, the next run completes the receipt and records
/// stable, so a flagless `self-update` stays on stable rather than taking a
/// newer nightly.
#[test]
fn an_interrupted_stable_return_through_the_installer_is_recovered_on_stable() {
    let case = Case::new("self-update-installer-return-interrupted");
    let stable = case.release("0.51.0");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    listing(&case.fixture, &[&nightly, &stable]);
    case.update(&["--channel", "nightly"], 0);
    let before = case.receipts();
    assert!(before.contains("preference = \"nightly\""), "{before}");
    install(
        &case.fixture,
        &case.signers,
        &stable,
        &[
            "--bin-dir",
            case.bin.to_str().unwrap(),
            "--latest",
            "--confirm-downgrade",
            "0.51.0",
        ],
        0,
    );
    assert_eq!(case.installed(), stable.executable);

    // As if the return stopped after the rename, before the receipt: the
    // nightly receipt and preference, and the replacement to the stable copy
    // recorded with the preference it commits.
    let returned = case.receipts();
    let table = &returned[returned.find("[copies.").unwrap()..];
    let new_keys = &table[table.find('\n').unwrap() + 1..];
    assert!(new_keys.contains("preference = \"stable\""), "{new_keys}");
    let digest = |text: &str| {
        let at = text.find("sha256 = \"").unwrap() + "sha256 = \"".len();
        text[at..at + 64].to_owned()
    };
    let interrupted = format!(
        "{before}\n[copies.\"{}\".replacing]\nfrom_sha256 = \"{}\"\n{new_keys}",
        case.copy().display(),
        digest(&before)
    );
    std::fs::write(installations(&case.fixture), &interrupted).unwrap();

    let newer = case.release("0.52.0-nightly.20261218.1");
    listing(&case.fixture, &[&newer, &nightly, &stable]);
    let resumed = report(&case.update(&[], 0));
    assert_eq!(
        resumed["recovered"],
        "An interrupted installation had put release 0.51.0 in place; its receipt is now \
         written.",
        "{resumed}"
    );
    assert_eq!(resumed["preference"]["follows"], "stable", "{resumed}");
    assert_eq!(resumed["outcome"], "unchanged", "{resumed}");
    assert_eq!(case.installed(), stable.executable);
    let receipts = case.receipts();
    assert!(receipts.contains("preference = \"stable\""), "{receipts}");
    assert!(!receipts.contains("replacing"), "{receipts}");
}

/// **A refused return through `norn install` records nothing.** A confirmed
/// return to the latest stable release that its preparation refuses (an
/// unavailable root, without `--allow-offline`) leaves the nightly copy and
/// its receipt as they were, the preference included; into a fresh
/// directory it installs nothing and records no entry for it.
#[test]
fn a_refused_stable_return_through_the_installer_records_no_preference() {
    let case = Case::new("self-update-installer-refused-return");
    let stable = case.release("0.51.0");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    listing(&case.fixture, &[&nightly, &stable]);
    let away = case.fixture.sandbox.work_dir().join("unmounted");
    registered(&case.fixture, &[("away", &away)]);
    activated(
        &case.fixture,
        &[("away", &away)],
        &build_of(&nightly.version),
    );
    let before = case.receipts();
    let fresh = case.fixture.sandbox.work_dir().join("fresh");

    for bin_dir in [&case.bin, &fresh] {
        let out = install(
            &case.fixture,
            &case.signers,
            &stable,
            &[
                "--bin-dir",
                bin_dir.to_str().unwrap(),
                "--latest",
                "--confirm-downgrade",
                "0.51.0",
            ],
            22,
        );
        assert_eq!(
            refusal(&out)["error"]["code"],
            "host/transition-unapproved",
            "{}",
            out.stderr_text()
        );
        assert_eq!(case.receipts(), before, "{}", bin_dir.display());
    }
    assert_eq!(case.installed(), nightly.executable);
    assert!(!fresh.join("norn").exists());
}

/// **`--check --channel stable` advises a command that offers the return.**
/// On a nightly copy whose recorded preference is nightly, the check finds
/// the return only under the requested preference, so the advised command
/// carries it: run as advised, it reviews the return rather than following
/// the nightly preference to "unchanged".
#[test]
fn a_checked_stable_return_advises_the_command_that_offers_it() {
    let case = Case::new("self-update-check-advice");
    let stable = case.release("0.51.0");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    listing(&case.fixture, &[&nightly, &stable]);
    case.update(&["--channel", "nightly"], 0);

    let checked = report(&case.update(&["--check", "--channel", "stable"], 0));
    assert_eq!(checked["available"]["offer"], "stable_return", "{checked}");
    let advice = checked["advice"].as_str().unwrap();
    let program = case.copy().to_str().unwrap().to_owned();
    let lead = format!(
        "Returning to the latest stable release 0.51.0 is a downgrade; run '{program}' \
         self-update"
    );
    let advised = advice
        .strip_prefix(&lead)
        .and_then(|rest| rest.strip_suffix(" to review it."))
        .unwrap_or_else(|| panic!("{advice}"));
    let args: Vec<&str> = advised.split_whitespace().collect();

    let out = case.update(&args, 22);
    assert_eq!(
        refusal(&out)["error"]["code"],
        "self-update/downgrade-unconfirmed",
        "{args:?}"
    );
    assert_eq!(case.installed(), nightly.executable);
}

/// **Offline roots and regeneration keep their own approvals on a return.**
/// A confirmed return over a vault whose root is unavailable refuses without
/// `--allow-offline`, and goes through with it.
#[test]
fn a_stable_return_over_an_offline_root_needs_allow_offline() {
    let case = Case::new("self-update-offline");
    let stable = case.release("0.51.0");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    listing(&case.fixture, &[&nightly, &stable]);
    let away = case.fixture.sandbox.work_dir().join("unmounted");
    registered(&case.fixture, &[("away", &away)]);
    activated(
        &case.fixture,
        &[("away", &away)],
        &build_of(&nightly.version),
    );

    let out = case.update(
        &["--channel", "stable", "--confirm-downgrade", "0.51.0"],
        22,
    );
    assert_eq!(
        refusal(&out)["error"]["code"],
        "host/transition-unapproved",
        "{}",
        out.stderr_text()
    );
    assert_eq!(case.installed(), nightly.executable);
    let returned = report(&case.update(&["--confirm-downgrade", "0.51.0", "--allow-offline"], 0));
    assert_eq!(returned["outcome"], "updated", "{returned}");
    assert_eq!(case.installed(), stable.executable);
}

/// **Only a managed copy replaces itself.** A copy elsewhere with no
/// receipt, a managed path whose file changed, and a receipt for another
/// path all `--check` and get instructions, and refuse to replace with exit
/// 25 without recording a preference.
#[test]
fn an_unmanaged_changed_or_unrelated_copy_checks_but_never_replaces_itself() {
    let case = Case::new("self-update-unmanaged");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let receipts = case.receipts();

    // A copy of the managed executable in another directory: the receipt
    // names the original path only.
    let elsewhere = case.fixture.sandbox.work_dir().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let copied = elsewhere.join("norn");
    std::fs::copy(case.copy(), &copied).unwrap();
    std::fs::set_permissions(&copied, std::fs::Permissions::from_mode(0o755)).unwrap();
    let checked = report(&case.run_as(&copied, &["--check"], 0));
    assert_eq!(checked["copy"]["managed"], false);
    assert!(
        checked["copy"]["unmanaged"]
            .as_str()
            .unwrap()
            .contains("no receipt names its path"),
        "{checked}"
    );
    assert!(
        checked["advice"]
            .as_str()
            .unwrap()
            .contains("--replace-unmanaged --bin-dir"),
        "{checked}"
    );
    let out = case.run_as(&copied, &["--channel", "nightly"], 25);
    assert_eq!(refusal(&out)["error"]["code"], "self-update/unmanaged");
    assert_eq!(std::fs::read(&copied).unwrap(), old.executable);
    assert_eq!(case.receipts(), receipts, "nothing recorded for a copy");

    // The managed path, changed after its receipt was written.
    let mut changed = old.executable.clone();
    changed.extend_from_slice(b"# edited\n");
    std::fs::write(case.copy(), &changed).unwrap();
    let out = case.update(&[], 25);
    let message = refusal(&out)["error"]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        message.contains("the file has changed since its receipt was written"),
        "{message}"
    );
    assert_eq!(case.installed(), changed);
    assert_eq!(case.receipts(), receipts);
}

/// **A copy moved away during the update is not replaced.** The update
/// judges the managed copy before it downloads; when the copy is gone from
/// its path once the archive arrives, nothing is written there, no receipt
/// is recorded, and the moved copy is untouched.
#[test]
#[allow(clippy::disallowed_types)] // Harness scaffolding: the FIFO the download reads.
fn a_copy_moved_away_during_the_download_is_not_replaced() {
    let case = Case::new("self-update-moved-away");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let before = case.receipts();
    // The archive becomes a FIFO, so the download waits for this test.
    let archive = std::fs::read(newer.archive()).unwrap();
    std::fs::remove_file(newer.archive()).unwrap();
    let cpath = std::ffi::CString::new(newer.archive().as_os_str().as_bytes()).unwrap();
    // SAFETY: a live NUL-terminated path; no pointers are retained.
    assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
    let moved = case.bin.join("norn.moved-away");

    let out = Run::new(&case.fixture.sandbox, case.copy())
        .env("NORN_TEST_TRUST_ROOTS", case.signers.roots())
        .env(
            super::install_cli::RELEASE_SOURCE,
            super::install_cli::listing_url(&case.fixture),
        )
        .args(["self-update", "--format", "json"])
        .wait_controlled(|_| {
            // Opening for writing waits until the download opens it.
            let mut fifo = std::fs::OpenOptions::new()
                .write(true)
                .open(newer.archive())
                .unwrap();
            std::fs::rename(case.copy(), &moved).unwrap();
            std::io::Write::write_all(&mut fifo, &archive).unwrap();
        })
        .unwrap();
    assert_eq!(
        out.status,
        RunStatus::Exited(25),
        "{} {}",
        out.stdout_text(),
        out.stderr_text()
    );
    assert_eq!(
        refusal(&out)["error"]["code"],
        "self-update/unmanaged",
        "{}",
        out.stderr_text()
    );
    assert!(!case.copy().exists(), "a new copy was written");
    assert_eq!(std::fs::read(&moved).unwrap(), old.executable);
    assert_eq!(case.receipts(), before);
}

/// **A refusal after the preference was recorded says so.** With the
/// origin unreachable, `--channel stable` on a nightly copy records the
/// preference and its refusal names it; a run that records nothing says
/// nothing was changed.
#[test]
fn an_unreachable_origin_names_a_preference_recorded_in_the_same_run() {
    let case = Case::new("self-update-unreachable");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    case.install(&nightly);
    let message = |args: &[&str]| {
        let out = case.update(args, 1);
        let refused = refusal(&out);
        assert_eq!(refused["error"]["code"], "self-update/origin-unreachable");
        refused["error"]["message"].as_str().unwrap().to_owned()
    };

    let recorded = message(&["--channel", "stable"]);
    assert!(
        recorded.starts_with(
            "The release origin cannot be reached; the update preference is now stable, and \
             nothing else was changed: "
        ),
        "{recorded}"
    );
    assert!(case.receipts().contains("preference = \"stable\""));

    let unchanged = message(&[]);
    assert!(
        unchanged.starts_with("The release origin cannot be reached, and nothing was changed: "),
        "{unchanged}"
    );
}

/// **A refusal after the preference was recorded says so, whatever refused.**
/// With every listed release failing to authenticate, `--channel stable`
/// records stable and the untrusted refusal names it instead of saying
/// nothing changed.
#[test]
fn an_untrusted_refusal_names_a_preference_recorded_in_the_same_run() {
    let case = Case::new("self-update-untrusted-recorded");
    let nightly = case.release("0.52.0-nightly.20261217.1");
    let stable = case.release("0.51.0");
    case.install(&nightly);
    listing(&case.fixture, &[&stable]);
    let mut manifest = std::fs::read(stable.manifest()).unwrap();
    manifest.push(b'\n');
    std::fs::write(stable.manifest(), manifest).unwrap();

    let out = case.update(&["--channel", "stable"], 10);
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "self-update/untrusted");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with(
            "No release the preference takes authenticated; the update preference is now \
             stable, and nothing else was changed."
        ),
        "{message}"
    );
    assert!(case.receipts().contains("preference = \"stable\""));
}

#[test]
fn an_oversized_download_reports_the_saved_nightly_preference() {
    let case = Case::new("self-update-oversized-preference");
    case.install(&case.release("0.51.0"));
    let original = case.installed();
    let nightly = case.release("0.52.0-nightly.20261217.1");
    listing(&case.fixture, &[&nightly]);
    let archive = std::fs::read(nightly.archive()).unwrap();
    pad_to(&nightly.archive(), archive.len() as u64 + 4);

    let out = case.update(&["--channel", "nightly"], 10);
    let refused = refusal(&out);
    assert_eq!(refused["error"]["code"], "self-update/untrusted");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("the update preference is now nightly"),
        "{message}"
    );
    assert_eq!(case.installed(), original);
    assert!(case.receipts().contains("preference = \"nightly\""));

    std::fs::write(nightly.archive(), archive).unwrap();
    let updated = report(&case.update(&[], 0));
    assert_eq!(updated["outcome"], "updated");
    assert_eq!(updated["preference"]["follows"], "nightly");
    assert_eq!(updated["preference"]["recorded"], false);
}

/// **The text report after an update shows the release now installed, with
/// the bytes and builds the JSON form holds.** The same update runs twice from
/// one starting state, once in each form.
#[test]
fn the_text_report_of_an_update_shows_the_new_release_as_installed() {
    let case = Case::new("self-update-text");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let receipts = case.receipts();
    let json = report(&case.update(&[], 0));
    std::fs::write(case.copy(), &old.executable).unwrap();
    std::fs::write(installations(&case.fixture), receipts).unwrap();

    let out = Run::new(&case.fixture.sandbox, case.copy())
        .env("NORN_TEST_TRUST_ROOTS", case.signers.roots())
        .env(
            super::install_cli::RELEASE_SOURCE,
            super::install_cli::listing_url(&case.fixture),
        )
        .arg("self-update")
        .wait()
        .unwrap();
    assert_eq!(out.status, RunStatus::Exited(0), "{}", out.stderr_text());
    let text = out.stdout_text();
    let row = |label: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(label))
            .map(str::trim)
            .unwrap_or_else(|| panic!("no {label} row: {text}"))
            .to_owned()
    };
    assert!(
        text.starts_with("Updated norn 0.52.0\n\ndestination  "),
        "{text}"
    );
    assert_eq!(row("installed"), "0.52.0 (stable)", "{text}");
    assert_eq!(row("build"), json["available"]["build"], "{text}");
    assert_eq!(row("available build"), json["available"]["build"], "{text}");
    assert_eq!(row("SHA-256"), json["sha256"], "{text}");
    let words: Vec<&str> = text.split_whitespace().collect();
    let replaced = format!(
        "replaced managed release 0.51.0 (stable) build {} SHA-256 {}",
        json["copy"]["build"].as_str().unwrap(),
        json["replaced"]["sha256"].as_str().unwrap()
    );
    assert!(words.join(" ").contains(&replaced), "{text}");
    assert_eq!(case.installed(), newer.executable);
}

/// **A managed copy run through a symbolic link is still managed.** The
/// path it runs from resolves to the managed file, as macOS reports the
/// link itself: `--check` calls it managed, and the update replaces the
/// managed file and leaves the link pointing at it.
#[test]
fn a_managed_copy_run_through_a_link_updates_the_managed_file() {
    let case = Case::new("self-update-link");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let links = case.fixture.sandbox.work_dir().join("links");
    std::fs::create_dir_all(&links).unwrap();
    let link = links.join("norn");
    std::os::unix::fs::symlink(case.copy(), &link).unwrap();
    let managed = std::fs::canonicalize(case.copy()).unwrap();

    let checked = report(&case.run_as(&link, &["--check"], 0));
    assert_eq!(checked["copy"]["managed"], true, "{checked}");
    assert_eq!(
        checked["copy"]["destination"],
        managed.to_str().unwrap(),
        "{checked}"
    );

    let updated = report(&case.run_as(&link, &[], 0));
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(case.installed(), newer.executable);
    assert_eq!(std::fs::read_link(&link).unwrap(), case.copy());
}

/// **One release never has two builds.** A release the origin lists under
/// the installed version whose signed manifest names another build is
/// refused, and the copy stays.
#[test]
fn a_release_naming_another_build_under_the_installed_version_is_refused() {
    let case = Case::new("self-update-conflict");
    let old = case.release("0.51.0");
    case.install(&old);
    let manifest = std::fs::read_to_string(old.manifest()).unwrap();
    let other = "89abcdef0123456789abcdef0123456789abcdef";
    let rebuilt = manifest
        .replace(
            &format!("build {}", build_of("0.51.0")),
            "build 0.51.0+89abcdef",
        )
        .replace(&format!("source {SOURCE}"), &format!("source {other}"));
    assert_ne!(rebuilt, manifest);
    std::fs::write(old.manifest(), &rebuilt).unwrap();
    std::fs::write(
        old.signature(),
        case.signers.stable.sign(rebuilt.as_bytes()),
    )
    .unwrap();
    listing(&case.fixture, &[&old]);

    let out = case.update(&[], 22);
    assert_eq!(
        refusal(&out)["error"]["code"],
        "self-update/digest-conflict"
    );
    assert_eq!(case.installed(), old.executable);
}

/// **An interrupted update is finished by the next run.** With the new copy
/// in place and its replacement recorded but no receipt written, the next
/// `self-update` completes the receipt by the digest at the path and finds
/// the copy current.
#[test]
fn an_interrupted_update_is_completed_by_the_next_run() {
    let case = Case::new("self-update-interrupted");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    let before = case.receipts();
    listing(&case.fixture, &[&newer, &old]);
    let updated = report(&case.update(&[], 0));
    let new_sha = updated["sha256"].as_str().unwrap().to_owned();
    let old_sha = updated["replaced"]["sha256"].as_str().unwrap().to_owned();

    // As if the run stopped after the rename, before the receipt: the old
    // receipt, and the replacement to the new copy recorded.
    let new_receipt = case.receipts();
    let table = &new_receipt[new_receipt.find("[copies.").unwrap()..];
    let new_keys = &table[table.find('\n').unwrap() + 1..];
    let interrupted = format!(
        "{before}\n[copies.\"{}\".replacing]\nfrom_sha256 = \"{old_sha}\"\n{new_keys}",
        case.copy().display()
    );
    assert!(interrupted.contains(&format!("sha256 = \"{new_sha}\"")));
    std::fs::write(installations(&case.fixture), &interrupted).unwrap();

    let resumed = report(&case.update(&[], 0));
    assert_eq!(resumed["outcome"], "unchanged", "{resumed}");
    assert!(
        resumed["recovered"]
            .as_str()
            .unwrap()
            .contains("had put release 0.52.0 in place"),
        "{resumed}"
    );
    assert!(!case.receipts().contains("replacing"));
    assert_eq!(case.installed(), newer.executable);
}

/// **A refusal after a recovery names it.** With an interrupted update's new
/// copy in place and the origin unreachable, the run completes the receipt
/// before it asks the origin, and its refusal says the interrupted
/// installation was resolved rather than that nothing was changed.
#[test]
fn an_unreachable_origin_after_a_recovery_names_the_recovery() {
    let case = Case::new("self-update-unreachable-recovered");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    let before = case.receipts();
    listing(&case.fixture, &[&newer, &old]);
    let updated = report(&case.update(&[], 0));
    let old_sha = updated["replaced"]["sha256"].as_str().unwrap().to_owned();
    let new_receipt = case.receipts();
    let table = &new_receipt[new_receipt.find("[copies.").unwrap()..];
    let new_keys = &table[table.find('\n').unwrap() + 1..];
    let interrupted = format!(
        "{before}\n[copies.\"{}\".replacing]\nfrom_sha256 = \"{old_sha}\"\n{new_keys}",
        case.copy().display()
    );
    std::fs::write(installations(&case.fixture), &interrupted).unwrap();
    std::fs::remove_file(
        case.fixture
            .sandbox
            .work_dir()
            .join("releases/listing.json"),
    )
    .unwrap();

    let refused = refusal(&case.update(&[], 1));
    assert_eq!(refused["error"]["code"], "self-update/origin-unreachable");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with(
            "The release origin cannot be reached; an interrupted installation was resolved, \
             and nothing else was changed: "
        ),
        "{message}"
    );
    let receipts = case.receipts();
    assert!(!receipts.contains("replacing"), "{receipts}");
    assert!(receipts.contains("release = \"0.52.0\""), "{receipts}");
}

/// The settings of a channel whose own endpoint is `port`, so a command
/// without `--port` may launch and take over hosts there.
fn on_port(fixture: &Fixture) -> u16 {
    let port = free_port();
    fixture.write_settings(&format!(
        "[endpoint]\nport = {port}\n[serve]\nauto_exit_after = \"10m\"\ndrain_bound = \"3s\"\n"
    ));
    port
}

/// Ask whatever on-demand host serves `port` to drain: the case's cleanup.
fn drain(fixture: &Fixture, port: u16) {
    let bearer = fixture.default_bearer();
    let _ = std::panic::catch_unwind(|| {
        exchange(port, "POST", "/v1/control/drain", Some(&bearer), b"{}")
    });
}

/// **An on-demand host is taken over.** A host the old copy started on
/// demand is drained on a verified connection and replaced by the new copy,
/// launched from the managed path and verified as the new build.
#[test]
fn an_auto_launched_host_of_the_old_build_is_taken_over() {
    let case = Case::new("self-update-takeover");
    let port = on_port(&case.fixture);
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let listed = Run::new(&case.fixture.sandbox, case.copy())
        .args(["vault", "list", "--format", "json"])
        .wait()
        .unwrap();
    assert_eq!(
        listed.status,
        RunStatus::Exited(0),
        "{}",
        listed.stderr_text()
    );

    let updated = report(&case.update(&[], 0));
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(updated["host"]["action"], "taken_over", "{updated}");
    assert_eq!(updated["host"]["previous"], build_of("0.51.0"));
    assert_eq!(updated["host"]["serving"], build_of("0.52.0"));
    assert!(updated.get("advice").is_none(), "{updated}");
    drain(&case.fixture, port);
}

/// **The user's curl settings never change what a fetch returns.** A
/// `.curlrc` that adds output to every transfer (here a trailing newline)
/// would corrupt each manifest and make every release fail to authenticate;
/// the update reads none, so it still finds and installs the newest release.
#[test]
fn a_curl_settings_file_does_not_change_the_fetched_bytes() {
    let case = Case::new("self-update-curlrc");
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let curl_home = case.fixture.sandbox.work_dir().join("curl home");
    std::fs::create_dir_all(&curl_home).unwrap();
    std::fs::write(curl_home.join(".curlrc"), "write-out = \"\\n\"\n").unwrap();

    let out = Run::new(&case.fixture.sandbox, case.copy())
        .env("NORN_TEST_TRUST_ROOTS", case.signers.roots())
        .env(
            super::install_cli::RELEASE_SOURCE,
            super::install_cli::listing_url(&case.fixture),
        )
        .env("CURL_HOME", &curl_home)
        .args(["self-update", "--format", "json"])
        .wait()
        .unwrap();
    assert_eq!(
        out.status,
        RunStatus::Exited(0),
        "{} {}",
        out.stdout_text(),
        out.stderr_text()
    );
    let updated = report(&out);
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(case.installed(), newer.executable);
}

/// **An on-demand host the update could not take over is replaced by the
/// next command.** With `--port`, the update only connects, so it cannot
/// launch the new build; its advice names no command that fails, and the next
/// command run without `--port` takes the old host over.
#[test]
fn an_on_demand_host_left_by_a_connect_only_update_is_replaced_by_the_next_command() {
    let case = Case::new("self-update-port-pending");
    let port = on_port(&case.fixture);
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let list = |args: &[&str]| {
        Run::new(&case.fixture.sandbox, case.copy())
            .args(["vault", "list", "--format", "json"])
            .args(args)
            .wait()
            .unwrap()
    };
    let listed = list(&[]);
    assert_eq!(
        listed.status,
        RunStatus::Exited(0),
        "{}",
        listed.stderr_text()
    );

    let updated = report(&case.update(&["--port", &port.to_string()], 0));
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(updated["host"]["action"], "pending", "{updated}");
    assert_eq!(updated["host"]["launch"], "auto");
    let advice = updated["host"]["advice"].as_str().unwrap();
    assert!(!advice.contains("norn service stop"), "{advice}");
    assert!(advice.contains("without --port or --config"), "{advice}");

    let next = list(&[]);
    assert_eq!(next.status, RunStatus::Exited(0), "{}", next.stderr_text());
    drain(&case.fixture, port);
}

/// **An explicit host is never displaced.** It keeps serving the old build,
/// and the report says the change is pending its restart and how to make it.
#[test]
fn an_explicit_host_keeps_serving_and_is_told_to_restart() {
    let case = Case::new("self-update-explicit");
    let port = on_port(&case.fixture);
    let old = case.release("0.51.0");
    let newer = case.release("0.52.0");
    case.install(&old);
    listing(&case.fixture, &[&newer, &old]);
    let mut served = case.fixture.start_with(&["serve"], |command| {
        command.env(BUILD_IDENTITY, build_of("0.51.0"));
    });
    assert_eq!(served.listening_port(), port);

    let updated = report(&case.update(&[], 0));
    assert_eq!(updated["outcome"], "updated", "{updated}");
    assert_eq!(updated["host"]["action"], "pending", "{updated}");
    assert_eq!(updated["host"]["launch"], "explicit");
    let advice = updated["advice"].as_str().unwrap();
    assert!(advice.contains("pending its activation"), "{advice}");
    assert!(advice.contains("norn service restart"), "{advice}");
    assert!(served.running(), "the explicit host was displaced");
    assert_eq!(case.installed(), newer.executable);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// **`serve --check` classifies the preference.** A recorded preference is
/// read with the receipts; a value this build does not know blocks the
/// check rather than reading as stable.
#[test]
fn the_installation_check_classifies_the_update_preference() {
    let case = Case::new("self-update-check-format");
    let old = case.release("0.51.0");
    case.install(&old);
    listing(&case.fixture, &[&old]);
    case.update(&["--channel", "nightly"], 0);
    let check = |exit: i32| {
        let out = Run::new(&case.fixture.sandbox, &case.fixture.binary)
            .args(["serve", "--check", "--format", "json"])
            .wait()
            .unwrap();
        assert_eq!(out.status, RunStatus::Exited(exit), "{}", out.stderr_text());
        report(&out)
    };
    let read = check(0);
    assert_eq!(
        read["machine"]["installations"],
        serde_json::json!({"state": "read", "copies": 1}),
        "{read}"
    );
    let text = case
        .receipts()
        .replace("preference = \"nightly\"", "preference = \"beta\"");
    std::fs::write(installations(&case.fixture), text).unwrap();
    let blocked = check(9);
    assert_eq!(blocked["verdict"], "blocked", "{blocked}");
    assert!(blocked.to_string().contains("preference"), "{blocked}");
}
