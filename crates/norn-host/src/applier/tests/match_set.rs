//! A plan's match sets, judged in a preview and an apply alike: exactly the
//! documents each expects match, as the vault stood before the plan wrote.

use norn_wire::{
    AuthorCondition, AuthorMatch, ErrorDetail, FieldEquals, FindingKind, Operation, OperationId,
    PlanCondition, PlanFault, PlanMatch, ReasonCode, RefusedCheck, ResolvedPlan, TargetResult,
};

use super::super::outcome::ApplyOutcome;
use super::{
    Fixture, applied, creating, deleting, editing, moving, path, refused, results, setting,
};

/// One document claiming the id, and one that claims another.
const FILES: [(&str, &str); 3] = [
    ("tasks/T-41.md", "---\nid: T-41\n---\ndraft\n"),
    ("tasks/T-42.md", "---\nid: T-42\n---\nother\n"),
    ("log.md", "draft\n"),
];

fn by_id(id: &str) -> AuthorMatch {
    AuthorMatch::fields(vec![FieldEquals::new("id", id)])
}

fn requiring(operation: Operation, matching: AuthorMatch, expected: &[&str]) -> Operation {
    let expected = expected.iter().map(|at| path(at)).collect();
    operation.with_conditions(vec![AuthorCondition::match_set(matching, expected)])
}

/// The edit of `log.md`, which matches nothing, requiring exactly `expected`
/// to match.
fn logging(matching: AuthorMatch, expected: &[&str]) -> Operation {
    requiring(editing("log.md", "draft", "final"), matching, expected)
}

/// What a refusal says differs: the paths found, the ones missing and the
/// ones unexpected, as far as each head goes.
fn differs(checks: &[RefusedCheck]) -> [Vec<String>; 3] {
    let [
        RefusedCheck::MatchSetDiffers {
            found,
            missing,
            unexpected,
            ..
        },
    ] = checks
    else {
        panic!("the match set refuses alone: {checks:?}");
    };
    [found, missing, unexpected].map(|head| {
        head.paths()
            .iter()
            .map(|at| at.as_str().to_owned())
            .collect()
    })
}

impl Fixture {
    /// Every file of the vault with its bytes.
    fn contents(&self) -> Vec<(String, Option<String>)> {
        self.tree()
            .into_iter()
            .map(|at| (at.clone(), self.read(&at)))
            .collect()
    }

    /// The checks `plan` is refused with, a preview and an apply agreeing,
    /// every file as it was and no shadow left.
    fn refused_alike(&mut self, plan: &ResolvedPlan) -> Vec<RefusedCheck> {
        let before = self.contents();
        self.recorded.calls.borrow_mut().clear();
        let envelope = self
            .preview(plan.clone())
            .expect_err("a preview of a refused plan");
        assert_eq!(envelope.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused { checks, .. } = envelope.detail() else {
            panic!("no plan refusal: {envelope:?}");
        };
        let refused = refused(self.apply(plan.clone()));
        assert_eq!(&refused.checks, checks, "the preview and the apply agree");
        assert_eq!(self.contents(), before, "every target is as it was");
        assert!(self.recorded.calls.borrow().is_empty(), "nothing published");
        assert!(self.shadows_left().is_empty());
        refused.checks
    }
}

/// **A second claimant refuses the plan though the first is unchanged**, by
/// field values, by stem and by the stem a creation of the plan takes; the
/// whole plan is refused, the operation carrying no condition with it.
#[test]
fn a_second_claimant_refuses_the_whole_plan() {
    let one = &["tasks/T-41.md"][..];
    for (operations, claimant, expected) in [
        (
            vec![logging(by_id("T-41"), one)],
            "---\nid: T-41\n---\n",
            one,
        ),
        (
            vec![logging(AuthorMatch::stem("T-41"), one)],
            "no id\n",
            one,
        ),
        (
            vec![requiring(
                creating("new/T-41.md", "made\n"),
                AuthorMatch::created_stem(None),
                one,
            )],
            "no id\n",
            one,
        ),
    ] {
        let mut fixture = Fixture::new(&FILES);
        let mut operations = operations;
        operations.push(editing("tasks/T-42.md", "other", "changed"));
        let plan = fixture.plan(operations);
        fixture.preview(plan.clone()).expect("the set holds");
        // Another folder and another case, so no path the plan writes is taken.
        fixture.foreign("archive/t-41.md", claimant);
        assert_eq!(
            differs(&fixture.refused_alike(&plan)),
            [
                vec!["archive/t-41.md".to_string(), expected[0].to_string()],
                vec![],
                vec!["archive/t-41.md".to_string()],
            ]
        );
    }
}

/// An unchanged set applies: a unique owner the plan itself edits, several
/// owners in any order, and none yet.
#[test]
fn an_unchanged_set_applies() {
    let mut fixture = Fixture::new(&FILES);
    let plan = fixture.plan(vec![
        requiring(
            editing("tasks/T-41.md", "draft", "final"),
            by_id("T-41"),
            &["tasks/T-41.md"],
        ),
        requiring(
            creating("tasks/T-43.md", "---\nid: T-43\n---\n"),
            AuthorMatch::created_stem(None),
            &[],
        ),
        logging(by_id("T-43"), &[]),
    ]);
    fixture.preview(plan.clone()).expect("a preview");
    applied(fixture.apply(plan));
    fixture.foreign("copy.md", "---\nid: T-41\n---\n");
    let plan = fixture.plan(vec![requiring(
        editing("log.md", "final", "done"),
        by_id("T-41"),
        &["tasks/T-41.md", "copy.md", "copy.md"],
    )]);
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("log.md").as_deref(), Some("done\n"));
}

/// A claimant that stopped matching, went away or moved refuses the plan,
/// naming what is missing and where a match stands now.
#[test]
fn a_missing_or_moved_claimant_refuses_the_plan() {
    let plan_of =
        |fixture: &Fixture| fixture.plan(vec![logging(by_id("T-41"), &["tasks/T-41.md"])]);
    let lost = |found: &[&str]| {
        let found: Vec<String> = found.iter().map(ToString::to_string).collect();
        [found.clone(), vec!["tasks/T-41.md".to_string()], found]
    };

    let mut fixture = Fixture::new(&FILES);
    let plan = plan_of(&fixture);
    fixture.foreign("tasks/T-41.md", "---\nid: T-9\nwas: T-41\n---\n");
    // The last holder of the id went; another document still holds the key.
    assert_eq!(differs(&fixture.refused_alike(&plan)), lost(&[]));

    let mut fixture = Fixture::new(&FILES);
    let plan = plan_of(&fixture);
    fixture.foreign_removal("tasks/T-41.md");
    fixture.foreign("done/T-41.md", FILES[0].1);
    assert_eq!(
        differs(&fixture.refused_alike(&plan)),
        lost(&["done/T-41.md"])
    );
}

/// **A plan that partly landed finishes on a re-send**: a match its own
/// operations made, moved, removed or changed is no difference. A claimant
/// another writer added meanwhile still refuses it.
#[test]
fn a_re_send_finishes_a_plan_whose_own_targets_changed_the_set() {
    let content = "---\nid: T-50\n---\n";
    let operations = || {
        vec![
            requiring(
                creating("tasks/T-50.md", content),
                AuthorMatch::created_stem(None),
                &[],
            ),
            logging(by_id("T-50"), &[]),
        ]
    };
    let mut fixture = Fixture::new(&FILES);
    let plan = fixture.plan(operations());
    fixture.foreign("tasks/T-50.md", content);
    let finished = applied(fixture.apply(plan.clone()));
    assert_eq!(
        results(&finished),
        [
            ("log.md".to_string(), TargetResult::Wrote),
            ("tasks/T-50.md".to_string(), TargetResult::Found),
        ]
    );
    // Sent once more it is found whole, and sent as operations it is a new
    // plan, which the document now standing refuses.
    applied(fixture.apply(plan));

    let mut fixture = Fixture::new(&FILES);
    let plan = fixture.plan(operations());
    fixture.foreign("tasks/T-50.md", content);
    fixture.foreign("else/t-50.md", content);
    let checks = fixture.refused_alike(&plan);
    assert_eq!(checks.len(), 2, "the stem and the field: {checks:?}");
    for check in checks {
        assert_eq!(
            differs(&[check])[2],
            ["else/t-50.md"],
            "the plan's own document is no difference"
        );
    }

    // A move and a removal of the claimant, each landed before the rest.
    for operation in [
        moving("tasks/T-41.md", "done/T-41.md"),
        deleting("tasks/T-41.md"),
    ] {
        let mut fixture = Fixture::new(&FILES);
        let plan = fixture.plan(vec![
            requiring(operation, by_id("T-41"), &["tasks/T-41.md"]),
            editing("log.md", "draft", "final"),
        ]);
        let moved = plan.transitions.len() == 3;
        fixture.foreign_removal("tasks/T-41.md");
        if moved {
            fixture.foreign("done/T-41.md", FILES[0].1);
        }
        applied(fixture.apply(plan));
        assert_eq!(fixture.read("log.md").as_deref(), Some("final\n"));
    }

    // The claimant given another id, the last document to hold the field.
    let mut fixture = Fixture::new(&[FILES[0], FILES[2]]);
    let plan = fixture.plan(vec![
        requiring(
            Operation::new(norn_wire::OperationKind::remove_frontmatter(
                norn_wire::WriteTarget::path(path("tasks/T-41.md")),
                "id",
            )),
            by_id("T-41"),
            &["tasks/T-41.md"],
        ),
        editing("log.md", "draft", "final"),
    ]);
    let after = applied(fixture.apply(only_at(&plan, "tasks/T-41.md")));
    assert_eq!(results(&after).len(), 1);
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("log.md").as_deref(), Some("final\n"));
}

/// `plan` reduced to the operations and transitions of the one file `at`:
/// what an interruption that landed `at` alone left done.
fn only_at(plan: &ResolvedPlan, at: &str) -> ResolvedPlan {
    let mut only = plan.clone();
    only.transitions
        .retain(|transition| transition.path == path(at));
    only.operations.retain(|operation| {
        operation.kind.target().and_then(|target| target.as_path()) == Some(&path(at))
    });
    only
}

/// The fresh plan a refusal answers keeps every match set, so sending it back
/// while the claimant stands is refused again, and applies once it is gone. A
/// landed creation is dropped from it and becomes part of the set expected.
#[test]
fn a_fresh_plan_keeps_the_match_set() {
    let mut fixture = Fixture::new(&FILES);
    let plan = fixture.plan(vec![
        creating("tasks/T-60.md", "made\n").with_id(OperationId::new("make").unwrap()),
        logging(
            AuthorMatch::created_stem(Some(OperationId::new("make").unwrap())),
            &[],
        ),
    ]);
    fixture.foreign("tasks/T-60.md", "made\n");
    fixture.foreign("else/T-60.md", "foreign\n");
    let fresh = refused(fixture.apply(plan)).plan;
    assert_eq!(fresh.operations.len(), 1, "the landed creation is dropped");
    assert_eq!(
        fresh.conditions,
        [PlanCondition::match_set(
            PlanMatch::stem("T-60"),
            vec![path("tasks/T-60.md")]
        )]
    );
    let checks = fixture.refused_alike(&fresh);
    assert_eq!(differs(&checks)[2], ["else/T-60.md"]);
    fixture.foreign_removal("else/T-60.md");
    applied(fixture.apply(fresh));
    assert_eq!(fixture.read("log.md").as_deref(), Some("final\n"));
}

/// **What a match set selects is refused once**, by the first of its guards
/// that fails, however many others expect something else; a guard that holds
/// is not reported, and the fresh plan keeps them all.
#[test]
fn guards_of_one_match_refuse_the_plan_once() {
    let mut fixture = Fixture::new(&FILES);
    let sets = [
        (by_id("T-41"), &["tasks/T-41.md"][..]),
        (by_id("T-41"), &["tasks/T-42.md"]),
        (by_id("T-41"), &[]),
        (AuthorMatch::stem("T-42"), &[]),
    ];
    let guards = sets.map(|(matching, expected)| {
        AuthorCondition::match_set(matching, expected.iter().map(|at| path(at)).collect())
    });
    let plan = fixture.plan(vec![
        editing("log.md", "draft", "final").with_conditions(guards.to_vec()),
    ]);
    let checks = fixture.refused_alike(&plan);
    let [by_field, by_name] = &checks[..] else {
        panic!("one check for each match: {checks:?}");
    };
    let one = |at: &str| vec![at.to_string()];
    assert_eq!(
        differs(std::slice::from_ref(by_field)),
        [
            one("tasks/T-41.md"),
            one("tasks/T-42.md"),
            one("tasks/T-41.md")
        ]
    );
    assert_eq!(
        differs(std::slice::from_ref(by_name)),
        [one("tasks/T-42.md"), vec![], one("tasks/T-42.md")]
    );
    let fresh = refused(fixture.apply(plan.clone())).plan;
    assert_eq!(fresh.conditions, plan.conditions);
}

/// A forced refusal still lists what its force would let through, and force
/// does not bypass the set.
#[test]
fn force_bypasses_no_match_set_and_still_lists_what_it_lets_through() {
    let mut fixture = Fixture::with_schema(super::TAG_SCHEMA, &[("a.md", "# A\n")]);
    let mut plan = fixture.plan(vec![requiring(
        super::pushing_a_stray_tag(),
        AuthorMatch::stem("b"),
        &[],
    )]);
    plan.force = true;
    fixture.foreign("b.md", "# B\n");
    let refused = refused(fixture.apply(plan));
    assert_eq!(differs(&refused.checks)[2], ["b.md"]);
    assert_eq!(refused.forecast.forced.len(), 1);
}

/// Which documents match is refused as unknown where the vault knows no such
/// field, and where a matching file changed since the index read it.
#[test]
fn a_set_that_cannot_be_known_refuses_the_plan() {
    let unknown = |checks: Vec<RefusedCheck>| -> String {
        let [RefusedCheck::MatchSetUnknown { detail, .. }] = &checks[..] else {
            panic!("the match set is unknown: {checks:?}");
        };
        detail.clone()
    };
    let mut fixture = Fixture::new(&FILES);
    let typo = AuthorMatch::fields(vec![FieldEquals::new("idd", "T-41")]);
    let plan = fixture.plan(vec![logging(typo, &[])]);
    let detail = unknown(fixture.refused_alike(&plan));
    assert!(detail.contains("idd") && detail.contains("id"), "{detail}");

    let plan = fixture.plan(vec![logging(by_id("T-41"), &["tasks/T-41.md"])]);
    fixture.write("tasks/T-41.md", "---\nid: T-9\n---\n");
    let detail = unknown(fixture.refused_alike(&plan));
    assert!(detail.contains("tasks/T-41.md"), "{detail}");
}

/// **A change the watcher observes while the plan is checked refuses it**,
/// after every target is staged and before the first is published; a plan
/// requiring no match set is not asked.
#[test]
fn a_change_observed_before_publication_refuses_the_plan() {
    let mut fixture = Fixture::new(&FILES);
    for (operation, asked) in [
        (logging(AuthorMatch::stem("T-41"), &["tasks/T-41.md"]), true),
        (editing("log.md", "draft", "final"), false),
    ] {
        let plan = fixture.plan(vec![operation]);
        let before = fixture.contents();
        let links = fixture.links();
        let applier = super::Applier {
            anchor: &fixture.vault,
            root: fixture.root,
            exclusions: &fixture.exclusions,
            schema: &fixture.schema,
            shadows: &fixture.shadows,
            own_writes: &fixture.recorded,
            recorder: &fixture.tape,
            publishing: &|| {
                assert!(!asked, "an overtaken plan reached publication");
                true
            },
            overtaken: &|| {
                assert!(asked, "a plan requiring no match set was asked");
                true
            },
            links: &links.index(),
            approving: None,
        };
        let outcome = applier.apply(plan, &std::cell::RefCell::new(&mut fixture.store));
        if asked {
            let refused = refused(outcome);
            assert!(matches!(
                refused.checks[..],
                [RefusedCheck::MatchSetUnknown { .. }]
            ));
            assert_eq!(fixture.contents(), before);
            assert!(fixture.shadows_left().is_empty());
        } else {
            applied(outcome);
        }
    }
}

/// A resolved plan stripped of the condition its operation carries, or
/// carrying it with another set, is no plan, and one naming the stem of an
/// operation that creates nothing is a fault naming it.
#[test]
fn a_match_set_altered_in_a_resolved_plan_is_invalid() {
    let mut fixture = Fixture::new(&FILES);
    let plan = fixture.plan(vec![logging(by_id("T-41"), &["tasks/T-41.md"])]);
    let mut stripped = plan.clone();
    stripped.conditions.clear();
    let mut altered = plan.clone();
    altered.conditions = vec![PlanCondition::match_set(
        PlanMatch::fields(vec![FieldEquals::new("id", "T-41")]),
        Vec::new(),
    )];
    fixture.write("tasks/T-42.md", "other\n");
    for plan in [stripped, altered] {
        let invalid = fixture.apply(plan);
        match invalid {
            ApplyOutcome::Invalid(PlanFault::TransitionsDisagree { paths, .. }) => {
                assert_eq!(paths, [path("log.md")]);
            }
            ApplyOutcome::Refused(refused) => {
                assert_eq!(differs(&refused.checks)[2], ["tasks/T-41.md"]);
            }
            other => panic!("neither invalid nor refused: {other:?}"),
        }
        assert_eq!(fixture.read("log.md").as_deref(), Some("draft\n"));
    }
    let mut misnamed = plan;
    misnamed.operations[0].conditions = vec![AuthorCondition::match_set(
        AuthorMatch::created_stem(None),
        Vec::new(),
    )];
    assert!(matches!(
        fixture.apply(misnamed),
        ApplyOutcome::Invalid(PlanFault::UncreatedStem { position: 0, .. })
    ));
}

/// The set is judged on the vault before the plan writes: a claimant the plan
/// itself makes is not in it, on a first apply or a re-send.
#[test]
fn a_set_is_judged_before_the_plan_writes() {
    let mut fixture = Fixture::new(&FILES);
    let plan = fixture.plan(vec![requiring(
        setting("log.md", "id", norn_wire::AuthoredValue::string("T-41")),
        by_id("T-41"),
        &["tasks/T-41.md"],
    )]);
    applied(fixture.apply(plan.clone()));
    // The plan made `log.md` a second claimant; its re-send still finishes.
    applied(fixture.apply(plan));
}

/// The one check a refused preview of `plan` answers, an unknown set, in
/// words, its apply agreeing.
fn unknown_alike(fixture: &mut Fixture, plan: &ResolvedPlan) -> String {
    let envelope = fixture.preview(plan.clone()).expect_err("refused");
    let ErrorDetail::PlanRefused { checks, .. } = envelope.detail() else {
        panic!("no plan refusal: {envelope:?}");
    };
    assert_eq!(&refused(fixture.apply(plan.clone())).checks, checks);
    let [RefusedCheck::MatchSetUnknown { detail, .. }] = &checks[..] else {
        panic!("the match set is unknown: {checks:?}");
    };
    detail.clone()
}

/// **A set several operations require is recorded once**, and the sets of a
/// plan are recorded in the order its operations carry them.
#[test]
fn a_set_required_twice_is_recorded_once_and_in_order() {
    let fixture = Fixture::new(&FILES);
    let plan = fixture.plan(vec![
        logging(AuthorMatch::stem("T-41"), &["tasks/T-41.md"]),
        requiring(creating("a.md", "a\n"), by_id("T-41"), &["tasks/T-41.md"]),
        requiring(
            creating("b.md", "b\n"),
            AuthorMatch::stem("T-41"),
            &["tasks/T-41.md"],
        ),
        requiring(creating("c.md", "c\n"), AuthorMatch::stem("T-41"), &[]),
    ]);
    let recorded = |matching, expected: &[&str]| {
        PlanCondition::match_set(matching, expected.iter().map(|at| path(at)).collect())
    };
    let sets: Vec<PlanCondition> = plan
        .conditions
        .iter()
        .filter(|condition| matches!(condition, PlanCondition::MatchSet { .. }))
        .cloned()
        .collect();
    assert_eq!(
        sets,
        [
            recorded(PlanMatch::stem("T-41"), &["tasks/T-41.md"]),
            recorded(
                PlanMatch::fields(vec![FieldEquals::new("id", "T-41")]),
                &["tasks/T-41.md"]
            ),
            recorded(PlanMatch::stem("T-41"), &[]),
        ]
    );
}

/// **A note whose fields are unknown refuses every match on fields, and
/// nothing else**: not a match on a stem, nor a plan requiring no match. A
/// folder that cannot be listed hides names too, so it alone refuses a match
/// on a stem, unless the schema exempts it. Each finding kind that leaves fields unknown is met here by a file that raises
/// it, so a kind without one fails the case.
#[cfg(unix)]
#[test]
fn a_note_whose_fields_are_unknown_refuses_a_match_on_fields() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let oversized = format!("---\nid: T-9\nlong: {}\n---\n", "x".repeat(17 * 1024));
    let whole = "---\nid: T-9\n---\n".as_bytes();
    /// The file, what it holds, the place left unreadable, and the kind.
    type Case<'c> = (&'c [u8], &'c [u8], Option<&'c str>, FindingKind);
    let cases: [Case; 8] = [
        (
            b"b.md",
            b"---\nid: T-41\nbad: [\n---\n",
            None,
            FindingKind::FrontmatterUnreadable,
        ),
        (
            b"b.md",
            b"---\nid: T-41\n",
            None,
            FindingKind::FrontmatterUnclosed,
        ),
        (
            b"b.md",
            oversized.as_bytes(),
            None,
            FindingKind::FrontmatterTooLarge,
        ),
        (
            b"b.md",
            b"---\nid: \xff\n---\n",
            None,
            FindingKind::BodyBytesNotUtf8,
        ),
        (b"b\\c.md", whole, None, FindingKind::PathNamesNoDocument),
        (b"b\xff.md", whole, None, FindingKind::PathBytesNotUtf8),
        (
            b"b.md",
            whole,
            Some("b.md"),
            FindingKind::UnreadableDocument,
        ),
        (
            b"b/c.md",
            whole,
            Some("b"),
            FindingKind::UnreadableDirectory,
        ),
    ];
    let mut met: Vec<FindingKind> = Vec::new();
    for (at, content, closed, kind) in cases {
        let mut fixture = Fixture::new(&FILES);
        let file = fixture.vault.join(std::ffi::OsStr::from_bytes(at));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        met.push(kind);
        match std::fs::write(&file, content) {
            // A file system that takes only UTF-8 names, as APFS does, can
            // hold no file of this kind.
            Err(_) if kind == FindingKind::PathBytesNotUtf8 => continue,
            written => written.unwrap(),
        }
        let closed = closed.map(|at| fixture.vault.join(at));
        let mode = |mode| {
            if let Some(closed) = &closed {
                std::fs::set_permissions(closed, PermissionsExt::from_mode(mode)).unwrap();
            }
        };
        mode(0o000);
        if closed.is_some() && std::fs::read(&file).is_ok() {
            // An account no permission stops has no unreadable file.
            mode(0o755);
            continue;
        }
        crate::production::heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions)
            .expect("a heal");
        let findings = fixture.store.begin_request().stored_findings_after(None, 9);
        let findings = findings.expect("the findings");
        assert_eq!(
            findings
                .iter()
                .map(|(_, at)| at.kind.as_str())
                .collect::<Vec<_>>(),
            [kind.as_str()]
        );
        for expected in [&["tasks/T-41.md"][..], &[]] {
            let plan = fixture.plan(vec![logging(by_id("T-41"), expected)]);
            let detail = unknown_alike(&mut fixture, &plan);
            let named = format!("`{}`", findings[0].1.path.as_str());
            assert!(detail.contains(&named), "{kind}: {detail}");
        }
        let named = fixture.plan(vec![logging(AuthorMatch::stem("T-41"), &["tasks/T-41.md"])]);
        if kind == FindingKind::UnreadableDirectory {
            let detail = unknown_alike(&mut fixture, &named);
            assert!(
                detail.contains("`b`") && detail.contains("name"),
                "{detail}"
            );
        } else {
            fixture.preview(named).expect("no field is asked of a note");
        }
        let unguarded = fixture.plan(vec![editing("log.md", "draft", "final")]);
        fixture.preview(unguarded).expect("nothing is asked");
        mode(0o755);
    }
    met.sort_by_key(FindingKind::as_str);
    let mut unknown: Vec<FindingKind> = crate::derivation::kinds_hiding_fields().collect();
    unknown.sort_by_key(FindingKind::as_str);
    assert_eq!(met, unknown);
}

/// A folder that cannot be listed refuses no match where the schema exempts it
/// from validation.
#[cfg(unix)]
#[test]
fn an_exempt_folder_that_cannot_be_listed_refuses_no_match() {
    use std::os::unix::fs::PermissionsExt;
    let schema = "version: 1\npaths:\n  validation_exempt: [\"shut\", \"shut/**\"]\n";
    let mut fixture = Fixture::with_schema(schema, &FILES);
    let shut = fixture.vault.join("shut");
    std::fs::create_dir(&shut).unwrap();
    std::fs::write(shut.join("T-41.md"), "x\n").unwrap();
    std::fs::set_permissions(&shut, PermissionsExt::from_mode(0o000)).unwrap();
    crate::production::heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions)
        .expect("a heal");
    for matching in [AuthorMatch::stem("T-41"), by_id("T-41")] {
        let plan = fixture.plan(vec![logging(matching, &["tasks/T-41.md"])]);
        fixture.preview(plan).expect("an exempt folder");
    }
    std::fs::set_permissions(&shut, PermissionsExt::from_mode(0o755)).unwrap();
}

/// A note the schema exempts from validation refuses no match, however broken
/// it is, and refuses one again wherever the exemption does not reach. The
/// refusal names five places and counts them all.
#[test]
fn an_exempt_note_refuses_no_match_and_the_rest_are_counted() {
    let schema = "version: 1\npaths:\n  validation_exempt: [\"drafts/**\"]\n";
    let mut fixture = Fixture::with_schema(schema, &FILES);
    let broken = "---\nid: T-41\nbad: [\n---\n";
    fixture.foreign("drafts/deep/a.md", broken);
    let plan = fixture.plan(vec![logging(by_id("T-41"), &["tasks/T-41.md"])]);
    fixture.preview(plan.clone()).expect("an exempt note");
    for at in 0..7 {
        fixture.foreign(&format!("notes/b{at}.md"), broken);
    }
    let detail = unknown_alike(&mut fixture, &plan);
    let bounded = "`notes/b4.md` and 2 more (7 in all)";
    assert!(detail.contains(bounded), "{detail}");
    assert!(!detail.contains("b5.md") && !detail.contains("drafts"));
}

/// **A plan whose own landed target is the broken note still finishes**: what
/// its fields held before the plan is what the condition says. The same note
/// broken by another writer refuses it.
#[test]
fn a_re_send_finishes_past_a_note_its_own_plan_broke() {
    let broken = "---\nid: T-50\nbad: [\n---\n";
    let mut fixture = Fixture::new(&FILES);
    let mut plan = fixture.plan(vec![
        creating("tasks/T-50.md", broken),
        logging(by_id("T-41"), &["tasks/T-41.md"]),
    ]);
    plan.force = true;
    fixture.preview(plan.clone()).expect("a preview");
    fixture.foreign("tasks/T-50.md", broken);
    fixture.foreign("else.md", broken);
    let detail = unknown_alike(&mut fixture, &plan);
    assert!(detail.contains("`else.md`") && !detail.contains("T-50"));
    fixture.foreign_removal("else.md");
    fixture.preview(plan.clone()).expect("a preview");
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("log.md").as_deref(), Some("final\n"));
}

/// A document the host cannot read is known by name, so it claims its stem.
#[cfg(unix)]
#[test]
fn an_unreadable_document_matches_by_name() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::new(&FILES);
    let copy = "archive/T-41.md";
    fixture.foreign(copy, FILES[0].1);
    let closed = fixture.vault.join(copy);
    let mode = |mode| std::fs::set_permissions(&closed, PermissionsExt::from_mode(mode)).unwrap();
    mode(0o000);
    if std::fs::read(&closed).is_ok() {
        // An account no permission stops has no unreadable file.
        return;
    }
    crate::production::heal_from_zero(&mut fixture.store, &fixture.vault, &fixture.exclusions)
        .expect("a heal");
    let plan = fixture.plan(vec![logging(AuthorMatch::stem("T-41"), &["tasks/T-41.md"])]);
    let envelope = fixture.preview(plan).expect_err("the name is taken twice");
    let ErrorDetail::PlanRefused { checks, .. } = envelope.detail() else {
        panic!("no plan refusal: {envelope:?}");
    };
    assert_eq!(differs(checks)[2], [copy]);
    let both = &["tasks/T-41.md", copy];
    let plan = fixture.plan(vec![logging(AuthorMatch::stem("T-41"), both)]);
    fixture.preview(plan).expect("the set holds");
    mode(0o644);
}
