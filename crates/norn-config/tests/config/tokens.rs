//! The token file: what it stores, what it refuses, and the modes it insists
//! on in both directions.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use norn_config::ConfigError;
use norn_config::machine::tokens::{self, Token};

use crate::common::{Scratch, label};

const TOKEN_FILE_CAP: usize = 1_048_576;

fn token<'a>(tokens: &'a tokens::Tokens, wanted: &str) -> &'a Token {
    tokens
        .all()
        .find(|token| token.label().as_str() == wanted)
        .unwrap_or_else(|| panic!("`{wanted}` was not stored"))
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: judging the mode the API wrote.
fn mode_of(path: &Path) -> u32 {
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("reading the mode of {}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o7777
}

#[allow(clippy::disallowed_methods)] // Harness scaffolding: arranging a mode the API never writes.
fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .unwrap_or_else(|e| panic!("setting the mode of {}: {e}", path.display()));
}

fn token_file_of_length(length: usize) -> String {
    let head = "version = 1\n\n[tokens.laptop]\nsecret = \"0a\"\ncreated = 1\n#";
    let mut text = String::from(head);
    text.push_str(&"x".repeat(length - head.len() - 1));
    text.push('\n');
    assert_eq!(text.len(), length);
    text
}

/// Put a FIFO at `path`. Through the system's `mkfifo`, because the suite
/// carries no `unsafe` and the standard library has no name for the call.
pub(crate) fn make_fifo(path: &Path) {
    let status = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("running mkfifo");
    assert!(status.success(), "mkfifo {} failed", path.display());
}

#[test]
fn absent_file_round_trip_stamp_add_and_remove() {
    let scratch = Scratch::new("tokens-lifecycle");
    let dirs = scratch.dirs();

    let empty = tokens::read(dirs).expect("no tokens");
    assert_eq!(empty.labels().count(), 0);
    assert_eq!(
        scratch.names_in(&scratch.config_base()),
        Vec::<String>::new()
    );

    let before = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock past the epoch")
        .as_secs();
    let secret: Vec<u8> = (0..=255u8).collect();
    tokens::mutate(dirs, |tokens| {
        tokens.add(&label("laptop"), &secret)?;
        tokens.add(&label("service"), b"second")
    })
    .expect("two tokens");
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a clock past the epoch")
        .as_secs();

    let read = tokens::read(dirs).expect("the tokens");
    assert_eq!(read.all().count(), 2);
    assert_eq!(
        read.labels().map(|l| l.as_str()).collect::<Vec<_>>(),
        ["laptop", "service"]
    );
    assert_eq!(token(&read, "laptop").secret(), &secret[..]);
    let created = token(&read, "laptop")
        .created()
        .duration_since(UNIX_EPOCH)
        .expect("a stamp past the epoch")
        .as_secs();
    assert!(
        created >= before && created <= after,
        "{created} not in [{before}, {after}]"
    );

    assert!(tokens::mutate(dirs, |t| Ok(t.remove(&label("laptop")))).unwrap());
    assert!(!tokens::mutate(dirs, |t| Ok(t.remove(&label("laptop")))).unwrap());
    let read = tokens::read(dirs).expect("remaining tokens");
    assert_eq!(
        read.labels().map(|l| l.as_str()).collect::<Vec<_>>(),
        ["service"]
    );
}

#[test]
fn duplicate_label_and_empty_secret_are_refused() {
    let scratch = Scratch::new("tokens-dup-empty");
    let dirs = scratch.dirs();

    let err = tokens::mutate(dirs, |t| t.add(&label("laptop"), b"")).expect_err("empty secret");
    assert_eq!(
        err,
        ConfigError::EmptySecret {
            label: "laptop".to_string()
        }
    );
    assert_eq!(tokens::read(dirs).unwrap().all().count(), 0);

    tokens::mutate(dirs, |t| t.add(&label("laptop"), b"first")).unwrap();
    let before = scratch.text_at(&scratch.tokens_file());
    let err =
        tokens::mutate(dirs, |t| t.add(&label("laptop"), b"second")).expect_err("duplicate label");
    assert_eq!(
        err,
        ConfigError::DuplicateLabel {
            label: "laptop".to_string()
        }
    );
    assert_eq!(scratch.text_at(&scratch.tokens_file()), before);
    assert_eq!(
        token(&tokens::read(dirs).unwrap(), "laptop").secret(),
        b"first"
    );

    // Stored empty secret is refused on read as well.
    let stored = Scratch::new("tokens-stored-empty");
    stored.place_private(
        &stored.tokens_file(),
        "version = 1\n\n[tokens.laptop]\nsecret = \"\"\ncreated = 1\n",
    );
    let err = tokens::read(stored.dirs()).expect_err("stored empty secret");
    let ConfigError::Corrupt { reason, .. } = &err else {
        panic!("expected corrupt: {err}");
    };
    assert!(
        reason.contains("token `laptop`") && reason.contains("`secret` is empty"),
        "{reason}"
    );
    assert!(
        tokens::WatchedTokens::read(stored.dirs())
            .current()
            .is_err()
    );
}

#[test]
fn rotation_and_relabel_drop_removed_tokens_unknown_fields() {
    let rotated = Scratch::new("rotation");
    rotated.place_private(
        &rotated.tokens_file(),
        "version = 1\n\n[tokens.laptop]\nsecret = \"0a0b\"\ncreated = 10\nrevoked = true\n",
    );
    tokens::mutate(rotated.dirs(), |tokens| {
        tokens.remove(&label("laptop"));
        tokens.add(&label("laptop"), b"\x02\x03")
    })
    .expect("rotation");
    let text = rotated.text_at(&rotated.tokens_file());
    assert!(!text.contains("revoked") && text.contains("0203"), "{text}");

    let relabel = Scratch::new("relabel");
    relabel.place_private(
        &relabel.tokens_file(),
        "version = 1\n\n[tokens.laptop]\nsecret = \"0a0b\"\ncreated = 10\nscope = \"read\"\n",
    );
    tokens::mutate(relabel.dirs(), |tokens| {
        tokens.remove(&label("laptop"));
        tokens.add(&label("desktop"), b"\x0a\x0b")
    })
    .expect("relabel");
    let text = relabel.text_at(&relabel.tokens_file());
    assert!(
        !text.contains("scope") && text.contains("[tokens.desktop]"),
        "{text}"
    );
}

#[test]
#[allow(clippy::disallowed_methods)] // Registry surface compared against token file mode.
fn written_modes_tighter_owner_mode_and_registry_contrast() {
    let scratch = Scratch::new("tokens-modes");
    let dirs = scratch.dirs();
    tokens::mutate(dirs, |t| t.add(&label("laptop"), b"secret")).unwrap();
    assert_eq!(mode_of(dirs.config_dir()), 0o700);
    assert_eq!(mode_of(&scratch.tokens_file()), 0o600);

    // Rewrite preserves 0o600; tighter 0o400 is still readable.
    tokens::mutate(dirs, |t| t.add(&label("service"), b"secret")).unwrap();
    assert_eq!(mode_of(&scratch.tokens_file()), 0o600);
    set_mode(&scratch.tokens_file(), 0o400);
    assert_eq!(tokens::read(dirs).unwrap().all().count(), 2);

    // Registry is not held to the token mode.
    let reg = Scratch::new("registry-mode");
    norn_config::registry::mutate(reg.dirs(), |registry| {
        registry.insert(crate::common::entry("notes", "/home/person/notes"));
        Ok(())
    })
    .unwrap();
    assert_eq!(mode_of(&reg.registry_file()), 0o644);
    norn_config::registry::read(reg.dirs()).unwrap();
}

#[test]
fn loose_directory_is_refused_in_both_directions() {
    for loosened in [0o755, 0o770, 0o707, 0o777] {
        let scratch = Scratch::new("loose-directory");
        let dirs = scratch.dirs();
        scratch.place(&scratch.tokens_file(), "version = 1\n");
        set_mode(&scratch.tokens_file(), 0o600);
        set_mode(dirs.config_dir(), loosened);

        let err = tokens::read(dirs).expect_err("loose config directory");
        let ConfigError::InsecurePermissions { path, mode } = err else {
            panic!("mode {loosened:04o}: {err}");
        };
        assert_eq!(path, dirs.config_dir());
        assert_eq!(mode, loosened);

        let err = tokens::mutate(dirs, |t| t.add(&label("laptop"), b"secret"))
            .expect_err("mutation under loose directory");
        assert!(
            matches!(err, ConfigError::InsecurePermissions { .. }),
            "{err}"
        );
    }
}

#[test]
fn loose_token_file_is_refused_ahead_of_other_errors() {
    for loosened in [0o640, 0o604, 0o644, 0o666] {
        let scratch = Scratch::new("mode-in");
        let dirs = scratch.dirs();
        tokens::mutate(dirs, |t| t.add(&label("laptop"), b"secret")).unwrap();
        set_mode(&scratch.tokens_file(), loosened);

        let err = tokens::read(dirs).expect_err("loosened token file");
        let ConfigError::InsecurePermissions { path, mode } = err else {
            panic!("mode {loosened:04o}: {err}");
        };
        assert_eq!(path, scratch.tokens_file());
        assert_eq!(mode, loosened);

        let err = tokens::mutate(dirs, |t| t.add(&label("service"), b"secret"))
            .expect_err("mutation of loosened token file");
        assert!(
            matches!(err, ConfigError::InsecurePermissions { .. }),
            "{err}"
        );
    }

    // Exposure is reported ahead of version/parse errors.
    let exposed = Scratch::new("mode-first");
    exposed.place_private(&exposed.tokens_file(), "version = 2\n");
    set_mode(&exposed.tokens_file(), 0o644);
    let err = tokens::read(exposed.dirs()).expect_err("exposed newer version");
    assert!(
        matches!(err, ConfigError::InsecurePermissions { .. }),
        "{err}"
    );
}

#[test]
fn malformed_illegal_label_and_bad_hex_token_files_are_refused() {
    let illegal = Scratch::new("illegal-label");
    illegal.place_private(
        &illegal.tokens_file(),
        "version = 1\n\n[tokens.\"my laptop\"]\nsecret = \"0a\"\ncreated = 1\n",
    );
    assert!(matches!(
        tokens::read(illegal.dirs()).unwrap_err(),
        ConfigError::IllegalLabel { .. }
    ));

    for (body, needle) in [
        (
            "version = 1\n\n[tokens.laptop]\nsecret = \"nothex\"\ncreated = 1\n",
            "hexadecimal",
        ),
        (
            "version = 1\n\n[tokens.laptop]\ncreated = 1\n",
            "`secret` is required",
        ),
        (
            "version = 1\n\n[tokens.laptop]\nsecret = \"0a\"\n",
            "`created` is required",
        ),
        (
            "version = 1\n\n[tokens.laptop]\nsecret = \"0a\"\ncreated = \"now\"\n",
            "`created` is string",
        ),
        (
            "version = 1\n\n[tokens.laptop]\nsecret = \"0a\"\ncreated = -1\n",
            "before the Unix epoch",
        ),
    ] {
        let scratch = Scratch::new("token-malformed");
        scratch.place_private(&scratch.tokens_file(), body);
        let ConfigError::Corrupt { reason, .. } = tokens::read(scratch.dirs()).unwrap_err() else {
            panic!("`{body}` not refused as corrupt");
        };
        assert!(reason.contains(needle), "`{body}` -> `{reason}`");
    }
}

#[test]
#[allow(clippy::disallowed_methods)] // Registry surface compared against token file size cap.
fn token_file_size_cap_is_enforced_inclusively_on_read_and_write() {
    // Exactly 1 MiB reads.
    let at_cap = Scratch::new("tokens-at-cap");
    at_cap.place_private(&at_cap.tokens_file(), &token_file_of_length(TOKEN_FILE_CAP));
    assert_eq!(tokens::read(at_cap.dirs()).unwrap().all().count(), 1);

    // 1 MiB + 1 is refused on read and mutate.
    let over_cap = Scratch::new("tokens-over-cap");
    over_cap.place_private(
        &over_cap.tokens_file(),
        &token_file_of_length(TOKEN_FILE_CAP + 1),
    );
    let err = tokens::read(over_cap.dirs()).unwrap_err();
    let ConfigError::Io { path, message, .. } = &err else {
        panic!("expected Io: {err}");
    };
    assert_eq!(path, &over_cap.tokens_file());
    assert!(message.contains("exceeds 1 MiB"), "{message}");
    let err = tokens::mutate(over_cap.dirs(), |t| t.add(&label("service"), b"secret")).unwrap_err();
    assert!(
        matches!(&err, ConfigError::Io { message, .. } if message.contains("exceeds 1 MiB")),
        "{err}"
    );

    // A mutation whose output would exceed 1 MiB writes nothing.
    let write_cap = Scratch::new("tokens-write-over-cap");
    tokens::mutate(write_cap.dirs(), |t| t.add(&label("laptop"), b"secret")).unwrap();
    let before = write_cap.text_at(&write_cap.tokens_file());
    let big_secret = vec![0x5a; TOKEN_FILE_CAP / 2];
    let err =
        tokens::mutate(write_cap.dirs(), |t| t.add(&label("service"), &big_secret)).unwrap_err();
    assert!(
        matches!(&err, ConfigError::Io { message, .. } if message.contains("exceed 1 MiB")),
        "{err}"
    );
    assert_eq!(write_cap.text_at(&write_cap.tokens_file()), before);
    assert_eq!(tokens::read(write_cap.dirs()).unwrap().labels().count(), 1);

    // Registry is not capped at 1 MiB.
    let reg = Scratch::new("registry-uncapped");
    let mut text = String::from("version = 1\n#");
    text.push_str(&"x".repeat(TOKEN_FILE_CAP));
    text.push('\n');
    reg.place(&reg.registry_file(), &text);
    norn_config::registry::read(reg.dirs()).expect("registry over token cap");
}

#[test]
fn fifo_at_token_file_is_refused_promptly() {
    let scratch = Scratch::new("tokens-fifo");
    scratch.make_config_dir();
    make_fifo(&scratch.tokens_file());
    let dirs = scratch.dirs().clone();

    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let read = tokens::read(&dirs).map(|_| ());
        let mutation =
            tokens::mutate(&dirs, |tokens| tokens.add(&label("laptop"), b"secret")).map(|_| ());
        let _ = sender.send((read, mutation));
    });
    let (read, mutation) = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("a FIFO read answers rather than waiting for a writer");
    for (what, outcome) in [("a read", read), ("a mutation", mutation)] {
        let error = outcome.expect_err("a FIFO is not a token file");
        assert!(
            matches!(&error, ConfigError::Io { message, .. } if message.contains("not a regular file")),
            "{what}: {error}"
        );
    }
}

#[test]
fn debug_and_parse_errors_never_leak_secrets() {
    let debug = Scratch::new("tokens-debug");
    tokens::mutate(debug.dirs(), |t| {
        t.add(&label("laptop"), b"the-secret-bytes")
    })
    .unwrap();
    let printed = format!("{:?}", tokens::read(debug.dirs()).unwrap());
    assert!(printed.contains("laptop"), "{printed}");
    assert!(
        !printed.contains(&norn_wire::hex::encode(b"the-secret-bytes")),
        "{printed}"
    );
    assert!(!printed.contains("secret-bytes"), "{printed}");

    let secret = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";
    let head = "version = 1\n\n[tokens.laptop]\n";
    let digits = "55555555555555555555555555555555";
    for (case, body, needle) in [
        (
            "trailing text",
            format!("{head}secret = \"{secret}\" oops\ncreated = 1\n"),
            "line 4, column",
        ),
        (
            "unterminated string",
            format!("{head}secret = \"{secret}\ncreated = 1\n"),
            "line 4, column",
        ),
        (
            "duplicate key",
            format!("{head}secret = \"{secret}\"\nsecret = \"{secret}\"\ncreated = 1\n"),
            "line 5, column",
        ),
        (
            "overflowing integer",
            format!("{head}secret = {digits}\ncreated = 1\n"),
            "line 4, column",
        ),
        (
            "bare word",
            format!("{head}secret = {secret}\ncreated = 1\n"),
            "line 4, column",
        ),
        (
            "wrong type",
            format!("{head}secret = 12\ncreated = 1\n# {secret}\n"),
            "`secret` is integer",
        ),
    ] {
        let scratch = Scratch::new("tokens-no-echo");
        scratch.place_private(&scratch.tokens_file(), &body);
        let error = tokens::read(scratch.dirs()).expect_err("malformed token file");
        let watched = tokens::WatchedTokens::read(scratch.dirs());
        for text in [
            error.to_string(),
            format!("{error:?}"),
            format!("{watched:?}"),
        ] {
            assert!(!text.contains(secret), "{case}: {text}");
            assert!(!text.contains("5e5e5e"), "{case}: {text}");
            assert!(!text.contains("555555"), "{case}: {text}");
        }
        assert!(error.to_string().contains(needle), "{case}: `{error}`");
    }
}

/// What `doctor` reports of the installation: whether the config directory
/// stands and whether the token file carries a token a dialer could present.
/// Each check only looks: nothing is created, and a refusal is the one a read
/// gives.
#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: planting what the checks report on.
fn installation_checks_report_presence_and_create_nothing() {
    use norn_config::machine::{ConfigDirectory, config_directory};
    use tokens::Presence;

    let scratch = Scratch::new("installation-presence");
    let dirs = scratch.dirs();
    assert_eq!(config_directory(dirs).unwrap(), ConfigDirectory::Absent);
    assert_eq!(tokens::presence(dirs).unwrap(), Presence::Absent);
    assert_eq!(
        scratch.names_in(&scratch.config_base()),
        Vec::<String>::new(),
        "a check creates nothing"
    );

    scratch.make_config_dir();
    assert_eq!(config_directory(dirs).unwrap(), ConfigDirectory::Present);
    assert_eq!(tokens::presence(dirs).unwrap(), Presence::Absent);
    assert_eq!(
        scratch.names_in(dirs.config_dir()),
        Vec::<String>::new(),
        "a check creates no token file"
    );

    scratch.place_private(&scratch.tokens_file(), "version = 1\n");
    assert_eq!(tokens::presence(dirs).unwrap(), Presence::Empty);
    tokens::mutate(dirs, |t| t.add(&label("laptop"), b"secret")).unwrap();
    assert_eq!(tokens::presence(dirs).unwrap(), Presence::Ready);

    // A token file the group can read is refused as a read refuses it.
    set_mode(&scratch.tokens_file(), 0o644);
    assert!(matches!(
        tokens::presence(dirs),
        Err(ConfigError::InsecurePermissions { .. })
    ));

    // Something other than a directory at the config directory's name.
    let file = Scratch::new("installation-not-directory");
    file.place(file.dirs().config_dir(), "not a directory\n");
    assert_eq!(
        config_directory(file.dirs()).unwrap(),
        ConfigDirectory::NotADirectory
    );

    // A link at the name that points at nothing is state that moved, not a
    // first run.
    let dangling = Scratch::new("installation-dangling");
    std::os::unix::fs::symlink(
        dangling.config_base().join("gone"),
        dangling.dirs().config_dir(),
    )
    .unwrap();
    assert!(matches!(
        config_directory(dangling.dirs()),
        Err(ConfigError::DanglingSymlink { .. })
    ));
}

const HAND_EDITED_TOKENS: &str = "# kept by hand\nversion = 1\n\n[tokens.zed]\nsecret = \"0a0b\"\ncreated = 5\nnote = \"mine\"\n\n[tokens.alpha]\nsecret = \"0c0d\"\ncreated = 4\n";

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the bytes and inode of a hand-edited file.
fn a_mutation_with_no_logical_change_leaves_a_hand_edited_file_untouched() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("tokens-hand-edited-noop");
    scratch.make_config_dir();
    scratch.place_private(&scratch.tokens_file(), HAND_EDITED_TOKENS);
    let inode = std::fs::metadata(scratch.tokens_file()).unwrap().ino();

    let held = tokens::mutate(scratch.dirs(), |t| Ok(!t.is_empty())).unwrap();
    assert!(held);
    let refused = tokens::mutate(scratch.dirs(), |t| t.add(&label("zed"), b"x"));
    assert!(matches!(refused, Err(ConfigError::DuplicateLabel { .. })));
    assert!(tokens::mutate(scratch.dirs(), |t| Ok(t.remove(&label("absent")))).is_ok());

    assert_eq!(scratch.text_at(&scratch.tokens_file()), HAND_EDITED_TOKENS);
    assert_eq!(
        std::fs::metadata(scratch.tokens_file()).unwrap().ino(),
        inode
    );
}

#[test]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: the bytes and inode of a hand-edited file.
fn an_accepted_change_to_a_hand_edited_file_still_writes() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new("tokens-hand-edited-change");
    scratch.make_config_dir();
    scratch.place_private(&scratch.tokens_file(), HAND_EDITED_TOKENS);
    let inode = std::fs::metadata(scratch.tokens_file()).unwrap().ino();
    tokens::mutate(scratch.dirs(), |t| t.add(&label("new"), b"s")).unwrap();
    assert_ne!(
        std::fs::metadata(scratch.tokens_file()).unwrap().ino(),
        inode
    );
    assert_eq!(tokens::read(scratch.dirs()).unwrap().labels().count(), 3);
    assert!(scratch.text_at(&scratch.tokens_file()).contains("note"));
}
