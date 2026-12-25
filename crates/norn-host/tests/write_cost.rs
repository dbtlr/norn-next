//! **What a warm write costs**: one field set on one note, and a plan that
//! edits a hundred, each applied over an attached vault.
//!
//! It is a probe and holds no bar. Build it in release on the two commits to
//! compare, run the two binaries by turns with nothing else running, and keep
//! `TMPDIR` and the target directory on a real disk: a write waits for the
//! disk, and a memory-backed one answers at once. Each run prints one line for
//! each case, with the median and the 95th percentile in microseconds.
#![cfg(unix)]
#![allow(clippy::disallowed_methods)] // Harness scaffolding: the vault a probe writes.

mod attach;

use std::path::Path;
use std::time::{Duration, Instant};

use norn_testkit::process::Sandbox;
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuthoredPlan, AuthoredValue, DocumentPath, FieldChange,
    Operation, OperationKind, PlanDocument, SetParams, VaultAddress, WriteTarget,
};

/// Notes in the vault.
const NOTES: usize = 1_000;
/// Notes the large plan edits.
const PLANNED: usize = 100;
/// Samples of the single write, and of the plan.
const SINGLES: usize = 400;
const PLANS: usize = 40;

fn note(index: usize) -> DocumentPath {
    DocumentPath::new(format!("notes/n{index:04}.md")).expect("a note's path")
}

/// Print the median and the 95th percentile of `samples`.
#[allow(clippy::disallowed_macros)] // The probe's measurement is what it is run for.
fn report(case: &str, mut samples: Vec<Duration>) {
    samples.sort();
    let at = |part: usize| samples[(samples.len() - 1) * part / 100].as_micros();
    println!(
        "write-cost case={case} samples={} p50_us={} p95_us={}",
        samples.len(),
        at(50),
        at(95)
    );
}

#[test]
#[ignore = "a probe: compares warm write clocks between two release builds"]
fn warm_write_clocks() {
    let sandbox =
        Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), "write-cost").expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault/notes")).expect("the vault");
    let body = "A line of ordinary prose about nothing much.\n".repeat(40);
    for index in 0..NOTES {
        std::fs::write(
            root.join("vault").join(note(index).as_str()),
            format!("---\nstatus: open\nround: r\n---\n# Note {index}\n\n{body}"),
        )
        .expect("a note");
    }
    let vault = attach::Vault::adopt(&root).unmeasured();
    let host = vault.host();
    let _demand = host.demand(vault.name()).expect("demand");
    attach::wait_for_ready(&host, vault.name(), Duration::from_secs(60));
    let address = VaultAddress::name(vault.name().clone());

    let set = |round: usize| {
        let began = Instant::now();
        let answered = host
            .set(SetParams::new(
                address.clone(),
                ApplyMode::Apply,
                WriteTarget::path(note(round % NOTES)),
                vec![FieldChange::set(
                    "status",
                    AuthoredValue::string(format!("s{round}")),
                )],
            ))
            .expect("admitted")
            .wait()
            .expect("applied");
        let spent = began.elapsed();
        assert!(matches!(answered.report, ApplyReport::Applied { .. }));
        spent
    };
    // The first writes open what later ones find open.
    for round in 0..20 {
        set(round);
    }
    report("set-one", (20..20 + SINGLES).map(set).collect());

    let plan = |round: usize| {
        let (from, to) = (format!("round: r{}", "x".repeat(round)), round + 1);
        let operations = (NOTES - PLANNED..NOTES)
            .map(|index| {
                Operation::new(OperationKind::str_replace(
                    note(index),
                    format!("{from}\n"),
                    format!("round: r{}\n", "x".repeat(to)),
                ))
            })
            .collect();
        let plan = PlanDocument::operations(AuthoredPlan::new(address.clone(), operations));
        let began = Instant::now();
        let answered = host
            .apply(ApplyParams::new(ApplyMode::Apply, plan))
            .expect("admitted")
            .wait()
            .expect("applied");
        let spent = began.elapsed();
        let ApplyReport::Applied { targets, .. } = answered.report else {
            panic!("the plan applies");
        };
        assert_eq!(targets.len(), PLANNED);
        spent
    };
    report("plan-hundred", (0..PLANS).map(plan).collect());
}
