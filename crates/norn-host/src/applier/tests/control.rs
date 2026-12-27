//! Control-file writes judged and applied by the applier over a vault on
//! disk whose walk does not enter the schema's path, as the host's does not:
//! what lands, what the changeset records, and what refuses.

use norn_wire::{
    ControlFile, ErrorDetail, FileState, Operation, OperationKind, PlanFault, ReasonCode,
    RefusedCheck, TargetResult, Transition,
};

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use norn_fs::ShadowHome;

use super::super::{Applier, ApplyOutcome};
use super::{Fixture, applied, deleting, path, refused, results};
use crate::planner::compose::content_hash;
use crate::planner::control::SchemaPlace;
use crate::planner::view::{TreeView, VaultView};

const SCHEMA: &str = ".norn/schema.yaml";
const CONFIG: &str = ".norn/config.toml";

/// A vault holding `files` beside a schema declaring nothing, its walk not
/// entering the schema's path.
fn fixture(files: &[(&str, &str)]) -> Fixture {
    let mut fixture = Fixture::new(files);
    fixture.write(SCHEMA, "version: 1\n");
    fixture.exclusions.push_host(SCHEMA.into());
    fixture
}

fn writing(file: ControlFile, content: &str) -> Operation {
    Operation::new(OperationKind::write_control_file(file, content))
}

fn present(content: &str) -> FileState {
    FileState::present(content_hash(content.as_bytes()))
}

/// **A control-file write lands, records no document row, and is not judged
/// under the vault schema**: schema and config writes land even under a pinned
/// schema with required fields and undeclared-tag reporting, and the store
/// equals a build from zero with no row at either control file.
#[test]
fn a_control_file_write_lands_without_document_row_or_schema_gating() {
    let mut fixture = fixture(&[("a.md", "---\nstatus: x\n---\n#ok\n")]);
    fixture.pin(
        "version: 1\nfields:\n  status:\n    type: text\nrules:\n  every:\n    required:\n      status:\ntags:\n  declared: [ok]\n  undeclared: report\n",
    );
    let schema = "version: 1\n# [[nowhere]] #nope\n";
    let config = "# [[nowhere]] #nope\n[engine.sample]\n";
    let plan = fixture.plan(vec![
        writing(ControlFile::Schema, schema),
        writing(ControlFile::Config, config),
    ]);
    assert_eq!(
        plan.transitions,
        vec![
            Transition::new(path(CONFIG), FileState::absent(), present(config)),
            Transition::new(path(SCHEMA), present("version: 1\n"), present(schema)),
        ]
    );
    let applied = applied(fixture.apply(plan));
    assert_eq!(
        results(&applied),
        vec![
            (CONFIG.to_string(), TargetResult::Wrote),
            (SCHEMA.to_string(), TargetResult::Wrote),
        ]
    );
    assert!(
        applied.folders_made.is_empty(),
        "{:?}",
        applied.folders_made
    );
    assert_eq!(fixture.read(SCHEMA).as_deref(), Some(schema));
    assert_eq!(fixture.read(CONFIG).as_deref(), Some(config));
    assert_eq!(fixture.stored_paths(), vec!["a.md"]);
    fixture.assert_store_is_a_build_from_zero();
}

/// **A control file another writer created after the plan was resolved
/// refuses the plan's create**, as any create's name taken does, and the
/// fresh plan replaces what that writer left; where the writer left exactly
/// the plan's content, the create is landed and writes nothing.
#[test]
fn a_control_file_another_writer_created_refuses_the_plan_s_create() {
    let mut fixture = fixture(&[]);
    let plan = fixture.plan(vec![writing(ControlFile::Config, "[engine.mine]\n")]);
    fixture.write(CONFIG, "[engine.theirs]\n");
    let refused = refused(fixture.apply(plan.clone()));
    assert_eq!(
        refused.checks,
        vec![RefusedCheck::drifted(
            path(CONFIG),
            present("[engine.theirs]\n")
        )]
    );
    assert_eq!(
        refused.plan.transitions,
        vec![Transition::new(
            path(CONFIG),
            present("[engine.theirs]\n"),
            present("[engine.mine]\n")
        )]
    );
    assert_eq!(fixture.read(CONFIG).as_deref(), Some("[engine.theirs]\n"));

    fixture.write(CONFIG, "[engine.mine]\n");
    let landed = applied(fixture.apply(plan));
    assert_eq!(
        results(&landed),
        vec![(CONFIG.to_string(), TargetResult::Found)]
    );
}

/// **Invalid resolved control-file plans are refused without publishing**:
/// mixing a control-file write with a document operation, or altering its
/// content so it no longer parses as its role, answers `request/plan-invalid`.
#[test]
fn invalid_resolved_control_file_plans_are_refused() {
    let mut fx = fixture(&[("a.md", "# A\n")]);
    let mut plan = fx.plan(vec![writing(ControlFile::Config, "")]);
    plan.operations.push(deleting("a.md"));
    plan.transitions.push(Transition::new(
        path("a.md"),
        present("# A\n"),
        FileState::absent(),
    ));
    let envelope = fx
        .apply(plan)
        .into_wire()
        .expect("a refusal is answered")
        .expect_err("the plan is refused");
    assert_eq!(envelope.code(), &ReasonCode::RequestPlanInvalid);
    assert_eq!(
        envelope.detail(),
        &ErrorDetail::plan_invalid(PlanFault::control_file_beside_documents(vec![0]))
    );
    assert_eq!(fx.read("a.md").as_deref(), Some("# A\n"));
    assert_eq!(fx.read(CONFIG), None);

    let mut fixture = fixture(&[]);
    let mut plan = fixture.plan(vec![writing(ControlFile::Schema, "version: 1\n# ok\n")]);
    let unreadable = "version: [\n";
    plan.operations = vec![writing(ControlFile::Schema, unreadable)];
    plan.transitions = vec![Transition::new(
        path(SCHEMA),
        present("version: 1\n"),
        present(unreadable),
    )];
    let envelope = fixture
        .apply(plan)
        .into_wire()
        .expect("a refusal is answered")
        .expect_err("the plan is refused");
    assert_eq!(envelope.code(), &ReasonCode::RequestPlanInvalid);
    assert_eq!(fixture.read(SCHEMA).as_deref(), Some("version: 1\n"));
}

/// **A schema write lands where the registration reads the schema**: at a
/// source outside the vault (with no own-write ledger entry and
/// drift reported at the role path) or at a custom path inside the vault
/// (recorded as an own write at the source path).
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the source a case arranges.
fn a_schema_write_lands_at_registered_outside_and_inside_sources() {
    let (mut fixture, folder) = outside(Some("version: 1\n"));
    let schema = "version: 1\n# shared\n";
    let plan = fixture.plan(vec![writing(ControlFile::Schema, schema)]);
    assert_eq!(
        plan.transitions,
        vec![Transition::new(
            path(SCHEMA),
            present("version: 1\n"),
            present(schema)
        )]
    );
    let stale = plan.clone();
    let applied_out = applied(fixture.apply(plan));
    assert_eq!(
        results(&applied_out),
        vec![(SCHEMA.to_string(), TargetResult::Wrote)]
    );
    assert_eq!(source_at(&folder).as_deref(), Some(schema));
    assert_eq!(fixture.read(SCHEMA), None);
    assert!(fixture.recorded.calls.borrow().is_empty());
    assert!(fixture.shadows_left().is_empty());

    std::fs::write(folder.join("schema.yaml"), "version: 1\n# theirs\n").expect("an edit");
    let refused = refused(fixture.apply(stale));
    assert_eq!(
        refused.checks,
        vec![RefusedCheck::drifted(
            path(SCHEMA),
            present("version: 1\n# theirs\n")
        )]
    );
    assert_eq!(
        source_at(&folder).as_deref(),
        Some("version: 1\n# theirs\n")
    );

    let source = "schemas/notes.yaml";
    let mut fixture = Fixture::new(&[("a.md", "# A\n")]);
    fixture.write(source, "version: 1\n");
    fixture.exclusions.push_host(source.into());
    fixture.schema = SchemaPlace::InVault(source.into());
    let schema = "version: 1\n# inside\n";
    let plan = fixture.plan(vec![writing(ControlFile::Schema, schema)]);
    let applied_in = applied(fixture.apply(plan));
    assert_eq!(
        results(&applied_in),
        vec![(SCHEMA.to_string(), TargetResult::Wrote)]
    );
    assert_eq!(fixture.read(source).as_deref(), Some(schema));
    assert_eq!(fixture.read(SCHEMA), None);
    assert_eq!(
        *fixture.recorded.calls.borrow(),
        vec![(PathBuf::from(source), true)]
    );
}

/// A vault holding `a.md`, its schema read from `schema.yaml` in a folder
/// `shared` outside it — holding `source` where it is `Some`.
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the source a case arranges.
fn outside(source: Option<&str>) -> (Fixture, PathBuf) {
    let mut fixture = Fixture::new(&[("a.md", "# A\n")]);
    let folder = fixture.vault.parent().expect("a parent").join("shared");
    std::fs::create_dir_all(&folder).expect("the source's folder");
    if let Some(source) = source {
        std::fs::write(folder.join("schema.yaml"), source).expect("the source");
    }
    fixture.schema = SchemaPlace::Outside {
        folder: folder.clone(),
        name: "schema.yaml".into(),
        shadows: fixture.shadows.clone(),
    };
    (fixture, folder)
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: the source a case reads back.
fn source_at(folder: &Path) -> Option<String> {
    std::fs::read_to_string(folder.join("schema.yaml")).ok()
}

/// **Outside schema source failure boundaries**: a source folder
/// replaced before publication fails naming that folder without writing, one
/// removed before staging stops as drift (replace) or failure (create), and
/// the in-vault fallback shadow home refuses to resolve an outside schema write.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the swap/removal a case arranges.
fn outside_schema_source_replacement_removal_and_fallback_stop_cleanly() {
    let (mut fixture, folder) = outside(Some("version: 1\n"));
    let plan = fixture.plan(vec![writing(ControlFile::Schema, "version: 1\n# shared\n")]);
    let moved = folder.with_file_name("shared-old");
    let swap = || {
        std::fs::rename(&folder, &moved).expect("the folder moves away");
        std::fs::create_dir(&folder).expect("another folder in its place");
        std::fs::write(folder.join("schema.yaml"), "version: 1\n").expect("the same bytes");
        true
    };
    let links = fixture.links();
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &fixture.tape,
        publishing: &swap,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    match applier.apply(plan, &RefCell::new(&mut fixture.store)) {
        ApplyOutcome::WriteFailed { detail, .. } => {
            assert!(detail.contains("was replaced"), "{detail}");
            assert!(detail.contains(&folder.display().to_string()), "{detail}");
        }
        other => panic!("the apply answered {other:?}"),
    }
    assert_eq!(source_at(&moved).as_deref(), Some("version: 1\n"));
    assert_eq!(source_at(&folder).as_deref(), Some("version: 1\n"));
    assert!(fixture.recorded.calls.borrow().is_empty());
    assert!(
        fixture.shadows_left().is_empty(),
        "{:?}",
        fixture.shadows_left()
    );

    let stage_after_removal = |source: Option<&str>| {
        let (mut fixture, folder) = outside(source);
        let plan = fixture.plan(vec![writing(ControlFile::Schema, "version: 1\n# shared\n")]);
        let view =
            TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
        let declared = crate::production::pinned_declaration(&mut fixture.store).expect("a schema");
        let links = fixture.links();
        let checked = super::super::stage::check(
            &plan,
            &view,
            &declared,
            &links.index(),
            &mut super::super::schema::Citations::default(),
        )
        .expect("the plan checks");
        std::fs::remove_dir_all(&folder).expect("the folder goes");
        let ground = super::super::place::Ground {
            vault: &fixture.vault,
            root: fixture.root,
            schema: &fixture.schema,
        };
        let stopped = super::super::stage::stage(
            &ground,
            &fixture.shadows,
            &plan,
            view.normalizer(),
            checked,
        )
        .expect_err("nothing stands to stage against");
        assert!(
            fixture.shadows_left().is_empty(),
            "{:?}",
            fixture.shadows_left()
        );
        (stopped, folder)
    };
    match stage_after_removal(Some("version: 1\n")) {
        (super::super::stage::Stop::Refused(checks), _) => assert_eq!(
            checks,
            vec![RefusedCheck::drifted(path(SCHEMA), FileState::absent())]
        ),
        (other, _) => panic!("a replace stopped with {other:?}"),
    }
    match stage_after_removal(None) {
        (super::super::stage::Stop::Failed(detail), folder) => {
            assert!(detail.contains("is gone"), "{detail}");
            assert!(detail.contains(&folder.display().to_string()), "{detail}");
        }
        (other, _) => panic!("a create stopped with {other:?}"),
    }

    let (mut fixture, folder) = outside(Some("version: 1\n"));
    let fallback = ShadowHome::resolve_stating(
        &fixture.vault,
        &fixture.data.join("tmp"),
        &norn_fs::MaintainershipKey::new("test", "vault", "data").expect("a key"),
        false,
    )
    .expect("the fallback home");
    fixture.schema = SchemaPlace::Outside {
        folder: folder.clone(),
        name: "schema.yaml".into(),
        shadows: fallback,
    };
    let view =
        TreeView::open(&fixture.vault, &fixture.exclusions, &fixture.schema).expect("a vault");
    let links = fixture.links();
    let authored = norn_wire::AuthoredPlan::new(
        norn_wire::VaultAddress::name(norn_wire::VaultName::new("notes").expect("a name")),
        vec![writing(ControlFile::Schema, "version: 1\n# shared\n")],
    );
    let resolution = crate::planner::resolve::resolve(
        authored,
        fixture.root_identity(),
        &std::collections::BTreeSet::new(),
        &view,
        &links.index(),
    )
    .expect("the plan is planned");
    assert!(resolution.plan.transitions.is_empty());
    assert_eq!(resolution.unresolved.len(), 1);
    let reason = format!("{:?}", resolution.unresolved[0].reason);
    assert!(
        reason.contains("no write outside the vault can publish from"),
        "{reason}"
    );
    assert_eq!(source_at(&folder).as_deref(), Some("version: 1\n"));
}
