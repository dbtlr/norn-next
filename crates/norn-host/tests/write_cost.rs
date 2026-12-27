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

/// Notes a repair fixes, which is the most findings one batch plans.
#[cfg(feature = "induced-failure")]
const REPAIRED: usize = 1_024;
/// Notes that link to the renamed one.
#[cfg(feature = "induced-failure")]
const LINKING: usize = 10_000;
/// Samples of each way of writing one large change.
#[cfg(feature = "induced-failure")]
const LARGE: usize = 5;

/// A `call` that answers a full report.
#[cfg(feature = "induced-failure")]
fn answered(call: Result<norn_host::PendingApply, norn_wire::ErrorEnvelope>) -> ApplyReport {
    call.expect("admitted").wait().expect("answered").report
}

/// **What an approval adds to a large warm write**: a repair at the batch
/// ceiling and a rename that ten thousand notes link to, each written directly,
/// by its full resolved plan, and by its approval, over one warm host.
///
/// Each line gives the median clock and, beside it, what the write's job read
/// and ran, so a slower clock with equal work is the machine's. The preview
/// that an approved write follows is timed on its own.
///
/// **An approval adds planning, which never waits for the disk**, and a write
/// this large waits for it seconds at a time. Name a memory-backed directory in
/// `NORN_WRITE_COST_DIR` to compare the planning alone, and leave it out to time
/// the whole write.
#[cfg(feature = "induced-failure")]
#[test]
#[ignore = "a probe: compares an approved write with a direct one, in a release build"]
fn approved_repair_clocks() {
    approved_write_clocks("approved-repair", true);
}

/// The rename of [`approved_repair_clocks`].
#[cfg(feature = "induced-failure")]
#[test]
#[ignore = "a probe: compares an approved write with a direct one, in a release build"]
fn approved_rename_clocks() {
    approved_write_clocks("approved-rename", false);
}

#[cfg(feature = "induced-failure")]
#[allow(clippy::disallowed_macros)] // The probe's measurement is what it is run for.
fn approved_write_clocks(label: &str, repairs: bool) {
    use norn_wire::{Approval, MoveParams, MoveSubject, RepairParams};

    let named = std::env::var_os("NORN_WRITE_COST_DIR");
    let beneath = named.as_deref().map_or_else(
        || Path::new(env!("CARGO_TARGET_TMPDIR")),
        |named| Path::new(named),
    );
    let sandbox = Sandbox::new(beneath, label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    let at = root.join("vault");
    for folder in [".norn", "tasks", "linking"] {
        std::fs::create_dir_all(at.join(folder)).expect("a folder");
    }
    let schema = "version: 1\nrules:\n  tasks:\n    match: {path: 'tasks/**'}\n    required:\n      status: {default: open}\n";
    std::fs::write(at.join(".norn/schema.yaml"), schema).expect("the schema");
    let task = |index: usize| at.join(format!("tasks/t{index:04}.md"));
    let unfixed = "---\ntype: task\n---\n# Task\n";
    let (repaired, linking) = if repairs { (REPAIRED, 0) } else { (0, LINKING) };
    for index in 0..repaired {
        std::fs::write(task(index), unfixed).expect("a task");
    }
    for index in 0..linking {
        let text = format!("# Note {index}\n\nSee [[hub-0]] for more.\n");
        std::fs::write(at.join(format!("linking/n{index:05}.md")), text).expect("a note");
    }
    std::fs::write(at.join("hub-0.md"), "# Hub\n").expect("the hub");

    let vault = attach::Vault::adopt(&root);
    let host = vault.host();
    let _demand = host.demand(vault.name()).expect("demand");
    attach::wait_for_ready(&host, vault.name(), Duration::from_secs(120));
    let address = VaultAddress::name(vault.name().clone());

    #[derive(Clone, Copy, Debug)]
    enum By {
        Request,
        Plan,
        Approval,
    }
    type Call<'a> = &'a dyn Fn(ApplyMode, Option<Approval>) -> ApplyReport;
    // One write, its clock and its job's counters, after an untimed preview
    // for the ways that need one. The preview's own clock is given too.
    let write = |by: By, call: Call<'_>, changed: usize| {
        // A write this wide can overflow the watcher, which the host recovers
        // from; the sample starts once the vault is served again.
        std::thread::sleep(Duration::from_millis(200));
        attach::wait_for_ready(&host, vault.name(), Duration::from_secs(120));
        let began = Instant::now();
        let preview = call(ApplyMode::Preview, None);
        let previewing = began.elapsed();
        let ApplyReport::Previewed { plan, approval, .. } = preview else {
            panic!("a preview answers a plan");
        };
        let before = host.evidence();
        let began = Instant::now();
        let report = match by {
            By::Request => call(ApplyMode::Apply, None),
            By::Plan => answered(host.apply(ApplyParams::new(
                ApplyMode::Apply,
                PlanDocument::resolved(plan),
            ))),
            By::Approval => call(ApplyMode::Apply, approval),
        };
        let spent = began.elapsed();
        let ApplyReport::Applied { targets, .. } = report else {
            panic!("the write lands");
        };
        assert_eq!(targets.len(), changed, "{by:?}");
        (previewing, spent, host.evidence().since(before))
    };
    let compare = |case: &str, one: &dyn Fn(usize, By) -> (Duration, Duration, _)| {
        let mut round = 0;
        for by in [By::Request, By::Plan, By::Approval] {
            one(round, by);
            round += 1;
        }
        let mut samples = [Vec::new(), Vec::new(), Vec::new()];
        let mut previews = Vec::new();
        let mut spent = [None; 3];
        for sample in 0..LARGE {
            // Each way takes each place in a round, so none is always the
            // write that follows the same other one.
            for turn in 0..3 {
                let at = (turn + sample) % 3;
                let by = [By::Request, By::Plan, By::Approval][at];
                let (previewing, clock, evidence): (_, _, norn_host::EvidenceReading) =
                    one(round, by);
                round += 1;
                samples[at].push(clock);
                previews.push(previewing);
                spent[at] = Some((
                    evidence.document_opens,
                    evidence.stats,
                    evidence.apply_statements,
                    evidence.apply_vm_steps,
                ));
            }
        }
        report(&format!("{case}-preview"), previews);
        for (way, (clocks, work)) in ["direct", "full-plan", "approved"]
            .into_iter()
            .zip(samples.into_iter().zip(spent))
        {
            report(&format!("{case}-{way}"), clocks);
            let (opens, stats, statements, steps) = work.expect("a sample");
            println!(
                "write-cost case={case}-{way} document_opens={opens} stats={stats} \
                 apply_statements={statements} apply_vm_steps={steps}"
            );
        }
    };

    if !repairs {
        compare("rename-10000", &|round, by| {
            let hub = |round: usize| {
                DocumentPath::new(format!("hub-{round}.md")).expect("a document path")
            };
            let call = |mode, approval: Option<Approval>| {
                let subject = MoveSubject::document(hub(round), hub(round + 1));
                let mut params = MoveParams::new(address.clone(), mode, subject);
                params.approve = approval;
                answered(host.move_path(params))
            };
            write(by, &call, LINKING + 2)
        });
        return;
    }
    compare("repair-1024", &|_, by| {
        // Every task loses the field the repair fills, through the host, so
        // the index stands current when the repair is planned.
        let first = std::fs::read_to_string(task(0)).expect("a task");
        if first != unfixed {
            let unset = SetParams::new(
                address.clone(),
                ApplyMode::Apply,
                WriteTarget::matching([norn_wire::Predicate::path("tasks/*")]),
                vec![FieldChange::remove("status")],
            )
            .with_force(true);
            answered(host.set(unset));
        }
        let call = |mode, approval: Option<Approval>| {
            let mut params = RepairParams::new(address.clone(), mode).with_limit(REPAIRED as u32);
            params.approve = approval;
            answered(host.repair(params))
        };
        write(by, &call, REPAIRED)
    });
}
