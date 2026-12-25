//! The durable open's contract: it creates, keeps, migrates or refuses, and
//! whatever it refuses keeps its bytes.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing a database's files.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use norn_db::rusqlite::Connection;
use norn_db::{
    Absence, DurableDatabase, DurableRefusal, DurableSchema, DurableStanding, DurableStep,
    EnvironmentCause, LastingCause, create_durable, forget_refusal, inspect_durable_at_rest,
    mint_an_identity, open_durable, remember_refusal,
};
use norn_testkit::scratch::Scratch;

const IDENTITY: &str = "00112233445566778899aabbccddeeff";

fn first() -> DurableSchema {
    DurableSchema {
        operations: norn_db::schema_operations!("trial history"),
        version: 1,
        statements: norn_db::meta::statements()
            .into_iter()
            .chain(["CREATE TABLE entries (seq INTEGER PRIMARY KEY, note TEXT)".to_owned()])
            .collect(),
        steps: Vec::new(),
    }
}

/// The format after [`first`], which adds a column.
fn second() -> DurableSchema {
    DurableSchema {
        operations: norn_db::schema_operations!("trial history"),
        version: 2,
        statements: norn_db::meta::statements()
            .into_iter()
            .chain([
                "CREATE TABLE entries (seq INTEGER PRIMARY KEY, note TEXT, kind TEXT)".to_owned(),
            ])
            .collect(),
        steps: vec![DurableStep {
            from: 1,
            statements: vec!["ALTER TABLE entries ADD COLUMN kind TEXT".to_owned()],
        }],
    }
}

fn database(scratch: &Scratch) -> PathBuf {
    scratch.join("audit").join(IDENTITY).join("trial.sqlite3")
}

fn create(path: &Path) -> DurableDatabase {
    create_durable(path, &first(), IDENTITY, |_| Ok::<(), DurableRefusal>(()))
        .expect("a new database")
}

fn insert(database: &mut DurableDatabase, note: &str) -> Result<(), DurableRefusal> {
    database.write("saving a note", |transaction| {
        transaction
            .execute("INSERT INTO entries (note) VALUES (?1)", [note])
            .map(|_| ())
            .map_err(|error| DurableRefusal::of("saving a note", &error))
    })
}

fn notes(database: &DurableDatabase) -> Vec<String> {
    let mut statement = database
        .connection()
        .prepare("SELECT note FROM entries ORDER BY seq")
        .unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The bytes that hold a database's content: the main file and its log.
fn content(path: &Path) -> [Option<Vec<u8>>; 2] {
    ["", "-wal"].map(|suffix| std::fs::read(beside(path, suffix)).ok())
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Change a stored database behind the durable open's back.
fn tamper(path: &Path, sql: &str) {
    let connection = Connection::open(path).unwrap();
    connection.execute_batch(sql).unwrap();
}

/// Copy the main file and the log alone, as a power cut leaves them: what
/// the connections held in shared memory is gone.
fn copy_as_a_power_cut_leaves(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    chmod(to.parent().unwrap(), 0o700);
    for suffix in ["", "-wal"] {
        std::fs::copy(beside(from, suffix), beside(to, suffix)).unwrap();
    }
}

/// Hold `path` to being refused as `expected` by an open and by an
/// inspection, with its content as it stood.
fn refused(path: &Path, schema: &DurableSchema, expected: impl Fn(&DurableRefusal) -> bool) {
    let before = content(path);
    let inspected = inspect_durable_at_rest(path, schema, IDENTITY).unwrap_err();
    assert!(expected(&inspected), "inspected: {inspected:?}");
    let opened = open_durable(path, schema, IDENTITY).unwrap_err();
    assert!(expected(&opened), "opened: {opened:?}");
    assert!(content(path) == before, "a refusal changed the database");
}

fn damaged(refusal: &DurableRefusal) -> bool {
    matches!(refusal, DurableRefusal::Damaged { .. })
}

fn caused_by(cause: EnvironmentCause) -> impl Fn(&DurableRefusal) -> bool {
    move |refusal| matches!(refusal, DurableRefusal::Environment { cause: found, .. } if *found == cause)
}

/// **A new database is private and flushes every commit**, on the connection
/// that creates it and on the one that opens it again.
#[test]
fn a_new_database_is_private_and_every_connection_waits_for_the_disk() {
    let scratch = Scratch::new("norn-db-durable-create");
    let path = database(&scratch);
    let mut created = create(&path);
    insert(&mut created, "first").unwrap();
    let settings = |database: &DurableDatabase| {
        [
            "synchronous",
            "secure_delete",
            "foreign_keys",
            "fullfsync",
            "checkpoint_fullfsync",
        ]
        .map(|name| {
            database
                .connection()
                .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                .unwrap()
        })
    };
    // 2 is FULL.
    assert_eq!(settings(&created), [2, 1, 1, 1, 1]);
    assert_eq!(created.identity(), IDENTITY);
    assert_eq!(mode(&scratch.join("audit")), 0o700);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    for suffix in ["", "-wal", "-shm"] {
        assert_eq!(mode(&beside(&path, suffix)), 0o600, "{suffix}");
    }
    drop(created);

    let reopened = open_durable(&path, &first(), IDENTITY).unwrap();
    assert_eq!(settings(&reopened), [2, 1, 1, 1, 1]);
    assert_eq!(notes(&reopened), ["first"]);
}

/// Creating never takes a name something already stands at.
#[test]
fn a_create_leaves_what_stands_at_the_name() {
    let scratch = Scratch::new("norn-db-durable-taken");
    let path = database(&scratch);
    insert(&mut create(&path), "kept").unwrap();
    let again = create_durable(&path, &first(), IDENTITY, |_| Ok::<(), DurableRefusal>(()));
    assert!(caused_by(EnvironmentCause::Io)(&again.unwrap_err()));
    assert_eq!(
        notes(&open_durable(&path, &first(), IDENTITY).unwrap()),
        ["kept"]
    );
}

/// A create that fails leaves nothing behind but what stood before it.
#[test]
fn a_failed_create_takes_back_what_it_made() {
    let scratch = Scratch::new("norn-db-durable-failed-create");
    std::fs::create_dir(scratch.join("audit")).unwrap();
    let refusal = DurableRefusal::Damaged {
        detail: "arranged".to_owned(),
    };
    let failed = create_durable(&database(&scratch), &first(), IDENTITY, |_| {
        Err(refusal.clone())
    });
    assert_eq!(failed.unwrap_err(), refusal);
    let left: Vec<_> = std::fs::read_dir(scratch.join("audit")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

/// **What committed survives a power cut, and what did not is gone.** The
/// copy holds the files as they stand mid-transaction, with the writer's
/// shared memory lost.
#[test]
fn a_power_cut_keeps_what_committed_and_nothing_else() {
    let scratch = Scratch::new("norn-db-durable-power-cut");
    let path = database(&scratch);
    let cut = scratch.join("cut").join("trial.sqlite3");
    let mut writer = create(&path);
    insert(&mut writer, "committed").unwrap();
    let _: Result<(), DurableRefusal> = writer.write("saving a note", |transaction| {
        transaction
            .execute("INSERT INTO entries (note) VALUES ('uncommitted')", [])
            .unwrap();
        transaction.cache_flush().unwrap();
        copy_as_a_power_cut_leaves(&path, &cut);
        Ok(())
    });
    assert_eq!(
        notes(&open_durable(&cut, &first(), IDENTITY).unwrap()),
        ["committed"]
    );
}

/// A refused write rolls back whole and counts no commit.
#[test]
fn a_refused_write_saves_nothing() {
    let scratch = Scratch::new("norn-db-durable-rollback");
    let mut database = create(&database(&scratch));
    let refusal = DurableRefusal::Absent(Absence::Missing);
    let refused: Result<(), _> = database.write("saving a note", |transaction| {
        transaction
            .execute("INSERT INTO entries (note) VALUES ('lost')", [])
            .unwrap();
        Err(refusal.clone())
    });
    assert_eq!(refused.unwrap_err(), refusal);
    assert!(notes(&database).is_empty());
    assert_eq!(database.commits(), 0);
    insert(&mut database, "kept").unwrap();
    assert_eq!(database.commits(), 1);
}

/// **Nothing is created where nothing stands**: an absent database is told
/// apart from a damaged one, and neither an open nor an inspection makes it.
#[test]
fn an_absent_database_is_refused_and_not_created() {
    let scratch = Scratch::new("norn-db-durable-absent");
    let path = database(&scratch);
    for _ in 0..2 {
        assert_eq!(
            open_durable(&path, &first(), IDENTITY).unwrap_err(),
            DurableRefusal::Absent(Absence::Unanchored)
        );
        assert_eq!(
            inspect_durable_at_rest(&path, &first(), IDENTITY).unwrap_err(),
            DurableRefusal::Absent(Absence::Unanchored)
        );
        assert!(!path.exists());
        // The second pass finds the directory and no file in it.
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    }
}

/// **Every kind of damage is refused with the bytes as they stood**, where a
/// derived database would be rebuilt.
#[test]
fn damage_is_refused_and_never_repaired() {
    type Arrange = fn(&Path);
    let arrangements: [(&str, Arrange); 5] = [
        ("not a database", |path| {
            std::fs::write(path, "x".repeat(8192)).unwrap();
        }),
        ("an empty file", |path| std::fs::write(path, "").unwrap()),
        ("a dropped table", |path| tamper(path, "DROP TABLE entries")),
        ("no meta table", |path| tamper(path, "DROP TABLE meta")),
        ("no version", |path| {
            tamper(path, "DELETE FROM meta WHERE key = 'store_schema_version'");
        }),
    ];
    for (name, arrange) in arrangements {
        let scratch = Scratch::new("norn-db-durable-damage");
        let path = database(&scratch);
        insert(&mut create(&path), "evidence").unwrap();
        arrange(&path);
        refused(&path, &first(), |refusal| {
            assert!(damaged(refusal), "{name}: {refusal:?}");
            true
        });
    }
}

/// A log beside an emptied main file is the only copy of what it holds, and
/// SQLite would delete it.
#[test]
fn an_emptied_database_keeps_the_log_beside_it() {
    let scratch = Scratch::new("norn-db-durable-emptied");
    let path = database(&scratch);
    let cut = scratch.join("cut").join("trial.sqlite3");
    let mut writer = create(&path);
    insert(&mut writer, "evidence").unwrap();
    copy_as_a_power_cut_leaves(&path, &cut);
    std::fs::write(&cut, "").unwrap();
    let before = content(&cut);
    assert!(damaged(
        &open_durable(&cut, &first(), IDENTITY).unwrap_err()
    ));
    assert!(content(&cut) == before, "the stored bytes changed");
}

/// **A newer format is refused as newer, not as damage**, with its log left
/// where the build that wrote it needs it, whatever else that format changed.
#[test]
fn a_newer_format_is_refused_with_its_log_in_place() {
    let scratch = Scratch::new("norn-db-durable-newer");
    let path = database(&scratch);
    let cut = scratch.join("cut").join("trial.sqlite3");
    let mut writer = create(&path);
    writer
        .write("arranging", |transaction| {
            transaction
                .execute_batch(
                    "UPDATE meta SET value = 9 WHERE key = 'store_schema_version';
                     DELETE FROM meta WHERE key = 'store_epoch';
                     DROP TABLE entries;",
                )
                .unwrap();
            Ok::<(), DurableRefusal>(())
        })
        .unwrap();
    copy_as_a_power_cut_leaves(&path, &cut);
    let before = content(&cut);
    assert!(before[1].as_ref().is_some_and(|log| !log.is_empty()));
    let newer = DurableRefusal::Newer {
        found: 9,
        supported: 1,
    };
    assert_eq!(open_durable(&cut, &first(), IDENTITY).unwrap_err(), newer);
    assert!(content(&cut) == before, "the stored bytes changed");
    drop(writer);
    refused(&path, &first(), |refusal| *refusal == newer);
}

/// A sound database under another identity is told apart from a damaged one.
#[test]
fn another_identity_is_refused() {
    let scratch = Scratch::new("norn-db-durable-identity");
    let path = database(&scratch);
    drop(create(&path));
    tamper(
        &path,
        "UPDATE meta SET value = 'another' WHERE key = 'store_epoch'",
    );
    refused(&path, &first(), |refusal| {
        *refusal
            == DurableRefusal::WrongIdentity {
                found: Some("another".to_owned()),
            }
    });
}

/// **An older format is migrated once, with every row kept.** The inspection
/// names it and changes nothing.
#[test]
fn an_older_format_is_migrated_by_an_open_and_named_by_an_inspection() {
    let scratch = Scratch::new("norn-db-durable-older");
    let path = database(&scratch);
    insert(&mut create(&path), "kept").unwrap();
    let before = content(&path);
    assert_eq!(
        inspect_durable_at_rest(&path, &second(), IDENTITY).unwrap(),
        DurableStanding::Older { found: 1 }
    );
    assert!(content(&path) == before, "the stored bytes changed");

    for _ in 0..2 {
        let migrated = open_durable(&path, &second(), IDENTITY).unwrap();
        assert_eq!(notes(&migrated), ["kept"]);
        assert!(
            migrated
                .connection()
                .prepare("SELECT kind FROM entries")
                .is_ok()
        );
    }
    assert_eq!(
        inspect_durable_at_rest(&path, &second(), IDENTITY).unwrap(),
        DurableStanding::Current
    );
    // The build that wrote the first format now meets a newer one.
    refused(&path, &first(), |refusal| {
        matches!(refusal, DurableRefusal::Newer { found: 2, .. })
    });
}

/// A migration that fails leaves the older format whole.
#[test]
fn a_failed_migration_leaves_the_older_format() {
    let scratch = Scratch::new("norn-db-durable-failed-migration");
    let path = database(&scratch);
    insert(&mut create(&path), "kept").unwrap();
    let mut broken = second();
    broken.steps[0].statements.push("NOT SQL".to_owned());
    assert!(open_durable(&path, &broken, IDENTITY).is_err());
    assert_eq!(
        notes(&open_durable(&path, &first(), IDENTITY).unwrap()),
        ["kept"]
    );
}

/// An older version no step starts from was written by no build.
#[test]
fn a_version_no_step_reaches_is_damage() {
    let scratch = Scratch::new("norn-db-durable-unknown-version");
    let path = database(&scratch);
    drop(create(&path));
    let mut schema = second();
    schema.steps.clear();
    refused(&path, &schema, damaged);
}

/// **A database others can open is refused and its modes are left alone**,
/// whether it is the directory or any file in it, and so is one its owner
/// cannot open.
#[test]
fn a_database_open_to_others_is_refused_and_not_repaired() {
    let scratch = Scratch::new("norn-db-durable-modes");
    let path = database(&scratch);
    let mut holder = create(&path);
    insert(&mut holder, "kept").unwrap();
    let directory = path.parent().unwrap().to_path_buf();
    for (loosened, wrong, right) in [
        (directory.clone(), 0o750, 0o700),
        (directory, 0o701, 0o700),
        (path.clone(), 0o644, 0o600),
        (path.clone(), 0o400, 0o600),
        (beside(&path, "-wal"), 0o640, 0o600),
    ] {
        chmod(&loosened, wrong);
        let not_permitted = caused_by(EnvironmentCause::NotPermitted);
        assert!(not_permitted(&holder.stands().unwrap_err()));
        assert!(not_permitted(
            &open_durable(&path, &first(), IDENTITY).unwrap_err()
        ));
        let inspected = inspect_durable_at_rest(&path, &first(), IDENTITY).unwrap_err();
        assert!(not_permitted(&inspected));
        assert!(inspected.to_string().contains("0700"), "{inspected}");
        assert_eq!(mode(&loosened), wrong, "a refusal repaired a mode");
        chmod(&loosened, right);
        assert_eq!(holder.stands(), Ok(true));
    }
}

/// Another writer's lock is a passing cause, not damage.
#[test]
fn a_held_database_is_busy() {
    let scratch = Scratch::new("norn-db-durable-busy");
    let path = database(&scratch);
    let mut waiting = create(&path);
    waiting
        .connection()
        .busy_timeout(std::time::Duration::ZERO)
        .unwrap();
    let mut holding = open_durable(&path, &first(), IDENTITY).unwrap();
    holding
        .write("holding", |_| {
            assert!(caused_by(EnvironmentCause::Busy)(
                &insert(&mut waiting, "refused").unwrap_err()
            ));
            Ok::<(), DurableRefusal>(())
        })
        .unwrap();
    insert(&mut waiting, "saved").unwrap();
    assert_eq!(notes(&waiting), ["saved"]);
}

/// A full disk refuses the write as one, and the write is saved once there
/// is room, with nothing reopened.
#[test]
fn a_full_disk_refuses_a_write_and_the_next_one_is_saved() {
    let scratch = Scratch::new("norn-db-durable-full");
    let mut database = create(&database(&scratch));
    let cap = |database: &DurableDatabase, pages: i64| {
        database
            .connection()
            .query_row(&format!("PRAGMA max_page_count = {pages}"), [], |_| Ok(()))
            .unwrap();
    };
    cap(&database, 1);
    let large = "x".repeat(64 * 1024);
    assert!(caused_by(EnvironmentCause::NoSpace)(
        &insert(&mut database, &large).unwrap_err()
    ));
    cap(&database, 1_000_000);
    insert(&mut database, "saved").unwrap();
    assert_eq!(notes(&database), ["saved"]);
}

/// **A handle knows when its file has gone or been replaced**, and dropping
/// it leaves the file that took the name, and that file's log, alone.
#[test]
fn a_handle_notices_a_replaced_file_and_leaves_it_alone() {
    let scratch = Scratch::new("norn-db-durable-replaced");
    let path = database(&scratch);
    let backup = scratch.join("backup").join("trial.sqlite3");
    let mut stale = create(&path);
    insert(&mut stale, "backed up").unwrap();
    copy_as_a_power_cut_leaves(&path, &backup);
    insert(&mut stale, "after the backup").unwrap();
    assert_eq!(stale.stands(), Ok(true));

    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    assert_eq!(
        stale.stands(),
        Err(DurableRefusal::Absent(Absence::Missing))
    );

    copy_as_a_power_cut_leaves(&backup, &path);
    let restored = content(&path);
    assert_eq!(stale.stands(), Ok(false));
    drop(stale);
    assert!(content(&path) == restored, "the stored bytes changed");
    assert_eq!(
        notes(&open_durable(&path, &first(), IDENTITY).unwrap()),
        ["backed up"]
    );
}

/// **A commit outlives the removal of the log it is in.** The handle notices
/// at its next use, and closing it folds the log it still holds open into the
/// database, so nothing it answered for is missing, even from a process that
/// ends without closing.
#[test]
fn a_handle_notices_a_removed_or_replaced_log_and_saves_what_it_held() {
    for replaced in [false, true] {
        let scratch = Scratch::new("norn-db-durable-log-gone");
        let path = database(&scratch);
        let cut = scratch.join("cut").join("trial.sqlite3");
        drop(create(&path));
        let mut held = open_durable(&path, &first(), IDENTITY).unwrap();
        insert(&mut held, "before").unwrap();
        let log = beside(&path, "-wal");
        std::fs::remove_file(&log).unwrap();
        if replaced {
            std::fs::write(&log, "").unwrap();
            chmod(&log, 0o600);
        }
        assert_eq!(held.stands(), Ok(false), "replaced: {replaced}");
        drop(held);
        let mut next = open_durable(&path, &first(), IDENTITY).unwrap();
        assert_eq!(next.stands(), Ok(true));
        insert(&mut next, "after").unwrap();
        copy_as_a_power_cut_leaves(&path, &cut);
        assert_eq!(
            notes(&open_durable(&cut, &first(), IDENTITY).unwrap()),
            ["before", "after"],
            "replaced: {replaced}"
        );
    }
}

/// The log's ordinary changes are not a loss: another connection that folds
/// it in and closes, an open after our own last close removed it, and an open
/// that rebuilds the shared-memory file.
#[test]
fn a_handle_stands_through_the_ordinary_life_of_its_log() {
    let scratch = Scratch::new("norn-db-durable-log-kept");
    let path = database(&scratch);
    let cut = scratch.join("cut").join("trial.sqlite3");
    let mut held = create(&path);
    assert_eq!(held.stands(), Ok(true));
    let mut other = open_durable(&path, &first(), IDENTITY).unwrap();
    insert(&mut other, "folded in").unwrap();
    other
        .connection()
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    assert_eq!(held.stands(), Ok(true));
    drop(other);
    assert_eq!(held.stands(), Ok(true));
    insert(&mut held, "kept").unwrap();
    copy_as_a_power_cut_leaves(&path, &cut);
    drop(held);
    assert!(!beside(&path, "-wal").exists());
    for path in [&path, &cut] {
        let reopened = open_durable(path, &first(), IDENTITY).unwrap();
        assert_eq!(reopened.stands(), Ok(true));
        assert_eq!(notes(&reopened), ["folded in", "kept"]);
    }
}

/// **A header field no SQLite writes is damage**, where SQLite itself calls
/// it an error of no kind, or reads the database and refuses only to write.
#[test]
fn a_header_out_of_range_is_damage() {
    for (at, value) in [(18, 0), (18, 3), (19, 3), (44, 1), (47, 5)] {
        let scratch = Scratch::new("norn-db-durable-header");
        let path = database(&scratch);
        insert(&mut create(&path), "evidence").unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[at] = value;
        std::fs::write(&path, bytes).unwrap();
        refused(&path, &first(), |refusal| {
            assert!(damaged(refusal), "byte {at}: {refusal:?}");
            true
        });
    }
}

/// A new database's main file states no schema format until its log is first
/// folded in, and that is no damage.
#[test]
fn a_new_database_opens_before_its_log_is_first_folded_in() {
    let scratch = Scratch::new("norn-db-durable-unfolded");
    let path = database(&scratch);
    let cut = scratch.join("cut").join("trial.sqlite3");
    let mut created = create(&path);
    insert(&mut created, "kept").unwrap();
    copy_as_a_power_cut_leaves(&path, &cut);
    assert_eq!(std::fs::read(&cut).unwrap()[44..48], [0; 4]);
    assert_eq!(
        inspect_durable_at_rest(&path, &first(), IDENTITY),
        Ok(DurableStanding::Current)
    );
    assert_eq!(
        notes(&open_durable(&cut, &first(), IDENTITY).unwrap()),
        ["kept"]
    );
}

/// **An inspection keeps the locks this process holds on the database.** The
/// system drops them all when any descriptor of the file closes, and another
/// process could then delete the log under the writer.
#[cfg(target_os = "linux")]
#[test]
fn an_inspection_keeps_the_locks_of_a_writer_in_its_process() {
    use std::os::unix::fs::MetadataExt;

    let scratch = Scratch::new("norn-db-durable-locks");
    let path = database(&scratch);
    let mut writer = create(&path);
    insert(&mut writer, "first").unwrap();
    let file = format!(":{}", std::fs::metadata(&path).unwrap().ino());
    let held = || -> Vec<String> {
        std::fs::read_to_string("/proc/locks")
            .unwrap()
            .lines()
            .filter(|line| line.split_whitespace().any(|word| word.ends_with(&file)))
            .map(|line| line.split_once(' ').unwrap().1.to_owned())
            .collect()
    };
    let before = held();
    assert!(!before.is_empty(), "the writer holds no lock");
    inspect_durable_at_rest(&path, &first(), IDENTITY).unwrap();
    assert_eq!(held(), before);
}

/// An abandoned database keeps the log an ordinary close folds in.
#[test]
fn an_abandoned_handle_leaves_the_files_as_they_stand() {
    let scratch = Scratch::new("norn-db-durable-abandon");
    let path = database(&scratch);
    let mut writer = create(&path);
    insert(&mut writer, "kept").unwrap();
    let before = content(&path);
    assert!(before[1].as_ref().is_some_and(|log| !log.is_empty()));
    writer.abandon();
    assert!(content(&path) == before, "the close changed a file");
    assert_eq!(
        notes(&open_durable(&path, &first(), IDENTITY).unwrap()),
        ["kept"]
    );
}

/// The database's own directory, with `suffix` added to its name.
fn beside_directory(path: &Path, suffix: &str) -> PathBuf {
    beside(path.parent().unwrap(), suffix)
}

/// **A remembered refusal outlives the files it was met on.** Replacing the
/// whole directory with a good copy changes nothing until it is forgotten,
/// and the first cause found is the one kept.
#[test]
fn a_remembered_refusal_outlives_a_restored_directory() {
    let remembered: [(LastingCause, &str, DurableRefusal); 2] = [
        (
            LastingCause::Damaged,
            ".damaged",
            DurableRefusal::Damaged {
                detail: "it was found damaged earlier, and no recovery has found it whole since"
                    .to_owned(),
            },
        ),
        (
            LastingCause::Lost,
            ".lost",
            DurableRefusal::Absent(Absence::Remembered),
        ),
    ];
    for (cause, suffix, expected) in remembered {
        let scratch = Scratch::new("norn-db-durable-remembered");
        let path = database(&scratch);
        let backup = scratch.join("backup").join("trial.sqlite3");
        insert(&mut create(&path), "kept").unwrap();
        std::fs::create_dir(backup.parent().unwrap()).unwrap();
        std::fs::copy(&path, &backup).unwrap();

        remember_refusal(&path, cause, "what was met").unwrap();
        let other = match cause {
            LastingCause::Damaged => LastingCause::Lost,
            LastingCause::Lost => LastingCause::Damaged,
        };
        remember_refusal(&path, other, "a second finding").unwrap();
        let mark = beside_directory(&path, suffix);
        assert_eq!(mode(&mark), 0o600);
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "what was met");
        refused(&path, &first(), |refusal| *refusal == expected);

        let directory = path.parent().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        assert_eq!(
            open_durable(&path, &first(), IDENTITY).unwrap_err(),
            expected
        );
        std::fs::create_dir(directory).unwrap();
        chmod(directory, 0o700);
        std::fs::copy(&backup, &path).unwrap();
        refused(&path, &first(), |refusal| *refusal == expected);

        forget_refusal(&path).unwrap();
        forget_refusal(&path).unwrap();
        assert_eq!(
            notes(&open_durable(&path, &first(), IDENTITY).unwrap()),
            ["kept"]
        );
    }
}

/// **A database gone from beside its anchor is missing; one gone together
/// with its anchor is out of reach**, wherever above it the files went.
#[test]
fn an_anchor_tells_a_missing_database_from_an_unreachable_one() {
    let scratch = Scratch::new("norn-db-durable-anchor");
    let path = database(&scratch);
    drop(create(&path));
    let anchor = beside_directory(&path, ".anchor");
    assert_eq!(mode(&anchor), 0o600);
    let absent = |expected: Absence| {
        let expected = DurableRefusal::Absent(expected);
        assert_eq!(
            open_durable(&path, &first(), IDENTITY).unwrap_err(),
            expected
        );
        assert_eq!(
            inspect_durable_at_rest(&path, &first(), IDENTITY).unwrap_err(),
            expected
        );
    };
    let store = scratch.join("audit");
    let aside = scratch.join("aside");
    // The volume holding the store is not mounted: its mount point is empty,
    // or is not there.
    std::fs::rename(&store, &aside).unwrap();
    absent(Absence::Unanchored);
    std::fs::create_dir(&store).unwrap();
    absent(Absence::Unanchored);
    std::fs::remove_dir(&store).unwrap();
    std::fs::rename(&aside, &store).unwrap();
    open_durable(&path, &first(), IDENTITY).unwrap();

    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    absent(Absence::Missing);
}

/// A database put somewhere without its anchor gets one when it is opened,
/// and not when it is inspected.
#[test]
fn an_open_restores_a_missing_anchor() {
    let scratch = Scratch::new("norn-db-durable-anchor-restored");
    let path = database(&scratch);
    drop(create(&path));
    let anchor = beside_directory(&path, ".anchor");
    std::fs::remove_file(&anchor).unwrap();
    inspect_durable_at_rest(&path, &first(), IDENTITY).unwrap();
    assert!(!anchor.exists(), "an inspection wrote");
    open_durable(&path, &first(), IDENTITY).unwrap();
    assert!(anchor.exists());
}

/// **Deleted text leaves the database file** once the log is folded in.
#[test]
fn deleted_text_is_overwritten() {
    let scratch = Scratch::new("norn-db-durable-overwrite");
    let path = database(&scratch);
    let secret = "a sentence nobody else writes";
    insert(&mut create(&path), secret).unwrap();
    let holds = || {
        content(&path).into_iter().flatten().any(|bytes| {
            bytes
                .windows(secret.len())
                .any(|found| found == secret.as_bytes())
        })
    };
    assert!(holds());
    let mut database = open_durable(&path, &first(), IDENTITY).unwrap();
    database
        .write("deleting", |transaction| {
            transaction.execute("DELETE FROM entries", []).unwrap();
            Ok::<(), DurableRefusal>(())
        })
        .unwrap();
    drop(database);
    assert!(!holds());
}

/// An inspection of a database a host holds open answers beside it.
#[test]
fn an_inspection_reads_beside_an_open_writer() {
    let scratch = Scratch::new("norn-db-durable-beside");
    let path = database(&scratch);
    let mut writer = create(&path);
    insert(&mut writer, "first").unwrap();
    let before = content(&path);
    assert_eq!(
        inspect_durable_at_rest(&path, &first(), IDENTITY).unwrap(),
        DurableStanding::Current
    );
    assert!(content(&path) == before, "the stored bytes changed");
    insert(&mut writer, "second").unwrap();
}

/// Minted identities are 32 lowercase hex digits and differ.
#[test]
fn a_minted_identity_is_random_hex() {
    let [one, other] = [(); 2].map(|()| mint_an_identity().unwrap());
    assert_ne!(one, other);
    for minted in [one, other] {
        assert_eq!(minted.len(), 32);
        assert!(
            minted
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }
}
