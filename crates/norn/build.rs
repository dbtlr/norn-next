//! Captures the build's identity for the binary.
//!
//! - `NORN_BUILD_IDENTITY`: `<version>+<short commit>`, with `-dirty` when the
//!   work tree has changes, or `<version>+unknown` where git is not available.
//!   The bin hands it to the serving and client crates; the v1 hello carries
//!   it, so its shape stays fixed.
//! - `NORN_BUILD_VERSION`: the package version, or the release version the
//!   release driver (`scripts/release/build.py`) names in
//!   `NORN_RELEASE_VERSION`. The workspace keeps the development sentinel
//!   `0.0.0`; a release sets its version at build time rather than in a
//!   tracked manifest.
//! - `NORN_SOURCE_COMMIT`: the full commit, or `unknown`.
//! - `NORN_SOURCE_DIRTY`: `true` when the work tree had changes.
//! - `NORN_BUILD_TARGET`: the target triple the binary was compiled for.
//!
//! `norn --version` reports all of them, and the release receipt checks them.
//!
//! The script reruns when the checked-out commit, the index or any source the
//! workspace builds from changes, so a binary built from an edited tree says
//! so. A rebuild at the same commit and dirty state carries the same identity,
//! which is accepted.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The variable the release driver sets to the version it is building.
const RELEASE_VERSION: &str = "NORN_RELEASE_VERSION";

#[allow(clippy::disallowed_macros)] // Cargo build-script protocol.
fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it"));
    let workspace = manifest
        .ancestors()
        .nth(2)
        .expect("the bin sits two directories under the workspace root")
        .to_path_buf();
    println!("cargo:rerun-if-env-changed={RELEASE_VERSION}");
    let version = match std::env::var(RELEASE_VERSION) {
        Ok(release) => {
            if let Err(why) = check_release_version(&release) {
                panic!("{RELEASE_VERSION}={release:?} is not a release version: {why}");
            }
            release
        }
        Err(_) => std::env::var("CARGO_PKG_VERSION").expect("cargo sets it"),
    };
    let target = std::env::var("TARGET").expect("cargo sets it");
    let source = commit(&workspace);
    let (full, dirty) = match &source {
        Some(Source { full, dirty }) => (full.as_str(), *dirty),
        None => ("unknown", false),
    };
    let identity = match &source {
        Some(Source { full, dirty }) => {
            format!(
                "{version}+{}{}",
                &full[..8],
                if *dirty { "-dirty" } else { "" }
            )
        }
        None => format!("{version}+unknown"),
    };
    println!("cargo:rustc-env=NORN_BUILD_IDENTITY={identity}");
    println!("cargo:rustc-env=NORN_BUILD_VERSION={version}");
    println!("cargo:rustc-env=NORN_SOURCE_COMMIT={full}");
    println!("cargo:rustc-env=NORN_SOURCE_DIRTY={dirty}");
    println!("cargo:rustc-env=NORN_BUILD_TARGET={target}");

    for path in ["crates", "vendor", "Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={}", workspace.join(path).display());
    }
    for path in git_paths(&workspace) {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// A release version is `MAJOR.MINOR.PATCH` with an optional `-pre` part,
/// each number without a leading zero, and never the development `0.0.0`.
fn check_release_version(version: &str) -> Result<(), &'static str> {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let numeric = |part: &&str| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (*part == "0" || !part.starts_with('0'))
    };
    if numbers.len() != 3 || !numbers.iter().all(numeric) {
        return Err("expected MAJOR.MINOR.PATCH");
    }
    if let Some(pre) = pre
        && (pre.is_empty()
            || !pre.split('.').all(|p| {
                !p.is_empty()
                    && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && !(p.len() > 1 && p.starts_with('0') && p.bytes().all(|b| b.is_ascii_digit()))
            }))
    {
        return Err("the pre-release part is not dot-separated identifiers");
    }
    if core == "0.0.0" {
        return Err("0.0.0 is the development version");
    }
    Ok(())
}

struct Source {
    full: String,
    dirty: bool,
}

/// The full commit and the dirty mark, or `None` where git cannot answer.
fn commit(workspace: &Path) -> Option<Source> {
    // A source archive unpacked under another repository must not inherit its HEAD.
    if !git(workspace, &["rev-parse", "--show-prefix"])?.is_empty() {
        return None;
    }
    let full = git(workspace, &["rev-parse", "--verify", "HEAD"])?;
    if full.len() != 40 || !full.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // `--no-optional-locks` keeps the status read-only: a status that refreshed
    // the index would touch a file this script reruns on, and rerun it on
    // every build after.
    let status = git(workspace, &["--no-optional-locks", "status", "--porcelain"])?;
    Some(Source {
        full,
        dirty: !status.is_empty(),
    })
}

/// The files whose change means the commit or the index moved: `HEAD` and the
/// index in this work tree's git directory, and the refs in the common one.
fn git_paths(workspace: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(git_dir) = git(workspace, &["rev-parse", "--absolute-git-dir"]) {
        let git_dir = PathBuf::from(git_dir);
        paths.push(git_dir.join("HEAD"));
        paths.push(git_dir.join("index"));
    }
    if let Some(common) = git(workspace, &["rev-parse", "--git-common-dir"]) {
        let common = workspace.join(common);
        paths.push(common.join("refs"));
        paths.push(common.join("packed-refs"));
    }
    paths
}

fn git(workspace: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}
