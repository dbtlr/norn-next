//! **Every write a host makes is in its vault's audit history**, over real
//! vaults and real attachments: each way of asking for one, a process that
//! dies at each point of one, a history that cannot take one, and what a
//! record stores.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use norn_config::registry::{AuditDetail, AuditSettings, Entry, SchemaSource};
use norn_testkit::process::{Run, RunStatus, Sandbox};
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuditFault, AuthoredPlan, AuthoredValue, ChangeRecord,
    DeleteParams, DocumentEdit, DocumentPath, EditParams, ErrorDetail, ErrorEnvelope, FieldChange,
    FindParams, InitParams, InitReport, MaintainerIdentity, MigrateParams, MigrateReport,
    MoveParams, MoveSubject, NewParams, NewSubject, Operation, OperationKind, PlanDocument,
    ReasonCode, RepairParams, ResolutionTarget, ResolvedPlan, RewriteWikilinkParams, SetParams,
    StatusParams, StatusReport, ValueMap, Variables, VaultAddress, Verb, VerbEffect, WriteTarget,
};

use crate::attach;

const CHILD: &str = "NORN_AUDIT_CRASH_CHILD";
const ROOT: &str = "NORN_AUDIT_CRASH_ROOT";
const PLAN: &str = "NORN_AUDIT_CRASH_PLAN";

/// A registered vault holding exactly `files`.
pub(crate) fn a_vault(label: &str, files: &[(&str, &str)]) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault")).expect("the vault root");
    for (at, content) in files {
        write(&root.join("vault"), at, content);
    }
    let vault = attach::Vault::adopt(&root).unmeasured();
    (sandbox, vault)
}

fn write(root: &Path, at: &str, content: &str) {
    let path = root.join(at);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the parent");
    std::fs::write(path, content).expect("write a file");
}

fn read(vault: &attach::Vault, at: &str) -> Option<String> {
    std::fs::read_to_string(vault.path().join(at)).ok()
}

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).expect("a document path")
}

pub(crate) fn address(vault: &attach::Vault) -> VaultAddress {
    VaultAddress::name(vault.name().clone())
}

pub(crate) fn settings(vault: &attach::Vault) -> AuditSettings {
    norn_config::registry::read(&vault.dirs())
        .expect("the registry file")
        .audit(vault.name())
        .unwrap_or_default()
}

/// Store whole texts for the vault from here on.
fn store_texts(vault: &attach::Vault) {
    let root = norn_config::registry::VaultRoot::new(vault.path()).expect("a root");
    attach::register(&vault.dirs(), &[Entry::new(vault.name().clone(), root)]);
    norn_config::registry::mutate(&vault.dirs(), |registry| {
        let mut settings = registry.audit(vault.name()).expect("an entry");
        settings.detail = AuditDetail::Full;
        registry.set_audit(vault.name(), settings);
        Ok(())
    })
    .expect("the registry file");
}

pub(crate) fn history_dir(vault: &attach::Vault) -> PathBuf {
    let history = settings(vault).history.expect("a history");
    vault.dirs().history_dir(&history)
}

/// What `ask` answers once no spawn in flight holds a vault's lock. A child
/// that another case forks while a host of this one holds the lock keeps a
/// copy of it until it execs, so a host that has just closed can read as this
/// very process still holding it.
#[allow(clippy::result_large_err)] // The refusal is what the cases look at.
pub(crate) fn past_spawns<T>(
    ask: impl Fn() -> Result<T, ErrorEnvelope>,
) -> Result<T, ErrorEnvelope> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let answer = ask();
        let ours = matches!(
            answer.as_ref().map_err(ErrorEnvelope::detail),
            Err(ErrorDetail::MaintainerContended {
                incumbent: MaintainerIdentity::Named { pid, .. },
                ..
            }) if *pid == std::process::id()
        );
        if !ours || Instant::now() >= deadline {
            return answer;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
}

/// One stored record, with each target as `change path result observed`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Record {
    pub(crate) id: String,
    command: String,
    pub(crate) outcome: String,
    forced: bool,
    targets: Vec<String>,
}

pub(crate) fn records(vault: &attach::Vault) -> Vec<Record> {
    let file = history_dir(vault).join("history.sqlite3");
    let norn_db::Attempt::Connected(connection) = norn_db::connect(&file).expect("the history")
    else {
        panic!("the history does not open");
    };
    let targets = |position: i64| -> Vec<String> {
        connection
            .prepare(
                "SELECT change || ' ' || path || ' ' || coalesce(result, '-') || ' ' ||
                        coalesce(observed, '-')
                   FROM targets WHERE position = ?1 ORDER BY ordinal",
            )
            .unwrap()
            .query_map([position], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    connection
        .prepare(
            "SELECT position, lower(hex(id)), command, outcome, forced FROM records
              ORDER BY position",
        )
        .unwrap()
        .query_map([], |row| {
            Ok(Record {
                id: row.get(1)?,
                command: row.get(2)?,
                outcome: row.get(3)?,
                forced: row.get(4)?,
                targets: targets(row.get(0)?),
            })
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

pub(crate) fn applied(
    answered: Result<norn_host::PendingApply, ErrorEnvelope>,
) -> Result<ChangeRecord, ErrorEnvelope> {
    recorded_in(answered?.wait()?.report)
}

fn recorded_in(report: ApplyReport) -> Result<ChangeRecord, ErrorEnvelope> {
    match report {
        ApplyReport::Applied {
            record: Some(record),
            ..
        } => Ok(record),
        other => panic!("an apply answered {other:?}"),
    }
}

pub(crate) fn setting(vault: &attach::Vault, at: &str, field: &str, value: &str) -> SetParams {
    SetParams::new(
        address(vault),
        ApplyMode::Apply,
        WriteTarget::path(path(at)),
        vec![FieldChange::set(field, AuthoredValue::string(value))],
    )
}

fn planning(vault: &attach::Vault, operations: Vec<OperationKind>) -> PlanDocument {
    PlanDocument::operations(AuthoredPlan::new(
        address(vault),
        operations.into_iter().map(Operation::new).collect(),
    ))
}

fn resolved(host: &attach::ServingHost, plan: PlanDocument) -> ResolvedPlan {
    let answered = host
        .apply(ApplyParams::new(ApplyMode::Preview, plan))
        .expect("a preview is answered")
        .wait()
        .expect("the plan previews");
    let ApplyReport::Previewed { plan, .. } = answered.report else {
        panic!("a preview answered {:?}", answered.report);
    };
    plan
}

fn send(host: &attach::ServingHost, plan: &ResolvedPlan) -> Result<ChangeRecord, ErrorEnvelope> {
    applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan.clone()),
    )))
}

const RULED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n";

/// Ask `host` for one change through `verb`, or say that `verb` changes no
/// file of a vault.
///
/// **A verb added to the vocabulary ends here** until it is put on one side
/// or the other, and one that writes must then leave a record of its own.
fn change_through(
    verb: Verb,
    vault: &attach::Vault,
    host: &attach::ServingHost,
) -> Option<Result<ChangeRecord, ErrorEnvelope>> {
    let mode = ApplyMode::Apply;
    let to = address(vault);
    Some(match verb {
        Verb::Apply => applied(host.apply(ApplyParams::new(
            mode,
            planning(
                vault,
                vec![OperationKind::str_replace(path("apply.md"), "old", "new")],
            ),
        ))),
        Verb::Set => applied(host.set(setting(vault, "set.md", "status", "done"))),
        Verb::Edit => applied(host.edit(EditParams::new(
            to,
            mode,
            path("edit.md"),
            vec![DocumentEdit::str_replace("old", "new")],
        ))),
        Verb::New => applied(host.new_document(NewParams::new(to, mode, path("new.md"), "new\n"))),
        Verb::Move => applied(host.move_path(MoveParams::new(
            to,
            mode,
            MoveSubject::new("move.md", "moved.md").expect("a move"),
        ))),
        Verb::Delete => applied(host.delete(DeleteParams::new(to, mode, path("delete.md")))),
        Verb::RewriteWikilink => applied(host.rewrite_wikilink(RewriteWikilinkParams::new(
            to,
            mode,
            ResolutionTarget::new("from").expect("a target"),
            ResolutionTarget::new("to").expect("a target"),
        ))),
        Verb::Repair => applied(host.repair(RepairParams::new(to, mode))),
        Verb::Init => match host.init(&InitParams::new(to, mode)).expect("an init") {
            InitReport::Scaffolded { report, .. } => recorded_in(*report),
            other => panic!("an init answered {other:?}"),
        },
        Verb::VaultMigrate => {
            let migrated = host
                .vault_migrate_with_ladders(
                    &MigrateParams::new(to, mode),
                    &norn_host::migration_fixture::schema_ladder(),
                    &norn_host::migration_fixture::config_ladder(),
                )
                .expect("a migration");
            match migrated {
                MigrateReport::Migrated { report, .. } => recorded_in(*report),
                other => panic!("a migration answered {other:?}"),
            }
        }
        _ if verb.effect() == VerbEffect::Reads => return None,
        // These change what Norn keeps about a vault, and none of its files.
        Verb::VaultRegister
        | Verb::VaultUnregister
        | Verb::VaultSet
        | Verb::VaultSetAudit
        | Verb::VaultRecoverAudit
        | Verb::AuditPurge
        | Verb::VaultReload
        | Verb::VaultRebuild
        | Verb::TokenAdd
        | Verb::TokenRevoke
        | Verb::TransitionPrepare => return None,
        other => panic!("`{other}` is new: say here whether it changes a vault"),
    })
}

/// **Every way to change a vault through the host leaves one record**, named
/// by its answer and saying which command asked for it.
#[test]
fn every_verb_that_changes_a_vault_is_recorded() {
    let documents: &[(&str, &str)] = &[
        ("apply.md", "old\n"),
        ("set.md", "---\nstatus: open\n---\n"),
        ("edit.md", "old\n"),
        ("move.md", "m\n"),
        ("delete.md", "d\n"),
        ("from.md", "f\n"),
        ("to.md", "t\n"),
        ("holder.md", "[[from]]\n"),
        ("task.md", "---\ntype: task\n---\n"),
    ];
    let (_sandbox, vault) = a_vault("audit-every-verb", documents);
    write(vault.path(), ".norn/schema.yaml", RULED);
    write(vault.path(), ".norn/config.toml", "[engine.old]\n");
    let (_bare_sandbox, bare) = a_vault("audit-every-verb-bare", &[("a.md", "a\n")]);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let mut expected = Vec::new();
    for verb in Verb::ALL {
        if verb == Verb::Init {
            // It writes only where no schema stands.
            continue;
        }
        let Some(record) = change_through(verb, &vault, &host) else {
            assert!(
                !matches!(verb.effect(), VerbEffect::Writes { .. }),
                "{verb}"
            );
            continue;
        };
        let record = record.unwrap_or_else(|refused| panic!("{verb}: {refused:?}"));
        assert_eq!(record.unsaved, None, "{verb}");
        expected.push((record.id.expect("named").to_string(), verb.to_string()));
    }
    let stored = records(&vault);
    assert!(stored.iter().all(|record| record.outcome == "complete"));
    let stored: Vec<_> = stored
        .into_iter()
        .map(|record| (record.id, record.command))
        .collect();
    assert_eq!(stored, expected);
    drop(_lease);
    drop(host);

    let host = bare.host();
    let _lease = attach::attach_and_wait(&host, bare.name());
    let record = change_through(Verb::Init, &bare, &host).unwrap().unwrap();
    let stored = records(&bare);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].command, "init");
    assert_eq!(stored[0].id, record.id.unwrap().to_string());
    assert_eq!(stored[0].targets, ["create .norn/schema.yaml wrote -"]);
}

/// The child: send the plan it is handed, under whatever the environment arms.
#[test]
fn audit_crash_child() {
    let Some(root) = std::env::var_os(CHILD) else {
        return;
    };
    let root = attach::accepted_harness_root(&root, ROOT);
    let plan = std::fs::read(std::env::var_os(PLAN).expect("the plan's file")).expect("the plan");
    let plan: ResolvedPlan = serde_json::from_slice(&plan).expect("a plan");
    let vault = attach::Vault::adopt(&root).unmeasured();
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let _ = send(&host, &plan);
}

/// Let a host die sending `plan` at the stage `armed` names.
fn dies_at(sandbox: &Sandbox, plan: &ResolvedPlan, armed: &str) {
    let root = sandbox.work_dir().join("attached");
    let token = attach::issue_harness_token(&root);
    let (plan_file, hits) = (root.join("plan.json"), root.join("hits"));
    std::fs::write(&plan_file, serde_json::to_vec(plan).expect("a plan")).expect("the plan file");
    std::fs::write(&hits, "").expect("the record file");
    let output = Run::new(sandbox, std::env::current_exe().expect("this test binary"))
        .arg("--exact")
        .arg("audit::audit_crash_child")
        .arg("--nocapture")
        .env(CHILD, &root)
        .env(ROOT, token)
        .env(PLAN, &plan_file)
        .env("NORN_FS_ARMED_STAGES", armed)
        .env("NORN_FS_ARM_HITS", &hits)
        .deadline(Duration::from_secs(60))
        .wait()
        .expect("the child runs");
    let fired = std::fs::read_to_string(&hits).expect("the record");
    assert!(
        !fired.is_empty(),
        "{armed} was never reached: {:?}\n{}\n{}",
        output.status,
        output.stdout_text(),
        output.stderr_text()
    );
    assert_ne!(output.status, RunStatus::Exited(0), "{armed}");
}

/// **A host killed at any point of a write leaves a record that claims no
/// more than is known.** Killed before the change is saved, there is no
/// record and nothing was written. Killed after it, the record stays pending
/// until the next write, and then says that its outcome is unknown and what
/// each file held by that time, whoever put it there. The plan sent again
/// finishes, as a change of its own.
#[test]
fn a_killed_host_leaves_its_outcome_unknown() {
    // Two files of new content. What the killed host had written, then an
    // edit someone else makes before the next host's first write, and what
    // that host sees of the two.
    struct Case {
        armed: &'static str,
        written: [&'static str; 2],
        elsewhere: Option<(&'static str, &'static str)>,
        seen: Option<[&'static str; 2]>,
    }
    let case = |armed, written, elsewhere, seen| Case {
        armed,
        written,
        elsewhere,
        seen,
    };
    let cases = [
        case("stage-sync=ends", ["one\n", "one\n"], None, None),
        case(
            "swap@1=ends",
            ["one\n", "one\n"],
            None,
            Some(["earlier", "earlier"]),
        ),
        // The very bytes the plan would have written prove no write of Norn's.
        case(
            "swap@1=ends",
            ["one\n", "one\n"],
            Some(("a.md", "two\n")),
            Some(["planned", "earlier"]),
        ),
        case(
            "swap@2=ends",
            ["two\n", "one\n"],
            None,
            Some(["planned", "earlier"]),
        ),
        case(
            "swap@2=ends",
            ["two\n", "one\n"],
            Some(("a.md", "elsewhere\n")),
            Some(["other", "earlier"]),
        ),
        case(
            "parent-sync@2=ends",
            ["two\n", "two\n"],
            None,
            Some(["planned", "planned"]),
        ),
    ];
    std::thread::scope(|scope| {
        for (index, case) in cases.iter().enumerate() {
            scope.spawn(move || killed(index, case.armed, case.written, case.elsewhere, case.seen));
        }
    });
}

fn killed(
    index: usize,
    armed: &str,
    written: [&str; 2],
    elsewhere: Option<(&str, &str)>,
    seen: Option<[&str; 2]>,
) {
    let (sandbox, vault) = a_vault(
        &format!("audit-killed-{index}"),
        &[("a.md", "one\n"), ("b.md", "one\n"), ("z.md", "z\n")],
    );
    let plan = {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        // The history stands before the write that dies.
        applied(host.set(setting(&vault, "z.md", "first", "write"))).expect("a write");
        resolved(
            &host,
            planning(
                &vault,
                vec![
                    OperationKind::str_replace(path("a.md"), "one", "two"),
                    OperationKind::str_replace(path("b.md"), "one", "two"),
                ],
            ),
        )
    };
    dies_at(&sandbox, &plan, armed);
    let holds = |at| read(&vault, at).expect("a note");
    assert_eq!([holds("a.md"), holds("b.md")], written, "{armed}");
    let left: Vec<_> = records(&vault)[1..].to_vec();
    assert_eq!(left.len(), usize::from(seen.is_some()), "{armed}: {left:?}");
    assert!(left.iter().all(|record| record.outcome == "pending"));

    if let Some((at, text)) = elsewhere {
        write(vault.path(), at, text);
    }
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    // Reading settles nothing.
    host.find(&FindParams::new(address(&vault)))
        .expect("a read");
    assert_eq!(records(&vault)[1..], left);

    let again = send(&host, &plan);
    let drifted = elsewhere.is_some_and(|(_, text)| text != "two\n");
    assert_eq!(again.is_err(), drifted, "{armed}: {again:?}");
    let now = records(&vault);
    if let Some(seen) = seen {
        assert_eq!(now[1].outcome, "unknown", "{armed}");
        assert_eq!(
            now[1].targets,
            [
                format!("edit a.md unknown {}", seen[0]),
                format!("edit b.md unknown {}", seen[1]),
            ],
            "{armed}"
        );
    }
    let last = now.last().expect("the plan sent again");
    let outcome = match (drifted, written, elsewhere) {
        (true, ..) => "refused",
        // Someone's edit and the killed host between them finished the plan.
        (_, ["two\n", "two\n"], _) => "unchanged",
        _ => "complete",
    };
    assert_eq!(last.outcome, outcome, "{armed}");
    if !drifted {
        assert_eq!([holds("a.md"), holds("b.md")], ["two\n", "two\n"]);
    }
}

/// **The next write says what each file holds, also where the vault leaves it
/// out by now.** The record says which files to read.
#[test]
fn a_file_the_schema_excludes_since_is_still_read() {
    let files = [("a.md", "one\n"), ("b.md", "one\n"), ("z.md", "z\n")];
    let (sandbox, vault) = a_vault("audit-excluded-since", &files);
    let plan = {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        applied(host.set(setting(&vault, "z.md", "first", "write"))).expect("a write");
        let edits = ["a.md", "b.md"]
            .map(|at| OperationKind::str_replace(path(at), "one", "two"))
            .to_vec();
        resolved(&host, planning(&vault, edits))
    };
    dies_at(&sandbox, &plan, "swap@2=ends");
    let schema = "version: 1\npaths:\n  exclude: [\"a.md\", \"b.md\"]\n";
    write(vault.path(), ".norn/schema.yaml", schema);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    applied(host.set(setting(&vault, "z.md", "second", "write"))).expect("a write");
    let settled = &records(&vault)[1];
    assert_eq!(settled.outcome, "unknown");
    let expected = ["edit a.md unknown planned", "edit b.md unknown earlier"];
    assert_eq!(settled.targets, expected);
}

/// **A plan approved from a verb's preview is recorded as that verb's.** The
/// caller's word names only a verb that changes documents, and a plan sent on
/// its own is an `apply`.
#[test]
fn an_approved_preview_is_recorded_as_the_verb_that_previewed_it() {
    let (_sandbox, vault) = a_vault("audit-approved", &[("a.md", "one\n")]);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = resolved(
        &host,
        planning(
            &vault,
            vec![OperationKind::str_replace(path("a.md"), "one", "two")],
        ),
    );
    let request = || ApplyParams::new(ApplyMode::Apply, PlanDocument::resolved(plan.clone()));
    for sent in [
        request().previewed_by(Verb::Edit),
        request().previewed_by(Verb::Repair),
        request().previewed_by(Verb::VaultUnregister),
        request(),
    ] {
        applied(host.apply(sent)).expect("the plan applies");
    }
    let commands: Vec<_> = records(&vault).into_iter().map(|r| r.command).collect();
    assert_eq!(commands, ["edit", "repair", "apply", "apply"]);
}

/// **A folder removed is recorded even where the one above it cannot be.**
#[test]
fn a_removed_folder_is_recorded_when_the_one_above_it_stays() {
    let (_sandbox, vault) = a_vault("audit-folder", &[("p/q/r.md", "r\n"), ("a.md", "a\n")]);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    chmod(vault.path(), 0o555);
    let answered = host
        .delete(DeleteParams::new(
            address(&vault),
            ApplyMode::Apply,
            path("p/q/r.md"),
        ))
        .and_then(norn_host::PendingApply::wait);
    chmod(vault.path(), 0o755);
    let ApplyReport::Applied {
        folders_removed, ..
    } = answered.expect("the delete applies").report
    else {
        panic!("the delete was not applied");
    };
    assert!(vault.path().join("p").exists() && !vault.path().join("p/q").exists());
    let named: Vec<_> = folders_removed.iter().map(|at| at.as_str()).collect();
    assert_eq!(named, ["p/q"]);
    let norn_db::Attempt::Connected(history) =
        norn_db::connect(&history_dir(&vault).join("history.sqlite3")).unwrap()
    else {
        panic!("the history does not open");
    };
    let stored: Option<String> = history
        .query_row("SELECT folders_removed FROM records", [], |row| row.get(0))
        .unwrap();
    assert_eq!(stored.as_deref(), Some(r#"["p/q"]"#));
}

/// **A registry file no one can read refuses every vault's writes, and every
/// status says so**, before a write has met it and after, until it is
/// repaired.
#[test]
fn an_unreadable_registry_is_every_vaults_trouble() {
    let (_sandbox, vault) = a_vault("audit-registry", &[("a.md", "one\n")]);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    applied(host.set(setting(&vault, "a.md", "first", "write"))).expect("a write");
    let registry = vault.dirs().config_dir().join("registry.toml");
    let sound = std::fs::read(&registry).unwrap();
    std::fs::write(&registry, [&sound[..], b"\n[vaults.torn\nroot=\n"].concat()).unwrap();
    for written in [false, true] {
        if written {
            applied(host.set(setting(&vault, "a.md", "second", "write"))).expect_err("refused");
        }
        let met = trouble(&host, &vault).expect("a status says so");
        assert_eq!(met.cause, AuditFault::Io, "{met:?}");
        assert!(met.detail.contains("registry"), "{met:?}");
        // A recovery reads the same file first.
        assert!(!met.remedy.contains("--recover-audit"), "{met:?}");
        let recovery = norn_wire::VaultRecoverAuditParams::recover(
            norn_wire::RegistrationTarget::Name(vault.name().clone()),
        );
        let refused = host.vault_recover_audit(&recovery).expect_err("refused");
        assert_eq!(refused.code(), &ReasonCode::VaultAuditRecoveryRefused);
        assert!(refused.message().contains("registry"), "{refused:?}");
        assert!(!refused.message().contains("--recover-audit"));
    }
    std::fs::write(&registry, sound).unwrap();
    applied(host.set(setting(&vault, "a.md", "third", "write"))).expect("a write");
    assert_eq!(trouble(&host, &vault), None);
}

/// **The same plan sent twice is two changes**, the second of which wrote
/// nothing, and a caller that stopped listening loses the answer and not the
/// record.
#[test]
fn a_repeated_send_and_a_lost_reply_are_recorded() {
    let (_sandbox, vault) = a_vault("audit-repeated", &[("a.md", "one\n")]);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = resolved(
        &host,
        planning(
            &vault,
            vec![OperationKind::str_replace(path("a.md"), "one", "two")],
        ),
    );
    // The first reply is never read.
    drop(
        host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan.clone()),
        ))
        .expect("admitted"),
    );
    let second = send(&host, &plan).expect("found as it is wanted");
    let stored = records(&vault);
    assert_eq!(stored.len(), 2);
    assert_eq!(
        stored
            .iter()
            .map(|record| record.outcome.as_str())
            .collect::<Vec<_>>(),
        ["complete", "unchanged"]
    );
    assert_eq!(stored[1].id, second.id.unwrap().to_string());
    assert_eq!(stored[1].targets, ["edit a.md already -"]);
}

/// Every file under `root`, by name. A file or a folder that a host deletes
/// meanwhile is not there.
pub(crate) fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn there<T>(found: std::io::Result<T>, what: &str) -> Option<T> {
        match found {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            found => Some(found.expect(what)),
        }
    }
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = there(std::fs::read_dir(folder), "a folder");
        for entry in entries.into_iter().flatten() {
            let Some(entry) = there(entry, "an entry") else {
                continue;
            };
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if let Some(bytes) = there(std::fs::read(&path), "a file") {
                found.insert(path, bytes);
            }
        }
    }
    found
}

/// The trouble a status of the vault reports.
pub(crate) fn trouble(
    host: &attach::ServingHost,
    vault: &attach::Vault,
) -> Option<norn_wire::AuditTrouble> {
    let report = host
        .vault_status(&StatusParams::new().with_vault(address(vault)))
        .expect("a status");
    let StatusReport::Vault { status, .. } = report else {
        panic!("a status answered {report:?}");
    };
    status.audit_trouble
}

/// **For each way a history can refuse, the vault's writes are refused, forced
/// ones too, and nothing else is**: its reads and previews answer, another
/// vault's writes go on, a status and the roll-up say what is wrong, and no
/// file of the vault changes.
#[test]
fn a_history_that_refuses_blocks_the_writes_of_its_vault_alone() {
    type Break = fn(&Path) -> Box<dyn std::any::Any>;
    let breaks: [(AuditFault, Break); 5] = [
        (AuditFault::NotPermitted, |directory| {
            chmod(directory, 0o755);
            Box::new(())
        }),
        (AuditFault::Busy, |directory| {
            let norn_db::Attempt::Connected(other) =
                norn_db::connect(&directory.join("history.sqlite3")).unwrap()
            else {
                panic!("the history does not open");
            };
            other.execute_batch("BEGIN IMMEDIATE").unwrap();
            Box::new(other)
        }),
        (AuditFault::NewerFormat, |directory| {
            let norn_db::Attempt::Connected(other) =
                norn_db::connect(&directory.join("history.sqlite3")).unwrap()
            else {
                panic!("the history does not open");
            };
            other
                .execute_batch("UPDATE meta SET value = 99 WHERE key = 'store_schema_version'")
                .unwrap();
            Box::new(())
        }),
        (AuditFault::Damaged, |directory| {
            for file in files(directory).into_keys() {
                std::fs::write(file, [0xa5; 8192]).unwrap();
            }
            Box::new(())
        }),
        (AuditFault::Lost, |directory| {
            std::fs::remove_dir_all(directory).unwrap();
            Box::new(())
        }),
    ];
    std::thread::scope(|scope| {
        for (cause, arrange) in breaks {
            scope.spawn(move || refuses_alone(cause, arrange));
        }
    });
}

fn refuses_alone(cause: AuditFault, arrange: fn(&Path) -> Box<dyn std::any::Any>) {
    let (_sandbox, vault) = a_vault(
        &format!("audit-refuses-{cause}"),
        &[("a.md", "one\n"), ("b.md", "b\n")],
    );
    let (_other_sandbox, other) = a_vault(
        &format!("audit-refuses-{cause}-other"),
        &[("a.md", "one\n")],
    );
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        applied(host.set(setting(&vault, "b.md", "first", "write"))).expect("a write");
        assert_eq!(trouble(&host, &vault), None);
    }
    let held = arrange(&history_dir(&vault));
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    if cause != AuditFault::Busy {
        // Before any write has met it. A status says nothing of a history that
        // the host itself is looking at just then.
        let deadline = Instant::now() + Duration::from_secs(30);
        let told = || trouble(&host, &vault).map(|met| met.cause);
        while told() != Some(cause) {
            assert!(Instant::now() < deadline, "{cause}: {:?}", told());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let before = files(vault.path());
    let edit = planning(
        &vault,
        vec![OperationKind::str_replace(path("a.md"), "one", "two")],
    );
    let plan = resolved(&host, edit);
    let mut forced = plan.clone();
    forced.force = true;
    let refusals = [
        send(&host, &forced),
        applied(host.new_document(NewParams::new(
            address(&vault),
            ApplyMode::Apply,
            path("made/new.md"),
            "new\n",
        ))),
        // A control file is held to the same rule.
        applied(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            planning(
                &vault,
                vec![OperationKind::write_control_file(
                    norn_wire::ControlFile::Config,
                    "[engine.new]\n",
                )],
            ),
        ))),
    ];
    // Waiting out a busy history three times over is the longest case here.
    for refused in refusals {
        let refused = refused.expect_err("nothing is written unrecorded");
        assert_eq!(refused.code(), &ReasonCode::HostAuditUnavailable);
        let ErrorDetail::AuditUnavailable { cause: met, .. } = refused.detail() else {
            panic!("{refused:?}");
        };
        assert_eq!(*met, cause);
        // A recovery helps with everything but a later build's history.
        assert_eq!(
            refused.message().contains(&format!(
                "norn doctor --recover-audit --vault {}",
                vault.name()
            )),
            cause != AuditFault::NewerFormat,
            "{refused:?}"
        );
    }
    assert_eq!(files(vault.path()), before, "{cause}");

    let found = host
        .find(&FindParams::new(address(&vault)))
        .expect("a read");
    assert_eq!(found.answer.report.page.rows.len(), 2);
    resolved(
        &host,
        planning(
            &vault,
            vec![OperationKind::str_replace(path("a.md"), "one", "three")],
        ),
    );
    let met = trouble(&host, &vault).expect("a status says so");
    assert_eq!(met.cause, cause);
    let StatusReport::RollUp { roll_up, .. } = host.vault_status(&StatusParams::new()).unwrap()
    else {
        panic!("a roll-up");
    };
    assert!(
        roll_up.attention().iter().any(|attention| matches!(
            attention,
            norn_wire::Attention::AuditUnavailable { trouble, .. } if *trouble == met
        )),
        "{roll_up:?}"
    );
    drop(held);
    drop(_lease);
    drop(host);

    let host = other.host();
    let _lease = attach::attach_and_wait(&host, other.name());
    applied(host.set(setting(&other, "a.md", "status", "done"))).expect("another vault's write");
    drop(_lease);
    drop(host);

    // A passing cause ends with its cause. The others wait for a person.
    if cause == AuditFault::NotPermitted {
        chmod(&history_dir(&vault), 0o700);
    }
    if cause.can_pass() {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        send(&host, &plan).expect("a corrected history takes it");
        assert_eq!(trouble(&host, &vault), None);
    }
}

/// Text that stands in a note's body, a field, a tag and a file's name.
const BODY: &str = "zanzibar-body";
const VALUE: &str = "quokka-value";
const TAG: &str = "narwhal-tag";
const TITLE: &str = "Ocelot Title";

/// **At `metadata`, no text of a note is in the history or in an answer's
/// record**, whatever way the change ended. A path is stored, and one made
/// from a title says that title. At `full` the texts are there.
#[test]
fn metadata_stores_no_text_of_a_note() {
    for detail in [AuditDetail::Metadata, AuditDetail::Full] {
        let note = format!("---\nowner: {VALUE}\ntags: [{TAG}]\n---\n{BODY} one\n");
        let (_sandbox, vault) = a_vault(
            &format!("audit-private-{detail}"),
            &[("a.md", &note), ("b.md", &note), ("gone.md", &note)],
        );
        write(
            vault.path(),
            ".norn/schema.yaml",
            "version: 1\nrules:\n  owned:\n    match: {path: 'a.md'}\n    one_of: {status: {values: [open]}}\ncreatable:\n  titled:\n    target: \"{{var.title | slug}}.md\"\n    variables: [title]\n    frontmatter_defaults: {title: \"{{var.title}}\"}\n",
        );
        if detail == AuditDetail::Full {
            store_texts(&vault);
        }
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let body = format!("{BODY} one");
        let mut told = Vec::new();
        let mut tell = |answer: Result<ChangeRecord, ErrorEnvelope>| {
            let record = match &answer {
                Ok(record) => record.clone(),
                Err(refused) => refused.record().expect("recorded").clone(),
            };
            told.push(serde_json::to_string(&record).unwrap());
            answer
        };
        tell(applied(host.edit(EditParams::new(
            address(&vault),
            ApplyMode::Apply,
            path("a.md"),
            vec![DocumentEdit::str_replace(&body, format!("{BODY} two"))],
        ))))
        .expect("an edit");
        tell(applied(host.set(setting(
            &vault,
            "b.md",
            "reviewer",
            &format!("{VALUE}-2"),
        ))))
        .expect("a set");
        tell(applied(host.delete(DeleteParams::new(
            address(&vault),
            ApplyMode::Apply,
            path("gone.md"),
        ))))
        .expect("a delete");
        // The file's name comes from the title, through the schema's template.
        tell(applied(host.new_document(NewParams::for_subject(
            address(&vault),
            ApplyMode::Apply,
            NewSubject::by_rule(
                "titled",
                Variables::new([("title".to_owned(), TITLE.to_owned())]).expect("a variable"),
                ValueMap::default(),
                None,
            ),
        ))))
        .expect("a creation");
        // Refused by the schema, whose message quotes the value.
        let refused = tell(applied(host.set(setting(&vault, "a.md", "status", VALUE))))
            .expect_err("the schema refuses it");
        assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
        // Refused by drift.
        let plan = resolved(
            &host,
            planning(
                &vault,
                vec![OperationKind::str_replace(path("b.md"), &body, BODY)],
            ),
        );
        write(vault.path(), "b.md", &format!("{BODY} elsewhere\n"));
        tell(send(&host, &plan)).expect_err("drift");

        let stored: Vec<u8> = files(&vault.dirs().audit_dir())
            .into_values()
            .flatten()
            .collect();
        let holds = |bytes: &[u8], text: &str| {
            bytes
                .windows(text.len())
                .any(|window| window == text.as_bytes())
        };
        for text in [BODY, VALUE, TAG, TITLE] {
            assert_eq!(
                holds(&stored, text),
                detail == AuditDetail::Full,
                "{detail}: {text}"
            );
            assert!(!told.iter().any(|record| record.contains(text)));
        }
        for name in ["a.md", "ocelot-title.md", "reviewer", "schema_violation"] {
            assert!(holds(&stored, name), "{name}");
        }
        assert_eq!(records(&vault).len(), 6);
        assert!(records(&vault).iter().all(|record| !record.forced));
    }
}

/// **A schema the registration reads from elsewhere is recorded as the file
/// that was written.**
#[test]
fn a_schema_write_outside_the_vault_is_recorded() {
    let (sandbox, vault) = a_vault("audit-outside-schema", &[("a.md", "a\n")]);
    let source = sandbox.work_dir().join("shared/schema.yaml");
    write(&sandbox.work_dir(), "shared/schema.yaml", "version: 1\n");
    let host = vault.host_reading_schema_from(SchemaSource::new(&source).expect("a source"));
    let _lease = attach::attach_and_wait(&host, vault.name());
    applied(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        planning(
            &vault,
            vec![OperationKind::write_control_file(
                norn_wire::ControlFile::Schema,
                "version: 1\n# more\n",
            )],
        ),
    )))
    .expect("the schema is written");
    assert_eq!(
        std::fs::read_to_string(&source).unwrap(),
        "version: 1\n# more\n"
    );
    assert_eq!(records(&vault)[0].outcome, "complete");
    let norn_db::Attempt::Connected(connection) =
        norn_db::connect(&history_dir(&vault).join("history.sqlite3")).expect("the history")
    else {
        panic!("the history does not open");
    };
    let named: String = connection
        .query_row("SELECT outside_path FROM targets", [], |row| row.get(0))
        .expect("the file is named");
    assert_eq!(Path::new(&named), source);
}

/// **A status and a doctor's report leave a history of format 1 as it is**, so
/// an earlier build can still use it. The first write migrates it.
#[cfg(feature = "induced-failure")]
#[test]
fn a_status_and_a_doctors_report_leave_an_older_history() {
    use norn_db::DurableStanding::{Current, Older};
    use norn_store::audit::History;
    let (_sandbox, vault) = a_vault("audit-doctor-older", &[("a.md", "---\nstatus: a\n---\n")]);
    // The first host registers the vault.
    drop(vault.host());
    let history = norn_store::audit::mint_history_id().expect("an identifier");
    let file = vault.dirs().history_dir(&history).join("history.sqlite3");
    norn_config::registry::mutate(&vault.dirs(), |registry| {
        let mut settings = registry.audit(vault.name()).expect("an entry");
        settings.history = Some(history.clone());
        registry.set_audit(vault.name(), settings);
        Ok(())
    })
    .expect("the registry file");
    norn_store::induced_failure::write_an_audit_history_of_format_1(
        &file,
        &history,
        (
            vault.name(),
            &norn_wire::VaultRoot::new(vault.path()).expect("a root"),
        ),
        None,
        &[1],
    )
    .expect("a history of format 1");
    let host = vault.host();
    drop(attach::attach_and_wait(&host, vault.name()));
    let standing = || History::check(&file, &history, false).map(|check| check.standing);
    host.doctor_registry(&norn_wire::DoctorRegistryParams::new());
    host.vault_status(&norn_wire::StatusParams::new())
        .expect("a status");
    assert_eq!(standing(), Ok(Older { found: 1 }));
    applied(host.set(setting(&vault, "a.md", "status", "b"))).expect("the change lands");
    drop(host);
    assert_eq!(standing(), Ok(Current));
}
