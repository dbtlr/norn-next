//! The generic per-vault config envelope.

use norn_config::vault::{VaultConfig, VaultConfigError};

#[test]
fn vault_config_absent_empty_engine_and_unknown_top_level() {
    assert!(VaultConfig::parse(None).unwrap().engine("sample").is_none());
    assert!(
        VaultConfig::parse(Some(b""))
            .unwrap()
            .engine("sample")
            .is_none()
    );

    let config = VaultConfig::parse(Some(
        b"title = 'notes'\n\n[future]\nenabled = true\n\n[engine.sample]\nlimit = 4\n",
    ))
    .unwrap();
    assert!(config.engine("title").is_none());
    assert!(config.engine("future").is_none());
    assert!(config.engine("other").is_none());
    assert_eq!(
        config
            .engine("sample")
            .unwrap()
            .table()
            .get("limit")
            .and_then(toml::Value::as_integer),
        Some(4)
    );
}

#[test]
fn vault_config_refuses_invalid_utf8_toml_and_non_table_engines() {
    assert!(matches!(
        VaultConfig::parse(Some(&[0xff])).unwrap_err(),
        VaultConfigError::InvalidUtf8 { .. }
    ));
    assert!(matches!(
        VaultConfig::parse(Some(b"[engine.sample\n")).unwrap_err(),
        VaultConfigError::InvalidToml { .. }
    ));
    assert!(matches!(
        VaultConfig::parse(Some(b"engine = true\n")).unwrap_err(),
        VaultConfigError::InvalidEngineTable { .. }
    ));
    assert!(matches!(
        VaultConfig::parse(Some(b"engine.sample = true\n")).unwrap_err(),
        VaultConfigError::InvalidEngineSection { ref name, .. } if name == "sample"
    ));
}
