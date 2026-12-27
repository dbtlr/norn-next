//! The applier's cases, each over a vault on disk and a store beside it.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: the trees the cases apply to.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use norn_fs::{Act, AfterState, MaintainershipKey, ShadowHome};
use norn_store::{Store, StoredPathOrder};
use norn_testkit::scratch::Scratch;
use norn_wire::{
    AuthoredPlan, DocumentPath, Operation, OperationKind, ResolvedPlan, RootIdentity, TargetResult,
    VaultAddress, VaultName,
};

use super::{Applier, ApplyOutcome, OwnWriteLedger};
use crate::apply::PlanSnapshot;
use crate::planner::control::SchemaPlace;
use crate::planner::links::testing::{resolve_over_files as resolve, snapshot_of, vault};
use crate::planner::resolve::Resolution;
use crate::planner::view::{TreeView, VaultView};
use crate::production::{heal_from_zero, shadow_exclusions};

mod address;
mod carried;
mod cascade;
mod control;
mod delete;
mod differential;
mod folder;
mod gate;
mod history;
mod match_set;
mod record;
mod rewrite;

pub(super) fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).expect("a legal document path")
}

pub(super) fn creating(at: &str, content: &str) -> Operation {
    Operation::new(OperationKind::create_document(path(at), content))
}

pub(super) fn editing(at: &str, old: &str, new: &str) -> Operation {
    Operation::new(OperationKind::str_replace(path(at), old, new))
}

pub(super) fn moving(from: &str, to: &str) -> Operation {
    Operation::new(OperationKind::move_document(path(from), path(to)))
}

pub(super) fn deleting(at: &str) -> Operation {
    Operation::new(OperationKind::delete_document(path(at)))
}

/// A delete of the document at `at` leaving every link naming it broken.
pub(super) fn breaking(at: &str) -> Operation {
    Operation::new(OperationKind::delete_document_breaking_links(path(at)))
}

/// Every publication act the applier recorded, with whether the file held
/// the act's state at the moment it was recorded.
#[derive(Default)]
pub(super) struct Recorded {
    pub(super) calls: RefCell<Vec<(PathBuf, bool)>>,
    anchor: PathBuf,
}

impl OwnWriteLedger for Recorded {
    fn acted(&self, act: &Act<'_>) {
        let holds = match &act.after {
            AfterState::Present(state) => std::fs::read(self.anchor.join(act.path))
                .is_ok_and(|bytes| norn_fs::ContentHash::of(&bytes) == state.content_hash),
            AfterState::Absent => !self.anchor.join(act.path).exists(),
        };
        self.calls.borrow_mut().push((act.path.to_owned(), holds));
    }
}

/// An audit history that keeps what it is told instead of storing it.
#[derive(Default)]
pub(super) struct Tape {
    /// What each apply told it, in order.
    pub(super) told: RefCell<Vec<Told>>,
    /// Whether a change was begun, for a case to ask while one is applied.
    pub(super) begun: std::rc::Rc<std::cell::Cell<bool>>,
    /// Whether it stores text.
    pub(super) full: std::cell::Cell<bool>,
    /// Whether it refuses to save a pending record.
    pub(super) refuses: std::cell::Cell<bool>,
}

/// One thing an applier told its recorder.
pub(super) enum Told {
    Began {
        change: Vec<norn_store::audit::Target>,
        texts: Vec<norn_store::audit::TargetText>,
    },
    Ended(super::ChangeEnding),
    Stopped {
        why: norn_store::audit::Unwritten,
        cause: norn_store::audit::Cause,
    },
}

impl super::ChangeRecorder for Tape {
    fn detail(&self) -> norn_wire::AuditDetail {
        if self.full.get() {
            norn_wire::AuditDetail::Full
        } else {
            norn_wire::AuditDetail::Metadata
        }
    }

    fn begin(
        &self,
        change: &super::PlannedChange,
        text: Option<super::TextOf<'_>>,
    ) -> Result<(), norn_store::audit::DurableRefusal> {
        if self.refuses.get() {
            return Err(norn_store::audit::DurableRefusal::Environment {
                cause: norn_store::audit::EnvironmentCause::NoSpace,
                detail: "saving a change record failed: disk full".to_owned(),
            });
        }
        assert_eq!(text.is_some(), self.full.get(), "text at the wrong level");
        self.begun.set(true);
        let texts = text.map_or_else(Vec::new, |text| {
            (0..change.targets.len()).map(text).collect()
        });
        self.told.borrow_mut().push(Told::Began {
            change: change.targets.clone(),
            texts,
        });
        Ok(())
    }

    fn finish(&self, ending: super::ChangeEnding) {
        assert!(
            matches!(self.told.borrow().last(), Some(Told::Began { .. })),
            "a change ended that was not begun"
        );
        self.told.borrow_mut().push(Told::Ended(ending));
    }

    fn stopped(
        &self,
        _: &super::PlannedChange,
        why: norn_store::audit::Unwritten,
        cause: &norn_store::audit::Cause,
    ) {
        self.told.borrow_mut().push(Told::Stopped {
            why,
            cause: cause.clone(),
        });
    }
}

/// A vault on disk, its shadow home and a store derived from it.
pub(super) struct Fixture {
    _scratch: Option<Scratch>,
    pub(super) vault: PathBuf,
    pub(super) data: PathBuf,
    pub(super) shadows: ShadowHome,
    pub(super) root: norn_fs::Identity,
    pub(super) exclusions: norn_fs::ExclusionSpec,
    /// Where the vault schema lives: the default, unless a case says
    /// otherwise.
    pub(super) schema: SchemaPlace,
    pub(super) store: Store,
    pub(super) recorded: Recorded,
    pub(super) tape: Tape,
    /// The content model the store pins, which its links are judged under.
    pub(super) declared: norn_store::ContentModel,
}

/// A snapshot of a fixture's store as it stands, and the declaration it
/// pins: where a fixture's plans judge their links, as an apply job's
/// snapshot after its intake.
pub(super) struct Links {
    snapshot: norn_store::Snapshot,
    declared: norn_store::ContentModel,
}

impl Links {
    pub(super) fn index(&self) -> PlanSnapshot<'_> {
        PlanSnapshot::held(vault(), &self.snapshot, &self.declared)
    }
}

impl Fixture {
    /// A vault holding `files`, with a store built from zero over it.
    pub(super) fn new(files: &[(&str, &str)]) -> Fixture {
        let scratch = Scratch::new("applier");
        let vault = scratch.join("vault");
        let data = scratch.join("data");
        std::fs::create_dir_all(&vault).expect("a vault");
        std::fs::create_dir_all(&data).expect("a data directory");
        for (at, content) in files {
            write_at(&vault, at, content);
        }
        Fixture::over(Some(scratch), vault, data, "store.sqlite3")
    }

    /// The fixture over a vault and data directory already on disk, with the
    /// store `database` opened there and built from zero where it is new.
    pub(super) fn over(
        scratch: Option<Scratch>,
        vault: PathBuf,
        data: PathBuf,
        database: &str,
    ) -> Fixture {
        let key = MaintainershipKey::new("test", "vault", "data").expect("a key");
        let shadows = ShadowHome::resolve(&vault, &data.join("tmp"), &key).expect("a shadow home");
        let exclusions = shadow_exclusions(&shadows, &vault);
        let root = norn_fs::path_identity(&vault)
            .expect("the root reads")
            .expect("the root stands");
        let order = order_of(&vault);
        let database = data.join(database);
        let fresh = !database.exists();
        let mut store = Store::open(&database, order, crate::DERIVATION_VERSION).expect("a store");
        if fresh {
            heal_from_zero(&mut store, &vault, &exclusions).expect("a heal");
        }
        Fixture {
            _scratch: scratch,
            recorded: Recorded {
                calls: RefCell::default(),
                anchor: vault.clone(),
            },
            tape: Tape::default(),
            vault,
            data,
            shadows,
            root,
            exclusions,
            schema: SchemaPlace::default(),
            store,
            declared: norn_store::ContentModel::none(),
        }
    }

    pub(super) fn write(&self, at: &str, content: impl AsRef<[u8]>) {
        write_at(&self.vault, at, content);
    }

    /// Another writer writes `content` at `at`, and the store takes it in as
    /// the watcher would deliver it before an apply's intake.
    pub(super) fn foreign(&mut self, at: &str, content: impl AsRef<[u8]>) {
        self.write(at, content);
        heal_from_zero(&mut self.store, &self.vault, &self.exclusions).expect("a heal");
    }

    pub(super) fn read(&self, at: &str) -> Option<String> {
        std::fs::read_to_string(self.vault.join(at)).ok()
    }

    pub(super) fn root_identity(&self) -> RootIdentity {
        RootIdentity::from_device_and_inode(self.root.dev, self.root.ino)
    }

    /// The store as it stands, as a link index.
    pub(super) fn links(&self) -> Links {
        Links {
            snapshot: snapshot_of(&self.store),
            declared: self.declared.clone(),
        }
    }

    /// `operations` resolved against the vault, its links judged on the
    /// store as it stands, every one of them resolving.
    pub(super) fn resolution(&self, operations: Vec<Operation>) -> Resolution {
        let view = TreeView::open(&self.vault, &self.exclusions, &self.schema).expect("a vault");
        let name = VaultName::new("notes").expect("a legal vault name");
        let authored = AuthoredPlan::new(VaultAddress::name(name), operations);
        let links = self.links();
        let resolution = crate::planner::resolve::resolve(
            authored,
            self.root_identity(),
            &BTreeSet::new(),
            &view,
            &links.index(),
        )
        .unwrap_or_else(|failure| panic!("the plan resolves: {failure:?}"));
        assert!(
            resolution.unresolved.is_empty(),
            "every operation resolves: {:?}",
            resolution.unresolved
        );
        resolution
    }

    /// `operations` resolved against the vault, every one of them resolving.
    pub(super) fn plan(&self, operations: Vec<Operation>) -> ResolvedPlan {
        self.resolution(operations).plan
    }

    pub(super) fn apply(&mut self, plan: ResolvedPlan) -> ApplyOutcome {
        let links = self.links();
        let applier = Applier {
            anchor: &self.vault,
            root: self.root,
            exclusions: &self.exclusions,
            schema: &self.schema,
            shadows: &self.shadows,
            own_writes: &self.recorded,
            recorder: &self.tape,
            publishing: &|| true,
            overtaken: &|| false,
            links: &links.index(),
            approving: None,
        };
        let outcome = applier.apply(plan, &std::cell::RefCell::new(&mut self.store));
        self.assert_the_record_is_true(&outcome);
        outcome
    }

    /// Every document row and finding the store holds, with the generations
    /// and timestamps that say when they were written taken out.
    pub(super) fn derived(store: &mut Store) -> Vec<String> {
        let mut derived = Vec::new();
        let rows = store
            .begin_request()
            .stored_documents_after_ordered(None, 500, StoredPathOrder::Sensitive)
            .expect("rows");
        for row in rows {
            let facts = store
                .begin_request()
                .stored_facts(&row.path)
                .expect("facts")
                .expect("a listed row");
            derived.push(format!("{facts:?}"));
        }
        let findings = store
            .begin_request()
            .stored_findings_after(None, 500)
            .expect("findings");
        let mut findings: Vec<String> = findings
            .into_iter()
            .map(|(_, finding)| format!("{finding:?}"))
            .collect();
        findings.sort();
        derived.extend(findings);
        derived
            .into_iter()
            .map(|line| {
                without_numbers_after(
                    &without_numbers_after(&line, "generation: "),
                    "derived_at: ",
                )
            })
            .collect()
    }

    /// Every path the store holds a document row at, at its stored spelling.
    pub(super) fn stored_paths(&mut self) -> Vec<String> {
        self.store
            .begin_request()
            .stored_documents_after_ordered(None, 500, StoredPathOrder::Sensitive)
            .expect("rows")
            .into_iter()
            .map(|row| row.path.as_str().to_owned())
            .collect()
    }

    /// The store equals a build from zero over the tree as it stands.
    pub(super) fn assert_store_is_a_build_from_zero(&mut self) {
        let oracle = self.data.join(format!(
            "oracle-{}.sqlite3",
            norn_testkit::scratch::unique_name("from-zero")
        ));
        let mut built = Store::open(&oracle, order_of(&self.vault), crate::DERIVATION_VERSION)
            .expect("a store");
        if let Some(pin) = self
            .store
            .begin_request()
            .vault_schema_pin()
            .expect("a pin read")
        {
            built
                .begin_request()
                .pin_vault_schema(&pin.bytes, &pin.fingerprint)
                .expect("the schema pins");
        }
        heal_from_zero(&mut built, &self.vault, &self.exclusions).expect("a heal");
        assert_eq!(
            Fixture::derived(&mut self.store),
            Fixture::derived(&mut built),
            "the store equals a build from zero over the tree"
        );
    }

    /// Every name under the vault, files and folders, as vault-relative paths.
    pub(super) fn tree(&self) -> Vec<String> {
        fn walk(root: &Path, at: &Path, names: &mut Vec<String>) {
            for entry in std::fs::read_dir(at).expect("a folder") {
                let entry = entry.expect("an entry");
                let path = entry.path();
                let name = path.strip_prefix(root).expect("below the root");
                if name.starts_with(".norn") {
                    continue;
                }
                names.push(name.to_string_lossy().into_owned());
                if entry.file_type().expect("a type").is_dir() {
                    walk(root, &path, names);
                }
            }
        }
        let mut names = Vec::new();
        walk(&self.vault, &self.vault, &mut names);
        names.sort();
        names
    }
}

fn order_of(vault: &Path) -> StoredPathOrder {
    let view =
        TreeView::open(vault, &Default::default(), &SchemaPlace::default()).expect("a vault");
    crate::stored_path_order(view.normalizer().case_sensitivity())
}

fn write_at(vault: &Path, at: &str, content: impl AsRef<[u8]>) {
    let full = vault.join(at);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).expect("a folder");
    }
    std::fs::write(full, content).expect("a file");
}

/// `line` with the digits after every `label` replaced by `_`.
fn without_numbers_after(line: &str, label: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find(label) {
        out.push_str(&rest[..at + label.len()]);
        rest =
            rest[at + label.len()..].trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
        out.push('_');
    }
    out.push_str(rest);
    out
}

pub(super) fn applied(outcome: ApplyOutcome) -> super::Applied {
    match outcome {
        ApplyOutcome::Applied(applied) => applied,
        other => panic!("the plan applies: {other:?}"),
    }
}

pub(super) fn results(applied: &super::Applied) -> Vec<(String, TargetResult)> {
    applied
        .targets
        .iter()
        .map(|target| (target.path.as_str().to_string(), target.result))
        .collect()
}

/// Every target lands, folders made and removed match the plan's forecast,
/// and the committed store equals a build from zero.
#[test]
fn a_plan_lands_every_target_and_commits_what_a_build_from_zero_holds() {
    let mut fixture = Fixture::new(&[
        ("a.md", "# A\n\nstatus draft\n"),
        ("inbox/sub/b.md", "# B\n\nlinks [[a]]\n"),
        ("gone.md", "# Gone\n"),
    ]);
    let resolution = fixture.resolution(vec![
        editing("a.md", "draft", "final"),
        moving("inbox/sub/b.md", "archive/b.md"),
        deleting("gone.md"),
        creating("fresh/deep/c.md", "# C\n"),
    ]);
    assert!(
        !resolution.forecast.folders_made.is_empty()
            && !resolution.forecast.folders_removed.is_empty(),
        "{:?}",
        resolution.forecast
    );
    let applied = applied(fixture.apply(resolution.plan));
    assert_eq!(
        results(&applied),
        vec![
            ("a.md".to_string(), TargetResult::Wrote),
            ("archive/b.md".to_string(), TargetResult::Wrote),
            ("fresh/deep/c.md".to_string(), TargetResult::Wrote),
            ("gone.md".to_string(), TargetResult::Wrote),
            ("inbox/sub/b.md".to_string(), TargetResult::Wrote),
        ]
    );
    assert_eq!(
        fixture.read("a.md").as_deref(),
        Some("# A\n\nstatus final\n")
    );
    assert_eq!(
        fixture.read("archive/b.md").as_deref(),
        Some("# B\n\nlinks [[a]]\n")
    );
    assert_eq!(fixture.read("fresh/deep/c.md").as_deref(), Some("# C\n"));
    assert_eq!(
        fixture.tree(),
        vec![
            "a.md",
            "archive",
            "archive/b.md",
            "fresh",
            "fresh/deep",
            "fresh/deep/c.md",
        ]
    );
    assert_eq!(applied.folders_made, resolution.forecast.folders_made);
    assert_eq!(applied.folders_removed, resolution.forecast.folders_removed);
    assert_eq!(applied.changeset, norn_wire::ChangesetOutcome::Committed);
    fixture.assert_store_is_a_build_from_zero();
}

impl Fixture {
    /// The names in the shadow home: every shadow a stage left behind.
    pub(super) fn shadows_left(&self) -> Vec<String> {
        match std::fs::read_dir(self.shadows.directory()) {
            Ok(entries) => entries
                .map(|entry| {
                    entry
                        .expect("an entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

pub(super) fn refused(outcome: ApplyOutcome) -> super::outcome::Refused {
    match outcome {
        ApplyOutcome::Refused(refused) => *refused,
        other => panic!("the plan is refused: {other:?}"),
    }
}

/// A refusal met while staging a later target discards what was staged
/// before it: creates and removals publish nothing, no folder is made, no
/// shadow is left, and no write is recorded.
#[test]
fn a_staging_refusal_publishes_nothing_creates_and_removals_included() {
    let mut fixture = Fixture::new(&[("c.md", "# C\n"), ("keep.md", "# Keep\n")]);
    let plan = fixture.plan(vec![
        creating("b.md", "# B\n"),
        deleting("c.md"),
        creating("x/c.md", "# X\n"),
    ]);
    fixture.write("x", "a file where a folder goes\n");
    let before = fixture.tree();
    let refused = refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::name_taken(path("x/c.md"))]
    );
    assert_eq!(fixture.tree(), before, "nothing was published");
    assert!(fixture.shadows_left().is_empty());
    assert!(fixture.recorded.calls.borrow().is_empty());
}

fn present(content: &str) -> norn_wire::FileState {
    norn_wire::FileState::present(crate::planner::compose::content_hash(content.as_bytes()))
}

/// Foreign edits refuse with every drifted target sorted and marked, drop
/// already-landed operations, and refresh remaining edits and frontmatter
/// writes against current file contents so the fresh plan applies cleanly.
#[test]
fn a_refused_plan_answers_a_fresh_plan_that_applies() {
    let mut fixture = Fixture::new(&[
        ("a.md", "status draft\n"),
        ("b.md", "# B\nold\n"),
        ("c.md", "# C\ndraft\n"),
        ("f.md", "---\nstatus: draft\ntags:\n  - x\n---\n"),
    ]);
    let plan = fixture.plan(vec![
        editing("a.md", "draft", "final"),
        editing("b.md", "old", "new"),
        editing("c.md", "draft", "done"),
        setting("f.md", "status", norn_wire::AuthoredValue::string("done")),
        Operation::new(OperationKind::push_frontmatter(
            norn_wire::WriteTarget::path(path("f.md")),
            "tags",
            norn_wire::AuthoredValue::string("y"),
        )),
    ]);
    fixture.foreign("a.md", "status final\n");
    fixture.foreign("b.md", "# B\nold\nforeign\n");
    let foreign_f = "---\nstatus: draft\ntags:\n  - x\n  - z\n---\n";
    fixture.foreign("f.md", foreign_f);
    let refused = refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![
            norn_wire::RefusedCheck::drifted(path("b.md"), present("# B\nold\nforeign\n")),
            norn_wire::RefusedCheck::drifted(path("f.md"), present(foreign_f)),
        ]
    );
    assert_eq!(refused.forecast.drifted, vec![path("b.md"), path("f.md")]);
    assert!(refused.unresolved.is_empty(), "{:?}", refused.unresolved);
    assert_eq!(refused.plan.operations.len(), 4);
    assert_eq!(fixture.read("c.md").as_deref(), Some("# C\ndraft\n"));
    applied(fixture.apply(refused.plan));
    assert_eq!(fixture.read("b.md").as_deref(), Some("# B\nnew\nforeign\n"));
    assert_eq!(fixture.read("c.md").as_deref(), Some("# C\ndone\n"));
    assert_eq!(
        fixture.read("f.md").as_deref(),
        Some("---\nstatus: done\ntags:\n  - x\n  - z\n  - y\n---\n")
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// A resolved plan applied to another root is refused with no plan.
#[test]
fn a_plan_for_another_root_is_refused_with_no_plan() {
    let mut fixture = Fixture::new(&[("a.md", "draft\n")]);
    let mut plan = fixture.plan(vec![editing("a.md", "draft", "final")]);
    plan.root = RootIdentity::from_device_and_inode(0, 0);
    match fixture.apply(plan) {
        ApplyOutcome::RootChanged {
            expected, found, ..
        } => {
            assert_eq!(expected, RootIdentity::from_device_and_inode(0, 0));
            assert_eq!(found, fixture.root_identity());
        }
        other => panic!("the root refuses: {other:?}"),
    }
    assert_eq!(fixture.read("a.md").as_deref(), Some("draft\n"));
}

/// Re-sending a partially landed resolved plan finishes it and a second
/// re-send is Found with no new writes; re-planning conditioned operations
/// after they apply refuses rather than repeating them.
#[test]
fn re_sending_a_resolved_plan_finishes_it() {
    let mut fixture = Fixture::new(&[("inbox/a.md", "# A\n"), ("b.md", "old\n")]);
    let plan = fixture.plan(vec![
        moving("inbox/a.md", "archive/a.md"),
        editing("b.md", "old", "new"),
    ]);
    fixture.write("archive/a.md", "# A\n");
    let finished = applied(fixture.apply(plan.clone()));
    assert_eq!(
        results(&finished),
        vec![
            ("archive/a.md".to_string(), TargetResult::Found),
            ("b.md".to_string(), TargetResult::Wrote),
            ("inbox/a.md".to_string(), TargetResult::Wrote),
        ]
    );
    assert_eq!(fixture.tree(), vec!["archive", "archive/a.md", "b.md"]);
    fixture.assert_store_is_a_build_from_zero();
    let again = applied(fixture.apply(plan));
    assert!(
        again
            .targets
            .iter()
            .all(|target| target.result == TargetResult::Found)
    );
    assert_eq!(fixture.recorded.calls.borrow().len(), 2);

    let mut fixture = Fixture::new(&[("a.md", "count 1\n")]);
    let seen = crate::planner::compose::content_hash(b"count 1\n");
    let operations = vec![editing("a.md", "1", "11").with_conditions(vec![
        norn_wire::AuthorCondition::content_hash(path("a.md"), seen),
    ])];
    applied(fixture.apply(fixture.plan(operations.clone())));
    let view = TreeView::open(&fixture.vault, &fixture.exclusions, &SchemaPlace::default())
        .expect("a vault");
    let name = VaultName::new("notes").expect("a legal vault name");
    let again = resolve(
        AuthoredPlan::new(VaultAddress::name(name), operations),
        fixture.root_identity(),
        &BTreeSet::new(),
        &view,
    )
    .expect("the operations plan");
    assert!(again.plan.operations.is_empty());
    assert_eq!(again.unresolved.len(), 1);
    assert_eq!(fixture.read("a.md").as_deref(), Some("count 11\n"));
}

impl Fixture {
    /// A vault holding `files` whose store pins the schema `schema`.
    pub(super) fn with_schema(schema: &str, files: &[(&str, &str)]) -> Fixture {
        let mut fixture = Fixture::new(files);
        fixture.pin(schema);
        fixture
    }

    /// Pin `schema` in the store and derive the vault under it.
    pub(super) fn pin(&mut self, schema: &str) {
        self.store
            .begin_request()
            .pin_vault_schema(schema.as_bytes(), "applier-test-schema")
            .expect("the schema pins");
        heal_from_zero(&mut self.store, &self.vault, &self.exclusions).expect("a heal");
        self.declared = crate::production::pinned_declaration(&mut self.store)
            .expect("a pin")
            .content_model()
            .clone();
    }
}

pub(super) const TAG_SCHEMA: &str =
    "version: 1\ntags:\n  declared: [project]\n  undeclared: report\n";

/// A plan refuses only schema violations it introduces, judged against each
/// written document's lineage source (never a deleted neighbor), and allows
/// standing undeclared tags kept across frontmatter or body rewrites.
#[test]
fn a_plan_refuses_only_the_schema_violations_it_introduces() {
    let mut fixture = Fixture::with_schema(
        TAG_SCHEMA,
        &[
            ("a.md", "# A\n#project\n"),
            ("b.md", "---\ntags: [legacy]\n---\n# B\nold\n"),
            ("inbox/c.md", "# C\n#legacy\n"),
        ],
    );
    let named = |checks: &[norn_wire::RefusedCheck]| -> Vec<(String, Option<String>)> {
        checks
            .iter()
            .map(|check| match check {
                norn_wire::RefusedCheck::SchemaViolation { violation, .. } => (
                    violation.path.as_str().to_string(),
                    violation.target.clone(),
                ),
                other => panic!("a schema check: {other:?}"),
            })
            .collect()
    };
    let introduced = refused_for(fixture.apply(fixture.plan(vec![
        editing("a.md", "#project", "#project #stray"),
        creating("d.md", "# D\n#other\n"),
        deleting("inbox/c.md"),
        creating("new.md", "# New\n#legacy\n"),
    ])));
    assert_eq!(
        named(&introduced),
        vec![
            ("a.md".to_string(), Some("stray".to_string())),
            ("d.md".to_string(), Some("other".to_string())),
            ("new.md".to_string(), Some("legacy".to_string())),
        ]
    );
    assert_eq!(fixture.read("a.md").as_deref(), Some("# A\n#project\n"));

    let standing = applied(fixture.apply(fixture.plan(vec![
        setting("b.md", "tags", tag_list(&[])),
        editing("b.md", "old", "new #legacy"),
        moving("inbox/c.md", "archive/c.md"),
    ])));
    assert!(standing.forced.is_empty());
    fixture.assert_store_is_a_build_from_zero();
}

/// A schema refusal before publication resolves every operation again and
/// previews identically to its apply.
#[test]
fn a_schema_refusal_before_publication_resolves_every_operation_again() {
    for operations in [
        vec![
            creating("archive/d.md", "# D\n#other\n"),
            moving("inbox/c.md", "archive/c.md"),
        ],
        vec![
            moving("inbox/c.md", "archive/c.md"),
            creating("d.md", "# D\n#other\n"),
        ],
    ] {
        let mut fixture = Fixture::with_schema(
            TAG_SCHEMA,
            &[("a.md", "# A\n#project\n"), ("inbox/c.md", "# C\n")],
        );
        let before = fixture.tree();
        let plan = fixture.plan(operations.clone());
        let previewed = fixture
            .preview(plan.clone())
            .expect_err("a preview of a schema-refused plan is refused");
        let answered = fixture
            .apply(plan.clone())
            .into_wire()
            .expect("a refusal is answered")
            .expect_err("an apply of a schema-refused plan is refused");
        assert_eq!(previewed, answered, "{operations:?}");
        let refused = refused(fixture.apply(plan));
        assert_eq!(fixture.tree(), before, "nothing was published");
        assert!(refused.unresolved.is_empty(), "{:?}", refused.unresolved);
        assert_eq!(refused.plan.operations.len(), operations.len());
    }
}

/// A move whose source was removed or overwritten by another writer before
/// its destination landed is drift, leaving the move (and its chain)
/// unresolved while independent operations still refresh.
#[test]
fn a_move_whose_source_another_writer_removed_or_replaced_is_drift_and_unresolved() {
    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("b.md", "# B\n"), ("e.md", "e\n")]);
    let plan = fixture.plan(vec![
        moving("b.md", "c.md"),
        moving("a.md", "b.md"),
        editing("e.md", "e", "E"),
    ]);
    fixture.foreign("b.md", "# A\n");
    let outcome = refused(fixture.apply(plan));
    assert_eq!(
        outcome.checks,
        vec![norn_wire::RefusedCheck::drifted(
            path("b.md"),
            present("# A\n")
        )]
    );
    let unresolved: Vec<&Operation> = outcome
        .unresolved
        .iter()
        .map(|left| &left.operation)
        .collect();
    assert_eq!(
        unresolved,
        vec![&moving("b.md", "c.md"), &moving("a.md", "b.md")]
    );
    assert_eq!(outcome.plan.operations, vec![editing("e.md", "e", "E")]);

    let mut fixture = Fixture::new(&[("x.md", "# X\n")]);
    let plan = fixture.plan(vec![moving("x.md", "y.md")]);
    std::fs::remove_file(fixture.vault.join("x.md")).expect("another writer removes it");
    heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions).expect("a heal");
    let refused = refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::drifted(
            path("x.md"),
            norn_wire::FileState::absent()
        )]
    );
    assert_eq!(refused.unresolved.len(), 1);
    assert!(refused.plan.operations.is_empty());
}

/// Every publication is recorded as an own write in phase and dependency
/// order (creates, replaces, removals; targets drawing on a source before
/// that source is replaced), while found targets record nothing.
#[test]
fn each_publication_is_recorded_in_phase_and_dependency_order() {
    let mut fixture = Fixture::new(&[("a.md", "a\n"), ("inbox/b.md", "b\n")]);
    let plan = fixture.plan(vec![
        editing("a.md", "a", "A"),
        moving("inbox/b.md", "b.md"),
        creating("c.md", "c\n"),
    ]);
    fixture.write("c.md", "c\n");
    applied(fixture.apply(plan));
    assert_eq!(
        *fixture.recorded.calls.borrow(),
        vec![
            (PathBuf::from("b.md"), true),
            (PathBuf::from("a.md"), true),
            (PathBuf::from("inbox/b.md"), true),
        ]
    );

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("b.md", "B\n")]);
    let plan = fixture.plan(vec![
        deleting("b.md"),
        moving("a.md", "b.md"),
        creating("a.md", "N\n"),
    ]);
    applied(fixture.apply(plan));
    assert_eq!(
        *fixture.recorded.calls.borrow(),
        vec![(PathBuf::from("b.md"), true), (PathBuf::from("a.md"), true)]
    );
    assert_eq!(fixture.read("b.md").as_deref(), Some("A\n"));
    assert_eq!(fixture.read("a.md").as_deref(), Some("N\n"));
}

/// **Mark invariance.** The same changes committed marked composed and marked
/// derived read the same derivation counters: the mark changes no statement
/// the store runs.
#[test]
fn a_changeset_reads_the_same_counters_marked_composed_or_derived() {
    use crate::production::{PlanEffect, commit_plan_changeset};
    use norn_store::IncrementProvenance;

    let reading = |provenance: IncrementProvenance| {
        let mut fixture = Fixture::with_schema(
            TAG_SCHEMA,
            &[
                ("a.md", "# A\n[[b]]\n"),
                ("b.md", "# B\n"),
                ("c.md", "# C\n"),
            ],
        );
        fixture.write("a.md", "# A\n[[c]] #stray\n");
        fixture.write("d.md", "---\ntitle: D\n---\n# D\n[[a]]\n");
        std::fs::remove_file(fixture.vault.join("c.md")).expect("a removal");
        let effect = |at: &str, content: Option<&str>| PlanEffect {
            path: norn_store::DocumentPath::new(at).expect("a path"),
            holds: content.map(|content| norn_fs::ContentHash::of(content.as_bytes())),
        };
        let effects = [
            effect("a.md", Some("# A\n[[c]] #stray\n")),
            effect("c.md", None),
            effect("d.md", Some("---\ntitle: D\n---\n# D\n[[a]]\n")),
        ];
        commit_plan_changeset(
            &mut fixture.store,
            &fixture.vault,
            &fixture.exclusions,
            &effects,
            provenance,
        )
        .expect("the changeset commits")
    };
    let composed = reading(IncrementProvenance::Composed);
    let derived = reading(IncrementProvenance::Derived);
    assert!(
        composed.readings().any(|(_, value)| value > 0),
        "the changeset moved something"
    );
    assert_eq!(composed, derived);
}

const BETWEEN_PHASES_CHILD: &str = "NORN_APPLIER_BETWEEN_PHASES_CHILD";

/// **Plan memory.** Between staging and publication the applier holds the
/// plan and one fixed-size record per target: no open handle, and none of the
/// bytes of a document it rewrites, however large. The descriptor count is
/// read in a child of its own, where no other case opens a file beside it.
#[test]
fn between_staging_and_publication_the_applier_holds_no_handle_and_no_content() {
    if std::env::var_os(BETWEEN_PHASES_CHILD).is_none() {
        let output = crate::child_gate::output_of_test_binary(
            std::process::Command::new(std::env::current_exe().expect("this binary")).args([
                "--exact",
                "applier::tests::between_staging_and_publication_the_applier_holds_no_handle_and_no_content",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(BETWEEN_PHASES_CHILD, "1"),
        )
        .expect("the child runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let large = format!("# Large\nstatus draft\n{}", "x".repeat(4 << 20));
    let mut fixture = Fixture::new(&[("large.md", &large), ("b.md", "b\n")]);
    let plan = fixture.plan(vec![
        editing("large.md", "draft", "final"),
        creating("new/c.md", "c\n"),
        deleting("b.md"),
    ]);
    let view = TreeView::open(&fixture.vault, &fixture.exclusions, &SchemaPlace::default())
        .expect("a vault");
    let declared = crate::production::pinned_declaration(&mut fixture.store).expect("a schema");
    let links = fixture.links();
    let before = norn_testkit::process::open_fd_count().expect("a count");
    let ground = super::place::Ground {
        vault: &fixture.vault,
        root: fixture.root,
        schema: &fixture.schema,
    };
    let staged = super::stage::check_and_stage(
        (&ground, &fixture.shadows),
        &plan,
        &view,
        &declared,
        &links.index(),
        &mut super::schema::Citations::default(),
        false,
    )
    .expect("the plan stages");
    let between = norn_testkit::process::open_fd_count().expect("a count");
    assert_eq!(between, before, "staging leaves no handle open");
    assert_eq!(staged.targets.len(), 3);
    let held = format!("{staged:?}");
    assert!(
        held.len() < 3 * 1024,
        "the staged records hold no content: {} bytes of record",
        held.len()
    );
    let publisher = super::publish::Publisher {
        ground,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
    };
    let (_, stopped) = publisher.publish(&plan, staged);
    assert!(stopped.is_none(), "{stopped:?}");
    assert!(
        fixture
            .read("large.md")
            .expect("landed")
            .contains("status final")
    );
}

/// Changeset commit failures leave applied plans healing and keep original
/// targets to heal when a refusal's confirmed progress cannot commit.
#[test]
fn a_changeset_that_cannot_commit_answers_healing_for_applied_and_refused_progress() {
    let mut fixture = Fixture::new(&[("a.md", "draft\n")]);
    let plan = fixture.plan(vec![editing("a.md", "draft", "final")]);
    norn_store::induced_failure::execute_out_of_band(
        &mut fixture.store,
        "CREATE TRIGGER refuse_every_write BEFORE UPDATE ON documents \
         BEGIN SELECT RAISE(ABORT, 'induced'); END;",
    )
    .expect("the trigger lands");
    let applied = applied(fixture.apply(plan));
    assert_eq!(applied.changeset, norn_wire::ChangesetOutcome::Healing);
    assert_eq!(fixture.read("a.md").as_deref(), Some("final\n"));

    let mut fixture = Fixture::new(&[("e.md", "draft\n"), ("gone.md", "gone\n")]);
    let plan = fixture.plan(vec![editing("e.md", "draft", "final"), deleting("gone.md")]);
    norn_store::induced_failure::execute_out_of_band(
        &mut fixture.store,
        "CREATE TRIGGER refuse_death BEFORE DELETE ON documents BEGIN SELECT RAISE(ABORT, 'induced'); END;",
    )
    .expect("the changeset failure is arranged");
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::remove_file(anchor.join("gone.md")).expect("another writer completes the removal");
        std::fs::write(anchor.join("e.md"), "foreign\n")
            .expect("another writer removes the anchor");
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let outcome = applier.apply(plan, &RefCell::new(&mut fixture.store));
    assert!(outcome.owes_a_heal());
    let view = TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema)
        .expect("the tree reads");
    let expected = ["e.md", "gone.md"]
        .into_iter()
        .map(|at| view.normalizer().normalize(Path::new(at)).unwrap())
        .collect();
    assert_eq!(outcome.heal(view.normalizer()).vault_roots(), &expected);
    let envelope = outcome.into_wire().unwrap().expect_err("no publication");
    let norn_wire::ErrorDetail::PlanRefused {
        plan: fresh,
        landed,
        ..
    } = envelope.detail()
    else {
        panic!("a refused attempt: {envelope:?}");
    };
    assert!(
        fresh
            .as_ref()
            .expect("a full answer")
            .transitions
            .is_empty()
    );
    assert_eq!(*landed, vec![path("gone.md")]);
    assert_eq!(fixture.stored_paths(), vec!["e.md", "gone.md"]);
}

/// Interruptions report suffixes completed after staging, exclude targets
/// changed after staging or move sources whose destination never landed, and
/// retain confirmed move destinations in a chain.
#[test]
fn an_interruption_finds_completed_suffix_and_excludes_drifted_or_unlanded_sources() {
    let mut fixture = Fixture::new(&[("e.md", "draft\n"), ("gone.md", "gone\n")]);
    let plan = fixture.plan(vec![
        creating("n.md", "n\n"),
        editing("e.md", "draft", "final"),
        deleting("gone.md"),
    ]);
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::remove_file(anchor.join("gone.md")).unwrap();
        std::fs::write(anchor.join("e.md"), "foreign\n").unwrap();
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let envelope = applier
        .apply(plan, &RefCell::new(&mut fixture.store))
        .into_wire()
        .unwrap()
        .expect_err("interrupted");
    let norn_wire::ErrorDetail::PlanInterrupted { landed, .. } = envelope.detail() else {
        panic!("{envelope:?}");
    };
    assert_eq!(*landed, vec![path("gone.md"), path("n.md")]);
    assert_eq!(fixture.stored_paths(), vec!["e.md", "n.md"]);
    assert!(fixture.shadows_left().is_empty());

    // Pre-landed targets modified after staging are not reported as landed.
    for prefix in [true, false] {
        let mut fixture = Fixture::new(&[("e.md", "draft\n"), ("gone.md", "G\n")]);
        let plan = if prefix {
            let plan = fixture.plan(vec![
                creating("n.md", "N\n"),
                editing("e.md", "draft", "final"),
            ]);
            fixture.write("n.md", "N\n");
            plan
        } else {
            let plan = fixture.plan(vec![
                creating("n.md", "N\n"),
                editing("e.md", "draft", "final"),
                deleting("gone.md"),
            ]);
            std::fs::remove_file(fixture.vault.join("gone.md")).unwrap();
            plan
        };
        let links = fixture.links();
        let anchor = fixture.vault.clone();
        let publishing = || {
            if prefix {
                std::fs::write(anchor.join("n.md"), "foreign\n").unwrap();
            } else {
                std::fs::write(anchor.join("e.md"), "foreign\n").unwrap();
                std::fs::write(anchor.join("gone.md"), "foreign\n").unwrap();
            }
            true
        };
        let applier = Applier {
            anchor: &fixture.vault,
            root: fixture.root,
            exclusions: &fixture.exclusions,
            schema: &fixture.schema,
            shadows: &fixture.shadows,
            own_writes: &fixture.recorded,
            recorder: &fixture.tape,
            publishing: &publishing,
            overtaken: &|| false,
            links: &links.index(),
            approving: None,
        };
        let envelope = applier
            .apply(plan, &RefCell::new(&mut fixture.store))
            .into_wire()
            .unwrap()
            .unwrap_err();
        if prefix {
            let norn_wire::ErrorDetail::PlanRefused { landed, .. } = envelope.detail() else {
                panic!("{envelope:?}");
            };
            assert!(landed.is_empty());
        } else {
            let norn_wire::ErrorDetail::PlanInterrupted { landed, .. } = envelope.detail() else {
                panic!("{envelope:?}");
            };
            assert_eq!(*landed, vec![path("n.md")]);
        }
    }

    // Missing move source with unlanded destination is drift, not landed.
    let mut fixture = Fixture::new(&[("a.md", "A\n")]);
    let plan = fixture.plan(vec![
        creating("0-new.md", "N\n"),
        creating("1-blocked.md", "B\n"),
        moving("a.md", "b.md"),
    ]);
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::remove_file(anchor.join("a.md")).unwrap();
        std::fs::write(anchor.join("1-blocked.md"), "foreign\n").unwrap();
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let envelope = applier
        .apply(plan, &RefCell::new(&mut fixture.store))
        .into_wire()
        .unwrap()
        .unwrap_err();
    let norn_wire::ErrorDetail::PlanInterrupted { landed, .. } = envelope.detail() else {
        panic!("{envelope:?}");
    };
    assert_eq!(*landed, vec![path("0-new.md")]);

    // Chain keeps a confirmed destination as evidence for its source.
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("b.md", "B\n")]);
    let plan = fixture.plan(vec![
        creating("0-new.md", "N\n"),
        creating("1-blocked.md", "X\n"),
        moving("b.md", "c.md"),
        moving("a.md", "b.md"),
    ]);
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::remove_file(anchor.join("a.md")).unwrap();
        std::fs::write(anchor.join("b.md"), "A\n").unwrap();
        std::fs::write(anchor.join("1-blocked.md"), "foreign\n").unwrap();
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let envelope = applier
        .apply(plan, &RefCell::new(&mut fixture.store))
        .into_wire()
        .unwrap()
        .unwrap_err();
    let norn_wire::ErrorDetail::PlanInterrupted { landed, .. } = envelope.detail() else {
        panic!("{envelope:?}");
    };
    assert_eq!(*landed, vec![path("0-new.md"), path("a.md")]);
}

/// Whether the scratch volume folds case, standing the case down where it
/// does not (and failing it on macOS, whose volume folds).
pub(super) fn volume_folds(case: &str) -> bool {
    let scratch = Scratch::new("applier-folding");
    let folding = norn_testkit::churn::folding(scratch.root()).expect("the volume answers");
    norn_testkit::churn::runs_where_the_volume_folds(folding, case)
}

/// On a root that folds case, a case-only rename with an edit publishes as
/// one respell, recording both acts and leaving only the new spelling stored.
#[test]
fn a_case_only_rename_on_a_folding_root_publishes_as_one_respell() {
    if !volume_folds("a_case_only_rename_on_a_folding_root_publishes_as_one_respell") {
        return;
    }
    let mut fixture = Fixture::new(&[("Note.md", "# Note\ndraft\n")]);
    let plan = fixture.plan(vec![
        editing("Note.md", "draft", "final"),
        moving("Note.md", "note.md"),
    ]);
    let respelled = applied(fixture.apply(plan.clone()));
    assert_eq!(
        results(&respelled),
        vec![
            ("Note.md".to_string(), TargetResult::Wrote),
            ("note.md".to_string(), TargetResult::Wrote),
        ]
    );
    assert_eq!(fixture.tree(), vec!["note.md"]);
    assert_eq!(fixture.read("note.md").as_deref(), Some("# Note\nfinal\n"));
    assert_eq!(
        *fixture.recorded.calls.borrow(),
        vec![
            (PathBuf::from("Note.md"), true),
            (PathBuf::from("note.md"), true)
        ]
    );
    assert_eq!(fixture.stored_paths(), vec!["note.md".to_string()]);
    fixture.assert_store_is_a_build_from_zero();
    let again = applied(fixture.apply(plan));
    assert!(
        again
            .targets
            .iter()
            .all(|target| target.result == TargetResult::Found)
    );
}

/// Every outcome crosses under the wire's code for it, and every one given
/// after the plan was checked carries a resolved plan.
#[test]
fn each_outcome_crosses_under_its_wire_code() {
    use norn_wire::{ChangesetOutcome, ErrorDetail, Forecast, InterruptionCause, ReasonCode};

    let fixture = Fixture::new(&[("a.md", "a\n")]);
    let plan = fixture.plan(vec![deleting("a.md")]);
    let applied_report = ApplyOutcome::Applied(super::Applied {
        plan: plan.clone(),
        changeset: ChangesetOutcome::Committed,
        targets: Vec::new(),
        folders_made: Vec::new(),
        folders_removed: Vec::new(),
        links: super::CheckedLinks::default(),
        forced: Vec::new(),
        citations: super::schema::Citations::default(),
    })
    .into_wire()
    .expect("an applied plan is answered")
    .expect("an applied plan is a report");
    assert!(
        matches!(applied_report, norn_wire::ApplyReport::Applied { plan: carried, .. } if carried == plan)
    );
    let code = |outcome: ApplyOutcome| {
        let envelope = outcome
            .into_wire()
            .expect("a refusal is answered")
            .expect_err("a refusal");
        let carries_plan = match envelope.detail() {
            ErrorDetail::PlanRefused { .. }
            | ErrorDetail::PlanInterrupted { .. }
            | ErrorDetail::WriteFailed { .. } => true,
            ErrorDetail::RootChanged { .. } | ErrorDetail::PlanInvalid { .. } => false,
            other => panic!("an apply's own detail: {other:?}"),
        };
        (envelope.code().clone(), carries_plan)
    };
    assert_eq!(
        code(ApplyOutcome::Refused(Box::new(super::outcome::Refused {
            plan: plan.clone(),
            forecast: Forecast::new(Vec::new(), Vec::new(), Vec::new()),
            checks: Vec::new(),
            citations: super::schema::Citations::default(),
            unresolved: Vec::new(),
            landed: Vec::new(),
            healing: Vec::new(),
        }))),
        (ReasonCode::VaultPlanRefused, true)
    );
    assert_eq!(
        code(ApplyOutcome::RootChanged {
            expected: fixture.root_identity(),
            found: RootIdentity::from_device_and_inode(0, 0),
            healing: Vec::new(),
        }),
        (ReasonCode::VaultRootChanged, false)
    );
    assert_eq!(
        code(ApplyOutcome::Invalid(
            norn_wire::PlanFault::transitions_disagree(vec![path("a.md")])
        )),
        (ReasonCode::RequestPlanInvalid, false)
    );
    assert_eq!(
        code(ApplyOutcome::Interrupted(Box::new(super::Interrupted {
            plan: plan.clone(),
            landed: vec![path("a.md")],
            cause: InterruptionCause::io_failure("a sync failed"),
            forced: Vec::new(),
            citations: super::schema::Citations::default(),
            changeset: ChangesetOutcome::Committed,
        }))),
        (ReasonCode::VaultPlanInterrupted, true)
    );
    assert_eq!(
        code(ApplyOutcome::WriteFailed {
            plan,
            detail: "a disk filled".to_string(),
            healing: Vec::new(),
            landed: Vec::new(),
        }),
        (ReasonCode::VaultWriteFailed, true)
    );
}

impl Fixture {
    /// Apply `plan`, which does not describe its operations, and hold that it
    /// answers `request/plan-invalid` with nothing published: no name
    /// changed, no content changed, no write recorded and no shadow left.
    /// The files it disagrees at are returned.
    fn refuses_disagreeing(&mut self, plan: ResolvedPlan) -> Vec<DocumentPath> {
        let before: Vec<(String, Option<String>)> = self
            .tree()
            .into_iter()
            .map(|name| {
                let content = self.read(&name);
                (name, content)
            })
            .collect();
        let envelope = self
            .apply(plan)
            .into_wire()
            .expect("a refusal is answered")
            .expect_err("the plan is refused");
        assert_eq!(envelope.code(), &norn_wire::ReasonCode::RequestPlanInvalid);
        let paths = match envelope.detail() {
            norn_wire::ErrorDetail::PlanInvalid {
                fault: norn_wire::PlanFault::TransitionsDisagree { paths, .. },
                ..
            } => paths.clone(),
            other => panic!("the plan's transitions disagree with its operations: {other:?}"),
        };
        let after: Vec<(String, Option<String>)> = self
            .tree()
            .into_iter()
            .map(|name| {
                let content = self.read(&name);
                (name, content)
            })
            .collect();
        assert_eq!(after, before, "nothing was published");
        assert!(self.recorded.calls.borrow().is_empty(), "no write recorded");
        assert!(self.shadows_left().is_empty(), "{:?}", self.shadows_left());
        paths
    }
}

/// Invalid plan shapes are refused before publication without touching disk:
/// unexpanded `where`/folder/rule targets, misplaced cascades, missing or
/// extra transitions, duplicate transitions, wrong-case transitions on
/// case-sensitive roots, and multi-file shape disagreements.
#[test]
fn invalid_plan_shapes_are_refused_before_publication() {
    let folder = |text: &str| norn_wire::FolderPath::new(text).expect("a folder");
    let cascade = vec![norn_wire::LinkRewrite::new(
        path("b.md"),
        norn_wire::LinkFamily::Wikilink,
        "a",
        "c",
    )];
    for (extra, fault) in [
        (
            Operation::new(norn_wire::OperationKind::set_frontmatter(
                norn_wire::WriteTarget::matching(Vec::new()),
                "status",
                norn_wire::AuthoredValue::string("done"),
            )),
            norn_wire::PlanFault::unexpanded_target(vec![1]),
        ),
        (
            Operation::new(norn_wire::OperationKind::move_folder(
                folder("notes"),
                folder("archive"),
            )),
            norn_wire::PlanFault::unexpanded_target(vec![1]),
        ),
        (
            Operation::new(norn_wire::OperationKind::create_by_rule(
                None,
                norn_wire::Variables::default(),
                norn_wire::ValueMap::default(),
                None,
            )),
            norn_wire::PlanFault::unexpanded_rule(vec![1]),
        ),
        (
            editing("a.md", "final", "done").with_cascade(cascade.clone()),
            norn_wire::PlanFault::misplaced_cascade(vec![1]),
        ),
        (
            deleting("b.md").with_cascade(cascade.clone()),
            norn_wire::PlanFault::misplaced_cascade(vec![1]),
        ),
        (
            breaking("b.md").with_cascade(cascade),
            norn_wire::PlanFault::misplaced_cascade(vec![1]),
        ),
    ] {
        let mut fixture = Fixture::new(&[("a.md", "draft\n")]);
        let mut plan = fixture.plan(vec![editing("a.md", "draft", "final")]);
        plan.operations.push(extra);
        let envelope = fixture
            .apply(plan)
            .into_wire()
            .expect("a refusal is answered")
            .expect_err("the plan is refused");
        assert_eq!(envelope.code(), &norn_wire::ReasonCode::RequestPlanInvalid);
        assert_eq!(
            envelope.detail(),
            &norn_wire::ErrorDetail::plan_invalid(fault)
        );
    }

    let mut fixture = Fixture::new(&[("a.md", "draft\n"), ("c.md", "# C\n")]);
    // Dropped destination transition
    let mut dropped_dest = fixture.plan(vec![moving("a.md", "b.md")]);
    dropped_dest
        .transitions
        .retain(|transition| transition.path != path("b.md"));
    assert_eq!(
        fixture.refuses_disagreeing(dropped_dest),
        vec![path("b.md")]
    );

    // Missing + extra (with wrong before-state -> invalid, not drift)
    let mut mixed = fixture.plan(vec![
        editing("a.md", "draft", "final"),
        creating("n.md", "# N\n"),
    ]);
    mixed
        .transitions
        .retain(|transition| transition.path != path("n.md"));
    mixed.transitions.push(norn_wire::Transition::new(
        path("c.md"),
        present("not what c holds\n"),
        norn_wire::FileState::absent(),
    ));
    assert_eq!(
        fixture.refuses_disagreeing(mixed),
        vec![path("c.md"), path("n.md")]
    );

    // Duplicate transition
    let mut dup = fixture.plan(vec![editing("a.md", "draft", "final")]);
    dup.transitions.push(dup.transitions[0].clone());
    assert_eq!(fixture.refuses_disagreeing(dup), vec![path("a.md")]);

    // Wrong case on case-sensitive root
    let folds = TreeView::open(&fixture.vault, &Default::default(), &SchemaPlace::default())
        .expect("a vault")
        .normalizer()
        .case_sensitivity()
        == norn_fs::CaseSensitivity::Insensitive;
    let mut cased = fixture.plan(vec![editing("a.md", "draft", "final")]);
    cased.transitions[0].path = path("A.md");
    if folds {
        assert!(
            fixture
                .apply(cased)
                .into_wire()
                .is_some_and(|answer| answer.is_err())
        );
    } else {
        assert_eq!(
            fixture.refuses_disagreeing(cased),
            vec![path("A.md"), path("a.md")]
        );
    }
}

/// **A wikilink rewrite stripped of its cascade is refused, never applied
/// as a change of nothing**, and the fresh plan restores its cascade.
#[test]
fn a_wikilink_rewrite_stripped_of_its_cascade_is_refused_rather_than_dropped() {
    let target = |text: &str| norn_wire::ResolutionTarget::new(text).expect("a target");
    let rewrite = || {
        Operation::new(norn_wire::OperationKind::rewrite_wikilink(
            target("x"),
            target("y"),
        ))
    };
    for alone in [false, true] {
        let mut fixture = Fixture::new(&[
            ("a.md", "draft\n"),
            ("b.md", "[[x]]\n"),
            ("x.md", "X\n"),
            ("y.md", "Y\n"),
        ]);
        let mut plan = fixture.plan(vec![editing("a.md", "draft", "final")]);
        if alone {
            plan.operations.clear();
            plan.transitions.clear();
        }
        plan.operations.push(rewrite());
        let refused = refused(fixture.apply(plan));
        assert_eq!(
            refused.checks,
            [norn_wire::RefusedCheck::condition_unrecorded(
                norn_wire::PlanCondition::link_resolution(
                    norn_wire::LinkKey::new(path("b.md"), norn_wire::LinkFamily::Wikilink, "x"),
                    norn_wire::Resolves::one(path("x.md")),
                    norn_wire::Resolves::one(path("x.md")),
                )
            )],
            "alone: {alone}"
        );
        assert_eq!(
            refused.plan.operations.last(),
            Some(&rewrite().with_cascade(vec![norn_wire::LinkRewrite::new(
                path("b.md"),
                norn_wire::LinkFamily::Wikilink,
                "x",
                "y",
            )])),
            "alone: {alone}"
        );
    }
}

/// Recomposition enforces byte-exact after-states, distinguishes changed
/// before-states as drift, and rejects plans recorded out of requirements
/// order.
#[test]
fn recomposition_checks_exact_after_bytes_before_drift_and_operation_order() {
    let mut fixture = Fixture::new(&[("a.md", "draft\n")]);
    let mut drifted = fixture.plan(vec![editing("a.md", "draft", "final")]);
    drifted.transitions[0].before = present("something else\n");
    let refused = refused(fixture.apply(drifted));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::drifted(
            path("a.md"),
            present("draft\n")
        )]
    );

    let mut made_absent = fixture.plan(vec![editing("a.md", "draft", "final")]);
    made_absent.transitions[0].after = norn_wire::FileState::absent();
    assert_eq!(fixture.refuses_disagreeing(made_absent), vec![path("a.md")]);

    let mut same_as_before = fixture.plan(vec![editing("a.md", "draft", "final")]);
    same_as_before.transitions[0].after = same_as_before.transitions[0].before.clone();
    assert_eq!(
        fixture.refuses_disagreeing(same_as_before),
        vec![path("a.md")]
    );

    // After-state check compares bytes, not semantic YAML equivalence.
    let source = "---\nstatus: draft\n---\n# A\n";
    for recorded in [
        "---\nstatus: final # kept\n---\n# A\n",
        "---\r\nstatus: final\r\n---\r\n# A\r\n",
        "---\nstatus: final\n---\n# A",
    ] {
        let mut fixture = Fixture::new(&[("a.md", source)]);
        let mut plan = fixture.plan(vec![setting(
            "a.md",
            "status",
            norn_wire::AuthoredValue::string("final"),
        )]);
        plan.transitions[0].after = present(recorded);
        assert_eq!(
            fixture.refuses_disagreeing(plan),
            vec![path("a.md")],
            "{recorded:?}"
        );
    }

    // Out of requirements order.
    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("b.md", "# B\n")]);
    let mut plan = fixture.plan(vec![moving("a.md", "b.md"), moving("b.md", "c.md")]);
    plan.operations.reverse();
    assert_eq!(
        fixture.refuses_disagreeing(plan),
        vec![path("a.md"), path("b.md"), path("c.md")]
    );
}

impl Fixture {
    /// A resolved plan written by hand: `operations` and `transitions` as
    /// given, under this vault's root, with no condition.
    pub(super) fn by_hand(
        &self,
        operations: Vec<Operation>,
        transitions: Vec<norn_wire::Transition>,
    ) -> ResolvedPlan {
        let name = VaultName::new("notes").expect("a legal vault name");
        ResolvedPlan::new(
            VaultAddress::name(name),
            self.root_identity(),
            operations,
            transitions,
            Vec::new(),
        )
    }
}

/// A create or removal at a place the vault does not read documents at — the
/// shadow fallback beneath `.norn`, an excluded root, a dot-led folder, or a
/// dotfile — is refused and nothing is written.
#[test]
fn a_target_where_the_vault_reads_no_documents_is_refused() {
    let mut fixture = Fixture::new(&[("a.md", "a\n")]);
    fixture.write("private/p.md", "# P\n");
    fixture.exclusions.push_host(PathBuf::from("private"));
    for at in [
        ".norn/tmp/x.md",
        "private/x.md",
        ".trash/x.md",
        "notes/.x.md",
    ] {
        let plan = fixture.by_hand(
            vec![creating(at, "# X\n")],
            vec![norn_wire::Transition::new(
                path(at),
                norn_wire::FileState::absent(),
                present("# X\n"),
            )],
        );
        assert_eq!(fixture.refuses_disagreeing(plan), vec![path(at)], "{at}");
        assert!(fixture.read(at).is_none(), "{at}: nothing is made there");
    }
    let plan = fixture.by_hand(
        vec![deleting("private/p.md")],
        vec![norn_wire::Transition::new(
            path("private/p.md"),
            present("# P\n"),
            norn_wire::FileState::absent(),
        )],
    );
    assert_eq!(
        fixture.refuses_disagreeing(plan),
        vec![path("private/p.md")]
    );
    assert_eq!(fixture.read("private/p.md").as_deref(), Some("# P\n"));
}

/// Exchanging two documents — directly or through a third temporary name —
/// is a content cycle refused as `PlanFault::ContentCycle`.
#[test]
fn a_plan_with_a_content_cycle_is_invalid() {
    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("b.md", "# B\n")]);
    let direct = fixture.by_hand(
        vec![moving("a.md", "b.md"), moving("b.md", "a.md")],
        vec![
            norn_wire::Transition::new(path("a.md"), present("# A\n"), present("# B\n")),
            norn_wire::Transition::new(path("b.md"), present("# B\n"), present("# A\n")),
        ],
    );
    assert!(matches!(
        fixture.apply(direct),
        ApplyOutcome::Invalid(norn_wire::PlanFault::ContentCycle { .. })
    ));

    let operations = vec![
        moving("a.md", "t.md"),
        moving("b.md", "a.md"),
        moving("t.md", "b.md"),
    ];
    let through_temp = fixture.by_hand(
        operations,
        vec![
            norn_wire::Transition::new(path("a.md"), present("# A\n"), present("# B\n")),
            norn_wire::Transition::new(path("b.md"), present("# B\n"), present("# A\n")),
            norn_wire::Transition::new(
                path("t.md"),
                norn_wire::FileState::absent(),
                norn_wire::FileState::absent(),
            ),
        ],
    );
    match fixture.apply(through_temp) {
        ApplyOutcome::Invalid(norn_wire::PlanFault::ContentCycle { positions, .. }) => {
            assert_eq!(positions, vec![0, 2, 1]);
        }
        other => panic!("the plan is invalid as a content cycle: {other:?}"),
    }
    assert_eq!(fixture.read("a.md").as_deref(), Some("# A\n"));
    assert_eq!(fixture.read("b.md").as_deref(), Some("# B\n"));
    assert!(fixture.recorded.calls.borrow().is_empty());
    assert!(fixture.shadows_left().is_empty());
}

pub(super) fn refused_for(outcome: ApplyOutcome) -> Vec<norn_wire::RefusedCheck> {
    refused(outcome).checks
}

/// A ledger that lets another writer act on one path the moment the applier
/// publishes there: between the publication act and the changeset.
struct Meddling {
    anchor: PathBuf,
    at: PathBuf,
    /// What the other writer leaves at the path.
    leaves: &'static str,
}

impl OwnWriteLedger for Meddling {
    fn acted(&self, act: &Act<'_>) {
        if act.path == self.at {
            std::fs::write(self.anchor.join(act.path), self.leaves).expect("the foreign write");
        }
    }
}

impl Fixture {
    /// Apply `plan` while another writer leaves `leaves` at `at` the moment
    /// the applier publishes there.
    fn apply_meddled(
        &mut self,
        plan: ResolvedPlan,
        at: &str,
        leaves: &'static str,
    ) -> ApplyOutcome {
        let meddling = Meddling {
            anchor: self.vault.clone(),
            at: PathBuf::from(at),
            leaves,
        };
        let links = self.links();
        let applier = Applier {
            anchor: &self.vault,
            root: self.root,
            exclusions: &self.exclusions,
            schema: &self.schema,
            shadows: &self.shadows,
            own_writes: &meddling,
            recorder: &self.tape,
            publishing: &|| true,
            overtaken: &|| false,
            links: &links.index(),
            approving: None,
        };
        applier.apply(plan, &std::cell::RefCell::new(&mut self.store))
    }

    /// The content hash the store holds for `at`, where it holds a row.
    fn stored_hash(&mut self, at: &str) -> Option<String> {
        self.store
            .begin_request()
            .stored_document(&norn_store::DocumentPath::new(at).expect("a path"))
            .expect("a read")
            .map(|row| {
                row.content_hash
                    .expect("a readable fixture has a content hash")
            })
    }
}

/// Foreign edits or recreates landing between publication and the changeset
/// are not committed as the plan's own state and are left to the watcher.
#[test]
fn post_publication_foreign_edits_and_recreates_are_left_to_the_watcher() {
    let mut fixture = Fixture::new(&[("a.md", "draft\n"), ("b.md", "old\n")]);
    let plan = fixture.plan(vec![
        editing("a.md", "draft", "final"),
        editing("b.md", "old", "new"),
    ]);
    let before = fixture.stored_hash("a.md");
    applied(fixture.apply_meddled(plan, "a.md", "foreign\n"));
    assert_eq!(fixture.read("a.md").as_deref(), Some("foreign\n"));
    assert_eq!(fixture.stored_hash("a.md"), before);
    assert_eq!(
        fixture.stored_hash("b.md"),
        Some(norn_fs::ContentHash::of(b"new\n").to_string())
    );
    heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions).expect("a heal");
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("gone.md", "# Gone\n"), ("b.md", "old\n")]);
    let plan = fixture.plan(vec![deleting("gone.md"), editing("b.md", "old", "new")]);
    applied(fixture.apply_meddled(plan, "gone.md", "# Back\n"));
    assert_eq!(fixture.read("gone.md").as_deref(), Some("# Back\n"));
    assert_eq!(
        fixture.stored_hash("gone.md"),
        Some(norn_fs::ContentHash::of(b"# Gone\n").to_string())
    );
    heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions).expect("a heal");
    fixture.assert_store_is_a_build_from_zero();
}

/// Plan conditions on unwritten files refuse when broken, bogus link entries
/// refuse when recomputation disagrees, and dropping an operation's
/// condition is plan-invalid.
#[test]
fn plan_conditions_refuse_when_broken_bogus_or_dropped() {
    let mut fixture = Fixture::new(&[("a.md", "draft\n"), ("b.md", "seen\n")]);
    let seen = crate::planner::compose::content_hash(b"seen\n");
    let plan = fixture.plan(vec![editing("a.md", "draft", "final").with_conditions(
        vec![norn_wire::AuthorCondition::content_hash(
            path("b.md"),
            seen.clone(),
        )],
    )]);
    let mut dropped = plan.clone();
    dropped.conditions.clear();
    assert_eq!(fixture.refuses_disagreeing(dropped), vec![path("b.md")]);

    fixture.foreign("b.md", "changed\n");
    let outcome = refused(fixture.apply(plan));
    assert_eq!(
        outcome.checks,
        vec![norn_wire::RefusedCheck::condition_failed(
            norn_wire::PlanCondition::content_hash(path("b.md"), seen)
        )]
    );
    assert_eq!(fixture.read("a.md").as_deref(), Some("draft\n"));

    let mut fixture = Fixture::new(&[("a.md", "draft\n"), ("b.md", "[[a]]\n")]);
    let mut plan = fixture.plan(vec![editing("a.md", "draft", "final")]);
    let entry = link_entry(
        "b.md",
        "a",
        norn_wire::Resolves::one(path("a.md")),
        norn_wire::Resolves::one(path("a.md")),
    );
    plan.conditions.push(entry.clone());
    let refused = refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::condition_failed(entry)]
    );
}

/// The entry for the wikilink of `holder` written `address`.
fn link_entry(
    holder: &str,
    address: &str,
    before: norn_wire::Resolves,
    after: norn_wire::Resolves,
) -> norn_wire::PlanCondition {
    norn_wire::PlanCondition::link_resolution(
        norn_wire::LinkKey::new(path(holder), norn_wire::LinkFamily::Wikilink, address),
        before,
        after,
    )
}

/// Link-resolution conditions recompute on apply: moves/creates apply with
/// recorded entries, foreign changes moving after/before or adding an
/// unrecorded link refuse, and a part-landed re-send reproduces the recorded
/// set and finishes.
#[test]
fn link_resolution_conditions_recompute_refuse_foreign_changes_and_finish_part_landed() {
    // Move respells relative path links and creates mend broken links.
    let mut fixture = Fixture::new(&[
        ("notes/a.md", "[y](./c.md)\n"),
        ("notes/c.md", "c\n"),
        ("b.md", "[x](./notes/a.md) [[n]]\n"),
    ]);
    let plan = fixture.plan(vec![
        moving("notes/a.md", "archive/a.md"),
        creating("n.md", "n\n"),
    ]);
    applied(fixture.apply(plan));
    assert_eq!(
        fixture.read("archive/a.md").as_deref(),
        Some("[y](../notes/c.md)\n")
    );
    assert_eq!(
        fixture.read("b.md").as_deref(),
        Some("[x](./archive/a.md) [[n]]\n")
    );
    fixture.assert_store_is_a_build_from_zero();

    // Foreign create moving a recorded link's after refuses and refreshes.
    let mut fixture = Fixture::new(&[("x/a.md", "alpha\n"), ("b.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![breaking("x/a.md")]);
    let recorded = link_entry(
        "b.md",
        "a",
        norn_wire::Resolves::one(path("x/a.md")),
        norn_wire::Resolves::none(),
    );
    fixture.foreign("z/a.md", "zeta\n");
    let outcome = refused(fixture.apply(plan));
    assert_eq!(
        outcome.checks,
        vec![norn_wire::RefusedCheck::condition_failed(recorded)]
    );
    assert_eq!(
        outcome.forecast.links,
        vec![norn_wire::LinkAdvisory::retargeted(
            norn_wire::LinkKey::new(path("b.md"), norn_wire::LinkFamily::Wikilink, "a")
        )]
    );

    // Foreign link to a moved document is unrecorded.
    let mut fixture = Fixture::new(&[("a.md", "alpha\n")]);
    let plan = fixture.plan(vec![moving("a.md", "c.md")]);
    fixture.foreign("d.md", "[[a]]\n");
    let outcome = refused(fixture.apply(plan));
    assert_eq!(
        outcome.checks,
        vec![norn_wire::RefusedCheck::condition_unrecorded(link_entry(
            "d.md",
            "a",
            norn_wire::Resolves::one(path("a.md")),
            norn_wire::Resolves::none(),
        ))]
    );

    // Foreign removal moving only a recorded link's before refuses.
    let mut fixture = Fixture::new(&[("old/c.md", "old\n"), ("b.md", "[[c]]\n")]);
    let plan = fixture.plan(vec![creating("z/c.md", "z\n"), creating("w/c.md", "w\n")]);
    let recorded = link_entry(
        "b.md",
        "c",
        norn_wire::Resolves::one(path("old/c.md")),
        norn_wire::Resolves::several(),
    );
    std::fs::remove_file(fixture.vault.join("old/c.md")).unwrap();
    heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions).unwrap();
    let refused = refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::condition_failed(recorded)]
    );

    // Part-landed re-send reproduces the recorded set and finishes.
    let mut fixture = Fixture::new(&[("a.md", "alpha\n"), ("b.md", "[[a]]\n\n[[n]]\n")]);
    let plan = fixture.plan(vec![breaking("a.md"), creating("n.md", "n\n")]);
    fixture.foreign("n.md", "n\n");
    assert_eq!(
        fixture
            .preview(plan.clone())
            .map(|(previewed, _)| previewed),
        Ok(plan.clone())
    );
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("a.md"), None);
    fixture.assert_store_is_a_build_from_zero();
}

/// Bytes that do not decode as a vault document: a quarantined file.
pub(super) const UNDECODABLE: &[u8] = b"\xff\xfe not utf-8\n";

/// A fixture holding the linker `l.md`, whose `[[q]]` and `[[d]]` name the
/// quarantined `q.md` and the document `d.md`, with the store holding no row
/// for `q.md` and a quarantine finding naming it.
pub(super) fn quarantined_fixture() -> Fixture {
    let mut fixture = Fixture::new(&[("l.md", "See [[q]] and [[d]].\n"), ("d.md", "d\n")]);
    fixture.foreign("q.md", UNDECODABLE);
    fixture
}

fn quarantined(content: &[u8]) -> norn_wire::FileState {
    norn_wire::FileState::quarantined(crate::planner::compose::content_hash(content))
}

/// Quarantined files record link changes only when bytes start or stop
/// decoding; deleting/moving a quarantined file records none, and a repaired
/// then moved holder reads its pre-plan links from its lineage source.
#[test]
fn quarantined_files_record_link_changes_only_when_decoding_changes() {
    let mut fixture = quarantined_fixture();
    let resolution = fixture.resolution(vec![deleting("q.md")]);
    assert_eq!(resolution.plan.conditions, vec![]);
    applied(fixture.apply(resolution.plan));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = quarantined_fixture();
    fixture.foreign("n.md", "now a document\n");
    let resolution = fixture.resolution(vec![deleting("q.md"), moving("n.md", "q.md")]);
    assert_eq!(
        resolution.plan.conditions,
        vec![link_entry(
            "l.md",
            "q",
            norn_wire::Resolves::none(),
            norn_wire::Resolves::one(path("q.md")),
        )]
    );
    applied(fixture.apply(resolution.plan));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = quarantined_fixture();
    let resolution = fixture.resolution(vec![breaking("d.md"), moving("q.md", "d.md")]);
    assert_eq!(
        resolution.plan.conditions,
        vec![link_entry(
            "l.md",
            "d",
            norn_wire::Resolves::one(path("d.md")),
            norn_wire::Resolves::none(),
        )]
    );
    applied(fixture.apply(resolution.plan));
    assert_eq!(
        std::fs::read(fixture.vault.join("d.md")).ok().as_deref(),
        Some(UNDECODABLE)
    );
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("old/d.md", "old target\n"), ("new/d.md", "new target\n")]);
    fixture.foreign("old/q.md", b"\xc2X\xa0 [d](./d.md)\n");
    let plan = fixture.plan(vec![
        editing("old/q.md", "X", ""),
        moving("old/q.md", "new/q.md"),
    ]);
    applied(fixture.apply(plan));
    assert_eq!(
        fixture.read("new/q.md").as_deref(),
        Some("\u{a0} [d](../old/d.md)\n")
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// Recorded quarantine flags must match bytes held and both ends of a move;
/// for an already-landed delete whose before-bytes are gone, the recorded
/// flag stands for them.
#[test]
fn quarantined_flag_mismatches_are_invalid_and_landed_flag_stands_for_missing_bytes() {
    let mut fixture = quarantined_fixture();
    let mut plan = fixture.plan(vec![breaking("d.md")]);
    plan.transitions[0].before = quarantined(b"d\n");
    assert_eq!(fixture.refuses_disagreeing(plan), vec![path("d.md")]);

    let mut plan = fixture.plan(vec![deleting("q.md")]);
    let decoding =
        norn_wire::FileState::present(crate::planner::compose::content_hash(UNDECODABLE));
    plan.transitions[0].before = decoding.clone();
    assert_eq!(fixture.refuses_disagreeing(plan), vec![path("q.md")]);

    let mut plan = fixture.plan(vec![creating("n.md", "n\n")]);
    plan.transitions[0].after = quarantined(b"n\n");
    assert_eq!(fixture.refuses_disagreeing(plan), vec![path("n.md")]);

    // Move's two records of its bytes must agree, even after landing by hand.
    let honest = fixture.plan(vec![moving("q.md", "e/q.md")]);
    fixture.write("e/q.md", UNDECODABLE);
    std::fs::remove_file(fixture.vault.join("q.md")).unwrap();
    let mut mismatched = honest.clone();
    mismatched.transitions[1].before = decoding;
    assert_eq!(
        fixture.refuses_disagreeing(mismatched),
        vec![path("e/q.md"), path("q.md")]
    );
    let landed = applied(fixture.apply(honest));
    assert!(
        landed
            .targets
            .iter()
            .all(|target| target.result == TargetResult::Found)
    );
    fixture.assert_store_is_a_build_from_zero();

    // Landed quarantined delete uses the recorded flag for missing before-bytes.
    let mut fixture = quarantined_fixture();
    let plan = fixture.plan(vec![deleting("q.md"), editing("d.md", "d", "dd")]);
    std::fs::remove_file(fixture.vault.join("q.md")).unwrap();
    assert_eq!(
        fixture
            .preview(plan.clone())
            .map(|(previewed, _)| previewed),
        Ok(plan.clone())
    );
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("d.md").as_deref(), Some("dd\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// Vacating a quarantine preserves findings about distinct files sharing its
/// rendered subject, and deleting an unindexed file takes no store generation.
#[test]
fn vacated_quarantine_and_unindexed_delete_preserve_store_hygiene() {
    let marked = "r\u{FFFD}.md";
    let mut fixture = quarantined_fixture();
    fixture.foreign("r\u{1}.md", "unstorable name\n");
    fixture.foreign(marked, UNDECODABLE);
    let resolution = fixture.resolution(vec![deleting(marked)]);
    applied(fixture.apply(resolution.plan));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("d.md", "d\n")]);
    fixture.write("n.md", "never taken in\n");
    let before = fixture
        .store
        .begin_request()
        .write_generation()
        .expect("a generation");
    let resolution = fixture.resolution(vec![deleting("n.md")]);
    applied(fixture.apply(resolution.plan));
    assert!(!fixture.vault.join("n.md").exists());
    let after = fixture
        .store
        .begin_request()
        .write_generation()
        .expect("a generation");
    assert_eq!(after, before);
}

/// A hash of another algorithm never reaches the applier: a resolved plan
/// carrying one is refused as it is read.
#[test]
fn a_plan_carrying_a_hash_of_another_algorithm_does_not_read() {
    let fixture = Fixture::new(&[("a.md", "draft\n")]);
    let plan = fixture.plan(vec![deleting("a.md")]);
    let mut json = serde_json::to_value(&plan).expect("a plan");
    let spelled = json["transitions"][0]["before"]["hash"].clone();
    assert!(
        spelled
            .as_str()
            .is_some_and(|hash| hash.starts_with("sha256:"))
    );
    assert!(serde_json::from_value::<ResolvedPlan>(json.clone()).is_ok());
    json["transitions"][0]["before"]["hash"] =
        serde_json::Value::String(format!("md5:{}", "0".repeat(32)));
    assert!(serde_json::from_value::<ResolvedPlan>(json.clone()).is_err());
    json["transitions"][0]["before"]["hash"] =
        serde_json::Value::String(format!("sha256:{}", "A".repeat(64)));
    assert!(serde_json::from_value::<ResolvedPlan>(json).is_err());
}

/// **An apply whose leg no longer stands when it would begin publishing
/// stops there, removes every shadow it staged and publishes nothing.**
#[test]
fn an_apply_stood_down_before_publication_removes_its_shadows_and_publishes_nothing() {
    let mut fixture = Fixture::new(&[("a.md", "# A\n"), ("c.md", "# C\n")]);
    let plan = fixture.plan(vec![
        creating("b.md", "# B\n"),
        editing("a.md", "# A", "# A2"),
        deleting("c.md"),
    ]);
    let before = fixture.tree();
    let links = fixture.links();
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &|| false,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let outcome = applier.apply(plan, &std::cell::RefCell::new(&mut fixture.store));
    assert!(matches!(outcome, ApplyOutcome::StoodDown), "{outcome:?}");
    assert_eq!(fixture.tree(), before, "nothing was published");
    assert_eq!(fixture.read("a.md").as_deref(), Some("# A\n"));
    assert!(fixture.shadows_left().is_empty());
    assert!(fixture.recorded.calls.borrow().is_empty());
}

impl Fixture {
    /// Preview `plan` as the apply seam previews a resolved plan: the same
    /// plan and its forecast, or the envelope the preview answers with.
    pub(super) fn preview(
        &mut self,
        plan: ResolvedPlan,
    ) -> Result<(ResolvedPlan, norn_wire::Forecast), norn_wire::ErrorEnvelope> {
        let declared = crate::production::pinned_declaration(&mut self.store).expect("a pin");
        let links = self.links();
        super::preview(
            plan,
            &self.vault,
            self.root,
            &self.exclusions,
            &self.schema,
            &declared,
            &links.index(),
        )
        .map_err(|outcome| {
            outcome
                .into_wire()
                .expect("a preview never stands down")
                .expect_err("a preview's refusal is no report")
        })
    }
}

/// Close `closed` in `fixture`'s vault to this account, then preview and
/// apply the plan editing `sub/a.md`, and hold that the preview answers
/// exactly what the apply does: `vault/write-failed`, carrying the plan, with
/// nothing landed. Skipped where this account reads a mode-000 entry.
#[cfg(unix)]
fn previews_as_its_apply_answers_with(closed: &str) {
    use std::os::unix::fs::PermissionsExt;

    let mut fixture = Fixture::new(&[("sub/a.md", "# A\n")]);
    let plan = fixture.plan(vec![editing("sub/a.md", "# A", "# A2")]);
    let closed = fixture.vault.join(closed);
    let reopened = std::fs::metadata(&closed).unwrap().permissions();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&closed).is_ok() || std::fs::read(&closed).is_ok() {
        eprintln!("skipped: this account reads a mode-000 entry");
        std::fs::set_permissions(&closed, reopened).unwrap();
        return;
    }

    let previewed = fixture.preview(plan.clone());
    let applied = fixture
        .apply(plan.clone())
        .into_wire()
        .expect("a refusal is answered");
    std::fs::set_permissions(&closed, reopened).unwrap();

    let applied = applied.expect_err("an apply over an unreadable target is refused");
    assert_eq!(applied.code(), &norn_wire::ReasonCode::VaultWriteFailed);
    assert_eq!(
        previewed.expect_err("a preview over an unreadable target is refused"),
        applied
    );
    assert_eq!(fixture.read("sub/a.md").as_deref(), Some("# A\n"));
}

/// **An unreadable target or unwalkable vault root answers identically on
/// preview and apply**: `vault/write-failed` carrying the plan, nothing landed.
#[cfg(unix)]
#[test]
fn unreadable_target_and_unwalkable_root_preview_as_apply_answers() {
    previews_as_its_apply_answers_with("sub/a.md");
    previews_as_its_apply_answers_with("");
}

/// One operation of every document-local kind, each over its own document of
/// `DOCUMENT_LOCAL_VAULT`.
fn one_of_each_document_local_kind() -> Vec<Operation> {
    use norn_wire::{AuthoredValue, WriteTarget};
    let at = |text: &str| WriteTarget::path(path(text));
    vec![
        Operation::new(OperationKind::set_frontmatter(
            at("set.md"),
            "status",
            AuthoredValue::string("done"),
        )),
        Operation::new(OperationKind::remove_frontmatter(at("remove.md"), "status")),
        Operation::new(OperationKind::push_frontmatter(
            at("push.md"),
            "tags",
            AuthoredValue::string("project"),
        )),
        Operation::new(OperationKind::pop_frontmatter(
            at("pop.md"),
            "tags",
            AuthoredValue::string("project"),
        )),
        Operation::new(OperationKind::replace_body(path("body.md"), "# New\n")),
        Operation::new(OperationKind::replace_section(
            path("replace.md"),
            "Tasks",
            "fresh\n",
        )),
        Operation::new(OperationKind::append_to_section(
            path("append.md"),
            "Tasks",
            "added",
        )),
        Operation::new(OperationKind::delete_section(path("delete.md"), "Tasks")),
        Operation::new(OperationKind::insert_before_heading(
            path("before.md"),
            "Tasks",
            "above",
        )),
        Operation::new(OperationKind::insert_after_heading(
            path("after.md"),
            "Tasks",
            "below",
        )),
    ]
}

const DOCUMENT_LOCAL_VAULT: &[(&str, &str)] = &[
    ("set.md", "---\nstatus: draft\n---\n# Set\n"),
    ("remove.md", "---\nstatus: draft\n---\n# Remove\n"),
    ("push.md", "---\ntags:\n  - project\n---\n# Push\n"),
    ("pop.md", "---\ntags:\n  - project\n  - other\n---\n# Pop\n"),
    ("body.md", "---\ntitle: Body\n---\n# Old\n"),
    ("replace.md", "# R\n\n## Tasks\n\none\n"),
    ("append.md", "# A\n\n## Tasks\n\none\n"),
    ("delete.md", "# D\n\n## Tasks\n\none\n\n## Keep\n"),
    ("before.md", "# B\n\n## Tasks\n\none\n"),
    ("after.md", "# F\n\n## Tasks\n\none\n"),
];

/// **Every document-local kind previews as its apply applies, and its
/// resolved plan sent again is landed**.
#[test]
fn each_document_local_kind_previews_as_it_applies_and_a_re_send_is_found() {
    for operation in one_of_each_document_local_kind() {
        let name = operation.kind.name();
        let mut fixture = Fixture::new(DOCUMENT_LOCAL_VAULT);
        let plan = fixture.plan(vec![operation]);
        assert_eq!(plan.transitions.len(), 1, "{name}");
        let (previewed, _) = fixture
            .preview(plan.clone())
            .unwrap_or_else(|refusal| panic!("{name} previews: {refusal:?}"));
        assert_eq!(previewed, plan, "{name}");
        let landed = applied(fixture.apply(plan.clone()));
        assert_eq!(landed.plan, previewed, "{name}");
        assert_eq!(
            landed.targets.iter().map(|t| t.result).collect::<Vec<_>>(),
            vec![TargetResult::Wrote],
            "{name}"
        );
        fixture.assert_store_is_a_build_from_zero();
        let again = applied(fixture.apply(plan));
        assert_eq!(
            again.targets.iter().map(|t| t.result).collect::<Vec<_>>(),
            vec![TargetResult::Found],
            "{name}"
        );
    }
}

/// **Expected-value conditions apply, re-send as found, hold on empty
/// frontmatter blocks, refuse when observed files drift, and reject invalid
/// or contradictory recorded states.**
#[test]
fn expected_values_apply_refuse_drift_and_reject_invalid_recorded_states() {
    use norn_wire::{AuthorCondition, AuthoredValue, ExpectedField, WriteTarget};

    let mut fixture = Fixture::new(&[
        ("a.md", "---\ntitle: A\n---\n"),
        ("c.md", "---\nstatus: ready\n---\n"),
    ]);
    let operations = vec![
        Operation::new(OperationKind::set_frontmatter(
            WriteTarget::path(path("a.md")),
            "status",
            AuthoredValue::string("new"),
        ))
        .with_conditions(vec![
            AuthorCondition::expected_value(path("a.md"), "status", ExpectedField::absent()),
            AuthorCondition::expected_value(
                path("c.md"),
                "status",
                ExpectedField::present(AuthoredValue::string("ready")),
            ),
        ]),
    ];
    let plan = fixture.plan(operations.clone());
    assert_eq!(plan.conditions.len(), 1);
    applied(fixture.apply(plan.clone()));
    assert_eq!(
        results(&applied(fixture.apply(plan))),
        vec![("a.md".to_string(), TargetResult::Found)]
    );

    let mut fixture = Fixture::new(&[
        ("a.md", "---\ntitle: A\n---\n"),
        ("c.md", "---\nstatus: ready\n---\n"),
    ]);
    let plan = fixture.plan(operations);
    fixture.foreign("c.md", "---\nstatus: held\n---\n");
    let refused = refused(fixture.apply(plan));
    assert!(matches!(
        refused.checks.as_slice(),
        [norn_wire::RefusedCheck::ConditionFailed { .. }]
    ));
    assert!(refused.plan.operations.is_empty());

    // Invalid expectations: altered after planning, dropped condition, or on a create.
    let mut fixture = Fixture::new(&[
        ("a.md", "---\ntitle: A\n---\n"),
        ("c.md", "---\nstatus: ready\n---\n"),
    ]);
    let set = setting("a.md", "status", AuthoredValue::string("new"));
    let mut edited = fixture.plan(vec![set.clone().with_conditions(vec![
        AuthorCondition::expected_value(path("a.md"), "status", ExpectedField::absent()),
    ])]);
    edited.operations[0].conditions = vec![AuthorCondition::expected_value(
        path("a.md"),
        "title",
        ExpectedField::present(AuthoredValue::string("B")),
    )];
    assert_eq!(fixture.refuses_disagreeing(edited), vec![path("a.md")]);

    let mut dropped = fixture.plan(vec![set.with_conditions(vec![
        AuthorCondition::expected_value(
            path("c.md"),
            "status",
            ExpectedField::present(AuthoredValue::string("ready")),
        ),
    ])]);
    dropped.conditions.clear();
    assert_eq!(fixture.refuses_disagreeing(dropped), vec![path("c.md")]);

    let content = "---\nstatus: x\n---\n";
    let create_expecting = fixture.by_hand(
        vec![
            creating("n.md", content).with_conditions(vec![AuthorCondition::expected_value(
                path("n.md"),
                "status",
                ExpectedField::present(AuthoredValue::string("x")),
            )]),
        ],
        vec![norn_wire::Transition::new(
            path("n.md"),
            norn_wire::FileState::absent(),
            present(content),
        )],
    );
    assert_eq!(
        fixture.refuses_disagreeing(create_expecting),
        vec![path("n.md")]
    );

    // Absent expectation holds on empty and comment-only frontmatter blocks.
    let mut fixture = Fixture::new(&[("a.md", "---\n---\n"), ("b.md", "---\n# c\n---\n")]);
    let guarded = |at: &str| {
        setting(at, "status", AuthoredValue::string("new")).with_conditions(vec![
            AuthorCondition::expected_value(path(at), "status", ExpectedField::absent()),
        ])
    };
    applied(fixture.apply(fixture.plan(vec![guarded("a.md"), guarded("b.md")])));
    assert!(fixture.read("a.md").unwrap().contains("status: new"));
    assert!(fixture.read("b.md").unwrap().contains("status: new"));
}

/// A push of the tag `stray`, which `TAG_SCHEMA` does not declare, into
/// `a.md`.
fn pushing_a_stray_tag() -> Operation {
    Operation::new(OperationKind::push_frontmatter(
        norn_wire::WriteTarget::path(path("a.md")),
        "tags",
        norn_wire::AuthoredValue::string("stray"),
    ))
}

/// A set of `field` in `at` to `value`.
fn setting(at: &str, field: &str, value: norn_wire::AuthoredValue) -> Operation {
    Operation::new(OperationKind::set_frontmatter(
        norn_wire::WriteTarget::path(path(at)),
        field,
        value,
    ))
}

/// The tags `names`, as a written list value.
fn tag_list(names: &[&str]) -> norn_wire::AuthoredValue {
    norn_wire::AuthoredValue::List(
        names
            .iter()
            .map(|name| norn_wire::AuthoredValue::string(*name))
            .collect(),
    )
}

/// **Forced plans let schema violations through loudly, refresh forced with
/// matching forecasts and cleared provenance, and never bypass drift,
/// conditions, create exclusivity, or root identity.**
#[test]
fn forced_plans_preview_apply_refresh_and_enforce_non_schema_guards() {
    // Forced preview and apply list the same violations; clean forced plans list none.
    let mut fixture = Fixture::with_schema(
        TAG_SCHEMA,
        &[
            ("a.md", "---\ntags: [project]\n---\n"),
            ("b.md", "# B\n#legacy\nold\n"),
        ],
    );
    let plan = fixture.plan(vec![pushing_a_stray_tag()]);
    let unforced = refused_for(fixture.apply(plan.clone()));
    let [norn_wire::RefusedCheck::SchemaViolation { violation, .. }] = unforced.as_slice() else {
        panic!("the unforced plan refuses on the schema: {unforced:?}");
    };
    let mut forced = plan;
    forced.force = true;
    let (previewed, forecast) = fixture.preview(forced.clone()).expect("previews");
    assert_eq!(previewed, forced);
    assert_eq!(forecast.forced, vec![violation.clone()]);
    let landed = applied(fixture.apply(forced));
    assert_eq!(landed.forced, vec![violation.clone()]);
    fixture.assert_store_is_a_build_from_zero();

    let mut clean_forced = fixture.plan(vec![editing("b.md", "old", "new")]);
    clean_forced.force = true;
    assert!(
        fixture
            .preview(clean_forced.clone())
            .unwrap()
            .1
            .forced
            .is_empty()
    );
    assert!(applied(fixture.apply(clean_forced)).forced.is_empty());

    // Refused forced plan refreshes forced, forecasts its forced violations,
    // and strips provenance.
    let mut fixture = Fixture::with_schema(TAG_SCHEMA, &[("a.md", "---\ntags: [project]\n---\n")]);
    let mut plan = fixture.plan(vec![pushing_a_stray_tag()]);
    plan.force = true;
    plan.provenance = Some(
        norn_wire::Provenance::new(
            7,
            vec![norn_wire::SkippedFinding::new(
                3,
                norn_wire::SkipReason::NoDeclaredFix,
            )],
        )
        .with_remaining(2),
    );
    fixture.foreign("a.md", "---\ntags: [project]\ntitle: foreign\n---\n");
    let outcome = refused(fixture.apply(plan));
    assert!(outcome.plan.force);
    assert_eq!(outcome.plan.provenance, None);
    let (_, previewed) = fixture.preview(outcome.plan.clone()).expect("previews");
    assert_eq!(outcome.forecast.forced, previewed.forced);

    // Even when refreshed operations no longer plan, force is preserved.
    let mut fixture = Fixture::new(&[("a.md", "# A\n")]);
    let first = norn_wire::OperationId::new("first").expect("an identifier");
    let mut chain = fixture.plan(vec![
        moving("a.md", "b.md").with_id(first.clone()),
        moving("b.md", "c.md").with_requires(vec![first]),
    ]);
    chain.force = true;
    fixture.foreign("b.md", "# B, foreign\n");
    let refused = refused(fixture.apply(chain));
    assert!(refused.plan.operations.is_empty());
    assert!(refused.plan.force);

    // Force never bypasses conditions, drift, create exclusivity, or root identity.
    let mut fixture = Fixture::with_schema(
        TAG_SCHEMA,
        &[("a.md", "---\ntags: [project]\n---\n"), ("c.md", "seen\n")],
    );
    let seen = crate::planner::compose::content_hash(b"seen\n");
    let mut conditioned = fixture.plan(vec![pushing_a_stray_tag().with_conditions(vec![
        norn_wire::AuthorCondition::content_hash(path("c.md"), seen),
    ])]);
    conditioned.force = true;
    fixture.foreign("c.md", "changed\n");
    assert!(matches!(
        refused_for(fixture.apply(conditioned)).as_slice(),
        [norn_wire::RefusedCheck::ConditionFailed { .. }]
    ));

    let mut creating_stray = fixture.plan(vec![creating("n.md", "# N\n#stray\n")]);
    creating_stray.force = true;
    let mut elsewhere = creating_stray.clone();
    elsewhere.root = RootIdentity::from_device_and_inode(1, 2);
    assert!(matches!(
        fixture.apply(elsewhere),
        ApplyOutcome::RootChanged { .. }
    ));
    fixture.foreign("n.md", "# N, foreign\n");
    assert!(matches!(
        refused_for(fixture.apply(creating_stray)).as_slice(),
        [norn_wire::RefusedCheck::Drifted { .. } | norn_wire::RefusedCheck::NameTaken { .. }]
    ));
}

/// **No-op edits land Found without writes, and absent no-op targets enforce
/// occupation guards before and after staging and prune stale store rows.**
#[test]
fn no_op_edits_and_absent_no_op_targets_honor_landed_and_occupation_guards() {
    use norn_wire::AuthoredValue as V;

    let mut fixture = Fixture::new(&[
        (
            "a.md",
            "---\nstatus: draft\nmeta: # about\n    k: \"v\"   # why\n    rows: [ {a: 1}, [x] ]\ntags: [ a,b ] # kept\n---\n# A\n",
        ),
        ("b.md", "---\ntitle: B\n---\n# B\nbody\n"),
    ]);
    let meta = V::map([
        ("k".to_string(), V::string("v")),
        (
            "rows".to_string(),
            V::list([
                V::map([("a".to_string(), V::Integer(1))]).expect("a map"),
                V::list([V::string("x")]),
            ]),
        ),
    ])
    .expect("a map");
    let plan = fixture.plan(vec![
        setting("a.md", "status", V::string("draft")),
        setting("a.md", "meta", meta),
        setting("a.md", "tags", tag_list(&["a", "b"])),
        Operation::new(OperationKind::replace_body(path("b.md"), "# B\nbody\n")),
    ]);
    let landed = applied(fixture.apply(plan));
    assert_eq!(
        results(&landed),
        vec![
            ("a.md".to_string(), TargetResult::Found),
            ("b.md".to_string(), TargetResult::Found),
        ]
    );
    assert!(fixture.recorded.calls.borrow().is_empty());

    // Absent no-op occupied before staging refuses before any publication.
    let mut fixture = Fixture::new(&[]);
    let plan = fixture.plan(vec![
        creating("n.md", "N\n"),
        creating("transient.md", "T\n"),
        deleting("transient.md"),
    ]);
    std::fs::create_dir(fixture.vault.join("transient.md")).unwrap();
    assert!(matches!(fixture.apply(plan), ApplyOutcome::Refused(_)));
    assert!(fixture.read("n.md").is_none());

    // Absent no-op refilled after staging refuses without overwriting.
    let mut fixture = Fixture::new(&[]);
    let plan = fixture.plan(vec![
        creating("transient.md", "T\n"),
        deleting("transient.md"),
    ]);
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::write(anchor.join("transient.md"), "foreign\n").unwrap();
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    assert!(matches!(
        applier.apply(plan, &RefCell::new(&mut fixture.store)),
        ApplyOutcome::Refused(_)
    ));

    // Absent no-op suffix refilled after staging is not reported landed on interruption.
    let mut fixture = Fixture::new(&[("e.md", "draft\n")]);
    let plan = fixture.plan(vec![
        creating("n.md", "N\n"),
        editing("e.md", "draft", "final"),
        creating("transient.md", "T\n"),
        deleting("transient.md"),
    ]);
    let links = fixture.links();
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::write(anchor.join("transient.md"), "foreign\n").unwrap();
        std::fs::write(anchor.join("e.md"), "foreign\n").unwrap();
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let error = applier
        .apply(plan, &RefCell::new(&mut fixture.store))
        .into_wire()
        .unwrap()
        .unwrap_err();
    let norn_wire::ErrorDetail::PlanInterrupted { landed, .. } = error.detail() else {
        panic!("{error:?}");
    };
    assert_eq!(*landed, vec![path("n.md")]);

    // Confirming an absent no-op removes any stale store row.
    let mut fixture = Fixture::new(&[]);
    let plan = fixture.plan(vec![
        creating("transient.md", "T\n"),
        deleting("transient.md"),
    ]);
    fixture.foreign("transient.md", "foreign\n");
    std::fs::remove_file(fixture.vault.join("transient.md")).unwrap();
    assert!(matches!(fixture.apply(plan), ApplyOutcome::Applied(_)));
    assert!(fixture.stored_paths().is_empty());
}

struct RootMovedAfterRead<'a> {
    inner: PlanSnapshot<'a>,
    anchor: PathBuf,
}

impl crate::planner::links::LinkIndex for RootMovedAfterRead<'_> {
    type Error = crate::refusal::PageRefused;
    fn changes(
        &self,
        overlay: &norn_store::PathOverlay,
        probed: &[norn_store::ProbedLink],
        each: &mut dyn FnMut(norn_store::LinkChange),
    ) -> Result<(), Self::Error> {
        crate::planner::links::LinkIndex::changes(&self.inner, overlay, probed, each)
    }
    fn target(
        &self,
        overlay: &norn_store::PathOverlay,
        address: &str,
        headed: norn_store::PlanSide,
    ) -> Result<norn_store::TargetNaming, Self::Error> {
        crate::planner::links::LinkIndex::target(&self.inner, overlay, address, headed)
    }
    fn held_links(
        &self,
        holder: &DocumentPath,
    ) -> Result<Option<norn_store::HeldLinks>, Self::Error> {
        crate::planner::links::LinkIndex::held_links(&self.inner, holder)
    }
    fn release(&self) {
        crate::planner::links::LinkIndex::release(&self.inner);
        std::fs::rename(&self.anchor, self.anchor.with_file_name("retired-vault")).unwrap();
    }
}

struct RootMovedDuringUnvouchedRead<'a> {
    inner: PlanSnapshot<'a>,
    anchor: PathBuf,
    fired: std::cell::Cell<bool>,
}

impl crate::planner::links::LinkIndex for RootMovedDuringUnvouchedRead<'_> {
    type Error = crate::refusal::PageRefused;
    fn changes(
        &self,
        overlay: &norn_store::PathOverlay,
        probed: &[norn_store::ProbedLink],
        each: &mut dyn FnMut(norn_store::LinkChange),
    ) -> Result<(), Self::Error> {
        crate::planner::links::LinkIndex::changes(&self.inner, overlay, probed, each)
    }
    fn target(
        &self,
        overlay: &norn_store::PathOverlay,
        address: &str,
        headed: norn_store::PlanSide,
    ) -> Result<norn_store::TargetNaming, Self::Error> {
        crate::planner::links::LinkIndex::target(&self.inner, overlay, address, headed)
    }
    fn held_links(
        &self,
        holder: &DocumentPath,
    ) -> Result<Option<norn_store::HeldLinks>, Self::Error> {
        let held = crate::planner::links::LinkIndex::held_links(&self.inner, holder)?;
        assert!(held.is_none());
        assert_eq!(holder, &path("source.md"));
        assert!(!self.fired.replace(true));
        std::fs::rename(
            &self.anchor,
            self.anchor.with_file_name("retired-delta-vault"),
        )
        .unwrap();
        Ok(held)
    }
}

/// **Refresh I/O failures preserve previously confirmed and observed
/// progress** and still owe a heal on original targets.
#[test]
fn refresh_read_failures_preserve_observed_and_confirmed_progress() {
    let mut fixture = Fixture::new(&[("e.md", "draft\n")]);
    let plan = fixture.plan(vec![
        creating("n.md", "N\n"),
        editing("e.md", "draft", "final"),
    ]);
    fixture.write("n.md", "N\n");
    let links = fixture.links();
    let index = RootMovedAfterRead {
        inner: links.index(),
        anchor: fixture.vault.clone(),
    };
    let anchor = fixture.vault.clone();
    let publishing = || {
        std::fs::write(anchor.join("e.md"), "foreign\n").unwrap();
        true
    };
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &publishing,
        overtaken: &|| false,
        links: &index,
        approving: None,
    };
    let outcome = applier.apply(plan, &RefCell::new(&mut fixture.store));
    assert!(outcome.owes_a_heal());
    let envelope = outcome.into_wire().unwrap().unwrap_err();
    let norn_wire::ErrorDetail::WriteFailed { landed, .. } = envelope.detail() else {
        panic!("{envelope:?}");
    };
    assert_eq!(*landed, vec![path("n.md")]);

    let fixture = Fixture::new(&[]);
    fixture.write("source.md", "Source\n");
    let plan = fixture.plan(vec![
        creating("z.md", "Z\n"),
        creating("a.md", "A\n"),
        moving("source.md", "destination.md"),
    ]);
    let targets: Vec<_> = plan.transitions.iter().map(|t| t.path.clone()).collect();
    fixture.write("z.md", "Z\n");
    fixture.write("a.md", "A\n");
    let view = TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).unwrap();
    let links = fixture.links();
    let index = RootMovedDuringUnvouchedRead {
        inner: links.index(),
        anchor: fixture.vault.clone(),
        fired: std::cell::Cell::new(false),
    };
    let outcome = super::refresh::refuse_and_refresh(
        plan,
        &view,
        &crate::derivation::Declared::unpinned(),
        Vec::new(),
        &index,
        super::schema::Citations::default(),
    );
    assert!(index.fired.get());
    let outcome = outcome.with_confirmed_progress(vec![path("z.md")], targets.clone());
    assert!(outcome.owes_a_heal());
    let envelope = outcome.into_wire().unwrap().unwrap_err();
    let norn_wire::ErrorDetail::WriteFailed { landed, .. } = envelope.detail() else {
        panic!("{envelope:?}");
    };
    assert_eq!(*landed, vec![path("a.md"), path("z.md")]);
    assert!(fixture.recorded.calls.borrow().is_empty());
    assert!(fixture.shadows_left().is_empty());
}
