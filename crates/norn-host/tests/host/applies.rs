//! **The production apply path, end to end**: a real vault, a real
//! attachment, the one planner and the one applier behind `Host::apply`.

use std::collections::BTreeSet;
use std::path::Path;

use norn_testkit::process::Sandbox;
use norn_wire::{
    AppliedTarget, ApplyMode, ApplyParams, ApplyReport, AuthoredPlan, ChangesetOutcome,
    DocumentPath, ErrorDetail, ErrorEnvelope, FindingKind, FolderPath, Forecast, GetParams,
    GetReport, Operation, OperationId, OperationKind, PlanDocument, PlanFault, ReasonCode,
    RefusedCheck, ResolutionTarget, ResolvedPlan, TargetResult, Transition, VaultAddress,
};

use crate::attach;

const PROFILE: &str = "tiny";
const SUBJECT: &str = "apply-subject.md";
const BEFORE: &str = "# Subject\n\nstatus draft\n";
const MOVED: &str = "moved.md";
const UNTOUCHED: &str = "apply-untouched.md";
const LINKER: &str = "apply-linker.md";
const UNDECODABLE: &[u8] = b"\xff\xfe not utf-8\n";
const TAG_SCHEMA: &str = "version: 1\ntags:\n  declared: [project]\n  undeclared: report\n";
const STATUS_SCHEMA: &str = "version: 1
fields:
  status: { type: text, shape: list }
rules:
  states: { one_of: { status: { values: [todo, done], synonyms: { complete: done } } } }
";
const AGREEMENT_SCHEMA: &str = "version: 1
fields:
  status: { type: text, shape: list }
  count: { type: number, shape: single }
  labels: { type: text, shape: list }
rules:
  states: { one_of: { status: { values: [todo, done], synonyms: { complete: done } } }, max_length: { status: 4 } }
  tasks: { match: { path: 'tasks/**' }, required: { status: } }
  notes: { match: { path: 'notes/**' }, forbidden: { owner: } }
  early: { one_of: { phase: { values: [draft] } } }
  late: { one_of: { phase: { values: [final] } } }
  placed: { match: { frontmatter: { kind: placed } }, allowed_paths: { paths: ['placed/**'] } }
  shelved: { match: { frontmatter: { shelf: top } }, allowed_paths: { paths: ['shelf/**'] } }
";

fn a_vault(label: &str) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), PROFILE).unmeasured();
    std::fs::write(vault.path().join(SUBJECT), BEFORE).expect("write the subject");
    (sandbox, vault)
}

fn an_adopted_vault(label: &str, files: &[(&str, &str)]) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault")).expect("the vault root");
    for (at, content) in files {
        let path = root.join("vault").join(at);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the parent");
        std::fs::write(path, content).expect("write a file");
    }
    (sandbox, attach::Vault::adopt(&root).unmeasured())
}

fn finalizing(vault: &attach::Vault) -> PlanDocument {
    PlanDocument::operations(AuthoredPlan::new(
        VaultAddress::name(vault.name().clone()),
        vec![Operation::new(OperationKind::str_replace(
            DocumentPath::new(SUBJECT).expect("a document path"),
            "draft",
            "final",
        ))],
    ))
}

fn moving_the_subject(vault: &attach::Vault) -> PlanDocument {
    PlanDocument::operations(AuthoredPlan::new(
        VaultAddress::name(vault.name().clone()),
        vec![Operation::new(OperationKind::move_document(
            DocumentPath::new(SUBJECT).expect("a document path"),
            DocumentPath::new(MOVED).expect("a document path"),
        ))],
    ))
}

fn read_back(host: &attach::ServingHost, vault: &attach::Vault) -> String {
    let answered = host
        .get(&GetParams::new(
            VaultAddress::name(vault.name().clone()),
            ResolutionTarget::new("apply-subject#subject").expect("a target"),
        ))
        .expect("an attached vault answers a get");
    let GetReport::Section { body, .. } = answered.answer.report else {
        panic!("a heading anchor answered no section");
    };
    attach::known(&body).text().to_string()
}

fn previewed(host: &attach::ServingHost, plan: PlanDocument) -> (ResolvedPlan, Forecast) {
    let answered = host
        .apply(ApplyParams::new(ApplyMode::Preview, plan))
        .expect("a preview is answered")
        .wait()
        .expect("the plan previews");
    let ApplyReport::Previewed { plan, forecast, .. } = answered.report else {
        panic!("a preview answered {:?}", answered.report);
    };
    (plan, forecast)
}

fn previewed_something(answered: Result<norn_host::PendingApply, ErrorEnvelope>) {
    let answered = answered
        .expect("a preview is answered")
        .wait()
        .expect("the verb previews");
    let ApplyReport::Previewed { plan, .. } = answered.report else {
        panic!("a preview answered {:?}", answered.report);
    };
    assert!(!plan.operations.is_empty(), "the preview planned nothing");
}

fn tree_state(root: &Path) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(root).expect("the root's metadata");
    let mut found = vec![(
        root.to_owned(),
        metadata.ino(),
        metadata.modified().expect("an mtime"),
    )];
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("a listing") {
            let path = entry.expect("an entry").path();
            let metadata = std::fs::symlink_metadata(&path).expect("metadata");
            if metadata.is_dir() {
                pending.push(path.clone());
            }
            found.push((path, metadata.ino(), metadata.modified().expect("an mtime")));
        }
    }
    found.sort();
    found
}

fn linkers_link() -> norn_wire::LinkKey {
    norn_wire::LinkKey::new(
        DocumentPath::new(LINKER).expect("a document path"),
        norn_wire::LinkFamily::Wikilink,
        "apply-subject",
    )
}

fn a_linked_vault(label: &str) -> (Sandbox, attach::Vault) {
    let (sandbox, vault) = a_vault(label);
    std::fs::write(vault.path().join(LINKER), "See [[apply-subject]].\n")
        .expect("write the linker");
    (sandbox, vault)
}

fn a_vault_linking_a_quarantined_file(label: &str) -> (Sandbox, attach::Vault) {
    let (sandbox, vault) = a_vault(label);
    std::fs::write(vault.path().join(LINKER), "See [[apply-quarantined]].\n")
        .expect("write the linker");
    std::fs::write(vault.path().join("apply-quarantined.md"), UNDECODABLE)
        .expect("write the undecodable file");
    (sandbox, vault)
}

fn previewed_then_applied(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    operations: Vec<Operation>,
) -> (norn_wire::ResolvedPlan, Vec<norn_wire::LinkAdvisory>) {
    let (plan, forecast) = previewed(
        host,
        PlanDocument::operations(AuthoredPlan::new(
            VaultAddress::name(vault.name().clone()),
            operations,
        )),
    );
    let applied = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan.clone()),
        ))
        .expect("an apply over a ready vault is admitted")
        .wait()
        .expect("the previewed plan applies");
    let ApplyReport::Applied {
        plan: applied_plan, ..
    } = applied.report
    else {
        panic!("an apply answered {:?}", applied.report);
    };
    assert_eq!(applied_plan, plan, "the apply answered another plan");
    (plan, forecast.links)
}

fn rewriting_the_schema(vault: &attach::Vault, observed: &[u8], content: &str) -> PlanDocument {
    let schema = DocumentPath::new(".norn/schema.yaml").expect("a vault path");
    let hash = norn_wire::ContentHash::new(format!(
        "sha256:{}",
        norn_fs::ContentHash::of(observed).to_hex()
    ))
    .expect("a content hash");
    PlanDocument::operations(AuthoredPlan::new(
        VaultAddress::name(vault.name().clone()),
        vec![
            Operation::new(OperationKind::write_control_file(
                norn_wire::ControlFile::Schema,
                content,
            ))
            .with_conditions(vec![norn_wire::AuthorCondition::content_hash(schema, hash)]),
        ],
    ))
}

type Identity = (&'static str, Option<String>, Option<String>);

fn identities_at(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    path: &str,
) -> BTreeSet<Identity> {
    let mut identities = BTreeSet::new();
    let mut after = None;
    loop {
        let mut params = norn_wire::ValidateParams::new(VaultAddress::name(vault.name().clone()));
        if let Some(cursor) = after.take() {
            params = params.with_after(cursor);
        }
        let answered = host
            .validate(&params)
            .expect("a served vault answers a validate");
        let norn_wire::ValidateReport::Findings { page, .. } = answered.answer.report else {
            panic!("a validate answered {:?}", answered.answer.report);
        };
        identities.extend(
            page.rows
                .iter()
                .filter(|row| row.path.as_str() == path)
                .map(|row| {
                    (
                        row.kind.as_str(),
                        row.target.clone(),
                        row.value.as_ref().map(|head| head.text().to_string()),
                    )
                }),
        );
        match page.next {
            Some(next) => after = Some(next),
            None => return identities,
        }
    }
}

/// Previewing operations and resolved plans writes nothing, forecasts created
/// and emptied folders, and sending back a previewed plan applies and reads back.
#[test]
fn preview_forecast_no_writes_and_round_trip_apply() {
    let (_sandbox, vault) = a_vault("host-applies-round-trip");
    std::fs::create_dir(vault.path().join("inbox")).expect("make the inbox");
    std::fs::write(vault.path().join("inbox/filed.md"), "# Filed\n").expect("write a document");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = tree_state(vault.path());

    // Forecast of created and emptied folders agrees between operations and resolved preview.
    let filing = PlanDocument::operations(AuthoredPlan::new(
        VaultAddress::name(vault.name().clone()),
        vec![Operation::new(OperationKind::move_document(
            DocumentPath::new("inbox/filed.md").expect("a document path"),
            DocumentPath::new("archive/filed.md").expect("a document path"),
        ))],
    ));
    let (move_plan, forecast) = previewed(&host, filing);
    assert_eq!(move_plan.operations.len(), 1);
    assert_eq!(
        forecast,
        Forecast::new(
            Vec::new(),
            vec![FolderPath::new("archive").unwrap()],
            vec![FolderPath::new("inbox").unwrap()],
        )
    );
    assert_eq!(
        previewed(&host, PlanDocument::resolved(move_plan.clone())),
        (move_plan, forecast)
    );

    // Previewing finalizing edit leaves every entry untouched.
    let (plan, _) = previewed(&host, finalizing(&vault));
    assert_eq!(plan.transitions.len(), 1);
    assert_eq!(tree_state(vault.path()), before, "a preview wrote");
    assert!(read_back(&host, &vault).contains("status draft"));

    let applied = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan.clone()),
        ))
        .expect("an apply over a ready vault is admitted")
        .wait()
        .expect("the previewed plan applies");
    let ApplyReport::Applied {
        plan: applied_plan,
        changeset,
        targets,
        ..
    } = applied.report
    else {
        panic!("an apply answered {:?}", applied.report);
    };
    assert_eq!(applied_plan, plan);
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(
        targets,
        vec![AppliedTarget::new(
            DocumentPath::new(SUBJECT).unwrap(),
            TargetResult::Wrote
        )]
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        "# Subject\n\nstatus final\n"
    );
    assert!(read_back(&host, &vault).contains("status final"));
}

/// Unresolved operations, dot-led paths, and cyclic `requires` all refuse
/// without writing anything.
#[test]
fn authored_plan_refusals_unresolved_dot_led_and_dependency_cycle() {
    let (_sandbox, vault) = a_vault("host-applies-authored-refusals");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let absent_text = Operation::new(OperationKind::str_replace(
        DocumentPath::new(SUBJECT).expect("a document path"),
        "no such text",
        "final",
    ));
    let refused = host
        .apply(ApplyParams::new(
            ApplyMode::Preview,
            PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(vault.name().clone()),
                vec![absent_text.clone()],
            )),
        ))
        .expect("a preview is answered")
        .wait()
        .expect_err("unresolved op refused");
    assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
    let ErrorDetail::PlanRefused {
        plan, unresolved, ..
    } = refused.detail()
    else {
        panic!("the refusal carries {:?}", refused.detail());
    };
    assert!(plan.as_ref().expect("a full answer").transitions.is_empty());
    assert_eq!(
        unresolved.iter().map(|l| &l.operation).collect::<Vec<_>>(),
        vec![&absent_text]
    );

    for kind in [
        OperationKind::create_document(
            DocumentPath::new(".trash/made.md").expect("a document path"),
            "# Made\n",
        ),
        OperationKind::move_document(
            DocumentPath::new(SUBJECT).expect("a document path"),
            DocumentPath::new("notes/.moved.md").expect("a document path"),
        ),
    ] {
        let operation = Operation::new(kind);
        let refused = host
            .apply(ApplyParams::new(
                ApplyMode::Preview,
                PlanDocument::operations(AuthoredPlan::new(
                    VaultAddress::name(vault.name().clone()),
                    vec![operation.clone()],
                )),
            ))
            .expect("a preview is answered")
            .wait()
            .expect_err("dot-led path refused");
        assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused {
            plan, unresolved, ..
        } = refused.detail()
        else {
            panic!("the refusal carries {:?}", refused.detail());
        };
        assert!(plan.as_ref().expect("a full answer").transitions.is_empty());
        assert_eq!(
            unresolved.iter().map(|l| &l.operation).collect::<Vec<_>>(),
            vec![&operation]
        );
    }

    let first = OperationId::new("first").unwrap();
    let second = OperationId::new("second").unwrap();
    let edit = |id: &OperationId, requires: &OperationId| {
        Operation::new(OperationKind::str_replace(
            DocumentPath::new(SUBJECT).expect("a document path"),
            "draft",
            "final",
        ))
        .with_id(id.clone())
        .with_requires(vec![requires.clone()])
    };
    let cycle = host
        .apply(ApplyParams::new(
            ApplyMode::Preview,
            PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(vault.name().clone()),
                vec![edit(&first, &second), edit(&second, &first)],
            )),
        ))
        .expect("a preview is answered")
        .wait()
        .expect_err("cycle refused");
    assert_eq!(cycle.code(), &ReasonCode::RequestPlanInvalid);
    assert!(!vault.path().join(".trash/made.md").exists());
    assert!(!vault.path().join("notes/.moved.md").exists());
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        BEFORE
    );
}

#[test]
fn a_move_whose_cascade_into_a_holder_cannot_be_proven_is_refused_with_advice_to_send_fewer() {
    let documents = 2 * norn_text::REWRITE_PROOF_READS;
    let hub = (0..documents)
        .map(|document| format!("[[notes/d{document}]]"))
        .collect::<Vec<_>>()
        .join(" ")
        + "\n";
    let mut files = vec![("hub.md".to_string(), hub.clone())];
    files.extend(
        (0..documents).map(|document| (format!("notes/d{document}.md"), format!("d{document}\n"))),
    );
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(at, text)| (at.as_str(), text.as_str()))
        .collect();
    let (_sandbox, vault) = an_adopted_vault("host-applies-unproven-cascade", &files);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let moving = Operation::new(OperationKind::move_folder(
        FolderPath::new("notes").expect("a folder path"),
        FolderPath::new("odd`").expect("a folder path"),
    ));
    let plan = PlanDocument::operations(AuthoredPlan::new(
        VaultAddress::name(vault.name().clone()),
        vec![moving],
    ));

    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        let refused = host
            .apply(ApplyParams::new(mode, plan.clone()))
            .expect("a plan over a ready vault is admitted")
            .wait()
            .expect_err("an unproven cascade is refused");
        assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused { unresolved, .. } = refused.detail() else {
            panic!("the refusal carries {:?}", refused.detail());
        };
        assert_eq!(unresolved.len(), documents);
        for left in unresolved {
            let norn_wire::UnresolvedReason::NoLongerResolves { detail, .. } = &left.reason else {
                panic!("left out for {:?}", left.reason);
            };
            assert!(
                detail.contains("`hub.md`") && detail.contains("fewer") && detail.contains("retry"),
                "{detail}"
            );
        }
    }
    assert_eq!(
        std::fs::read_to_string(vault.path().join("hub.md")).unwrap(),
        hub
    );
    assert!(vault.path().join("notes/d0.md").is_file());
}

/// Resolved plan preview matches apply for disagreeing transitions, extra
/// untouched transitions, drifted targets, and already-landed interrupted moves.
#[test]
fn resolved_plan_transitions_drift_and_interrupted_apply() {
    let (_sandbox, vault) = a_vault("host-applies-resolved-checks");
    std::fs::write(vault.path().join(UNTOUCHED), "# Untouched\n").expect("write a bystander");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let (edit_plan, _) = previewed(&host, finalizing(&vault));

    // Duplicate transition -> TransitionsDisagree naming SUBJECT.
    let mut dup = edit_plan.clone();
    dup.transitions.push(dup.transitions[0].clone());
    let prev_dup = host
        .apply(ApplyParams::new(
            ApplyMode::Preview,
            PlanDocument::resolved(dup.clone()),
        ))
        .expect("answered")
        .wait()
        .expect_err("invalid");
    let app_dup = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(dup),
        ))
        .expect("answered")
        .wait()
        .expect_err("invalid");
    assert_eq!(prev_dup.code(), &ReasonCode::RequestPlanInvalid);
    assert_eq!(prev_dup.detail(), app_dup.detail());
    let ErrorDetail::PlanInvalid {
        fault: PlanFault::TransitionsDisagree { paths, .. },
        ..
    } = prev_dup.detail()
    else {
        panic!("unexpected detail: {:?}", prev_dup.detail());
    };
    assert_eq!(paths, &vec![DocumentPath::new(SUBJECT).unwrap()]);

    // Extra transition for untouched file -> TransitionsDisagree naming UNTOUCHED.
    let mut extra = edit_plan.clone();
    let t0 = extra.transitions[0].clone();
    extra.transitions.push(Transition::new(
        DocumentPath::new(UNTOUCHED).unwrap(),
        t0.before,
        t0.after,
    ));
    let prev_extra = host
        .apply(ApplyParams::new(
            ApplyMode::Preview,
            PlanDocument::resolved(extra.clone()),
        ))
        .expect("answered")
        .wait()
        .expect_err("invalid");
    let app_extra = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(extra),
        ))
        .expect("answered")
        .wait()
        .expect_err("invalid");
    assert_eq!(prev_extra.code(), &ReasonCode::RequestPlanInvalid);
    assert_eq!(prev_extra.detail(), app_extra.detail());
    let ErrorDetail::PlanInvalid {
        fault: PlanFault::TransitionsDisagree { paths, .. },
        ..
    } = prev_extra.detail()
    else {
        panic!("unexpected detail: {:?}", prev_extra.detail());
    };
    assert_eq!(paths, &vec![DocumentPath::new(UNTOUCHED).unwrap()]);

    // Interrupted move (already renamed on disk) previews as itself and applies cleanly.
    let (move_plan, _) = previewed(&host, moving_the_subject(&vault));
    std::fs::rename(vault.path().join(SUBJECT), vault.path().join(MOVED))
        .expect("the move lands by hand");
    let (again, forecast) = previewed(&host, PlanDocument::resolved(move_plan.clone()));
    assert_eq!(again, move_plan);
    assert!(forecast.drifted.is_empty());
    let applied = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(move_plan.clone()),
        ))
        .expect("admitted")
        .wait()
        .expect("applies");
    let ApplyReport::Applied { plan: carried, .. } = applied.report else {
        panic!("an apply answered {:?}", applied.report);
    };
    assert_eq!(carried, move_plan);

    // Drifted target refuses preview as apply refuses.
    std::fs::write(vault.path().join(SUBJECT), "# Subject\n\nstatus other\n")
        .expect("another writer edits the subject");
    let refused = host
        .apply(ApplyParams::new(
            ApplyMode::Preview,
            PlanDocument::resolved(edit_plan),
        ))
        .expect("answered")
        .wait()
        .expect_err("drifted plan refused");
    assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
    let ErrorDetail::PlanRefused { forecast, .. } = refused.detail() else {
        panic!("the refusal carries {:?}", refused.detail());
    };
    let forecast = forecast.as_ref().expect("a full answer");
    assert_eq!(forecast.drifted, vec![DocumentPath::new(SUBJECT).unwrap()]);
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        "# Subject\n\nstatus other\n"
    );
}

#[test]
fn a_resolved_plan_aimed_through_a_folder_since_linked_out_previews_as_its_apply_refuses() {
    let (sandbox, vault) = a_vault("host-applies-preview-linked-folder");
    let held = "# Held\n\nstatus draft\n";
    std::fs::create_dir(vault.path().join("linked")).expect("make the folder");
    std::fs::write(vault.path().join("linked/held.md"), held).expect("write the held document");
    let outside = sandbox.work_dir().join("outside");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let document = |text: &str| DocumentPath::new(text).expect("a document path");
    let shapes = [
        (
            OperationKind::create_document(document("linked/fresh.md"), "# Fresh\n"),
            "linked/fresh.md",
        ),
        (
            OperationKind::str_replace(document("linked/held.md"), "draft", "final"),
            "linked/held.md",
        ),
        (
            OperationKind::move_document(document(SUBJECT), document("linked/moved.md")),
            "linked/moved.md",
        ),
        (
            OperationKind::delete_document(document("linked/held.md")),
            "linked/held.md",
        ),
    ];
    let plans: Vec<(ResolvedPlan, &str)> = shapes
        .into_iter()
        .map(|(kind, at)| {
            let operations = PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(vault.name().clone()),
                vec![Operation::new(kind)],
            ));
            (previewed(&host, operations).0, at)
        })
        .collect();
    std::fs::rename(vault.path().join("linked"), &outside).expect("the folder moves out");
    std::os::unix::fs::symlink(&outside, vault.path().join("linked"))
        .expect("a link in the folder's place");

    for (plan, at) in plans {
        let answer = |mode| {
            host.apply(ApplyParams::new(mode, PlanDocument::resolved(plan.clone())))
                .expect("the request is answered")
                .wait()
                .expect_err("a plan aimed through a link is refused")
        };
        let prev = answer(ApplyMode::Preview);
        let app = answer(ApplyMode::Apply);
        let refusal = |answered: &ErrorEnvelope| {
            assert_eq!(answered.code(), &ReasonCode::VaultPlanRefused, "{at}");
            let ErrorDetail::PlanRefused {
                checks, forecast, ..
            } = answered.detail()
            else {
                panic!("{at}: the refusal carries {:?}", answered.detail());
            };
            let forecast = forecast.as_ref().expect("a full answer");
            (checks.clone(), forecast.drifted.clone())
        };
        let prev = refusal(&prev);
        assert_eq!(prev, refusal(&app), "{at}");
        assert_eq!(
            prev,
            (
                vec![RefusedCheck::drifted(
                    document(at),
                    norn_wire::FileState::absent()
                )],
                vec![document(at)],
            ),
            "{at}"
        );
    }
    let mut outside_entries: Vec<String> = std::fs::read_dir(&outside)
        .expect("the folder outside lists")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    outside_entries.sort();
    assert_eq!(outside_entries, vec!["held.md".to_string()]);
    assert_eq!(
        std::fs::read_to_string(outside.join("held.md")).unwrap(),
        held
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        BEFORE
    );
}

#[test]
fn every_verbs_preview_leaves_every_entry_of_the_vault_as_it_was() {
    use norn_wire::{
        AuthoredValue, DeleteParams, DocumentEdit, EditParams, FieldChange, InitParams, InitReport,
        MigrateParams, MigrateReport, MoveParams, MoveSubject, NewParams, NewSubject, Predicate,
        RewriteWikilinkParams, SetParams, ValueMap, Variables, WriteTarget,
    };

    let (_sandbox, vault) = an_adopted_vault(
        "host-applies-every-preview",
        &[
            ("subject.md", "---\nstatus: draft\n---\n# Subject\n"),
            ("holder.md", "See [[subject]] and [[gone]].\n"),
            ("gone.md", "# Gone\n"),
            ("target.md", "# Target\n"),
            ("folder/one.md", "# One\n[[two]]\n"),
            ("folder/two.md", "# Two\n"),
        ],
    );
    let host = vault.host();
    let lease = attach::attach_and_wait(&host, vault.name());
    let address = || VaultAddress::name(vault.name().clone());
    let at = |text: &str| DocumentPath::new(text).expect("a document path");
    let folder = |text: &str| FolderPath::new(text).expect("a folder path");
    let named = |text: &str| ResolutionTarget::new(text).expect("a target");
    let preview = ApplyMode::Preview;
    let shelving = || vec![FieldChange::set("status", AuthoredValue::string("shelved"))];
    let before = tree_state(vault.path());

    previewed_something(host.set(SetParams::new(
        address(),
        preview,
        WriteTarget::path(at("subject.md")),
        shelving(),
    )));
    previewed_something(host.set(SetParams::new(
        address(),
        preview,
        WriteTarget::matching([Predicate::equal_to("status", "draft")]),
        shelving(),
    )));
    previewed_something(host.edit(EditParams::new(
        address(),
        preview,
        at("subject.md"),
        vec![DocumentEdit::replace_body("# Rewritten\n")],
    )));
    previewed_something(host.new_document(NewParams::new(
        address(),
        preview,
        at("fresh/new.md"),
        "# New\n",
    )));
    previewed_something(host.move_path(MoveParams::new(
        address(),
        preview,
        MoveSubject::document(at("subject.md"), at("moved/renamed.md")),
    )));
    previewed_something(host.move_path(MoveParams::new(
        address(),
        preview,
        MoveSubject::folder(folder("folder"), folder("moved/folder")),
    )));
    previewed_something(host.delete(
        DeleteParams::new(address(), preview, at("gone.md")).rewriting_to(named("target")),
    ));
    previewed_something(host.rewrite_wikilink(RewriteWikilinkParams::new(
        address(),
        preview,
        named("subject"),
        named("target"),
    )));
    let init = host
        .init(&InitParams::new(address(), preview))
        .expect("an init preview answers");
    assert!(matches!(init, InitReport::Scaffolded { .. }));
    assert_eq!(
        host.vault_migrate(&MigrateParams::new(address(), preview))
            .expect("a migrate preview answers"),
        MigrateReport::already_current()
    );
    assert_eq!(
        tree_state(vault.path()),
        before,
        "a preview wrote to the vault"
    );
    drop(lease);
    drop(host);

    let (_ruled_sandbox, ruled) = an_adopted_vault(
        "host-applies-every-preview-ruled",
        &[
            (
                ".norn/schema.yaml",
                "version: 1\ncreatable:\n  task:\n    target: \"tasks/{{seq}}.md\"\n",
            ),
            ("a.md", "# A\n"),
        ],
    );
    let ruled_host = ruled.host();
    let _ruled_lease = attach::attach_and_wait(&ruled_host, ruled.name());
    let ruled_address = || VaultAddress::name(ruled.name().clone());
    let before = tree_state(ruled.path());

    previewed_something(ruled_host.new_document(NewParams::for_subject(
        ruled_address(),
        preview,
        NewSubject::by_rule(
            "task",
            Variables::default(),
            ValueMap::default(),
            Some("Body.\n".to_string()),
        ),
    )));
    #[cfg(feature = "induced-failure")]
    {
        use norn_config::migration::{Format, Ladder, Step};
        let schema = Ladder {
            format: Format::Yaml,
            current: 2,
            version_of: |text| Ok(if text.contains("# migrated\n") { 2 } else { 1 }),
            steps: vec![Step {
                from: 1,
                rewrite: |text| format!("{text}# migrated\n"),
            }],
        };
        let migrated = ruled_host
            .vault_migrate_with_ladders(
                &MigrateParams::new(ruled_address(), preview),
                &schema,
                &Ladder::config(),
            )
            .expect("a migrate preview answers");
        assert!(matches!(migrated, MigrateReport::Migrated { .. }));
    }
    assert_eq!(
        tree_state(ruled.path()),
        before,
        "a preview wrote to the vault"
    );
}

/// Unforced operations violating the schema refuse identically in preview and
/// apply without writing; forced operations preview and apply the violation.
#[test]
fn schema_violation_refusal_and_forced_apply() {
    let (_sandbox, vault) = a_vault("host-applies-schema-gate");
    std::fs::write(vault.path().join(".norn/schema.yaml"), TAG_SCHEMA).expect("write the schema");
    std::fs::write(
        vault.path().join(SUBJECT),
        "---\ntags: [project]\n---\n# Subject\n\nstatus draft\n",
    )
    .expect("write the subject");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = tree_state(vault.path());

    let tagging = PlanDocument::operations(AuthoredPlan::new(
        VaultAddress::name(vault.name().clone()),
        vec![Operation::new(OperationKind::str_replace(
            DocumentPath::new(SUBJECT).expect("a document path"),
            "draft",
            "draft #stray",
        ))],
    ));
    let prev = host
        .apply(ApplyParams::new(ApplyMode::Preview, tagging.clone()))
        .expect("answered")
        .wait()
        .expect_err("refused");
    assert_eq!(tree_state(vault.path()), before);
    let app = host
        .apply(ApplyParams::new(ApplyMode::Apply, tagging))
        .expect("answered")
        .wait()
        .expect_err("refused");
    assert_eq!(prev.code(), &ReasonCode::VaultPlanRefused);
    assert_eq!(prev.detail(), app.detail());
    let ErrorDetail::PlanRefused { checks, .. } = prev.detail() else {
        panic!("the preview answered {:?}", prev.detail());
    };
    assert!(matches!(
        checks.as_slice(),
        [RefusedCheck::SchemaViolation { violation, .. }]
            if violation.path == DocumentPath::new(SUBJECT).unwrap()
                && violation.kind == FindingKind::UndeclaredTag
                && violation.target.as_deref() == Some("stray")
    ));

    let pushing = PlanDocument::operations(
        AuthoredPlan::new(
            VaultAddress::name(vault.name().clone()),
            vec![Operation::new(OperationKind::push_frontmatter(
                norn_wire::WriteTarget::path(DocumentPath::new(SUBJECT).expect("a document path")),
                "tags",
                norn_wire::AuthoredValue::string("stray"),
            ))],
        )
        .with_force(true),
    );
    let (plan, forecast) = previewed(&host, pushing);
    assert!(plan.force);
    let [violation] = forecast.forced.as_slice() else {
        panic!("the preview lists one forced violation: {forecast:?}");
    };
    assert_eq!(violation.kind, FindingKind::UndeclaredTag);
    assert_eq!(violation.target.as_deref(), Some("stray"));
    let answered = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan.clone()),
        ))
        .expect("the apply is admitted")
        .wait()
        .expect("the forced plan applies");
    let ApplyReport::Applied {
        plan: applied,
        forced,
        ..
    } = answered.report
    else {
        panic!("an apply answered {:?}", answered.report);
    };
    assert_eq!(applied, plan);
    assert_eq!(forced, forecast.forced);
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        "---\ntags: [project, stray]\n---\n# Subject\n\nstatus draft\n"
    );
}

#[test]
fn a_write_refuses_an_element_violation_it_introduces_and_not_one_standing() {
    let (_sandbox, vault) = a_vault("host-applies-element-gate");
    std::fs::write(vault.path().join(".norn/schema.yaml"), STATUS_SCHEMA)
        .expect("write the schema");
    std::fs::write(
        vault.path().join(SUBJECT),
        "---\nstatus: [complete, bogus]\n---\n# Subject\n",
    )
    .expect("write the subject");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let setting = |values: &[&str]| {
        PlanDocument::operations(AuthoredPlan::new(
            VaultAddress::name(vault.name().clone()),
            vec![Operation::new(OperationKind::set_frontmatter(
                norn_wire::WriteTarget::path(DocumentPath::new(SUBJECT).expect("a document path")),
                "status",
                norn_wire::AuthoredValue::List(
                    values
                        .iter()
                        .map(|value| norn_wire::AuthoredValue::string(*value))
                        .collect(),
                ),
            ))],
        ))
    };

    host.apply(ApplyParams::new(
        ApplyMode::Apply,
        setting(&["done", "bogus"]),
    ))
    .expect("the apply is admitted")
    .wait()
    .expect("a write leaving a standing violation as it stood applies");
    let written = "---\nstatus: [done, bogus]\n---\n# Subject\n";
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        written
    );

    let answer = |mode| {
        host.apply(ApplyParams::new(mode, setting(&["done", "bogus", "wrong"])))
            .expect("the request is answered")
            .wait()
            .expect_err("a write introducing a violation is refused")
    };
    let prev = answer(ApplyMode::Preview);
    let app = answer(ApplyMode::Apply);
    assert_eq!(prev.detail(), app.detail());
    let ErrorDetail::PlanRefused { checks, .. } = prev.detail() else {
        panic!("the preview answered {:?}", prev.detail());
    };
    let refused: Vec<(FindingKind, Option<&str>, Option<&str>)> = checks
        .iter()
        .map(|check| match check {
            RefusedCheck::SchemaViolation { violation, .. } => (
                violation.kind,
                violation.target.as_deref(),
                violation.value.as_ref().map(|head| head.text()),
            ),
            other => panic!("a schema check: {other:?}"),
        })
        .collect();
    assert_eq!(
        refused,
        [(FindingKind::NotOneOf, Some("status"), Some("wrong"))]
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SUBJECT)).unwrap(),
        written
    );
}

#[test]
fn a_write_the_gate_admits_leaves_no_finding_the_validator_did_not_already_report() {
    let (_sandbox, vault) = a_vault("host-applies-gate-agreement");
    std::fs::write(vault.path().join(".norn/schema.yaml"), AGREEMENT_SCHEMA)
        .expect("write the schema");
    std::fs::write(
        vault.path().join(SUBJECT),
        "---\nstatus: [complete, bogus]\n---\n# Subject\n",
    )
    .expect("write the subject");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let path = |path: &str| DocumentPath::new(path).expect("a document path");
    let target = |at: &str| norn_wire::WriteTarget::path(path(at));
    let text = norn_wire::AuthoredValue::string;
    let moved = "tasks/apply-subject.md";
    let writes: Vec<(&str, &str, &str, OperationKind, &[FindingKind])> = vec![
        (
            "a set leaving a standing element",
            SUBJECT,
            SUBJECT,
            OperationKind::set_frontmatter(
                target(SUBJECT),
                "status",
                norn_wire::AuthoredValue::List(vec![text("done"), text("bogus")]),
            ),
            &[],
        ),
        (
            "a push of an element outside the set and past the limit",
            SUBJECT,
            SUBJECT,
            OperationKind::push_frontmatter(target(SUBJECT), "status", text("wrong")),
            &[FindingKind::NotOneOf, FindingKind::TooLong],
        ),
        (
            "a pop of that element",
            SUBJECT,
            SUBJECT,
            OperationKind::pop_frontmatter(target(SUBJECT), "status", text("wrong")),
            &[],
        ),
        (
            "a move into the area requiring the field it holds",
            SUBJECT,
            moved,
            OperationKind::move_document(path(SUBJECT), path(moved)),
            &[],
        ),
        (
            "a removal of the field the area requires",
            moved,
            moved,
            OperationKind::remove_frontmatter(target(moved), "status"),
            &[FindingKind::RequiredMissing],
        ),
        (
            "a create lacking the field its area requires",
            "tasks/bare.md",
            "tasks/bare.md",
            OperationKind::create_document(path("tasks/bare.md"), "# Bare\n"),
            &[FindingKind::RequiredMissing],
        ),
        (
            "a create holding the field its area forbids",
            "notes/owned.md",
            "notes/owned.md",
            OperationKind::create_document(
                path("notes/owned.md"),
                "---\nowner: me\n---\n# Owned\n",
            ),
            &[FindingKind::Forbidden],
        ),
        (
            "a set of a field whose closed sets share no member",
            "notes/owned.md",
            "notes/owned.md",
            OperationKind::set_frontmatter(target("notes/owned.md"), "phase", text("draft")),
            &[FindingKind::FieldRulesConflict],
        ),
        (
            "a swap of a conflicted field's whole value",
            "notes/owned.md",
            "notes/owned.md",
            OperationKind::set_frontmatter(target("notes/owned.md"), "phase", text("final")),
            &[FindingKind::FieldRulesConflict],
        ),
        (
            "a swap of a forbidden field's whole value",
            "notes/owned.md",
            "notes/owned.md",
            OperationKind::set_frontmatter(target("notes/owned.md"), "owner", text("you")),
            &[FindingKind::Forbidden],
        ),
        (
            "a write beside a standing missing field",
            "tasks/bare.md",
            "tasks/bare.md",
            OperationKind::set_frontmatter(target("tasks/bare.md"), "title", text("Bare")),
            &[],
        ),
        (
            "a create in its rule's place",
            "placed/a.md",
            "placed/a.md",
            OperationKind::create_document(path("placed/a.md"), "---\nkind: placed\n---\n# A\n"),
            &[],
        ),
        (
            "a move out of its rule's place",
            "placed/a.md",
            "loose/a.md",
            OperationKind::move_document(path("placed/a.md"), path("loose/a.md")),
            &[FindingKind::Misplaced],
        ),
        (
            "a create two rules place in no common place",
            "placed/b.md",
            "placed/b.md",
            OperationKind::create_document(
                path("placed/b.md"),
                "---\nkind: placed\nshelf: top\n---\n# B\n",
            ),
            &[FindingKind::DocumentRulesConflict],
        ),
        (
            "a value of the wrong type",
            moved,
            moved,
            OperationKind::set_frontmatter(target(moved), "count", text("many")),
            &[FindingKind::TypeMismatch],
        ),
        (
            "a value of the wrong shape",
            moved,
            moved,
            OperationKind::set_frontmatter(target(moved), "labels", text("loose")),
            &[FindingKind::ShapeMismatch],
        ),
        (
            "a swap of a misshaped field's whole value",
            moved,
            moved,
            OperationKind::set_frontmatter(target(moved), "labels", text("tight")),
            &[FindingKind::ShapeMismatch],
        ),
    ];

    for (write, from, to, operation, refused_as) in writes {
        let plan = |force| {
            PlanDocument::operations(
                AuthoredPlan::new(
                    VaultAddress::name(vault.name().clone()),
                    vec![Operation::new(operation.clone())],
                )
                .with_force(force),
            )
        };
        let before = identities_at(&host, &vault, from);
        let refused: BTreeSet<Identity> = match host
            .apply(ApplyParams::new(ApplyMode::Preview, plan(false)))
            .expect("the request is answered")
            .wait()
        {
            Ok(_) => BTreeSet::new(),
            Err(error) => {
                let ErrorDetail::PlanRefused { checks, .. } = error.detail() else {
                    panic!("{write}: the preview answered {:?}", error.detail());
                };
                checks
                    .iter()
                    .map(|check| match check {
                        RefusedCheck::SchemaViolation { violation, .. } => (
                            violation.kind.as_str(),
                            violation.target.clone(),
                            violation.value.as_ref().map(|head| head.text().to_string()),
                        ),
                        other => panic!("{write}: a schema check: {other:?}"),
                    })
                    .collect()
            }
        };
        host.apply(ApplyParams::new(ApplyMode::Apply, plan(true)))
            .expect("the apply is admitted")
            .wait()
            .unwrap_or_else(|error| panic!("{write}: the forced write applies: {error:?}"));
        let after = identities_at(&host, &vault, to);
        let introduced: BTreeSet<Identity> = after.difference(&before).cloned().collect();

        assert_eq!(refused, introduced, "{write}");
        let kinds: BTreeSet<&str> = refused.iter().map(|(kind, _, _)| *kind).collect();
        let expected: BTreeSet<&str> = refused_as.iter().map(FindingKind::as_str).collect();
        assert_eq!(kinds, expected, "{write}");
    }
}

/// Link conditions and advisories across move, breaking delete, and ambiguous
/// move cascade skipping.
#[test]
fn link_conditions_on_move_breaking_delete_and_ambiguous_cascade() {
    let (_sandbox, vault) = a_linked_vault("host-applies-link-conditions");
    for (at, body) in [
        ("twin-a/apply-twin.md", "a twin\n"),
        ("twin-b/apply-twin.md", "b twin\n"),
        ("apply-twin-linker.md", "See [[apply-twin]].\n"),
    ] {
        let at = vault.path().join(at);
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("make the folder");
        std::fs::write(at, body).expect("write the document");
    }
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    // 1. Move records link resolution transition with no link advisory.
    let moved = DocumentPath::new("archive/apply-subject.md").expect("a document path");
    let (move_plan, move_advisories) = previewed_then_applied(
        &host,
        &vault,
        vec![Operation::new(OperationKind::move_document(
            DocumentPath::new(SUBJECT).expect("a document path"),
            moved.clone(),
        ))],
    );
    assert_eq!(
        move_plan.conditions,
        vec![norn_wire::PlanCondition::link_resolution(
            linkers_link(),
            norn_wire::Resolves::one(DocumentPath::new(SUBJECT).unwrap()),
            norn_wire::Resolves::one(moved.clone()),
        )]
    );
    assert!(move_advisories.is_empty());
    assert!(vault.path().join(moved.as_str()).exists());

    // 2. Delete breaking links advises left_broken and records transition to none.
    let deleting = || {
        PlanDocument::operations(AuthoredPlan::new(
            VaultAddress::name(vault.name().clone()),
            vec![Operation::new(
                OperationKind::delete_document_breaking_links(moved.clone()),
            )],
        ))
    };
    let (del_plan, del_forecast) = previewed(&host, deleting());
    assert_eq!(
        del_forecast.links,
        vec![norn_wire::LinkAdvisory::left_broken(linkers_link())]
    );
    assert_eq!(
        del_plan.conditions,
        vec![norn_wire::PlanCondition::link_resolution(
            linkers_link(),
            norn_wire::Resolves::one(moved.clone()),
            norn_wire::Resolves::none(),
        )]
    );
    let applied = host
        .apply(ApplyParams::new(ApplyMode::Apply, deleting()))
        .expect("admitted")
        .wait()
        .expect("applies");
    let ApplyReport::Applied {
        plan: applied_plan, ..
    } = applied.report
    else {
        panic!("an apply answered {:?}", applied.report);
    };
    assert_eq!(applied_plan, del_plan);
    assert!(!vault.path().join(moved.as_str()).exists());

    // 3. Move among ambiguous link members skips rewriting the ambiguous link.
    let (amb_plan, amb_advisories) = previewed_then_applied(
        &host,
        &vault,
        vec![Operation::new(OperationKind::move_document(
            DocumentPath::new("twin-a/apply-twin.md").expect("a document path"),
            DocumentPath::new("twin-c/apply-twin.md").expect("a document path"),
        ))],
    );
    assert_eq!(amb_plan.conditions, vec![]);
    assert_eq!(
        amb_advisories,
        vec![norn_wire::LinkAdvisory::skipped_ambiguous(
            norn_wire::LinkKey::new(
                DocumentPath::new("apply-twin-linker.md").expect("a document path"),
                norn_wire::LinkFamily::Wikilink,
                "apply-twin",
            )
        )]
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join("apply-twin-linker.md")).unwrap(),
        "See [[apply-twin]].\n"
    );
}

/// Moving or deleting a quarantined file records no link change; if repaired on
/// disk before apply, drift refuses with a fresh plan that reads links.
#[test]
fn quarantined_files_move_delete_and_repaired_drift() {
    let reads_links = |plan: &ResolvedPlan| {
        plan.conditions
            .iter()
            .any(|condition| matches!(condition, norn_wire::PlanCondition::LinkResolution { .. }))
    };
    {
        let (_sandbox, vault) = a_vault_linking_a_quarantined_file("host-applies-quarantine-ops");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());

        let (move_plan, move_advised) = previewed_then_applied(
            &host,
            &vault,
            vec![Operation::new(OperationKind::move_document(
                DocumentPath::new("apply-quarantined.md").expect("a document path"),
                DocumentPath::new("elsewhere/apply-quarantined.md").expect("a document path"),
            ))],
        );
        assert!(!reads_links(&move_plan));
        assert!(move_advised.is_empty());
        assert!(vault.path().join("elsewhere/apply-quarantined.md").exists());

        let (del_plan, del_advised) = previewed_then_applied(
            &host,
            &vault,
            vec![Operation::new(OperationKind::delete_document(
                DocumentPath::new("elsewhere/apply-quarantined.md").expect("a document path"),
            ))],
        );
        assert!(!reads_links(&del_plan));
        assert!(del_advised.is_empty());
        assert!(!del_plan.transitions[0].before.is_document());
        assert!(!vault.path().join("elsewhere/apply-quarantined.md").exists());
    }
    {
        let (_sandbox, vault) =
            a_vault_linking_a_quarantined_file("host-applies-quarantine-repaired");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let (plan, _) = previewed(
            &host,
            PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(vault.name().clone()),
                vec![Operation::new(OperationKind::move_document(
                    DocumentPath::new("apply-quarantined.md").expect("a document path"),
                    DocumentPath::new("elsewhere/apply-quarantined.md").expect("a document path"),
                ))],
            )),
        );
        assert!(!reads_links(&plan));
        std::fs::write(vault.path().join("apply-quarantined.md"), "# Repaired\n")
            .expect("another writer repairs the quarantined file");

        let refused = host
            .apply(ApplyParams::new(
                ApplyMode::Apply,
                PlanDocument::resolved(plan),
            ))
            .expect("admitted")
            .wait()
            .expect_err("a drifted plan applied");
        assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused { plan: fresh, .. } = refused.detail() else {
            panic!("the refusal carries {:?}", refused.detail());
        };
        assert!(reads_links(fresh.as_ref().expect("a full answer")));
        assert_eq!(
            std::fs::read_to_string(vault.path().join("apply-quarantined.md")).unwrap(),
            "# Repaired\n"
        );
        assert!(!vault.path().join("elsewhere/apply-quarantined.md").exists());
    }
}

/// Guarded schema replacement lands and rejects stale guards; external schema
/// source writes land at the source leaving the default path untouched.
#[test]
fn control_file_schema_replace_guard_and_external_schema_source() {
    {
        let (_sandbox, vault) = a_vault("host-applies-control-file");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let migrated = "version: 1\n# migrated\n";

        let applied = host
            .apply(ApplyParams::new(
                ApplyMode::Apply,
                rewriting_the_schema(&vault, attach::SCHEMA, migrated),
            ))
            .expect("admitted")
            .wait()
            .expect("the schema write applies");
        let ApplyReport::Applied {
            changeset, targets, ..
        } = applied.report
        else {
            panic!("an apply answered {:?}", applied.report);
        };
        assert_eq!(changeset, ChangesetOutcome::Committed);
        assert_eq!(
            targets,
            vec![AppliedTarget::new(
                DocumentPath::new(".norn/schema.yaml").unwrap(),
                TargetResult::Wrote
            )]
        );
        assert_eq!(
            std::fs::read_to_string(vault.path().join(".norn/schema.yaml")).unwrap(),
            migrated
        );

        let refused = host
            .apply(ApplyParams::new(
                ApplyMode::Apply,
                rewriting_the_schema(&vault, attach::SCHEMA, "version: 1\n# again\n"),
            ))
            .expect("admitted")
            .wait()
            .expect_err("a stale guard is refused");
        assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused { unresolved, .. } = refused.detail() else {
            panic!("refused with {:?}", refused.detail());
        };
        assert_eq!(unresolved.len(), 1);
        assert_eq!(
            std::fs::read_to_string(vault.path().join(".norn/schema.yaml")).unwrap(),
            migrated
        );
    }
    {
        let (sandbox, vault) = a_vault("host-applies-schema-elsewhere");
        let source = sandbox.work_dir().join("shared/schema.yaml");
        std::fs::create_dir_all(source.parent().expect("a parent")).expect("the folder");
        std::fs::write(&source, "version: 1\n").expect("the schema");
        let host = vault.host_reading_schema_from(
            norn_config::registry::SchemaSource::new(&source).expect("a schema source"),
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        let default = std::fs::read(vault.path().join(".norn/schema.yaml")).expect("a default");

        host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::operations(AuthoredPlan::new(
                VaultAddress::name(vault.name().clone()),
                vec![Operation::new(OperationKind::write_control_file(
                    norn_wire::ControlFile::Schema,
                    "version: 1\n# mine\n",
                ))],
            )),
        ))
        .expect("admitted")
        .wait()
        .expect("a schema write at the source lands");
        assert_eq!(
            std::fs::read_to_string(&source).expect("the source stands"),
            "version: 1\n# mine\n"
        );
        assert_eq!(
            std::fs::read(vault.path().join(".norn/schema.yaml")).expect("the default stands"),
            default
        );
    }
}
