//! **Reviews and approvals, end to end**: a preview answers a review and an
//! approval, and a write that sends the approval back lands exactly that plan
//! or writes nothing. `docs/approvals.md` is the contract.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use norn_host::PendingApply;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    AnswerForm, ApplyMode, ApplyParams, ApplyReport, Approval, AuthorMatch, AuthoredPlan,
    AuthoredValue, DeleteParams, DocumentEdit, DocumentPath, EditParams, ErrorDetail,
    ErrorEnvelope, FieldChange, FindParams, FolderPath, FreshPlanning, MoveParams, MoveSubject,
    NewParams, Operation, OperationKind, PlanDocument, PlanFault, Predicate, ReasonCode,
    RepairParams, ResolutionTarget, ResolvedPlan, RewriteWikilinkParams, SetParams, VaultAddress,
    WriteTarget,
};
use serde_json::{Value, json};

use crate::attach;

/// A task lacks a `status` the rule fills, and `kind` is held to one value.
const SCHEMA: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: open}\n    one_of:\n      kind: {values: [good]}\n";

pub(crate) const NOTES: &[(&str, &str)] = &[
    (
        "hub.md",
        "---\ntype: hub\nstage: draft\n---\n# Hub\n\nThe draft.\n",
    ),
    (
        "one.md",
        "---\ntype: hub\nstage: draft\n---\nSee [[hub]] and [[gone]].\n",
    ),
    (
        "two.md",
        "---\ntype: other\n---\nSee [[hub]] and [[gone]].\n",
    ),
    ("three.md", "---\ntype: other\n---\n# Three\n"),
    ("tasks/a.md", "---\ntype: task\n---\n# A\n"),
    ("tasks/b.md", "---\ntype: task\n---\n# B\n"),
    ("away/deep/c.md", "# C\n"),
    ("near.md", "See [[c]].\n"),
];

pub(crate) struct Serving {
    pub(crate) _sandbox: Sandbox,
    pub(crate) vault: attach::Vault,
    pub(crate) host: attach::ServingHost,
}

pub(crate) type Answered = Result<PendingApply, ErrorEnvelope>;

impl Serving {
    pub(crate) fn of(label: &str, notes: &[(&str, &str)]) -> Self {
        let sandbox =
            Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
        let root = sandbox.work_dir().join("attached");
        std::fs::create_dir_all(root.join("vault/.norn")).expect("the control directory");
        std::fs::write(root.join("vault/.norn/schema.yaml"), SCHEMA).expect("the schema");
        let vault = attach::Vault::adopt(&root);
        let host = vault.host();
        let serving = Serving {
            _sandbox: sandbox,
            vault,
            host,
        };
        for (at, text) in notes {
            serving.write(at, text);
        }
        drop(attach::attach_and_wait(&serving.host, serving.vault.name()));
        serving
    }

    pub(crate) fn address(&self) -> VaultAddress {
        VaultAddress::name(self.vault.name().clone())
    }

    pub(crate) fn write(&self, at: &str, text: &str) {
        let at = self.vault.path().join(at);
        std::fs::create_dir_all(at.parent().expect("a folder")).expect("its folder");
        std::fs::write(at, text).expect("a note");
    }

    /// Make `change` to the vault from outside, and wait until the index holds
    /// what it did to a note.
    pub(crate) fn meanwhile(&self, change: impl FnOnce(&Self)) {
        let notes = || {
            let mut tree = self.tree();
            tree.retain(|at, held| held.is_some() && at.ends_with(".md"));
            tree
        };
        let generation = || {
            let request = FindParams::new(self.address()).with_limit(1);
            let found = self.host.find(&request).expect("a find answers");
            found.answer.reading.generation
        };
        let (stood, seen) = (notes(), generation());
        change(self);
        if notes() == stood {
            return;
        }
        wait_until(
            "the index to take the change in",
            attach::state_budget(Duration::from_secs(20)),
            || match generation() {
                now if now > seen => Observed::Met(()),
                now => Observed::pending(format!("the index stands at {now}")),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
    }

    /// Every file and folder of the vault, a folder holding `None`.
    pub(crate) fn tree(&self) -> BTreeMap<String, Option<Vec<u8>>> {
        fn walk(root: &Path, at: &Path, tree: &mut BTreeMap<String, Option<Vec<u8>>>) {
            for entry in std::fs::read_dir(at).expect("a folder lists") {
                let at = entry.expect("an entry").path();
                let name = at.strip_prefix(root).expect("beneath the root");
                let name = name.to_str().expect("a UTF-8 name").to_string();
                if at.is_dir() {
                    tree.insert(name, None);
                    walk(root, &at, tree);
                } else {
                    tree.insert(name, Some(std::fs::read(&at).expect("a file reads")));
                }
            }
        }
        let mut tree = BTreeMap::new();
        walk(self.vault.path(), self.vault.path(), &mut tree);
        tree
    }

    fn apply(&self, plan: ResolvedPlan) -> Answered {
        self.host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan),
        ))
    }
}

/// The request of one command, in `mode`, answered in `form` and carrying
/// `approval`.
pub(crate) type Send = fn(&Serving, ApplyMode, AnswerForm, Option<Approval>) -> Answered;

macro_rules! sending {
    ($serving:ident, $verb:ident, $mode:ident, $params:expr) => {
        |$serving: &Serving, $mode, form, approval| {
            let mut params = $params.answered(form);
            params.approve = approval;
            $serving.host.$verb(params)
        }
    };
}

pub(crate) fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).expect("a document path")
}

fn target(text: &str) -> ResolutionTarget {
    ResolutionTarget::new(text).expect("a target")
}

/// One request of each document command and of `repair`, over [`NOTES`].
pub(crate) const COMMANDS: &[(&str, Send)] = &[
    (
        "apply",
        sending!(serving, apply, mode, {
            let edit = OperationKind::replace_section(path("hub.md"), "Hub", "New.\n");
            let create = OperationKind::create_document(path("made/new.md"), "# New\n");
            let plan = AuthoredPlan::new(
                serving.address(),
                vec![Operation::new(edit), Operation::new(create)],
            );
            ApplyParams::new(mode, PlanDocument::operations(plan))
        }),
    ),
    (
        "set",
        sending!(serving, set, mode, {
            SetParams::new(
                serving.address(),
                mode,
                WriteTarget::matching([Predicate::equal_to("type", "hub")]),
                vec![FieldChange::set("stage", AuthoredValue::string("final"))],
            )
        }),
    ),
    (
        "edit",
        sending!(serving, edit, mode, {
            let edits = vec![DocumentEdit::str_replace("The draft.", "The text.")];
            EditParams::new(serving.address(), mode, path("hub.md"), edits)
        }),
    ),
    (
        "new",
        sending!(serving, new_document, mode, {
            let text = "---\ntype: task\n---\n# D\n";
            NewParams::new(serving.address(), mode, path("tasks/d.md"), text)
        }),
    ),
    (
        "move",
        sending!(serving, move_path, mode, {
            let folder = |at: &str| FolderPath::new(at).expect("a folder");
            let subject = MoveSubject::folder(folder("away"), folder("here"));
            MoveParams::new(serving.address(), mode, subject)
        }),
    ),
    (
        "delete",
        sending!(serving, delete, mode, {
            DeleteParams::new(serving.address(), mode, path("hub.md")).rewriting_to(target("three"))
        }),
    ),
    (
        "rewrite_wikilink",
        sending!(serving, rewrite_wikilink, mode, {
            RewriteWikilinkParams::new(serving.address(), mode, target("gone"), target("three"))
        }),
    ),
    (
        "repair",
        sending!(serving, repair, mode, {
            RepairParams::new(serving.address(), mode)
        }),
    ),
];

pub(crate) fn command(name: &str) -> Send {
    let (_, send) = COMMANDS
        .iter()
        .find(|(held, _)| *held == name)
        .expect("a command");
    *send
}

pub(crate) fn report(answered: Answered) -> ApplyReport {
    answered
        .expect("the request is answered")
        .wait()
        .expect("the request answers a report")
        .report
}

pub(crate) fn refusal(answered: Answered) -> ErrorEnvelope {
    match answered {
        Ok(pending) => pending.wait().expect_err("the request is refused"),
        Err(refusal) => refusal,
    }
}

/// The plan and approval of a full preview.
pub(crate) fn previewed(answered: Answered) -> (ResolvedPlan, Approval) {
    let ApplyReport::Previewed { plan, approval, .. } = report(answered) else {
        panic!("a full preview answers a plan");
    };
    (plan, approval.expect("a preview is approvable"))
}

/// A short preview as the wire writes it, and its approval.
pub(crate) fn reviewed(answered: Answered) -> (Value, Approval) {
    let ApplyReport::Reviewed { review, .. } = report(answered) else {
        panic!("a short preview answers a review");
    };
    let approval = review.approval.clone().expect("a review is approvable");
    (serde_json::to_value(review).expect("JSON"), approval)
}

/// What the fresh planning gave, where an approval was refused.
pub(crate) fn gave(refusal: &ErrorEnvelope) -> &FreshPlanning {
    let ErrorDetail::ApprovalRefused { fresh, .. } = refusal.detail() else {
        panic!("refused with {:?}", refusal.detail());
    };
    fresh
}

/// **For every document command and `repair`, an approved write leaves the
/// files that applying the full plan leaves**, whichever form its preview took,
/// and each preview's approval is its own.
#[test]
fn an_approved_write_leaves_what_applying_the_full_plan_leaves() {
    let by_plan = |name: &str, send: Send| {
        let serving = Serving::of(&format!("approvals-plan-{name}"), NOTES);
        let before = serving.tree();
        let (plan, _) = previewed(send(&serving, ApplyMode::Preview, AnswerForm::Full, None));
        assert_eq!(serving.tree(), before, "{name}: a preview wrote");
        report(serving.apply(plan));
        (before, serving.tree())
    };
    for (name, send) in COMMANDS {
        let (before, expected) = by_plan(name, *send);
        assert_ne!(before, expected, "{name} changes nothing");
        let serving = Serving::of(&format!("approvals-{name}"), NOTES);
        let (_, first) = previewed(send(&serving, ApplyMode::Preview, AnswerForm::Full, None));
        let (_, second) = reviewed(send(&serving, ApplyMode::Preview, AnswerForm::Short, None));
        assert_ne!(first, second, "{name}: two previews gave one approval");
        assert_eq!(
            first.digest(),
            second.digest(),
            "{name}: one plan, two digests"
        );
        let landed = report(send(
            &serving,
            ApplyMode::Apply,
            AnswerForm::Short,
            Some(first),
        ));
        assert!(matches!(landed, ApplyReport::Written { .. }), "{name}");
        assert_eq!(serving.tree(), expected, "{name}");
    }
}

/// **An approval outlives the host that gave it.**
#[test]
fn an_approval_works_after_a_host_restart() {
    let Serving {
        _sandbox,
        vault,
        host,
    } = Serving::of("approvals-restart", NOTES);
    let mut serving = Serving {
        _sandbox,
        vault,
        host,
    };
    let send = command("set");
    let (_, approval) = reviewed(send(&serving, ApplyMode::Preview, AnswerForm::Short, None));
    let restarted = {
        let Serving {
            _sandbox,
            vault,
            host,
        } = serving;
        drop(host);
        serving = Serving {
            host: vault.host(),
            _sandbox,
            vault,
        };
        &serving
    };
    drop(attach::attach_and_wait(
        &restarted.host,
        restarted.vault.name(),
    ));
    report(send(
        restarted,
        ApplyMode::Apply,
        AnswerForm::Full,
        Some(approval),
    ));
}

/// **Every difference in the plan or the forecast refuses and writes
/// nothing**, the answer holding the fresh plan with an approval that then
/// lands, or the refusal the planning ends in now.
#[test]
fn a_plan_that_differs_in_any_way_refuses_and_writes_nothing() {
    enum Now {
        Plans,
        Refuses(ReasonCode),
    }
    type Meanwhile = fn(&Serving);
    let cases: &[(&str, &str, Meanwhile, Now)] = &[
        (
            "an edit elsewhere in a touched note",
            "edit",
            |serving| {
                let text = "---\ntype: hub\nstage: draft\n---\n# Hub\n\nThe draft.\n\nMore.\n";
                serving.write("hub.md", text);
            },
            Now::Plans,
        ),
        (
            "a note that joins the selection",
            "set",
            |serving| serving.write("joins.md", "---\ntype: hub\n---\n"),
            Now::Plans,
        ),
        (
            "a note that leaves the selection",
            "set",
            |serving| serving.write("one.md", "---\ntype: other\n---\nSee [[hub]].\n"),
            Now::Plans,
        ),
        (
            "a new link that names the note removed",
            "delete",
            |serving| serving.write("later.md", "See [[hub]].\n"),
            Now::Plans,
        ),
        (
            "a link that resolves differently",
            "move",
            |serving| serving.write("else/c.md", "# Another C\n"),
            Now::Plans,
        ),
        (
            "a file a folder move would leave behind",
            "move",
            |serving| serving.write("away/deep/picture.png", "x"),
            Now::Plans,
        ),
        (
            "a folder to be made that now stands",
            "move",
            |serving| std::fs::create_dir(serving.vault.path().join("here")).expect("a folder"),
            Now::Plans,
        ),
        (
            "a text that is gone",
            "edit",
            |serving| serving.write("hub.md", "# Hub\n"),
            Now::Refuses(ReasonCode::VaultPlanRefused),
        ),
        (
            "a finding that joins a repair",
            "repair",
            |serving| serving.write("tasks/e.md", "---\ntype: task\n---\n# E\n"),
            Now::Plans,
        ),
    ];
    for (at, (case, name, meanwhile, now)) in cases.iter().enumerate() {
        let send = command(name);
        let serving = Serving::of(&format!("approvals-differs-{at}"), NOTES);
        let (_, approval) = reviewed(send(&serving, ApplyMode::Preview, AnswerForm::Short, None));
        serving.meanwhile(meanwhile);
        let before = serving.tree();
        let refused = refusal(send(
            &serving,
            ApplyMode::Apply,
            AnswerForm::Short,
            Some(approval),
        ));
        assert_eq!(refused.code(), &ReasonCode::VaultApprovalRefused, "{case}");
        assert_eq!(refused.record(), None, "{case}: a planning left a record");
        assert_eq!(serving.tree(), before, "{case}: a refused approval wrote");
        match (now, gave(&refused)) {
            (Now::Plans, FreshPlanning::Review { review, .. }) => {
                let again = review.approval.clone();
                assert!(again.is_some(), "{case}: the fresh review has no approval");
                report(send(&serving, ApplyMode::Apply, AnswerForm::Full, again));
                assert_ne!(serving.tree(), before, "{case}: its approval wrote nothing");
            }
            (Now::Refuses(code), FreshPlanning::Refusal { refusal, .. }) => {
                assert_eq!(refusal.code(), code, "{case}");
                let detail = serde_json::to_value(refusal.detail()).expect("JSON");
                assert!(detail.get("plan").is_none(), "{case}: {detail}");
                assert!(
                    detail["review"].get("approval").is_none(),
                    "{case}: {detail}"
                );
            }
            (_, gave) => panic!("{case}: the fresh planning gave {gave:?}"),
        }
    }
}

/// **A folder swapped for a link to its twin refuses the approval**: planning
/// follows no link, so it ends in a refusal, with no record and nothing
/// written.
#[cfg(unix)]
#[test]
fn a_folder_swapped_for_a_link_refuses_the_approval() {
    let serving = Serving::of("approvals-swapped", NOTES);
    let send = |mode, approval: Option<Approval>| {
        let changes = vec![FieldChange::set("kind", AuthoredValue::string("good"))];
        let target = WriteTarget::path(path("tasks/a.md"));
        let mut params = SetParams::new(serving.address(), mode, target, changes)
            .answered(AnswerForm::Short)
            .with_force(true);
        params.approve = approval;
        serving.host.set(params)
    };
    let (_, approval) = reviewed(send(ApplyMode::Preview, None));
    let tasks = serving.vault.path().join("tasks");
    let aside = serving
        .vault
        .path()
        .parent()
        .expect("a parent")
        .join("aside");
    std::fs::rename(&tasks, &aside).expect("the folder moves aside");
    std::os::unix::fs::symlink(&aside, &tasks).expect("a link takes its place");
    let refused = refusal(send(ApplyMode::Apply, Some(approval)));
    assert!(
        matches!(gave(&refused), FreshPlanning::Refusal { .. }),
        "{refused:?}"
    );
    assert_eq!(refused.record(), None);
    assert_eq!(
        std::fs::read_to_string(aside.join("a.md")).expect("the note reads"),
        "---\ntype: task\n---\n# A\n"
    );
}

/// **An edit that leaves the plan and the forecast equal does not matter**,
/// though it changes what a repair says beside its plan.
#[test]
fn an_unrelated_edit_does_not_refuse() {
    for name in ["set", "delete", "repair"] {
        let send = command(name);
        let serving = Serving::of(&format!("approvals-unrelated-{name}"), NOTES);
        let (_, approval) = reviewed(send(&serving, ApplyMode::Preview, AnswerForm::Short, None));
        serving.meanwhile(|serving| {
            let text = "---\ntype: other\n---\n# Three\n\nSee [[nowhere]].\n";
            serving.write("three.md", text);
        });
        serving.meanwhile(|serving| serving.write("four.md", "# Four\n"));
        report(send(
            &serving,
            ApplyMode::Apply,
            AnswerForm::Short,
            Some(approval),
        ));
    }
}

/// **A second approved call is told that the change is made** where the first
/// made it, in either form, and an approval of another version, or of another
/// request, matches nothing.
#[test]
fn an_approval_stands_for_one_plan() {
    let serving = Serving::of("approvals-one-plan", NOTES);
    let set = command("set");
    let (_, approval) = reviewed(set(&serving, ApplyMode::Preview, AnswerForm::Short, None));
    let foreign = Approval::new("a2_AAAA").expect("another version's approval");
    let (_, other) = reviewed(command("edit")(
        &serving,
        ApplyMode::Preview,
        AnswerForm::Short,
        None,
    ));
    for wrong in [foreign, other] {
        let refused = refusal(set(
            &serving,
            ApplyMode::Apply,
            AnswerForm::Full,
            Some(wrong),
        ));
        assert!(
            matches!(gave(&refused), FreshPlanning::Plan { approval, .. } if approval.is_some()),
            "{refused:?}"
        );
    }
    report(set(
        &serving,
        ApplyMode::Apply,
        AnswerForm::Short,
        Some(approval.clone()),
    ));
    let landed = serving.tree();
    for form in [AnswerForm::Full, AnswerForm::Short] {
        let again = report(set(
            &serving,
            ApplyMode::Apply,
            form,
            Some(approval.clone()),
        ));
        assert!(
            matches!(again, ApplyReport::AlreadyApplied { .. }),
            "{again:?}"
        );
    }
    assert_eq!(serving.tree(), landed);
}

/// **A preview takes no approval**, for any command.
#[test]
fn a_preview_that_carries_an_approval_is_refused() {
    let serving = Serving::of("approvals-on-preview", NOTES);
    let (_, approval) = reviewed(command("set")(
        &serving,
        ApplyMode::Preview,
        AnswerForm::Short,
        None,
    ));
    for (name, send) in COMMANDS {
        let refused = refusal(send(
            &serving,
            ApplyMode::Preview,
            AnswerForm::Short,
            Some(approval.clone()),
        ));
        assert_eq!(
            refused.detail(),
            &ErrorDetail::plan_invalid(PlanFault::ApprovalOnPreview {}),
            "{name}"
        );
    }
}

/// **A resolved plan can be previewed and approved like a request**, and its
/// refusals keep the full plan even in a short answer, since its caller cannot
/// make the plan from the request.
#[test]
fn a_resolved_plan_is_approved_and_refused_in_full() {
    let serving = Serving::of("approvals-resolved", NOTES);
    let (plan, _) = previewed(command("set")(
        &serving,
        ApplyMode::Preview,
        AnswerForm::Full,
        None,
    ));
    let send = |mode, approval: Option<Approval>| {
        let mut params = ApplyParams::new(mode, PlanDocument::resolved(plan.clone()))
            .answered(AnswerForm::Short);
        params.approve = approval;
        serving.host.apply(params)
    };
    let (_, approval) = reviewed(send(ApplyMode::Preview, None));
    serving.write("one.md", "# Someone else's\n");
    for approval in [Some(approval), None] {
        let approved = approval.is_some();
        let refused = refusal(send(ApplyMode::Apply, approval));
        let inner = if approved {
            let FreshPlanning::Refusal { refusal, .. } = gave(&refused) else {
                panic!("the fresh planning gave {:?}", gave(&refused));
            };
            refusal
        } else {
            &refused
        };
        let ErrorDetail::PlanRefused { plan, review, .. } = inner.detail() else {
            panic!("refused with {:?}", inner.detail());
        };
        assert!(plan.is_some() && review.is_none(), "approved: {approved}");
    }

    serving.write("one.md", NOTES[1].1);
    let (_, approval) = reviewed(send(ApplyMode::Preview, None));
    let written = report(send(ApplyMode::Apply, Some(approval)));
    assert!(matches!(written, ApplyReport::Written { .. }));
}

/// **An approval is given only to a plan that could be written, and a plan that
/// matched is refused as any is.** A folder that a link replaced changes the
/// forecast, and the write kernel refuses the fresh plan: it is answered with
/// that refusal, no approval and no record. A folder standing where a note goes
/// leaves the plan and the forecast equal: the same refusal, record included,
/// that a write with no approval gets.
#[cfg(unix)]
#[test]
fn a_plan_the_write_kernel_refuses_gets_no_approval() {
    for linked in [true, false] {
        let serving = Serving::of(&format!("approvals-kernel-{linked}"), NOTES);
        let text = "# New\n";
        let create = NewParams::new(
            serving.address(),
            ApplyMode::Preview,
            path("away/new.md"),
            text,
        );
        let (plan, _) = previewed(serving.host.new_document(create));
        let send = |mode, approval: Option<Approval>| {
            let mut params = ApplyParams::new(mode, PlanDocument::resolved(plan.clone()))
                .answered(AnswerForm::Short);
            params.approve = approval;
            serving.host.apply(params)
        };
        let (_, approval) = reviewed(send(ApplyMode::Preview, None));
        let away = serving.vault.path().join("away");
        if linked {
            let aside = serving
                .vault
                .path()
                .parent()
                .expect("a parent")
                .join("aside");
            std::fs::rename(&away, &aside).expect("the folder moves aside");
            std::os::unix::fs::symlink(&aside, &away).expect("a link takes its place");
        } else {
            std::fs::create_dir(away.join("new.md")).expect("a folder takes the name");
        }
        let refused = refusal(send(ApplyMode::Apply, Some(approval)));
        if linked {
            let FreshPlanning::Refusal { refusal, .. } = gave(&refused) else {
                panic!("the fresh planning gave {:?}", gave(&refused));
            };
            assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused);
            assert_eq!(refused.record(), None);
        } else {
            let direct = refusal(send(ApplyMode::Apply, None));
            assert_eq!(refused.code(), &ReasonCode::VaultPlanRefused);
            assert_eq!(
                (refused.message(), refused.detail()),
                (direct.message(), direct.detail())
            );
            assert!(refused.record().is_some() && direct.record().is_some());
        }
    }
}

/// **A match set is judged after the approval's planning took in every
/// change**: a claimant saved after the review refuses.
#[test]
fn a_claimant_saved_after_the_review_refuses() {
    let serving = Serving::of("approvals-match-set", NOTES);
    let send = |mode, approval: Option<Approval>| {
        let condition = norn_wire::AuthorCondition::match_set(
            AuthorMatch::fields(vec![norn_wire::FieldEquals::new("type", "claim")]),
            Vec::new(),
        );
        let text = "---\ntype: claim\n---\n";
        let mut params = NewParams::new(serving.address(), mode, path("claim.md"), text)
            .with_conditions(vec![condition])
            .answered(AnswerForm::Short);
        params.approve = approval;
        serving.host.new_document(params)
    };
    let (_, approval) = reviewed(send(ApplyMode::Preview, None));
    serving.meanwhile(|serving| serving.write("first.md", "---\ntype: claim\n---\n"));
    let refused = refusal(send(ApplyMode::Apply, Some(approval)));
    assert!(
        matches!(gave(&refused), FreshPlanning::Refusal { .. }),
        "{refused:?}"
    );
    assert!(!serving.vault.path().join("claim.md").exists());
}

/// **A review states each change and each warning, and leaves out what the
/// request sent for a note**: a forced bulk write names each field with its
/// value and every note, and the violation with its rule.
#[test]
fn a_review_states_the_changes_and_the_warnings_of_a_forced_write() {
    let serving = Serving::of("approvals-forced", NOTES);
    let send = |mode, approval: Option<Approval>| {
        let mut params = SetParams::new(
            serving.address(),
            mode,
            WriteTarget::matching([Predicate::path("tasks/*")]),
            vec![
                FieldChange::set("status", AuthoredValue::string("open")),
                FieldChange::set("kind", AuthoredValue::string("wrong")),
            ],
        )
        .with_force(true)
        .answered(AnswerForm::Short);
        params.approve = approval;
        serving.host.set(params)
    };
    let (review, approval) = reviewed(send(ApplyMode::Preview, None));
    let both = json!(["tasks/a.md", "tasks/b.md"]);
    assert_eq!(
        review["changes"],
        json!([
            {"change":"set_frontmatter","field":"status","value":"open","paths":both},
            {"change":"set_frontmatter","field":"kind","value":"wrong","paths":both},
        ])
    );
    let [warning] = review["warnings"].as_array().expect("warnings").as_slice() else {
        panic!("one warning: {review}");
    };
    assert_eq!(warning["warning"], "schema_violation");
    assert_eq!(warning["kind"], "field/not-one-of");
    assert_eq!(warning["rules"], json!(["tasks"]));
    assert_eq!(warning["paths"], both);

    let written = report(send(ApplyMode::Apply, Some(approval)));
    let written = serde_json::to_value(written).expect("JSON");
    assert_eq!(written["outcome"], "written");
    assert_eq!(written["changeset"], "committed");
    assert_eq!(written["wrote"], both);
    assert_eq!(written["warnings"], review["warnings"]);
    assert!(written["record"]["id"].is_string(), "{written}");
}

/// **A folder move's review names every move, every rewritten link with its
/// holders, the folders and what it leaves behind**, and its short landing
/// tells the same warning.
#[test]
fn a_folder_moves_review_names_all_it_does() {
    let mut notes = NOTES.to_vec();
    notes.push(("far.md", "See [[away/deep/c]].\n"));
    notes.push(("away/deep/picture.png", "x"));
    let serving = Serving::of("approvals-folder", &notes);
    let send = command("move");
    let (review, approval) = reviewed(send(&serving, ApplyMode::Preview, AnswerForm::Short, None));
    assert_eq!(
        review["changes"],
        json!([
            {"change":"move_document","moves":[{"from":"away/deep/c.md","to":"here/deep/c.md"}]},
            {"change":"rewrite_link","syntax":"wikilink","from":"away/deep/c",
             "to":"here/deep/c","paths":["far.md"]},
        ])
    );
    assert_eq!(review["folders_made"], json!(["here", "here/deep"]));
    let left = json!([{"warning":"left_behind","files":["away/deep/picture.png"]}]);
    assert_eq!(review["warnings"], left);
    let written = report(send(
        &serving,
        ApplyMode::Apply,
        AnswerForm::Short,
        Some(approval),
    ));
    assert_eq!(
        serde_json::to_value(written).expect("JSON")["warnings"],
        left
    );
}

/// **A repair's review shows the values it writes and what it leaves**, and so
/// does its short landing, whether or not it was approved. A command that is no
/// repair has no such part.
#[test]
fn a_repair_tells_what_it_writes_and_what_it_leaves() {
    for approved in [true, false] {
        let serving = Serving::of(&format!("approvals-repair-{approved}"), NOTES);
        let send = command("repair");
        let (review, approval) =
            reviewed(send(&serving, ApplyMode::Preview, AnswerForm::Short, None));
        assert_eq!(
            review["changes"],
            json!([{"change":"set_frontmatter","field":"status","value":"open",
                    "paths":["tasks/a.md","tasks/b.md"],
                    "fixes":[{"confidence":"declared"}]}])
        );
        let left = &review["repair"];
        assert_eq!(left["remaining"], 0, "{review}");
        assert!(!left["skipped"].as_array().expect("skips").is_empty());
        let written = report(send(
            &serving,
            ApplyMode::Apply,
            AnswerForm::Short,
            approved.then_some(approval),
        ));
        let written = serde_json::to_value(written).expect("JSON");
        assert_eq!(written["wrote"], json!(["tasks/a.md", "tasks/b.md"]));
        assert_eq!(&written["repair"], left);
    }
}

/// **A repair's batch that writes nothing is not the end of the repair.** An
/// approval that fits no more has the next batch planned. Where that holds only
/// a finding the repair skips, it answers a review with the cursor to the rest.
#[test]
fn a_batch_with_nothing_to_fix_still_gives_the_cursor() {
    let fixable = "---\ntype: task\n---\n";
    let skipped = "---\ntype: task\nstatus: open\nkind: zzzzzzzz\n---\n";
    let notes = [
        ("tasks/a.md", fixable),
        ("tasks/b.md", skipped),
        ("tasks/c.md", fixable),
    ];
    let serving = Serving::of("approvals-repair-cursor", &notes);
    let send = |mode, approval: Option<Approval>| {
        let mut params = RepairParams::new(serving.address(), mode)
            .with_limit(1)
            .answered(AnswerForm::Short);
        params.approve = approval;
        serving.host.repair(params)
    };
    let [(_, sent), (_, unsent)] = [(); 2].map(|()| reviewed(send(ApplyMode::Preview, None)));
    report(send(ApplyMode::Apply, Some(sent)));
    let again = refusal(send(ApplyMode::Apply, Some(unsent)));
    let FreshPlanning::Review { review, .. } = gave(&again) else {
        panic!("the fresh planning gave {:?}", gave(&again));
    };
    let (now, _) = reviewed(send(ApplyMode::Preview, None));
    let told = serde_json::to_value(review).expect("JSON");
    assert!(now["repair"]["cursor"].is_string(), "{now}");
    assert_eq!(told["repair"], now["repair"]);
    assert!(review.approval.is_some());
}

/// **A note's review shows the default its rule filled**, and not the text sent.
#[test]
fn a_new_notes_review_shows_the_default_filled() {
    let serving = Serving::of("approvals-default", NOTES);
    let (review, _) = reviewed(command("new")(
        &serving,
        ApplyMode::Preview,
        AnswerForm::Short,
        None,
    ));
    assert_eq!(
        review["changes"],
        json!([{"change":"create_document","paths":["tasks/d.md"],"fields":{"status":"open"}}])
    );
}

/// **A schema outside the vault is named by its own file, and another file
/// there refuses the approval**, though both hold the same bytes and the plan
/// names one place in the vault for both.
#[test]
fn a_schema_write_is_approved_for_the_file_it_lands_in() {
    let sandbox = Sandbox::new(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "approvals-schema-file",
    )
    .expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault")).expect("the vault");
    let vault = attach::Vault::adopt(&root);
    let source = |name: &str| {
        let at = sandbox.work_dir().join(name);
        std::fs::write(&at, "version: 1\n").expect("a schema");
        at
    };
    let (first, second) = (source("first.yaml"), source("second.yaml"));
    let serving_from = |at: &Path| {
        let host = vault
            .host_reading_schema_from(norn_wire::SchemaSource::new(at).expect("a schema source"));
        drop(attach::attach_and_wait(&host, vault.name()));
        host
    };
    let params = |mode| {
        let write = OperationKind::write_control_file(
            norn_wire::ControlFile::Schema,
            "version: 1\nfields: {}\n",
        );
        let plan = AuthoredPlan::new(
            VaultAddress::name(vault.name().clone()),
            vec![Operation::new(write)],
        );
        ApplyParams::new(mode, PlanDocument::operations(plan)).answered(AnswerForm::Short)
    };
    let (review, approval) = {
        let host = serving_from(&first);
        reviewed(host.apply(params(ApplyMode::Preview)))
    };
    assert_eq!(
        review["changes"],
        json!([{"change":"write_control_file","file":"schema",
                "lands_in":first.to_str().expect("a UTF-8 path")}])
    );
    let approved = || params(ApplyMode::Apply).approving(approval.clone());
    {
        let host = serving_from(&second);
        let refused = refusal(host.apply(approved()));
        assert!(
            matches!(gave(&refused), FreshPlanning::Review { .. }),
            "{refused:?}"
        );
        assert_eq!(std::fs::read(&second).expect("reads"), b"version: 1\n");
    }
    report(serving_from(&first).apply(approved()));
    assert_eq!(
        std::fs::read(&first).expect("reads"),
        b"version: 1\nfields: {}\n"
    );
}

#[cfg(feature = "induced-failure")]
mod with_a_set_clock {
    use super::*;
    use norn_config::schema::LocalTimestamp;
    use norn_host::SetClock;
    use norn_wire::{NewSubject, OnDay, OperationId, ValueMap, Variables};

    const TEMPLATES: &str = "version: 1\ncreatable:\n  log:\n    target: \"log/{{seq}}.md\"\n    frontmatter_defaults:\n      at: \"{{time:HH:mm:ss.SSS Z}}\"\n    body: \"{{now}}\\n\"\ninbox:\n  target: \"inbox/{{seq}}.md\"\n";

    fn at(day: u8, hour: u8, millisecond: u16) -> LocalTimestamp {
        LocalTimestamp::new(2026, 10, day, hour, 30, 15, -330)
            .and_then(|reading| reading.with_millisecond(millisecond))
            .expect("a reading")
    }

    fn serving(label: &str) -> (Serving, SetClock) {
        serving_under(label, TEMPLATES)
    }

    fn serving_under(label: &str, schema: &str) -> (Serving, SetClock) {
        let sandbox =
            Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
        let root = sandbox.work_dir().join("attached");
        std::fs::create_dir_all(root.join("vault/.norn")).expect("the control directory");
        std::fs::write(root.join("vault/.norn/schema.yaml"), schema).expect("the schema");
        let vault = attach::Vault::adopt(&root);
        let clock = SetClock::at(at(1, 9, 45));
        let policy = norn_host::ProductionPolicy::new(64, 64).expect("a policy");
        let host = vault.host_composed(policy, |ops| ops.with_clock(clock.clone()));
        let serving = Serving {
            _sandbox: sandbox,
            vault,
            host,
        };
        serving.write("due.md", "---\ndue: 2026-10-01\n---\n");
        serving.write("later.md", "---\ndue: 2026-10-02\n---\n");
        drop(attach::attach_and_wait(&serving.host, serving.vault.name()));
        (serving, clock)
    }

    /// **Each of two notes a plan creates at one path is reviewed with its own
    /// fields**, also where planning orders the operations anew, and lands with
    /// them.
    #[test]
    fn two_notes_created_at_one_path_are_each_reviewed_as_they_land() {
        const OWNED: &str = "version: 1\nrules:\n  a:\n    match: {frontmatter: {kind: [a]}}\n    required:\n      owner: {default: alice}\n  b:\n    match: {frontmatter: {kind: [b]}}\n    required:\n      owner: {default: bob}\n";
        for (label, second, filled) in [
            ("defaults", "---\nkind: b\n---\ntwo\n", Some("bob")),
            ("sent", "---\nkind: c\nowner: carol\n---\ntwo\n", None),
        ] {
            let (serving, _) = serving_under(&format!("approvals-one-path-{label}"), OWNED);
            let send = |mode, approval: Option<Approval>| {
                let id = |id: &str| OperationId::new(id).expect("an identifier");
                let create = |text| OperationKind::create_document(path("x.md"), text);
                let first = Operation::new(create("---\nkind: a\n---\none\n")).with_id(id("c1"));
                let away = OperationKind::move_document(path("x.md"), path("y.md"));
                let away = Operation::new(away)
                    .with_id(id("m"))
                    .with_requires(vec![id("c1")]);
                let again = Operation::new(create(second)).with_requires(vec![id("m")]);
                // Planning puts this one behind the move it requires.
                let other = OperationKind::create_document(path("z.md"), "# Z\n");
                let other = Operation::new(other).with_requires(vec![id("m")]);
                let sent = vec![other, first, away, again];
                let plan = AuthoredPlan::new(serving.address(), sent);
                let mut params = ApplyParams::new(mode, PlanDocument::operations(plan))
                    .answered(AnswerForm::Short);
                params.approve = approval;
                serving.host.apply(params)
            };
            let (review, approval) = reviewed(send(ApplyMode::Preview, None));
            let owners: Vec<&Value> = review["changes"]
                .as_array()
                .expect("the changes")
                .iter()
                .filter(|change| change["paths"] == json!(["x.md"]))
                .map(|change| &change["fields"]["owner"])
                .collect();
            assert_eq!(owners, [&json!("alice"), &json!(filled)], "{review}");
            report(send(ApplyMode::Apply, Some(approval)));
            let landed =
                |at: &str| std::fs::read_to_string(serving.vault.path().join(at)).expect("a note");
            assert!(landed("y.md").contains("owner: alice"));
            let owner = format!("owner: {}", filled.unwrap_or("carol"));
            assert!(landed("x.md").contains(&owner));
        }
    }

    /// **A review shows every field of a new note that is not in a text the
    /// caller sent**, a sent value where a default would stand. The body the
    /// caller sent is left out.
    #[test]
    fn a_new_note_is_reviewed_with_the_fields_sent_for_it() {
        let (serving, _) = serving("approvals-sent-fields");
        for (subject, at) in [("rule", "log/1.md"), ("inbox", "inbox/1.md")] {
            let fields = ValueMap::new([
                ("title".to_string(), AuthoredValue::string("Sent")),
                ("at".to_string(), AuthoredValue::string("noon")),
            ])
            .expect("two keys");
            let body = Some("The body.\n".to_string());
            let subject = match subject {
                "rule" => NewSubject::by_rule("log", Variables::default(), fields, body),
                _ => NewSubject::inbox(fields, body),
            };
            let params = NewParams::for_subject(serving.address(), ApplyMode::Preview, subject)
                .answered(AnswerForm::Short);
            let (review, _) = reviewed(serving.host.new_document(params));
            let change = &review["changes"][0];
            assert_eq!(change["paths"], json!([at]));
            assert_eq!(change["fields"]["title"], "Sent", "{review}");
            assert_eq!(change["fields"]["at"], "noon", "{review}");
            assert!(!review.to_string().contains("The body."), "{review}");
        }
    }

    /// **A template that writes the time, to the millisecond and with its
    /// offset, can be approved**: the note that lands is the note reviewed,
    /// numbered path, filled field and body, though the clock has moved on.
    /// The approved write reads no clock.
    #[test]
    fn a_creation_that_writes_the_time_lands_as_it_was_reviewed() {
        let (serving, clock) = serving("approvals-clock");
        let send = |mode, approval: Option<Approval>| {
            let subject = NewSubject::by_rule(
                "log",
                Variables::default(),
                ValueMap::new([
                    ("title".to_string(), AuthoredValue::string("Sent")),
                    ("level".to_string(), AuthoredValue::string("mine")),
                ])
                .expect("two keys"),
                None,
            );
            let mut params = NewParams::for_subject(serving.address(), mode, subject)
                .answered(AnswerForm::Short);
            params.approve = approval;
            serving.host.new_document(params)
        };
        let (review, approval) = reviewed(send(ApplyMode::Preview, None));
        assert_eq!(
            review["changes"],
            json!([{"change":"create_document","paths":["log/1.md"],
                    "fields":{"at":"09:30:15.045 -05:30","level":"mine","title":"Sent"},
                    "body":"2026-10-01T09:30:15-05:30\n"}])
        );
        clock.set(at(2, 17, 900));
        let before = serving.host.evidence();
        report(send(ApplyMode::Apply, Some(approval)));
        let written = std::fs::read_to_string(serving.vault.path().join("log/1.md")).unwrap();
        assert!(
            written.contains("09:30:15.045 -05:30")
                && written.ends_with("2026-10-01T09:30:15-05:30\n"),
            "{written}"
        );
        assert_eq!(serving.host.evidence().since(before).clock_reads, 0);
    }

    /// **A filter that asks for `today` keeps the day of the preview.**
    #[test]
    fn a_filter_on_today_keeps_the_day_of_the_preview() {
        let (serving, clock) = serving("approvals-today");
        let send = |mode, approval: Option<Approval>| {
            let mut params = SetParams::new(
                serving.address(),
                mode,
                WriteTarget::matching([Predicate::on("due", OnDay::Today)]),
                vec![FieldChange::set("seen", AuthoredValue::Bool(true))],
            )
            .answered(AnswerForm::Short);
            params.approve = approval;
            serving.host.set(params)
        };
        let (review, approval) = reviewed(send(ApplyMode::Preview, None));
        assert_eq!(review["changes"][0]["paths"], json!(["due.md"]));
        clock.set(at(2, 9, 0));
        let written = report(send(ApplyMode::Apply, Some(approval)));
        let written = serde_json::to_value(written).expect("JSON");
        assert_eq!(written["wrote"], json!(["due.md"]));
    }
}
