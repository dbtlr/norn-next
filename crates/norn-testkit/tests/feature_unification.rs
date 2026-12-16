//! Workspace feature-unification guard.
//!
//! Ensures every unified `-p <crate>` test invocation and both CI package
//! shards (`build` and `build-host` in `.github/workflows/ci.yml`) resolve the
//! exact same Cargo feature sets as `cargo test --workspace`, while a default
//! `cargo build --workspace` keeps all dev-only and fault-injection features
//! disabled.

use norn_testkit::architecture::WORKSPACE_CRATES;
use norn_testkit::feature_unification::{
    FORBIDDEN_SHIPPED_FEATURES, FeatureSetReading, UNIFICATION_EXEMPT_CRATES,
    shipped_feature_violations, unification_violations,
};

const BUILD_SHARD: &[&str] = &[
    "--workspace",
    "--exclude",
    "norn-host",
    "--exclude",
    "norn-testkit",
    "--exclude",
    "norn-serve",
];

const BUILD_HOST_SHARD: &[&str] = &["-p", "norn-testkit", "-p", "norn-serve"];

#[test]
fn single_crate_tests_and_ci_shards_match_workspace_feature_unification() {
    let ci_workflow = include_str!("../../../.github/workflows/ci.yml");
    assert!(
        ci_workflow.contains(&BUILD_SHARD.join(" ")),
        "BUILD_SHARD selection drifted from .github/workflows/ci.yml"
    );
    assert!(
        ci_workflow.contains(&BUILD_HOST_SHARD.join(" ")),
        "BUILD_HOST_SHARD selection drifted from .github/workflows/ci.yml"
    );

    let workspace =
        FeatureSetReading::read(&["--workspace"]).expect("reading cargo tree for --workspace");
    // A second, target-only reading (`-e normal,dev,no-proc-macro`) separates
    // target-side feature sets from host-side (build-script/proc-macro) copies
    // so a target-side mismatch cannot silently match a host-side copy in the
    // combined `--workspace` graph.
    let workspace_target =
        FeatureSetReading::read(&["-e", "normal,dev,no-proc-macro", "--workspace"])
            .expect("reading target-only cargo tree for --workspace");
    for &crate_name in WORKSPACE_CRATES {
        assert!(
            !workspace.features_for_name(crate_name).is_empty(),
            "`cargo tree --workspace` did not report workspace crate `{crate_name}`"
        );
        assert!(
            !workspace_target.features_for_name(crate_name).is_empty(),
            "target-only `cargo tree --workspace` did not report workspace crate `{crate_name}`"
        );
    }

    let mut selections: Vec<(String, Vec<&str>)> = vec![
        ("ci build shard".to_string(), BUILD_SHARD.to_vec()),
        ("ci build-host shard".to_string(), BUILD_HOST_SHARD.to_vec()),
    ];
    for &crate_name in WORKSPACE_CRATES {
        if UNIFICATION_EXEMPT_CRATES.contains(&crate_name) {
            continue;
        }
        selections.push((format!("-p {crate_name}"), vec!["-p", crate_name]));
    }

    let mut violations = Vec::new();
    for (label, args) in &selections {
        let selected = FeatureSetReading::read(args)
            .unwrap_or_else(|e| panic!("reading cargo tree for `{label}`: {e}"));
        assert!(
            !selected.packages.is_empty(),
            "`cargo tree` returned no packages for `{label}`"
        );
        violations.extend(unification_violations(&workspace, label, &selected));

        let mut target_args = vec!["-e", "normal,dev,no-proc-macro"];
        target_args.extend(args.iter().copied());
        let selected_target = FeatureSetReading::read(&target_args)
            .unwrap_or_else(|e| panic!("reading target-only cargo tree for `{label}`: {e}"));
        assert!(
            !selected_target.packages.is_empty(),
            "target-only `cargo tree` returned no packages for `{label}`"
        );
        violations.extend(unification_violations(
            &workspace_target,
            &format!("{label} (target-only)"),
            &selected_target,
        ));
    }
    assert_eq!(violations, Vec::<String>::new());
}

#[test]
fn default_workspace_build_keeps_dev_and_fault_features_off() {
    let normal = FeatureSetReading::read(&["-e", "normal,build", "--workspace"])
        .expect("reading cargo tree for default workspace build");
    for &crate_name in WORKSPACE_CRATES {
        assert!(
            !normal.features_for_name(crate_name).is_empty(),
            "default workspace build did not report workspace crate `{crate_name}`"
        );
    }
    assert_eq!(
        shipped_feature_violations(&normal, FORBIDDEN_SHIPPED_FEATURES),
        Vec::<String>::new()
    );

    let hack_default =
        FeatureSetReading::read(&["-e", "normal,build", "-p", "norn-workspace-hack"])
            .expect("reading cargo tree for default norn-workspace-hack");
    assert_eq!(
        hack_default.packages.len(),
        1,
        "norn-workspace-hack must carry zero default dependencies, got: {:?}",
        hack_default.packages
    );
    assert!(
        hack_default
            .packages
            .keys()
            .all(|pkg| pkg.starts_with("norn-workspace-hack ")),
        "unexpected package in default norn-workspace-hack graph: {:?}",
        hack_default.packages
    );
}
