//! **`vault migrate`, end to end**: `Host::vault_migrate` over a real
//! registered vault and a real attachment.

use std::path::Path;

use norn_testkit::process::Sandbox;
use norn_wire::{
    ApplyMode, ControlFile, ErrorDetail, MigrateParams, MigrateReport, MigrationRefusal,
    ReasonCode, SchemaSource, VaultAddress,
};

use crate::attach;

const SCHEMA: &str = ".norn/schema.yaml";
const CONFIG: &str = ".norn/config.toml";

fn a_vault(label: &str, files: &[(&str, &str)]) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault")).expect("the vault root");
    for (at, content) in files {
        let path = root.join("vault").join(at);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("make the parent");
        std::fs::write(path, content).expect("write a file");
    }
    let vault = attach::Vault::adopt(&root).unmeasured();
    (sandbox, vault)
}

fn params(vault: &attach::Vault, mode: ApplyMode) -> MigrateParams {
    MigrateParams::new(VaultAddress::name(vault.name().clone()), mode)
}

fn read(vault: &attach::Vault, at: &str) -> Option<String> {
    std::fs::read_to_string(vault.path().join(at)).ok()
}

fn refusal(refused: &norn_wire::ErrorEnvelope) -> (ControlFile, MigrationRefusal) {
    assert_eq!(
        refused.code(),
        &ReasonCode::VaultMigrationRefused,
        "{refused:?}"
    );
    let ErrorDetail::MigrationRefused { file, reason, .. } = refused.detail() else {
        panic!("refused with {:?}", refused.detail());
    };
    (*file, reason.clone())
}

/// Current control files, missing control files, and external schema sources
/// at the current version all report `already_current` and write nothing.
#[test]
fn current_absent_and_external_schema_source_vaults_are_already_current() {
    {
        let schema = "version: 1\n# the owner's note\nfields:\n  status:\n    type: text\n";
        let config = "# engines\n[engine.sample]\nlimit = 4\n";
        let (_sandbox, vault) = a_vault(
            "host-migrate-current",
            &[(SCHEMA, schema), (CONFIG, config), ("a.md", "A\n")],
        );
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        for mode in [ApplyMode::Preview, ApplyMode::Apply] {
            assert_eq!(
                host.vault_migrate(&params(&vault, mode))
                    .expect("a migrate answers"),
                MigrateReport::already_current()
            );
        }
        assert_eq!(read(&vault, SCHEMA).as_deref(), Some(schema));
        assert_eq!(read(&vault, CONFIG).as_deref(), Some(config));
    }
    {
        let (_sandbox, vault) = a_vault("host-migrate-none", &[("a.md", "A\n")]);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        for mode in [ApplyMode::Preview, ApplyMode::Apply] {
            assert_eq!(
                host.vault_migrate(&params(&vault, mode))
                    .expect("a migrate answers"),
                MigrateReport::already_current()
            );
        }
        assert_eq!(read(&vault, SCHEMA), None);
        assert_eq!(read(&vault, CONFIG), None);
    }
    {
        let (sandbox, vault) = a_vault("host-migrate-source-current", &[("a.md", "A\n")]);
        let source = sandbox.work_dir().join("shared/schema.yaml");
        std::fs::create_dir_all(source.parent().expect("a parent")).expect("the folder");
        std::fs::write(&source, "version: 1\n# shared\n").expect("the schema");
        let host = vault.host_reading_schema_from(SchemaSource::new(&source).expect("a source"));
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_eq!(
            host.vault_migrate(&params(&vault, ApplyMode::Apply))
                .expect("a migrate answers"),
            MigrateReport::already_current()
        );
        assert_eq!(
            std::fs::read_to_string(&source).expect("the source stands"),
            "version: 1\n# shared\n"
        );
        assert_eq!(read(&vault, SCHEMA), None);
    }
}

/// Control files ahead of this build or unreadable are refused naming the file
/// and reason without writing; unknown vault names are refused as unknown.
#[test]
fn unmigratable_control_files_and_unknown_vault_are_refused() {
    let (_sandbox, vault) = a_vault(
        "host-migrate-refused",
        &[(SCHEMA, "version: 1\n"), ("a.md", "A\n")],
    );
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let unknown = host
        .vault_migrate(&MigrateParams::new(
            VaultAddress::name(norn_wire::VaultName::new("elsewhere").expect("a name")),
            ApplyMode::Preview,
        ))
        .expect_err("an unknown vault is refused");
    assert_eq!(unknown.code(), &ReasonCode::HostUnknownVault);

    std::fs::write(vault.path().join(SCHEMA), "version: 2\n").expect("a later schema");
    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        let refused = host
            .vault_migrate(&params(&vault, mode))
            .expect_err("a schema ahead is refused");
        assert_eq!(
            refusal(&refused),
            (ControlFile::Schema, MigrationRefusal::version_ahead(2, 1))
        );
    }
    assert_eq!(read(&vault, SCHEMA).as_deref(), Some("version: 2\n"));

    std::fs::write(vault.path().join(SCHEMA), "version: 1\n").expect("the schema back");
    std::fs::write(vault.path().join(CONFIG), "[engine\n").expect("a broken config");
    let refused = host
        .vault_migrate(&params(&vault, ApplyMode::Apply))
        .expect_err("a config that does not read is refused");
    let (file, reason) = refusal(&refused);
    assert_eq!(file, ControlFile::Config);
    assert!(
        matches!(&reason, MigrationRefusal::Unreadable { detail, .. } if detail.contains("TOML")),
        "{reason:?}"
    );
    assert_eq!(read(&vault, CONFIG).as_deref(), Some("[engine\n"));
}

#[cfg(feature = "induced-failure")]
mod over_test_ladders {
    use norn_host::migration_fixture::{config_ladder, schema_ladder};
    use norn_wire::{
        AppliedTarget, ApplyReport, ContentHash, FileState, OperationKind, ResolvedPlan,
        TargetResult,
    };

    use super::*;

    const OLD_SCHEMA: &str = "version: 1\n# the owner's note\nfields:\n  legacy: # renamed by the step\n    type: text\n";
    const NEW_SCHEMA: &str = "version: 1\n# the owner's note\nfields:\n  status: # renamed by the step\n    type: text\n";
    const OLD_CONFIG: &str = "# engines\n[engine.old]\nlimit = 4 # a bound\n";
    const NEW_CONFIG: &str = "# engines\n[engine.new]\nlimit = 4 # a bound\n";

    fn migrate(
        host: &attach::ServingHost,
        vault: &attach::Vault,
        mode: ApplyMode,
    ) -> Result<MigrateReport, norn_wire::ErrorEnvelope> {
        host.vault_migrate_with_ladders(&params(vault, mode), &schema_ladder(), &config_ladder())
    }

    fn previewed(report: MigrateReport) -> ResolvedPlan {
        let MigrateReport::Migrated { report, .. } = report else {
            panic!("a migrate preview answered {report:?}");
        };
        let ApplyReport::Previewed { plan, .. } = *report else {
            panic!("a migrate preview answered {report:?}");
        };
        plan
    }

    fn writes(plan: &ResolvedPlan) -> Vec<(ControlFile, String)> {
        plan.operations
            .iter()
            .map(|operation| match &operation.kind {
                OperationKind::WriteControlFile { file, content } => (*file, content.clone()),
                kind => panic!("a migration planned {kind:?}"),
            })
            .collect()
    }

    fn hash(text: &str) -> ContentHash {
        ContentHash::new(format!(
            "sha256:{}",
            norn_fs::ContentHash::of(text.as_bytes()).to_hex()
        ))
        .expect("a content hash")
    }

    fn active_schema(host: &attach::ServingHost, vault: &attach::Vault) -> norn_fs::ContentHash {
        host.inspect(vault.name())
            .expect("the vault is served")
            .active_fingerprints
            .expect("the vault serves fingerprints")
            .schema
    }

    #[test]
    fn confirmation_requires_the_entire_preview_and_activates_only_that_plan() {
        let (_sandbox, vault) = a_vault("migrate-confirm", &[(SCHEMA, OLD_SCHEMA)]);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let plan = previewed(migrate(&host, &vault, ApplyMode::Preview).unwrap());
        assert!(matches!(plan.vault, VaultAddress::Resolved { .. }));
        let guarded = |request: &MigrateParams| {
            host.vault_migrate_with_ladders(request, &schema_ladder(), &config_ladder())
        };
        let mut request =
            MigrateParams::new(plan.vault.clone(), ApplyMode::Preview).with_expected(plan.clone());
        assert_eq!(previewed(guarded(&request).unwrap()), plan);
        assert_eq!(read(&vault, SCHEMA).as_deref(), Some(OLD_SCHEMA));
        request.mode = ApplyMode::Apply;
        std::fs::write(vault.path().join(CONFIG), OLD_CONFIG).unwrap();
        assert_eq!(
            refusal(&guarded(&request).unwrap_err()),
            (ControlFile::Config, MigrationRefusal::changed())
        );
        assert_eq!(read(&vault, CONFIG).as_deref(), Some(OLD_CONFIG));
        assert_eq!(read(&vault, SCHEMA).as_deref(), Some(OLD_SCHEMA));

        let both = previewed(migrate(&host, &vault, ApplyMode::Preview).unwrap());
        let confirm = |expected| {
            guarded(
                &MigrateParams::new(both.vault.clone(), ApplyMode::Apply).with_expected(expected),
            )
        };
        let edited = format!("{OLD_SCHEMA}# edited after preview\n");
        std::fs::write(vault.path().join(SCHEMA), &edited).unwrap();
        assert_eq!(
            refusal(&confirm(both.clone()).unwrap_err()),
            (ControlFile::Schema, MigrationRefusal::changed())
        );
        assert_eq!(read(&vault, SCHEMA), Some(edited));
        assert_eq!(read(&vault, CONFIG).as_deref(), Some(OLD_CONFIG));
        std::fs::write(vault.path().join(SCHEMA), OLD_SCHEMA).unwrap();

        let mut stale_root = both.clone();
        stale_root.root = norn_wire::RootIdentity::from_device_and_inode(1, 2);
        assert_eq!(
            confirm(stale_root).unwrap_err().code(),
            &ReasonCode::VaultRootChanged
        );
        let mut stale = both.clone();
        let VaultAddress::Resolved { registration, .. } = &mut stale.vault else {
            unreachable!()
        };
        registration.poll_backend = Some(norn_wire::PollBackend::Poll);
        let named = params(&vault, ApplyMode::Apply).with_expected(stale);
        assert_eq!(
            guarded(&named).unwrap_err().code(),
            &ReasonCode::HostRegistrationChanged
        );

        for altered in [
            {
                let mut p = both.clone();
                p.force = true;
                p
            },
            {
                let mut p = both.clone();
                p.vault = VaultAddress::name(vault.name().clone());
                p
            },
            {
                let mut p = both.clone();
                p.operations.clear();
                p
            },
            {
                let mut p = both.clone();
                p.transitions.clear();
                p
            },
            {
                let mut p = both.clone();
                p.operations[0].kind =
                    OperationKind::write_control_file(ControlFile::Schema, "version: 1\n");
                p
            },
        ] {
            assert!(confirm(altered).is_err());
            assert_eq!(read(&vault, SCHEMA).as_deref(), Some(OLD_SCHEMA));
            assert_eq!(read(&vault, CONFIG).as_deref(), Some(OLD_CONFIG));
        }
        let MigrateReport::Migrated {
            report,
            reload_refused,
            ..
        } = confirm(both.clone()).unwrap()
        else {
            panic!("expected a landing")
        };
        assert!(matches!(*report, ApplyReport::Applied { plan, .. } if plan == both));
        assert_eq!(
            attach::reload_refusal_once_settled(&host, vault.name(), reload_refused),
            None
        );
        assert_eq!(
            active_schema(&host, &vault),
            norn_fs::ContentHash::of(NEW_SCHEMA.as_bytes())
        );
        assert_eq!(read(&vault, CONFIG).as_deref(), Some(NEW_CONFIG));
        assert!(
            confirm(both.clone()).is_err(),
            "a now-empty migration cannot replace the approved one"
        );
    }

    /// Preview plans both rewrites deterministically without writing; apply lands
    /// both and reloads; rerun is already current; when only one file is behind,
    /// only that file is planned.
    #[test]
    fn preview_apply_rerun_and_single_behind_file_over_test_ladders() {
        {
            let (_sandbox, vault) = a_vault(
                "host-migrate-lifecycle",
                &[(SCHEMA, OLD_SCHEMA), (CONFIG, OLD_CONFIG), ("a.md", "A\n")],
            );
            let host = vault.host();
            let _lease = attach::attach_and_wait(&host, vault.name());

            let plan = previewed(migrate(&host, &vault, ApplyMode::Preview).expect("a preview"));
            assert_eq!(
                writes(&plan),
                vec![
                    (ControlFile::Schema, NEW_SCHEMA.to_string()),
                    (ControlFile::Config, NEW_CONFIG.to_string()),
                ]
            );
            let befores: Vec<(&str, &FileState)> = plan
                .transitions
                .iter()
                .map(|transition| (transition.path.as_str(), &transition.before))
                .collect();
            assert_eq!(
                befores,
                vec![
                    (CONFIG, &FileState::present(hash(OLD_CONFIG))),
                    (SCHEMA, &FileState::present(hash(OLD_SCHEMA))),
                ]
            );
            let again = previewed(migrate(&host, &vault, ApplyMode::Preview).expect("a preview"));
            assert_eq!(again, plan);
            assert_eq!(read(&vault, SCHEMA).as_deref(), Some(OLD_SCHEMA));
            assert_eq!(read(&vault, CONFIG).as_deref(), Some(OLD_CONFIG));

            let MigrateReport::Migrated {
                report,
                reload_refused,
                ..
            } = migrate(&host, &vault, ApplyMode::Apply).expect("an apply")
            else {
                panic!("a migrate apply answered another outcome");
            };
            assert_eq!(
                attach::reload_refusal_once_settled(&host, vault.name(), reload_refused),
                None
            );
            let ApplyReport::Applied { targets, .. } = *report else {
                panic!("a migrate apply answered {report:?}");
            };
            let path = |at: &str| norn_wire::DocumentPath::new(at).expect("a vault path");
            assert_eq!(
                targets,
                vec![
                    AppliedTarget::new(path(CONFIG), TargetResult::Wrote),
                    AppliedTarget::new(path(SCHEMA), TargetResult::Wrote),
                ]
            );
            assert_eq!(read(&vault, SCHEMA).as_deref(), Some(NEW_SCHEMA));
            assert_eq!(read(&vault, CONFIG).as_deref(), Some(NEW_CONFIG));
            assert_eq!(
                active_schema(&host, &vault),
                norn_fs::ContentHash::of(NEW_SCHEMA.as_bytes())
            );
            for mode in [ApplyMode::Preview, ApplyMode::Apply] {
                assert_eq!(
                    migrate(&host, &vault, mode).expect("a migrate answers"),
                    MigrateReport::already_current()
                );
            }
            assert_eq!(read(&vault, SCHEMA).as_deref(), Some(NEW_SCHEMA));
            assert_eq!(read(&vault, CONFIG).as_deref(), Some(NEW_CONFIG));
        }

        let (_sandbox, vault) = a_vault(
            "host-migrate-config-only",
            &[(SCHEMA, NEW_SCHEMA), (CONFIG, OLD_CONFIG)],
        );
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let plan = previewed(migrate(&host, &vault, ApplyMode::Preview).expect("a preview"));
        assert_eq!(
            writes(&plan),
            vec![(ControlFile::Config, NEW_CONFIG.to_string())]
        );
    }

    /// A schema read from a `schema_source` outside or inside the vault is
    /// rewritten where it lives, leaving the default path absent.
    #[test]
    fn schema_sources_outside_and_inside_the_vault_are_rewritten_in_place() {
        {
            let (sandbox, vault) = a_vault("host-migrate-source-outside", &[("a.md", "A\n")]);
            let source = sandbox.work_dir().join("shared/schema.yaml");
            std::fs::create_dir_all(source.parent().expect("a parent")).expect("the folder");
            std::fs::write(&source, OLD_SCHEMA).expect("the schema");
            let host =
                vault.host_reading_schema_from(SchemaSource::new(&source).expect("a source"));
            let _lease = attach::attach_and_wait(&host, vault.name());

            let plan = previewed(migrate(&host, &vault, ApplyMode::Preview).expect("a preview"));
            assert_eq!(
                writes(&plan),
                vec![(ControlFile::Schema, NEW_SCHEMA.to_string())]
            );
            assert_eq!(
                plan.transitions
                    .iter()
                    .map(|transition| (transition.path.as_str(), &transition.before))
                    .collect::<Vec<_>>(),
                vec![(SCHEMA, &FileState::present(hash(OLD_SCHEMA)))]
            );
            let MigrateReport::Migrated { reload_refused, .. } =
                migrate(&host, &vault, ApplyMode::Apply).expect("an apply")
            else {
                panic!("a migrate apply answered another outcome");
            };
            assert_eq!(reload_refused, None);
            assert_eq!(
                std::fs::read_to_string(&source).expect("the source stands"),
                NEW_SCHEMA
            );
            assert_eq!(read(&vault, SCHEMA), None);
            assert_eq!(
                active_schema(&host, &vault),
                norn_fs::ContentHash::of(NEW_SCHEMA.as_bytes())
            );
            assert_eq!(
                migrate(&host, &vault, ApplyMode::Apply).expect("a migrate answers"),
                MigrateReport::already_current()
            );
        }
        {
            let (_sandbox, vault) = a_vault(
                "host-migrate-source-inside",
                &[("schemas/notes.yaml", OLD_SCHEMA), ("a.md", "A\n")],
            );
            let source = vault.path().join("schemas/notes.yaml");
            let host =
                vault.host_reading_schema_from(SchemaSource::new(&source).expect("a source"));
            let _lease = attach::attach_and_wait(&host, vault.name());

            let MigrateReport::Migrated { reload_refused, .. } =
                migrate(&host, &vault, ApplyMode::Apply).expect("an apply")
            else {
                panic!("a migrate apply answered another outcome");
            };
            assert_eq!(reload_refused, None);
            assert_eq!(
                read(&vault, "schemas/notes.yaml").as_deref(),
                Some(NEW_SCHEMA)
            );
            assert_eq!(read(&vault, SCHEMA), None);
            assert_eq!(
                active_schema(&host, &vault),
                norn_fs::ContentHash::of(NEW_SCHEMA.as_bytes())
            );
        }
    }

    static MIDWAY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    const THEIRS: &str =
        "# engines\n[engine.old]\nlimit = 4 # a bound\n# theirs, written mid-migration\n";

    /// Steps that drop a comment or meet a concurrent file edit refuse without
    /// writing either control file.
    #[test]
    fn lost_comment_and_midway_edit_refuse_without_writing() {
        let (_sandbox, vault) = a_vault(
            "host-migrate-safety",
            &[(SCHEMA, OLD_SCHEMA), (CONFIG, OLD_CONFIG)],
        );
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());

        let mut careless = schema_ladder();
        careless.steps[0].rewrite =
            |text| text.replacen("  legacy: # renamed by the step", "  status:", 1);
        for mode in [ApplyMode::Preview, ApplyMode::Apply] {
            let refused = host
                .vault_migrate_with_ladders(&params(&vault, mode), &careless, &config_ladder())
                .expect_err("a lost comment is refused");
            assert_eq!(
                refusal(&refused),
                (
                    ControlFile::Schema,
                    MigrationRefusal::comment_lost("# renamed by the step")
                )
            );
        }
        assert_eq!(read(&vault, SCHEMA).as_deref(), Some(OLD_SCHEMA));
        assert_eq!(read(&vault, CONFIG).as_deref(), Some(OLD_CONFIG));

        MIDWAY
            .set(vault.path().join(CONFIG))
            .expect("one case meddles");
        let mut meddling = config_ladder();
        meddling.steps[0].rewrite = |text| {
            std::fs::write(MIDWAY.get().expect("the config's path"), THEIRS)
                .expect("the other writer's edit");
            text.replacen("[engine.old]", "[engine.new]", 1)
        };
        let refused = host
            .vault_migrate_with_ladders(
                &params(&vault, ApplyMode::Apply),
                &schema_ladder(),
                &meddling,
            )
            .expect_err("a file changed since it was read is refused");
        assert_eq!(
            refusal(&refused),
            (ControlFile::Config, MigrationRefusal::changed())
        );
        assert_eq!(read(&vault, CONFIG).as_deref(), Some(THEIRS));
        assert_eq!(read(&vault, SCHEMA).as_deref(), Some(OLD_SCHEMA));
    }
}
