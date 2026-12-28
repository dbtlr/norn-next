// The audit history beside a production host: its settings, the marks a
// registration change leaves, and every change that must not reach its files.

use norn_config::registry::{AuditDetail, AuditMaxAge, AuditSettings, HistoryId};
use norn_wire::{
    AuditFault, RegisterParams, RegistrationTarget, UnregisterParams, UnsavedMark, VaultReplace,
    VaultSetAuditParams, VaultSetAuditReport,
};

/// A mark that says nothing more than that it was saved.
const MARK: Mark = Mark::Recovery {
    cause: None,
    log_missing: false,
    unsaved: Vec::new(),
};

/// A host serving `case`'s vault from the registry file.
fn audited(case: &Case) -> (crate::Host<ProductionEntryOps>, Arc<SemanticEngines>) {
    norn_config::registry::mutate(&case.dirs, |registry| {
        if registry.get(&case.name()).is_none() {
            registry.insert(case.f.registration());
        }
        Ok(())
    })
    .unwrap();
    case.host_with(THIS, vec![case.f.registration()])
}

/// Save one mark in the vault's history, creating it as a recorded change
/// would, and answer its ID.
fn recorded(host: &crate::Host<ProductionEntryOps>, case: &Case) -> HistoryId {
    host.ops()
        .audit
        .record(&registered(case), |history, _| {
            history.mark(std::time::SystemTime::now(), &MARK)?;
            Ok(history.id().clone())
        })
        .unwrap()
}

fn registered(case: &Case) -> Registration {
    norn_config::registry::read(&case.dirs)
        .unwrap()
        .get(&case.name())
        .unwrap()
        .clone()
}

fn settings_of(case: &Case) -> AuditSettings {
    norn_config::registry::read(&case.dirs)
        .unwrap()
        .audit(&case.name())
        .unwrap()
}

fn by_name(case: &Case) -> VaultSetAuditParams {
    VaultSetAuditParams::selected(RegistrationTarget::Name(case.name()))
}

fn full(case: &Case) -> VaultSetAuditParams {
    by_name(case).with_detail(VaultReplace::set(AuditDetail::Full))
}

/// The history's files, by name.
fn history_bytes(case: &Case) -> BTreeMap<PathBuf, Vec<u8>> {
    file_bytes(&case.dirs.audit_dir())
        .into_iter()
        .filter(|(path, _)| path.parent() != Some(&case.dirs.audit_dir()))
        .collect()
}

/// What `sql` reads from the history's files as they stand: what a host
/// killed now would leave.
fn left_by_a_kill(case: &Case, history: &HistoryId, sql: &str) -> Vec<String> {
    let copy = canonical_spelling(case.f.root.root()).join("left");
    fs::create_dir(&copy).unwrap();
    for name in ["history.sqlite3", "history.sqlite3-wal"] {
        let from = case.dirs.history_dir(history).join(name);
        if from.exists() {
            fs::copy(from, copy.join(name)).unwrap();
        }
    }
    let connection =
        norn_db::rusqlite::Connection::open(copy.join("history.sqlite3")).unwrap();
    let found = connection
        .prepare(sql)
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(connection);
    fs::remove_dir_all(&copy).unwrap();
    found
}

const MARKS: &str = "SELECT mark FROM entries ORDER BY position";

/// Commits the vault's open history has made.
fn commits(host: &crate::Host<ProductionEntryOps>, case: &Case) -> u64 {
    host.ops()
        .audit
        .record(&registered(case), |history, _| Ok(history.commits()))
        .unwrap()
}

fn moving_to(case: &Case, root: &Path) -> VaultSetParams {
    VaultSetParams::new(case.name()).with_root(VaultReplace::set(VaultRoot::new(root).unwrap()))
}

fn another_root(case: &Case) -> PathBuf {
    let root = canonical_spelling(case.f.root.root()).join("moved");
    fs::create_dir_all(&root).unwrap();
    root
}

/// The cause and vault of a `host/audit-unavailable` refusal.
fn unavailable(refusal: &norn_wire::ErrorEnvelope) -> AuditFault {
    match refusal.detail() {
        ErrorDetail::AuditUnavailable { cause, .. } => *cause,
        other => panic!("refused as {other:?}"),
    }
}

/// **Before the first recorded change, a setting is saved with neither a
/// mark nor a history**, and nothing about the registration moves: an
/// address resolved before still names it, and its entry is not detached.
#[test]
fn audit_settings_change_without_touching_the_registration() {
    let case = Case::new("audit-settings");
    let (host, engines) = audited(&case);
    settled(&host, &engines, &case.name());
    let before = registered(&case);
    let limit = AuditMaxAge::new(30).unwrap();
    let report = host
        .vault_set_audit(&full(&case).with_max_age_days(VaultChange::set(limit)))
        .unwrap();
    let now = AuditSettings::new(AuditDetail::Full, Some(limit), None);
    assert_eq!(
        report,
        VaultSetAuditReport::new(before.clone(), now.clone(), None)
    );
    assert_eq!(settings_of(&case), now);
    assert_eq!(registered(&case), before);
    assert!(!case.dirs.audit_dir().exists(), "a setting made a history");
    assert_eq!(host.state(&case.name()).unwrap(), TrustState::Ready);

    // The registration as resolved before the change still selects it.
    let resolved = VaultSetAuditParams::selected(RegistrationTarget::resolved(before))
        .with_max_age_days(VaultChange::clear());
    let report = host.vault_set_audit(&resolved).unwrap();
    assert_eq!(
        report.audit,
        AuditSettings::new(AuditDetail::Full, None, None)
    );
    let status = host
        .vault_status(&StatusParams::new().with_vault(norn_wire::VaultAddress::name(
            case.name(),
        )))
        .unwrap();
    let StatusReport::Vault { status, .. } = status else {
        panic!("{status:?}");
    };
    assert_eq!(status.audit, Some(report.audit));
}

/// **No file in a vault turns text storage on**: the settings are the
/// registry file's alone.
#[test]
fn a_vault_file_cannot_raise_the_detail_level() {
    let case = Case::new("audit-shared-config");
    fs::write(
        case.f.vault().join(".norn/config.toml"),
        "audit_detail = \"full\"\naudit_max_age_days = 1\n\n[audit]\ndetail = \"full\"\n",
    )
    .unwrap();
    let (host, engines) = audited(&case);
    settled(&host, &engines, &case.name());
    assert_eq!(settings_of(&case), AuditSettings::default());
    let level = host
        .ops()
        .audit
        .record(&registered(&case), |_, detail| Ok(detail))
        .unwrap();
    assert_eq!(level, AuditDetail::Metadata);
}

/// **With a history, a change of settings or of root is one mark**, and a
/// request that changes nothing is none.
#[test]
fn a_change_is_marked_once_in_the_history() {
    let case = Case::new("audit-marks");
    let (host, _engines) = audited(&case);
    let history = recorded(&host, &case);
    let start = commits(&host, &case);
    assert_eq!(host.vault_set_audit(&full(&case)).unwrap().unsaved_mark, None);
    assert_eq!(commits(&host, &case) - start, 1);
    host.vault_set_audit(&full(&case)).unwrap();
    host.vault_set_audit(&by_name(&case)).unwrap();
    assert_eq!(commits(&host, &case) - start, 1);

    let moved = host
        .vault_set(&moving_to(&case, &another_root(&case)))
        .unwrap();
    assert_eq!(moved.unsaved_mark, None);
    assert_eq!(commits(&host, &case) - start, 2);
    // The registration went on, so its settings and its history did.
    assert_eq!(
        settings_of(&case),
        AuditSettings::new(AuditDetail::Full, None, Some(history))
    );
    host.vault_set(
        &VaultSetParams::new(case.name())
            .with_poll_backend(VaultChange::set(PollBackend::Poll)),
    )
    .unwrap();
    assert_eq!(commits(&host, &case) - start, 2);
}

/// **A history that cannot take the mark for a cause that can pass holds the
/// change back**, before anything is written or discarded. Once the cause is
/// gone the same request goes through.
#[test]
fn a_passing_cause_holds_a_change_back() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new("audit-held-back");
    let (host, engines) = audited(&case);
    settled(&host, &engines, &case.name());
    let history = case.dirs.history_dir(&recorded(&host, &case));
    let chmod = |mode| fs::set_permissions(&history, fs::Permissions::from_mode(mode)).unwrap();
    let (registration, settings) = (registered(&case), settings_of(&case));
    let store = case.derived().join(STORE_FILE);
    let root = another_root(&case);
    chmod(0o755);
    let refusal = host.vault_set_audit(&full(&case)).unwrap_err();
    assert_eq!(unavailable(&refusal), AuditFault::NotPermitted);
    assert!(refusal.message().contains("0700"), "{refusal:?}");
    let refusal = host.vault_set(&moving_to(&case, &root)).unwrap_err();
    assert_eq!(unavailable(&refusal), AuditFault::NotPermitted);
    assert_eq!(
        (registered(&case), settings_of(&case)),
        (registration, settings)
    );
    assert!(store.exists(), "a refused move discarded the index");
    chmod(0o700);
    host.vault_set_audit(&full(&case)).unwrap();
    host.vault_set(&moving_to(&case, &root)).unwrap();
}

/// **A root move the registry refuses leaves the root the history knows**,
/// though its mark stands.
#[test]
fn a_refused_root_move_leaves_the_stored_root() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new("audit-refused-move");
    let (host, _engines) = audited(&case);
    let history = recorded(&host, &case);
    let before = registered(&case);
    let root = another_root(&case);
    let config = case.dirs.config_dir().to_path_buf();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o500)).unwrap();
    let refused = host.vault_set(&moving_to(&case, &root));
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(registered(&case), before);
    assert_eq!(left_by_a_kill(&case, &history, MARKS), ["recovery", "root"]);
    assert_eq!(
        left_by_a_kill(
            &case,
            &history,
            "SELECT value FROM meta WHERE key = 'vault_root'"
        ),
        [before.root.as_str()]
    );
}

/// **No change answered as recorded goes missing with the history's log.**
/// The log is removed under the running host, which is then killed.
#[test]
fn a_change_saved_beside_a_removed_log_is_found_after_a_kill() {
    let case = Case::new("audit-log-removed");
    let (host, _engines) = audited(&case);
    let history = recorded(&host, &case);
    let limit = |days| {
        by_name(&case).with_max_age_days(VaultChange::set(AuditMaxAge::new(days).unwrap()))
    };
    let set = |days| {
        let report = host.vault_set_audit(&limit(days)).unwrap();
        assert_eq!(report.unsaved_mark, None);
    };
    set(50);
    fs::remove_file(case.dirs.history_dir(&history).join("history.sqlite3-wal")).unwrap();
    set(51);
    set(52);
    assert_eq!(
        left_by_a_kill(&case, &history, MARKS),
        ["recovery", "settings", "settings", "settings"]
    );
}

/// **A history whose log only an open can read blocks the check without a
/// false reason**, and the remedy is one that loses nothing: after one change
/// through a host the check is ready and every entry is there.
#[test]
fn a_log_the_check_cannot_read_is_told_apart_from_a_refused_history() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new("audit-unjudged");
    let (host, _engines) = audited(&case);
    let history = recorded(&host, &case);
    host.vault_set_audit(&full(&case)).unwrap();
    let directory = case.dirs.history_dir(&history);
    let kept = ["history.sqlite3", "history.sqlite3-wal"].map(|name| {
        let path = directory.join(name);
        (path.clone(), fs::read(path).unwrap())
    });
    drop(host);
    for (path, bytes) in kept {
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let found = || {
        let report =
            crate::compatibility::check_installation("0.0.0+test", &case.dirs, Vec::new());
        let [check] = &report.registrations[..] else {
            panic!("{report:?}");
        };
        let blocked = check.compatibility == norn_wire::Compatibility::Blocked;
        let of_history = check
            .findings
            .iter()
            .find(|finding| finding.subject == "audit history");
        (blocked, of_history.cloned())
    };
    let before = history_bytes(&case);
    let (blocked, finding) = found();
    let finding = finding.expect("a finding about the history");
    assert!(blocked, "{finding:?}");
    assert!(
        finding.message.contains("could not be judged")
            && !finding.message.contains("refuse every write"),
        "{finding:?}"
    );
    let remedy = finding.remedy.as_deref().unwrap();
    for says in [
        "delete none",
        "norn doctor --recover-audit --vault notes",
        "installed Norn",
        "complete copy",
    ] {
        assert!(remedy.contains(says), "{remedy}");
    }
    assert!(history_bytes(&case) == before, "the check changed a file");

    let (host, _engines) = audited(&case);
    host.vault_set_audit(
        &by_name(&case).with_detail(VaultReplace::set(AuditDetail::Metadata)),
    )
    .unwrap();
    assert_eq!(found(), (false, None));
    assert_eq!(
        left_by_a_kill(&case, &history, MARKS),
        ["recovery", "settings", "settings"]
    );
    drop(host);
    assert_eq!(found(), (false, None));
}

/// **A lost or damaged history does not hold a change back, and the answer
/// says what was not saved.** It is not replaced either.
#[test]
fn a_lasting_cause_lets_a_change_through_and_says_so() {
    type Arrange = fn(&Path);
    let arrangements: [(AuditFault, Arrange); 2] = [
        (AuditFault::Lost, |directory| {
            fs::remove_dir_all(directory).unwrap();
        }),
        (AuditFault::Damaged, |directory| {
            for entry in fs::read_dir(directory).unwrap() {
                fs::write(entry.unwrap().path(), [0xa5; 8192]).unwrap();
            }
        }),
    ];
    for (cause, arrange) in arrangements {
        let case = Case::new("audit-let-through");
        let history = {
            let (host, _engines) = audited(&case);
            recorded(&host, &case)
        };
        arrange(&case.dirs.history_dir(&history));
        let (host, _engines) = audited(&case);
        let says = |mark: Option<UnsavedMark>| mark.map(|mark| mark.cause);
        let report = host.vault_set_audit(&full(&case)).unwrap();
        assert_eq!(says(report.unsaved_mark), Some(cause));
        let report = host
            .vault_set(&moving_to(&case, &another_root(&case)))
            .unwrap();
        assert_eq!(says(report.unsaved_mark), Some(cause));
        assert_eq!(
            settings_of(&case),
            AuditSettings::new(AuditDetail::Full, None, Some(history))
        );
        assert!(norn_store::audit::History::ids_under(&case.dirs.audit_dir()).unwrap().len() <= 1);
    }
}

/// **Unregistering reaches no audit file, with or without the derived state
/// kept, and the name registered again starts with no history.**
#[test]
fn unregistering_archives_the_history_and_the_name_starts_over() {
    for keep_state in [false, true] {
        let case = Case::new("audit-unregister");
        let (host, engines) = audited(&case);
        settled(&host, &engines, &case.name());
        host.vault_set_audit(&full(&case)).unwrap();
        let archived = recorded(&host, &case);
        let mut params = UnregisterParams::new(case.name());
        if keep_state {
            params = params.keeping_state();
        }
        host.vault_unregister(&params).unwrap();
        assert_eq!(case.derived().join(STORE_FILE).exists(), keep_state);
        assert_eq!(norn_store::audit::History::ids_under(&case.dirs.audit_dir()).unwrap(), std::slice::from_ref(&archived));
        // The host let go of it: its log is folded in, and nothing is open.
        let left = history_bytes(&case);
        assert_eq!(left.len(), 1, "{:?}", left.keys());
        assert!(crate::audit::judge_at_rest(&case.dirs, &archived).is_ok());

        host.vault_register(&RegisterParams::new(case.f.registration()))
            .unwrap();
        assert_eq!(settings_of(&case), AuditSettings::default());
        let fresh = recorded(&host, &case);
        assert_ne!(fresh, archived);
        assert_eq!(norn_store::audit::History::ids_under(&case.dirs.audit_dir()).unwrap().len(), 2);
        let still = history_bytes(&case);
        for (path, bytes) in left {
            assert!(still[&path] == bytes, "the archive changed");
        }
    }
}

/// **Rebuilding the index, and discarding every file of derived state,
/// leaves the history as it was.**
#[test]
fn a_rebuild_leaves_the_history_alone() {
    let case = Case::new("audit-rebuild");
    let history = {
        let (host, engines) = audited(&case);
        settled(&host, &engines, &case.name());
        recorded(&host, &case)
    };
    let before = history_bytes(&case);
    assert!(!before.is_empty());
    {
        let (host, engines) = audited(&case);
        rebuild(&host, &rebuild_of(&case.name())).unwrap();
        settled(&host, &engines, &case.name());
    }
    assert!(history_bytes(&case) == before, "a rebuild changed it");
    fs::remove_dir_all(case.dirs.vaults_dir()).unwrap();
    let (host, engines) = audited(&case);
    settled(&host, &engines, &case.name());
    assert!(history_bytes(&case) == before, "a fresh index changed it");
    assert_eq!(recorded(&host, &case), history);
}

/// **A history no build can read never withholds the vault**: after a version
/// change it opens and answers reads.
#[test]
fn a_damaged_history_withholds_no_vault_at_first_use() {
    let case = Case::new("audit-first-use");
    let history = {
        let (host, engines) = audited(&case);
        settled(&host, &engines, &case.name());
        recorded(&host, &case)
    };
    for entry in fs::read_dir(case.dirs.history_dir(&history)).unwrap() {
        fs::write(entry.unwrap().path(), "damaged").unwrap();
    }
    let (host, engines) = case.host_with(NEWER, vec![case.f.registration()]);
    settled(&host, &engines, &case.name());
    assert_eq!(answers(&host, &case.name()).0.len(), 3);
}

/// Give the vault's history `count` finished records, as a long use of it
/// would.
fn long_history(host: &crate::Host<ProductionEntryOps>, case: &Case, count: usize) {
    host.ops()
        .audit
        .record(&registered(case), |history, _| {
            norn_store::induced_failure::execute_in_audit_history(
                history,
                &format!(
                    "BEGIN;
                     WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {count})
                     INSERT INTO entries (at_ms) SELECT 1800000000000 + i FROM n;
                     INSERT INTO records (position, id, ended_ms, command, forced, root, build,
                                          detail, outcome)
                       SELECT position, randomblob(16), at_ms, 'set', 0, '00', 'b', 'metadata',
                              'complete' FROM entries WHERE mark IS NULL;
                     INSERT INTO targets (position, ordinal, path, change, result)
                       SELECT position, 0, 'n/' || position || '.md', 'edit', 'wrote' FROM records;
                     COMMIT;"
                ),
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
}

/// **What a write adds follows its targets and not the history's length**:
/// two commits, or one when it is refused, and the same rows over ten records
/// and over a hundred thousand.
#[test]
fn a_write_costs_the_same_on_a_long_history() {
    let measured = |records: usize| {
        let case = Case::new(&format!("audit-cost-{records}"));
        for index in 0..4 {
            fs::write(case.f.vault().join(format!("n{index}.md")), "one\n").unwrap();
        }
        let (host, engines) = audited(&case);
        settled(&host, &engines, &case.name());
        recorded(&host, &case);
        long_history(&host, &case, records);
        let spent = || {
            host.ops()
                .audit
                .record(&registered(&case), |history, _| {
                    Ok((history.commits(), history.rows_changed()))
                })
                .unwrap()
        };
        let change = |paths: &[usize], from: &str, to: &str| {
            let (commits, rows) = spent();
            let operations = paths
                .iter()
                .map(|index| {
                    norn_wire::Operation::new(norn_wire::OperationKind::str_replace(
                        norn_wire::DocumentPath::new(format!("n{index}.md")).unwrap(),
                        from,
                        to,
                    ))
                })
                .collect();
            let plan = norn_wire::AuthoredPlan::new(
                norn_wire::VaultAddress::name(case.name()),
                operations,
            );
            let preview = host
                .preview(
                    crate::approval::Planning::Document(norn_wire::PlanDocument::operations(plan)),
                    norn_wire::AnswerForm::Full,
                )
                .unwrap();
            let norn_wire::ApplyReport::Previewed { plan, .. } = preview.report else {
                panic!("a preview");
            };
            assert_eq!(spent(), (commits, rows), "a preview reached the history");
            let apply = |plan: &norn_wire::ResolvedPlan| {
                host.apply(norn_wire::ApplyParams::new(
                    norn_wire::ApplyMode::Apply,
                    norn_wire::PlanDocument::resolved(plan.clone()),
                ))
                .unwrap()
                .wait()
            };
            apply(&plan).unwrap();
            let (after, changed) = spent();
            // Sent again over a file someone else changed, it is refused.
            for index in paths {
                fs::write(case.f.vault().join(format!("n{index}.md")), "else\n").unwrap();
            }
            apply(&plan).unwrap_err();
            let (refused, refused_rows) = spent();
            for index in paths {
                fs::write(case.f.vault().join(format!("n{index}.md")), "one\n").unwrap();
            }
            [
                after - commits,
                changed - rows,
                refused - after,
                refused_rows - changed,
            ]
        };
        [change(&[0], "one", "two"), change(&[0, 1, 2, 3], "one", "two")]
    };
    let short = measured(10);
    assert_eq!(measured(100_000), short);
    let [one, four] = short;
    assert_eq!([one[0], one[2]], [2, 1], "commits");
    assert_eq!([four[0], four[2]], [2, 1], "commits");
    // An entry, a record and its targets, and then the record and its targets
    // again: linear in the targets. Each commit also puts the history's ID out
    // and in again.
    assert_eq!([one[1], one[3]], [5 + 4, 3 + 2], "rows for one target");
    assert_eq!([four[1], four[3]], [11 + 4, 6 + 2], "rows for four targets");
}

/// **Looking for an approval saves nothing and costs the same on a long
/// history**, and a repair that breaks its planning's claims asks the history
/// as any other planning that is not the one approved does.
#[test]
fn a_repeated_repair_is_answered_from_a_long_history_at_no_commit() {
    let measured = |records: usize| {
        let case = Case::new(&format!("audit-lookup-{records}"));
        let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    \
                      required:\n      status: {default: open}\n";
        fs::write(case.f.vault().join(".norn/schema.yaml"), schema).unwrap();
        fs::write(case.f.vault().join("task.md"), "---\ntype: task\n---\n").unwrap();
        let (host, engines) = audited(&case);
        settled(&host, &engines, &case.name());
        recorded(&host, &case);
        long_history(&host, &case, records);
        let spent = || {
            let saved = host.ops().audit.record(&registered(&case), |history, _| {
                Ok((history.commits(), history.rows_changed()))
            });
            saved.unwrap()
        };
        let lookups = || host.ops().evidence.read().approval_lookups;
        let repair = |mode, approval: Option<norn_wire::Approval>| {
            let vault = norn_wire::VaultAddress::name(case.name());
            let mut params = norn_wire::RepairParams::new(vault, mode);
            params.approve = approval;
            host.repair(params).unwrap().wait().map(|answer| answer.report)
        };
        let approve = || {
            let previewed = repair(norn_wire::ApplyMode::Preview, None).unwrap();
            let norn_wire::ApplyReport::Previewed { approval, .. } = previewed else {
                panic!("a preview");
            };
            approval.unwrap()
        };
        let apply = |approval: &norn_wire::Approval| {
            repair(norn_wire::ApplyMode::Apply, Some(approval.clone()))
        };
        let (first, never) = (approve(), approve());
        let before = spent();
        apply(&first).unwrap();
        let landed = spent();
        assert_eq!(landed.0 - before.0, 2);
        assert_eq!(lookups(), 0);
        for broken in [None, Some(&case.name())] {
            tests::break_the_repair_claims_of(broken);
            let before = lookups();
            let again = apply(&first).unwrap();
            assert!(
                matches!(again, norn_wire::ApplyReport::AlreadyApplied { .. }),
                "{again:?}"
            );
            let refused = apply(&never).unwrap_err();
            let ErrorDetail::ApprovalRefused { fresh, earlier, .. } = refused.detail() else {
                panic!("{refused:?}");
            };
            assert!(earlier.is_none(), "{earlier:?}");
            assert_eq!(
                matches!(&**fresh, norn_wire::FreshPlanning::Refusal { refusal, .. }
                    if refusal.message().starts_with("repair defect:")),
                broken.is_some(),
                "{fresh:?}"
            );
            assert_eq!(lookups() - before, 2);
        }
        tests::break_the_repair_claims_of(None);
        assert_eq!(spent(), landed, "a lookup wrote to the history");
        (landed.0 - before.0, landed.1 - before.1)
    };
    // One at a time: the arrangement is the process's.
    let short = measured(10);
    assert_eq!(measured(100_000), short);
}

/// Another host's hold of the vault's maintainer lock, as its file stands now.
fn held_elsewhere(case: &Case) -> Maintainership {
    fs::create_dir_all(case.derived()).unwrap();
    crate::child_gate::await_spawns_in_flight();
    match try_acquire(&case.derived().join(MAINTAINER_LOCK_FILE)).unwrap() {
        Acquisition::Acquired(held) => held,
        Acquisition::Contended { incumbent } => panic!("held by {incumbent:?}"),
    }
}

fn contended(refused: &norn_wire::ErrorEnvelope) -> bool {
    matches!(refused.detail(), ErrorDetail::MaintainerContended { .. })
}

/// **A recovery settles no change of a host that has the vault by now.** The
/// lock file under this host's attachment was removed, so its own hold keeps
/// nobody away, and another host writes under the one that stands.
#[test]
fn a_replaced_lock_lets_no_recovery_beside_another_hosts_write() {
    let case = Case::new("audit-replaced-lock");
    let (host, engines) = audited(&case);
    settled(&host, &engines, &case.name());
    recorded(&host, &case);
    let _lease = host.demand(&case.name()).unwrap();
    let name = || RegistrationTarget::Name(case.name());
    let recover = norn_wire::VaultRecoverAuditParams::recover(name());
    host.vault_recover_audit(&recover).unwrap();

    fs::remove_file(case.derived().join(MAINTAINER_LOCK_FILE)).unwrap();
    let _theirs = held_elsewhere(&case);
    let other = crate::audit::AuditHistories::new(case.dirs.clone());
    let id = norn_store::audit::mint_record_id().unwrap();
    let change = norn_store::audit::Change {
        id: &id,
        started: std::time::SystemTime::now(),
        command: norn_wire::Verb::Set,
        forced: false,
        root: &norn_wire::RootIdentity::from_device_and_inode(1, 2),
        build: "other",
        approval: None,
        skipped: &[],
        targets: &[],
    };
    other
        .record(&registered(&case), |history, _| {
            history.begin(&change, norn_store::audit::Capture::Metadata)
        })
        .unwrap();
    let refused = host.vault_recover_audit(&recover).unwrap_err();
    assert!(contended(&refused), "{refused:?}");
    let ending = norn_store::audit::Ending {
        ended: std::time::SystemTime::now(),
        outcome: norn_store::audit::Outcome::Complete,
        cause: None,
        results: &[],
        folders_made: &[],
        folders_removed: &[],
    };
    other
        .record(&registered(&case), |history, _| history.finish(&id, &ending))
        .expect("the change is still the other host's to end");
}

/// **A recovery that waits for another host holds back its own vault alone.**
#[test]
fn another_vault_is_registered_while_a_recovery_waits() {
    let case = Case::new("audit-waiting-recovery");
    let (host, _engines) = audited(&case);
    recorded(&host, &case);
    let _theirs = held_elsewhere(&case);
    let work = canonical_spelling(case.f.root.root()).join("work");
    fs::create_dir_all(&work).unwrap();
    let recover =
        norn_wire::VaultRecoverAuditParams::recover(RegistrationTarget::Name(case.name()));
    std::thread::scope(|scope| {
        let recovery = scope.spawn(|| host.vault_recover_audit(&recover));
        // Time enough to read the history and ask for the lock.
        std::thread::sleep(Duration::from_millis(300));
        let root = VaultRoot::new(&work).unwrap();
        let other = Registration::new(VaultName::new("work").unwrap(), root);
        host.vault_register(&RegisterParams::new(other)).unwrap();
        assert!(!recovery.is_finished(), "the recovery waits longer");
        let refused = recovery.join().unwrap().unwrap_err();
        assert!(contended(&refused), "{refused:?}");
    });
}

/// **An unregistration reads the files of a pending record before it takes the
/// registry file's lock**, which every other vault's first write needs.
#[test]
fn nothing_pending_is_read_under_the_registry_files_lock() {
    let case = Case::new("audit-settled-ahead");
    let (host, _engines) = audited(&case);
    let history = recorded(&host, &case);
    let id = norn_store::audit::mint_record_id().unwrap();
    let change = norn_store::audit::Change {
        id: &id,
        started: std::time::SystemTime::now(),
        command: norn_wire::Verb::Set,
        forced: false,
        root: &norn_wire::RootIdentity::from_device_and_inode(1, 2),
        build: "stopped",
        approval: None,
        skipped: &[],
        targets: &[],
    };
    crate::audit::AuditHistories::new(case.dirs.clone())
        .record(&registered(&case), |history, _| {
            history.begin(&change, norn_store::audit::Capture::Metadata)
        })
        .unwrap();
    let file = case.dirs.history_dir(&history).join("history.sqlite3");
    let outcome = || -> String {
        let read_only = norn_db::rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        norn_db::rusqlite::Connection::open_with_flags(&file, read_only)
            .unwrap()
            .query_row("SELECT outcome FROM records", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(outcome(), "pending");
    let unregister = UnregisterParams::new(case.name());
    std::thread::scope(|scope| {
        let gone = norn_config::registry::mutate(&case.dirs, |_| {
            let gone = scope.spawn(|| host.vault_unregister(&unregister));
            let deadline = Instant::now() + Duration::from_secs(20);
            while outcome() != "unknown" {
                assert!(Instant::now() < deadline, "it waits for the registry file");
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(gone)
        });
        gone.unwrap().join().unwrap().unwrap();
    });
}
