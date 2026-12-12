//! Token-file freshness: fingerprint cost, racy-window convergence, edit
//! detection, fail-closed broken states, and directory mode recovery.

use std::io::{Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use norn_config::machine::tokens::{self, Check, WatchedTokens};
use norn_config::{ConfigDirs, ConfigError};

use crate::common::{Scratch, label};
use crate::tokens::make_fifo;

fn one_token(secret_hex: &str) -> String {
    format!("version = 1\n\n[tokens.laptop]\nsecret = \"{secret_hex}\"\ncreated = 1\n")
}

fn settled(dirs: &ConfigDirs) -> WatchedTokens {
    WatchedTokens::read_with_clock(dirs, || SystemTime::now() + Duration::from_secs(3_600))
}

fn labels(watched: &WatchedTokens) -> Vec<String> {
    watched
        .current()
        .unwrap_or_else(|e| panic!("failing closed: {e}"))
        .labels()
        .map(|l| l.as_str().to_string())
        .collect()
}

fn laptop_secret(watched: &WatchedTokens) -> Vec<u8> {
    watched
        .current()
        .unwrap_or_else(|e| panic!("failing closed: {e}"))
        .get(&label("laptop"))
        .expect("token `laptop`")
        .secret()
        .to_vec()
}

fn assert_unchanged(check: Check) {
    assert_eq!(
        (check.fingerprints(), check.read(), check.replaced()),
        (1, false, false),
        "{check:?}"
    );
}

fn assert_reread(check: Check) {
    assert_eq!(
        (check.fingerprints(), check.read(), check.replaced()),
        (2, true, true),
        "{check:?}"
    );
}

fn past_a_tick() {
    std::thread::sleep(Duration::from_millis(30));
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
fn overwrite_in_place(path: &Path, offset: u64, bytes: &[u8]) {
    let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start(offset)).unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
}

fn secret_offset(text: &str) -> u64 {
    let needle = "secret = \"";
    (text.find(needle).unwrap() + needle.len()) as u64
}

#[allow(clippy::disallowed_methods)]
fn inode_and_size(path: &Path) -> (u64, u64) {
    let metadata = std::fs::metadata(path).unwrap();
    (metadata.ino(), metadata.size())
}

#[allow(clippy::disallowed_methods)]
fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[allow(clippy::disallowed_methods)]
fn remove(path: &Path) {
    std::fs::remove_file(path).unwrap();
}

#[test]
#[allow(clippy::disallowed_methods)]
fn unchanged_absent_racy_future_and_settle_window_convergence() {
    // Absent file stays empty cheaply.
    let absent = Scratch::new("fresh-absent");
    let mut watched_absent = WatchedTokens::read(absent.dirs());
    assert_eq!(labels(&watched_absent), Vec::<String>::new());
    assert_unchanged(watched_absent.check());

    // Settled unchanged file costs 1 fingerprint and 0 reads.
    let steady = Scratch::new("fresh-unchanged");
    tokens::mutate(steady.dirs(), |t| t.add(&label("laptop"), b"secret")).unwrap();
    let mut watched = settled(steady.dirs());
    assert_eq!(labels(&watched), ["laptop"]);
    for _ in 0..3 {
        assert_unchanged(watched.check());
    }

    // Future-timestamped file always rereads.
    let future = Scratch::new("fresh-future");
    future.place_private(&future.tokens_file(), &one_token("0a"));
    let mut watched_future = WatchedTokens::read_with_clock(future.dirs(), || {
        SystemTime::now() - Duration::from_secs(3_600)
    });
    for _ in 0..3 {
        assert_reread(watched_future.check());
    }
    assert_eq!(laptop_secret(&watched_future), [0x0a]);

    // Racy window: rereads while inside window, settles after window, re-races on edit.
    let conv = Scratch::new("fresh-converges");
    let path = conv.tokens_file();
    let text = one_token("0a");
    let base = SystemTime::now();
    conv.place_private(&path, &text);
    let ahead = Arc::new(AtomicU64::new(0));
    let clock = Arc::clone(&ahead);
    let mut watched_conv = WatchedTokens::read_with_clock(conv.dirs(), move || {
        base + Duration::from_secs(clock.load(Ordering::SeqCst))
    });
    let past_the_window = || {
        let m = std::fs::symlink_metadata(&path).unwrap();
        let latest = m.mtime().max(m.ctime()) + 1;
        let base_secs = base
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        ahead.store(
            u64::try_from(latest).unwrap() - base_secs + 4,
            Ordering::SeqCst,
        );
    };

    assert_reread(watched_conv.check());
    ahead.store(1, Ordering::SeqCst);
    assert_reread(watched_conv.check());
    past_the_window();
    assert_reread(watched_conv.check());
    assert_unchanged(watched_conv.check());

    ahead.store(0, Ordering::SeqCst);
    past_a_tick();
    overwrite_in_place(&path, secret_offset(&text), b"0b");
    assert_reread(watched_conv.check());
    assert_eq!(laptop_secret(&watched_conv), [0x0b]);
    assert_reread(watched_conv.check());

    past_the_window();
    assert_reread(watched_conv.check());
    assert_unchanged(watched_conv.check());
    assert_eq!(laptop_secret(&watched_conv), [0x0b]);
}

#[test]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
fn revocation_in_place_edit_restored_mtime_and_removal_are_seen() {
    // Revocation by rewrite and subsequent removal.
    let rev = Scratch::new("fresh-revoked");
    tokens::mutate(rev.dirs(), |t| {
        t.add(&label("laptop"), b"first")?;
        t.add(&label("service"), b"second")
    })
    .unwrap();
    let mut watched = settled(rev.dirs());
    assert_eq!(labels(&watched), ["laptop", "service"]);
    tokens::mutate(rev.dirs(), |t| Ok(t.remove(&label("laptop")))).unwrap();
    assert_reread(watched.check());
    assert_eq!(labels(&watched), ["service"]);
    assert_unchanged(watched.check());

    remove(&rev.tokens_file());
    assert_reread(watched.check());
    assert_eq!(labels(&watched), Vec::<String>::new());

    // In-place same-size edit and restored-mtime edit (detected via ctime).
    let inplace = Scratch::new("fresh-in-place");
    let path = inplace.tokens_file();
    let text = one_token("0a0a");
    inplace.place_private(&path, &text);
    let mut watched = settled(inplace.dirs());
    let before = inode_and_size(&path);
    let original_mtime = std::fs::metadata(&path).unwrap().modified().unwrap();

    past_a_tick();
    overwrite_in_place(&path, secret_offset(&text), b"0b0b");
    assert_eq!(inode_and_size(&path), before);
    assert_reread(watched.check());
    assert_eq!(laptop_secret(&watched), [0x0b, 0x0b]);

    past_a_tick();
    overwrite_in_place(&path, secret_offset(&text), b"0c0c");
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(original_mtime)
        .unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        original_mtime
    );
    assert_eq!(inode_and_size(&path).1, text.len() as u64);
    assert_reread(watched.check());
    assert_eq!(laptop_secret(&watched), [0x0c, 0x0c]);
}

#[test]
#[allow(clippy::disallowed_methods)]
fn changed_file_and_initial_error_fail_closed_until_repaired() {
    // First read refusing fails closed until repaired.
    let initial = Scratch::new("fresh-first-refused");
    let path = initial.tokens_file();
    initial.place_private(&path, "version = 1\n[tokens\n");
    let mut watched = settled(initial.dirs());
    assert!(watched.current().is_err());
    assert_reread(watched.check());
    assert!(watched.current().is_err());
    initial.place_private(&path, &one_token("0e"));
    assert_reread(watched.check());
    assert_eq!(laptop_secret(&watched), [0x0e]);

    // Every broken state after a good read fails closed and recovers once repaired.
    type Break = fn(&Scratch, &Path);
    let cases: [(&str, Break); 6] = [
        ("TOML error", |s, p| {
            s.place_private(p, "version = 1\n[tokens\n")
        }),
        ("illegal label", |s, p| {
            s.place_private(
                p,
                "version = 1\n\n[tokens.\"My Laptop\"]\nsecret = \"0a\"\ncreated = 1\n",
            );
        }),
        ("group-readable mode", |_, p| set_mode(p, 0o640)),
        ("over 1 MiB", |s, p| {
            let mut text = one_token("0a");
            text.push('#');
            text.push_str(&"x".repeat(1_048_576));
            s.place_private(p, &text);
        }),
        ("FIFO", |_, p| {
            remove(p);
            make_fifo(p);
        }),
        ("symlink", |s, p| {
            let elsewhere = s.config_base().join("elsewhere.toml");
            s.place(&elsewhere, &one_token("0a"));
            remove(p);
            std::os::unix::fs::symlink(&elsewhere, p).unwrap();
        }),
    ];
    for (name, break_file) in cases {
        let scratch = Scratch::new("fresh-fail-closed");
        let path = scratch.tokens_file();
        scratch.place_private(&path, &one_token("0a"));
        let mut watched = settled(scratch.dirs());
        assert_eq!(labels(&watched), ["laptop"], "{name}");

        past_a_tick();
        break_file(&scratch, &path);

        let check = watched.check();
        assert_eq!(
            (check.fingerprints(), check.replaced()),
            (2, true),
            "{name}"
        );
        let err = watched.current().expect_err(name);
        if name == "group-readable mode" {
            assert!(
                matches!(err, ConfigError::InsecurePermissions { mode: 0o640, .. }),
                "{err}"
            );
        }

        assert_reread(watched.check());
        assert!(watched.current().is_err(), "{name}");

        past_a_tick();
        remove(&path);
        scratch.place_private(&path, &one_token("0d"));
        assert_reread(watched.check());
        assert_eq!(laptop_secret(&watched), [0x0d], "{name}");
    }
}

#[test]
#[allow(clippy::disallowed_methods)]
fn unstattable_fingerprint_fails_closed_and_recovers() {
    let scratch = Scratch::new("fresh-unstattable");
    let path = scratch.tokens_file();
    scratch.place_private(&path, &one_token("0a"));
    let mut watched = settled(scratch.dirs());
    let directory = scratch.dirs().config_dir().to_path_buf();

    set_mode(&directory, 0o000);
    if std::fs::symlink_metadata(&path).is_ok() {
        set_mode(&directory, 0o700);
        return;
    }

    let check = watched.check();
    set_mode(&directory, 0o700);
    assert_eq!(
        (check.fingerprints(), check.read(), check.replaced()),
        (2, false, true)
    );
    assert!(watched.current().is_err());

    assert_reread(watched.check());
    assert_eq!(laptop_secret(&watched), [0x0a]);
}

#[test]
fn directory_mode_change_and_lift_without_file_edit() {
    let scratch = Scratch::new("fresh-directory-mode");
    let path = scratch.tokens_file();
    scratch.place_private(&path, &one_token("0a"));
    let mut watched = settled(scratch.dirs());

    // Declared limit: loosening the directory alone does not change the file fingerprint.
    set_mode(scratch.dirs().config_dir(), 0o750);
    assert_unchanged(watched.check());
    assert_eq!(labels(&watched), ["laptop"]);

    // Next edit triggers a reread under the loose directory and fails closed.
    past_a_tick();
    overwrite_in_place(&path, secret_offset(&one_token("0a")), b"0f");
    assert_reread(watched.check());
    assert!(matches!(
        watched.current(),
        Err(ConfigError::InsecurePermissions { .. })
    ));

    // Tightening the directory recovers without editing the file.
    set_mode(scratch.dirs().config_dir(), 0o700);
    assert_reread(watched.check());
    assert_eq!(laptop_secret(&watched), [0x0f]);
    assert_unchanged(watched.check());
}
