//! Concurrency, atomic replacement, lock safety, temporary sweeping, and
//! re-entrancy guards for machine-local files.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use norn_config::ConfigError;
use norn_config::machine::tokens;

use crate::common::{Scratch, entry, label, name, registry};

const WRITERS: usize = 4;
const PER_WRITER: usize = 10;
const SEEDED: usize = 32;

#[allow(clippy::disallowed_methods)] // Harness scaffolding: judging what the write protocol did to the name.
fn inode_of(path: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        .ino()
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: planting a link the API never writes.
fn link(target: &std::path::Path, at: &std::path::Path) {
    std::os::unix::fs::symlink(target, at).expect("a symlink");
}

#[test]
fn concurrent_token_and_registry_writes_all_land() {
    let tok_scratch = Scratch::new("token-race");
    let tok_dirs = tok_scratch.dirs().clone();
    thread::scope(|scope| {
        for writer in 0..WRITERS {
            let dirs = tok_dirs.clone();
            scope.spawn(move || {
                for round in 0..PER_WRITER {
                    tokens::mutate(&dirs, |t| {
                        t.add(
                            &label(&format!("w{writer}-{round}")),
                            &[writer as u8, round as u8],
                        )
                    })
                    .expect("a token");
                }
            });
        }
    });
    let read_tok = tokens::read(&tok_dirs).expect("the tokens");
    assert_eq!(read_tok.all().count(), WRITERS * PER_WRITER);
    for writer in 0..WRITERS {
        for round in 0..PER_WRITER {
            let wanted = format!("w{writer}-{round}");
            let token = read_tok
                .all()
                .find(|t| t.label().as_str() == wanted)
                .unwrap_or_else(|| panic!("`{wanted}` was lost"));
            assert_eq!(token.secret(), &[writer as u8, round as u8]);
        }
    }

    let reg_scratch = Scratch::new("registry-race");
    let reg_dirs = reg_scratch.dirs().clone();
    thread::scope(|scope| {
        for writer in 0..WRITERS {
            let dirs = reg_dirs.clone();
            scope.spawn(move || {
                for round in 0..PER_WRITER {
                    registry::mutate(&dirs, |r| {
                        r.insert(entry(
                            &format!("w{writer}-{round}"),
                            &format!("/vaults/w{writer}/{round}"),
                        ));
                        Ok(())
                    })
                    .expect("a registration");
                }
            });
        }
    });
    let read_reg = registry::read(&reg_dirs).expect("the registry");
    assert_eq!(read_reg.entries().count(), WRITERS * PER_WRITER);
    assert!(read_reg.get(&name("w0-0")).is_some());
    assert!(
        read_reg
            .get(&name(&format!("w{}-{}", WRITERS - 1, PER_WRITER - 1)))
            .is_some()
    );
}

#[test]
fn reader_soak_atomic_inode_replacement_and_noop_stability() {
    // Reader running flat out beside a writer never sees a partial file.
    let soak = Scratch::new("crash-window");
    let dirs = soak.dirs().clone();
    registry::mutate(&dirs, |r| {
        for seed in 0..SEEDED {
            r.insert(entry(&format!("s{seed}"), &format!("/vaults/seed/{seed}")));
        }
        Ok(())
    })
    .unwrap();

    let writing = Arc::new(AtomicBool::new(true));
    let reader_dirs = dirs.clone();
    let reader_flag = Arc::clone(&writing);
    let reader = thread::spawn(move || {
        let mut counts = Vec::new();
        while reader_flag.load(Ordering::Relaxed) {
            counts.push(registry::read(&reader_dirs).unwrap().entries().count());
        }
        counts
    });
    let rounds = 100;
    for round in 0..rounds {
        registry::mutate(&dirs, |r| {
            r.insert(entry(&format!("v{round}"), &format!("/vaults/{round}")));
            Ok(())
        })
        .unwrap();
    }
    writing.store(false, Ordering::Relaxed);
    let counts = reader.join().unwrap();
    assert!(!counts.is_empty());
    assert!(
        counts
            .iter()
            .all(|c| (SEEDED..=SEEDED + rounds).contains(c))
    );
    assert_eq!(
        registry::read(&dirs).unwrap().entries().count(),
        SEEDED + rounds
    );

    // Every mutating write replaces the inode on both registry and tokens; no-op keeps it.
    let rep = Scratch::new("replacement");
    let mut inodes = Vec::new();
    for round in 0..4 {
        registry::mutate(rep.dirs(), |r| {
            r.insert(entry(&format!("v{round}"), &format!("/vaults/{round}")));
            Ok(())
        })
        .unwrap();
        inodes.push(inode_of(&rep.registry_file()));
        assert_eq!(
            registry::read(rep.dirs()).unwrap().entries().count(),
            round + 1
        );
    }
    for pair in inodes.windows(2) {
        assert_ne!(pair[0], pair[1], "file edited in place");
    }
    let stable_ino = inode_of(&rep.registry_file());
    let stable_text = rep.text_at(&rep.registry_file());
    registry::mutate(rep.dirs(), |_| Ok(())).unwrap();
    registry::mutate(rep.dirs(), |r| {
        r.remove(&name("absent"));
        r.insert(entry("v0", "/vaults/0"));
        Ok(())
    })
    .unwrap();
    assert_eq!(inode_of(&rep.registry_file()), stable_ino);
    assert_eq!(rep.text_at(&rep.registry_file()), stable_text);

    tokens::mutate(rep.dirs(), |t| t.add(&label("first"), b"a")).unwrap();
    let tok_ino = inode_of(&rep.tokens_file());
    tokens::mutate(rep.dirs(), |t| t.add(&label("second"), b"b")).unwrap();
    assert_ne!(tok_ino, inode_of(&rep.tokens_file()));
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging planted dirs to judge sweep.
fn write_protocol_temporaries_and_orphan_sweeping() {
    let clean = Scratch::new("no-temporaries");
    for round in 0..5 {
        registry::mutate(clean.dirs(), |r| {
            r.insert(entry(&format!("v{round}"), &format!("/vaults/{round}")));
            Ok(())
        })
        .unwrap();
    }
    tokens::mutate(clean.dirs(), |t| t.add(&label("laptop"), b"secret")).unwrap();
    assert_eq!(
        clean.names_in(clean.dirs().config_dir()),
        vec![
            ".registry.toml.lock",
            ".tokens.toml.lock",
            "registry.toml",
            "tokens.toml"
        ]
    );

    // Dead writer's temporary is swept; neighbour file's temporary and planted dirs are spared.
    let sweep = Scratch::new("orphan-sweep");
    let cfg = sweep.make_config_dir();
    let tok_orphan = cfg.join(".tokens.toml.tmp-1234-0");
    sweep.place_private(
        &tok_orphan,
        "version = 1\n\n[tokens.ghost]\nsecret = \"0a\"\n",
    );
    let planted_dir = cfg.join(".registry.toml.tmp-planted");
    std::fs::create_dir(&planted_dir).unwrap();

    // Registry mutation leaves tokens' temporary and planted directory alone.
    registry::mutate(sweep.dirs(), |r| {
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    assert!(planted_dir.is_dir());
    assert!(
        sweep
            .names_in(&cfg)
            .contains(&".tokens.toml.tmp-1234-0".to_string())
    );

    // Token mutation sweeps its own orphan temporary.
    tokens::mutate(sweep.dirs(), |t| t.add(&label("laptop"), b"secret")).unwrap();
    assert!(
        !sweep
            .names_in(&cfg)
            .iter()
            .any(|n| n.starts_with(".tokens.toml.tmp-"))
    );
}

#[test]
fn symlink_at_lock_name_is_refused_rather_than_followed() {
    let scratch = Scratch::new("lock-link");
    let config = scratch.make_config_dir();
    let elsewhere = config.join("elsewhere");
    scratch.place(&elsewhere, "");
    link(&elsewhere, &config.join(".registry.toml.lock"));

    let error = registry::mutate(scratch.dirs(), |r| {
        r.insert(entry("notes", "/home/person/notes"));
        Ok(())
    })
    .expect_err("a link at the lock name");
    assert!(
        matches!(
            error,
            ConfigError::Io {
                operation: "opening",
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn nested_mutation_refused_for_same_file_and_allowed_across_files() {
    let scratch = Scratch::new("re-entry");
    let dirs = scratch.dirs();
    let nested = registry::mutate(dirs, |r| {
        r.insert(entry("notes", "/home/person/notes"));
        Ok(registry::mutate(dirs, |inner| {
            inner.insert(entry("work", "/home/person/work"));
            Ok(())
        }))
    })
    .unwrap();
    assert!(matches!(
        nested.unwrap_err(),
        ConfigError::NestedMutation { .. }
    ));
    assert_eq!(registry::read(dirs).unwrap().entries().count(), 1);
    registry::mutate(dirs, |r| {
        r.insert(entry("work", "/home/person/work"));
        Ok(())
    })
    .unwrap();

    // Cross-file nesting is allowed.
    let cross = Scratch::new("re-entry-other");
    registry::mutate(cross.dirs(), |r| {
        r.insert(entry("notes", "/home/person/notes"));
        tokens::mutate(cross.dirs(), |t| t.add(&label("laptop"), b"secret"))
    })
    .unwrap();
    assert_eq!(tokens::read(cross.dirs()).unwrap().all().count(), 1);
    assert_eq!(registry::read(cross.dirs()).unwrap().entries().count(), 1);
}
