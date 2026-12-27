//! Moves whose document the plan carries byte for byte, planned over a vault
//! on disk and the store beside it, then previewed and applied: what they
//! resolve to, what they hold while they do, and how they meet a vault that
//! moved under them.

use std::collections::BTreeSet;

use norn_wire::{AuthoredPlan, FileState, Operation, RefusedCheck, RootIdentity, TargetResult};

use super::{
    Fixture, UNDECODABLE, applied, breaking, editing, moving, path, quarantined_fixture, refused,
    results,
};
use crate::applier::observe::{TargetState, observe, units};
use crate::applier::schema::Citations;
use crate::applier::stage::{Stop, check, stage};
use crate::applier::{Applier, OwnWriteLedger};
use crate::planner::compose::content_hash;
use crate::planner::view::{Body, Entry, TreeView, VaultView};

impl Fixture {
    /// The applier over this fixture, its links judged on `links`.
    fn applier<'a>(&'a self, links: &'a crate::apply::PlanSnapshot<'a>) -> Applier<'a> {
        Applier {
            anchor: &self.vault,
            root: self.root,
            exclusions: &self.exclusions,
            schema: &self.schema,
            shadows: &self.shadows,
            own_writes: &self.recorded as &dyn OwnWriteLedger,
            recorder: &self.tape,
            publishing: &|| true,
            overtaken: &|| false,
            links,
            approving: None,
        }
    }
}

fn present(content: &str) -> FileState {
    FileState::present(content_hash(content.as_bytes()))
}

/// A vault holding a document a byte-identical move carries into another
/// folder, a document renamed beside a relative link that still reaches from
/// where it lands, a document holding both a path link and a bare link to
/// the first, and the documents those links name.
fn carried_fixture() -> Fixture {
    Fixture::new(&[
        (
            "notes/a.md",
            "---\ntitle: A\ntags: [x]\n---\n# A\n\nSee [[c]] and [the root](/c.md).\n",
        ),
        ("notes/r.md", "# R\n\n[up](../c.md) and [[a]]\n"),
        ("c.md", "# C\n"),
        ("h.md", "[[a]], [x](notes/a.md) and [[notes/r]]\n"),
    ])
}

/// The resolved plan's JSON and its forecast's, with the root identity — the
/// one value a scratch directory gives differently each run — fixed.
fn pinned_json(resolution: &crate::planner::resolve::Resolution) -> (String, String) {
    let mut plan = resolution.plan.clone();
    plan.root = RootIdentity::from_device_and_inode(1, 2);
    (
        serde_json::to_string_pretty(&plan).expect("a plan"),
        serde_json::to_string_pretty(&resolution.forecast).expect("a forecast"),
    )
}

/// **A byte-identical move resolves to the plan it resolved to while
/// planning held the moved document's body.** Two moves — one into another
/// folder, carrying links that reach from either folder, one renaming a
/// document beside a relative link that still reaches — plan to the
/// resolved plan and forecast pinned here byte for byte, captured before
/// planning stopped holding a moved body; the plan applies, writing each
/// target, and the store equals a build from zero.
#[test]
fn a_byte_identical_move_resolves_to_the_plan_it_always_did() {
    let mut fixture = carried_fixture();
    let resolution = fixture.resolution(vec![
        moving("notes/a.md", "archive/a.md"),
        moving("notes/r.md", "notes/s.md"),
    ]);
    let (plan, forecast) = pinned_json(&resolution);
    assert_eq!(plan, PINNED_PLAN, "{plan}");
    assert_eq!(forecast, PINNED_FORECAST, "{forecast}");
    let finished = applied(fixture.apply(resolution.plan));
    assert!(
        results(&finished)
            .iter()
            .all(|(_, result)| *result == TargetResult::Wrote),
        "{:?}",
        results(&finished)
    );
    assert_eq!(
        fixture.read("archive/a.md").as_deref(),
        Some("---\ntitle: A\ntags: [x]\n---\n# A\n\nSee [[c]] and [the root](/c.md).\n")
    );
    assert_eq!(
        fixture.read("notes/s.md").as_deref(),
        Some("# R\n\n[up](../c.md) and [[a]]\n")
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// The resolved plan [`a_byte_identical_move_resolves_to_the_plan_it_always_did`]
/// plans, captured while planning still held every moved document's body.
const PINNED_PLAN: &str = include_str!("pinned/byte-identical-move.plan.json");

/// Its forecast, captured with it.
const PINNED_FORECAST: &str = include_str!("pinned/byte-identical-move.forecast.json");

/// **A move of a document the vault's index has not taken in plans and
/// applies exactly as it did before a move carried anything, holding one
/// copy of it.** The index holds the moved document at other bytes than the
/// file, so it vouches for none of the links the document holds: planning
/// reads the file whole once, beside the streamed read that found its hash,
/// and reads its links from those bytes; the plan it answers is the one it
/// answers once the index has taken the change in. The applier observes the
/// file streamed and reads it whole once, for its links, where the index
/// still lags; the plan applies, writing each target.
#[test]
fn a_move_of_a_document_changed_since_its_indexing_plans_and_applies_holding_one_copy() {
    let changed = "# A, changed behind the index [[h]]\n";
    let mut fixture = Fixture::new(&[("notes/a.md", "# A\n"), ("h.md", "[[a]]\n")]);
    fixture.write("notes/a.md", changed);
    let operations = vec![moving("notes/a.md", "archive/a.md")];

    let tree =
        TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
    let counted = Counted::over(&tree);
    let links = fixture.links();
    let resolution = crate::planner::resolve::resolve(
        AuthoredPlan::new(crate::planner::links::testing::vault(), operations.clone()),
        fixture.root_identity(),
        &BTreeSet::new(),
        &counted,
        &links.index(),
    )
    .unwrap_or_else(|failure| panic!("the plan is planned: {failure:?}"));
    assert_eq!(resolution.unresolved, Vec::new());
    assert_eq!(
        counted.reads("notes/a.md"),
        Reads {
            whole: 1,
            streamed: 1
        },
        "planning holds one copy"
    );

    let declared = crate::derivation::Declared::unpinned();
    let counted = Counted::over(&tree);
    check(
        &resolution.plan,
        &counted,
        &declared,
        &links.index(),
        &mut Citations::default(),
    )
    .expect("the plan checks");
    assert_eq!(
        counted.reads("notes/a.md"),
        Reads {
            whole: 1,
            streamed: 1
        },
        "the applier holds one copy"
    );
    drop(links);

    let finished = applied(fixture.apply(resolution.plan.clone()));
    assert!(
        results(&finished)
            .iter()
            .all(|(_, result)| *result == TargetResult::Wrote),
        "{:?}",
        results(&finished)
    );
    assert_eq!(fixture.read("archive/a.md").as_deref(), Some(changed));
    fixture.assert_store_is_a_build_from_zero();

    let mut indexed = Fixture::new(&[("notes/a.md", "# A\n"), ("h.md", "[[a]]\n")]);
    indexed.foreign("notes/a.md", changed);
    let mut as_indexed = indexed.resolution(operations).plan;
    as_indexed.root = resolution.plan.root.clone();
    assert_eq!(
        resolution.plan, as_indexed,
        "the plan is the one planned once the index took the change in"
    );
}

/// **A moved file whose bytes do not decode keeps its quarantined flag and
/// lands byte for byte.** It holds no link, which is what its bytes would
/// yield, so the index — which holds no document for it — is not asked to
/// vouch for any, and both sides of the move record its bytes as
/// quarantined.
#[test]
fn a_moved_quarantined_file_keeps_its_flag_and_lands_byte_identical() {
    let mut fixture = quarantined_fixture();
    let plan = fixture.plan(vec![moving("q.md", "elsewhere/q.md")]);
    let quarantined = FileState::quarantined(content_hash(UNDECODABLE));
    assert_eq!(
        plan.transitions,
        vec![
            norn_wire::Transition::new(
                path("elsewhere/q.md"),
                FileState::absent(),
                quarantined.clone()
            ),
            norn_wire::Transition::new(path("q.md"), quarantined, FileState::absent()),
        ]
    );
    applied(fixture.apply(plan));
    assert_eq!(
        std::fs::read(fixture.vault.join("elsewhere/q.md")).expect("the moved file"),
        UNDECODABLE
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// **A chain of moves and a carried name refilled by a composed document
/// or round-trip move apply streamed and re-send as found.**
#[test]
fn carried_chains_refilled_names_and_round_trip_moves_apply_streamed() {
    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("b.md", "# B\n"), ("h.md", "[[b]]\n")]);
    let plan = fixture.plan(vec![moving("b.md", "c.md"), moving("a.md", "b.md")]);
    let tree =
        TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
    let counted = Counted::over(&tree);
    let observed_units = units(&plan, tree.normalizer());
    observe(&plan, &observed_units, &counted).expect("a readable vault");
    for at in ["a.md", "b.md", "c.md"] {
        assert_eq!(counted.reads(at).whole, 0, "{at} is read whole");
    }
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("b.md").as_deref(), Some("# A\n"));
    assert_eq!(fixture.read("c.md").as_deref(), Some("# B\n"));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("c.md", "# C\n"), ("h.md", "[x](c.md)\n")]);
    let operations = vec![moving("c.md", "n.md"), moving("h.md", "c.md")];
    let plan = {
        let tree =
            TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
        let links = fixture.links();
        let planning = Counted::over(&tree);
        let resolution = crate::planner::resolve::resolve(
            AuthoredPlan::new(crate::planner::links::testing::vault(), operations),
            fixture.root_identity(),
            &BTreeSet::new(),
            &planning,
            &links.index(),
        )
        .unwrap_or_else(|failure| panic!("the plan is planned: {failure:?}"));
        assert_eq!(
            planning.reads("c.md"),
            Reads {
                whole: 0,
                streamed: 1
            }
        );
        let applying = Counted::over(&tree);
        let declared = crate::derivation::Declared::unpinned();
        check(
            &resolution.plan,
            &applying,
            &declared,
            &links.index(),
            &mut Citations::default(),
        )
        .expect("the plan checks");
        assert_eq!(
            applying.reads("c.md"),
            Reads {
                whole: 0,
                streamed: 1
            }
        );
        resolution.plan
    };
    let (previewed, _) = fixture.preview(plan.clone()).expect("the preview answers");
    assert_eq!(previewed, plan);
    applied(fixture.apply(plan.clone()));
    assert_eq!(fixture.read("n.md").as_deref(), Some("# C\n"));
    assert_eq!(fixture.read("c.md").as_deref(), Some("[x](n.md)\n"));
    fixture.assert_store_is_a_build_from_zero();
    {
        let tree =
            TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
        let landed = Counted::over(&tree);
        let units = units(&plan, tree.normalizer());
        let (states, _) = observe(&plan, &units, &landed).expect("a readable vault");
        let at = plan
            .transitions
            .iter()
            .position(|transition| transition.path.as_str() == "c.md")
            .expect("a transition at c.md");
        assert!(matches!(
            states[at],
            TargetState::Landed(Some(Body::Held(_)))
        ));
        assert_eq!(
            landed.reads("c.md"),
            Reads {
                whole: 1,
                streamed: 1
            }
        );
    }
    let again = applied(fixture.apply(plan));
    assert!(
        results(&again)
            .iter()
            .all(|(_, result)| *result == TargetResult::Found)
    );

    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("b.md", "x\n")]);
    let plan = fixture.plan(vec![moving("a.md", "z.md"), moving("z.md", "a.md")]);
    assert_eq!(fixture.preview(plan.clone()).expect("previews").0, plan);
    let finished = applied(fixture.apply(plan));
    assert!(
        results(&finished)
            .iter()
            .all(|(_, result)| *result == TargetResult::Found)
    );
}

/// **A carried move re-sent after it landed in part is finished**, including
/// when the index took in only the source's removal and links must be read
/// from the landed destination.
#[test]
fn a_carried_move_re_sent_after_it_landed_in_part_is_finished() {
    let content = "# A\n\n[[c]] and [up](../c.md)\n";
    for (landing, source_removed, indexed) in [
        ("destination landed", false, false),
        ("both landed, unindexed", true, false),
        ("both landed, indexed", true, true),
    ] {
        let mut fixture = Fixture::new(&[("notes/a.md", content), ("c.md", "# C\n")]);
        let plan = fixture.plan(vec![moving("notes/a.md", "archive/a.md")]);
        fixture.write("archive/a.md", content);
        if source_removed {
            std::fs::remove_file(fixture.vault.join("notes/a.md")).expect("the source goes");
        }
        if indexed {
            fixture.foreign("archive/a.md", content);
        }
        let finished = applied(fixture.apply(plan));
        assert_eq!(
            results(&finished),
            vec![
                ("archive/a.md".to_string(), TargetResult::Found),
                (
                    "notes/a.md".to_string(),
                    if source_removed {
                        TargetResult::Found
                    } else {
                        TargetResult::Wrote
                    }
                ),
            ],
            "{landing}"
        );
        fixture.assert_store_is_a_build_from_zero();
    }

    let mut fixture = Fixture::new(&[("notes/a.md", content), ("c.md", "# C\n")]);
    let plan = fixture.plan(vec![moving("notes/a.md", "archive/a.md")]);
    std::fs::remove_file(fixture.vault.join("notes/a.md")).expect("the source goes");
    crate::production::heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions)
        .expect("the index takes the removal in");
    fixture.write("archive/a.md", content);
    let finished = applied(fixture.apply(plan));
    assert_eq!(
        results(&finished),
        vec![
            ("archive/a.md".to_string(), TargetResult::Found),
            ("notes/a.md".to_string(), TargetResult::Found),
        ]
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// **A copy's source that drifted before staging is reported as the source
/// drifting, never as the destination**, and an index that moved on while
/// the file returned to its planned bytes still checks from the file.
#[test]
fn a_copy_source_drift_reports_the_source_and_stale_index_checks_from_file() {
    for (what, holds) in [
        ("changed", present("# A, changed\n")),
        ("linked", FileState::absent()),
        ("a folder", FileState::absent()),
        ("beneath a linked folder", FileState::absent()),
    ] {
        let fixture = carried_fixture();
        let plan = fixture.plan(vec![moving("notes/a.md", "archive/a.md")]);
        let view =
            TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
        let declared = crate::derivation::Declared::unpinned();
        let links = fixture.links();
        let index = links.index();
        let checked = check(&plan, &view, &declared, &index, &mut Citations::default())
            .expect("the plan checks");
        let source = fixture.vault.join("notes/a.md");
        match what {
            "changed" => std::fs::write(&source, "# A, changed\n").expect("a foreign edit"),
            "linked" => {
                let aside = fixture.vault.join("aside.md");
                std::fs::rename(&source, &aside).expect("the source moves aside");
                std::os::unix::fs::symlink(&aside, &source).expect("a link at its name");
            }
            "a folder" => {
                std::fs::remove_file(&source).expect("the source goes");
                std::fs::create_dir(&source).expect("a folder at its name");
            }
            _ => {
                let folder = fixture.vault.join("notes");
                let aside = fixture.vault.join("aside");
                std::fs::rename(&folder, &aside).expect("the source's folder moves aside");
                std::os::unix::fs::symlink(&aside, &folder).expect("a link at the folder's name");
            }
        }
        let applier = fixture.applier(&index);
        let stopped = stage(
            &applier.ground(),
            &fixture.shadows,
            &plan,
            view.normalizer(),
            checked,
        )
        .expect_err("staging refuses");
        let Stop::Refused(checks) = stopped else {
            panic!("{what}: refused, not {stopped:?}");
        };
        assert_eq!(
            checks,
            vec![RefusedCheck::drifted(path("notes/a.md"), holds)],
            "{what}"
        );
        assert_eq!(fixture.shadows_left(), Vec::<String>::new(), "{what}");
    }

    let mut fixture = carried_fixture();
    let plan = fixture.plan(vec![moving("notes/a.md", "archive/a.md")]);
    let original = fixture.read("notes/a.md").expect("the source");
    fixture.foreign("notes/a.md", "# A, for a moment\n");
    fixture.write("notes/a.md", &original);
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("archive/a.md"), Some(original));
    fixture.assert_store_is_a_build_from_zero();
}

/// How many times a view was asked for one name, whole and streamed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Reads {
    whole: usize,
    streamed: usize,
}

/// A view over `inner` that counts what it is asked for, name by name: what
/// a case holds planning and the applier to, by the reads they take.
struct Counted<'a, V> {
    inner: &'a V,
    reads: std::cell::RefCell<std::collections::BTreeMap<String, Reads>>,
}

impl<'a, V: VaultView> Counted<'a, V> {
    fn over(inner: &'a V) -> Self {
        Counted {
            inner,
            reads: std::cell::RefCell::default(),
        }
    }

    /// The reads of the name `at` spells.
    fn reads(&self, at: &str) -> Reads {
        self.reads.borrow().get(at).copied().unwrap_or_default()
    }

    fn count(&self, path: &norn_fs::NormalizedPath, streamed: bool) {
        let mut reads = self.reads.borrow_mut();
        let reads = reads
            .entry(path.as_path().to_string_lossy().into_owned())
            .or_default();
        if streamed {
            reads.streamed += 1;
        } else {
            reads.whole += 1;
        }
    }
}

impl<V: VaultView> VaultView for Counted<'_, V> {
    type Error = V::Error;

    fn normalizer(&self) -> &norn_fs::PathNormalizer {
        self.inner.normalizer()
    }

    fn entry(&self, path: &norn_fs::NormalizedPath) -> Result<Entry, V::Error> {
        self.count(path, false);
        self.inner.entry(path)
    }

    fn streamed_entry(&self, path: &norn_fs::NormalizedPath) -> Result<Entry, V::Error> {
        self.count(path, true);
        self.inner.streamed_entry(path)
    }

    fn control_entry(&self, path: &norn_fs::NormalizedPath) -> Result<Entry, V::Error> {
        self.inner.control_entry(path)
    }

    fn folder_stands(&self, folder: &norn_fs::NormalizedPath) -> Result<bool, V::Error> {
        self.inner.folder_stands(folder)
    }

    fn visit_folder_names(
        &self,
        folder: &norn_fs::NormalizedPath,
        visit: &mut dyn FnMut(&std::ffi::OsStr) -> std::ops::ControlFlow<()>,
    ) -> Result<bool, V::Error> {
        self.inner.visit_folder_names(folder, visit)
    }

    fn visit_root_names(
        &self,
        visit: &mut dyn FnMut(&std::ffi::OsStr) -> std::ops::ControlFlow<()>,
    ) -> Result<(), V::Error> {
        self.inner.visit_root_names(visit)
    }

    fn folder_contents(
        &self,
        folder: &norn_fs::NormalizedPath,
    ) -> Result<Option<crate::planner::view::FolderContents>, V::Error> {
        self.inner.folder_contents(folder)
    }
}

/// **Planning and the applier carry the same documents** on both disk and
/// case-folding roots, reading each target once and streaming whenever
/// planning held no byte of it.
#[test]
fn planning_and_the_applier_carry_the_same_documents() {
    use crate::planner::view::memory::MemoryVault;

    let (files, corpus) = carrying_corpus();
    let index = crate::planner::links::testing::IndexedFiles::of(&files);
    for operations in corpus {
        let fixture = Fixture::new(&files);
        let tree =
            TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
        let links = fixture.links();
        assert_carried_alike(
            &tree,
            &links.index(),
            fixture.root_identity(),
            operations.clone(),
        );

        let folding = MemoryVault::with(&files).folding_case().streaming();
        assert_carried_alike(
            &folding,
            &index,
            RootIdentity::from_device_and_inode(1, 2),
            operations,
        );
    }
}

/// **On a volume that folds case, a carried name a respell refills previews
/// and applies as its plan**, writing every target and finding them on re-send.
#[test]
fn a_carried_name_a_respell_refills_applies_on_a_folding_root() {
    if !super::volume_folds("a_carried_name_a_respell_refills_applies_on_a_folding_root") {
        return;
    }
    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("b.md", "# B\n")]);
    let plan = fixture.plan(vec![
        moving("a.md", "t.md"),
        moving("b.md", "a.md"),
        moving("a.md", "A.md"),
    ]);
    let (previewed, _) = fixture.preview(plan.clone()).expect("the preview answers");
    assert_eq!(previewed, plan);
    let finished = applied(fixture.apply(plan.clone()));
    assert!(
        results(&finished)
            .iter()
            .all(|(_, result)| *result == TargetResult::Wrote)
    );
    assert_eq!(fixture.tree(), vec!["A.md", "t.md"]);
    assert_eq!(fixture.read("t.md").as_deref(), Some("# A\n"));
    assert_eq!(fixture.read("A.md").as_deref(), Some("# B\n"));
    fixture.assert_store_is_a_build_from_zero();
    let again = applied(fixture.apply(plan));
    assert!(
        results(&again)
            .iter()
            .all(|(_, result)| *result == TargetResult::Found)
    );
}

/// The vault and the plans the carrying corpus runs over.
fn carrying_corpus() -> ([(&'static str, &'static str); 5], Vec<Vec<Operation>>) {
    let files = [
        ("a.md", "# A [[c]]\n"),
        ("b.md", "# B\n"),
        ("c.md", "# C\n"),
        ("me.md", "[me](me.md) and [[me]]\n"),
        ("h.md", "[[a]] [[b]] [x](c.md)\n"),
    ];
    let corpus: Vec<Vec<Operation>> = vec![
        vec![moving("b.md", "n.md"), moving("a.md", "b.md")],
        vec![
            moving("c.md", "n.md"),
            moving("b.md", "c.md"),
            moving("a.md", "b.md"),
        ],
        vec![
            moving("a.md", "t.md"),
            moving("b.md", "a.md"),
            moving("t.md", "n.md"),
        ],
        vec![moving("a.md", "z.md"), moving("z.md", "a.md")],
        vec![
            moving("a.md", "x/z.md"),
            moving("x/z.md", "y.md"),
            moving("y.md", "a.md"),
        ],
        vec![moving("a.md", "m.md"), editing("m.md", "# A", "# M")],
        vec![editing("a.md", "# A", "# M"), moving("a.md", "m.md")],
        vec![moving("a.md", "m.md"), breaking("m.md")],
        vec![moving("a.md", "m.md"), breaking("b.md")],
        vec![
            moving("b.md", "n.md"),
            moving("a.md", "b.md"),
            editing("n.md", "# B", "# N"),
        ],
        vec![moving("c.md", "archive/c2.md")],
        vec![moving("me.md", "archive/me2.md")],
        vec![moving("me.md", "archive/me2.md"), moving("b.md", "me.md")],
        vec![moving("c.md", "n.md"), moving("h.md", "c.md")],
        vec![
            moving("a.md", "t.md"),
            moving("b.md", "a.md"),
            moving("a.md", "A.md"),
        ],
    ];
    (files, corpus)
}

/// Plan `operations` over `view`, judging links on `links`, and hold
/// planning and the applier to one carried set and the applier to one read
/// of each target, streamed exactly where planning held no byte of what it
/// finds there.
fn assert_carried_alike<V, I>(view: &V, links: &I, root: RootIdentity, operations: Vec<Operation>)
where
    V: VaultView,
    V::Error: std::fmt::Debug,
    I: crate::planner::links::LinkIndex,
    I::Error: std::fmt::Debug,
{
    let planning = Counted::over(view);
    let resolution = crate::planner::resolve::resolve(
        AuthoredPlan::new(crate::planner::links::testing::vault(), operations.clone()),
        root,
        &BTreeSet::new(),
        &planning,
        links,
    )
    .unwrap_or_else(|failure| panic!("{operations:?} is planned: {failure:?}"));
    assert_eq!(resolution.unresolved, Vec::new(), "{operations:?}");
    let plan = resolution.plan;
    let recorded: Vec<usize> = (0..plan.operations.len()).collect();
    let planned = crate::planner::compose::compose(
        &plan.operations,
        &recorded,
        &crate::planner::view::Remembered::over(view),
    )
    .expect("a readable vault");

    let applying = Counted::over(view);
    let units = units(&plan, view.normalizer());
    let (states, _) = observe(&plan, &units, &applying).expect("a readable vault");
    let lineage = crate::applier::observe::recorded_lineage(&plan, view.normalizer());
    let crate::applier::recompose::Recomposed::Sound(recomposed) =
        crate::applier::recompose::recompose(&plan, &states, &lineage, &applying)
            .expect("a readable vault")
    else {
        panic!("{operations:?} recomposes");
    };
    assert_eq!(
        carried_in(&planned),
        carried_in(&recomposed),
        "{operations:?}"
    );

    // A file is read once whatever spells it: on a root that folds case, a
    // respell's two spellings name one file, read once under one of them.
    // What a fresh apply finds there is the before-state of the spelling
    // something stood at, which planning held a byte of where it read any of
    // the file's spellings whole.
    let mut files: std::collections::BTreeMap<
        norn_fs::NormalizedPath,
        Vec<&norn_wire::Transition>,
    > = std::collections::BTreeMap::new();
    for transition in &plan.transitions {
        let file = view
            .normalizer()
            .normalize(std::path::Path::new(transition.path.as_str()))
            .expect("a target is a vault path");
        files.entry(file).or_default().push(transition);
    }
    let carried = carried_in(&planned);
    let spellings = |transitions: &[&norn_wire::Transition]| -> Vec<String> {
        transitions
            .iter()
            .map(|transition| transition.path.as_str().to_string())
            .collect()
    };
    let expected: Vec<(Vec<String>, Reads)> = files
        .values()
        .map(|transitions| {
            let found = transitions
                .iter()
                .find(|transition| transition.before != FileState::absent())
                .unwrap_or(&transitions[0]);
            let at = found.path.as_str();
            let streamed = if found.before == FileState::absent() {
                found.after == FileState::absent() || carried.iter().any(|(path, _)| path == at)
            } else {
                transitions
                    .iter()
                    .all(|transition| planning.reads(transition.path.as_str()).whole == 0)
            };
            let reads = if streamed {
                Reads {
                    whole: 0,
                    streamed: 1,
                }
            } else {
                Reads {
                    whole: 1,
                    streamed: 0,
                }
            };
            (spellings(transitions), reads)
        })
        .collect();
    let observed: Vec<(Vec<String>, Reads)> = files
        .values()
        .map(|transitions| {
            let reads = transitions
                .iter()
                .fold(Reads::default(), |sum, transition| {
                    let at = applying.reads(transition.path.as_str());
                    Reads {
                        whole: sum.whole + at.whole,
                        streamed: sum.streamed + at.streamed,
                    }
                });
            (spellings(transitions), reads)
        })
        .collect();
    assert_eq!(observed, expected, "{operations:?}");
}

/// Each target `composition` carries unread, and the file it carries.
fn carried_in(composition: &crate::planner::compose::Composition) -> Vec<(String, String)> {
    composition
        .targets
        .iter()
        .filter_map(|(path, target)| match &target.after {
            crate::planner::compose::After::Carried { from, .. } => {
                Some((path.as_str().to_string(), from.as_str().to_string()))
            }
            _ => None,
        })
        .collect()
}

/// A vault schema whose rules read where a document stands: a task belongs
/// under `tasks/`, a document under `open/` takes `status: todo` and one
/// under `shut/` `status: done`, and one under `kept/` — its drafts excluded
/// — needs an owner.
const PLACED: &str = "version: 1
rules:
  placed: { match: { frontmatter: { kind: task } }, allowed_paths: { paths: ['tasks/**'] } }
  open: { match: { path: 'open/**' }, one_of: { status: { values: [todo] } } }
  shut: { match: { path: 'shut/**' }, one_of: { status: { values: [done] } } }
  kept: { match: { path: 'kept/**' }, exclude: { path: ['kept/drafts/**'] }, required: { owner: } }
";

/// The documents [`PLACED`] judges where they stand, each holding exactly
/// what a move to the next place would activate.
fn placed_fixture() -> Fixture {
    Fixture::with_schema(
        PLACED,
        &[
            ("tasks/a.md", "---\nkind: task\n---\n# A\n"),
            ("open/b.md", "---\nstatus: unknown\n---\n# B\n"),
            ("kept/drafts/c.md", "# C\n"),
            ("open/d.md", "---\nstatus: unknown\n---\n# D\n"),
        ],
    )
}

/// Each schema violation among `checks`, as its path, kind and field.
fn schema_checks(checks: &[RefusedCheck]) -> Vec<(String, norn_wire::FindingKind, Option<String>)> {
    checks
        .iter()
        .map(|check| match check {
            RefusedCheck::SchemaViolation { violation, .. } => (
                violation.path.as_str().to_string(),
                violation.kind,
                violation.target.clone(),
            ),
            other => panic!("a schema check: {other:?}"),
        })
        .collect()
}

/// **A carried move is judged where it lands from the store projection or
/// its bytes**: destination rules (`allowed_paths`, `match.path`, `exclude.path`,
/// folder moves) refuse newly activated violations, read zero whole copies when
/// the index vouches for the file and one copy when it lags, match byte-derived
/// judgment on the indexed projection, allow forced applies, and treat an
/// unreadable frontmatter block as unknown fields.
#[test]
fn a_carried_move_judges_destination_schema_from_projection_or_bytes() {
    let mut fixture = placed_fixture();
    let activating = fixture.plan(vec![
        moving("tasks/a.md", "notes/a.md"),
        moving("open/b.md", "shut/b.md"),
        moving("kept/drafts/c.md", "kept/c.md"),
    ]);
    let checks = refused(fixture.apply(activating.clone())).checks;
    assert_eq!(
        schema_checks(&checks),
        [
            (
                "kept/c.md".to_string(),
                norn_wire::FindingKind::RequiredMissing,
                Some("owner".to_string())
            ),
            (
                "notes/a.md".to_string(),
                norn_wire::FindingKind::Misplaced,
                None
            ),
            (
                "shut/b.md".to_string(),
                norn_wire::FindingKind::NotOneOf,
                Some("status".to_string())
            ),
        ]
    );
    let kept = applied(fixture.apply(fixture.plan(vec![moving("open/d.md", "open/sub/d.md")])));
    assert!(kept.forced.is_empty());

    // Indexed projection refuses without reading the carried document whole.
    let single = fixture.plan(vec![moving("open/b.md", "shut/b.md")]);
    let tree =
        TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
    let counted = Counted::over(&tree);
    let declared = crate::production::pinned_declaration(&mut fixture.store).expect("a pin");
    let links = fixture.links();
    let Err(crate::applier::stage::Unfit::Refused(checks)) = check(
        &single,
        &counted,
        &declared,
        &links.index(),
        &mut Citations::default(),
    ) else {
        panic!("the carried move refuses on its destination's constraint");
    };
    assert_eq!(
        schema_checks(&checks),
        [(
            "shut/b.md".to_string(),
            norn_wire::FindingKind::NotOneOf,
            Some("status".to_string())
        )]
    );
    assert_eq!(
        counted.reads("open/b.md"),
        Reads {
            whole: 0,
            streamed: 1
        }
    );
    drop(links);

    // Forced apply lets violations through and commits cleanly.
    let mut forced = activating;
    forced.force = true;
    let landed = applied(fixture.apply(forced));
    assert_eq!(landed.forced.len(), 3, "{:?}", landed.forced);
    fixture.assert_store_is_a_build_from_zero();

    // Lagging index reads whole once and judges from the file's bytes.
    let mut fixture = placed_fixture();
    fixture.write(
        "kept/drafts/c.md",
        "---\nstatus: unknown\n---\n# C, changed\n",
    );
    let draft_move = fixture.plan(vec![moving("kept/drafts/c.md", "kept/drafts/sub/c.md")]);
    let tree =
        TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
    let declared = crate::production::pinned_declaration(&mut fixture.store).expect("a pin");
    let links = fixture.links();
    let counted = Counted::over(&tree);
    check(
        &draft_move,
        &counted,
        &declared,
        &links.index(),
        &mut Citations::default(),
    )
    .expect("a move keeping the draft a draft checks");
    assert_eq!(
        counted.reads("kept/drafts/c.md"),
        Reads {
            whole: 1,
            streamed: 1
        }
    );
    drop(links);
    let checks =
        refused(fixture.apply(fixture.plan(vec![moving("kept/drafts/c.md", "open/c.md")]))).checks;
    assert_eq!(
        schema_checks(&checks),
        [(
            "open/c.md".to_string(),
            norn_wire::FindingKind::NotOneOf,
            Some("status".to_string())
        )]
    );

    // Folder move judges every carried document where it lands.
    let mut fixture = placed_fixture();
    let folder = Operation::new(norn_wire::OperationKind::move_folder(
        norn_wire::FolderPath::new("open").expect("a folder path"),
        norn_wire::FolderPath::new("shut").expect("a folder path"),
    ));
    let checks = refused(fixture.apply(fixture.expanded(vec![folder]).plan)).checks;
    assert_eq!(
        schema_checks(&checks),
        [
            (
                "shut/b.md".to_string(),
                norn_wire::FindingKind::NotOneOf,
                Some("status".to_string())
            ),
            (
                "shut/d.md".to_string(),
                norn_wire::FindingKind::NotOneOf,
                Some("status".to_string())
            ),
        ]
    );

    // Unreadable frontmatter block introduces no missing-field violation.
    let mut fixture = Fixture::with_schema(
        "version: 1
rules:
  kept: { match: { path: 'kept/**' }, exclude: { path: ['kept/drafts/**'] }, required: { owner: } }
",
        &[("kept/drafts/e.md", "---\nowner: [unclosed\n---\n# E\n")],
    );
    let landed =
        applied(fixture.apply(fixture.plan(vec![moving("kept/drafts/e.md", "kept/e.md")])));
    assert!(landed.forced.is_empty());
    fixture.assert_store_is_a_build_from_zero();
}
