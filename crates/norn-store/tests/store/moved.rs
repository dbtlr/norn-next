//! The bounded reads Layer 5C move-following consumes.

use norn_store::{
    Change, ContentModel, IncrementProvenance, Provenance, Snapshot, Store, StoredPathOrder,
};

use crate::common::{Scratch, document, path, write_documents};

/// Record deaths through the same changeset seam that maintains their keys.
fn deaths(store: &mut Store, entries: &[(&str, Provenance)]) {
    store
        .begin_request()
        .apply_increment(
            IncrementProvenance::Derived,
            entries.iter().map(|(at, provenance)| Change::Death {
                path: path(at),
                provenance: *provenance,
            }),
            &[],
            &ContentModel::none(),
        )
        .expect("recording deaths");
}

fn snapshot(store: &Store) -> Snapshot {
    std::sync::Arc::new(store.open_reader().reader.expect("a reader"))
        .try_take()
        .expect("an idle reader")
        .establish()
        .expect("a snapshot")
}

/// Suffix tombstones carry hash/provenance, stop at two, share one comparison
/// key on every root, and tie-break in path order (including `.md` dual ranges).
#[test]
fn tombstones_by_suffix_bounds_case_and_tie_order() {
    let scratch = Scratch::new("moved-suffix");
    let mut store = scratch.open();
    write_documents(
        &mut store.begin_request(),
        &[document("old/target.md", "hash-target", "body\n")],
    );
    deaths(&mut store, &[("old/target.md", Provenance::WatcherRemoval)]);
    let read = snapshot(&store);
    let found = read.tombstones_by_suffix("target").expect("suffix deaths");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, path("old/target.md"));
    assert_eq!(found[0].last_content_hash.as_deref(), Some("hash-target"));
    assert_eq!(found[0].provenance, Provenance::WatcherRemoval);
    assert!(read.tombstones_by_suffix("absent").unwrap().is_empty());
    drop(read);
    deaths(
        &mut store,
        &[
            ("two/target.md", Provenance::HealPrune),
            ("three/target.md", Provenance::PlanDelete),
        ],
    );
    assert_eq!(
        snapshot(&store)
            .tombstones_by_suffix("target")
            .unwrap()
            .len(),
        2
    );

    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let scratch = Scratch::new("moved-root-key");
        let mut store = scratch.open_under(order);
        deaths(&mut store, &[("Old/Target.md", Provenance::PlanDelete)]);
        let read = snapshot(&store);
        assert_eq!(read.tombstones_by_suffix("Target").unwrap().len(), 1);
        assert_eq!(read.tombstones_by_suffix("target").unwrap().len(), 1);
    }

    for (order, spellings, named) in [
        (
            StoredPathOrder::Sensitive,
            ["x/target.md", "x/target.MD", "x/target.Md"],
            ["x/target.MD", "x/target.Md"],
        ),
        (
            StoredPathOrder::AsciiCaseInsensitive,
            ["x/target.md", "x/TARGET.md", "x/Target.md"],
            ["x/TARGET.md", "x/Target.md"],
        ),
    ] {
        for reversed in [false, true] {
            let scratch = Scratch::new("moved-suffix-ties");
            let mut store = scratch.open_under(order);
            let mut entries: Vec<(&str, Provenance)> = spellings
                .iter()
                .map(|at| (*at, Provenance::PlanDelete))
                .collect();
            if reversed {
                entries.reverse();
            }
            deaths(&mut store, &entries);
            let found: Vec<_> = snapshot(&store)
                .tombstones_by_suffix("target")
                .unwrap()
                .into_iter()
                .map(|death| death.path)
                .collect();
            assert_eq!(found, named.map(path).to_vec());
        }
    }
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        for reversed in [false, true] {
            let scratch = Scratch::new("moved-two-reduction-ties");
            let mut store = scratch.open_under(order);
            let mut entries = [
                ("z/a.md.md", Provenance::PlanDelete),
                ("y/a.md.md", Provenance::PlanDelete),
                ("x/a.md", Provenance::PlanDelete),
                ("w/a.md.md", Provenance::PlanDelete),
                ("v/a.md", Provenance::PlanDelete),
            ];
            if reversed {
                entries.reverse();
            }
            deaths(&mut store, &entries);
            let found: Vec<_> = snapshot(&store)
                .tombstones_by_suffix("a.md")
                .unwrap()
                .into_iter()
                .map(|death| death.path)
                .collect();
            assert_eq!(found, vec![path("v/a.md"), path("x/a.md")]);
        }
    }
}

/// Exact-path tombstone reads return one or none, fold comparison-equivalent
/// paths in path order, and ignore other extensions.
#[test]
fn tombstone_at_path_case_and_tie_order() {
    let scratch = Scratch::new("moved-exact");
    let mut store = scratch.open();
    deaths(&mut store, &[("Old/Target.md", Provenance::HealPrune)]);
    let read = snapshot(&store);
    let found = read.tombstone_at_path(&path("Old/Target.md")).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, path("Old/Target.md"));
    assert_eq!(found[0].provenance, Provenance::HealPrune);
    assert_eq!(found[0].last_content_hash, None);
    assert_eq!(
        read.tombstone_at_path(&path("absent.md")).unwrap(),
        Vec::new()
    );
    assert_eq!(
        read.tombstone_at_path(&path("old/target.md"))
            .unwrap()
            .into_iter()
            .map(|death| death.path)
            .collect::<Vec<_>>(),
        vec![path("Old/Target.md")]
    );

    let scratch = Scratch::new("moved-folded-exact");
    let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
    deaths(
        &mut store,
        &[
            ("Old/Target.md", Provenance::PlanDelete),
            ("Old/Target.txt", Provenance::PlanDelete),
        ],
    );
    let read = snapshot(&store);
    for spelling in ["old/target.md", "OLD/TARGET.MD"] {
        let found = read.tombstone_at_path(&path(spelling)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, path("Old/Target.md"));
    }
    assert!(
        read.tombstone_at_path(&path("absent.md"))
            .unwrap()
            .is_empty()
    );
    drop(read);
    for reversed in [false, true] {
        let scratch = Scratch::new("moved-folded-exact-ties");
        let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
        deaths(&mut store, &[("x/TARGET.md", Provenance::Quarantine)]);
        let mut entries = [
            ("x/Target.md", Provenance::PlanDelete),
            ("x/target.md", Provenance::WatcherRemoval),
            ("x/target.MD", Provenance::HealPrune),
        ];
        if reversed {
            entries.reverse();
        }
        deaths(&mut store, &entries);
        let found: Vec<_> = snapshot(&store)
            .tombstone_at_path(&path("x/TARGET.MD"))
            .unwrap()
            .into_iter()
            .map(|death| death.path)
            .collect();
        assert_eq!(found, vec![path("x/Target.md"), path("x/target.MD")]);
    }
}

/// Partial indexes exclude quarantine deaths and sibling extensions from both
/// suffix and comparison-path seeks.
#[test]
fn quarantine_and_sibling_extensions_do_not_grow_tombstone_seeks() {
    let suffix_steps = |order: StoredPathOrder, quarantined: usize| {
        let scratch = Scratch::new("moved-quarantine-cost");
        let mut store = scratch.open_under(order);
        let spellings: Vec<String> = (0..quarantined)
            .map(|at| format!("q/{at:04}/target.md"))
            .collect();
        let mut entries: Vec<(&str, Provenance)> = spellings
            .iter()
            .map(|at| (at.as_str(), Provenance::Quarantine))
            .collect();
        entries.push(("zzz/target.md", Provenance::PlanDelete));
        deaths(&mut store, &entries);
        let read = snapshot(&store);
        assert_eq!(read.tombstones_by_suffix("target").unwrap().len(), 1);
        read.counters()
            .readings()
            .find(|(name, _)| *name == "vm_steps")
            .map(|(_, value)| value)
            .unwrap()
    };
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        assert_eq!(
            suffix_steps(order, 3),
            suffix_steps(order, 120),
            "{order:?}"
        );
    }

    let sibling_steps = |siblings: usize| {
        let scratch = Scratch::new("moved-folded-exact-cost");
        let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
        let spellings: Vec<String> = (0..siblings)
            .map(|at| format!("x/target.e{at:04}"))
            .collect();
        let mut entries: Vec<(&str, Provenance)> = spellings
            .iter()
            .map(|at| (at.as_str(), Provenance::PlanDelete))
            .collect();
        entries.push(("x/Target.md", Provenance::PlanDelete));
        deaths(&mut store, &entries);
        let read = snapshot(&store);
        assert_eq!(
            read.tombstone_at_path(&path("X/TARGET.md")).unwrap().len(),
            1
        );
        read.counters()
            .readings()
            .find(|(name, _)| *name == "vm_steps")
            .map(|(_, value)| value)
            .unwrap()
    };
    assert_eq!(sibling_steps(3), sibling_steps(120));

    let path_quarantine_steps = |quarantined: usize| {
        let scratch = Scratch::new("moved-folded-exact-quarantine-cost");
        let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
        let spellings: Vec<String> = (1..=quarantined)
            .map(|mask| {
                let mut letter = 0;
                "x/target.md"
                    .chars()
                    .map(|c| {
                        if !c.is_ascii_alphabetic() {
                            return c;
                        }
                        letter += 1;
                        if mask & (1 << (letter - 1)) == 0 {
                            c
                        } else {
                            c.to_ascii_uppercase()
                        }
                    })
                    .collect()
            })
            .collect();
        let mut entries: Vec<(&str, Provenance)> = spellings
            .iter()
            .map(|at| (at.as_str(), Provenance::Quarantine))
            .collect();
        entries.push(("x/target.md", Provenance::PlanDelete));
        deaths(&mut store, &entries);
        let read = snapshot(&store);
        let found = read.tombstone_at_path(&path("X/TARGET.MD")).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, path("x/target.md"));
        read.counters()
            .readings()
            .find(|(name, _)| *name == "vm_steps")
            .map(|(_, value)| value)
            .unwrap()
    };
    assert_eq!(path_quarantine_steps(3), path_quarantine_steps(80));
}

/// A case-variant Markdown link finds its recorded death through the
/// same complete-path comparison key as the indexed document.
#[test]
fn a_case_variant_markdown_link_finds_its_tombstone_by_comparison_key() {
    use crate::health::{body_of, derived};
    use norn_wire::FindingKind;

    let scratch = Scratch::new("moved-folding-markdown");
    let mut store = scratch.open_under(StoredPathOrder::AsciiCaseInsensitive);
    let target = derived("notes/a.md", "moved bytes\n");
    let hash = target.content_hash.clone();
    write_documents(
        &mut store.begin_request(),
        &[
            target,
            derived("src/h.md", &body_of(&["[x](../Notes/A.md)", "[[Notes/A]]"])),
        ],
    );
    let judged = |store: &mut Store| -> Vec<Option<FindingKind>> {
        let findings = store
            .begin_request()
            .judge_link_health(&[path("src/h.md")], &ContentModel::none())
            .expect("judging links");
        let mut kinds = vec![None, None];
        for finding in findings {
            kinds[finding.ordinal.expect("a link finding") as usize] = Some(finding.kind);
        }
        kinds
    };
    assert_eq!(
        judged(&mut store),
        vec![None, None],
        "both links resolve live"
    );
    deaths(&mut store, &[("notes/a.md", Provenance::WatcherRemoval)]);
    write_documents(
        &mut store.begin_request(),
        &[document("archive/a.md", &hash, "moved bytes\n")],
    );
    assert_eq!(
        judged(&mut store),
        vec![Some(FindingKind::Broken), Some(FindingKind::Broken)],
        "both links break"
    );
    let read = snapshot(&store);
    let by_suffix = read.tombstones_by_suffix("Notes/A").expect("suffix death");
    assert_eq!(by_suffix.len(), 1);
    let exact = read
        .tombstone_at_path(&path("Notes/A.md"))
        .expect("exact death");
    assert_eq!(exact, by_suffix);
    assert_eq!(exact[0].path, path("notes/a.md"));
    assert_eq!(exact[0].last_content_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(
        read.live_holders(
            exact[0]
                .last_content_hash
                .as_deref()
                .expect("recorded hash")
        )
        .expect("holders"),
        vec![path("archive/a.md")]
    );
}

/// Redeath preserves recorded hash/keys, and quarantine stays unseen even after redeath.
#[test]
fn redeath_preserves_hash_and_quarantine_stays_unseen() {
    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let scratch = Scratch::new("moved-redeath");
        let mut store = scratch.open_under(order);
        write_documents(
            &mut store.begin_request(),
            &[document("Old/Target.md", "first-hash", "body\n")],
        );
        deaths(&mut store, &[("Old/Target.md", Provenance::WatcherRemoval)]);
        deaths(&mut store, &[("Old/Target.md", Provenance::HealPrune)]);
        let read = snapshot(&store);
        let suffix = read.tombstones_by_suffix("Target").unwrap();
        let exact = read.tombstone_at_path(&path("Old/Target.md")).unwrap();
        assert_eq!(suffix, exact);
        assert_eq!(exact[0].last_content_hash.as_deref(), Some("first-hash"));
        assert_eq!(exact[0].provenance, Provenance::HealPrune);
    }

    let scratch = Scratch::new("moved-quarantine");
    let mut store = scratch.open();
    deaths(
        &mut store,
        &[
            ("kept/target.md", Provenance::Quarantine),
            ("old/target.md", Provenance::PlanDelete),
        ],
    );
    let read = snapshot(&store);
    assert_eq!(
        read.tombstones_by_suffix("target")
            .unwrap()
            .iter()
            .map(|death| death.path.clone())
            .collect::<Vec<_>>(),
        vec![path("old/target.md")]
    );
    assert_eq!(
        read.tombstone_at_path(&path("kept/target.md")).unwrap(),
        Vec::new()
    );
    drop(read);
    deaths(&mut store, &[("old/target.md", Provenance::Quarantine)]);
    let read = snapshot(&store);
    assert!(read.tombstones_by_suffix("target").unwrap().is_empty());
    assert_eq!(
        read.tombstone_at_path(&path("old/target.md")).unwrap(),
        Vec::new()
    );
}

/// The emitted statement is the statement judged by each index bar.
fn plan_of(
    plans: &[norn_store::MovedPlan],
    statement: norn_store::MovedStatement,
) -> norn_testkit::explain::QueryPlan {
    use norn_testkit::explain::{PlanRow, QueryPlan};
    assert_eq!(plans.len(), 1);
    let emitted = &plans[0];
    assert_eq!(
        emitted.statement,
        norn_store::ReadStatement::Moved(statement)
    );
    QueryPlan::new(
        emitted.plan.sql.clone(),
        emitted
            .plan
            .steps
            .iter()
            .map(|step| PlanRow::new(step.id, step.parent, step.detail.clone()))
            .collect(),
    )
}

/// Each seek uses its declared index, without scans, automatic indexes or sorts.
fn judge_seek(plan: &norn_testkit::explain::QueryPlan, table: &str, index: &str) {
    plan.assert_no_full_scan();
    plan.assert_no_temp_btree();
    assert!(plan.rows().iter().all(|row| !row.uses_automatic_index()));
    crate::find::rows_of(plan, table)
        .assert_searches_through(table, norn_testkit::explain::Access::Index(index));
}

/// Every moved statement carries a bar and seeks its declared partial/hash index
/// without scans, sorts, or automatic indexes.
#[test]
fn moved_statement_bars_and_index_plans() {
    use norn_store::{MOVED_STATEMENTS, MovedStatement};
    let mut slots: Vec<usize> = MovedStatement::all()
        .into_iter()
        .map(MovedStatement::slot)
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, (0..MOVED_STATEMENTS).collect::<Vec<_>>());
    for (slot, statement) in MovedStatement::all().into_iter().enumerate() {
        assert_eq!(statement.slot(), slot);
    }

    for order in [
        StoredPathOrder::Sensitive,
        StoredPathOrder::AsciiCaseInsensitive,
    ] {
        let scratch = Scratch::new("moved-plans");
        let mut store = scratch.open_under(order);
        write_documents(
            &mut store.begin_request(),
            &[document("holder.md", "shared-hash", "body\n")],
        );
        deaths(
            &mut store,
            &[
                ("old/Target.md", Provenance::HealPrune),
                ("old/Target.md.md", Provenance::PlanDelete),
            ],
        );
        let read = snapshot(&store);
        for target in ["Target", "Target.md"] {
            let plans = read.tombstones_by_suffix_plans(target).unwrap();
            let plan = plan_of(&plans, MovedStatement::TombstonesBySuffix);
            judge_seek(&plan, "tombstones", "tombstones_suffix_key");
            assert!(
                plan.rows()
                    .iter()
                    .all(|r| !r.detail.contains("tombstones_path_key"))
            );
            assert!(
                !plans[0]
                    .plan
                    .reads
                    .iter()
                    .any(|c| c.table == "tombstones" && c.column == "path_key")
            );
        }
        let path_plans = read
            .tombstone_at_path_plans(&path("old/Target.md"))
            .unwrap();
        let path_plan = plan_of(&path_plans, MovedStatement::TombstoneAtPath);
        judge_seek(&path_plan, "tombstones", "tombstones_path_key");
        assert!(
            !path_plans[0]
                .plan
                .reads
                .iter()
                .any(|c| c.table == "tombstones" && c.column.ends_with("suffix_key"))
        );
        let holder_plans = read.live_holders_plans("shared-hash").unwrap();
        let holder_plan = plan_of(&holder_plans, MovedStatement::LiveHolders);
        judge_seek(&holder_plan, "documents", "documents_content_hash");
    }
}

/// Hash holders are bounded to two and returned in path order, independent of row ids.
#[test]
fn live_holders_return_one_two_in_path_order_or_none() {
    let scratch = Scratch::new("moved-holders");
    let mut store = scratch.open();
    write_documents(
        &mut store.begin_request(),
        &[
            document("one.md", "one-hash", "body\n"),
            document("c.md", "shared-hash", "body\n"),
            document("a.md", "shared-hash", "body\n"),
            document("b.md", "shared-hash", "body\n"),
        ],
    );
    let read = snapshot(&store);
    assert_eq!(read.live_holders("one-hash").unwrap(), vec![path("one.md")]);
    assert_eq!(
        read.live_holders("shared-hash").unwrap(),
        vec![path("a.md"), path("b.md")]
    );
    assert!(read.live_holders("absent-hash").unwrap().is_empty());
}

/// **One routine turns a stored link into its move-following reads.** A
/// suffix address reads its suffix; a path form reads each path it names
/// from its holder, pooled distinct by path, in path order, stopping at two;
/// an address that names elsewhere, nothing, or the holding document reads
/// nothing. Repair and the death prune both run it, so what a broken link
/// keeps is what repair reads for it.
#[test]
fn followed_reads_split_a_stored_link_by_its_address() {
    use norn_wire::LinkFamily;
    let scratch = Scratch::new("moved-followed");
    let mut store = scratch.open();
    write_documents(
        &mut store.begin_request(),
        &[
            document("x/target.md", "hash-x", "body\n"),
            document("y/target.md", "hash-y", "body\n"),
            document("z/target.md", "hash-z", "body\n"),
            document("notes/moved.md", "hash-m", "body\n"),
            document("notes/moved.md.md", "hash-mm", "body\n"),
            document("notes/h.md", "hash-h", "body\n"),
        ],
    );
    deaths(
        &mut store,
        &[
            ("z/target.md", Provenance::WatcherRemoval),
            ("y/target.md", Provenance::WatcherRemoval),
            ("x/target.md", Provenance::WatcherRemoval),
            ("notes/moved.md", Provenance::PlanDelete),
            ("notes/moved.md.md", Provenance::HealPrune),
            ("notes/h.md", Provenance::HealPrune),
        ],
    );
    let read = snapshot(&store);
    let holder = path("notes/h.md");
    let paths = |deaths: Vec<norn_store::MovedTombstone>| {
        deaths
            .into_iter()
            .map(|death| death.path.as_str().to_string())
            .collect::<Vec<_>>()
    };
    let followed = |family, protocol: Option<&str>, target: &str| {
        paths(
            read.followed_tombstones(family, protocol, target, &holder)
                .expect("the move-following reads"),
        )
    };
    assert_eq!(
        followed(LinkFamily::Wikilink, None, "target"),
        paths(read.tombstones_by_suffix("target").unwrap())
    );
    assert_eq!(followed(LinkFamily::Wikilink, None, "target").len(), 2);
    // A `.md` leaf names two paths, pooled in path order.
    assert_eq!(
        followed(LinkFamily::Markdown, None, "./moved.md"),
        ["notes/moved.md", "notes/moved.md.md"]
    );
    assert_eq!(
        followed(LinkFamily::Markdown, None, "/notes/moved.md"),
        ["notes/moved.md", "notes/moved.md.md"]
    );
    assert_eq!(
        followed(LinkFamily::Wikilink, Some("vault"), "notes/moved"),
        ["notes/moved.md"]
    );
    // Elsewhere, the holding document, and a suffix the probe refuses.
    assert!(followed(LinkFamily::Markdown, Some("https"), "example.com/target").is_empty());
    assert!(followed(LinkFamily::Wikilink, None, "").is_empty());
    assert!(followed(LinkFamily::Markdown, None, "").is_empty());
}
