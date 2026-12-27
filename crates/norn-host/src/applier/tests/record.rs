//! What the applier tells the audit history, held to the bytes on disk.

use std::cell::{Cell, RefCell};
use std::path::Path;

use norn_fs::{CaseSensitivity, PathNormalizer};
use norn_store::audit::{
    Cause, CauseKind, ChangeKind, DurableRefusal, Observed, Outcome, PendingRecord, Target,
    TargetResult, Unwritten, mint_record_id,
};
use norn_wire::{
    AuthoredValue, ContentHash, Operation, OperationKind, ResolvedPlan, RootIdentity, WriteTarget,
};

use super::*;
use crate::applier::record::TextOf;
use crate::applier::{ChangeEnding, ChangeRecorder, PlannedChange, observed};

fn hash_at(vault: &Path, at: &str) -> Option<ContentHash> {
    std::fs::read(vault.join(at))
        .ok()
        .map(|bytes| crate::planner::view::wire_hash(norn_fs::ContentHash::of(&bytes)))
}

impl Fixture {
    /// Hold the record of the apply that just answered `outcome` to the files
    /// as they stand, and to that answer.
    ///
    /// Every case of the applier's own suite runs through this, so each kind
    /// of write and each way of stopping is checked against real bytes.
    pub(in crate::applier) fn assert_the_record_is_true(&self, outcome: &ApplyOutcome) {
        // This switch publishes other bytes than the plan names, which no
        // record of the plan could be true of.
        #[cfg(feature = "induced-failure")]
        if std::env::var_os(super::super::recompose::unchecked::UNCHECKED_RECOMPOSITION).is_some() {
            return;
        }
        let told = self.tape.told.borrow();
        match told.last().expect("an apply is recorded") {
            Told::Began { .. } => panic!("a change was begun and never ended"),
            Told::Stopped { why, .. } => {
                assert!(
                    !matches!(
                        outcome,
                        ApplyOutcome::Applied(_) | ApplyOutcome::Interrupted(_)
                    ),
                    "recorded as {why:?}, and answered {outcome:?}"
                );
            }
            Told::Ended(ending) => {
                let Some(Told::Began { change, .. }) = told.get(told.len() - 2) else {
                    panic!("an ending follows its beginning");
                };
                self.assert_ending(change, ending, outcome);
            }
        }
    }

    fn assert_ending(
        &self,
        change: &[Target],
        ending: &crate::applier::ChangeEnding,
        outcome: &ApplyOutcome,
    ) {
        assert_eq!(change.len(), ending.results.len());
        let wrote = ending.results.contains(&TargetResult::Wrote);
        match ending.outcome {
            Outcome::Complete => assert!(wrote && matches!(outcome, ApplyOutcome::Applied(_))),
            Outcome::Unchanged => assert!(!wrote && matches!(outcome, ApplyOutcome::Applied(_))),
            Outcome::Interrupted => {
                assert!(wrote && matches!(outcome, ApplyOutcome::Interrupted(_)));
            }
            Outcome::Refused | Outcome::Failed => assert!(!wrote, "{ending:?}"),
            Outcome::Unknown => panic!("a running host knows its outcome"),
        }
        assert_eq!(
            ending.cause.is_none(),
            matches!(ending.outcome, Outcome::Complete | Outcome::Unchanged)
        );
        for (target, result) in change.iter().zip(&ending.results) {
            // The file a schema write lands at is the schema place's.
            if !matches!(result, TargetResult::Wrote | TargetResult::Already)
                || self.schema != SchemaPlace::default()
            {
                continue;
            }
            let refilled = |at: &DocumentPath| {
                change
                    .iter()
                    .any(|other| other.path == *at && other.after.is_some())
            };
            if target.change != ChangeKind::Delete || !refilled(&target.path) {
                assert_eq!(
                    hash_at(&self.vault, target.path.as_str()),
                    target.after,
                    "{target:?} is recorded as {result:?}"
                );
            }
            let left = ending.cause.as_ref().map_or(&[][..], |cause| &cause.left);
            if let Some(earlier) = &target.earlier_path
                && !refilled(earlier)
                && std::fs::read_dir(self.vault.join(earlier.as_str()).parent().unwrap()).is_ok_and(
                    |names| {
                        names.flatten().any(|name| {
                            earlier
                                .as_str()
                                .ends_with(name.file_name().to_str().unwrap())
                        })
                    },
                )
            {
                assert!(left.contains(earlier), "{earlier} still stands");
            }
        }
    }

    /// The last begun change and its ending.
    fn last_change(&self) -> (Vec<Target>, crate::applier::ChangeEnding) {
        let told = self.tape.told.borrow();
        match &told[told.len() - 2..] {
            [Told::Began { change, .. }, Told::Ended(ending)] => (change.clone(), ending.clone()),
            _ => panic!("the last change was not begun and ended"),
        }
    }

    fn applying<T>(
        &mut self,
        plan: ResolvedPlan,
        (overtaken, publishing): (&dyn Fn() -> bool, &dyn Fn() -> bool),
        then: impl FnOnce(ApplyOutcome) -> T,
    ) -> T {
        let links = self.links();
        let applier = Applier {
            anchor: &self.vault,
            root: self.root,
            exclusions: &self.exclusions,
            schema: &self.schema,
            shadows: &self.shadows,
            own_writes: &self.recorded,
            recorder: &self.tape,
            publishing,
            overtaken,
            links: &links.index(),
            approving: None,
        };
        then(applier.apply(plan, &RefCell::new(&mut self.store)))
    }
}

fn setting(at: &str, field: &str, value: &str) -> Operation {
    Operation::new(OperationKind::set_frontmatter(
        WriteTarget::path(path(at)),
        field,
        AuthoredValue::string(value),
    ))
}

/// One entry in short: its kind, its earlier path, its path and its fields.
fn told(targets: &[Target]) -> Vec<String> {
    targets
        .iter()
        .map(|target| {
            let earlier = target
                .earlier_path
                .as_ref()
                .map(|from| format!("{from} -> "));
            format!(
                "{} {}{} [{}]",
                target.change.as_str(),
                earlier.unwrap_or_default(),
                target.path,
                target.fields.join(",")
            )
        })
        .collect()
}

/// **One entry for each file, with both paths of a moved one**, the hash of
/// each end, and the names of the fields whose values changed: whatever way
/// the change was asked for, and no field set to the value it had.
#[test]
fn each_file_of_a_plan_is_one_entry() {
    let note = |status: &str| format!("---\nstatus: {status}\nowner: ann\n---\nbody\n");
    let mut fixture = Fixture::new(&[
        ("a.md", &note("open")),
        ("b.md", &note("open")),
        ("c.md", &note("open")),
        ("gone.md", &note("open")),
        ("text.md", &note("open")),
        ("same.md", &note("open")),
    ]);
    let plan = fixture.plan(vec![
        creating("new.md", &note("open")),
        moving("a.md", "folder/a.md"),
        moving("b.md", "folder/b.md"),
        setting("folder/b.md", "status", "done"),
        deleting("gone.md"),
        editing("text.md", "owner: ann", "lead: bob"),
        setting("same.md", "status", "open"),
        editing("c.md", "body", "text"),
    ]);
    applied(fixture.apply(plan));
    let (change, ending) = fixture.last_change();
    let mut entries = told(&change);
    entries.sort();
    assert_eq!(
        entries,
        [
            "create new.md [owner,status]",
            "delete gone.md []",
            "edit c.md []",
            "edit same.md []",
            "edit text.md [lead,owner]",
            "move a.md -> folder/a.md []",
            "move b.md -> folder/b.md [status]",
        ]
    );
    for (target, result) in change.iter().zip(&ending.results) {
        let expected = if target.path == path("same.md") {
            TargetResult::Already
        } else {
            TargetResult::Wrote
        };
        assert_eq!(*result, expected, "{}", target.path);
    }
    assert_eq!(ending.folders_made.len(), 1);
}

/// **A file a plan overwrites by moving another onto its name is not lost
/// from the record**: what went is an entry of its own, unless a move took it.
#[test]
fn a_name_filled_by_a_move_keeps_what_stood_there() {
    let mut fixture = Fixture::new(&[("a.md", "a\n"), ("b.md", "b\n"), ("c.md", "c\n")]);
    // `b` goes and `a` takes its name; then `c` takes the name `a` left.
    let plan = fixture.plan(vec![
        deleting("b.md"),
        moving("a.md", "b.md"),
        moving("c.md", "a.md"),
    ]);
    applied(fixture.apply(plan.clone()));
    let (change, _) = fixture.last_change();
    assert_eq!(
        told(&change),
        [
            "move c.md -> a.md []",
            "move a.md -> b.md []",
            "delete b.md []"
        ]
    );
    assert_eq!(change[2].before, plan.transitions[1].before.hash().cloned());
    assert_eq!(change[2].after, None);

    // Sent again, every target already stands.
    applied(fixture.apply(plan));
    let (_, ending) = fixture.last_change();
    assert_eq!(ending.outcome, Outcome::Unchanged);
    assert_eq!(ending.results, [TargetResult::Already; 3]);
}

/// **A case-only rename is one moved file** on a root that folds case.
#[test]
fn a_respell_is_one_entry() {
    let fixture = Fixture::new(&[("Note.md", "x\n")]);
    let mut plan = fixture.plan(vec![editing("Note.md", "x", "x")]);
    let hash = plan.transitions[0].before.clone();
    plan.operations = vec![moving("Note.md", "note.md")];
    plan.transitions = vec![
        norn_wire::Transition::new(
            path("Note.md"),
            hash.clone(),
            norn_wire::FileState::absent(),
        ),
        norn_wire::Transition::new(path("note.md"), norn_wire::FileState::absent(), hash),
    ];
    for sensitivity in [CaseSensitivity::Insensitive, CaseSensitivity::Sensitive] {
        let normalizer = PathNormalizer::for_sensitivity(sensitivity);
        let change = PlannedChange::of(
            &plan,
            Some(&normalizer),
            plan.root.clone(),
            &SchemaPlace::default(),
        );
        assert_eq!(told(&change.targets), ["move Note.md -> note.md []"]);
    }
}

/// **The change is on the disk before the last look at the files**, at which
/// none of them has changed yet, and its ending is saved after the last write.
#[test]
fn the_record_is_begun_before_the_last_look() {
    let mut fixture = Fixture::new(&[("a.md", "a\n")]);
    let mut plan = fixture.plan(vec![editing("a.md", "a", "b")]);
    // A plan that names a set of notes is asked about once more.
    plan.conditions.push(norn_wire::PlanCondition::match_set(
        norn_wire::PlanMatch::stem("a"),
        vec![path("a.md")],
    ));
    let (begun, vault) = (fixture.tape.begun.clone(), fixture.vault.clone());
    let looks = Cell::new(0);
    let look = || {
        assert!(begun.get(), "the last look came before the record");
        assert_eq!(std::fs::read(vault.join("a.md")).unwrap(), b"a\n");
        looks.set(looks.get() + 1);
    };
    let overtaken = || {
        look();
        false
    };
    let publishing = || {
        look();
        true
    };
    fixture.applying(plan, (&overtaken, &publishing), |outcome| {
        assert!(matches!(outcome, ApplyOutcome::Applied(_)), "{outcome:?}");
    });
    assert_eq!(looks.get(), 2);
    assert!(matches!(
        fixture.tape.told.borrow().as_slice(),
        [Told::Began { .. }, Told::Ended(_)]
    ));
}

/// **No record, no write**: a history that cannot take the change leaves the
/// vault, its control files and the shadow home as they stood, whatever force
/// the plan carries, and the answer says why.
#[test]
fn a_change_that_cannot_be_recorded_is_not_made() {
    let mut fixture = Fixture::new(&[("a.md", "a\n"), ("folder/b.md", "b\n")]);
    let mut documents = fixture.plan(vec![
        editing("a.md", "a", "b"),
        creating("made/c.md", "c\n"),
        deleting("folder/b.md"),
    ]);
    documents.force = true;
    let control = fixture.plan(vec![Operation::new(OperationKind::write_control_file(
        norn_wire::ControlFile::Schema,
        "version: 1\n",
    ))]);
    let before = fixture.tree();
    fixture.tape.refuses.set(true);
    for plan in [documents, control] {
        let refused = fixture.applying(
            plan,
            (&|| panic!("asked after a refusal"), &|| panic!("published")),
            |outcome| outcome,
        );
        let refused = refused.into_wire().unwrap().unwrap_err();
        assert_eq!(refused.code(), &norn_wire::ReasonCode::HostAuditUnavailable);
        assert!(refused.message().contains("free space"), "{refused:?}");
        assert_eq!(fixture.tree(), before);
        assert!(!fixture.vault.join(".norn").exists());
        assert!(fixture.shadows_left().is_empty());
        assert!(fixture.recorded.calls.borrow().is_empty());
    }
    fixture.tape.refuses.set(false);
    let again = fixture.plan(vec![editing("a.md", "a", "b")]);
    applied(fixture.apply(again));
}

/// Each way of stopping before the first write, as the record says it.
#[test]
fn every_way_of_writing_nothing_has_its_outcome() {
    let mut fixture = Fixture::new(&[("a.md", "a\n"), ("b.md", "b\n")]);
    let plan = fixture.plan(vec![editing("a.md", "a", "x"), editing("b.md", "b", "x")]);
    let stopped = |fixture: &Fixture| match fixture.tape.told.borrow().last().unwrap() {
        Told::Stopped { why, cause, .. } => (*why, cause.clone()),
        _ => panic!("the change was begun"),
    };

    // The caller went away, or the vault was torn down.
    fixture.applying(plan.clone(), (&|| false, &|| false), |outcome| {
        assert!(matches!(outcome, ApplyOutcome::StoodDown));
    });
    let (_, ending) = fixture.last_change();
    assert_eq!(ending.outcome, Outcome::Failed);
    assert_eq!(ending.cause, Some(Cause::of(CauseKind::Stopped)));
    assert_eq!(ending.results, [TargetResult::NotWritten; 2]);

    // Another writer, after the last look and before the first write.
    let vault = fixture.vault.clone();
    let edited = || {
        std::fs::write(vault.join("a.md"), "elsewhere\n").unwrap();
        true
    };
    let refused = fixture.applying(plan.clone(), (&|| false, &edited), |outcome| outcome);
    assert!(matches!(refused, ApplyOutcome::Refused(_)), "{refused:?}");
    let (_, ending) = fixture.last_change();
    assert_eq!(ending.outcome, Outcome::Refused);
    assert_eq!(
        ending.cause,
        Some(Cause::of(CauseKind::ForeignEdit).at(path("a.md")))
    );

    // The same edit, met by the check.
    fixture.apply(plan.clone());
    assert_eq!(
        stopped(&fixture),
        (
            Unwritten::Refused,
            Cause::of(CauseKind::Drifted).at(path("a.md"))
        )
    );

    let mut broken = plan.clone();
    broken.transitions.pop();
    fixture.apply(broken);
    assert_eq!(
        stopped(&fixture),
        (Unwritten::Refused, Cause::of(CauseKind::PlanInvalid))
    );

    let mut elsewhere = plan;
    elsewhere.root = RootIdentity::from_device_and_inode(1, 2);
    fixture.apply(elsewhere);
    assert_eq!(
        stopped(&fixture),
        (Unwritten::Refused, Cause::of(CauseKind::RootChanged))
    );
}

/// **An approved plan is a change from its match on**: one that another writer
/// stops before its files are staged is recorded as refused, and one that does
/// not match its approval is no change and leaves no record.
#[test]
fn an_approved_change_is_recorded_from_its_match_on() {
    let mut fixture = Fixture::new(&[("a.md", "a\n")]);
    let plan = fixture.plan(vec![editing("a.md", "a", "x")]);
    let vault = fixture.vault.clone();
    let mut approving = |matches: &crate::applier::Matches<'_>| {
        let accepted = std::cell::Cell::new(false);
        let links = fixture.links();
        let applier = Applier {
            anchor: &fixture.vault,
            root: fixture.root,
            exclusions: &fixture.exclusions,
            schema: &fixture.schema,
            shadows: &fixture.shadows,
            own_writes: &fixture.recorded,
            recorder: &fixture.tape,
            publishing: &|| true,
            overtaken: &|| false,
            links: &links.index(),
            approving: Some(crate::applier::Approving {
                matches,
                judged: None,
                accepted: &accepted,
            }),
        };
        let outcome = applier.apply(plan.clone(), &RefCell::new(&mut fixture.store));
        let told = fixture.tape.told.borrow_mut().drain(..).collect::<Vec<_>>();
        (outcome, accepted.get(), told)
    };

    let (outcome, accepted, told) = approving(&|_, forecast| Err(forecast));
    assert!(
        matches!(outcome, ApplyOutcome::Unapproved(_)),
        "{outcome:?}"
    );
    assert!(!accepted);
    assert!(told.is_empty());

    let (outcome, accepted, told) = approving(&|_, _| {
        std::fs::write(vault.join("a.md"), "elsewhere\n").unwrap();
        Ok(())
    });
    assert!(matches!(outcome, ApplyOutcome::Refused(_)), "{outcome:?}");
    assert!(accepted);
    assert!(matches!(
        told.as_slice(),
        [Told::Stopped {
            why: Unwritten::Refused,
            ..
        }]
    ));
    assert_eq!(std::fs::read(vault.join("a.md")).unwrap(), b"elsewhere\n");
}

/// **A change another writer stops part-way says which files it wrote**, and
/// which moved file still stands at its old path as well.
#[test]
fn a_change_stopped_part_way_says_what_it_wrote() {
    let mut fixture = Fixture::new(&[("a.md", "a\n"), ("b.md", "b\n")]);
    let plan = fixture.plan(vec![moving("a.md", "c.md"), editing("b.md", "b", "x")]);
    let vault = fixture.vault.clone();
    let edited = || {
        std::fs::write(vault.join("b.md"), "elsewhere\n").unwrap();
        true
    };
    let outcome = fixture.applying(plan, (&|| false, &edited), |outcome| outcome);
    assert!(
        matches!(outcome, ApplyOutcome::Interrupted(_)),
        "{outcome:?}"
    );
    fixture.assert_the_record_is_true(&outcome);
    let (change, ending) = fixture.last_change();
    assert_eq!(
        told(&change),
        ["edit b.md []", "move a.md -> c.md []"],
        "in the plan's order"
    );
    assert_eq!(
        ending.results,
        [TargetResult::NotWritten, TargetResult::Wrote]
    );
    assert_eq!(
        ending.cause,
        Some(
            Cause::of(CauseKind::ForeignEdit)
                .at(path("b.md"))
                .leaving(vec![path("a.md")])
        )
    );
}

/// **At `full`, each text is the one its hash names**, for every way a target
/// is staged: written, moved unread, moved and written, refilled and deleted.
/// Sent again, a text that is gone is left out and nothing else is.
#[test]
fn full_detail_keeps_each_text_its_hashes_name() {
    let mut fixture = Fixture::new(&[
        ("edit.md", "one\n"),
        ("carried.md", "two\n"),
        ("changed.md", "three\n"),
        ("gone.md", "four\n"),
        ("x.md", "five\n"),
        ("y.md", "six\n"),
    ]);
    fixture.tape.full.set(true);
    let plan = fixture.plan(vec![
        creating("new.md", "zero\n"),
        editing("edit.md", "one", "1"),
        moving("carried.md", "moved/carried.md"),
        moving("changed.md", "moved/changed.md"),
        editing("moved/changed.md", "three", "3"),
        deleting("gone.md"),
        deleting("y.md"),
        moving("x.md", "y.md"),
    ]);
    let agree = |fixture: &Fixture, resent: bool| {
        let told = fixture.tape.told.borrow();
        let Told::Began { change, texts } = &told[told.len() - 2] else {
            panic!("the change was not begun");
        };
        assert_eq!(change.len(), texts.len());
        for (target, text) in change.iter().zip(texts) {
            let hash = |text: &Option<Vec<u8>>| {
                text.as_ref()
                    .map(|text| crate::planner::view::wire_hash(norn_fs::ContentHash::of(text)))
            };
            assert_eq!(hash(&text.after), target.after, "{target:?}");
            if resent && target.before != target.after {
                assert_eq!(text.before, None, "{target:?}");
            } else {
                assert_eq!(hash(&text.before), target.before, "{target:?}");
            }
        }
    };
    applied(fixture.apply(plan.clone()));
    agree(&fixture, false);
    applied(fixture.apply(plan));
    agree(&fixture, true);
}

/// **At `full`, no text is stored that is not the one its hash names.** A
/// staging file another process rewrote in place stops the change, which is
/// recorded as failed with no text of that file.
#[test]
fn a_staging_file_rewritten_in_place_leaves_no_text() {
    struct Rewriting<'a>(&'a Tape, &'a Path);
    impl ChangeRecorder for Rewriting<'_> {
        fn detail(&self) -> norn_wire::AuditDetail {
            norn_wire::AuditDetail::Full
        }
        fn begin(
            &self,
            change: &PlannedChange,
            text: Option<TextOf<'_>>,
        ) -> Result<(), DurableRefusal> {
            let staged = std::fs::read_dir(self.1).unwrap().next().unwrap().unwrap();
            std::fs::write(staged.path(), "outside edit\n").unwrap();
            self.0.begin(change, text)
        }
        fn finish(&self, ending: ChangeEnding) {
            self.0.finish(ending);
        }
        fn stopped(&self, change: &PlannedChange, why: Unwritten, cause: &Cause) {
            self.0.stopped(change, why, cause);
        }
    }
    let mut fixture = Fixture::new(&[("before.md", "original\n")]);
    fixture.tape.full.set(true);
    let plan = fixture.plan(vec![moving("before.md", "after.md")]);
    let links = fixture.links();
    let applier = Applier {
        anchor: &fixture.vault,
        root: fixture.root,
        exclusions: &fixture.exclusions,
        schema: &fixture.schema,
        shadows: &fixture.shadows,
        own_writes: &fixture.recorded,
        recorder: &Rewriting(&fixture.tape, fixture.shadows.directory()),
        publishing: &|| true,
        overtaken: &|| false,
        links: &links.index(),
        approving: None,
    };
    let outcome = applier.apply(plan, &RefCell::new(&mut fixture.store));
    assert!(
        matches!(outcome, ApplyOutcome::WriteFailed { .. }),
        "{outcome:?}"
    );
    let source = std::fs::read(fixture.vault.join("before.md")).unwrap();
    assert_eq!(source, b"original\n");
    assert!(!fixture.vault.join("after.md").exists());
    let told = fixture.tape.told.borrow();
    let [Told::Began { texts, .. }, Told::Ended(ending)] = &told[..] else {
        panic!("the change was not begun and ended");
    };
    assert!(
        texts
            .iter()
            .all(|text| text.before.is_none() && text.after.is_none()),
        "{texts:?}"
    );
    assert_eq!(ending.outcome, Outcome::Failed);
}

/// The record a host that stopped left of `plan`, over the fixture's root.
fn left_pending(fixture: &Fixture, plan: &ResolvedPlan) -> PendingRecord {
    let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Sensitive);
    let change = PlannedChange::of(
        plan,
        Some(&normalizer),
        fixture.root_identity(),
        &fixture.schema,
    );
    PendingRecord {
        id: mint_record_id().unwrap(),
        root: change.root,
        targets: change.targets,
    }
}

/// **What a settling sees is what stands**, for each kind of change: before
/// it, after it, half-way, and after an edit of someone else's. Another root
/// is not read at all.
#[test]
fn a_settling_says_what_each_file_holds() {
    use Observed::{Absent, Earlier, Other, Planned, Unreadable};
    let files = [
        ("e.md", "e\n"),
        ("m.md", "m\n"),
        ("d.md", "d\n"),
        ("x.md", "x\n"),
        ("y.md", "y\n"),
    ];
    let mut fixture = Fixture::new(&files);
    let plan = fixture.plan(vec![
        creating("c.md", "c\n"),
        editing("e.md", "e", "E"),
        moving("m.md", "n.md"),
        deleting("d.md"),
        deleting("y.md"),
        moving("x.md", "y.md"),
    ]);
    let record = left_pending(&fixture, &plan);
    assert_eq!(
        told(&record.targets),
        [
            "create c.md []",
            "delete d.md []",
            "edit e.md []",
            "move m.md -> n.md []",
            "move x.md -> y.md []",
            "delete y.md []",
        ]
    );
    let sees = |fixture: &Fixture, record: &PendingRecord| observed(record, &fixture.vault);
    assert_eq!(sees(&fixture, &record), [Earlier; 6]);

    applied(fixture.apply(plan));
    assert_eq!(sees(&fixture, &record), [Planned; 6]);

    let vault = fixture.vault.clone();
    let write = |at: &str, text: &str| std::fs::write(vault.join(at), text).unwrap();
    std::fs::remove_file(vault.join("e.md")).unwrap();
    write("c.md", "someone else's\n");
    write("m.md", "m\n");
    write("d.md", "d\n");
    std::fs::remove_file(vault.join("y.md")).unwrap();
    std::fs::create_dir(vault.join("y.md")).unwrap();
    assert_eq!(
        sees(&fixture, &record),
        [Other, Earlier, Absent, Other, Other, Other]
    );

    let mut elsewhere = record.clone();
    elsewhere.root = RootIdentity::from_device_and_inode(1, 2);
    assert_eq!(sees(&fixture, &elsewhere), [Unreadable; 6]);
}

/// **A record names the schema file that was written**, not the role a plan
/// names it by, and a settling reads that file wherever the registration
/// reads its schema from by then.
#[test]
fn a_schema_write_is_recorded_at_the_file_it_lands_at() {
    let written = |mut fixture: Fixture, entry: &str, outside: Option<std::path::PathBuf>| {
        let plan = fixture.plan(vec![Operation::new(OperationKind::write_control_file(
            norn_wire::ControlFile::Schema,
            "version: 1\n# more\n",
        ))]);
        let record = left_pending(&fixture, &plan);
        let seen = |fixture: &Fixture| observed(&record, &fixture.vault);
        assert_eq!(seen(&fixture), [Observed::Earlier]);
        applied(fixture.apply(plan));
        let (change, _) = fixture.last_change();
        assert_eq!(told(&change), [entry]);
        assert_eq!(change[0].outside, outside);
        // The registration reads its schema from the default place since.
        fixture.schema = SchemaPlace::default();
        std::fs::create_dir_all(fixture.vault.join(".norn")).unwrap();
        std::fs::write(fixture.vault.join(".norn/schema.yaml"), "version: 1\n").unwrap();
        assert_eq!(seen(&fixture), [Observed::Planned]);
        fixture
    };

    // A schema file may be named as a note is, also where no note can be.
    for (folder, name) in [
        ("schemas", "notes.yaml"),
        ("schemas", "notes.md"),
        (".schemas", "notes.md"),
        (".norn", "rules.md"),
    ] {
        let mut fixture = Fixture::new(&[("a.md", "a\n")]);
        let folder_there = fixture.vault.join(folder);
        std::fs::create_dir(&folder_there).unwrap();
        std::fs::write(folder_there.join(name), "version: 1\n").unwrap();
        fixture.schema = SchemaPlace::InVault(format!("{folder}/{name}").into());
        written(fixture, &format!("edit {folder}/{name} []"), None);
    }

    let mut fixture = Fixture::new(&[("a.md", "a\n")]);
    let folder = fixture.vault.parent().unwrap().join("shared");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("schema.yaml"), "version: 1\n").unwrap();
    fixture.schema = SchemaPlace::Outside {
        folder: folder.clone(),
        name: "schema.yaml".into(),
        shadows: fixture.shadows.clone(),
    };
    written(
        fixture,
        "edit .norn/schema.yaml []",
        Some(folder.join("schema.yaml")),
    );
}

/// **A file a plan puts where a moved one stood is a new one**, and one it
/// puts where it deleted one says what differs from that.
#[test]
fn a_file_put_where_a_moved_one_stood_is_created() {
    let old = "---\nstatus: open\nowner: ann\n---\nold\n";
    let new = "---\nstatus: open\n---\nnew\n";
    let mut fixture = Fixture::new(&[("a.md", old), ("d.md", old)]);
    fixture.tape.full.set(true);
    let plan = fixture.plan(vec![
        moving("a.md", "b.md"),
        creating("a.md", new),
        deleting("d.md"),
        creating("d.md", new),
    ]);
    let record = left_pending(&fixture, &plan);
    assert_eq!(observed(&record, &fixture.vault), [Observed::Earlier; 3]);
    applied(fixture.apply(plan.clone()));
    assert_eq!(observed(&record, &fixture.vault), [Observed::Planned; 3]);
    let (change, _) = fixture.last_change();
    assert_eq!(
        told(&change),
        [
            "create a.md [status]",
            "move a.md -> b.md []",
            "edit d.md [owner]"
        ]
    );
    assert_eq!(change[0].before, None);
    applied(fixture.apply(plan));
    let (_, ending) = fixture.last_change();
    assert_eq!(ending.outcome, Outcome::Unchanged);
}
