use super::*;
use norn_testkit::scratch::Scratch;

// The startup cases run the sweep a host runs as it is built, with no vault
// registered, so every derived directory they arrange is unregistered.

#[test]
#[allow(clippy::disallowed_methods)] // Private derived-state fixtures.
fn startup_sweep_isolates_store_failures_and_retains_all_causes() {
    // 1. Multiple failed lock acquisitions do not skip later stores and every
    // actual failure cause is retained.
    {
        let scratch = Scratch::new("count-orphan-sweep-errors");
        let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
        for name in ["aaa-first-failure", "bbb-second-failure", "zzz-success"] {
            let derived = dirs.derived_dir(&VaultName::new(name).unwrap());
            let results = derived.join(STORE_FILE).with_extension("count-results");
            std::fs::create_dir_all(&results).unwrap();
            std::fs::write(
                results.join("result-0123456789abcdef0123456789abcdef.sqlite3"),
                b"orphan",
            )
            .unwrap();
            if name != "zzz-success" {
                std::fs::create_dir(derived.join(MAINTAINER_LOCK_FILE)).unwrap();
            }
        }
        let ops = ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(64, 64).unwrap());
        ops.sweep_unregistered(&[]);
        let failures = ops
            .last_reader_cleanup_error()
            .expect("both failed lock acquisitions");
        assert!(failures.contains("aaa-first-failure"), "{failures}");
        assert!(failures.contains("bbb-second-failure"), "{failures}");
        let good = dirs
            .derived_dir(&VaultName::new("zzz-success").unwrap())
            .join(STORE_FILE)
            .with_extension("count-results");
        assert!(
            !good
                .join("result-0123456789abcdef0123456789abcdef.sqlite3")
                .exists(),
            "one store failure does not skip later stores"
        );
    }

    // 2. On unix, an inaccessible derived directory records an error without
    // skipping other stores.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new("count-orphan-discovery-errors");
        let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
        for name in ["aaa-failed", "zzz-success"] {
            let derived = dirs.derived_dir(&VaultName::new(name).unwrap());
            let results = derived.join(STORE_FILE).with_extension("count-results");
            std::fs::create_dir_all(&results).unwrap();
            std::fs::write(
                results.join("result-0123456789abcdef0123456789abcdef.sqlite3"),
                b"orphan",
            )
            .unwrap();
        }
        let inaccessible = dirs.derived_dir(&VaultName::new("aaa-failed").unwrap());
        std::fs::set_permissions(&inaccessible, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&inaccessible).is_ok() {
            std::fs::set_permissions(&inaccessible, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            eprintln!("skipped: this account reads a mode-000 directory");
            return;
        }
        let ops = ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(64, 64).unwrap());
        ops.sweep_unregistered(&[]);
        std::fs::set_permissions(&inaccessible, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(ops.last_reader_cleanup_error().is_some());
        let good = dirs
            .derived_dir(&VaultName::new("zzz-success").unwrap())
            .join(STORE_FILE)
            .with_extension("count-results");
        assert!(
            !good
                .join("result-0123456789abcdef0123456789abcdef.sqlite3")
                .exists(),
            "one inaccessible store cannot prevent cleaning another"
        );
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // A private derived-state fixture, not a vault tree.
fn startup_reclaims_count_orphans_only_after_acquiring_maintainership() {
    let scratch = Scratch::new("count-orphan-lock");
    let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
    let name = VaultName::new("counts").unwrap();
    let derived = dirs.derived_dir(&name);
    let results = derived.join(STORE_FILE).with_extension("count-results");
    std::fs::create_dir_all(&results).unwrap();
    let orphan = results.join("result-0123456789abcdef0123456789abcdef.sqlite3");
    let unrelated = results.join("keep-this-file");
    std::fs::write(&orphan, b"unfinished private result").unwrap();
    std::fs::write(&unrelated, b"not a result").unwrap();
    let Acquisition::Acquired(held) = try_acquire(&derived.join(MAINTAINER_LOCK_FILE)).unwrap()
    else {
        panic!("fixture lock");
    };
    let ops = ProductionEntryOps::new(dirs.clone(), ProductionPolicy::new(64, 64).unwrap());
    ops.sweep_unregistered(&[]);
    assert!(
        orphan.exists(),
        "startup must leave another maintainer's files alone"
    );
    assert!(ops.last_reader_cleanup_error().is_none());
    drop(held);
    let ops = ProductionEntryOps::new(dirs, ProductionPolicy::new(64, 64).unwrap());
    ops.sweep_unregistered(&[]);
    assert!(!orphan.exists(), "startup reclaims an abandoned result");
    assert!(
        unrelated.exists(),
        "the sweep only owns its recognized names"
    );
    assert!(ops.last_reader_cleanup_error().is_none());
}

#[test]
fn cleanup_failure_history_keeps_recent_causes_and_counts_dropped_failures() {
    let scratch = Scratch::new("cleanup-failure-history");
    let dirs = ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap();
    let ops = ProductionEntryOps::new(dirs, ProductionPolicy::new(2, 2).unwrap());
    for index in 0..1000 {
        ops.record_cleanup_failure(format!("failure-{index:04}"));
    }
    let failures = ops.last_reader_cleanup_error().expect("recorded failures");
    assert!(
        failures.len() < 200,
        "unbounded failure text: {} bytes",
        failures.len()
    );
    assert!(
        failures.contains("992 older failures dropped"),
        "{failures}"
    );
    assert!(!failures.contains("failure-0991"), "{failures}");
    for index in 992..1000 {
        assert!(
            failures.contains(&format!("failure-{index:04}")),
            "{failures}"
        );
    }
    assert!(failures.ends_with("failure-0999"), "{failures}");
}
