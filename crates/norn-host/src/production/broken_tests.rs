use super::*;

fn assert_broken(store: &mut Store, spelling: &str) {
    let path = DocumentPath::new(spelling).unwrap();
    let facts = store
        .begin_request()
        .stored_facts(&path)
        .unwrap()
        .expect("the name stands");
    assert!(facts.document.content_hash.is_none());
    assert!(facts.document.byte_length.is_none() && facts.document.body_offset.is_none());
    assert!(facts.document.frontmatter.is_none() && facts.body.is_none());
    assert_eq!(facts.document.frontmatter_diagnostic_count, 0);
    assert!(
        facts.links.is_empty()
            && facts.headings.is_empty()
            && facts.blocks.is_empty()
            && facts.tags.is_empty()
            && facts.fields.is_empty()
    );
    let findings = findings_at(store, spelling);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, "document/unreadable");
    assert_eq!(findings[0].severity, "error");
    assert_eq!(
        findings[0].detail.as_deref(),
        Some("Permission denied (os error 13)")
    );
    assert!(
        store
            .begin_request()
            .stored_tombstone(&path)
            .unwrap()
            .is_none()
    );
}

/// **Warm full heal, scoped increment, subtree heal, and failing final-name
/// stat each mark an unreadable document broken and recover on identical bytes.**
#[test]
fn warm_heals_mark_unreadable_documents_broken_and_recover() {
    for scope in ["full", "scoped", "subtree"] {
        let f = Fixture::watcherless(&format!("broken-open-{scope}"));
        let root = f.vault();
        fs::create_dir_all(root.join("notes")).unwrap();
        let target = root.join("notes/a.md");
        fs::write(
            &target,
            "---\ntitle: original\n---\n# Heading\n\n[[absent]] #tag\n",
        )
        .unwrap();
        let order = proven_order(&f);
        let mut store =
            Store::open(f.root.join("broken.sqlite3"), order, crate::DERIVATION_VERSION).unwrap();
        heal_from_zero(&mut store, &root, &vec![PathBuf::from(".norn")].into()).unwrap();

        let progress = ProgressReporter::disconnected();
        let policy = ProductionPolicy::new(8, 2).unwrap();
        let denied = norn_fs::deny_document_opens(&target);
        match scope {
            "full" => {
                heal_documents(
                    &mut store,
                    &root,
                    &vec![PathBuf::from(".norn")].into(),
                    policy,
                    &progress.healing(),
                )
                .unwrap();
            }
            "scoped" => scoped_increment(
                &mut store,
                &root,
                &dirty_path(&root, "notes/a.md"),
                policy,
                &progress.healing(),
                &vec![PathBuf::from(".norn")].into(),
            )
            .unwrap(),
            "subtree" => scoped_increment(
                &mut store,
                &root,
                &dirty_path(&root, "notes"),
                policy,
                &progress.healing(),
                &vec![PathBuf::from(".norn")].into(),
            )
            .unwrap(),
            _ => unreachable!(),
        }
        assert_broken(&mut store, "notes/a.md");
        drop(denied);

        // Identical bytes owe a fresh derivation once readable again.
        heal_documents(
            &mut store,
            &root,
            &vec![PathBuf::from(".norn")].into(),
            policy,
            &progress.healing(),
        )
        .unwrap();
        assert!(
            findings_at(&mut store, "notes/a.md")
                .iter()
                .all(|finding| finding.kind != "document/unreadable")
        );
        let recovered = norn_testkit::equivalence::StoreProjection::read(&mut store).unwrap();
        let mut oracle =
            Store::open(f.root.join("oracle.sqlite3"), order, crate::DERIVATION_VERSION).unwrap();
        heal_from_zero(&mut oracle, &root, &vec![PathBuf::from(".norn")].into()).unwrap();
        recovered.assert_equivalent(
            &norn_testkit::equivalence::StoreProjection::read(&mut oracle).unwrap(),
            &format!("identical-byte recovery ({scope})"),
        );
    }

    // Failing final-name stat in a scoped increment marks the document broken
    // without refusing the job.
    {
        let f = Fixture::watcherless("scoped-failing-stat");
        let root = f.vault();
        fs::create_dir_all(root.join("notes")).unwrap();
        fs::write(root.join("notes/a.md"), "# Heading\n\n[[absent]]\n").unwrap();
        let mut store = Store::open(
            f.root.join("broken.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        heal_from_zero(&mut store, &root, &Default::default()).unwrap();
        let _failing = norn_fs::fail_document_stats(&root.join("notes/a.md"));
        let progress = ProgressReporter::disconnected();
        scoped_increment(
            &mut store,
            &root,
            &dirty_path(&root, "notes/a.md"),
            ProductionPolicy::new(8, 2).unwrap(),
            &progress.healing(),
            &Default::default(),
        )
        .expect("a path failure at the name's stat does not refuse the job");
        let stored = store
            .begin_request()
            .stored_document(&DocumentPath::new("notes/a.md").unwrap())
            .unwrap()
            .expect("the name stands");
        assert!(stored.content_hash.is_none());
        let findings = findings_at(&mut store, "notes/a.md");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].kind, "document/unreadable");
    }
}

/// **Already-broken documents and already-unlistable directories write nothing
/// on re-observation; an unopenable refused spelling is quarantined by spelling.**
#[test]
fn pending_unreadable_is_idempotent_and_quarantines_refused_spellings() {
    let f = Fixture::watcherless("still-broken-and-unlistable");
    let mut store = Store::open(
        f.root.join("broken.sqlite3"),
        proven_order(&f),
        crate::DERIVATION_VERSION,
    )
    .unwrap();
    let root = f.vault();

    // 1. Still-broken document writes nothing.
    {
        let mut account = Account::default();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(&mut store, 8, &root, &unexcluded, &mut account).unwrap();
        pending
            .unreadable(
                Path::new("a.md"),
                "opening a document",
                &std::io::Error::from_raw_os_error(13),
            )
            .unwrap();
        pending.flush().unwrap();
        let generation = pending.store.begin_request().write_generation().unwrap();
        let before = pending.counters.clone();
        pending
            .unreadable(
                Path::new("a.md"),
                "opening a document",
                &std::io::Error::from_raw_os_error(5),
            )
            .unwrap();
        assert!(pending.changes.is_empty() && pending.queued.is_empty());
        pending.flush().unwrap();
        assert_eq!(
            pending.store.begin_request().write_generation().unwrap(),
            generation
        );
        assert_eq!(pending.counters, before);
        assert_broken(pending.store, "a.md");
    }

    // 2. Still-unlistable directory writes nothing.
    {
        let mut account = Account::default();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(&mut store, 8, &root, &unexcluded, &mut account).unwrap();
        pending
            .unlistable(Path::new("locked"), &std::io::Error::from_raw_os_error(13))
            .unwrap();
        pending.flush().unwrap();
        let generation = pending.store.begin_request().write_generation().unwrap();
        let counters = pending.counters.clone();
        let findings = findings_at(pending.store, "locked");
        assert_eq!(findings.len(), 1);
        pending
            .unlistable(Path::new("locked"), &std::io::Error::from_raw_os_error(5))
            .unwrap();
        assert!(pending.changes.is_empty() && pending.queued.is_empty());
        pending.flush().unwrap();
        assert_eq!(
            pending.store.begin_request().write_generation().unwrap(),
            generation
        );
        assert_eq!(pending.counters, counters);
        assert_eq!(findings_at(pending.store, "locked"), findings);
    }

    // 3. Unopenable refused spelling is quarantined by spelling with no document row.
    {
        let f = Fixture::watcherless("unopenable-spelling");
        let mut store = Store::open(
            f.root.join("broken.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        let mut account = Account::default();
        let root = f.vault();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(&mut store, 8, &root, &unexcluded, &mut account).unwrap();
        pending
            .unreadable(
                Path::new("bad\\name.md"),
                "opening a document",
                &std::io::Error::from_raw_os_error(13),
            )
            .unwrap();
        assert!(pending.changes.is_empty());
        assert_eq!(pending.queued.len(), 1);
        assert_eq!(pending.queued[0].cause.decided(), Decided::BySpelling);
        pending.flush().unwrap();
        assert_eq!(finding_total(&mut store), 1);
        assert!(stored_paths(&mut store).is_empty());
    }
}

#[test]
fn a_first_attach_marks_an_unreadable_document_broken() {
    let f = Fixture::new("first-broken");
    let path = f.vault().join("a.md");
    fs::write(&path, "# Heading\n\nbody\n").unwrap();
    let denied = norn_fs::deny_document_opens(&path);
    let (ops, name) = f.ops(8);
    let progress = ProgressReporter::disconnected();
    let mut attachment = ops
        .attach(&f.registration(), &progress)
        .expect("a broken document does not refuse attach");
    assert_broken(&mut attachment.store, "a.md");
    assert_eq!(ops.evidence.read().rebuilds_run, 0);
    let before = ops.evidence.read();
    let generation = attachment.store.begin_request().write_generation().unwrap();
    let finding = findings_at(&mut attachment.store, "a.md");
    heal_the_vault(&ops, &name, &mut attachment, &progress);
    let spent = ops.evidence.read().since(before);
    assert_eq!(spent.documents_derived, 0);
    assert_eq!(spent.changesets_applied, 0);
    assert_eq!(spent.findings_written, 0);
    assert_eq!(
        attachment.store.begin_request().write_generation().unwrap(),
        generation
    );
    assert_eq!(findings_at(&mut attachment.store, "a.md"), finding);
    drop(denied);
    heal_the_vault(&ops, &name, &mut attachment, &progress);
    assert!(
        attachment
            .store
            .begin_request()
            .stored_document(&DocumentPath::new("a.md").unwrap())
            .unwrap()
            .unwrap()
            .content_hash
            .is_some()
    );
    assert!(findings_at(&mut attachment.store, "a.md").is_empty());
    ops.detach(&name, attachment);
}

/// **An applier's post-write reread and a case-folded unreadable respelling
/// each mark the document broken without refusing or leaving the old spelling.**
#[test]
fn applier_reread_and_respelling_mark_unreadable_documents_broken() {
    // 1. Applier post-write reread.
    {
        let f = Fixture::watcherless("apply-reread-broken");
        let mut store = Store::open(
            f.root.join("broken.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        let bytes = b"# Heading\n";
        let path = f.vault().join("a.md");
        fs::write(&path, bytes).unwrap();
        heal_from_zero(&mut store, &f.vault(), &Default::default()).unwrap();
        let _denied = norn_fs::deny_document_opens(&path);
        let outcome = commit_plan_changeset(
            &mut store,
            &f.vault(),
            &Default::default(),
            &[PlanEffect {
                path: DocumentPath::new("a.md").unwrap(),
                holds: Some(norn_fs::ContentHash::of(bytes)),
            }],
            IncrementProvenance::Composed,
        )
        .expect("a post-write path failure does not refuse the changeset");
        assert_eq!(outcome.get("documents_upserted"), Some(1));
        assert_broken(&mut store, "a.md");
    }

    // 2. Unreadable respelling retires the old spelling atomically.
    {
        let f = Fixture::watcherless("broken-respelling");
        let root = f.vault();
        let mut store = Store::open(
            f.root.join("broken.sqlite3"),
            StoredPathOrder::AsciiCaseInsensitive,
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        fs::write(root.join("a.md"), "old body\n").unwrap();
        let facts = norn_store::DocumentFacts::new(
            DocumentPath::new("a.md").unwrap(),
            "old-hash",
            "old body\n",
            9,
        );
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(facts)],
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        fs::rename(root.join("a.md"), root.join("A.md")).unwrap();
        let _denied = norn_fs::deny_document_opens(&root.join("A.md"));
        let progress = ProgressReporter::disconnected();
        let mut account = Account::default();
        merge_walk(
            &mut store,
            &root,
            &vec![PathBuf::from(".norn")].into(),
            norn_fs::walk(&root, &[PathBuf::from(".norn")]).unwrap(),
            norn_fs::CaseSensitivity::Insensitive,
            HealScope::Vault,
            ProductionPolicy::new(1, 1).unwrap(),
            &progress.healing(),
            &mut account,
        )
        .unwrap();
        assert_eq!(stored_paths(&mut store), ["A.md"]);
        assert_broken(&mut store, "A.md");
        assert!(
            account.withheld.roots.is_empty(),
            "a broken row accounts for its own name"
        );
    }
}

/// **Rolling heal keeps one spelling finding for an unopenable refused spelling
/// and marks a document broken if it turns unreadable before revisit.**
#[test]
fn rolling_heal_handles_unopenable_refused_spelling_and_revisit_denial() {
    // 1. Unopenable refused spelling is quarantined once.
    {
        let f = Fixture::new("rolling-unopenable-spelling");
        let path = f.vault().join("bad\\name.md");
        fs::write(&path, "body\n").unwrap();
        let (ops, name) = f.ops(1);
        let progress = ProgressReporter::disconnected();
        let mut attachment = ops.attach(&f.registration(), &progress).unwrap();
        attachment.subscription.take();
        let subject = DocumentPath::rendered(Path::new("bad\\name.md"));
        assert_eq!(
            findings_at(&mut attachment.store, subject.as_str()).len(),
            1
        );
        let _denied = norn_fs::deny_document_opens(&path);
        attachment.rolling.due = Instant::now();
        for _ in 0..1000 {
            rolling::slice(&mut attachment, ops.policy).unwrap();
            if attachment.rolling.last_completed.is_some() {
                break;
            }
        }
        assert!(attachment.rolling.last_completed.is_some());
        let findings = findings_at(&mut attachment.store, subject.as_str());
        assert_eq!(
            findings.len(),
            1,
            "a rolling pass filed the spelling twice: {findings:?}"
        );
        assert_eq!(findings[0].kind, "document/path-names-no-document");
        ops.detach(&name, attachment);
    }

    // 2. Rolling revisit marks a document that turned unreadable since healing.
    {
        let f = Fixture::new("rolling-revisit-recovered");
        let path = f.vault().join("a.md");
        fs::write(&path, "body\n").unwrap();
        let (ops, name) = f.ops(1);
        let progress = ProgressReporter::disconnected();
        let failing = norn_fs::deny_document_opens(&path);
        let mut attachment = ops.attach(&f.registration(), &progress).unwrap();
        attachment.subscription.take();
        let broken = findings_at(&mut attachment.store, "a.md");
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].kind, "document/unreadable");
        attachment.rolling.due = Instant::now();
        for _ in 0..1000 {
            rolling::slice(&mut attachment, ops.policy).unwrap();
            if attachment
                .rolling
                .status()
                .pass
                .is_some_and(|pass| pass.phase == norn_wire::RollingHealPhase::Finishing)
            {
                break;
            }
        }
        drop(failing);
        ops.reconcile(
            &name,
            &mut attachment,
            ReconcileWork {
                batch: dirty_batch(f.vault().as_path(), &["a.md"]),
            },
            &progress,
        )
        .unwrap();
        let derived = |store: &mut Store| {
            store
                .begin_request()
                .stored_facts(&DocumentPath::new("a.md").unwrap())
                .unwrap()
                .expect("the name stands")
                .document
                .content_hash
                .is_some()
        };
        assert!(derived(&mut attachment.store));
        let _failing = norn_fs::deny_document_opens(&path);
        for _ in 0..1000 {
            rolling::slice(&mut attachment, ops.policy).unwrap();
            if attachment.rolling.last_completed.is_some() {
                break;
            }
        }
        assert!(attachment.rolling.last_completed.is_some());
        assert!(!derived(&mut attachment.store));
        assert_broken(&mut attachment.store, "a.md");
        let broken = findings_at(&mut attachment.store, "a.md");
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].kind, "document/unreadable");
        ops.detach(&name, attachment);
    }
}

/// **An unlistable directory is withheld and marked across full heal, scoped
/// subtree, dirty descendant, stored-only fact, applier reread, and a document
/// replaced by an unlistable directory, and recovers on scoped relisting.**
#[cfg(unix)]
#[test]
fn unlistable_directory_is_withheld_and_marked_across_heal_scopes() {
    use std::os::unix::fs::PermissionsExt;

    // 1. Full heal with link-health check.
    {
        let f = Fixture::watcherless("directory-full-heal");
        let root = f.vault();
        fs::create_dir(root.join("locked")).unwrap();
        fs::write(
            root.join("locked/inside.md"),
            "# Heading\n\n[[gone]] #tag\n",
        )
        .unwrap();
        fs::write(
            root.join("kept.md"),
            "[path](/locked/gone.md) [[locked/gone.md]] [[inside]]\n",
        )
        .unwrap();
        let mut store = Store::open(
            f.root.join("directory.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        heal_from_zero(&mut store, &root, &Default::default()).unwrap();
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&locked).is_ok() {
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            eprintln!("skipped: this account reads mode-000 directories");
            return;
        }
        let progress = ProgressReporter::disconnected();
        let healed = heal_documents(
            &mut store,
            &root,
            &Default::default(),
            ProductionPolicy::new(8, 2).unwrap(),
            &progress.healing(),
        );
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        healed.expect("one unlistable directory does not refuse the heal");
        let facts = store
            .begin_request()
            .stored_facts(&DocumentPath::new("locked/inside.md").unwrap())
            .unwrap()
            .expect("the name stands");
        assert!(facts.document.content_hash.is_none() && facts.body.is_none());
        assert!(facts.links.is_empty() && facts.headings.is_empty() && facts.tags.is_empty());
        assert!(findings_at(&mut store, "locked/inside.md").is_empty());
        let findings = findings_at(&mut store, "locked");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].kind, "directory/unreadable");
        assert_eq!(findings[0].severity, "error");
        assert!(
            findings[0]
                .detail
                .as_deref()
                .unwrap()
                .contains("Permission denied")
        );
        assert!(
            store
                .begin_request()
                .stored_tombstone(&DocumentPath::new("locked/inside.md").unwrap())
                .unwrap()
                .is_none()
        );
        let broken = findings_at(&mut store, "kept.md");
        assert_eq!(
            broken.len(),
            1,
            "only the suffix link remains broken: {broken:?}"
        );
        assert_eq!(broken[0].target.as_deref(), Some("locked/gone.md"));
    }

    // 2. Scoped subtree, dirty descendant, stored-only fact, applier reread,
    // and known-document-turned-directory scopes, each recovering on relist.
    for scope in ["subtree", "dirty", "fact", "applier", "known"] {
        let f = Fixture::watcherless(&format!("directory-scope-{scope}"));
        let root = f.vault();
        let directory = if scope == "known" {
            "locked.md"
        } else {
            "locked"
        };
        if scope == "known" {
            fs::write(root.join("locked.md"), "formerly a document\n").unwrap();
        } else {
            fs::create_dir(root.join("locked")).unwrap();
            fs::write(
                root.join("locked/inside.md"),
                "# Heading\n\n[[absent]] #tag\n",
            )
            .unwrap();
        }
        fs::write(root.join("kept.md"), "[path](/locked/gone.md)\n").unwrap();
        let order = proven_order(&f);
        let mut store = Store::open(
            f.root.join("directory.sqlite3"),
            order,
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        heal_from_zero(&mut store, &root, &Default::default()).unwrap();
        if scope == "known" {
            fs::remove_file(root.join("locked.md")).unwrap();
            fs::create_dir(root.join("locked.md")).unwrap();
            fs::write(root.join("locked.md/inside.md"), "new child\n").unwrap();
        }
        let locked = root.join(directory);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let progress = ProgressReporter::disconnected();
        let policy = ProductionPolicy::new(8, 2).unwrap();
        let step = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match scope {
            "dirty" => scoped_increment(
                &mut store,
                &root,
                &dirty_path(&root, "locked/inside.md"),
                policy,
                &progress.healing(),
                &Default::default(),
            )
            .unwrap(),
            "subtree" => scoped_increment(
                &mut store,
                &root,
                &dirty_path(&root, "locked"),
                policy,
                &progress.healing(),
                &Default::default(),
            )
            .unwrap(),
            "applier" => {
                commit_plan_changeset(
                    &mut store,
                    &root,
                    &Default::default(),
                    &[PlanEffect {
                        path: DocumentPath::new("locked/inside.md").unwrap(),
                        holds: Some(norn_fs::ContentHash::of(b"# Heading\n\n[[absent]] #tag\n")),
                    }],
                    IncrementProvenance::Composed,
                )
                .unwrap();
            }
            "fact" => {
                let source = norn_fs::Vault::open(&root, &[]).unwrap();
                let fact = source.fact(Path::new("locked/inside.md")).unwrap();
                let mut account = Account::default();
                let unexcluded = norn_fs::ExclusionSpec::default();
                let mut pending = Pending::new(&mut store, 8, &root, &unexcluded, &mut account).unwrap();
                pending
                    .unreadable_fact(
                        match &fact {
                            norn_fs::WalkFact::Unreadable(fact) => fact,
                            other => panic!("expected unreadable folder: {other:?}"),
                        },
                        None,
                    )
                    .unwrap();
                pending.flush().unwrap();
            }
            "known" => {
                heal_documents(&mut store, &root, &Default::default(), policy, &progress.healing()).unwrap();
            }
            _ => unreachable!(),
        }));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if let Err(payload) = step {
            std::panic::resume_unwind(payload);
        }

        let findings = findings_at(&mut store, directory);
        assert_eq!(findings.len(), 1, "{scope}: {findings:?}");
        assert_eq!(findings[0].kind, "directory/unreadable");
        if scope == "known" {
            assert!(
                store
                    .begin_request()
                    .stored_document(&DocumentPath::new(directory).unwrap())
                    .unwrap()
                    .is_none()
            );
        } else {
            let held = store
                .begin_request()
                .stored_facts(&DocumentPath::new("locked/inside.md").unwrap())
                .unwrap()
                .expect("the name is held");
            assert!(held.document.content_hash.is_none() && held.body.is_none());
            assert!(findings_at(&mut store, "locked/inside.md").is_empty());
            assert!(
                store
                    .begin_request()
                    .stored_tombstone(&DocumentPath::new("locked/inside.md").unwrap())
                    .unwrap()
                    .is_none()
            );
        }

        // A scoped listing once readable again ends the mark and converges on oracle.
        scoped_increment(
            &mut store,
            &root,
            &dirty_path(&root, directory),
            policy,
            &progress.healing(),
            &Default::default(),
        )
        .unwrap();
        assert!(findings_at(&mut store, directory).is_empty());
        if scope != "known" {
            assert!(
                store
                    .begin_request()
                    .stored_document(&DocumentPath::new("locked/inside.md").unwrap())
                    .unwrap()
                    .unwrap()
                    .content_hash
                    .is_some()
            );
        }
        let mut oracle = Store::open(
            f.root.join("directory-oracle.sqlite3"),
            order,
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        heal_from_zero(&mut oracle, &root, &Default::default()).unwrap();
        norn_testkit::equivalence::StoreProjection::read(&mut store)
            .unwrap()
            .assert_equivalent(
                &norn_testkit::equivalence::StoreProjection::read(&mut oracle).unwrap(),
                &format!("directory recovery at identical bytes ({scope})"),
            );
    }
}

/// Writes a file beneath the directory step 1 marked, and holds the build until
/// the watcher has accepted that fact, so a later chunk boundary takes it.
struct WriteBeneathAfterNames {
    file: PathBuf,
    account: Arc<crate::JobEvidence>,
}

impl crate::LoadingProbe for WriteBeneathAfterNames {
    fn at(&self, boundary: crate::LoadingBoundary) {
        if boundary != crate::LoadingBoundary::StepComplete(norn_store::Step::Names) {
            return;
        }
        let before = self.account.read().build_facts_recorded;
        fs::write(&self.file, "# Rewritten beneath the mark\n").unwrap();
        norn_testkit::wait::wait_until(
            "the fact beneath the marked directory",
            lease_budget(),
            || {
                if self.account.read().build_facts_recorded > before {
                    norn_testkit::wait::Observed::Met(())
                } else {
                    norn_testkit::wait::Observed::pending("not yet accepted")
                }
            },
        )
        .unwrap();
    }
}

/// A from-zero build over this tree under the same denial holds no row beneath
/// the marked directory, so a requeued file beneath it derives nothing while
/// the mark stands: no listing of the directory took place.
#[test]
fn a_requeued_file_beneath_a_directory_marked_at_first_build_derives_nothing() {
    const CHILD: &str = "NORN_469_BENEATH_MARK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = crate::child_gate::output_of_test_binary(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "production::tests::broken_documents::a_requeued_file_beneath_a_directory_marked_at_first_build_derives_nothing",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("NORN_FS_WALK_ARMED_STAGES", "list=denied")
                .env("NORN_FS_WALK_LIST_AT", "locked"),
        )
        .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let f = Fixture::new("directory-mark-requeue");
    fs::create_dir(f.vault().join("locked")).unwrap();
    fs::write(f.vault().join("locked/inside.md"), "# Held\n").unwrap();
    fs::write(f.vault().join("kept.md"), "kept\n").unwrap();
    norn_fs::watch::settle_prior_changes(f.root.root(), Duration::from_secs(10)).unwrap();
    let (ops, name) = f.ops(8);
    let probe = WriteBeneathAfterNames {
        file: f.vault().join("locked/inside.md"),
        account: ops.account(),
    };
    let ops = ops.with_loading_probe(Arc::new(probe));
    let mut attachment = ops
        .attach(&f.registration(), &ProgressReporter::disconnected())
        .expect("an unlistable directory does not refuse attach");
    assert_eq!(ops.evidence.read().rebuilds_run, 0);
    let spent = ops.evidence.read();
    assert!(spent.requeued_roots >= 1, "the build takes the fact");
    assert_eq!(
        spent.requeued_documents, 0,
        "a root beneath the mark derives nothing"
    );
    let findings = findings_at(&mut attachment.store, "locked");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].kind, "directory/unreadable");
    assert!(findings_at(&mut attachment.store, "locked/inside.md").is_empty());
    assert_eq!(stored_paths(&mut attachment.store), ["kept.md"]);
    ops.detach(&name, attachment);
}

#[cfg(unix)]
#[test]
fn marking_a_directory_leaves_its_readable_case_twin_untouched() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::watcherless("unlistable-case-twin");
    let root = f.vault();
    if !norn_testkit::churn::runs_where_the_volume_tells_case_apart(
        norn_testkit::churn::folding(&root).unwrap(),
        "unlistable case twins",
    ) {
        return;
    }
    fs::create_dir(root.join("Locked")).unwrap();
    fs::create_dir(root.join("locked")).unwrap();
    fs::write(root.join("Locked/inside.md"), "unread later\n").unwrap();
    fs::write(root.join("locked/b.md"), "# Heading\n\n#tag [[nowhere]]\n").unwrap();
    let mut store = Store::open(
        f.root.join("twins.sqlite3"),
        proven_order(&f),
        crate::DERIVATION_VERSION,
    )
    .unwrap();
    heal_from_zero(&mut store, &root, &Default::default()).unwrap();

    let locked = root.join("Locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&locked).is_ok() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("skipped: this account reads mode-000 directories");
        return;
    }

    let sibling = DocumentPath::new("locked/b.md").unwrap();
    let before = store.begin_request().stored_facts(&sibling).unwrap();
    let findings = findings_at(&mut store, sibling.as_str());
    let progress = ProgressReporter::disconnected();

    let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for pass in 0..2 {
            let generation = store.begin_request().write_generation().unwrap();
            heal_documents(
                &mut store,
                &root,
                &Default::default(),
                ProductionPolicy::new(8, 2).unwrap(),
                &progress.healing(),
            )
            .unwrap();
            assert_eq!(
                store.begin_request().stored_facts(&sibling).unwrap(),
                before,
                "the readable sibling's bytes remain known"
            );
            assert_eq!(findings_at(&mut store, sibling.as_str()), findings);
            if pass == 1 {
                assert_eq!(
                    store.begin_request().write_generation().unwrap(),
                    generation,
                    "the still-denied directory writes nothing"
                );
            }
            assert_eq!(
                findings_at(&mut store, "Locked")[0].kind,
                "directory/unreadable"
            );
            assert!(
                store
                    .begin_request()
                    .stored_document(&DocumentPath::new("Locked/inside.md").unwrap())
                    .unwrap()
                    .unwrap()
                    .content_hash
                    .is_none()
            );
        }
    }));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if let Err(payload) = checked {
        std::panic::resume_unwind(payload);
    }
}

/// **The content step handles unreadable files, newly unlistable directories,
/// and named documents replaced by unlistable directories.**
#[test]
fn content_step_handles_unreadable_files_and_unlistable_directories() {
    // 1. A broken content open finishes without queuing structure for that file.
    {
        let f = Fixture::watcherless("content-open-broken");
        for path in ["a.md", "b.md"] {
            fs::write(f.vault().join(path), "# Heading\n[[missing]] #tag\n").unwrap();
        }
        let mut store = Store::open(
            f.root.join("steps.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        let paths: Vec<_> = ["a.md", "b.md"]
            .map(|p| DocumentPath::new(p).unwrap())
            .into();
        store.defer_link_health().unwrap();
        store.begin_steps().unwrap();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                paths.iter().cloned().map(|path| Change::Named { path }),
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        store.finish_step(norn_store::Step::Names).unwrap();
        let _denied = norn_fs::deny_document_opens(&f.vault().join("a.md"));
        let (ops, _) = f.ops(2);
        let source = norn_fs::Vault::open(&f.vault(), &[]).unwrap();
        let root = f.vault();
        let mut account = Account::default();
        let mut group = store.step_group().unwrap();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(group.store(), 2, &root, &unexcluded, &mut account).unwrap();
        loading::steps::content_chunk(&ops, &mut pending, &source, &paths).unwrap();
        pending.flush().unwrap();
        drop(pending);
        group.commit().unwrap();
        assert_broken(&mut store, "a.md");
        assert!(store.begin_request().content_page(2).unwrap().is_empty());
        let rows = store.begin_request().structure_page(2).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].facts.path.as_str(), "b.md");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        // 2. A directory step 1 listed that step 2 cannot list marks the
        // directory and leaves descendants names-only with no tombstones.
        {
            let f = Fixture::watcherless("content-open-unlistable");
            fs::create_dir(f.vault().join("locked")).unwrap();
            for path in ["locked/a.md", "locked/b.md"] {
                fs::write(f.vault().join(path), "# Heading\n[[missing]] #tag\n").unwrap();
            }
            let mut store = Store::open(
                f.root.join("steps.sqlite3"),
                proven_order(&f),
                crate::DERIVATION_VERSION,
            )
            .unwrap();
            let paths: Vec<_> = ["locked/a.md", "locked/b.md"]
                .map(|p| DocumentPath::new(p).unwrap())
                .into();
            store.defer_link_health().unwrap();
            store.begin_steps().unwrap();
            store
                .begin_request()
                .apply_increment(
                    IncrementProvenance::Derived,
                    paths.iter().cloned().map(|path| Change::Named { path }),
                    &[],
                    &ContentModel::none(),
                )
                .unwrap();
            store.finish_step(norn_store::Step::Names).unwrap();
            let locked = f.vault().join("locked");
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            if fs::read_dir(&locked).is_ok() {
                fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
                eprintln!("skipped: this account reads mode-000 directories");
                return;
            }
            let (ops, _) = f.ops(2);
            let source = norn_fs::Vault::open(&f.vault(), &[]).unwrap();
            let mut account = Account::default();
            let mut group = store.step_group().unwrap();
            let root = f.vault();
            let unexcluded = norn_fs::ExclusionSpec::default();
            let mut pending = Pending::new(group.store(), 2, &root, &unexcluded, &mut account).unwrap();
            let chunk = loading::steps::content_chunk(&ops, &mut pending, &source, &paths);
            if chunk.is_ok() {
                pending.flush().unwrap();
            }
            drop(pending);
            group.commit().unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            chunk.unwrap();
            assert!(store.begin_request().content_page(2).unwrap().is_empty());
            assert!(store.begin_request().structure_page(2).unwrap().is_empty());
            assert!(
                store
                    .begin_request()
                    .unreadable_directory_stands(&DocumentPath::new("locked").unwrap())
                    .unwrap()
            );
            for path in &paths {
                let facts = store.begin_request().stored_facts(path).unwrap().unwrap();
                assert!(facts.body.is_none());
                assert!(facts.links.is_empty());
                assert!(facts.headings.is_empty());
                assert!(store.begin_request().stored_tombstone(path).unwrap().is_none());
            }
        }

        // 3. A named document that became an unlistable directory is withdrawn
        // with no tombstone and marked as an unreadable directory.
        {
            let f = Fixture::watcherless("named-turned-directory");
            for path in ["a.md", "b.md"] {
                fs::write(f.vault().join(path), "# Heading\n").unwrap();
            }
            let mut store = Store::open(
                f.root.join("steps.sqlite3"),
                proven_order(&f),
                crate::DERIVATION_VERSION,
            )
            .unwrap();
            let paths: Vec<_> = ["a.md", "b.md"]
                .map(|p| DocumentPath::new(p).unwrap())
                .into();
            store.defer_link_health().unwrap();
            store.begin_steps().unwrap();
            store
                .begin_request()
                .apply_increment(
                    IncrementProvenance::Derived,
                    paths.iter().cloned().map(|path| Change::Named { path }),
                    &[],
                    &ContentModel::none(),
                )
                .unwrap();
            store.finish_step(norn_store::Step::Names).unwrap();
            let turned = f.vault().join("a.md");
            fs::remove_file(&turned).unwrap();
            fs::create_dir(&turned).unwrap();
            fs::write(turned.join("inside.md"), "# Inside\n").unwrap();
            fs::set_permissions(&turned, fs::Permissions::from_mode(0o000)).unwrap();
            let (ops, _) = f.ops(4);
            let source = norn_fs::Vault::open(&f.vault(), &[]).unwrap();
            let root = f.vault();
            let mut account = Account::default();
            let mut group = store.step_group().unwrap();
            let unexcluded = norn_fs::ExclusionSpec::default();
            let mut pending = Pending::new(group.store(), 4, &root, &unexcluded, &mut account).unwrap();
            loading::steps::content_chunk(&ops, &mut pending, &source, &paths).unwrap();
            pending.flush().unwrap();
            drop(pending);
            group.commit().unwrap();
            fs::set_permissions(&turned, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                store.begin_request().content_page(4).unwrap().is_empty(),
                "the content step pages a name it can never settle"
            );
            assert!(
                store.begin_request().stored_facts(&paths[0]).unwrap().is_none(),
                "the withdrawn name still stands"
            );
            assert!(store.begin_request().stored_tombstone(&paths[0]).unwrap().is_none());
            assert!(
                store
                    .begin_request()
                    .unreadable_directory_stands(&paths[0])
                    .unwrap()
            );
        }
    }
}

/// **Step flushes combine content rows with changes, clear findings beneath a
/// co-flushed directory mark (both derived and withdrawn), and allow
/// findings-only flushes outside a step group.**
#[test]
fn step_flush_combines_content_changes_marks_and_findings() {
    // 1. Flush holding both content rows and a change writes both.
    {
        let f = Fixture::watcherless("content-beside-a-change");
        for path in ["a.md", "b.md"] {
            fs::write(f.vault().join(path), "# Heading\n[[missing]] #tag\n").unwrap();
        }
        let mut store = Store::open(
            f.root.join("steps.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        let paths: Vec<_> = ["a.md", "b.md"]
            .map(|p| DocumentPath::new(p).unwrap())
            .into();
        store.defer_link_health().unwrap();
        store.begin_steps().unwrap();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                paths.iter().cloned().map(|path| Change::Named { path }),
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        store.finish_step(norn_store::Step::Names).unwrap();
        let (ops, _) = f.ops(4);
        let source = norn_fs::Vault::open(&f.vault(), &[]).unwrap();
        let root = f.vault();
        let mut account = Account::default();
        let mut group = store.step_group().unwrap();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(group.store(), 4, &root, &unexcluded, &mut account).unwrap();
        loading::steps::content_chunk(&ops, &mut pending, &source, &paths[..1]).unwrap();
        pending
            .unreadable(
                Path::new("b.md"),
                "opening a document",
                &std::io::Error::from_raw_os_error(13),
            )
            .unwrap();
        pending.flush().unwrap();
        drop(pending);
        group.commit().unwrap();
        assert_broken(&mut store, "b.md");
        assert!(
            store.begin_request().content_page(2).unwrap().is_empty(),
            "a queued content row was dropped"
        );
        let rows = store.begin_request().structure_page(2).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].facts.path.as_str(), "a.md");
    }

    // 2. A directory mark filed beside content (or a withdrawn undecodable
    // document) beneath it ends those findings in the same flush.
    for (label, bytes) in [
        ("mark-beside-content", b"---\nbad: [\n---\nbody\n".as_slice()),
        ("mark-beside-withdrawn", b"\xff\xfe\x00bad".as_slice()),
    ] {
        let f = Fixture::watcherless(label);
        fs::create_dir(f.vault().join("dir")).unwrap();
        fs::write(f.vault().join("dir/a.md"), bytes).unwrap();
        let mut store = Store::open(
            f.root.join("steps.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        let paths: Vec<_> = ["dir/a.md"].map(|p| DocumentPath::new(p).unwrap()).into();
        store.defer_link_health().unwrap();
        store.begin_steps().unwrap();
        store
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                paths.iter().cloned().map(|path| Change::Named { path }),
                &[],
                &ContentModel::none(),
            )
            .unwrap();
        store.finish_step(norn_store::Step::Names).unwrap();
        let (ops, _) = f.ops(4);
        let source = norn_fs::Vault::open(&f.vault(), &[]).unwrap();
        let root = f.vault();
        let mut account = Account::default();
        let mut group = store.step_group().unwrap();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(group.store(), 4, &root, &unexcluded, &mut account).unwrap();
        loading::steps::content_chunk(&ops, &mut pending, &source, &paths).unwrap();
        pending
            .unlistable(Path::new("dir"), &std::io::Error::from_raw_os_error(13))
            .unwrap();
        pending.flush().unwrap();
        drop(pending);
        group.commit().unwrap();
        assert!(store.begin_request().content_page(2).unwrap().is_empty());
        let filed: Vec<String> = norn_db::open_read_only(store.path())
            .adopted
            .unwrap()
            .connection()
            .prepare("SELECT kind FROM findings WHERE path = 'dir/a.md'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            filed.is_empty(),
            "{label}: a finding beneath the mark survived it: {filed:?}"
        );
    }

    // 3. Findings-only flush outside a step group takes the increment path.
    {
        let f = Fixture::watcherless("findings-only-construction");
        let mut store = Store::open(
            f.root.join("steps.sqlite3"),
            proven_order(&f),
            crate::DERIVATION_VERSION,
        )
        .unwrap();
        store.defer_link_health().unwrap();
        store.begin_steps().unwrap();
        store.finish_step(norn_store::Step::Names).unwrap();
        let root = f.vault();
        let mut account = Account::default();
        let unexcluded = norn_fs::ExclusionSpec::default();
        let mut pending = Pending::new(&mut store, 2, &root, &unexcluded, &mut account).unwrap();
        pending.file(
            plan_quarantine(Path::new("..md"), document_path(Path::new("..md")).unwrap_err()),
            None,
        );
        pending.flush().unwrap();
    }
}
