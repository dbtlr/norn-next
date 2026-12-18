//! Feature-unification guard for `-p <crate>` test runs, CI shards, and
//! shipped builds.
//!
//! Cargo unifies features across the packages selected by a single invocation.
//! When a workspace crate's `[dev-dependencies]` turns on features that another
//! crate's standalone `-p <crate>` test run does not, switching between
//! `--workspace` and `-p <crate>` recompiles shared crates with zero edits.
//!
//! `norn-workspace-hack` (with its off-by-default `unify` feature enabled only
//! from `[dev-dependencies]`) and aligned internal dev-dependencies keep every
//! unified `-p <crate>` invocation and both CI package shards on the exact
//! feature sets resolved by `cargo test --workspace`, while `cargo build
//! --workspace` and `--lib` checks keep all dev and fault features off.
//!
//! This module reads stable `cargo tree` output, which honors package selection
//! and resolver-3 feature unification (`cargo metadata` resolves the whole
//! workspace regardless of `-p`).

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

/// Workspace crates intentionally excluded from standalone `-p <crate>`
/// unification: `norn-testkit` stays lean for `norn-gate-steps` and the
/// `architecture` job (CI's `build-host` shard unifies through `norn-serve`),
/// and `norn-workspace-hack` carries no tests of its own and keeps its default
/// feature set empty.
pub const UNIFICATION_EXEMPT_CRATES: &[&str] = &["norn-testkit", "norn-workspace-hack"];

/// `(crate_name, feature)` pairs that must stay disabled in a normal
/// workspace build (`cargo build --workspace`, i.e., `-e normal,build`).
pub const FORBIDDEN_SHIPPED_FEATURES: &[(&str, &str)] = &[
    ("norn-workspace-hack", "unify"),
    ("norn-config", "test-support"),
    ("norn-db", "induced-failure"),
    ("norn-fs", "induced-failure"),
    ("norn-fs", "test-support"),
    ("norn-store", "induced-failure"),
    ("norn-host", "induced-failure"),
    ("norn-host", "evidence"),
    ("norn-testkit", "store-induced-failure"),
    ("norn-trust", "test-roots"),
    ("norn-client", "test-roots"),
];

/// Resolved `(package id -> set of feature lists)` from `cargo tree`.
///
/// A package can legitimately appear with more than one feature list in a
/// single workspace graph when it is built separately for both the target and
/// the host (for example, a crate used by a build script or proc-macro as well
/// as by target code).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FeatureSetReading {
    /// Keyed by `<name> v<version>` (normalized without path or marker suffix).
    pub packages: BTreeMap<String, BTreeSet<String>>,
}

impl FeatureSetReading {
    /// Parses `cargo tree --prefix none --no-dedupe --format "{p} | {f}"` output.
    pub fn parse(tree: &str) -> Self {
        let mut packages: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for line in tree.lines() {
            let line = line.trim();
            let Some((raw_pkg, raw_features)) = line.split_once('|') else {
                continue;
            };
            let pkg = normalize_package(raw_pkg);
            if pkg.is_empty() {
                continue;
            }
            let features = normalize_features(raw_features);
            packages.entry(pkg).or_default().insert(features);
        }
        Self { packages }
    }

    /// Runs `cargo tree` under `args` and parses its resolved feature sets.
    ///
    /// Uses the `CARGO` that built this test so the reading matches the
    /// toolchain under test.
    pub fn read(args: &[&str]) -> Result<Self, String> {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let output = Command::new(&cargo)
            .args([
                "tree",
                "--locked",
                "--prefix",
                "none",
                "--no-dedupe",
                "--format",
                "{p} | {f}",
            ])
            .args(args)
            .output()
            .map_err(|e| format!("could not run `{cargo} tree`: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "`{cargo} tree {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let stdout = String::from_utf8(output.stdout)
            .map_err(|e| format!("cargo tree output is not UTF-8: {e}"))?;
        Ok(Self::parse(&stdout))
    }

    /// Returns every resolved feature list for packages whose crate name equals `name`.
    pub fn features_for_name(&self, name: &str) -> Vec<(&str, &BTreeSet<String>)> {
        self.packages
            .iter()
            .filter(|(pkg, _)| package_name(pkg) == name)
            .map(|(pkg, features)| (pkg.as_str(), features))
            .collect()
    }
}

/// Normalizes a `{p}` field from `cargo tree`, stripping `(proc-macro)` and
/// local path parentheticals so `<name> v<version>` is stable across checkouts.
fn normalize_package(raw: &str) -> String {
    let mut pkg = raw.trim().replace(" (proc-macro)", "");
    if let Some((head, tail)) = pkg.rsplit_once(" (")
        && tail.ends_with(')')
    {
        pkg = head.to_string();
    }
    pkg.trim().to_string()
}

/// Normalizes a `{f}` field from `cargo tree`, stripping dedupe markers and
/// sorting comma-separated feature names.
fn normalize_features(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_end_matches(" (*)")
        .trim_end_matches("(*)")
        .trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut parts: Vec<&str> = trimmed
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    parts.sort_unstable();
    parts.dedup();
    parts.join(",")
}

fn package_name(pkg: &str) -> &str {
    pkg.split_whitespace().next().unwrap_or(pkg)
}

/// Reports every crate in `selected` whose resolved feature set does not appear
/// in `workspace`. A violation means switching between `--workspace` and
/// `label` would compile a different feature variant of that crate.
pub fn unification_violations(
    workspace: &FeatureSetReading,
    label: &str,
    selected: &FeatureSetReading,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (pkg, sel_sets) in &selected.packages {
        let Some(ws_sets) = workspace.packages.get(pkg) else {
            problems.push(format!(
                "`{label}` resolved `{pkg}`, which is absent from `cargo tree --workspace`"
            ));
            continue;
        };
        for sel in sel_sets {
            if !ws_sets.contains(sel) {
                let ws_display: Vec<&str> = ws_sets.iter().map(String::as_str).collect();
                problems.push(format!(
                    "`{label}` builds `{pkg}` with features [{sel}], \
                     but `--workspace` builds it with {ws_display:?}"
                ));
            }
        }
    }
    problems
}

/// Reports any forbidden `(crate_name, feature)` active in `normal_build`.
pub fn shipped_feature_violations(
    normal_build: &FeatureSetReading,
    forbidden: &[(&str, &str)],
) -> Vec<String> {
    let mut problems = Vec::new();
    for &(crate_name, forbidden_feature) in forbidden {
        for (pkg, feature_sets) in normal_build.features_for_name(crate_name) {
            for set in feature_sets {
                if set.split(',').any(|f| f == forbidden_feature) {
                    problems.push(format!(
                        "normal build enables forbidden feature `{forbidden_feature}` on `{pkg}` \
                         (features: [{set}])"
                    ));
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_normalizes_paths_proc_macros_and_dedupe_markers() {
        let sample = "\
            norn-host v0.0.0 (/repo/crates/norn-host) | \n\
            serde v1.0.229 | std,alloc,rc,default (*)\n\
            serde_derive v1.0.229 (proc-macro) | default\n\
            serde_core v1.0.229 | std\n\
            serde_core v1.0.229 | alloc,rc,result,std\n";
        let reading = FeatureSetReading::parse(sample);

        assert_eq!(
            reading.packages.get("norn-host v0.0.0"),
            Some(&BTreeSet::from([String::new()]))
        );
        assert_eq!(
            reading.packages.get("serde v1.0.229"),
            Some(&BTreeSet::from(["alloc,default,rc,std".to_string()]))
        );
        assert_eq!(
            reading.packages.get("serde_derive v1.0.229"),
            Some(&BTreeSet::from(["default".to_string()]))
        );
        assert_eq!(
            reading.packages.get("serde_core v1.0.229"),
            Some(&BTreeSet::from([
                "alloc,rc,result,std".to_string(),
                "std".to_string(),
            ]))
        );
    }

    #[test]
    fn unification_violations_allow_host_target_subsets_and_catch_drift() {
        let workspace = FeatureSetReading::parse(
            "\
            serde_core v1.0.229 | alloc,rc,result,std\n\
            serde_core v1.0.229 | std\n\
            libc v0.2.189 | default,extra_traits,std\n",
        );

        let aligned = FeatureSetReading::parse(
            "\
            serde_core v1.0.229 | alloc,rc,result,std\n\
            libc v0.2.189 | default,extra_traits,std\n",
        );
        assert_eq!(
            unification_violations(&workspace, "-p norn-host", &aligned),
            Vec::<String>::new()
        );

        let drifted = FeatureSetReading::parse(
            "\
            serde_core v1.0.229 | alloc,result,std\n\
            libc v0.2.189 | default,std\n",
        );
        let problems = unification_violations(&workspace, "-p norn-host", &drifted);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("libc v0.2.189"), "{problems:?}");
        assert!(problems[1].contains("serde_core v1.0.229"), "{problems:?}");
    }

    #[test]
    fn shipped_feature_violations_catch_forbidden_features_and_pass_when_absent() {
        let clean = FeatureSetReading::parse(
            "\
            norn-workspace-hack v0.0.0 (/repo/crates/norn-workspace-hack) | \n\
            norn-config v0.0.0 (/repo/crates/norn-config) | channel-live\n\
            norn-store v0.0.0 (/repo/crates/norn-store) | \n",
        );
        assert_eq!(
            shipped_feature_violations(&clean, FORBIDDEN_SHIPPED_FEATURES),
            Vec::<String>::new()
        );

        let leaked = FeatureSetReading::parse(
            "\
            norn-workspace-hack v0.0.0 (/repo/crates/norn-workspace-hack) | unify\n\
            norn-fs v0.0.0 (/repo/crates/norn-fs) | induced-failure,test-support\n",
        );
        let problems = shipped_feature_violations(&leaked, FORBIDDEN_SHIPPED_FEATURES);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|p| p.contains("`unify` on `norn-workspace-hack")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("`induced-failure` on `norn-fs")),
            "{problems:?}"
        );
        assert!(
            problems
                .iter()
                .any(|p| p.contains("`test-support` on `norn-fs")),
            "{problems:?}"
        );
    }
}
