//! The durable open's contract: it creates, keeps, migrates or refuses, and
//! whatever it refuses keeps its bytes.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: arranging and observing a database's files.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use norn_db::rusqlite::Connection;
use norn_db::{
    Absence, DurableCheck, DurableDatabase, DurableRefusal, DurableSchema, DurableStanding,
    DurableStep, EnvironmentCause, Formats, LastingCause, check_durable, create_durable,
    files_left, finish_purge, forget_refusal, inspect_durable_at_rest, inspect_durable_unused,
    inspect_past_the_refusal, is_purged, log_is_missing, log_lacks_entries, mark_purged,
    mint_an_identity, open_durable, open_past_the_refusal, purges_left, read_durable_at_rest,
    read_durable_unused, remember_refusal, remembered_refusal, stamp_of_the_files,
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
    let listed = || -> Vec<String> {
        std::fs::read_to_string("/proc/locks")
            .unwrap()
            .lines()
            .filter(|line| line.split_whitespace().any(|word| word.ends_with(&file)))
            .map(|line| line.split_once(' ').unwrap().1.to_owned())
            .collect()
    };
    // The system lists the locks of every process a part at a time, so one
    // that changes meanwhile can show another twice or not at all.
    let held = || loop {
        let [once, again] = [(); 2].map(|()| listed());
        if once == again {
            break once;
        }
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

/// Every file in the database's directory and beside it, by name.
fn everything(path: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let directory = path.parent().unwrap();
    [directory, directory.parent().unwrap()]
        .into_iter()
        .flat_map(|directory| std::fs::read_dir(directory).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| (path.clone(), std::fs::read(path).unwrap()))
        .collect()
}

/// Check the database at `path`, whose files must stand as they stood.
fn checked(path: &Path) -> Result<DurableCheck, DurableRefusal> {
    let before = everything(path);
    let found = check_durable(path, &first(), IDENTITY, false, |connection, _| {
        connection
            .query_row("SELECT count(*) FROM entries", [], |_| Ok(()))
            .map_err(|error| DurableRefusal::of("reading the entries", &error))
    });
    assert!(everything(path) == before, "a check changed a file");
    found
}

fn a_database_of(notes: usize, path: &Path) -> DurableDatabase {
    let mut database = create(path);
    for _ in 0..notes {
        insert(&mut database, &"n".repeat(200)).unwrap();
    }
    database
}

/// **A check reads the database as each kind of stop leaves it, and changes
/// no file**: closed, beside an open writer, after a power cut, after a kill,
/// and with its log taken away.
#[test]
fn a_check_changes_no_file_however_the_database_was_left() {
    let scratch = Scratch::new("norn-db-durable-check");
    let path = database(&scratch);
    let whole = |log_missing| {
        Ok(DurableCheck {
            standing: DurableStanding::Current,
            log_missing,
        })
    };
    let mut writer = a_database_of(20, &path);
    insert(&mut writer, "last").unwrap();
    // A reader in the writer's process marks its place in the shared memory.
    let before = content(&path);
    let beside_its_writer = check_durable(&path, &first(), IDENTITY, true, |_, _| Ok(()));
    assert_eq!(beside_its_writer, whole(false));
    assert!(content(&path) == before, "a check changed the database");

    let cut = scratch.join("cut").join("trial.sqlite3");
    copy_as_a_power_cut_leaves(&path, &cut);
    assert_eq!(checked(&cut), whole(false), "a log without its index");
    std::fs::copy(beside(&path, "-shm"), beside(&cut, "-shm")).unwrap();
    assert_eq!(checked(&cut), whole(false), "a killed writer's files");
    assert_eq!(
        notes(&open_durable(&cut, &first(), IDENTITY).unwrap()).len(),
        21
    );
    drop(writer);
    assert_eq!(checked(&path), whole(false), "closed");

    std::fs::write(beside(&path, "-shm"), "x").unwrap();
    chmod(&beside(&path, "-shm"), 0o600);
    assert!(log_is_missing(&path).unwrap());
    assert_eq!(checked(&path), whole(true), "its log taken away");
    // An open makes the log anew and keeps the sign, until it is forgotten.
    drop(open_durable(&path, &first(), IDENTITY).unwrap());
    assert!(!beside(&path, "-shm").exists());
    assert_eq!(checked(&path), whole(true), "opened since");
    assert_eq!(remembered_refusal(&path), Ok(None));
    forget_refusal(&path).unwrap();
    assert_eq!(checked(&path), whole(false), "forgotten");
}

/// **A check finds what an open does not read**, and refuses in the terms an
/// open would, with every byte as it stood.
#[test]
fn a_check_finds_damage_an_open_does_not_see() {
    let scratch = Scratch::new("norn-db-durable-check-deep");
    let path = database(&scratch);
    drop(a_database_of(200, &path));
    let good = std::fs::read(&path).unwrap();
    let mut torn = good.clone();
    let from = torn.len() - 2 * 4096;
    torn[from..from + 4096].fill(0xa5);
    std::fs::write(&path, &torn).unwrap();
    assert!(inspect_durable_at_rest(&path, &first(), IDENTITY).is_ok());
    assert!(damaged(&checked(&path).unwrap_err()));
    // In a log no shared-memory file indexes, too.
    std::fs::write(&path, &good).unwrap();
    let mut writer = open_durable(&path, &first(), IDENTITY).unwrap();
    insert(&mut writer, "logged").unwrap();
    let cut = scratch.join("cut").join("trial.sqlite3");
    copy_as_a_power_cut_leaves(&path, &cut);
    std::fs::write(&cut, &torn).unwrap();
    assert!(damaged(&checked(&cut).unwrap_err()));

    drop(writer);
    std::fs::write(beside(&path, "-journal"), "x").unwrap();
    chmod(&beside(&path, "-journal"), 0o600);
    assert!(damaged(&checked(&path).unwrap_err()));
    std::fs::remove_file(beside(&path, "-journal")).unwrap();
    let refusal = DurableRefusal::Damaged {
        detail: "arranged".to_owned(),
    };
    let by_rule = check_durable(
        &path,
        &first(),
        IDENTITY,
        false,
        |_, _| Err(refusal.clone()),
    );
    assert_eq!(by_rule, Err(refusal));
    tamper(
        &path,
        "UPDATE meta SET value = 9 WHERE key = 'store_schema_version'",
    );
    assert!(matches!(
        checked(&path),
        Err(DurableRefusal::Newer { found: 9, .. })
    ));
}

/// A check that needs a database to itself says who holds it, and one whose
/// writer lives elsewhere is not disturbed.
#[test]
fn a_check_of_a_held_log_is_busy() {
    let scratch = Scratch::new("norn-db-durable-check-held");
    let path = database(&scratch);
    let mut writer = create(&path);
    insert(&mut writer, "kept").unwrap();
    std::fs::remove_file(beside(&path, "-shm")).unwrap();
    assert!(caused_by(EnvironmentCause::Busy)(
        &checked(&path).unwrap_err()
    ));
    insert(&mut writer, "still written").unwrap();
}

/// **The open for a recovery passes a remembered refusal and leaves it
/// standing**, and refuses everything else an open refuses.
#[test]
fn a_recovery_opens_past_the_refusal_and_leaves_it() {
    let scratch = Scratch::new("norn-db-durable-past-refusal");
    let path = database(&scratch);
    insert(&mut create(&path), "kept").unwrap();
    remember_refusal(&path, LastingCause::Damaged, "met").unwrap();
    assert!(checked(&path).is_ok());
    assert!(inspect_past_the_refusal(&path, &first(), IDENTITY).is_ok());
    let opened = open_past_the_refusal(&path, &first(), IDENTITY).unwrap();
    assert_eq!(notes(&opened), ["kept"]);
    drop(opened);
    assert_eq!(remembered_refusal(&path), Ok(Some(LastingCause::Damaged)));
    assert!(open_durable(&path, &first(), IDENTITY).is_err());
    std::fs::write(&path, "x".repeat(8192)).unwrap();
    assert!(damaged(
        &open_past_the_refusal(&path, &first(), IDENTITY).unwrap_err()
    ));
}

/// Every note, read at rest.
fn read_notes(path: &Path) -> Result<i64, DurableRefusal> {
    read_durable_at_rest(path, &first(), IDENTITY, Formats::Current, |connection| {
        connection
            .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
            .map_err(|error| DurableRefusal::of("counting", &error))
    })
}

const PURGED: DurableRefusal = DurableRefusal::Absent(Absence::Purged);

/// **From the mark on, nothing opens or reads the database**, whatever is
/// left of it, and nothing remembers that as a loss.
#[test]
fn a_purged_database_is_refused_from_its_mark_on() {
    let scratch = Scratch::new("norn-db-durable-purge");
    let path = database(&scratch);
    let mut held = create(&path);
    insert(&mut held, "kept").unwrap();
    assert_eq!(read_notes(&path).unwrap(), 1);
    remember_refusal(&path, LastingCause::Damaged, "met").unwrap();
    let before = content(&path);
    mark_purged(&path).unwrap();
    mark_purged(&path).unwrap();
    assert!(is_purged(&path).unwrap());
    assert!(content(&path) == before, "the mark deletes nothing");
    let refusals = [
        open_durable(&path, &first(), IDENTITY).map(|_| ()),
        open_past_the_refusal(&path, &first(), IDENTITY).map(|_| ()),
        inspect_durable_at_rest(&path, &first(), IDENTITY).map(|_| ()),
        inspect_past_the_refusal(&path, &first(), IDENTITY).map(|_| ()),
        check_durable(&path, &first(), IDENTITY, false, |_, _| Ok(())).map(|_| ()),
        read_notes(&path).map(|_| ()),
    ];
    for refusal in refusals {
        assert_eq!(refusal, Err(PURGED));
    }
    assert_eq!(held.stands(), Err(PURGED));
    assert_eq!(
        purges_left(&scratch.join("audit")).unwrap(),
        [IDENTITY.to_owned()]
    );
    assert_eq!(PURGED.lasting(), None);
}

/// **A purge stopped at any step is finished by the next call**, which takes
/// every file of the database and no other, and follows no link.
#[test]
fn a_purge_is_finished_from_wherever_it_stopped() {
    for stop in ["nothing", "part", "directory", "beside", "mark"] {
        let scratch = Scratch::new("norn-db-durable-purge-steps");
        let path = database(&scratch);
        drop(create(&path));
        remember_refusal(&path, LastingCause::Lost, "met").unwrap();
        let directory = path.parent().unwrap().to_path_buf();
        let outside = scratch.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept"), "kept").unwrap();
        std::os::unix::fs::symlink(&outside, directory.join("link")).unwrap();
        // Another history, and one whose name only begins the same.
        let other = scratch
            .join("audit")
            .join("f".repeat(32))
            .join("trial.sqlite3");
        drop(create(&other));
        std::fs::write(beside_directory(&path, "0.anchor"), "").unwrap();
        let kept: Vec<_> = everything(&other)
            .into_iter()
            .filter(|(file, _)| !file.to_string_lossy().contains(&format!("{IDENTITY}.")))
            .collect();

        let names: Vec<_> = files_left(&path)
            .unwrap()
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(
            names,
            [
                "link".to_owned(),
                "trial.sqlite3".to_owned(),
                format!("{IDENTITY}.anchor"),
                format!("{IDENTITY}.lost"),
            ]
        );
        // Not marked, so nothing is deleted.
        finish_purge(&path, |_| ()).unwrap();
        assert_eq!(files_left(&path).unwrap().len(), 4);

        mark_purged(&path).unwrap();
        if stop == "part" {
            std::fs::remove_file(&path).unwrap();
        }
        let stopped = std::panic::catch_unwind(|| {
            finish_purge(&path, |step| assert_ne!(step, stop)).unwrap();
        });
        assert_eq!(stopped.is_err(), !["nothing", "part"].contains(&stop));
        assert_eq!(
            is_purged(&path).unwrap(),
            ["directory", "beside"].contains(&stop)
        );
        finish_purge(&path, |_| ()).unwrap();
        assert!(!is_purged(&path).unwrap());
        assert!(files_left(&path).unwrap().is_empty());
        assert_eq!(std::fs::read(outside.join("kept")).unwrap(), b"kept");
        for (file, bytes) in kept {
            assert!(std::fs::read(&file).unwrap() == bytes, "{file:?}");
        }
    }
}

/// A directory inside the database's own is refused at every step, and keeps
/// what it holds.
#[test]
fn a_purge_deletes_no_directory_it_did_not_make() {
    let scratch = Scratch::new("norn-db-durable-purge-nested");
    let path = database(&scratch);
    drop(create(&path));
    mark_purged(&path).unwrap();
    let nested = path.parent().unwrap().join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("note.md"), "kept").unwrap();
    assert!(files_left(&path).is_err());
    assert!(finish_purge(&path, |_| ()).is_err());
    assert!(is_purged(&path).unwrap());
    assert_eq!(std::fs::read(nested.join("note.md")).unwrap(), b"kept");
    std::fs::remove_dir_all(&nested).unwrap();
    finish_purge(&path, |_| ()).unwrap();
    assert!(!path.parent().unwrap().exists());
}

/// A directory that is a link is refused before anything is marked.
#[test]
fn a_purge_does_not_follow_a_linked_directory() {
    let scratch = Scratch::new("norn-db-durable-purge-link");
    let path = database(&scratch);
    drop(create(&path));
    let directory = path.parent().unwrap();
    let aside = scratch.join("aside");
    std::fs::rename(directory, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, directory).unwrap();
    for refusal in [mark_purged(&path), files_left(&path).map(|_| ())] {
        let refusal = refusal.unwrap_err();
        assert!(caused_by(EnvironmentCause::Io)(&refusal), "{refusal:?}");
    }
    assert!(!is_purged(&path).unwrap());
    assert!(aside.join("trial.sqlite3").exists());
}

/// **A read that a purge overtakes answers nothing**, though its open files
/// outlive their names.
#[test]
fn a_read_beside_a_purge_fails() {
    for finished in [false, true] {
        let scratch = Scratch::new("norn-db-durable-purge-read");
        let path = database(&scratch);
        drop(create(&path));
        let answer =
            read_durable_at_rest(&path, &first(), IDENTITY, Formats::Current, |connection| {
                mark_purged(&path)?;
                if finished {
                    finish_purge(&path, |_| ())?;
                }
                connection
                    .query_row("SELECT count(*) FROM entries", [], |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(|error| DurableRefusal::of("counting", &error))
            });
        assert!(
            matches!(answer, Err(DurableRefusal::Absent(_))),
            "{answer:?}"
        );
    }
}

/// **An older format is migrated by an open, never by a read.** A read that
/// asks for this build's format is refused with both versions. One that asks
/// for what every format holds is answered, and so is a judgment.
#[test]
fn a_read_at_rest_leaves_an_older_format_alone() {
    let scratch = Scratch::new("norn-db-durable-read-older");
    let path = database(&scratch);
    insert(&mut create(&path), "kept").unwrap();
    let before = content(&path);
    let count = |connection: &Connection| {
        connection
            .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
            .map_err(|error| DurableRefusal::of("counting", &error))
    };
    let older = Err(DurableRefusal::Older {
        found: 1,
        supported: 2,
    });
    for (formats, answer) in [(Formats::Current, older), (Formats::Known, Ok(1_i64))] {
        let at_rest = read_durable_at_rest(&path, &second(), IDENTITY, formats, count);
        assert_eq!(at_rest, answer);
        let unused = read_durable_unused(&path, &second(), IDENTITY, false, formats, count);
        assert_eq!(unused, answer);
    }
    assert_eq!(
        inspect_durable_unused(&path, &second(), IDENTITY),
        Ok(DurableStanding::Older { found: 1 })
    );
    assert!(content(&path) == before);
    // A later format is refused whichever way it is read.
    drop(open_durable(&path, &second(), IDENTITY).unwrap());
    for formats in [Formats::Current, Formats::Known] {
        let refusal = read_durable_at_rest(&path, &first(), IDENTITY, formats, count);
        assert!(matches!(refusal, Err(DurableRefusal::Newer { .. })));
    }
}

/// **A migration that a stopped process left half-made is undone**, whichever
/// part of it had reached the disk: the older format stands whole, and the next
/// open migrates it.
#[test]
fn a_migration_cut_short_leaves_the_older_format_whole() {
    let scratch = Scratch::new("norn-db-durable-migration-cut");
    let path = database(&scratch);
    let mut older = create(&path);
    for index in 0..200 {
        insert(&mut older, &format!("note {index}")).unwrap();
    }
    drop(older);
    let half = Connection::open(&path).unwrap();
    // A cache this small spills to the log, uncommitted.
    half.execute_batch("PRAGMA cache_size = 1; BEGIN IMMEDIATE")
        .unwrap();
    for statement in &second().steps[0].statements {
        half.execute_batch(statement).unwrap();
    }
    half.execute_batch("UPDATE entries SET note = note || 'x', kind = printf('%5000d', seq)")
        .unwrap();
    let copy = scratch.join("copy").join(IDENTITY).join("trial.sqlite3");
    copy_as_a_power_cut_leaves(&path, &copy);
    let log = std::fs::metadata(beside(&copy, "-wal")).unwrap();
    assert!(log.len() > 100_000, "nothing of it reached the log");
    drop(half);
    assert_eq!(
        inspect_durable_unused(&copy, &second(), IDENTITY),
        Ok(DurableStanding::Older { found: 1 })
    );
    let expected: Vec<_> = (0..200).map(|index| format!("note {index}")).collect();
    assert_eq!(
        notes(&open_durable(&copy, &first(), IDENTITY).unwrap()),
        expected
    );
    assert_eq!(
        notes(&open_durable(&copy, &second(), IDENTITY).unwrap()),
        expected
    );
}

/// **A fold empties the log where nobody reads**, waits for nobody where
/// somebody does, and the handle goes on.
#[test]
fn a_fold_waits_for_no_reader() {
    let scratch = Scratch::new("norn-db-durable-fold");
    let path = database(&scratch);
    let mut database = create(&path);
    insert(&mut database, "first").unwrap();
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let count = |connection: &Connection| -> i64 {
        connection
            .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(count(&reader), 1);
    insert(&mut database, "second").unwrap();
    let began = std::time::Instant::now();
    assert!(!database.empty_log().unwrap());
    database.fold_log().unwrap();
    assert!(began.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(count(&reader), 1);
    reader.execute_batch("COMMIT").unwrap();
    assert!(database.empty_log().unwrap());
    assert_eq!(std::fs::metadata(beside(&path, "-wal")).unwrap().len(), 0);
    assert!(database.stands().unwrap());
    insert(&mut database, "third").unwrap();
    assert_eq!(count(&reader), 3);
}

/// The length of a log's header, and of one frame of a database whose page is
/// 4096 bytes.
const LOG_HEADER: usize = 32;
const FRAME: usize = 24 + 4096;

/// **A log that lost committed entries is told from one that did not**,
/// whether it was cut, emptied or damaged, and by its own bytes alone where
/// they show it. The check changes no file, and the sign outlives the open
/// that destroys what it was read from.
#[test]
fn a_log_that_lost_entries_is_told() {
    let scratch = Scratch::new("norn-db-durable-log-lost");
    let path = database(&scratch);
    drop(a_database_of(20, &path));
    let mut writer = open_durable(&path, &first(), IDENTITY).unwrap();
    for note in ["one", "two", "three", "four"] {
        insert(&mut writer, note).unwrap();
    }
    let good = std::fs::read(beside(&path, "-wal")).unwrap();
    assert_eq!((good.len() - LOG_HEADER) % FRAME, 0);
    let frames = (good.len() - LOG_HEADER) / FRAME;
    assert!(frames >= 4, "{frames}");
    let at = |frame: usize| LOG_HEADER + frame * FRAME;
    let flipped = |byte: usize| {
        let mut log = good.clone();
        log[byte] ^= 1;
        log
    };
    let cut = |to: usize| good[..to].to_vec();
    let unfinished = {
        let mut log = good.clone();
        log.extend(vec![7; FRAME]);
        log
    };
    // What is told with the log's index beside it, and what without.
    let cases = [
        ("as it was written", good.clone(), false, false),
        ("an unfinished commit after it", unfinished, false, false),
        ("a bit of its header", flipped(0), true, true),
        ("a bit of its salt", flipped(17), true, true),
        ("a bit of the first page", flipped(at(0) + 100), true, true),
        ("a bit of a later page", flipped(at(2) + 100), true, true),
        ("a bit of a frame's header", flipped(at(1) + 9), true, true),
        ("cut between two frames", cut(at(frames - 1)), true, false),
        ("cut inside a frame", cut(at(1) + 50), true, false),
        ("cut inside its header", cut(20), true, false),
        ("emptied", Vec::new(), true, false),
    ];
    for (index, (what, log, with_index, alone)) in cases.into_iter().enumerate() {
        for (indexed, expected) in [(true, with_index), (false, alone)] {
            let what = format!("{what}, indexed: {indexed}");
            let copy = scratch
                .join(format!("{index}-{indexed}"))
                .join(IDENTITY)
                .join("trial.sqlite3");
            copy_as_a_power_cut_leaves(&path, &copy);
            std::fs::write(beside(&copy, "-wal"), &log).unwrap();
            if indexed {
                std::fs::copy(beside(&path, "-shm"), beside(&copy, "-shm")).unwrap();
            }
            let whole = Ok(DurableCheck {
                standing: DurableStanding::Current,
                log_missing: expected,
            });
            assert_eq!(checked(&copy), whole, "{what}");
            assert_eq!(log_lacks_entries(&copy), Ok(expected), "{what}");
            if indexed {
                let inspected = inspect_durable_at_rest(&copy, &first(), IDENTITY);
                assert_eq!(inspected, Ok(DurableStanding::Current), "{what}");
            }
            let mut opened = open_durable(&copy, &first(), IDENTITY).unwrap();
            insert(&mut opened, "since").unwrap();
            drop(opened);
            assert_eq!(checked(&copy), whole, "{what}, opened since");
            forget_refusal(&copy).unwrap();
            assert_eq!(log_lacks_entries(&copy), Ok(false), "{what}, forgotten");
        }
    }
}

/// **A log folded into its database has lost nothing with its content**, and
/// one begun again is not judged by what it held before.
#[test]
fn a_folded_log_is_not_taken_for_a_lost_one() {
    let scratch = Scratch::new("norn-db-durable-log-folded");
    let path = database(&scratch);
    let mut writer = a_database_of(20, &path);
    let folded: (i64, i64) = writer
        .connection()
        .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(1)?, row.get(2)?))
        })
        .unwrap();
    assert!(folded.0 > 1 && folded.0 == folded.1, "{folded:?}");
    let copied = |name: &str, change: &dyn Fn(&mut Vec<u8>)| {
        let copy = scratch.join(name).join("trial.sqlite3");
        copy_as_a_power_cut_leaves(&path, &copy);
        std::fs::copy(beside(&path, "-shm"), beside(&copy, "-shm")).unwrap();
        let mut log = std::fs::read(beside(&copy, "-wal")).unwrap();
        change(&mut log);
        std::fs::write(beside(&copy, "-wal"), log).unwrap();
        copy
    };
    let emptied = copied("emptied", &|log| log.clear());
    assert_eq!(log_lacks_entries(&emptied), Ok(false));
    // Its first frames would be read over what they became since.
    let cut = copied("cut", &|log| log.truncate(LOG_HEADER + 9 * FRAME));
    assert_eq!(log_lacks_entries(&cut), Ok(true));

    insert(&mut writer, "after the folding").unwrap();
    let begun_again = copied("again", &|log| assert!(log.len() > LOG_HEADER + 9 * FRAME));
    assert_eq!(log_lacks_entries(&begun_again), Ok(false));
    // An index a power cut left behind counts the log's earlier run.
    let index = std::fs::read(beside(&cut, "-shm")).unwrap();
    std::fs::write(beside(&begun_again, "-shm"), index).unwrap();
    assert_eq!(log_lacks_entries(&begun_again), Ok(false));
}

/// **A purge taken up again takes its mark to the disk before it deletes**: a
/// process that stopped as it made the mark may not have.
#[test]
fn a_purge_taken_up_again_deletes_nothing_before_its_mark_is_on_the_disk() {
    let scratch = Scratch::new("norn-db-durable-purge-mark");
    let path = database(&scratch);
    drop(create(&path));
    mark_purged(&path).unwrap();
    let above = path.parent().unwrap().parent().unwrap();
    // It can be entered and written, and not opened to be synchronized.
    chmod(above, 0o300);
    let refused = finish_purge(&path, |_| ());
    chmod(above, 0o700);
    assert!(caused_by(EnvironmentCause::NotPermitted)(
        &refused.unwrap_err()
    ));
    assert!(path.exists(), "deleted before the mark was on the disk");
    finish_purge(&path, |_| ()).unwrap();
    assert!(!path.exists());
}

/// **A log without a frame is read as the empty log it is, and at once**: one
/// that ends with its header, with part of a frame, or with a header that is
/// none. A log with one committed frame is read.
#[test]
fn a_log_without_a_frame_is_empty() {
    let scratch = Scratch::new("norn-db-durable-log-header");
    let path = database(&scratch);
    drop(a_database_of(20, &path));
    let mut writer = open_durable(&path, &first(), IDENTITY).unwrap();
    insert(&mut writer, "logged").unwrap();
    let log = std::fs::read(beside(&path, "-wal")).unwrap();
    for (index, (length, count)) in [
        (LOG_HEADER, 20),
        (LOG_HEADER + 24, 20),
        (LOG_HEADER + FRAME - 1, 20),
        (log.len(), 21),
    ]
    .into_iter()
    .enumerate()
    {
        for indexed in [true, false] {
            let copy = scratch
                .join(format!("{index}-{indexed}"))
                .join(IDENTITY)
                .join("trial.sqlite3");
            copy_as_a_power_cut_leaves(&path, &copy);
            std::fs::write(beside(&copy, "-wal"), &log[..length]).unwrap();
            if indexed {
                std::fs::copy(beside(&path, "-shm"), beside(&copy, "-shm")).unwrap();
            } else if length == log.len() {
                // Only a connection that writes reads that one.
                continue;
            }
            let began = std::time::Instant::now();
            assert_eq!(read_notes(&copy), Ok(count), "{length}, {indexed}");
            assert!(began.elapsed() < std::time::Duration::from_secs(2));
        }
    }
}

/// What is read from the main file alone is not answered once a writer has
/// begun the log.
#[test]
fn a_look_past_an_empty_log_notices_a_writer() {
    let scratch = Scratch::new("norn-db-durable-log-begun");
    let path = database(&scratch);
    let mut writer = a_database_of(20, &path);
    let copy = scratch.join("copy").join(IDENTITY).join("trial.sqlite3");
    writer
        .connection()
        .execute_batch("PRAGMA wal_checkpoint(PASSIVE)")
        .unwrap();
    copy_as_a_power_cut_leaves(&path, &copy);
    std::fs::copy(beside(&path, "-shm"), beside(&copy, "-shm")).unwrap();
    insert(&mut writer, "since").unwrap();
    let log = std::fs::read(beside(&copy, "-wal")).unwrap();
    std::fs::write(beside(&copy, "-wal"), &log[..LOG_HEADER]).unwrap();
    let read = |begun: bool| {
        read_durable_at_rest(&copy, &first(), IDENTITY, Formats::Current, |_| {
            if begun {
                std::fs::write(beside(&copy, "-wal"), &log).unwrap();
            }
            Ok(())
        })
    };
    assert_eq!(read(false), Ok(()));
    assert!(caused_by(EnvironmentCause::Busy)(&read(true).unwrap_err()));
}

/// **A file written again at once has another stamp**, though its length is
/// the same and the clock has not ticked since.
#[test]
fn a_stamp_tells_two_writes_inside_one_tick_apart() {
    let scratch = Scratch::new("norn-db-durable-stamp");
    let path = database(&scratch);
    drop(create(&path));
    for round in 0_u8..20 {
        std::fs::write(&path, [round; 4096]).unwrap();
        let one = stamp_of_the_files(&path).unwrap();
        std::fs::write(&path, [!round; 4096]).unwrap();
        assert_ne!(stamp_of_the_files(&path).unwrap(), one);
    }
    let settled = stamp_of_the_files(&path).unwrap();
    assert_eq!(stamp_of_the_files(&path).unwrap(), settled);
}
