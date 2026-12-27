//! **A repeated approved write, end to end** (`docs/approvals.md`, "After a
//! lost reply"): what the second call answers for each thing that can have
//! become of the first, held to the files on disk. A host that is killed inside
//! the first is `crates/norn/tests/serve_wire/repeats.rs`.

use std::path::Path;

use norn_testkit::process::Sandbox;
use norn_wire::{
    AnswerForm, ApplyMode, ApplyParams, ApplyReport, Approval, AuditFault, AuthoredPlan,
    AuthoredValue, DocumentEdit, EarlierAttempt, EditParams, ErrorDetail, ErrorEnvelope,
    FieldChange, FreshPlanning, InitParams, InitReport, Operation, OperationKind, PlanDocument,
    Predicate, ReasonCode, RecordedAttempt, ResolvedPlan, SchemaSource, SetParams, VaultAddress,
    WriteTarget,
};

use crate::approvals::{
    Answered, COMMANDS, NOTES, Send, Serving, command, gave, path, previewed, refusal, report,
    reviewed,
};
use crate::attach;
use crate::audit::{chmod, history_dir, records, settings};

fn already(report: &ApplyReport) -> &RecordedAttempt {
    let ApplyReport::AlreadyApplied { attempt, .. } = report else {
        panic!("a repeated call answered {report:?}");
    };
    attempt
}

/// What `refused` knows of an earlier call.
fn earlier(refused: &ErrorEnvelope) -> Option<&EarlierAttempt> {
    let ErrorDetail::ApprovalRefused { earlier, .. } = refused.detail() else {
        panic!("refused with {:?}", refused.detail());
    };
    earlier.as_deref()
}

/// The earlier call `refused` names a record of.
fn recorded(refused: &ErrorEnvelope) -> &RecordedAttempt {
    let Some(EarlierAttempt::Recorded { attempt, .. }) = earlier(refused) else {
        panic!("{refused:?}");
    };
    attempt
}

/// Each file of `attempt`, as its paths, its change and what became of it.
fn files(attempt: &RecordedAttempt) -> Vec<String> {
    let of = |file: &norn_wire::AttemptedFile| {
        let from = file.earlier_path.iter().map(|from| format!("{from} -> "));
        let word = |word: &Option<String>| word.clone().unwrap_or_else(|| "-".to_owned());
        format!(
            "{} {}{} {} {}",
            file.change,
            from.collect::<String>(),
            file.path,
            word(&file.result),
            word(&file.observed)
        )
    };
    attempt.files.iter().map(of).collect()
}

fn short(serving: &Serving, send: Send, approval: &Approval) -> Answered {
    let approval = Some(approval.clone());
    send(serving, ApplyMode::Apply, AnswerForm::Short, approval)
}

fn approval_of(serving: &Serving, send: Send) -> Approval {
    reviewed(send(serving, ApplyMode::Preview, AnswerForm::Short, None)).1
}

fn lookups(serving: &Serving) -> u64 {
    serving.host.evidence().approval_lookups
}

/// **For every command, a call sent again after the first finished is told so**,
/// with the record and every file, in either form. It writes nothing, saves no
/// record, and answers the same however often it is asked.
#[test]
fn a_finished_call_sent_again_is_already_applied() {
    std::thread::scope(|scope| {
        for (name, send) in COMMANDS {
            scope.spawn(move || {
                let serving = Serving::of(&format!("repeats-done-{name}"), NOTES);
                let approval = approval_of(&serving, *send);
                let ApplyReport::Written { wrote, record, .. } =
                    report(short(&serving, *send, &approval))
                else {
                    panic!("{name}: the first call lands");
                };
                let (landed, stored) = (serving.tree(), records(&serving.vault));
                for form in [AnswerForm::Short, AnswerForm::Full, AnswerForm::Short] {
                    let again = send(&serving, ApplyMode::Apply, form, Some(approval.clone()));
                    let again = report(again);
                    let attempt = already(&again);
                    assert_eq!(Some(&attempt.record), record.as_ref().unwrap().id.as_ref());
                    assert_eq!(attempt.outcome, "complete", "{name}");
                    let named = |at: &norn_wire::DocumentPath| {
                        let files = attempt.files.iter();
                        files
                            .filter(|file| {
                                file.path == *at || file.earlier_path.as_ref() == Some(at)
                            })
                            .count()
                    };
                    assert!(wrote.iter().all(|at| named(at) == 1), "{name}: {attempt:?}");
                    assert_eq!(serving.tree(), landed, "{name}: a repeated call wrote");
                    assert_eq!(records(&serving.vault), stored, "{name}");
                }
                let lines = files(already(&report(short(&serving, *send, &approval))));
                assert!(
                    lines.iter().all(|line| line.ends_with("wrote -")),
                    "{lines:?}"
                );
                if *name == "move" {
                    assert!(
                        lines.contains(&"move away/deep/c.md -> here/deep/c.md wrote -".to_owned()),
                        "{lines:?}"
                    );
                }
            });
        }
    });
}

/// **A repeated append adds its text once**, also where someone edited the
/// note since, whose edit stays.
#[test]
fn a_repeated_append_adds_the_text_once() {
    let serving = Serving::of("repeats-append", NOTES);
    let send: Send = |serving, mode, form, approval| {
        let edits = vec![DocumentEdit::append_to_section("Hub", "- one more\n")];
        let mut params = EditParams::new(serving.address(), mode, path("hub.md"), edits);
        params = params.answered(form);
        params.approve = approval;
        serving.host.edit(params)
    };
    let text = || std::fs::read_to_string(serving.vault.path().join("hub.md")).expect("the hub");
    let approval = approval_of(&serving, send);
    report(short(&serving, send, &approval));
    assert_eq!(text().matches("- one more").count(), 1);
    for _ in 0..2 {
        already(&report(short(&serving, send, &approval)));
        assert_eq!(text().matches("- one more").count(), 1);
    }
    let edited = format!("{}\nSomeone's own line.\n", text());
    serving.meanwhile(|serving| serving.write("hub.md", &edited));
    already(&report(short(&serving, send, &approval)));
    assert_eq!(text(), edited);
}

/// Add `text` under the hub's heading, which `edit` spells one of two ways.
fn append(
    serving: &Serving,
    (heading, text): (&str, &str),
    mode: ApplyMode,
    form: AnswerForm,
    approval: Option<&Approval>,
) -> Answered {
    let edits = vec![DocumentEdit::append_to_section(heading, text)];
    let mut params = EditParams::new(serving.address(), mode, path("hub.md"), edits);
    params = params.answered(form);
    params.approve = approval.cloned();
    serving.host.edit(params)
}

/// **An approval that is used answers for no other request.** The change asked
/// for is not made, so the call is refused, names the record of the first one
/// and offers a review. What is then approved is made, once.
#[test]
fn a_used_approval_answers_for_no_other_request() {
    let serving = Serving::of("repeats-other", NOTES);
    let text = || std::fs::read_to_string(serving.vault.path().join("hub.md")).expect("the hub");
    let monday = |mode, approval| {
        append(
            &serving,
            ("Hub", "- monday\n"),
            mode,
            AnswerForm::Short,
            approval,
        )
    };
    let tuesday = |form, approval| {
        append(
            &serving,
            ("Hub", "- tuesday\n"),
            ApplyMode::Apply,
            form,
            approval,
        )
    };
    let approval = reviewed(monday(ApplyMode::Preview, None)).1;
    report(monday(ApplyMode::Apply, Some(&approval)));
    let landed = serving.tree();
    let first = records(&serving.vault)[0].id.clone();
    let refused_by_the_first = |refused: &ErrorEnvelope| {
        let attempt = recorded(refused);
        assert_eq!(
            (attempt.record.as_str(), attempt.outcome.as_str()),
            (first.as_str(), "complete")
        );
        assert!(refused.message().contains("another request"), "{refused:?}");
        assert!(refused.message().contains(&first), "{refused:?}");
        assert_eq!(serving.tree(), landed);
        assert_eq!(records(&serving.vault).len(), 1);
    };
    // Every other command, and the same one with another text, in either form.
    for (_, send) in COMMANDS {
        refused_by_the_first(&refusal(short(&serving, *send, &approval)));
    }
    refused_by_the_first(&refusal(tuesday(AnswerForm::Full, Some(&approval))));
    let refused = refusal(tuesday(AnswerForm::Short, Some(&approval)));
    refused_by_the_first(&refused);
    let FreshPlanning::Review { review, .. } = gave(&refused) else {
        panic!("{refused:?}");
    };
    let fresh = review.approval.clone().expect("the change can be made");
    for _ in 0..2 {
        // The same call is still told apart from the other one, in either form.
        already(&report(monday(ApplyMode::Apply, Some(&approval))));
    }
    assert!(matches!(
        report(tuesday(AnswerForm::Short, Some(&fresh))),
        ApplyReport::Written { .. }
    ));
    for form in [AnswerForm::Short, AnswerForm::Full] {
        already(&report(tuesday(form, Some(&fresh))));
    }
    for line in ["- monday", "- tuesday"] {
        assert_eq!(text().matches(line).count(), 1);
    }
}

/// **A repair with its default threshold written out is the same request** as
/// one that leaves it to the default, whichever of the two was previewed.
#[test]
fn a_repair_that_spells_out_its_threshold_is_the_same_request() {
    use norn_wire::{Confidence, FindingKind, RepairParams};
    type Spelled = (bool, Option<AnswerForm>);
    let send = |serving: &Serving,
                (threshold, answer): Spelled,
                limit,
                mode,
                approval: Option<&Approval>| {
        let mut params = RepairParams::new(serving.address(), mode)
            .with_kinds([FindingKind::RequiredMissing])
            .with_limit(limit);
        params.threshold = threshold.then_some(Confidence::Derived);
        params.answer = answer;
        params.approve = approval.cloned();
        serving.host.repair(params)
    };
    let forms = [None, Some(AnswerForm::Short), Some(AnswerForm::Full)];
    let every: Vec<Spelled> = [false, true]
        .into_iter()
        .flat_map(|threshold| forms.map(|form| (threshold, form)))
        .collect();
    for (index, first) in every.iter().enumerate() {
        let serving = Serving::of(&format!("repeats-threshold-{index}"), NOTES);
        let approval = match report(send(&serving, *first, 10, ApplyMode::Preview, None)) {
            ApplyReport::Previewed { approval, .. } => approval,
            ApplyReport::Reviewed { review, .. } => review.approval,
            other => panic!("a preview answered {other:?}"),
        };
        let approval = approval.expect("the repair can be made");
        let apply =
            |spelled, limit| send(&serving, spelled, limit, ApplyMode::Apply, Some(&approval));
        report(apply(*first, 10));
        for again in &every {
            already(&report(apply(*again, 10)));
        }
        let other = refusal(apply(*first, 11));
        assert_eq!(recorded(&other).outcome, "complete");
    }
}

/// **A write that spells its change in another way than its preview is made
/// where its plan matches, and its repeat is refused with the record named.** The
/// approval was given to the other spelling, and only that one is told that its
/// change is already applied.
#[test]
fn a_repeat_of_a_write_spelled_in_another_way_names_its_record() {
    let serving = Serving::of("repeats-spelled", NOTES);
    // Both filters select the same notes, until the first call has written.
    let set = |filter: (&str, &str), mode, approval: Option<&Approval>| {
        let target = WriteTarget::matching([Predicate::equal_to(filter.0, filter.1)]);
        let field = FieldChange::set("stage", AuthoredValue::string("final"));
        let mut params = SetParams::new(serving.address(), mode, target, vec![field]);
        params = params.answered(AnswerForm::Short);
        params.approve = approval.cloned();
        serving.host.set(params)
    };
    let (previewed, sent) = (("type", "hub"), ("stage", "draft"));
    let approval = reviewed(set(previewed, ApplyMode::Preview, None)).1;
    assert!(matches!(
        report(set(sent, ApplyMode::Apply, Some(&approval))),
        ApplyReport::Written { .. }
    ));
    let landed = serving.tree();
    let refused = refusal(set(sent, ApplyMode::Apply, Some(&approval)));
    assert_eq!(recorded(&refused).outcome, "complete");
    already(&report(set(previewed, ApplyMode::Apply, Some(&approval))));
    assert_eq!(serving.tree(), landed);
}

/// **A call that never arrived is applied when it is sent**, and nothing is
/// looked for: not for it, not for a write without an approval, and not where
/// the plan could not be made against the vault.
#[test]
fn a_plan_that_matches_and_one_that_could_not_be_made_look_for_nothing() {
    let serving = Serving::of("repeats-no-lookup", NOTES);
    let set = command("set");
    let (plan, _) = previewed(set(&serving, ApplyMode::Preview, AnswerForm::Full, None));
    let approval = approval_of(&serving, set);
    assert!(matches!(
        report(short(&serving, set, &approval)),
        ApplyReport::Written { .. }
    ));
    report(command("edit")(
        &serving,
        ApplyMode::Apply,
        AnswerForm::Short,
        None,
    ));
    let elsewhere = ResolvedPlan {
        root: norn_wire::RootIdentity::from_device_and_inode(1, 2),
        ..plan
    };
    let params = ApplyParams::new(ApplyMode::Apply, PlanDocument::resolved(elsewhere));
    let refused = refusal(serving.host.apply(params.approving(approval.clone())));
    assert_eq!(refused.code(), &ReasonCode::VaultRootChanged);
    assert_eq!(lookups(&serving), 0);
    already(&report(short(&serving, set, &approval)));
    assert_eq!(lookups(&serving), 1);
}

/// The plan that edits a note in each of two folders.
fn two_folders(
    serving: &Serving,
    mode: ApplyMode,
    form: AnswerForm,
    approval: Option<Approval>,
) -> Answered {
    let edit = |at: &str| Operation::new(OperationKind::str_replace(path(at), "one", "two"));
    let plan = AuthoredPlan::new(serving.address(), vec![edit("a/one.md"), edit("b/one.md")]);
    let mut params = ApplyParams::new(mode, PlanDocument::operations(plan)).answered(form);
    params.approve = approval;
    serving.host.apply(params)
}

const FOLDERS: &[(&str, &str)] = &[("a/one.md", "one\n"), ("b/one.md", "one\n")];

/// **A call that stopped part-way is named with what became of each file**, and
/// what planning again gives. Nothing more is written until that is approved.
#[test]
fn a_call_that_stopped_part_way_says_what_became_of_each_file() {
    let serving = Serving::of("repeats-interrupted", FOLDERS);
    let approval = approval_of(&serving, two_folders);
    // The second folder takes the staged file and refuses the write of it.
    chmod(&serving.vault.path().join("b"), 0o500);
    let stopped = refusal(short(&serving, two_folders, &approval));
    assert_eq!(stopped.code(), &ReasonCode::VaultPlanInterrupted);
    chmod(&serving.vault.path().join("b"), 0o700);
    let (left, stored) = (serving.tree(), records(&serving.vault));
    assert_eq!(left["a/one.md"].as_deref(), Some(&b"two\n"[..]));
    assert_eq!(left["b/one.md"].as_deref(), Some(&b"one\n"[..]));

    for _ in 0..2 {
        let refused = refusal(short(&serving, two_folders, &approval));
        let attempt = recorded(&refused);
        assert_eq!(attempt.outcome, "interrupted");
        assert_eq!(attempt.record.as_str(), stored[0].id);
        assert!(attempt.cause.is_some() && attempt.ended.is_some());
        assert_eq!(
            files(attempt),
            ["edit a/one.md wrote -", "edit b/one.md not_written -"]
        );
        assert!(refused.message().contains(attempt.record.as_str()));
        assert!(refused.record().is_none(), "this call has no record");
        assert_eq!(serving.tree(), left, "a repeated call wrote");
        assert_eq!(records(&serving.vault), stored);
    }
    // The notes return to what they were, so the first review fits again.
    serving.meanwhile(|serving| serving.write("a/one.md", "one\n"));
    assert!(matches!(
        report(short(&serving, two_folders, &approval)),
        ApplyReport::Written { .. }
    ));
    let again = report(short(&serving, two_folders, &approval));
    assert_eq!(already(&again).outcome, "complete");
}

/// **A call that wrote nothing counts as one that never ran.** Refused or
/// failed, its record is no earlier call: where the vault has changed the answer
/// is what planning gives now, and where it has not the change is made.
#[test]
fn a_call_that_wrote_nothing_is_not_an_earlier_call() {
    let serving = Serving::of("repeats-failed", FOLDERS);
    let approval = approval_of(&serving, two_folders);
    chmod(&serving.vault.path().join("a"), 0o500);
    let failed = refusal(short(&serving, two_folders, &approval));
    assert_eq!(failed.code(), &ReasonCode::VaultWriteFailed);
    chmod(&serving.vault.path().join("a"), 0o700);
    let stored = records(&serving.vault);
    assert_eq!((stored.len(), stored[0].outcome.as_str()), (1, "failed"));

    serving.meanwhile(|serving| serving.write("a/one.md", "one, and more\n"));
    let before = serving.tree();
    let refused = refusal(short(&serving, two_folders, &approval));
    assert!(
        matches!(gave(&refused), FreshPlanning::Review { review, .. } if review.approval.is_some())
    );
    assert_eq!(earlier(&refused), None);
    assert_eq!(serving.tree(), before);

    serving.meanwhile(|serving| serving.write("a/one.md", "one\n"));
    report(short(&serving, two_folders, &approval));
    assert_eq!(serving.tree()["b/one.md"].as_deref(), Some(&b"two\n"[..]));
}

/// Run `sql` on the vault's history beside the host.
fn in_the_history(serving: &Serving, sql: &str) {
    let file = history_dir(&serving.vault).join("history.sqlite3");
    let connection = norn_db::rusqlite::Connection::open(file).expect("the history opens");
    connection.execute_batch(sql).expect("the history takes it");
}

/// **Only a record under the root that stands now, and within the age limit,
/// answers.** Any other leaves what planning gives.
#[test]
fn an_old_record_and_one_of_another_root_do_not_answer() {
    let serving = Serving::of("repeats-old", NOTES);
    let set = command("set");
    let approval = approval_of(&serving, set);
    report(short(&serving, set, &approval));
    let nothing_known = || {
        let refused = refusal(short(&serving, set, &approval));
        assert!(matches!(gave(&refused), FreshPlanning::NothingToChange {}));
        assert_eq!(earlier(&refused), None);
    };
    in_the_history(&serving, "UPDATE entries SET at_ms = 1");
    already(&report(short(&serving, set, &approval)));
    let limit = |days: Option<i64>| {
        norn_config::registry::mutate(&serving.vault.dirs(), |registry| {
            let mut settings = registry.audit(serving.vault.name()).expect("an entry");
            settings.max_age_days = days.map(|days| norn_wire::AuditMaxAge::new(days).unwrap());
            registry.set_audit(serving.vault.name(), settings);
            Ok(())
        })
        .expect("the registry file");
    };
    limit(Some(1));
    nothing_known();
    limit(None);
    already(&report(short(&serving, set, &approval)));
    in_the_history(
        &serving,
        "UPDATE records SET root = '00000000000000010000000000000002'",
    );
    nothing_known();
}

/// **A history that cannot be read gives the refusal, and says that the first
/// call could not be checked**, with the history's own fault. The vault's files
/// stay as they are.
#[test]
fn a_history_that_cannot_be_read_says_so() {
    type Arrange = fn(&Path);
    let arrangements: [(&str, AuditFault, Arrange); 3] = [
        ("damaged", AuditFault::Damaged, |file| {
            std::fs::write(file, vec![b'x'; 8192]).unwrap();
        }),
        ("lost", AuditFault::Lost, |file| {
            std::fs::remove_file(file).unwrap()
        }),
        ("open", AuditFault::NotPermitted, |file| chmod(file, 0o644)),
    ];
    for (label, cause, arrange) in arrangements {
        let serving = Serving::of(&format!("repeats-history-{label}"), NOTES);
        let set = command("set");
        let approval = approval_of(&serving, set);
        report(short(&serving, set, &approval));
        let landed = serving.tree();
        // Between two hosts, so nothing answers from memory.
        let Serving {
            _sandbox,
            vault,
            host,
        } = serving;
        drop(host);
        arrange(&history_dir(&vault).join("history.sqlite3"));
        let host = vault.host();
        drop(attach::attach_and_wait(&host, vault.name()));
        let serving = Serving {
            _sandbox,
            vault,
            host,
        };
        let refused = refusal(short(&serving, set, &approval));
        assert!(matches!(gave(&refused), FreshPlanning::NothingToChange {}));
        let Some(EarlierAttempt::Unchecked {
            cause: found,
            detail,
            ..
        }) = earlier(&refused)
        else {
            panic!("{label}: {refused:?}");
        };
        assert_eq!(*found, Some(cause), "{label}: {detail}");
        assert!(
            refused.message().contains("could not be checked"),
            "{refused:?}"
        );
        assert_eq!(serving.tree(), landed, "{label}");
    }
}

/// **A record that cannot be settled is named, and never counts as a call that
/// did not run.** Its files may have been written. Once the history takes the
/// settlement, the same call is told what each file held.
#[test]
fn a_record_that_cannot_be_settled_is_named() {
    let serving = Serving::of("repeats-unsettled", NOTES);
    let set = command("set");
    let approval = approval_of(&serving, set);
    report(short(&serving, set, &approval));
    // What a host that stopped before it saved the outcome leaves.
    in_the_history(
        &serving,
        "UPDATE targets SET result = NULL;
         UPDATE records SET outcome = 'pending', ended_ms = NULL",
    );
    let id = records(&serving.vault)[0].id.clone();
    let landed = serving.tree();
    let file = history_dir(&serving.vault).join("history.sqlite3");
    let held = norn_db::rusqlite::Connection::open(file).expect("the history opens");
    held.execute_batch("BEGIN IMMEDIATE").expect("a writer");
    let refused = refusal(short(&serving, set, &approval));
    let Some(EarlierAttempt::Unchecked { record, cause, .. }) = earlier(&refused) else {
        panic!("{refused:?}");
    };
    assert_eq!(record.as_ref().map(|id| id.as_str()), Some(id.as_str()));
    assert_eq!(*cause, Some(AuditFault::Busy));
    held.execute_batch("ROLLBACK").expect("the writer ends");
    drop(held);

    let refused = refusal(short(&serving, set, &approval));
    let attempt = recorded(&refused);
    assert_eq!(
        (attempt.record.as_str(), attempt.outcome.as_str()),
        (id.as_str(), "unknown")
    );
    assert!(attempt.settled.is_some() && attempt.ended.is_none());
    let files = files(attempt);
    assert!(
        files.iter().all(|file| file.ends_with("unknown planned")),
        "{files:?}"
    );
    assert_eq!(serving.tree(), landed);
}

/// **An approval of another version is never told that nothing was written**,
/// since this build cannot look for it.
#[test]
fn an_approval_of_another_version_is_not_looked_for() {
    let serving = Serving::of("repeats-foreign", NOTES);
    let foreign = Approval::new("a2_AAAA").expect("another version's approval");
    let unchecked = || {
        let refused = refusal(short(&serving, command("set"), &foreign));
        assert!(
            matches!(
                earlier(&refused),
                Some(EarlierAttempt::Unchecked {
                    cause: None,
                    record: None,
                    ..
                })
            ),
            "{refused:?}"
        );
    };
    unchecked();
    assert_eq!(settings(&serving.vault).history, None);
    report(command("edit")(
        &serving,
        ApplyMode::Apply,
        AnswerForm::Short,
        None,
    ));
    unchecked();
}

/// **An approved write is no change until its plan matches**, so one that does
/// not match makes no history for a vault that has none.
#[test]
fn an_approval_that_does_not_match_makes_no_history() {
    let serving = Serving::of("repeats-no-history", NOTES);
    let set = command("set");
    let approval = approval_of(&serving, set);
    serving.meanwhile(|serving| serving.write("new.md", "---\ntype: hub\n---\n"));
    let refused = refusal(short(&serving, set, &approval));
    assert_eq!(earlier(&refused), None);
    assert_eq!(settings(&serving.vault).history, None);
    let FreshPlanning::Review { review, .. } = gave(&refused) else {
        panic!("{refused:?}");
    };
    let fresh = review.approval.clone().expect("the change can be made");
    report(short(&serving, set, &fresh));
    assert_eq!(records(&serving.vault).len(), 1);
}

/// **A history that says it may lack records says so of the first call**, whose
/// record may be one of them. A write goes on as before.
#[test]
fn a_history_that_may_lack_the_record_says_so() {
    let serving = Serving::of("repeats-restored", NOTES);
    let set = command("set");
    let approval = approval_of(&serving, set);
    report(short(&serving, set, &approval));
    in_the_history(
        &serving,
        "DELETE FROM entries;
         INSERT INTO entries (at_ms, mark, facts)
           VALUES (unixepoch() * 1000, 'recovery', '{\"cause\":\"damaged\"}')",
    );
    let refused = refusal(short(&serving, set, &approval));
    let Some(EarlierAttempt::Unchecked {
        record: None,
        cause: None,
        detail,
        ..
    }) = earlier(&refused)
    else {
        panic!("{refused:?}");
    };
    assert!(detail.contains("may lack records"), "{detail}");
    report(command("edit")(
        &serving,
        ApplyMode::Apply,
        AnswerForm::Short,
        None,
    ));
}

/// **A log that an open finds gone says so of the first call**, from the first
/// lookup on and before any recovery. A record that is still there answers, and
/// after a recovery its mark says the same.
#[test]
fn a_history_whose_log_is_gone_says_so() {
    let mut serving = Serving::of("repeats-log-gone", NOTES);
    let set = command("set");
    let kept = approval_of(&serving, set);
    report(short(&serving, set, &kept));
    let history = settings(&serving.vault).history.expect("a history");
    let directory = serving.vault.dirs().history_dir(&history);
    let file = directory.join("history.sqlite3");
    let restarted = |mut serving: Serving, meanwhile: &dyn Fn()| {
        drop(serving.host);
        meanwhile();
        serving.host = serving.vault.host();
        drop(attach::attach_and_wait(&serving.host, serving.vault.name()));
        serving
    };
    let held = std::cell::RefCell::new(Vec::new());
    serving = restarted(serving, &|| {
        *held.borrow_mut() = std::fs::read(&file).expect("the history");
    });
    let send = |serving: &Serving, mode, approval| {
        append(
            serving,
            ("Hub", "- once\n"),
            mode,
            AnswerForm::Short,
            approval,
        )
    };
    let approval = reviewed(send(&serving, ApplyMode::Preview, None)).1;
    report(send(&serving, ApplyMode::Apply, Some(&approval)));
    // What a power cut leaves that took the log and the record in it.
    serving = restarted(serving, &|| {
        std::fs::write(&file, &*held.borrow()).expect("the earlier database");
        let index = directory.join("history.sqlite3-shm");
        std::fs::write(&index, "left by a killed host").expect("the log's index");
        chmod(&index, 0o600);
    });
    let unchecked = |serving: &Serving, said: &str| {
        let refused = refusal(send(serving, ApplyMode::Apply, Some(&approval)));
        let Some(EarlierAttempt::Unchecked {
            record: None,
            cause: None,
            detail,
            ..
        }) = earlier(&refused)
        else {
            panic!("{refused:?}");
        };
        assert!(detail.contains(said), "{detail}");
    };
    for _ in 0..2 {
        unchecked(&serving, "log is gone");
        already(&report(short(&serving, set, &kept)));
    }
    crate::audit_recovery::recover(&serving.host, &serving.vault).expect("a recovery");
    unchecked(&serving, "may lack records");
    let hub = std::fs::read_to_string(serving.vault.path().join("hub.md")).expect("the hub");
    assert_eq!(hub.matches("- once").count(), 1);
}

/// **A direct write is not protected**: without an approval a repeat is a new
/// change, and its record holds none.
#[test]
fn a_repeated_write_without_an_approval_is_a_new_change() {
    let serving = Serving::of("repeats-direct", NOTES);
    let params = || {
        SetParams::new(
            serving.address(),
            ApplyMode::Apply,
            WriteTarget::path(path("hub.md")),
            vec![FieldChange::set("stage", AuthoredValue::string("final"))],
        )
    };
    report(serving.host.set(params()));
    let ApplyReport::Applied { .. } = report(serving.host.set(params())) else {
        panic!("a repeated direct write answers as a write");
    };
    assert_eq!(records(&serving.vault).len(), 2);
}

const STARTER: &str = ".norn/schema.yaml";

/// A vault with no schema, and the machine around it.
fn bare(label: &str) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault")).expect("the vault");
    std::fs::write(root.join("vault/a.md"), "---\nstatus: open\n---\n").expect("a note");
    let vault = attach::Vault::adopt(&root);
    (sandbox, vault)
}

fn init(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    approval: Option<&Approval>,
) -> Result<InitReport, ErrorEnvelope> {
    let address = VaultAddress::name(vault.name().clone());
    let mode = match approval {
        None => ApplyMode::Preview,
        Some(_) => ApplyMode::Apply,
    };
    let mut params = InitParams::new(address, mode).answered(AnswerForm::Short);
    params.approve = approval.cloned();
    host.init(&params)
}

fn scaffolded(report: InitReport) -> (ApplyReport, Option<ErrorEnvelope>) {
    let InitReport::Scaffolded {
        report,
        reload_refused,
        ..
    } = report
    else {
        panic!("an init answered {report:?}");
    };
    (*report, reload_refused)
}

fn starter_approval(host: &attach::ServingHost, vault: &attach::Vault) -> Approval {
    let (report, _) = scaffolded(init(host, vault, None).expect("a preview"));
    let ApplyReport::Reviewed { review, .. } = report else {
        panic!("a short preview answers a review");
    };
    review.approval.expect("a starter is approvable")
}

/// **A repeated init loads what the first wrote**, and says where the reload
/// is refused, as the first call would have. It writes no file of the vault.
#[test]
fn a_repeated_init_reloads_the_vault() {
    let (_sandbox, vault) = bare("repeats-init");
    let host = vault.host();
    drop(attach::attach_and_wait(&host, vault.name()));
    let approval = starter_approval(&host, &vault);
    let first = scaffolded(init(&host, &vault, Some(&approval)).expect("the starter lands"));
    assert!(matches!(first.0, ApplyReport::Written { .. }));
    let (again, refused) = scaffolded(init(&host, &vault, Some(&approval)).expect("told so"));
    assert_eq!(
        files(already(&again)),
        [format!("create {STARTER} wrote -")]
    );
    assert_eq!(
        attach::reload_refusal_once_settled(&host, vault.name(), refused),
        None
    );
    // A schema that does not load is refused by the reload, and only by it.
    let broken = "version: [\n";
    std::fs::write(vault.path().join(STARTER), broken).expect("a broken schema");
    let (again, refused) = scaffolded(init(&host, &vault, Some(&approval)).expect("told so"));
    already(&again);
    assert!(
        attach::reload_refusal_once_settled(&host, vault.name(), refused).is_some(),
        "the reload read a schema that does not parse"
    );
    assert_eq!(
        std::fs::read_to_string(vault.path().join(STARTER)).unwrap(),
        broken
    );
    assert_eq!(records(&vault).len(), 1);
}

/// **A registration that names a schema elsewhere by now does not hide the
/// first call.** An approved init asks its vault's history inside a job, as any
/// other does. One without an approval is answered before it.
#[test]
fn a_repeated_init_is_found_though_the_schema_lives_elsewhere_now() {
    let (sandbox, vault) = bare("repeats-init-elsewhere");
    let source = sandbox.work_dir().join("shared.yaml");
    std::fs::write(&source, "version: 1\n").expect("a schema");
    let elsewhere = || vault.host_reading_schema_from(SchemaSource::new(&source).unwrap());
    let approval = {
        let host = vault.host();
        drop(attach::attach_and_wait(&host, vault.name()));
        starter_approval(&host, &vault)
    };
    {
        // Nothing was written yet, so there is nothing to tell but that.
        let host = elsewhere();
        let refused = init(&host, &vault, Some(&approval)).expect_err("no starter is planned");
        assert!(matches!(gave(&refused), FreshPlanning::NothingToChange {}));
        assert_eq!(earlier(&refused), None);
        assert!(!vault.path().join(STARTER).exists());
        assert_eq!(
            settings(&vault).history,
            None,
            "a refused approval made a history"
        );
    }
    {
        let host = vault.host();
        drop(attach::attach_and_wait(&host, vault.name()));
        scaffolded(init(&host, &vault, Some(&approval)).expect("the starter lands"));
    }
    let history = settings(&vault).history;
    let host = elsewhere();
    let (again, _) = scaffolded(init(&host, &vault, Some(&approval)).expect("told so"));
    assert_eq!(
        files(already(&again)),
        [format!("create {STARTER} wrote -")]
    );
    assert_eq!(settings(&vault).history, history);
    assert!(matches!(
        init(&host, &vault, None).expect("an answer"),
        InitReport::SchemaElsewhere { .. }
    ));
}
