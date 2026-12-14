//! Vault-name grammar, token-label grammar, and absolute UTF-8 path contracts.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use norn_config::machine::tokens::TokenLabel;
use norn_config::registry::{SchemaSource, VaultRoot};
use norn_config::{ConfigDirs, ConfigError, VaultName};

#[test]
fn vault_names_and_token_labels_grammar_and_bounds() {
    for (text, needle) in [
        ("", "at least one character"),
        ("Notes", "lowercase ASCII letter"),
        ("notes_1", "lowercase ASCII letters, digits"),
        ("notes/deep", "lowercase ASCII letters, digits"),
        ("..", "lowercase ASCII letter"),
    ] {
        let error = ConfigError::from(VaultName::new(text).unwrap_err());
        let ConfigError::IllegalName { name, problem } = error else {
            panic!("`{text}` not refused as IllegalName");
        };
        assert_eq!(name, text);
        assert!(problem.contains(needle), "`{text}`: {problem}");
    }

    // Overlong vault name is echoed bounded.
    let offered = format!("a{}", "x".repeat(4 * 1024 * 1024));
    let ConfigError::IllegalName { name, problem } =
        ConfigError::from(VaultName::new(&offered).unwrap_err())
    else {
        panic!("expected IllegalName");
    };
    assert!(problem.contains("255 bytes"), "{problem}");
    assert!(name.len() < VaultName::MAXIMUM_BYTES + 8);
    assert!(name.starts_with("axx") && !name.ends_with('x'), "{name}");

    // Token label grammar and 64-byte cap.
    for text in ["a", "0", "laptop", "laptop-2", "ci_runner.3"] {
        let label = TokenLabel::new(text).unwrap();
        assert_eq!((label.as_str(), label.to_string().as_str()), (text, text));
    }
    for (text, needle) in [
        ("", "at least one character"),
        ("-laptop", "opens with"),
        ("_laptop", "opens with"),
        (".laptop", "opens with"),
        ("Laptop", "opens with"),
        ("my laptop", "holds only"),
        ("laptop/2", "holds only"),
        ("laptøp", "holds only"),
    ] {
        let ConfigError::IllegalLabel { label, problem } =
            ConfigError::from(TokenLabel::new(text).unwrap_err())
        else {
            panic!("`{text}` not refused as IllegalLabel");
        };
        assert_eq!(label, text);
        assert!(problem.contains(needle), "`{text}`: {problem}");
    }
    assert!(TokenLabel::new("x".repeat(TokenLabel::MAXIMUM_BYTES)).is_ok());
    let ConfigError::IllegalLabel { problem, .. } =
        ConfigError::from(TokenLabel::new("x".repeat(TokenLabel::MAXIMUM_BYTES + 1)).unwrap_err())
    else {
        panic!("expected IllegalLabel");
    };
    assert!(problem.contains("64 bytes"), "{problem}");
}

#[test]
fn paths_must_be_absolute_utf8() {
    assert_eq!(
        VaultRoot::new("/home/person/notes")
            .unwrap()
            .as_path()
            .to_str(),
        Some("/home/person/notes")
    );
    for text in ["", "./notes", "../notes"] {
        assert_eq!(
            VaultRoot::new(text).unwrap_err().what(),
            "vault root",
            "{text}"
        );
    }

    let mangled = PathBuf::from(OsString::from_vec(vec![b'/', 0xff, 0xfe]));
    for (subject, relative, not_text) in [
        (
            "vault root",
            VaultRoot::new("notes").err().map(ConfigError::from),
            VaultRoot::new(mangled.clone()).err().map(ConfigError::from),
        ),
        (
            "schema source",
            SchemaSource::new("schemas/notes.yaml")
                .err()
                .map(ConfigError::from),
            SchemaSource::new(mangled.clone())
                .err()
                .map(ConfigError::from),
        ),
        (
            "config base",
            ConfigDirs::new("config", "/data").err(),
            ConfigDirs::new(mangled.clone(), "/data").err(),
        ),
        (
            "data base",
            ConfigDirs::new("/config", "data").err(),
            ConfigDirs::new("/config", mangled.clone()).err(),
        ),
    ] {
        for (error, expected) in [(relative, "absolute"), (not_text, "UTF-8")] {
            let ConfigError::IllegalPath {
                subject: refused,
                problem,
                ..
            } = error.unwrap()
            else {
                panic!("`{subject}` not refused as IllegalPath");
            };
            assert_eq!(refused, subject);
            assert!(problem.contains(expected), "{subject}: {problem}");
        }
    }
}
