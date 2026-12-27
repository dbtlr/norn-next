//! The applier recording into a real audit history, with that history made to
//! fail at each point of a write. The process that dies there is the host
//! suite's (`tests/host/audit.rs`).

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use norn_config::ConfigDirs;
use norn_config::registry::{AuditDetail, VaultRoot};
use norn_store::audit::{Capture, Change, History, mint_record_id};
use norn_wire::{AuditFault, ChangeRecord, ErrorEnvelope, ResolvedPlan, RootIdentity, Verb};

use super::{Applier, Fixture, creating, editing, moving, path};
use crate::Registration;
use crate::applier::{ChangeRecorder, PlannedChange};
use crate::audit::{AuditHistories, JobRecorder};
use crate::lifecycle::ApplyProgress;

/// A fixture's vault, registered, and the histories of the host serving it.
struct Audited {
    fixture: Fixture,
    dirs: ConfigDirs,
    registration: Registration,
    histories: AuditHistories,
}

/// What a record says, in the words it is stored in.
#[derive(Debug, Eq, PartialEq)]
struct Record {
    outcome: String,
    cause: Option<String>,
    results: Vec<Option<String>>,
    observed: Vec<Option<String>>,
}

impl Audited {
    fn new(files: &[(&str, &str)]) -> Self {
        let fixture = Fixture::new(files);
        let base = fixture.vault.parent().unwrap();
        let dirs = ConfigDirs::new(base.join("config"), base.join("machine")).unwrap();
        let registration = Registration::new(
            super::vault().registered_name().clone(),
            VaultRoot::new(&fixture.vault).unwrap(),
        );
        norn_config::registry::mutate(&dirs, |registry| {
            registry.insert(registration.clone());
            Ok(())
        })
        .unwrap();
        Audited {
            histories: AuditHistories::new(dirs.clone()),
            fixture,
            dirs,
            registration,
        }
    }

    /// The host stops, and another takes its place.
    fn restarted(&mut self) {
        self.histories = AuditHistories::new(self.dirs.clone());
    }

    /// Apply `plan` with `at_the_last_look` run once its record is saved and
    /// before its first write, and answer as the host does.
    fn send(
        &mut self,
        plan: ResolvedPlan,
        at_the_last_look: &dyn Fn(),
    ) -> Result<ChangeRecord, ErrorEnvelope> {
        let progress = ApplyProgress::default();
        let fixture = &mut self.fixture;
        let vault = &fixture.vault;
        let look =
            |record: &norn_store::audit::PendingRecord| crate::applier::observed(record, vault);
        let recorder = JobRecorder::new(
            &self.histories,
            &self.registration,
            (Verb::Apply, "0.0.0+test", None),
            &progress,
            &look,
        );
        let links = fixture.links();
        let publishing = || {
            at_the_last_look();
            true
        };
        let outcome = Applier {
            anchor: &fixture.vault,
            root: fixture.root,
            exclusions: &fixture.exclusions,
            schema: &fixture.schema,
            shadows: &fixture.shadows,
            own_writes: &fixture.recorded,
            recorder: &recorder,
            publishing: &publishing,
            overtaken: &|| false,
            links: &links.index(),
            approving: None,
        }
        .apply(plan, &RefCell::new(&mut fixture.store));
        let report = progress.naming_the_record(outcome.into_wire().unwrap())?;
        match report {
            norn_wire::ApplyReport::Applied { record, .. } => Ok(record.unwrap()),
            other => panic!("{other:?}"),
        }
    }

    fn directory(&self) -> PathBuf {
        let history = norn_config::registry::read(&self.dirs)
            .unwrap()
            .audit(&self.registration.name)
            .unwrap()
            .history
            .expect("a history");
        self.dirs.history_dir(&history)
    }

    /// Every record, oldest first.
    fn records(&self) -> Vec<Record> {
        let norn_db::Attempt::Connected(connection) =
            norn_db::connect(&self.directory().join("history.sqlite3")).unwrap()
        else {
            panic!("the history does not open");
        };
        let targets = |position: i64, column: &str| -> Vec<Option<String>> {
            connection
                .prepare(&format!(
                    "SELECT {column} FROM targets WHERE position = ?1 ORDER BY ordinal"
                ))
                .unwrap()
                .query_map([position], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        connection
            .prepare(
                "SELECT position, outcome, json_extract(cause, '$.kind') FROM records
                  ORDER BY position",
            )
            .unwrap()
            .query_map([], |row| {
                let position = row.get(0)?;
                Ok(Record {
                    outcome: row.get(1)?,
                    cause: row.get(2)?,
                    results: targets(position, "result"),
                    observed: targets(position, "observed"),
                })
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn outcomes(&self) -> Vec<String> {
        self.records()
            .into_iter()
            .map(|record| record.outcome)
            .collect()
    }

    fn write(&self, at: &str, text: &str) {
        std::fs::write(self.fixture.vault.join(at), text).unwrap();
    }

    fn edit(&self, from: &str, to: &str) -> ResolvedPlan {
        self.fixture.plan(vec![editing("a.md", from, to)])
    }
}

/// Let the history take nothing, or take records again.
fn usable(directory: &std::path::Path, usable: bool) {
    let mode = if usable { 0o700 } else { 0o755 };
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// **An outcome the history cannot take hides no write.** The answer says
/// what was written and that its outcome is not recorded, the host keeps the
/// outcome while it runs, and the vault's next write is refused until it is
/// saved, though that write's own record could be.
#[test]
fn an_unsaved_outcome_is_kept_and_saved_before_the_next_write() {
    let mut audited = Audited::new(&[("a.md", "one\n")]);
    let plan = audited.edit("one", "two");
    audited.send(plan, &|| ()).unwrap();
    let directory = audited.directory();

    let plan = audited.edit("two", "three");
    let answered = audited
        .send(plan, &|| usable(&directory, false))
        .expect("the change was made");
    assert!(answered.id.is_some());
    assert_eq!(
        answered.unsaved.expect("said to be unsaved").cause,
        AuditFault::NotPermitted
    );
    assert_eq!(audited.fixture.read("a.md").as_deref(), Some("three\n"));

    // The next write cannot go ahead of it, and changes nothing.
    let mut forced = audited.edit("three", "four");
    forced.force = true;
    let refused = audited.send(forced.clone(), &|| ()).unwrap_err();
    assert_eq!(refused.code(), &norn_wire::ReasonCode::HostAuditUnavailable);
    assert_eq!(audited.fixture.read("a.md").as_deref(), Some("three\n"));
    usable(&directory, true);
    assert_eq!(audited.outcomes(), ["complete", "pending"]);

    // A detach of the vault in between loses nothing of it.
    audited.histories.rest(&audited.registration.name);
    audited.send(forced, &|| ()).unwrap();
    assert_eq!(audited.outcomes(), ["complete", "complete", "complete"]);
}

/// **A host that stops with an outcome unsaved leaves it unknown**, with what
/// each file held when the next host looked, whoever wrote it: the planned
/// bytes prove nothing.
#[test]
fn an_outcome_lost_with_its_host_is_unknown() {
    // What another writer does before the next host's first write, what is
    // seen then, and what that write finds in the file.
    type Case = (fn(&Audited), &'static str, &'static str);
    let cases: [Case; 3] = [
        (|_| (), "planned", "two"),
        (
            |audited| audited.write("a.md", "elsewhere\n"),
            "other",
            "elsewhere",
        ),
        (
            |audited| {
                audited.write("a.md", "one\n");
                audited.write("a.md", "two\n");
            },
            "planned",
            "two",
        ),
    ];
    for (meanwhile, seen, holds) in cases {
        let mut audited = Audited::new(&[("a.md", "zero\n")]);
        let plan = audited.edit("zero", "one");
        audited.send(plan, &|| ()).unwrap();
        let directory = audited.directory();
        let plan = audited.edit("one", "two");
        audited.send(plan, &|| usable(&directory, false)).unwrap();
        usable(&directory, true);
        audited.restarted();
        meanwhile(&audited);

        // Only a write settles it, and before the write itself.
        assert_eq!(audited.outcomes(), ["complete", "pending"]);
        let plan = audited.edit(holds, "three");
        audited.send(plan, &|| ()).unwrap();
        let records = audited.records();
        assert_eq!(
            records[1],
            Record {
                outcome: "unknown".into(),
                cause: None,
                results: vec![Some("unknown".into())],
                observed: vec![Some(seen.into())],
            }
        );
        assert_eq!(records[2].outcome, "complete");
    }
}

/// **A record that could not be begun is not left pending** where its commit
/// landed all the same: the host says that nothing was written.
#[test]
fn a_refused_beginning_that_landed_ends_as_failed() {
    let mut audited = Audited::new(&[("a.md", "one\n")]);
    let plan = audited.edit("one", "two");
    audited.send(plan, &|| ()).unwrap();
    let (history, _) = audited.histories.named(&audited.registration).unwrap();
    let id = mint_record_id().unwrap();
    let begin = |open: &mut History| {
        open.begin(
            &Change {
                id: &id,
                started: std::time::SystemTime::now(),
                command: Verb::Set,
                forced: false,
                root: &RootIdentity::from_device_and_inode(1, 2),
                build: "0.0.0+test",
                approval: None,
                skipped: &[],
                targets: &[],
            },
            Capture::Metadata,
        )
    };
    audited
        .histories
        .begin_that_lands_and_is_refused(&history, &id, begin);
    assert_eq!(audited.outcomes(), ["complete", "pending"]);
    let plan = audited.edit("two", "three");
    audited.send(plan, &|| ()).unwrap();
    assert_eq!(audited.outcomes(), ["complete", "failed", "complete"]);
}

/// **A record whose write is running is never settled**, by a recovery beside
/// it or by anything else of this host.
#[test]
fn a_running_write_is_not_settled() {
    let mut audited = Audited::new(&[("a.md", "one\n")]);
    let plan = audited.edit("one", "two");
    let looked = std::cell::Cell::new(false);
    let registration = audited.registration.clone();
    let progress = ApplyProgress::default();
    let fixture = &mut audited.fixture;
    let nothing = |_: &norn_store::audit::PendingRecord| panic!("a running write was settled");
    let recorder = JobRecorder::new(
        &audited.histories,
        &registration,
        (Verb::Set, "0.0.0+test", None),
        &progress,
        &nothing,
    );
    let publishing = || {
        let (history, _) = audited.histories.named(&registration).unwrap();
        audited.histories.catch_up(&history, &nothing).unwrap();
        looked.set(true);
        true
    };
    let links = fixture.links();
    Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &recorder,
        publishing: &publishing,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    }
    .apply(plan, &RefCell::new(&mut fixture.store));
    assert!(looked.get());
    drop(recorder);
    assert_eq!(audited.outcomes(), ["complete"]);
}

/// **A refusal is recorded when it can be, and stands either way**, saying
/// when it was not.
#[test]
fn a_refusal_that_cannot_be_saved_says_so() {
    let mut audited = Audited::new(&[("a.md", "one\n")]);
    let plan = audited.edit("one", "two");
    audited.write("a.md", "elsewhere\n");
    let refused = audited.send(plan.clone(), &|| ()).unwrap_err();
    let first = refused.record().expect("named").clone();
    assert!(first.id.is_some() && first.unsaved.is_none());
    assert_eq!(audited.records()[0].outcome, "refused");
    assert_eq!(audited.records()[0].cause.as_deref(), Some("drifted"));

    let directory = audited.directory();
    usable(&directory, false);
    let unsaved = audited.send(plan, &|| ()).unwrap_err();
    usable(&directory, true);
    let record = unsaved.record().expect("said").clone();
    assert_eq!(record.id, None);
    assert_eq!(record.unsaved.unwrap().cause, AuditFault::NotPermitted);
    // Everything but the record is the same answer.
    assert_eq!(
        unsaved.with_record(first.clone()),
        refused.with_record(first)
    );
    assert_eq!(audited.outcomes(), ["refused"]);
}

/// One end of a target's text.
type Text = Option<Vec<u8>>;

/// **The first write makes the history, and a full one stores whole texts**,
/// at the level in force when the write began.
#[test]
fn the_level_in_force_decides_what_a_write_stores() {
    let mut audited = Audited::new(&[("a.md", "one\n"), ("b.md", "moved\n")]);
    let texts = |audited: &Audited| -> Vec<(Text, Text)> {
        let norn_db::Attempt::Connected(connection) =
            norn_db::connect(&audited.directory().join("history.sqlite3")).unwrap()
        else {
            panic!("the history does not open");
        };
        connection
            .prepare("SELECT before, after FROM texts ORDER BY position, ordinal")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let level = |audited: &Audited, detail| {
        norn_config::registry::mutate(&audited.dirs, |registry| {
            let mut settings = registry.audit(&audited.registration.name).unwrap();
            settings.detail = detail;
            registry.set_audit(&audited.registration.name, settings);
            Ok(())
        })
        .unwrap();
    };
    let plan = audited.edit("one", "two");
    audited.send(plan, &|| ()).unwrap();
    assert_eq!(texts(&audited), []);

    level(&audited, AuditDetail::Full);
    let plan = audited.fixture.plan(vec![
        editing("a.md", "two", "three"),
        moving("b.md", "c.md"),
        creating("d.md", "new\n"),
    ]);
    audited.send(plan, &|| ()).unwrap();
    let some = |text: &str| Some(text.as_bytes().to_vec());
    let mut stored = texts(&audited);
    stored.sort();
    assert_eq!(
        stored,
        [
            (None, some("new\n")),
            (some("moved\n"), some("moved\n")),
            (some("two\n"), some("three\n")),
        ]
    );

    level(&audited, AuditDetail::Metadata);
    let plan = audited.edit("three", "four");
    audited.send(plan, &|| ()).unwrap();
    assert_eq!(texts(&audited).len(), 3);

    // Lowered after the check kept the text, and before the record was saved.
    level(&audited, AuditDetail::Full);
    let progress = ApplyProgress::default();
    let recorder = JobRecorder::new(
        &audited.histories,
        &audited.registration,
        (Verb::Set, "0.0.0+test", None),
        &progress,
        &|_| Vec::new(),
    );
    assert_eq!(recorder.detail(), AuditDetail::Full);
    level(&audited, AuditDetail::Metadata);
    let plan = audited.edit("four", "five");
    let change = PlannedChange::of(
        &plan,
        None,
        audited.fixture.root_identity(),
        &audited.fixture.schema,
    );
    recorder
        .begin(&change, Some(&mut |_| panic!("asked for text")))
        .unwrap();
    assert_eq!(texts(&audited).len(), 3);
}

/// **A registry file that gives the name another root records nothing**: the
/// history named there can be another vault's. Nothing is remembered against
/// it, so a corrected file is enough.
#[test]
fn a_registry_edited_behind_the_host_records_nothing() {
    let mut audited = Audited::new(&[("a.md", "one\n")]);
    let plan = audited.edit("one", "two");
    audited.send(plan, &|| ()).unwrap();
    let set_root = |audited: &Audited, root: &std::path::Path| {
        let mut entry = audited.registration.clone();
        entry.root = VaultRoot::new(root).unwrap();
        norn_config::registry::mutate(&audited.dirs, |registry| {
            registry.amend(entry);
            Ok(())
        })
        .unwrap();
    };
    set_root(&audited, std::path::Path::new("/srv/other"));
    let plan = audited.edit("two", "three");
    let refused = audited.send(plan.clone(), &|| ()).unwrap_err();
    assert!(refused.message().contains("is not known"), "{refused:?}");
    assert_eq!(audited.fixture.read("a.md").as_deref(), Some("two\n"));
    assert_eq!(audited.outcomes(), ["complete"]);
    let root = audited.fixture.vault.clone();
    set_root(&audited, &root);
    audited.send(plan, &|| ()).unwrap();
    assert_eq!(audited.outcomes(), ["complete", "complete"]);
}

/// Every target of a plan stopped part-way, as the history has it.
#[test]
fn an_interrupted_write_is_stored_with_its_results() {
    let mut audited = Audited::new(&[("a.md", "one\n"), ("b.md", "b\n")]);
    let plan = audited
        .fixture
        .plan(vec![moving("b.md", "c.md"), editing("a.md", "one", "two")]);
    let vault = audited.fixture.vault.clone();
    let refused = audited
        .send(plan, &|| {
            std::fs::write(vault.join("a.md"), "elsewhere\n").unwrap();
        })
        .unwrap_err();
    assert_eq!(refused.code(), &norn_wire::ReasonCode::VaultPlanInterrupted);
    assert!(refused.record().unwrap().unsaved.is_none());
    let records = audited.records();
    assert_eq!(records[0].outcome, "interrupted");
    assert_eq!(records[0].cause.as_deref(), Some("foreign_edit"));
    assert_eq!(
        records[0].results,
        [Some("not_written".into()), Some("wrote".into())]
    );
    assert!(vault.join("b.md").exists(), "{:?}", path("b.md"));
}
