#![allow(clippy::disallowed_methods)] // Harness scaffolding: observing and arranging a history's files.

use std::path::PathBuf;
use std::time::Duration;

use norn_testkit::scratch::Scratch;

use super::*;

pub(super) const RECOVERY: Mark = Mark::Recovery {
    cause: None,
    log_missing: false,
    unsaved: Vec::new(),
};
const MOMENT: u64 = 1_800_000_000_123;

pub(super) fn moment(after: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(MOMENT + after)
}

pub(super) fn document(path: &str) -> DocumentPath {
    DocumentPath::new(path).unwrap()
}

fn hash(byte: u8) -> ContentHash {
    ContentHash::from_sha256([byte; 32])
}

pub(super) fn root() -> RootIdentity {
    RootIdentity::from_device_and_inode(7, 42)
}

pub(super) fn vault_root(path: &str) -> VaultRoot {
    VaultRoot::new(path).unwrap()
}

pub(super) struct Fixture {
    scratch: Scratch,
    pub(super) id: HistoryId,
}

impl Fixture {
    pub(super) fn new(label: &str) -> Self {
        Fixture {
            scratch: Scratch::new(&format!("norn-store-audit-{label}")),
            id: mint_history_id().unwrap(),
        }
    }

    pub(super) fn path(&self) -> PathBuf {
        self.scratch
            .join("audit")
            .join(self.id.as_str())
            .join("history.sqlite3")
    }

    pub(super) fn create(&self) -> History {
        History::create(
            &self.path(),
            &self.id,
            &VaultName::new("notes").unwrap(),
            &vault_root("/srv/notes"),
            moment(0),
        )
        .unwrap()
    }

    pub(super) fn open(&self) -> History {
        History::open(&self.path(), &self.id).unwrap()
    }

    /// Every stored byte of the history.
    pub(super) fn bytes(&self) -> Vec<u8> {
        std::fs::read_dir(self.path().parent().unwrap())
            .unwrap()
            .flat_map(|entry| std::fs::read(entry.unwrap().path()).unwrap())
            .collect()
    }
}

/// An edit of one note and a move of another.
pub(super) fn targets() -> Vec<Target> {
    vec![
        Target {
            path: document("plans/spring.md"),
            outside: None,
            earlier_path: None,
            change: ChangeKind::Edit,
            fields: vec!["status".to_owned(), "due".to_owned()],
            before: Some(hash(1)),
            after: Some(hash(2)),
        },
        Target {
            path: document("archive/old.md"),
            outside: None,
            earlier_path: Some(document("old.md")),
            change: ChangeKind::Move,
            fields: Vec::new(),
            before: Some(hash(3)),
            after: Some(hash(3)),
        },
    ]
}

pub(super) fn change<'a>(
    id: &'a RecordId,
    root: &'a RootIdentity,
    targets: &'a [Target],
) -> Change<'a> {
    Change {
        id,
        started: moment(1),
        command: Verb::Set,
        forced: true,
        root,
        build: "0.0.0+test",
        approval: None,
        skipped: &[(SkipReason::Tie, 2), (SkipReason::NoDeclaredFix, 5)],
        targets,
    }
}

pub(super) fn begin(history: &mut History) -> RecordId {
    let id = mint_record_id().unwrap();
    history
        .begin(&change(&id, &root(), &targets()), Capture::Metadata)
        .unwrap();
    id
}

pub(super) fn ending(outcome: Outcome, results: &[TargetResult]) -> Ending<'_> {
    Ending {
        ended: moment(9),
        outcome,
        cause: None,
        results,
        folders_made: &[],
        folders_removed: &[],
    }
}

pub(super) const WROTE: [TargetResult; 2] = [TargetResult::Wrote, TargetResult::Wrote];

/// One column of every row of `table`, as text, in order.
fn column(history: &History, table: &str, column: &str) -> Vec<Option<String>> {
    let connection = history.database.connection();
    let sql = format!("SELECT CAST({column} AS TEXT) FROM {table} ORDER BY 1");
    let mut statement = connection.prepare(&sql).unwrap();
    statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn only(history: &History, table: &str, name: &str) -> Option<String> {
    let mut found = column(history, table, name);
    assert_eq!(found.len(), 1, "{table}.{name}");
    found.remove(0)
}

fn facts(history: &History) -> Vec<serde_json::Value> {
    column(history, "entries WHERE mark IS NOT NULL", "facts")
        .into_iter()
        .map(|facts| serde_json::from_str(&facts.unwrap()).unwrap())
        .collect()
}

/// **A pending record comes back whole after a restart**, with everything a
/// host needs to settle it.
#[test]
fn a_pending_record_survives_a_restart_with_its_plan() {
    let fixture = Fixture::new("pending");
    let id = begin(&mut fixture.create());
    let history = fixture.open();
    assert_eq!(
        history.pending().unwrap(),
        [PendingRecord {
            id,
            root: root(),
            targets: targets(),
        }]
    );
    for (name, expected) in [
        ("command", "set"),
        ("forced", "1"),
        ("build", "0.0.0+test"),
        ("detail", "metadata"),
        ("root", "0000000000000007000000000000002a"),
        ("outcome", "pending"),
        ("skipped", r#"{"no_declared_fix":5,"tie":2}"#),
    ] {
        assert_eq!(
            only(&history, "records", name).as_deref(),
            Some(expected),
            "{name}"
        );
    }
    assert_eq!(only(&history, "records", "ended_ms"), None);
    assert_eq!(
        only(&history, "entries", "at_ms"),
        Some((MOMENT + 1).to_string())
    );
}

/// **A schema outside the vault is recorded as the file that was written**,
/// beside the path the plan uses for it, and a file in the vault stores
/// nothing there.
#[test]
fn a_schema_outside_the_vault_is_named_as_itself() {
    let fixture = Fixture::new("outside");
    let mut planned = targets();
    planned.push(Target {
        path: document(".norn/schema.yaml"),
        outside: Some(PathBuf::from("/srv/schemas/notés.yaml")),
        fields: Vec::new(),
        ..targets().remove(0)
    });
    let id = mint_record_id().unwrap();
    fixture
        .create()
        .begin(&change(&id, &root(), &planned), Capture::Metadata)
        .unwrap();
    let history = fixture.open();
    assert_eq!(history.pending().unwrap()[0].targets, planned);
    assert_eq!(
        column(&history, "targets", "outside_path"),
        [None, None, Some("/srv/schemas/notés.yaml".to_owned())]
    );
}

/// A path that is not UTF-8 is not stored as something else: the save is
/// refused, whole.
#[test]
fn a_schema_path_that_is_not_text_saves_nothing() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Fixture::new("outside-bytes");
    let mut history = fixture.create();
    let planned = [Target {
        outside: Some(std::ffi::OsString::from_vec(b"/srv/\xff.yaml".to_vec()).into()),
        ..targets().remove(0)
    }];
    let id = mint_record_id().unwrap();
    let refused = history.begin(&change(&id, &root(), &planned), Capture::Metadata);
    assert!(
        matches!(
            &refused,
            Err(AuditError::Refused(DurableRefusal::Environment { detail, .. }))
                if detail.contains("UTF-8")
        ),
        "{refused:?}"
    );
    assert!(column(&history, "entries", "position").is_empty());
}

/// An outcome is saved with its time, its results in target order, the
/// folders and the cause.
#[test]
fn an_outcome_is_saved_with_what_each_target_came_to() {
    let fixture = Fixture::new("finish");
    let mut history = fixture.create();
    let id = begin(&mut history);
    let folder = |path: &str| FolderPath::new(path).unwrap();
    let cause = Cause::of(CauseKind::ForeignEdit).at(document("archive/old.md"));
    history
        .finish(
            &id,
            &Ending {
                cause: Some(&cause),
                folders_made: &[folder("archive")],
                folders_removed: &[folder("drafts")],
                ..ending(
                    Outcome::Interrupted,
                    &[TargetResult::Wrote, TargetResult::NotWritten],
                )
            },
        )
        .unwrap();
    assert!(history.pending().unwrap().is_empty());
    for (name, expected) in [
        ("outcome", "interrupted"),
        ("ended_ms", &(MOMENT + 9).to_string()),
        (
            "cause",
            r#"{"kind":"foreign_edit","path":"archive/old.md"}"#,
        ),
        ("folders_made", r#"["archive"]"#),
        ("folders_removed", r#"["drafts"]"#),
    ] {
        assert_eq!(
            only(&history, "records", name).as_deref(),
            Some(expected),
            "{name}"
        );
    }
    let results = column(&history, "targets", "ordinal || ' ' || result");
    assert_eq!(
        results,
        [Some("0 wrote".to_owned()), Some("1 not_written".to_owned())]
    );
}

/// **An outcome is saved once.** Saving it again is accepted, since the last
/// attempt may have landed unseen; another outcome, and a record that is not
/// there, are not.
#[test]
fn an_outcome_can_be_repeated_and_not_changed() {
    let fixture = Fixture::new("repeat");
    let mut history = fixture.create();
    let id = begin(&mut history);
    let complete = ending(Outcome::Complete, &WROTE);
    history.finish(&id, &complete).unwrap();
    history.finish(&id, &complete).unwrap();
    assert_eq!(
        history.finish(&id, &ending(Outcome::Failed, &WROTE)),
        Err(AuditError::NotPending)
    );
    assert_eq!(
        history.settle(&id, moment(20), &[Observed::Planned; 2]),
        Err(AuditError::NotPending)
    );
    let unsaved = mint_record_id().unwrap();
    assert_eq!(
        history.finish(&unsaved, &complete),
        Err(AuditError::NotPending)
    );
    assert_eq!(
        only(&history, "records", "outcome").as_deref(),
        Some("complete")
    );
}

/// Results for another number of targets save nothing.
#[test]
fn an_outcome_names_every_target_or_saves_nothing() {
    let fixture = Fixture::new("count");
    let mut history = fixture.create();
    let id = begin(&mut history);
    let wrong = AuditError::TargetCount {
        recorded: 2,
        given: 1,
    };
    assert_eq!(
        history.finish(&id, &ending(Outcome::Complete, &WROTE[..1])),
        Err(wrong.clone())
    );
    assert_eq!(
        history.settle(&id, moment(20), &[Observed::Absent]),
        Err(wrong)
    );
    assert_eq!(history.pending().unwrap().len(), 1);
}

/// **A settled record is `unknown` whatever was seen**, and what was seen
/// keeps its own time and place.
#[test]
fn settling_stores_the_observation_apart_from_the_result() {
    let fixture = Fixture::new("settle");
    let id = begin(&mut fixture.create());
    let mut history = fixture.open();
    history
        .settle(&id, moment(50), &[Observed::Planned, Observed::Unreadable])
        .unwrap();
    assert!(history.pending().unwrap().is_empty());
    assert_eq!(
        only(&history, "records", "outcome").as_deref(),
        Some("unknown")
    );
    assert_eq!(only(&history, "records", "ended_ms"), None);
    assert_eq!(
        only(&history, "records", "observed_ms"),
        Some((MOMENT + 50).to_string())
    );
    assert_eq!(
        column(&history, "targets", "result || ' ' || observed"),
        [
            Some("unknown planned".to_owned()),
            Some("unknown unreadable".to_owned())
        ]
    );
}

/// A refused or failed change is one commit and is never pending.
#[test]
fn a_change_that_never_wrote_is_one_commit() {
    let fixture = Fixture::new("unwritten");
    let mut history = fixture.create();
    for (why, kind) in [
        (Unwritten::Refused, CauseKind::Drifted),
        (Unwritten::Failed, CauseKind::Io),
    ] {
        let before = history.commits();
        let id = mint_record_id().unwrap();
        history
            .save_unwritten(
                &change(&id, &root(), &targets()),
                Capture::Metadata,
                moment(3),
                why,
                &Cause::of(kind).with_os_error(28),
            )
            .unwrap();
        assert_eq!(history.commits() - before, 1);
    }
    assert!(history.pending().unwrap().is_empty());
    assert_eq!(
        column(&history, "records", "outcome"),
        [Some("failed".to_owned()), Some("refused".to_owned())]
    );
    assert_eq!(
        column(&history, "(SELECT DISTINCT result FROM targets)", "result"),
        [Some("not_written".to_owned())]
    );
}

/// **The `metadata` level stores no text, and `full` stores each target's
/// whole text**, byte for byte, in the record begun with it and no other.
#[test]
fn text_is_stored_only_by_a_record_begun_with_it() {
    let secret = b"a sentence only the note holds \xff\x00";
    let holds = |fixture: &Fixture| {
        fixture
            .bytes()
            .windows(secret.len())
            .any(|found| found == secret)
    };
    let fixture = Fixture::new("capture");
    let mut history = fixture.create();
    begin(&mut history);
    assert!(column(&history, "texts", "ordinal").is_empty());
    assert!(!holds(&fixture));

    let id = mint_record_id().unwrap();
    let mut asked = Vec::new();
    history
        .begin(
            &change(&id, &root(), &targets()),
            Capture::Full(&mut |ordinal| {
                asked.push(ordinal);
                TargetText {
                    before: Some(secret.to_vec()),
                    after: None,
                }
            }),
        )
        .unwrap();
    assert_eq!(asked, [0, 1]);
    assert!(holds(&fixture));
    assert_eq!(
        column(&history, "records", "detail"),
        [Some("full".to_owned()), Some("metadata".to_owned())]
    );
    let stored: (Vec<u8>, Option<Vec<u8>>) = history
        .database
        .connection()
        .query_row(
            "SELECT before, after FROM texts WHERE ordinal = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, (secret.to_vec(), None));
}

/// Marks and records share one order, each mark keeps its facts, and none
/// changes the root the history was created for: a mark can describe a move
/// that was then refused.
#[test]
fn marks_stand_in_the_order_with_their_facts() {
    let fixture = Fixture::new("marks");
    let mut history = fixture.create();
    let earlier = mint_history_id().unwrap();
    let marks = [
        Mark::Gap {
            earlier: earlier.clone(),
            cause: AuditFault::Damaged,
            files: "/data/audit/earlier".to_owned(),
            unsaved: vec![KnownOutcome {
                id: mint_record_id().unwrap(),
                outcome: Outcome::Complete,
            }],
        },
        Mark::Root {
            from: vault_root("/srv/notes"),
            to: vault_root("/srv/moved"),
        },
        Mark::Settings {
            from: AuditSettings::default(),
            to: AuditSettings::new(AuditDetail::Full, None, Some(fixture.id.clone())),
        },
        Mark::Recovery {
            cause: Some(AuditFault::Damaged),
            log_missing: true,
            unsaved: Vec::new(),
        },
    ];
    for mark in &marks[..2] {
        history.mark(moment(5), mark).unwrap();
    }
    begin(&mut history);
    for mark in &marks[2..] {
        history.mark(moment(4), mark).unwrap();
    }
    assert_eq!(
        column(&history, "entries", "position || ifnull(' ' || mark, '')"),
        ["1 gap", "2 root", "3", "4 settings", "5 recovery"].map(|entry| Some(entry.to_owned()))
    );
    let facts = facts(&history);
    assert_eq!(facts.len(), marks.len());
    for mark in &marks {
        let expected = serde_json::to_value(mark).unwrap();
        assert!(facts.contains(&expected), "{expected}");
    }
    let known: String = history
        .database
        .connection()
        .query_row(
            "SELECT value FROM meta WHERE key = 'vault_root'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(known, "/srv/notes");
}

/// **A place in the order is never used twice**, even once its entry is
/// gone, and a deleted entry takes its record and its targets along. A text
/// has a deletion of its own.
#[test]
fn a_position_is_never_reused() {
    let fixture = Fixture::new("positions");
    let mut history = fixture.create();
    let id = mint_record_id().unwrap();
    history
        .begin(
            &change(&id, &root(), &targets()),
            Capture::Full(&mut |_| TargetText::default()),
        )
        .unwrap();
    history
        .database
        .connection()
        .execute("DELETE FROM entries", [])
        .unwrap();
    for table in ["records", "targets"] {
        assert!(column(&history, table, "position").is_empty(), "{table}");
    }
    history.mark(moment(6), &RECOVERY).unwrap();
    assert_eq!(only(&history, "entries", "position").as_deref(), Some("2"));
}

/// **The work of a write follows its targets, never the history's length.**
#[test]
fn a_write_costs_the_same_on_a_short_history_and_a_long_one() {
    let fixture = Fixture::new("cost");
    let mut history = fixture.create();
    let cost = |history: &mut History| {
        let (commits, rows) = (history.commits(), history.rows_changed());
        let id = begin(history);
        history
            .finish(&id, &ending(Outcome::Complete, &WROTE))
            .unwrap();
        (history.commits() - commits, history.rows_changed() - rows)
    };
    let short = cost(&mut history);
    // An entry, a record and two targets, then the record and both targets.
    assert_eq!(short, (2, 7));
    for _ in 0..200 {
        cost(&mut history);
    }
    assert_eq!(cost(&mut history), short);
}

/// Every statement a write or a settlement finds its rows with, and every
/// filter a later query needs, is a seek.
#[test]
fn every_lookup_uses_an_index() {
    let fixture = Fixture::new("plans");
    let history = fixture.create();
    for sql in [
        PENDING_SQL,
        PENDING_TARGETS_SQL,
        RECORD_STATE_SQL,
        super::attempt::PENDING_ATTEMPT_SQL,
        &super::attempt::ended_attempt_sql(),
        &format!(
            "SELECT position FROM entries CROSS JOIN records USING (position)
              WHERE {PAST_THE_LIMIT}"
        ),
        "SELECT position FROM entries WHERE at_ms >= 1 AND at_ms < 2",
        "SELECT position FROM entries WHERE mark IN ('gap', 'recovery')",
        "SELECT position FROM targets WHERE path = 'a.md'",
        "SELECT position FROM targets WHERE path >= 'a/' AND path < 'a0'",
        "SELECT position FROM targets WHERE earlier_path = 'a.md'",
        "SELECT position FROM targets WHERE outside_path = '/s/notes.yaml'",
        "SELECT position FROM targets WHERE outside_path >= '/s/' AND outside_path < '/s0'",
        "SELECT position FROM records WHERE outcome IN ('failed', 'refused')",
        "SELECT before, after FROM texts WHERE position = 1 AND ordinal = 0",
    ] {
        let connection = history.database.connection();
        let mut statement = connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .unwrap();
        let blanks = vec![rusqlite::types::Null; statement.parameter_count()];
        let steps: Vec<String> = statement
            .query_map(rusqlite::params_from_iter(blanks), |row| row.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            steps.iter().all(|step| !step.starts_with("SCAN")),
            "{sql}: {steps:?}"
        );
    }
}

/// **Two histories never see each other's records**, and neither opens
/// under the other's ID.
#[test]
fn two_histories_are_isolated() {
    let (one, other) = (Fixture::new("one"), Fixture::new("other"));
    begin(&mut one.create());
    let empty = other.create();
    assert!(empty.pending().unwrap().is_empty());
    assert_eq!(
        History::open(&one.path(), &other.id).unwrap_err(),
        DurableRefusal::WrongIdentity {
            found: Some(one.id.as_str().to_owned())
        }
    );
}

/// **The format is pinned.** A statement edited without a new version and a
/// step would refuse every history already written.
#[test]
fn the_format_changes_only_with_a_version_and_a_step() {
    assert_eq!(
        (FORMAT, norn_db::digest(STATEMENTS.iter().copied()).as_str()),
        (2, "79f427d285d3ecde"),
        "raise FORMAT and add a step from the version before it"
    );
    assert_eq!(
        norn_db::digest(format_1::STATEMENTS.iter().copied()),
        format_1::DIGEST,
        "a statement of a format that is written already was edited"
    );
    assert_eq!(schema().steps.len() as i64, FORMAT - 1);
}

/// Every row of every table of the history at `path` but the scalars that say
/// its format, as text.
fn every_row(path: &Path) -> Vec<String> {
    let connection = Connection::open(path).unwrap();
    let mut rows = Vec::new();
    for (table, columns) in [
        (
            "meta WHERE key NOT IN ('schema_digest', 'store_schema_version')",
            "key, value",
        ),
        ("entries", "position, at_ms, mark, facts"),
        (
            "records",
            "position, id, ended_ms, command, forced, root, build, detail, outcome, cause,
             skipped, folders_made, folders_removed, observed_ms",
        ),
        ("targets", "*"),
        ("texts", "*"),
        ("texts_left", "*"),
        ("sqlite_sequence", "*"),
    ] {
        let mut statement = connection
            .prepare(&format!("SELECT {columns} FROM {table} ORDER BY 1"))
            .unwrap();
        let count = statement.column_count();
        let mut found = statement.query([]).unwrap();
        while let Some(row) = found.next().unwrap() {
            let values: Vec<_> = (0..count)
                .map(|column| format!("{:?}", row.get_ref(column).unwrap()))
                .collect();
            rows.push(format!("{table}: {}", values.join(" ")));
        }
    }
    rows
}

/// **A migration changes no record**, and the history then takes an approval
/// and passes the whole check. The build that wrote format 1 refuses it from
/// then on as newer.
#[test]
fn a_history_of_format_1_is_migrated_whole() {
    let fixture = Fixture::new("migrated");
    let (vault, at) = (VaultName::new("notes").unwrap(), vault_root("/srv/notes"));
    let of = (&vault, &at);
    format_1::write(&fixture.path(), &fixture.id, of, None, &[5, 6, 7]).unwrap();
    assert_eq!(
        History::inspect_at_rest(&fixture.path(), &fixture.id),
        Ok(DurableStanding::Older { found: 1 })
    );
    let before = every_row(&fixture.path());
    assert_eq!(before.len(), 3 + 4 + 3 + 3 + 1 + 1, "{before:#?}");
    let mut history = fixture.open();
    assert!(history.pending().unwrap().is_empty());
    drop(history);
    assert_eq!(every_row(&fixture.path()), before);
    history = fixture.open();
    begin(&mut history);
    drop(history);
    let checked = History::check(&fixture.path(), &fixture.id, false).unwrap();
    assert_eq!(checked.standing, DurableStanding::Current);
    assert_eq!(
        norn_db::open_durable(&fixture.path(), &format_1::schema(), fixture.id.as_str())
            .unwrap_err(),
        DurableRefusal::Newer {
            found: 2,
            supported: 1
        }
    );
}

/// A time before 1970 and one past the column's range are stored, not
/// refused.
#[test]
fn any_clock_reading_is_a_time() {
    assert_eq!(milliseconds(UNIX_EPOCH), 0);
    assert_eq!(milliseconds(UNIX_EPOCH - Duration::from_millis(5)), -5);
}

/// What a history costs, on a release build and a disposable database.
///
/// ```sh
/// cargo test --release -p norn-store --lib -- --ignored --nocapture audit_cost_release_probe
/// ```
///
/// Each sample is checked for its commits and rows before its time counts.
#[test]
#[ignore = "a release-build measurement, run by hand"]
fn audit_cost_release_probe() {
    use std::time::Instant;

    fn report(label: &str, mut samples: Vec<Duration>) {
        samples.sort();
        let at = |share: usize| samples[(samples.len() - 1) * share / 100].as_secs_f64() * 1000.0;
        eprintln!(
            "{label}: n={} median {:.2} ms, p95 {:.2} ms",
            samples.len(),
            at(50),
            at(95)
        );
    }

    let created = (0..60)
        .map(|_| {
            let fixture = Fixture::new("probe-create");
            let start = Instant::now();
            let history = fixture.create();
            let took = start.elapsed();
            assert!(history.pending().unwrap().is_empty());
            took
        })
        .collect();
    report("create a history", created);

    for (count, samples) in [(1_usize, 300), (10, 300), (1_000, 40)] {
        let planned: Vec<Target> = (0..count)
            .map(|index| Target {
                path: document(&format!(
                    "projects/area-{:02}/note-{index:04}.md",
                    index % 40
                )),
                ..targets().remove(0)
            })
            .collect();
        let results = vec![TargetResult::Wrote; count];
        for full in [false, true] {
            let fixture = Fixture::new("probe-pair");
            let mut history = fixture.create();
            let size = |history: &History| -> i64 {
                history
                    .database
                    .connection()
                    .query_row(
                        "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size",
                        [],
                        |row| row.get(0),
                    )
                    .unwrap()
            };
            let empty = size(&history);
            let note = vec![b'x'; 4096];
            let mut took = Vec::new();
            for _ in 0..samples {
                let id = mint_record_id().unwrap();
                let (commits, rows) = (history.commits(), history.rows_changed());
                let mut text = |_| TargetText {
                    before: Some(note.clone()),
                    after: Some(note.clone()),
                };
                let capture = if full {
                    Capture::Full(&mut text)
                } else {
                    Capture::Metadata
                };
                let start = Instant::now();
                history
                    .begin(&change(&id, &root(), &planned), capture)
                    .unwrap();
                history
                    .finish(&id, &ending(Outcome::Complete, &results))
                    .unwrap();
                took.push(start.elapsed());
                let texts = if full { count } else { 0 };
                assert_eq!(history.commits() - commits, 2);
                assert_eq!(
                    history.rows_changed() - rows,
                    (3 + 2 * count + texts) as u64
                );
            }
            let level = if full {
                "full, 4 KiB notes"
            } else {
                "metadata"
            };
            report(
                &format!(
                    "begin and finish, {count} targets, {level}: 2 commits, {} rows, {} bytes a \
                     record",
                    3 + 2 * count + if full { count } else { 0 },
                    (size(&history) - empty) / samples
                ),
                took,
            );
        }
    }
}

/// A history holding each kind of entry a build writes.
fn of_every_kind(fixture: &Fixture) -> History {
    let mut history = fixture.create();
    begin(&mut history);
    let finished = begin(&mut history);
    let folder = FolderPath::new("archive").unwrap();
    let interrupted = Ending {
        cause: Some(
            &Cause::of(CauseKind::Io)
                .at(document("a.md"))
                .with_os_error(28),
        ),
        folders_made: std::slice::from_ref(&folder),
        folders_removed: std::slice::from_ref(&folder),
        ..ending(
            Outcome::Interrupted,
            &[TargetResult::Wrote, TargetResult::NotWritten],
        )
    };
    history.finish(&finished, &interrupted).unwrap();
    let unsure = begin(&mut history);
    history
        .finish(
            &unsure,
            &ending(Outcome::Unknown, &[TargetResult::Unknown; 2]),
        )
        .unwrap();
    let settled = begin(&mut history);
    history
        .settle(&settled, moment(20), &[Observed::Planned, Observed::Absent])
        .unwrap();
    let full = mint_record_id().unwrap();
    history
        .begin(
            &change(&full, &root(), &targets()),
            Capture::Full(&mut |_| TargetText::default()),
        )
        .unwrap();
    history
        .save_unwritten(
            &change(&mint_record_id().unwrap(), &root(), &targets()),
            Capture::Metadata,
            moment(3),
            Unwritten::Refused,
            &Cause::of(CauseKind::Drifted),
        )
        .unwrap();
    history.mark(moment(4), &RECOVERY).unwrap();
    history
}

/// **A check passes everything a build writes**, and finds a break of each
/// rule a reader relies on, though the database itself is sound.
#[test]
fn a_check_holds_a_history_to_what_its_readers_rely_on() {
    let fixture = Fixture::new("rules");
    let check = || History::check(&fixture.path(), &fixture.id, false);
    let history = of_every_kind(&fixture);
    assert!(!check().unwrap().log_missing);
    drop(history);
    assert_eq!(check().unwrap().standing, DurableStanding::Current);
    let good = std::fs::read(fixture.path()).unwrap();
    for broken in [
        "INSERT INTO entries (at_ms) VALUES (1)",
        "UPDATE entries SET facts = '[]' WHERE mark IS NOT NULL",
        "UPDATE entries SET mark = 'gap' WHERE mark IS NOT NULL",
        "UPDATE entries SET mark = 'recovery', facts = '{}'",
        "UPDATE sqlite_sequence SET seq = 1 WHERE name = 'entries'",
        "UPDATE records SET id = x'00' WHERE position = 1",
        "UPDATE records SET root = 'elsewhere' WHERE position = 1",
        "UPDATE records SET command = 'a value' WHERE position = 1",
        "UPDATE records SET detail = 'some' WHERE position = 1",
        "UPDATE records SET outcome = 'a value' WHERE position = 2",
        "UPDATE records SET outcome = 'pending' WHERE position = 2",
        "UPDATE records SET ended_ms = NULL WHERE position = 2",
        "UPDATE records SET cause = '{' WHERE position = 2",
        "UPDATE records SET folders_made = '{}' WHERE position = 2",
        // Shapes that hold, with what no reader can show inside them.
        "UPDATE records SET folders_removed = '[1]' WHERE position = 2",
        "UPDATE records SET skipped = '{\"boredom\": \"much\"}' WHERE position = 3",
        "UPDATE records SET observed_ms = 1 WHERE position = 3",
        "UPDATE records SET skipped = '7' WHERE position = 3",
        "UPDATE records SET approval = 'yes' WHERE position = 3",
        "UPDATE records SET build = CAST(x'ff' AS TEXT) WHERE position = 3",
        "DELETE FROM targets WHERE position = 1 AND ordinal = 0",
        "UPDATE targets SET path = '/etc/passwd' WHERE position = 1",
        "UPDATE targets SET before_hash = x'00' WHERE position = 1",
        "UPDATE targets SET result = 'wrote' WHERE position = 1",
        "UPDATE targets SET observed = NULL WHERE position = 4",
        "DELETE FROM texts",
        "UPDATE records SET detail = 'metadata' WHERE detail = 'full'",
        "PRAGMA foreign_keys = OFF; DELETE FROM targets WHERE position = 5",
        "UPDATE meta SET value = 'Not A Name' WHERE key = 'vault_name'",
        "DELETE FROM meta WHERE key = 'created_ms'",
    ] {
        let connection = Connection::open(fixture.path()).unwrap();
        connection.execute_batch(broken).unwrap();
        drop(connection);
        let found = check();
        assert!(
            matches!(found, Err(DurableRefusal::Damaged { .. })),
            "{broken}: {found:?}"
        );
        std::fs::write(fixture.path(), &good).unwrap();
    }
    // A word this build does not know is a later build's, not damage.
    let connection = Connection::open(fixture.path()).unwrap();
    connection
        .execute_batch(
            "UPDATE records SET approval = 'a2_AAAA' WHERE position = 3;
             UPDATE records SET command = 'tidy_up', skipped = '{\"boredom\": 1}';
             UPDATE records SET outcome = 'postponed' WHERE position = 2;
             UPDATE entries SET mark = 'renamed', facts = '{\"by\": 1}' WHERE mark IS NOT NULL",
        )
        .unwrap();
    drop(connection);
    assert!(check().is_ok());
}

/// **A history that replaced another says so in its first entry**, in the
/// commit that made it.
#[test]
fn a_replacing_history_begins_with_its_gap() {
    let fixture = Fixture::new("gap");
    let gap = Mark::Gap {
        earlier: mint_history_id().unwrap(),
        cause: AuditFault::Lost,
        files: "/data/audit/earlier".to_owned(),
        unsaved: Vec::new(),
    };
    let history = History::create_after_a_gap(
        &fixture.path(),
        &fixture.id,
        (&VaultName::new("notes").unwrap(), &vault_root("/srv/notes")),
        moment(0),
        &gap,
    )
    .unwrap();
    assert_eq!(history.commits(), 0, "the gap took a commit of its own");
    assert_eq!(only(&history, "entries", "mark").as_deref(), Some("gap"));
    drop(history);
    assert!(History::check(&fixture.path(), &fixture.id, false).is_ok());
    let files = History::files(&fixture.path()).unwrap();
    let stored = std::fs::read(fixture.path()).unwrap();
    assert_eq!(
        files,
        [HistoryFile {
            name: "history.sqlite3".to_owned(),
            bytes: stored.len() as u64,
            hash: ContentHash::from_sha256(Sha256::digest(&stored).into()),
        }]
    );
    std::fs::remove_dir_all(fixture.path().parent().unwrap()).unwrap();
    assert_eq!(History::files(&fixture.path()), Ok(Vec::new()));
}
