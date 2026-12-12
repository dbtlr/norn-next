//! Tolerant reader and symlink boundary refusals across both machine-local files.

use norn_config::machine::tokens;
use norn_config::{ConfigDirs, ConfigError};

use crate::common::{Scratch, entry, label, name, registry};

fn both_files(scratch: &Scratch) -> [(&'static str, std::path::PathBuf); 2] {
    [
        ("registry", scratch.registry_file()),
        ("tokens", scratch.tokens_file()),
    ]
}

fn read_either(which: &str, dirs: &ConfigDirs) -> Result<(), ConfigError> {
    match which {
        "registry" => registry::read(dirs).map(|_| ()),
        _ => tokens::read(dirs).map(|_| ()),
    }
}

fn mutate_either(which: &str, dirs: &ConfigDirs) -> Result<(), ConfigError> {
    match which {
        "registry" => registry::mutate(dirs, |r| {
            r.insert(entry("notes", "/home/person/notes"));
            Ok(())
        }),
        _ => tokens::mutate(dirs, |t| t.add(&label("laptop"), b"secret")),
    }
}

fn place_either(scratch: &Scratch, which: &str, path: &std::path::Path, text: &str) {
    match which {
        "registry" => scratch.place(path, text),
        _ => scratch.place_private(path, text),
    }
}

#[allow(clippy::disallowed_methods)]
fn link(target: &std::path::Path, at: &std::path::Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[allow(clippy::disallowed_methods)]
fn unlink(path: &std::path::Path) {
    std::fs::remove_file(path).unwrap();
}

#[allow(clippy::disallowed_types)]
struct LockedDir(std::path::PathBuf);

impl LockedDir {
    #[allow(clippy::disallowed_methods)]
    fn lock(path: std::path::PathBuf) -> Self {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        LockedDir(path)
    }
}

impl Drop for LockedDir {
    #[allow(clippy::disallowed_methods)]
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

#[test]
fn version_ahead_behind_zero_byte_and_integer_overflow_bounds() {
    let scratch = Scratch::new("versions");
    let dirs = scratch.dirs();

    // Version ahead refused on read and mutate for both files.
    for (which, path) in both_files(&scratch) {
        place_either(&scratch, which, &path, "version = 2\n");
        let ConfigError::VersionAhead {
            found, supported, ..
        } = read_either(which, dirs).unwrap_err()
        else {
            panic!("{which}: expected VersionAhead");
        };
        assert_eq!((found, supported), (2, 1));
        assert!(matches!(
            mutate_either(which, dirs).unwrap_err(),
            ConfigError::VersionAhead { .. }
        ));
        assert_eq!(scratch.text_at(&path), "version = 2\n");

        // Overflow (2^64 + 1), i64::MAX, i64::MIN.
        let past = "version = 18446744073709551617\n";
        place_either(&scratch, which, &path, past);
        for err in [
            read_either(which, dirs).unwrap_err(),
            mutate_either(which, dirs).unwrap_err(),
        ] {
            let ConfigError::Corrupt { reason, .. } = err else {
                panic!("{which}: {err}");
            };
            let named = if which == "tokens" {
                "line 1, column"
            } else {
                "18446744073709551617"
            };
            assert!(reason.contains(named), "{reason}");
        }
        assert_eq!(scratch.text_at(&path), past);

        place_either(&scratch, which, &path, &format!("version = {}\n", i64::MAX));
        assert!(matches!(
            read_either(which, dirs).unwrap_err(),
            ConfigError::VersionAhead {
                found: i64::MAX,
                supported: 1,
                ..
            }
        ));

        place_either(&scratch, which, &path, &format!("version = {}\n", i64::MIN));
        assert!(
            matches!(read_either(which, dirs).unwrap_err(), ConfigError::Corrupt { reason, .. } if reason.contains(&i64::MIN.to_string()))
        );
    }

    // Version 0 and 0-byte truncated file are refused as corrupt.
    let reg = Scratch::new("behind-empty");
    reg.place(&reg.registry_file(), "version = 0\n");
    assert!(
        matches!(registry::read(reg.dirs()).unwrap_err(), ConfigError::Corrupt { reason, .. } if reason.contains("version 0"))
    );

    reg.place(&reg.registry_file(), "");
    assert!(
        matches!(registry::read(reg.dirs()).unwrap_err(), ConfigError::Corrupt { reason, .. } if reason.contains("version"))
    );
    assert!(matches!(
        registry::mutate(reg.dirs(), |r| {
            r.insert(entry("notes", "/home/person/notes"));
            Ok(())
        })
        .unwrap_err(),
        ConfigError::Corrupt { .. }
    ));
    assert_eq!(reg.text_at(&reg.registry_file()), "");
}

#[test]
fn unknown_fields_survive_rewrite_and_reads_never_rewrite() {
    let reg = Scratch::new("unknown-fields");
    let original = "version = 1\nfuture_top_level = \"kept\"\n\n\
         [vaults.notes]\nroot = \"/home/person/notes\"\nfuture_entry_field = 7\n\n\
         [future_section]\nsomething = true\n";
    reg.place(&reg.registry_file(), original);

    registry::read(reg.dirs()).unwrap();
    registry::read(reg.dirs()).unwrap();
    assert_eq!(reg.text_at(&reg.registry_file()), original);
    assert_eq!(reg.names_in(reg.dirs().config_dir()), vec!["registry.toml"]);

    registry::mutate(reg.dirs(), |r| {
        r.insert(entry("work", "/home/person/work"));
        Ok(())
    })
    .unwrap();
    let text = reg.text_at(&reg.registry_file());
    assert!(
        text.contains("future_top_level")
            && text.contains("future_entry_field")
            && text.contains("[future_section]")
    );
    let read = registry::read(reg.dirs()).unwrap();
    assert_eq!(read.entries().count(), 2);
    assert_eq!(
        read.get(&name("notes")).unwrap().root.as_path(),
        std::path::Path::new("/home/person/notes")
    );

    let tok = Scratch::new("unknown-token-fields");
    tok.place_private(
        &tok.tokens_file(),
        "version = 1\n\n[tokens.laptop]\nsecret = \"0a0b\"\ncreated = 10\nscope = \"read\"\n",
    );
    tokens::mutate(tok.dirs(), |t| t.add(&label("desktop"), b"\x01\x02")).unwrap();
    let text = tok.text_at(&tok.tokens_file());
    assert!(text.contains("scope = \"read\"") && text.contains("0a0b") && text.contains("0102"));
}

#[test]
fn symlinked_and_dangling_files_and_ancestors_refuse_in_both_directions() {
    let scratch = Scratch::new("symlinks");
    let dirs = scratch.dirs();
    let config = scratch.make_config_dir();

    for (which, path) in both_files(&scratch) {
        // Dangling symlink at file path.
        link(&config.join("gone"), &path);
        assert_eq!(
            read_either(which, dirs).unwrap_err(),
            ConfigError::DanglingSymlink { path: path.clone() }
        );
        assert!(matches!(
            mutate_either(which, dirs).unwrap_err(),
            ConfigError::DanglingSymlink { .. }
        ));
        unlink(&path);

        // Live symlink at file path.
        let elsewhere = config.join("elsewhere");
        place_either(&scratch, which, &elsewhere, "version = 1\n");
        link(&elsewhere, &path);
        assert_eq!(
            read_either(which, dirs).unwrap_err(),
            ConfigError::SymlinkedFile { path: path.clone() }
        );
        assert!(matches!(
            mutate_either(which, dirs).unwrap_err(),
            ConfigError::SymlinkedFile { .. }
        ));
        unlink(&path);
        unlink(&elsewhere);
    }

    // Dangling ancestor directory symlink.
    let anc = Scratch::new("dangling-ancestor");
    link(&anc.config_base().join("gone"), anc.dirs().config_dir());
    for which in ["registry", "tokens"] {
        assert_eq!(
            read_either(which, anc.dirs()).unwrap_err(),
            ConfigError::DanglingSymlink {
                path: anc.dirs().config_dir().to_path_buf()
            }
        );
        assert!(matches!(
            mutate_either(which, anc.dirs()).unwrap_err(),
            ConfigError::DanglingSymlink { .. }
        ));
    }
    unlink(anc.dirs().config_dir());
}

#[test]
#[allow(clippy::disallowed_methods)]
fn unsearchable_symlink_target_and_ancestor_report_stat_failure() {
    let file_case = Scratch::new("unsearchable-target");
    let config = file_case.make_config_dir();
    let locked_path = config.join("locked");
    std::fs::create_dir(&locked_path).unwrap();
    let target = locked_path.join("target");
    std::fs::write(&target, b"bytes").unwrap();
    let locked = LockedDir::lock(locked_path);
    if std::fs::metadata(&target).is_ok() {
        return;
    }
    for (which, path) in both_files(&file_case) {
        link(&target, &path);
        assert!(matches!(
            read_either(which, file_case.dirs()).unwrap_err(),
            ConfigError::Io {
                operation: "resolving the target of",
                ..
            }
        ));
        assert!(matches!(
            mutate_either(which, file_case.dirs()).unwrap_err(),
            ConfigError::Io {
                operation: "resolving the target of",
                ..
            }
        ));
        unlink(&path);
    }
    drop(locked);

    let anc_case = Scratch::new("unsearchable-ancestor-target");
    let locked_path = anc_case.config_base().join("locked");
    std::fs::create_dir(&locked_path).unwrap();
    let target = locked_path.join("real");
    std::fs::create_dir(&target).unwrap();
    link(&target, anc_case.dirs().config_dir());
    let locked = LockedDir::lock(locked_path);
    if std::fs::metadata(&target).is_ok() {
        drop(locked);
        unlink(anc_case.dirs().config_dir());
        return;
    }
    for which in ["registry", "tokens"] {
        assert!(matches!(
            read_either(which, anc_case.dirs()).unwrap_err(),
            ConfigError::Io { .. }
        ));
        assert!(matches!(
            mutate_either(which, anc_case.dirs()).unwrap_err(),
            ConfigError::Io {
                operation: "resolving the target of",
                ..
            }
        ));
    }
    drop(locked);
    unlink(anc_case.dirs().config_dir());
}
