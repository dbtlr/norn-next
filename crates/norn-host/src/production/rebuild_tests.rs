// `vault rebuild` over a production host: a healthy vault rebuilt keeping its
// embeddings, a withheld one recovered through an approved regeneration and
// compared with a build from zero, and each refusal leaving what stood.

/// Every file under `root` with its bytes: the authored tree a rebuild must
/// leave as it found it, or the derived state a refusal must not touch.
fn file_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// The derived databases' bytes: the store, the sidecar and their journals,
/// never the maintainer lock.
fn derived_bytes(case: &Case) -> BTreeMap<PathBuf, Vec<u8>> {
    file_bytes(&case.derived())
        .into_iter()
        .filter(|(path, _)| !path.ends_with(MAINTAINER_LOCK_FILE))
        .collect()
}

fn rebuild(
    host: &crate::Host<ProductionEntryOps>,
    params: &norn_wire::RebuildParams,
) -> Result<norn_wire::RebuildReport, norn_wire::ErrorEnvelope> {
    host.vault_rebuild(params).expect("the host is serving")
}

fn rebuild_of(name: &VaultName) -> norn_wire::RebuildParams {
    norn_wire::RebuildParams::new(norn_wire::VaultAddress::name(name.clone()))
}

/// The kind of a `vault/rebuild-refused` refusal.
fn refused_kind(refusal: &norn_wire::ErrorEnvelope) -> String {
    match refusal.detail() {
        ErrorDetail::RebuildRefused { refused, .. } => serde_json::to_value(refused).unwrap()
            ["kind"]
            .as_str()
            .unwrap()
            .to_string(),
        other => panic!("refused as {other:?}"),
    }
}

/// Ready, with the engine drained.
fn settled(host: &crate::Host<ProductionEntryOps>, engines: &SemanticEngines, name: &VaultName) {
    let _lease = host.demand(name).unwrap();
    wait_until("Ready and drained", lifecycle_budget(), || {
        if host.state(name).ok() == Some(TrustState::Ready) && !engines.owes_work(name) {
            Observed::Met(())
        } else {
            Observed::pending("the vault is building or embedding")
        }
    })
    .unwrap();
}

/// What a vault answers, as sorted sets: every document's path, the hits a
/// search for the shared body word returns, and the engine's coverage.
fn answers(
    host: &crate::Host<ProductionEntryOps>,
    name: &VaultName,
) -> (BTreeSet<String>, BTreeSet<String>, Option<norn_wire::EmbeddingCoverage>) {
    let found = host.find(&find(name)).unwrap();
    let paths = found
        .answer
        .report
        .page
        .rows
        .iter()
        .map(|row| row.path.to_string())
        .collect();
    let address = norn_wire::VaultAddress::name(name.clone());
    let searched = host
        .search(&norn_wire::SearchParams::new(address, "body"))
        .unwrap();
    let hits = searched
        .answer
        .report
        .page
        .rows
        .iter()
        .map(|hit| hit.path.to_string())
        .collect();
    let coverage = wait_until("the engine's coverage", lifecycle_budget(), || {
        match super::status::status_of(host, name).engine {
            norn_wire::EngineStatus::On {
                coverage: Some(coverage),
                ..
            } if coverage.embedded == coverage.total => Observed::Met(Some(coverage)),
            other => Observed::Pending(format!("the engine stands {other:?}")),
        }
    })
    .unwrap();
    (paths, hits, coverage)
}

/// The oracle: discard every derived database, build the vault from zero
/// under this build, and answer what it answers.
fn fresh_answers(
    case: &Case,
) -> (BTreeSet<String>, BTreeSet<String>, Option<norn_wire::EmbeddingCoverage>) {
    Store::discard_at(&case.derived().join(STORE_FILE)).unwrap();
    norn_semantic::Engine::discard_at(&case.derived().join(SIDECAR_FILE)).unwrap();
    let (host, engines) = case.host(THIS);
    settled(&host, &engines, &case.name());
    answers(&host, &case.name())
}

/// A rebuild's judgment: one root, two control files, two databases.
fn judgments(count: u64) -> CheckCost {
    CheckCost {
        registrations: count,
        roots_listed: count,
        control_files_read: 2 * count,
        databases_inspected: 2 * count,
    }
}

/// **A healthy vault rebuilds keeping every embedding**: the dry run reports
/// the index rebuilt and the sidecar kept and changes nothing; the rebuild
/// replaces the store, embeds no document again, writes no authored byte and
/// starts the attach without asserting Ready. The judgments read the same
/// whatever the vault holds. **A reload is unchanged by it**: it activates
/// the control files and leaves the rebuilt store standing.
#[test]
fn a_healthy_vault_rebuilds_keeping_every_embedding() {
    let case = Case::new("rebuild-healthy");
    let name = case.name();
    let (host, engines) = case.host(THIS);
    settled(&host, &engines, &name);
    let embedded = engines.reading().pages_committed;
    assert!(embedded >= 1, "the vault was embedded");
    let authored = file_bytes(&case.f.vault());
    let store = case.derived().join(STORE_FILE);
    let before = fs::metadata(&store).unwrap().ino();
    // A second name keeps the store's inode allocated, so a rebuilt store
    // cannot be given the same number.
    fs::hard_link(&store, case.f.root.join("store-before")).unwrap();

    let preview = rebuild(&host, &rebuild_of(&name).dry_run()).unwrap();
    assert!(!preview.started);
    assert_eq!(preview.reason, norn_wire::RebuildReason::Requested);
    assert_eq!(preview.vectors, norn_wire::VectorImpact::Kept);
    assert_eq!(preview.regeneration, None);
    assert_eq!(preview.observe, norn_wire::Verb::VaultStatus);
    assert_eq!(
        preview.work,
        vec![norn_wire::PlannedWork::RebuildIndex {
            reason: "a rebuild was asked for".into()
        }]
    );
    assert_eq!(fs::metadata(&store).unwrap().ino(), before, "a dry run discards nothing");
    assert_eq!(host.state(&name).ok(), Some(TrustState::Ready), "nor detaches");

    let started = wait_until("the rebuild", lifecycle_budget(), || {
        match rebuild(&host, &rebuild_of(&name)) {
            Err(refusal) if refusal.code() == &ReasonCode::HostEntryHeld => {
                Observed::Pending("the entry is held".to_string())
            }
            answer => Observed::Met(answer),
        }
    })
    .unwrap()
    .unwrap();
    assert!(started.started);
    assert_eq!(started.vectors, norn_wire::VectorImpact::Kept);
    settled(&host, &engines, &name);
    assert_ne!(fs::metadata(&store).unwrap().ino(), before, "the store was built again");
    assert_eq!(
        engines.reading().pages_committed,
        embedded,
        "no document was embedded again"
    );
    assert_eq!(file_bytes(&case.f.vault()), authored, "no authored byte moved");
    assert_eq!(host.ops().rebuild_cost(), judgments(3));
    assert_eq!(case.record().unwrap().pending, None, "no consent was recorded");

    let rebuilt = fs::metadata(&store).unwrap().ino();
    let reloaded = host
        .vault_reload(&norn_wire::ReloadParams::new(norn_wire::VaultAddress::name(
            name.clone(),
        )))
        .unwrap()
        .unwrap();
    assert!(reloaded.activated);
    assert_eq!(reloaded.outcome, norn_wire::ReloadOutcome::ConfigOnly);
    assert_eq!(fs::metadata(&store).unwrap().ino(), rebuilt, "a reload rebuilds nothing");
}

/// The withheld case every recovery starts from: a sidecar another model
/// wrote, and a ledger naming the build before this one.
fn withheld_case(label: &str) -> Case {
    let case = Case::new(label);
    case.foreign_sidecar();
    case.arrange(|record| record.activated = Some(OLD.to_string()));
    case
}

/// **A withheld vault recovers through an approved rebuild, and answers as a
/// build from zero does.** The dry run reports the regeneration and its
/// approval and changes nothing; a rebuild without the approval — declined —
/// or with another approval changes nothing either; the approved one leaves
/// the park, regenerates the sidecar for this build's model, consumes the
/// consent it recorded, and writes no authored byte.
#[test]
fn a_withheld_vault_recovers_through_an_approved_rebuild() {
    let case = withheld_case("rebuild-recovers");
    let name = case.name();
    let (host, engines) = case.host(THIS);
    let discard = discard_of(&withheld(&host, &name));
    let authored = file_bytes(&case.f.vault());
    let derived = derived_bytes(&case);
    let ledger = case.ledger_file();

    let preview = rebuild(&host, &rebuild_of(&name).dry_run()).unwrap();
    assert!(!preview.started);
    assert_eq!(preview.reason, norn_wire::RebuildReason::VersionTransition);
    assert_eq!(preview.vectors, norn_wire::VectorImpact::Regenerated);
    assert_eq!(preview.check.compatibility, Compatibility::EmbeddingsDiscarded);
    let regeneration = preview.regeneration.clone().expect("a regeneration is owed");
    assert_eq!(regeneration.discard, discard);
    assert_eq!(regeneration.target, THIS);
    assert!(regeneration.sidecar.ends_with(SIDECAR_FILE));

    let declined = rebuild(&host, &rebuild_of(&name)).unwrap_err();
    assert_eq!(declined.code(), &ReasonCode::VaultRebuildRefused);
    assert_eq!(refused_kind(&declined), "regeneration_unapproved");
    let other = rebuild(&host, &rebuild_of(&name).approving("regenerate-0000000000000000"))
        .unwrap_err();
    assert_eq!(refused_kind(&other), "approval_stale");
    assert_eq!(derived_bytes(&case), derived, "no refusal touched the derived state");
    assert_eq!(case.ledger_file(), ledger, "nor the ledger");
    discard_of(&withheld(&host, &name));

    at_rest(&host, &name);
    let started = rebuild(&host, &rebuild_of(&name).approving(&regeneration.approval)).unwrap();
    assert!(started.started);
    assert_eq!(started.regeneration, Some(regeneration));
    settled(&host, &engines, &name);
    wait_until("the sidecar regenerated", lifecycle_budget(), || {
        if case.sidecar_is_this_builds() {
            Observed::Met(())
        } else {
            Observed::pending("the sidecar is another model's")
        }
    })
    .unwrap();
    let record = case.record().unwrap();
    assert_eq!(record.activated.as_deref(), Some(THIS));
    assert_eq!(record.pending, None, "the consent the rebuild recorded was consumed");
    assert_eq!(file_bytes(&case.f.vault()), authored, "no authored byte moved");
    let recovered = answers(&host, &name);
    drop(host);
    assert_eq!(recovered, fresh_answers(&case), "a build from zero answers the same");
}

/// **An approval binds the root it was shown for**: a root replaced after
/// the preview by another directory at the same path refuses the old
/// approval as stale, and the approval shown for the new root proceeds.
#[test]
fn a_changed_root_after_preview_refuses_the_approval() {
    let case = withheld_case("rebuild-root-changed");
    let name = case.name();
    let (host, engines) = case.host(THIS);
    withheld(&host, &name);
    let shown = rebuild(&host, &rebuild_of(&name).dry_run())
        .unwrap()
        .regeneration
        .unwrap();
    let vault = case.f.vault();
    let aside = case.f.root.join("vault-aside");
    fs::rename(&vault, &aside).unwrap();
    fs::create_dir(&vault).unwrap();
    for entry in fs::read_dir(&aside).unwrap() {
        let entry = entry.unwrap();
        let to = vault.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir(&to).unwrap();
            for inner in fs::read_dir(entry.path()).unwrap() {
                let inner = inner.unwrap();
                fs::copy(inner.path(), to.join(inner.file_name())).unwrap();
            }
        } else {
            fs::copy(entry.path(), &to).unwrap();
        }
    }
    let derived = derived_bytes(&case);
    let stale = rebuild(&host, &rebuild_of(&name).approving(&shown.approval)).unwrap_err();
    assert_eq!(refused_kind(&stale), "approval_stale");
    assert_eq!(derived_bytes(&case), derived);

    let now = rebuild(&host, &rebuild_of(&name).dry_run())
        .unwrap()
        .regeneration
        .unwrap();
    assert_ne!(now.approval, shown.approval);
    at_rest(&host, &name);
    rebuild(&host, &rebuild_of(&name).approving(&now.approval)).unwrap();
    settled(&host, &engines, &name);
}

/// **A registration changed after the selection refuses the rebuild**, as
/// every vault request refuses a stale selection.
#[test]
fn a_stale_selection_refuses_the_rebuild() {
    let case = Case::new("rebuild-selection");
    let (host, _) = case.host(THIS);
    let mut selected = case.f.registration();
    selected.poll_backend = Some(norn_config::registry::PollBackend::Poll);
    let address = norn_wire::VaultAddress::resolved(selected);
    for params in [
        norn_wire::RebuildParams::new(address.clone()).dry_run(),
        norn_wire::RebuildParams::new(address),
    ] {
        let refused = rebuild(&host, &params).unwrap_err();
        assert_eq!(refused.code(), &ReasonCode::HostRegistrationChanged);
    }
}

/// **Authored config this build cannot read refuses the rebuild, and the
/// vault goes on serving**: the refusal names the file, nothing is detached
/// and the store stands.
#[test]
fn an_invalid_config_refuses_the_rebuild_and_the_vault_serves_on() {
    let case = Case::new("rebuild-invalid-config");
    let name = case.name();
    let (host, engines) = case.host(THIS);
    settled(&host, &engines, &name);
    let store = case.derived().join(STORE_FILE);
    let before = fs::metadata(&store).unwrap().ino();
    fs::write(case.f.vault().join(".norn/config.toml"), "engine = 3\n").unwrap();
    for params in [rebuild_of(&name).dry_run(), rebuild_of(&name)] {
        let refused = rebuild(&host, &params).unwrap_err();
        assert_eq!(refused_kind(&refused), "blocked");
        let ErrorDetail::RebuildRefused {
            refused: norn_wire::RebuildRefusal::Blocked { findings, .. },
            ..
        } = refused.detail()
        else {
            unreachable!()
        };
        assert_eq!(findings[0].subject, "config");
    }
    assert_eq!(host.state(&name).ok(), Some(TrustState::Ready));
    assert_eq!(fs::metadata(&store).unwrap().ino(), before);
}

/// **A refused approval leaves a serving vault serving**: the approval is
/// judged before the entry is withdrawn, so an approval given where no
/// discard is owed refuses as stale with the vault still attached.
#[test]
fn a_stale_approval_refuses_the_rebuild_and_the_vault_serves_on() {
    let case = Case::new("rebuild-stale-serving");
    let name = case.name();
    let (host, engines) = case.host(THIS);
    settled(&host, &engines, &name);
    let store = case.derived().join(STORE_FILE);
    let before = fs::metadata(&store).unwrap().ino();
    let refused = rebuild(
        &host,
        &rebuild_of(&name).approving("regenerate-0000000000000000"),
    )
    .unwrap_err();
    assert_eq!(refused_kind(&refused), "approval_stale");
    assert_eq!(host.state(&name).ok(), Some(TrustState::Ready), "nor detaches");
    assert_eq!(fs::metadata(&store).unwrap().ino(), before);
}

/// **A missing model refuses an approved regeneration** before anything is
/// discarded: the dry run still reports the approval, and nothing is
/// downloaded or changed.
#[test]
fn a_missing_model_refuses_an_approved_regeneration() {
    let case = withheld_case("rebuild-missing-model");
    let name = case.name();
    let (host, _) = case.host_configured(THIS, vec![case.f.registration()], |ops| {
        ops.with_regeneration_resources(crate::RegenerationResources::ModelMissing)
    });
    withheld(&host, &name);
    let derived = derived_bytes(&case);
    let ledger = case.ledger_file();
    let shown = rebuild(&host, &rebuild_of(&name).dry_run())
        .unwrap()
        .regeneration
        .unwrap();
    let refused = rebuild(&host, &rebuild_of(&name).approving(&shown.approval)).unwrap_err();
    assert_eq!(refused_kind(&refused), "regeneration_unavailable");
    assert_eq!(refused.fault_class(), norn_wire::FaultClass::Operator);
    assert_eq!(derived_bytes(&case), derived);
    assert_eq!(case.ledger_file(), ledger);
    discard_of(&withheld(&host, &name));
}

/// **A regeneration that fails keeps the sidecar it would have replaced,
/// and a retry completes it**: the engine reports the failure, the vault
/// serves its index, and the same approval, given again once the model sets
/// up, regenerates the sidecar.
#[test]
fn a_failed_regeneration_keeps_the_sidecar_and_a_retry_completes_it() {
    let case = withheld_case("rebuild-failed-regeneration");
    let name = case.name();
    let (host, engines) = case.host(THIS);
    withheld(&host, &name);
    let sidecar = case.derived().join(SIDECAR_FILE);
    let kept = fs::read(&sidecar).unwrap();
    let shown = rebuild(&host, &rebuild_of(&name).dry_run())
        .unwrap()
        .regeneration
        .unwrap();
    engines.refuse_model_setup(Some("the model's weights did not load"));
    at_rest(&host, &name);
    rebuild(&host, &rebuild_of(&name).approving(&shown.approval)).unwrap();
    ready(&host, &name);
    let detail = wait_until("the engine's failure", lifecycle_budget(), || {
        match super::status::status_of(&host, &name).engine {
            norn_wire::EngineStatus::SelfDisabled { detail, .. } => Observed::Met(detail),
            other => Observed::Pending(format!("the engine stands {other:?}")),
        }
    })
    .unwrap();
    assert!(detail.contains("did not load"), "{detail}");
    assert_eq!(fs::read(&sidecar).unwrap(), kept, "the sidecar stands as it was");
    assert!(host.find(&find(&name)).is_ok(), "the index serves");

    engines.refuse_model_setup(None);
    let retry = wait_until("the retry", lifecycle_budget(), || {
        match rebuild(&host, &rebuild_of(&name).approving(&shown.approval)) {
            Err(refusal) if refusal.code() == &ReasonCode::HostEntryHeld => {
                Observed::Pending("the entry is held".to_string())
            }
            answer => Observed::Met(answer),
        }
    })
    .unwrap()
    .unwrap();
    assert_eq!(retry.reason, norn_wire::RebuildReason::Requested);
    settled(&host, &engines, &name);
    wait_until("the sidecar regenerated", lifecycle_budget(), || {
        if case.sidecar_is_this_builds() {
            Observed::Met(())
        } else {
            Observed::pending("the sidecar is another model's")
        }
    })
    .unwrap();
}

/// **A ledger this build refuses refuses the rebuild** in the ledger's own
/// code, and an unknown name is unknown.
#[test]
fn a_refused_ledger_and_an_unknown_name_refuse_the_rebuild() {
    let case = Case::new("rebuild-ledger-refused");
    let name = case.name();
    let (host, _) = case.host(THIS);
    let unknown = rebuild(&host, &rebuild_of(&VaultName::new("other").unwrap())).unwrap_err();
    assert_eq!(unknown.code(), &ReasonCode::HostUnknownVault);
    fs::create_dir_all(case.dirs.config_dir()).unwrap();
    fs::write(case.ledger_path(), "version = 9\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(case.dirs.config_dir(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(case.ledger_path(), fs::Permissions::from_mode(0o600)).unwrap();
    }
    let refused = rebuild(&host, &rebuild_of(&name).dry_run()).unwrap_err();
    assert_eq!(refused.code(), &ReasonCode::HostTransitionLedgerRefused);
}
