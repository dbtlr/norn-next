//! Machine-local directory layout, channel separation, purity, and in-vault
//! path conventions.

use std::path::Path;

use norn_config::machine::tokens;
use norn_config::registry;
use norn_config::{Channel, ConfigDirs, IN_VAULT_CONFIG_PATH, IN_VAULT_SCHEMA_PATH};

use crate::common::{Scratch, entry, label, name};

#[test]
#[allow(clippy::disallowed_methods)] // Registry surface tested for file placement.
fn channel_separation_config_and_data_directory_layout() {
    let scratch = Scratch::new("layout");
    let dirs = scratch.dirs();
    let app = Channel::COMPILED.app_directory();

    assert_eq!(dirs.config_dir(), scratch.config_base().join(app));
    assert_eq!(dirs.data_dir(), scratch.data_base().join(app));
    assert_eq!(dirs.schemas_dir(), dirs.config_dir().join("schemas"));
    assert_eq!(dirs.weights_dir(), dirs.data_dir().join("weights"));
    assert_eq!(dirs.vaults_dir(), dirs.data_dir().join("vaults"));
    assert_eq!(
        dirs.derived_dir(&name("notes")),
        dirs.data_dir().join("vaults").join("notes")
    );
    assert_ne!(
        dirs.derived_dir(&name("notes")),
        dirs.derived_dir(&name("work"))
    );
    assert_eq!(
        dirs.derived_dir(&name("notes")),
        dirs.derived_dir(&name("notes"))
    );

    for path in [
        dirs.schemas_dir(),
        dirs.weights_dir(),
        dirs.vaults_dir(),
        dirs.derived_dir(&name("notes")),
    ] {
        assert!(
            path.components().any(|c| c.as_os_str() == app),
            "{}",
            path.display()
        );
    }

    let other = match Channel::COMPILED {
        Channel::Dev => Channel::Live,
        Channel::Live => Channel::Dev,
    };
    let other_tree = scratch.config_base().join(other.app_directory());
    assert!(
        !dirs.config_dir().starts_with(&other_tree) && !other_tree.starts_with(dirs.config_dir())
    );

    let again = ConfigDirs::new(scratch.config_base(), scratch.data_base()).unwrap();
    assert_eq!(&again, dirs);

    registry::mutate(dirs, |r| {
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    tokens::mutate(dirs, |t| t.add(&label("laptop"), b"secret")).unwrap();
    let names = scratch.names_in(dirs.config_dir());
    assert!(
        names.contains(&"registry.toml".to_string()) && names.contains(&"tokens.toml".to_string())
    );
}

#[test]
fn path_getters_create_nothing_and_in_vault_conventions_are_relative() {
    let scratch = Scratch::new("no-creation");
    let dirs = scratch.dirs();
    let _ = (
        dirs.schemas_dir(),
        dirs.weights_dir(),
        dirs.vaults_dir(),
        dirs.derived_dir(&name("notes")),
    );
    assert_eq!(
        scratch.names_in(&scratch.config_base()),
        Vec::<String>::new()
    );
    assert_eq!(scratch.names_in(&scratch.data_base()), Vec::<String>::new());

    assert_eq!(IN_VAULT_SCHEMA_PATH, ".norn/schema.yaml");
    assert_eq!(IN_VAULT_CONFIG_PATH, ".norn/config.toml");
    for convention in [IN_VAULT_SCHEMA_PATH, IN_VAULT_CONFIG_PATH] {
        assert!(Path::new(convention).is_relative(), "{convention}");
    }
}
