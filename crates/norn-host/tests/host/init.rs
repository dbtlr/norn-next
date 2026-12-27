//! **`init`, end to end**: `Host::init` over a real registered vault and a
//! real attachment.

use std::path::Path;

use norn_config::schema::VaultSchema;
use norn_testkit::process::Sandbox;
use norn_wire::{
    AppliedTarget, ApplyMode, ApplyParams, ApplyReport, Approval, ControlFile, DocumentPath,
    ErrorDetail, ErrorEnvelope, FileState, FindingKind, FreshPlanning, InitParams, InitReport,
    OperationKind, PlanDocument, ReasonCode, RefusedCheck, ResolvedPlan, SchemaSource,
    TargetResult, TrustState, UntrustedReason, ValidateParams, ValidateReport, VaultAddress,
};

use crate::attach;

const SCHEMA: &str = ".norn/schema.yaml";

/// A registered vault holding exactly `files`, with no schema.
fn a_vault(label: &str, files: &[(&str, &str)]) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    for (at, content) in files {
        let path = root.join("vault").join(at);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the parent");
        std::fs::write(path, content).expect("write a document");
    }
    std::fs::create_dir_all(root.join("vault")).expect("the vault root");
    let vault = attach::Vault::adopt(&root).unmeasured();
    (sandbox, vault)
}

const FILES: &[(&str, &str)] = &[
    ("a.md", "---\nstatus: draft\ntags: [x]\n---\nA\n"),
    ("b.md", "---\nstatus: done\ntags: y\n---\nB\n"),
    ("c.md", "---\nowner:\n  name: n\n---\nC\n"),
    ("d.md", "plain\n"),
    ("e.md", "links [[missing]]\n"),
];

const OBSERVED: &str = "\
# \"owner\": 1 document; map
# \"status\": 2 documents; scalar
# \"tags\": 2 documents; scalar, sequence
";

fn params(vault: &attach::Vault, mode: ApplyMode) -> InitParams {
    InitParams::new(VaultAddress::name(vault.name().clone()), mode)
}

fn schema() -> DocumentPath {
    DocumentPath::new(SCHEMA).expect("a vault path")
}

fn previewed(report: InitReport) -> ResolvedPlan {
    let InitReport::Scaffolded {
        report: scaffolded, ..
    } = report
    else {
        panic!("an init preview answered {report:?}");
    };
    let ApplyReport::Previewed { plan, .. } = *scaffolded else {
        panic!("an init preview answered {scaffolded:?}");
    };
    plan
}

fn starter_of(plan: &ResolvedPlan) -> String {
    let [operation] = plan.operations.as_slice() else {
        panic!("a starter plan is one operation: {:?}", plan.operations);
    };
    let OperationKind::WriteControlFile {
        file: ControlFile::Schema,
        content,
    } = &operation.kind
    else {
        panic!("a starter plan writes the schema: {:?}", operation.kind);
    };
    content.clone()
}

fn findings(host: &attach::ServingHost, vault: &attach::Vault) -> Vec<(FindingKind, String)> {
    let answered = host
        .validate(&ValidateParams::new(VaultAddress::name(
            vault.name().clone(),
        )))
        .expect("a served vault answers a validate");
    let ValidateReport::Findings { page, .. } = answered.answer.report else {
        panic!("a validate answered {:?}", answered.answer.report);
    };
    page.rows
        .iter()
        .map(|row| (row.kind, row.path.as_str().to_string()))
        .collect()
}

/// Preview plans deterministic starter listing every observed field without writing;
/// apply lands it, reloads under it leaving findings unchanged and clearing advisories;
/// reruns over a standing or edited schema report already set up and write nothing.
#[test]
fn preview_apply_and_rerun_over_a_standing_schema() {
    let (_sandbox, vault) = a_vault("host-init-lifecycle", FILES);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = findings(&host, &vault);
    assert!(
        before.contains(&(FindingKind::Broken, "e.md".to_string())),
        "{before:?}"
    );

    let plan = previewed(
        host.init(&params(&vault, ApplyMode::Preview))
            .expect("an init preview answers"),
    );
    let starter = starter_of(&plan);
    assert_eq!(plan.transitions.len(), 1, "{:?}", plan.transitions);
    assert_eq!(plan.transitions[0].path, schema());
    assert_eq!(plan.transitions[0].before, FileState::absent());
    assert_eq!(
        VaultSchema::parse(starter.as_bytes()).expect("the starter parses"),
        VaultSchema::default(),
        "the starter declares something"
    );
    assert!(starter.contains("\nversion: 1\n"), "{starter}");
    assert!(
        starter.ends_with(OBSERVED),
        "the starter does not list the observed fields:\n{starter}"
    );
    let again = previewed(
        host.init(&params(&vault, ApplyMode::Preview))
            .expect("an init preview answers"),
    );
    assert_eq!(
        starter_of(&again),
        starter,
        "two previews wrote other bytes"
    );
    assert!(!vault.path().join(SCHEMA).exists(), "a preview wrote");

    let InitReport::Scaffolded {
        report: scaffolded,
        reload_refused,
        ..
    } = host
        .init(&params(&vault, ApplyMode::Apply))
        .expect("an init applies")
    else {
        panic!("an init apply answered another outcome");
    };
    assert_eq!(
        attach::reload_refusal_once_settled(&host, vault.name(), reload_refused),
        None
    );
    let ApplyReport::Applied { targets, .. } = *scaffolded else {
        panic!("an init apply answered {scaffolded:?}");
    };
    assert_eq!(
        targets,
        vec![AppliedTarget::new(schema(), TargetResult::Wrote)]
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SCHEMA)).expect("the schema landed"),
        starter
    );
    let active = host
        .inspect(vault.name())
        .expect("the vault is served")
        .active_fingerprints
        .expect("the vault serves fingerprints");
    assert_eq!(active.schema, norn_fs::ContentHash::of(starter.as_bytes()));
    let status = host
        .vault_status(
            &norn_wire::StatusParams::new().with_vault(VaultAddress::name(vault.name().clone())),
        )
        .expect("a status answers");
    let norn_wire::StatusReport::Vault { status, .. } = status else {
        panic!("a vault status answered {status:?}");
    };
    assert!(status.advisories.is_empty(), "{:?}", status.advisories);
    assert_eq!(status.drift, norn_wire::Drift::current());
    assert_eq!(findings(&host, &vault), before);

    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        assert_eq!(
            host.init(&params(&vault, mode)).expect("an init answers"),
            InitReport::already_set_up(schema())
        );
    }
    std::fs::write(vault.path().join(SCHEMA), "version: 1\nfields: {}\n").expect("an edit");
    assert_eq!(
        host.init(&params(&vault, ApplyMode::Apply))
            .expect("an init answers"),
        InitReport::already_set_up(schema())
    );
    assert_ne!(
        std::fs::read_to_string(vault.path().join(SCHEMA)).expect("the schema stands"),
        starter,
        "the vault's own schema was replaced"
    );
}

/// Cold init runs its first build in the foreground (preview and apply), or
/// answers the startup failure (unreadable schema or unopenable store) leaving
/// the registration standing.
#[test]
fn cold_init_waits_for_first_build_or_answers_startup_failure() {
    {
        let (_sandbox, vault) = a_vault("host-init-cold-preview", FILES);
        let host = vault.host();
        let plan = previewed(
            host.init(&params(&vault, ApplyMode::Preview))
                .expect("an init preview on a vault never attached answers"),
        );
        assert!(starter_of(&plan).ends_with(OBSERVED), "{plan:?}");
        assert_eq!(host.state(vault.name()), Ok(TrustState::Ready));
    }
    {
        let (_sandbox, vault) = a_vault("host-init-cold-apply", FILES);
        let host = vault.host();
        let InitReport::Scaffolded {
            report,
            reload_refused,
            ..
        } = host
            .init(&params(&vault, ApplyMode::Apply))
            .expect("an init apply on a vault never attached answers")
        else {
            panic!("an init apply answered another outcome");
        };
        let ApplyReport::Applied { targets, .. } = *report else {
            panic!("an init apply answered {report:?}");
        };
        assert_eq!(
            targets,
            vec![AppliedTarget::new(schema(), TargetResult::Wrote)]
        );
        assert_eq!(
            attach::reload_refusal_once_settled(&host, vault.name(), reload_refused),
            None
        );
    }
    {
        let (_sandbox, vault) = a_vault("host-init-cold-failure", FILES);
        std::fs::create_dir_all(vault.path().join(".norn")).expect("the control folder");
        std::fs::write(vault.path().join(SCHEMA), b"\tinvalid: yaml\n")
            .expect("write an unreadable schema");
        let host = vault.host();

        let refused = host
            .init(&params(&vault, ApplyMode::Preview))
            .expect_err("an init over a vault whose first build fails is refused");
        assert_eq!(
            refused.code(),
            &ReasonCode::HostEntryUntrusted,
            "{refused:?}"
        );
        assert!(
            matches!(
                refused.detail(),
                ErrorDetail::EntryUntrusted {
                    reason: UntrustedReason::SchemaUnreadable { .. },
                    ..
                }
            ),
            "{refused:?}"
        );
        let standing = host
            .state(vault.name())
            .expect_err("the vault stands untrusted");
        assert_eq!(
            standing.code(),
            &ReasonCode::HostEntryUntrusted,
            "the failed init left the vault {standing:?}, not registered and untrusted"
        );
    }
    {
        let (_sandbox, vault) = a_vault("host-init-store-refused", FILES);
        let blocker = vault.database();
        std::fs::create_dir_all(blocker.join("in-the-way"))
            .expect("a directory where the store goes");
        let host = vault.host();

        let refused = host
            .init(&params(&vault, ApplyMode::Preview))
            .expect_err("an init over a store that will not open is refused");
        assert_eq!(
            refused.code(),
            &ReasonCode::HostEntryUntrusted,
            "{refused:?}"
        );
        assert!(
            matches!(
                refused.detail(),
                ErrorDetail::EntryUntrusted {
                    reason: UntrustedReason::EnvironmentalRefusal { .. },
                    ..
                }
            ),
            "{refused:?}"
        );
    }
}

/// Registrations reading a schema from an external or alternate in-vault source
/// report `schema_elsewhere` without writing; standing schemas answer
/// `already_set_up` before reading the field universe.
#[test]
fn schema_elsewhere_and_standing_schema_field_universe() {
    let (sandbox, vault) = a_vault("host-init-elsewhere", FILES);
    let outside = sandbox.work_dir().join("shared/schema.yaml");
    let inside = vault.path().join("schemas/vault.yaml");
    for source in [&outside, &inside] {
        std::fs::create_dir_all(source.parent().expect("a parent")).expect("the folder");
        std::fs::write(source, "version: 1\n").expect("the schema");
        let source = SchemaSource::new(source).expect("a schema source");
        let host = vault.host_reading_schema_from(source.clone());
        let _lease = attach::attach_and_wait(&host, vault.name());
        for mode in [ApplyMode::Preview, ApplyMode::Apply] {
            assert_eq!(
                host.init(&params(&vault, mode)).expect("an init answers"),
                InitReport::schema_elsewhere(source.clone())
            );
        }
        assert!(!vault.path().join(SCHEMA).exists(), "init wrote a schema");
    }

    let statements = |label: &str, keys: usize| {
        let mut files = vec![
            (SCHEMA.to_string(), "version: 1\n".to_string()),
            (
                "odd.md".to_string(),
                "---\n\"x\\uFFFFy\": 1\n---\nA\n".to_string(),
            ),
        ];
        files.extend((0..keys).map(|key| (format!("k{key}.md"), format!("---\nk{key}: 1\n---\n"))));
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(at, content)| (at.as_str(), content.as_str()))
            .collect();
        let (_sandbox, vault) = a_vault(label, &files);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let run = norn_store::SnapshotReader::statements_run_on_this_thread;
        let before = run();
        for mode in [ApplyMode::Preview, ApplyMode::Apply] {
            assert_eq!(
                host.init(&params(&vault, mode)).expect("an init answers"),
                InitReport::already_set_up(schema())
            );
        }
        run() - before
    };
    assert_eq!(
        statements("host-init-standing-few", 1),
        statements("host-init-standing-many", 20),
        "an init over a standing schema read every key"
    );
}

/// A schema another writer creates between a preview and its apply refuses the
/// apply by create exclusivity, leaving their bytes intact.
#[test]
fn a_schema_created_after_the_preview_refuses_the_previewed_apply() {
    let (_sandbox, vault) = a_vault("host-init-race", FILES);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = previewed(
        host.init(&params(&vault, ApplyMode::Preview))
            .expect("an init preview answers"),
    );
    let theirs = "version: 1\n# theirs\n";
    std::fs::create_dir_all(vault.path().join(".norn")).expect("the control folder");
    std::fs::write(vault.path().join(SCHEMA), theirs).expect("another writer's schema");

    let refused = host
        .apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan),
        ))
        .expect("an apply is admitted")
        .wait()
        .expect_err("a taken name refuses the create");
    assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
    let ErrorDetail::PlanRefused { plan, checks, .. } = refused.detail() else {
        panic!("refused with {:?}", refused.detail());
    };
    let hash = |text: &str| {
        norn_wire::ContentHash::new(format!(
            "sha256:{}",
            norn_fs::ContentHash::of(text.as_bytes()).to_hex()
        ))
        .expect("a content hash")
    };
    assert_eq!(
        checks,
        &vec![RefusedCheck::drifted(
            schema(),
            FileState::present(hash(theirs))
        )]
    );
    let plan = plan.as_ref().expect("a full answer");
    assert_eq!(plan.transitions[0].before, FileState::present(hash(theirs)));
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SCHEMA)).expect("their schema stands"),
        theirs
    );
    assert_eq!(
        host.init(&params(&vault, ApplyMode::Apply))
            .expect("an init answers"),
        InitReport::already_set_up(schema())
    );
}

/// An init whose reload refuses still answers the landed write beside the
/// refusal; an init after a served schema was deleted reloads to the findings
/// of the empty declaration.
#[test]
fn reload_refusal_and_deleted_schema_recovery() {
    {
        let (_sandbox, vault) = a_vault("host-init-reload-refused", FILES);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        std::fs::create_dir_all(vault.path().join(".norn/config.toml"))
            .expect("a folder in the way");

        let InitReport::Scaffolded {
            report,
            reload_refused,
            ..
        } = host
            .init(&params(&vault, ApplyMode::Apply))
            .expect("an init whose write landed answers")
        else {
            panic!("an init apply answered another outcome");
        };
        let ApplyReport::Applied { targets, .. } = *report else {
            panic!("an init apply answered {report:?}");
        };
        assert_eq!(
            targets,
            vec![AppliedTarget::new(schema(), TargetResult::Wrote)]
        );
        let refused = attach::reload_refusal_once_settled(&host, vault.name(), reload_refused)
            .expect("the reload's refusal is answered beside the landing");
        assert_eq!(
            refused.code(),
            &ReasonCode::VaultReloadFailed,
            "{refused:?}"
        );
        assert!(
            vault.path().join(SCHEMA).is_file(),
            "the starter did not land"
        );
    }

    const DOCUMENTS: &[(&str, &str)] = &[
        ("a.md", "---\ntags: [nope]\n---\nA\n"),
        ("e.md", "links [[missing]]\n"),
    ];
    let declaring = "version: 1\ntags:\n  declared: [ok]\n  undeclared: report\n";
    let mut files = vec![(SCHEMA, declaring)];
    files.extend_from_slice(DOCUMENTS);
    let after = {
        let (_sandbox, vault) = a_vault("host-init-schema-deleted", &files);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert!(
            findings(&host, &vault).contains(&(FindingKind::UndeclaredTag, "a.md".to_string())),
            "the declaring schema reported no undeclared tag"
        );
        std::fs::remove_file(vault.path().join(SCHEMA)).expect("the schema is deleted");
        let InitReport::Scaffolded { reload_refused, .. } = host
            .init(&params(&vault, ApplyMode::Apply))
            .expect("an init applies")
        else {
            panic!("an init over a deleted schema answered another outcome");
        };
        assert_eq!(reload_refused, None);
        findings(&host, &vault)
    };
    let from_zero = {
        let (_sandbox, vault) = a_vault("host-init-schema-deleted-from-zero", DOCUMENTS);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        findings(&host, &vault)
    };
    assert_eq!(after, from_zero);
    assert!(
        after.contains(&(FindingKind::Broken, "e.md".to_string())),
        "{after:?}"
    );
}

/// The plan and the approval of an init preview.
fn reviewed(report: InitReport) -> (ResolvedPlan, Approval) {
    let InitReport::Scaffolded { report, .. } = report else {
        panic!("an init preview answered {report:?}");
    };
    let ApplyReport::Previewed { plan, approval, .. } = *report else {
        panic!("a preview answered {report:?}");
    };
    (plan, approval.expect("a preview is approvable"))
}

/// What planning an approved request again gave, where its approval refused.
fn gave(refused: &ErrorEnvelope) -> &FreshPlanning {
    let ErrorDetail::ApprovalRefused { fresh, .. } = refused.detail() else {
        panic!("refused with {:?}", refused.detail());
    };
    fresh
}

/// **A refused starter is told in the form asked for**, whether the call
/// previews it or writes it.
#[test]
fn a_refused_init_is_as_short_as_it_was_asked_to_be() {
    let (_sandbox, vault) = a_vault("host-init-short-refusal", FILES);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    std::fs::create_dir_all(vault.path().join(SCHEMA)).expect("a folder at the schema's place");
    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        for (form, short) in [
            (norn_wire::AnswerForm::Short, true),
            (norn_wire::AnswerForm::Full, false),
        ] {
            let refused = host
                .init(&params(&vault, mode).answered(form))
                .expect_err("a folder is no place for a schema");
            let ErrorDetail::PlanRefused { plan, review, .. } = refused.detail() else {
                panic!("refused with {:?}", refused.detail());
            };
            assert_eq!(
                (review.is_some(), plan.is_none()),
                (short, short),
                "{mode:?}"
            );
        }
    }
}

/// **An approved init lands exactly the starter previewed, and loads it.** One
/// whose starter would now hold other fields writes nothing and answers the
/// starter it would write now, whose own approval lands. Once the schema
/// stands, the same call is told that it is written, and a preview takes no
/// approval.
#[test]
fn an_approved_init_lands_the_previewed_starter_or_writes_nothing() {
    let (_sandbox, vault) = a_vault("host-init-confirm", FILES);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let approving =
        |mode, approval: &Approval| host.init(&params(&vault, mode).approving(approval.clone()));
    let preview = || {
        reviewed(
            host.init(&params(&vault, ApplyMode::Preview))
                .expect("an init preview answers"),
        )
    };
    let (plan, approval) = preview();
    assert!(
        matches!(&plan.vault, VaultAddress::Resolved { registration, .. }
            if registration.name == *vault.name()),
        "{:?}",
        plan.vault
    );
    assert_eq!(
        approving(ApplyMode::Preview, &approval)
            .unwrap_err()
            .detail(),
        &ErrorDetail::plan_invalid(norn_wire::PlanFault::ApprovalOnPreview {})
    );

    std::fs::write(
        vault.path().join("another.md"),
        "---\nanother_field: 1\n---\n",
    )
    .expect("another note");
    norn_testkit::wait::wait_until(
        "the index to take the note in",
        attach::state_budget(std::time::Duration::from_secs(20)),
        || match starter_of(&preview().0) {
            starter if starter.contains("another_field") => norn_testkit::wait::Observed::Met(()),
            starter => norn_testkit::wait::Observed::pending(starter),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    let refused = approving(ApplyMode::Apply, &approval).expect_err("other fields now stand");
    let FreshPlanning::Plan {
        plan: fresh,
        approval: again,
        ..
    } = gave(&refused)
    else {
        panic!("the fresh planning gave {:?}", gave(&refused));
    };
    assert!(starter_of(fresh).contains("another_field"));
    assert!(
        !vault.path().join(SCHEMA).exists(),
        "a stale approval wrote"
    );

    let again = again.clone().expect("the fresh plan is approvable");
    let InitReport::Scaffolded {
        report,
        reload_refused,
        ..
    } = approving(ApplyMode::Apply, &again).expect("the exact plan applies")
    else {
        panic!("a confirmed init answered another outcome");
    };
    assert!(matches!(*report, ApplyReport::Applied { plan: ref landed, .. } if landed == fresh));
    assert_eq!(
        attach::reload_refusal_once_settled(&host, vault.name(), reload_refused),
        None
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join(SCHEMA)).expect("the starter landed"),
        starter_of(fresh)
    );
    // The host wrote the starter itself, so a short answer shows it whole.
    std::fs::remove_file(vault.path().join(SCHEMA)).expect("the starter goes");
    let short = |mode, approval: Option<Approval>| {
        let mut params = params(&vault, mode).answered(norn_wire::AnswerForm::Short);
        params.approve = approval;
        let InitReport::Scaffolded { report, .. } = host.init(&params).expect("an answer") else {
            panic!("a starter is planned");
        };
        *report
    };
    let ApplyReport::Reviewed { review, .. } = short(ApplyMode::Preview, None) else {
        panic!("a short preview answers a review");
    };
    let told = serde_json::to_value(&review.changes).expect("JSON");
    assert_eq!(
        told,
        serde_json::json!([{"change":"write_control_file","file":"schema",
            "lands_in":SCHEMA,"content":starter_of(fresh)}])
    );
    let landed = short(ApplyMode::Apply, review.approval.clone());
    assert!(
        matches!(&landed, ApplyReport::Written { wrote, .. } if *wrote == [schema()]),
        "{landed:?}"
    );
    // The starter that stands is the one `again` landed first and the short
    // approval landed after it, so either call is told of its own write.
    let InitReport::Scaffolded { report, .. } =
        approving(ApplyMode::Apply, &again).expect("the starter is written already")
    else {
        panic!("a repeated init answered another outcome");
    };
    assert!(matches!(*report, ApplyReport::AlreadyApplied { .. }));
}
