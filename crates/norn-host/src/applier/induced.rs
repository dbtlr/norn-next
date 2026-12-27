//! The applier's cases that need a failure the environment will not produce:
//! a process that dies at a publication, and another writer landing between
//! a target's staging and its publication.
//!
//! **Each runs the apply in a child.** `norn-fs`'s fault seam arms itself from
//! the process's environment, once, and a process that dies cannot report on
//! itself, so the parent builds the vault and the plan, a child of this same
//! test binary applies it under the arm, and the parent reads what the child
//! left — the tree, the arm's record, and the outcome where the child lived —
//! and then sends the plan again itself.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: the child's inputs and outputs.

use std::path::PathBuf;
use std::process::Command;

use norn_wire::{
    ApplyReport, ErrorDetail, ErrorEnvelope, InterruptionCause, Operation, ResolvedPlan,
};

use super::recompose::unchecked::UNCHECKED_RECOMPOSITION;
use super::tests::{Fixture, applied, creating, deleting, editing, moving, path};

const CHILD: &str = "NORN_APPLIER_CHILD";
const VAULT: &str = "NORN_APPLIER_VAULT";
const DATA: &str = "NORN_APPLIER_DATA";
const PLAN: &str = "NORN_APPLIER_PLAN";
const OUTCOME: &str = "NORN_APPLIER_OUTCOME";
const ARMED: &str = "NORN_FS_ARMED_STAGES";
const HITS: &str = "NORN_FS_ARM_HITS";
const SCHEMA: &str = "NORN_APPLIER_SCHEMA";
const EXISTING_STORE: &str = "NORN_APPLIER_EXISTING_STORE";

/// The switch that has the write kernel publish without reading a target's
/// before-state again (`norn-fs`'s, spelled as that crate reads it).
const UNVERIFIED_PUBLICATION: &str = "NORN_FS_UNVERIFIED_PUBLICATION";

/// What a foreign writer the kernel's seam arms puts at a target's name.
const FOREIGN_BYTES: &str = "bytes a foreign writer put here\n";

/// The child: apply the plan it is handed to the vault it is handed, under
/// whatever the environment arms, and write the outcome as the wire's JSON.
/// Run as an ordinary case with no child variable, it does nothing.
#[test]
fn applier_child() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let var = |name: &str| PathBuf::from(std::env::var_os(name).expect("the child's input"));
    let plan: ResolvedPlan =
        serde_json::from_slice(&std::fs::read(var(PLAN)).expect("the plan")).expect("a plan");
    let database = if std::env::var_os(EXISTING_STORE).is_some() {
        "store.sqlite3"
    } else {
        "child.sqlite3"
    };
    let mut fixture = Fixture::over(None, var(VAULT), var(DATA), database);
    if let Some(schema) = std::env::var_os(SCHEMA) {
        fixture.pin(schema.to_str().expect("a UTF-8 schema"));
    }
    let outcome = fixture
        .apply(plan)
        .into_wire()
        .expect("a child that publishes does not stand down");
    std::fs::write(
        var(OUTCOME),
        serde_json::to_vec(&outcome).expect("an outcome"),
    )
    .expect("the outcome is written");
}

/// What a child applying `plan` over `fixture` under `armed` came to.
struct Child {
    /// Whether it lived to answer.
    lived: bool,
    /// The arm's record: one line per firing.
    hits: String,
    /// Its outcome, where it lived.
    outcome: Option<Result<ApplyReport, ErrorEnvelope>>,
}

fn run_child(fixture: &Fixture, plan: &ResolvedPlan, armed: &str) -> Child {
    run_child_pinned(fixture, plan, armed, None)
}

/// What a child applying `plan` over `fixture` under `armed` came to, with
/// `schema` pinned in its store where one is given.
fn run_child_pinned(
    fixture: &Fixture,
    plan: &ResolvedPlan,
    armed: &str,
    schema: Option<&str>,
) -> Child {
    run_child_switched(fixture, plan, armed, schema, &[])
}

/// What a child applying `plan` over `fixture` under `armed` came to, with
/// `schema` pinned in its store where one is given and each of `switches`
/// set in its environment.
fn run_child_switched(
    fixture: &Fixture,
    plan: &ResolvedPlan,
    armed: &str,
    schema: Option<&str>,
    switches: &[&str],
) -> Child {
    let dir = fixture
        .data
        .join(norn_testkit::scratch::unique_name("child"));
    std::fs::create_dir_all(&dir).expect("the child's directory");
    let (plan_file, outcome_file, hits_file) = (
        dir.join("plan.json"),
        dir.join("outcome.json"),
        dir.join("hits"),
    );
    std::fs::write(&plan_file, serde_json::to_vec(plan).expect("a plan")).expect("the plan");
    std::fs::write(&hits_file, "").expect("the record file");
    let mut command = Command::new(std::env::current_exe().expect("this test binary"));
    if let Some(schema) = schema {
        command.env(SCHEMA, schema);
    }
    for switch in switches {
        command.env(switch, "1");
    }
    command
        .args(["--exact", "applier::induced::applier_child", "--nocapture"])
        .env(CHILD, "1")
        .env(VAULT, &fixture.vault)
        .env(DATA, &fixture.data)
        .env(PLAN, &plan_file)
        .env(OUTCOME, &outcome_file)
        .env(ARMED, armed)
        .env(HITS, &hits_file);
    let output = crate::child_gate::output_of_test_binary(&mut command).expect("the child runs");
    let outcome = std::fs::read(&outcome_file)
        .ok()
        .map(|bytes| serde_json::from_slice(&bytes).expect("an outcome"));
    Child {
        lived: output.status.success(),
        hits: std::fs::read_to_string(&hits_file).expect("the record"),
        outcome,
    }
}

fn envelope(child: &Child) -> &ErrorEnvelope {
    match child.outcome.as_ref().expect("the child answered") {
        Err(envelope) => envelope,
        Ok(report) => panic!("the apply is not applied: {report:?}"),
    }
}

/// A vault and a plan that touches every publication position: a move into
/// a folder it makes, a chain of moves, an edit, a create two folders deep,
/// and a removal, publishing eight times.
fn every_position() -> (Fixture, Vec<Operation>) {
    let fixture = Fixture::new(&[
        ("a.md", "# A\n[[b]]\n"),
        ("b.md", "# B\n"),
        ("e.md", "status draft\n"),
        ("gone.md", "# Gone\n"),
        ("inbox/m.md", "# M\n[[e]]\n"),
    ]);
    let operations = vec![
        moving("inbox/m.md", "archive/m.md"),
        moving("b.md", "c.md"),
        moving("a.md", "b.md"),
        editing("e.md", "draft", "final"),
        creating("deep/new/n.md", "# N\n"),
        deleting("gone.md"),
    ];
    (fixture, operations)
}

const FINAL_TREE: [&str; 8] = [
    "archive",
    "archive/m.md",
    "b.md",
    "c.md",
    "deep",
    "deep/new",
    "deep/new/n.md",
    "e.md",
];

/// **A crash at each publication stage, then a re-send**: dying on create
/// mkdir, create swap, chain-replace swap, removal unlink, or early/final
/// parent-sync is finished whole by re-sending the resolved plan.
#[test]
fn a_plan_a_crash_cut_short_at_any_publication_is_finished_by_sending_it_again() {
    for (stage, ordinal) in [
        ("mkdir", 1),
        ("swap", 1),
        ("swap", 4),
        ("unlink", 6),
        ("parent-sync", 1),
        ("parent-sync", 8),
    ] {
        let (mut fixture, operations) = every_position();
        let plan = fixture.plan(operations);
        let child = run_child(&fixture, &plan, &format!("{stage}@{ordinal}=ends"));
        assert!(
            !child.lived,
            "{stage}@{ordinal}: the child outlived its end"
        );
        assert!(
            child.hits.contains(&format!("stage={stage}")),
            "{stage}@{ordinal}: {}",
            child.hits
        );
        let finished = applied(fixture.apply(plan));
        assert_eq!(
            finished.targets.len(),
            8,
            "{stage}@{ordinal}: every target lands"
        );
        assert_eq!(fixture.tree(), FINAL_TREE, "{stage}@{ordinal}");
        assert_eq!(fixture.read("b.md").as_deref(), Some("# A\n[[c]]\n"));
        assert_eq!(fixture.read("c.md").as_deref(), Some("# B\n"));
        assert!(
            fixture
                .shadows_left()
                .iter()
                .all(|name| !name.contains(&format!("-{}-", std::process::id()))),
            "{stage}@{ordinal}: {:?}",
            fixture.shadows_left()
        );
        fixture.assert_store_is_a_build_from_zero();
    }
}

/// **A foreign edit after staging refuses before anything landed and
/// interrupts after**, and a forced interrupted apply lists only the forced
/// violations on targets that actually landed.
#[test]
fn a_foreign_edit_after_staging_refuses_before_anything_landed_and_interrupts_after() {
    let (fixture, _) = every_position();
    let plan = fixture.plan(vec![
        editing("e.md", "draft", "final"),
        creating("n.md", "n\n"),
    ]);
    let before = fixture.tree();
    let child = run_child(&fixture, &plan, "foreign@1=take");
    let ErrorDetail::PlanRefused {
        checks,
        plan: fresh,
        ..
    } = envelope(&child).detail()
    else {
        panic!("the apply is refused: {:?}", child.outcome);
    };
    assert_eq!(
        *checks,
        vec![norn_wire::RefusedCheck::name_taken(path("n.md"))]
    );
    assert!(
        fresh
            .as_ref()
            .expect("a full answer")
            .operations
            .contains(&editing("e.md", "draft", "final"))
    );
    let mut expected = before;
    expected.push("n.md".to_string());
    expected.sort();
    assert_eq!(fixture.tree(), expected, "only the foreign file is new");
    assert_eq!(fixture.read("e.md").as_deref(), Some("status draft\n"));

    let fixture = Fixture::with_schema(super::tests::TAG_SCHEMA, &[("e.md", "status draft\n")]);
    let mut plan = fixture.plan(vec![
        editing("e.md", "draft", "draft #other"),
        creating("n.md", "# N\n#stray\n"),
    ]);
    plan.force = true;
    let child = run_child_pinned(
        &fixture,
        &plan,
        "foreign@2=edit",
        Some(super::tests::TAG_SCHEMA),
    );
    assert!(child.lived);
    let ErrorDetail::PlanInterrupted {
        landed,
        cause,
        forced,
        ..
    } = envelope(&child).detail()
    else {
        panic!("the apply is interrupted: {:?}", child.outcome);
    };
    assert_eq!(*landed, vec![path("n.md")]);
    assert_eq!(*cause, InterruptionCause::foreign_edit(path("e.md")));
    let forced: Vec<(&str, Option<&str>)> = forced
        .iter()
        .map(|violation| (violation.path.as_str(), violation.target.as_deref()))
        .collect();
    assert_eq!(forced, vec![("n.md", Some("stray"))]);
}

/// **Already-landed progress is reported and committed on interruption, or
/// reported on refusal when no new write happened.**
#[test]
fn an_interruption_or_refusal_reports_and_commits_already_landed_progress() {
    let mut fixture = Fixture::new(&[("e.md", "status draft\n"), ("gone.md", "gone\n")]);
    let plan = fixture.plan(vec![
        creating("n.md", "n\n"),
        editing("e.md", "draft", "final"),
        deleting("gone.md"),
    ]);
    std::fs::remove_file(fixture.vault.join("gone.md")).expect("another writer removes the file");
    let child = run_child_switched(&fixture, &plan, "foreign@2=edit", None, &[EXISTING_STORE]);
    assert!(child.lived);
    assert!(child.hits.contains("stage=foreign"), "{}", child.hits);
    let ErrorDetail::PlanInterrupted { landed, cause, .. } = envelope(&child).detail() else {
        panic!("publication was interrupted: {:?}", child.outcome);
    };
    assert_eq!(*cause, InterruptionCause::foreign_edit(path("e.md")));
    assert_eq!(*landed, vec![path("gone.md"), path("n.md")]);
    assert_eq!(fixture.stored_paths(), vec!["e.md", "n.md"]);

    let fixture = Fixture::new(&[("e.md", "status draft\n"), ("gone.md", "gone\n")]);
    let plan = fixture.plan(vec![editing("e.md", "draft", "final"), deleting("gone.md")]);
    std::fs::remove_file(fixture.vault.join("gone.md")).expect("another writer removes the file");
    let child = run_child_switched(&fixture, &plan, "foreign@1=edit", None, &[EXISTING_STORE]);
    assert!(child.lived);
    let refusal = envelope(&child);
    assert_eq!(refusal.code(), &norn_wire::ReasonCode::VaultPlanRefused);
    let detail = serde_json::to_value(refusal.detail()).expect("the refusal encodes");
    assert_eq!(detail["landed"], serde_json::json!(["gone.md"]));
}

/// **A foreign edit on an interrupted move's source leaves the move
/// unresolved on re-send**, carrying its cascade, and never removes foreign
/// bytes.
#[test]
fn a_foreign_edit_on_an_interrupted_moves_source_leaves_the_move_unresolved() {
    let (mut fixture, _) = every_position();
    let plan = fixture.plan(vec![moving("inbox/m.md", "archive/m.md")]);
    let carried = plan.operations.clone();
    let child = run_child(&fixture, &plan, "foreign@2=edit");
    let ErrorDetail::PlanInterrupted { cause, .. } = envelope(&child).detail() else {
        panic!("the apply is interrupted: {:?}", child.outcome);
    };
    assert_eq!(*cause, InterruptionCause::foreign_edit(path("inbox/m.md")));
    let foreign = fixture.read("inbox/m.md").expect("the foreign edit stands");
    let refused = super::tests::refused(fixture.apply(plan));
    assert!(refused.plan.operations.is_empty(), "{:?}", refused.plan);
    assert_eq!(
        refused
            .unresolved
            .iter()
            .map(|left| left.operation.clone())
            .collect::<Vec<_>>(),
        carried
    );
    assert_eq!(
        fixture.read("inbox/m.md").as_deref(),
        Some(foreign.as_str())
    );
    assert!(refused.forecast.drifted.contains(&path("inbox/m.md")));
}

/// **Staging failures and unsynced landings stop publication** without
/// leaking shadows or publishing later targets.
#[test]
fn a_staging_failure_and_unsynced_landing_stop_publication() {
    let (fixture, _) = every_position();
    let plan = fixture.plan(vec![deleting("a.md"), creating("z.md", "z\n")]);
    let before = fixture.tree();
    let child = run_child(&fixture, &plan, "stage-write=fails");
    assert!(child.lived);
    assert!(matches!(
        envelope(&child).detail(),
        ErrorDetail::WriteFailed { .. }
    ));
    assert_eq!(fixture.tree(), before);
    assert!(fixture.shadows_left().is_empty());

    for (written_first, armed) in [(true, "parent-sync@1=fails"), (false, "parent-sync=fails")] {
        let (fixture, _) = every_position();
        let plan = fixture.plan(vec![
            editing("e.md", "draft", "final"),
            creating("n.md", "n\n"),
        ]);
        if !written_first {
            fixture.write("n.md", "n\n");
        }
        let child = run_child(&fixture, &plan, armed);
        assert!(child.lived, "{armed}");
        assert!(!child.hits.is_empty(), "{armed}: the arm fired");
        if written_first {
            let ErrorDetail::PlanInterrupted { landed, cause, .. } = envelope(&child).detail()
            else {
                panic!("{armed}: the apply is interrupted: {:?}", child.outcome);
            };
            assert_eq!(*landed, vec![path("n.md")], "{armed}");
            assert!(matches!(cause, InterruptionCause::IoFailure { .. }));
        } else {
            let refusal = envelope(&child);
            assert_eq!(refusal.code(), &norn_wire::ReasonCode::VaultWriteFailed);
            assert_eq!(
                serde_json::to_value(refusal.detail()).unwrap()["landed"],
                serde_json::json!(["n.md"])
            );
        }
        assert_eq!(fixture.read("e.md").as_deref(), Some("status draft\n"));
        assert!(fixture.shadows_left().is_empty());
    }
}

/// On a root that folds case, a respell cut short at either step is finished
/// by a re-send, and a rename failure after the content swap commits the
/// first step at the old spelling.
#[test]
fn a_respell_cut_short_at_either_step_is_finished_and_its_first_step_is_committed() {
    if !super::tests::volume_folds(
        "a_respell_cut_short_at_either_step_is_finished_and_its_first_step_is_committed",
    ) {
        return;
    }
    let respelled = || {
        let fixture = Fixture::new(&[("Note.md", "# Note\ndraft\n")]);
        let plan = fixture.plan(vec![
            editing("Note.md", "draft", "final"),
            moving("Note.md", "note.md"),
        ]);
        (fixture, plan)
    };
    for armed in ["swap@1=ends", "respell@1=ends"] {
        let (mut fixture, plan) = respelled();
        let child = run_child(&fixture, &plan, armed);
        assert!(!child.hits.is_empty(), "{armed}: the arm fired");
        assert!(!child.lived, "{armed}");
        applied(fixture.apply(plan));
        assert_eq!(fixture.tree(), vec!["note.md"], "{armed}");
        assert_eq!(fixture.read("note.md").as_deref(), Some("# Note\nfinal\n"));
        fixture.assert_store_is_a_build_from_zero();
    }

    let (fixture, plan) = respelled();
    let child = run_child(&fixture, &plan, "respell@1=fails");
    assert!(child.lived);
    let ErrorDetail::PlanInterrupted { landed, .. } = envelope(&child).detail() else {
        panic!("the respell is interrupted: {:?}", child.outcome);
    };
    assert!(landed.is_empty(), "neither spelling is at its after-state");
    let mut store = norn_store::Store::open(
        fixture.data.join("child.sqlite3"),
        norn_store::StoredPathOrder::AsciiCaseInsensitive,
        crate::DERIVATION_VERSION,
    )
    .expect("the child's store");
    let row = store
        .begin_request()
        .stored_document(&norn_store::DocumentPath::new("Note.md").expect("a path"))
        .expect("a read")
        .expect("the old spelling's row");
    assert_eq!(
        row.content_hash,
        Some(norn_fs::ContentHash::of(b"# Note\nfinal\n").to_string())
    );
}

/// **Adequacy seams prove the after-state recomposition check and
/// publication's second before-state check are each load-bearing**: each
/// refuses doctored bytes or a post-staging foreign edit when on, and only
/// lets them land when that specific check is switched off.
#[test]
fn adequacy_seams_verify_recomposition_and_publication_reverify_checks() {
    let doctored = || {
        let fixture = Fixture::new(&[("a.md", "status draft\n")]);
        let mut plan = fixture.plan(vec![editing("a.md", "draft", "final")]);
        plan.operations[0] = editing("a.md", "draft", "doctored");
        (fixture, plan)
    };
    let (fixture, plan) = doctored();
    let child = run_child(&fixture, &plan, "");
    assert!(child.lived);
    assert_eq!(
        envelope(&child).code(),
        &norn_wire::ReasonCode::RequestPlanInvalid
    );
    assert_eq!(fixture.read("a.md").as_deref(), Some("status draft\n"));

    let (fixture, plan) = doctored();
    let child = run_child_switched(&fixture, &plan, "", None, &[UNCHECKED_RECOMPOSITION]);
    assert!(child.lived);
    assert!(matches!(
        child.outcome,
        Some(Ok(ApplyReport::Applied { .. }))
    ));
    assert_eq!(fixture.read("a.md").as_deref(), Some("status doctored\n"));

    let edited = || {
        let fixture = Fixture::new(&[("e.md", "status draft\n")]);
        let plan = fixture.plan(vec![editing("e.md", "draft", "final")]);
        (fixture, plan)
    };
    let (fixture, plan) = edited();
    let child = run_child(&fixture, &plan, "foreign@1=edit");
    assert!(child.lived);
    let ErrorDetail::PlanRefused { checks, .. } = envelope(&child).detail() else {
        panic!("the apply is refused: {:?}", child.outcome);
    };
    assert_eq!(
        *checks,
        vec![norn_wire::RefusedCheck::drifted(
            path("e.md"),
            norn_wire::FileState::present(crate::planner::compose::content_hash(
                FOREIGN_BYTES.as_bytes()
            ))
        )]
    );
    assert_eq!(fixture.read("e.md").as_deref(), Some(FOREIGN_BYTES));

    let (fixture, plan) = edited();
    let child = run_child_switched(
        &fixture,
        &plan,
        "foreign@1=edit",
        None,
        &[UNVERIFIED_PUBLICATION],
    );
    assert!(child.lived);
    assert!(child.hits.contains("stage=foreign"));
    assert!(matches!(
        child.outcome,
        Some(Ok(ApplyReport::Applied { .. }))
    ));
    assert_eq!(fixture.read("e.md").as_deref(), Some("status final\n"));
}
