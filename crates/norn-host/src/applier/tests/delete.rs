//! A delete's backlinks planned over a vault on disk and the store beside it,
//! then judged and applied by the applier: forbidding, leaving broken, and
//! rewriting backlinks, publication ordering, refusal/refresh, invalid link
//! choices, and re-sending interrupted cascades.

use norn_wire::{
    LinkAdvisory, LinkFamily, LinkKey, LinkRewrite, Operation, OperationKind, PlanCondition,
    ResolutionTarget, ResolvedPlan, Resolves, UnresolvedOperation, UnresolvedReason,
};

use super::{Fixture, applied, breaking, creating, deleting, moving, path};

/// A delete of the document at `at` rewriting every link naming it to name
/// `to`.
fn rewriting(at: &str, to: &str) -> Operation {
    Operation::new(OperationKind::delete_document_rewriting(
        path(at),
        ResolutionTarget::new(to).expect("a target"),
    ))
}

fn wikilink(holder: &str, from: &str, to: &str) -> LinkRewrite {
    LinkRewrite::new(path(holder), LinkFamily::Wikilink, from, to)
}

fn markdown(holder: &str, from: &str, to: &str) -> LinkRewrite {
    LinkRewrite::new(path(holder), LinkFamily::Markdown, from, to)
}

/// The detail `resolution`'s one unresolved operation, left out because it
/// no longer resolves, says why.
fn unresolved_detail(resolution: &crate::planner::resolve::Resolution) -> String {
    match &resolution.unresolved[..] {
        [left] => match &left.reason {
            UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
            other => panic!("no longer resolves: {other:?}"),
        },
        other => panic!("one operation is unresolved: {other:?}"),
    }
}

fn key(holder: &str, syntax: LinkFamily, address: &str) -> LinkKey {
    LinkKey::new(path(holder), syntax, address)
}

/// The plan `operations` resolve to, with the delete at `position` sent back
/// forbidding the links naming its document.
fn forbidding_at(fixture: &Fixture, operations: Vec<Operation>, position: usize) -> ResolvedPlan {
    let mut plan = fixture.plan(operations);
    let OperationKind::DeleteDocument { backlinks, .. } = &mut plan.operations[position].kind
    else {
        panic!(
            "the plan's operation {position} is the delete: {:?}",
            plan.operations
        );
    };
    *backlinks = norn_wire::Backlinks::Forbidden;
    plan
}

/// **Plain deletes block on backlinks and apply when unlinked; breaking
/// deletes advise every broken link and apply as previewed.**
#[test]
fn plain_and_breaking_deletes_plan_preview_and_apply() {
    let fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("b.md", "B\n"),
        ("h.md", "[[a]] and [x](a.md)\n"),
        ("k.md", "![[a#Part]]\n"),
        ("z/m.md", "[[a]] [[a]] [[b]]\n"),
    ]);
    let resolution = fixture.planned(vec![deleting("a.md")]);
    assert_eq!(
        resolution.unresolved,
        [UnresolvedOperation::new(
            deleting("a.md"),
            UnresolvedReason::has_backlinks(vec![path("h.md"), path("k.md"), path("z/m.md")], 5),
        )]
    );
    assert!(resolution.plan.transitions.is_empty());

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("h.md", "[[b]]\n"), ("b.md", "B\n")]);
    let resolution = fixture.resolution(vec![deleting("a.md")]);
    assert_eq!(resolution.plan.conditions, []);
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("a.md"), None);
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("h.md", "[[a]] and [x](a.md)\n"),
        ("k.md", "![[a#Part]]\n"),
    ]);
    let resolution = fixture.resolution(vec![breaking("a.md")]);
    let broken = [
        key("h.md", LinkFamily::Markdown, "a.md"),
        key("h.md", LinkFamily::Wikilink, "a"),
        key("k.md", LinkFamily::Wikilink, "a"),
    ];
    assert_eq!(
        resolution.forecast.links,
        broken.clone().map(LinkAdvisory::left_broken)
    );
    assert_eq!(
        resolution.plan.conditions,
        broken.map(|link| PlanCondition::link_resolution(
            link,
            Resolves::one(path("a.md")),
            Resolves::none()
        ))
    );
    let (previewed, forecast) = fixture
        .preview(resolution.plan.clone())
        .expect("the delete previews");
    assert_eq!(previewed, resolution.plan);
    assert_eq!(forecast.links, resolution.forecast.links);
    assert_eq!(
        applied(fixture.apply(resolution.plan)).links.advisories,
        forecast.links
    );
    assert_eq!(fixture.read("a.md"), None);
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some("[[a]] and [x](a.md)\n")
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// **A delete rewriting its links respells every backlink in its own form**,
/// previews as planned, and lands with the store matching a build from zero.
#[test]
fn a_delete_rewriting_its_links_respells_each_backlink_in_its_own_form() {
    let mut fixture = Fixture::new(&[
        ("notes/a.md", "A\n"),
        ("archive/c.md", "C\n"),
        (
            "h.md",
            "[[a]] ![[a#Part|it]] [[notes/a]] [[a.md]] [[vault://notes/a]]\n\n[t](notes/a.md) ![u](notes/a.md#part \"Title\")\n",
        ),
        ("deep/k.md", "[v](../notes/a.md)\n"),
    ]);
    let resolution = fixture.resolution(vec![rewriting("notes/a.md", "c")]);
    assert_eq!(
        resolution.plan.operations[0].cascade,
        [
            markdown("deep/k.md", "../notes/a.md", "../archive/c.md"),
            markdown("h.md", "notes/a.md", "archive/c.md"),
            wikilink("h.md", "a", "c"),
            wikilink("h.md", "a.md", "c.md"),
            wikilink("h.md", "notes/a", "archive/c"),
            wikilink("h.md", "vault://notes/a", "vault://archive/c"),
        ]
    );
    assert!(resolution.forecast.links.is_empty());
    let (previewed, forecast) = fixture
        .preview(resolution.plan.clone())
        .expect("the planned cascade previews");
    assert_eq!(previewed, resolution.plan);
    assert_eq!(forecast.links, resolution.forecast.links);
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("notes/a.md"), None);
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some(
            "[[c]] ![[c#Part|it]] [[archive/c]] [[c.md]] [[vault://archive/c]]\n\n[t](archive/c.md) ![u](archive/c.md#part \"Title\")\n"
        )
    );
    assert_eq!(
        fixture.read("deep/k.md").as_deref(),
        Some("[v](../archive/c.md)\n")
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// **Every cascade rewrite of a rewriting delete publishes before the
/// document is removed**, so a crash between publications leaves no link
/// naming a deleted document.
#[test]
fn a_rewriting_deletes_cascade_publishes_before_its_document_is_removed() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("c.md", "C\n"),
        ("h.md", "[[a]]\n"),
        ("deep/k.md", "[k](../a.md)\n"),
    ]);
    let plan = fixture.plan(vec![rewriting("a.md", "c")]);
    assert_eq!(
        plan.operations[0].cascade,
        [
            markdown("deep/k.md", "../a.md", "../c.md"),
            wikilink("h.md", "a", "c")
        ]
    );
    applied(fixture.apply(plan));
    let recorded = fixture.recorded.calls.borrow();
    let landed = |at: &str| {
        recorded
            .iter()
            .position(|(published, holds)| *holds && published == std::path::Path::new(at))
            .unwrap_or_else(|| panic!("`{at}` is recorded landing: {recorded:?}"))
    };
    for holder in ["deep/k.md", "h.md"] {
        assert!(
            landed(holder) < landed("a.md"),
            "`{holder}` lands before the removal: {recorded:?}"
        );
    }
    assert_eq!(recorded.len(), 3, "{recorded:?}");
}

/// **A backlink added after preview refuses the apply and refreshes**, both
/// for a plain/rewriting delete and when the deleted path is refilled.
#[test]
fn a_backlink_added_after_preview_refuses_and_the_fresh_plan_answers_for_it() {
    let unrecorded = |after: Resolves| {
        norn_wire::RefusedCheck::condition_unrecorded(PlanCondition::link_resolution(
            key("k.md", LinkFamily::Wikilink, "a"),
            Resolves::one(path("a.md")),
            after,
        ))
    };

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![rewriting("a.md", "c")]);
    fixture.foreign("k.md", "[[a]]\n");
    let refused = super::refused(fixture.apply(plan));
    assert_eq!(refused.checks, [unrecorded(Resolves::none())]);
    assert_eq!(
        refused.plan.operations,
        [rewriting("a.md", "c")
            .with_cascade(vec![wikilink("h.md", "a", "c"), wikilink("k.md", "a", "c")])]
    );
    applied(fixture.apply(refused.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[c]]\n"));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("a.md", "A\n")]);
    let plan = fixture.plan(vec![deleting("a.md")]);
    fixture.foreign("k.md", "[[a]]\n");
    let refused = super::refused(fixture.apply(plan));
    assert_eq!(refused.checks, [unrecorded(Resolves::none())]);
    assert_eq!(
        refused.unresolved,
        [UnresolvedOperation::new(
            deleting("a.md"),
            UnresolvedReason::has_backlinks(vec![path("k.md")], 1),
        )]
    );
    assert!(refused.plan.operations.is_empty());

    let mut fixture = Fixture::new(&[("a.md", "Old\n"), ("h.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![rewriting("a.md", "a"), creating("a.md", "New\n")]);
    fixture.foreign("k.md", "[[a]]\n");
    let refused = super::refused(fixture.apply(plan));
    assert_eq!(refused.checks, [unrecorded(Resolves::one(path("a.md")))]);
    applied(fixture.apply(refused.plan));
    assert_eq!(fixture.read("a.md").as_deref(), Some("New\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// **A resolved delete whose link choice contradicts its plan is invalid**:
/// switching a breaking delete to forbidding, pointing `rewrite_to` at a
/// missing or self target, hiding a backlink in a moved holder, or moving
/// a delete's cascade onto another operation all answer `request/plan-invalid`.
#[test]
fn a_resolved_delete_whose_link_choice_its_plan_does_not_keep_is_invalid() {
    let files = [("a.md", "A\n"), ("c.md", "C\n"), ("h.md", "[[a]]\n")];

    let mut fixture = Fixture::new(&files);
    let plan = forbidding_at(&fixture, vec![breaking("a.md")], 0);
    assert_eq!(fixture.refuses_disagreeing(plan), [path("a.md")]);
    assert_eq!(fixture.read("a.md").as_deref(), Some("A\n"));

    for retargeted in ["zzz", "a"] {
        let mut fixture = Fixture::new(&files);
        let mut plan = fixture.plan(vec![rewriting("a.md", "c")]);
        let OperationKind::DeleteDocument { backlinks, .. } = &mut plan.operations[0].kind else {
            panic!("a delete");
        };
        *backlinks =
            norn_wire::Backlinks::RewrittenTo(ResolutionTarget::new(retargeted).expect("a target"));
        assert_eq!(
            fixture.refuses_disagreeing(plan),
            [path("a.md")],
            "rewritten to {retargeted}"
        );
    }

    let mut fixture = Fixture::new(&[("v/a.md", "A\n"), ("v/h.md", "[y](./a.md)\n")]);
    let plan = forbidding_at(
        &fixture,
        vec![breaking("v/a.md"), moving("v/h.md", "w/h.md")],
        0,
    );
    assert_eq!(fixture.refuses_disagreeing(plan), [path("v/a.md")]);
    assert_eq!(fixture.read("w/h.md"), None);

    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("c.md", "C\n"),
        ("h.md", "[[a]]\n"),
        ("m.md", "M\n"),
    ]);
    let mut plan = forbidding_at(
        &fixture,
        vec![rewriting("a.md", "c"), moving("m.md", "n.md")],
        0,
    );
    let cascade = std::mem::take(&mut plan.operations[0].cascade);
    plan.operations[1].cascade = cascade;
    assert_eq!(fixture.refuses_disagreeing(plan), [path("a.md")]);
    assert_eq!(fixture.read("a.md").as_deref(), Some("A\n"));
}

/// **Re-sending an interrupted rewriting delete finishes its cascade** once
/// one holder has already landed.
#[test]
fn resending_an_interrupted_rewriting_delete_finishes_its_cascade() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("c.md", "C\n"),
        ("h.md", "[[a]]\n"),
        ("k.md", "[[a]] too\n"),
    ]);
    let plan = fixture.plan(vec![rewriting("a.md", "c")]);
    fixture.foreign("h.md", "[[c]]\n");
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("a.md"), None);
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[c]] too\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// **Quarantined files and unplaced frontmatter backlinks behave consistently
/// across delete modes**: a quarantined file has no backlinks and cannot be a
/// `rewrite_to` target, while an unplaced frontmatter link counts as a
/// backlink and is skipped with its reason on rewrite.
#[test]
fn quarantined_files_and_unplaced_backlinks_apply_as_planned() {
    let mut fixture = Fixture::new(&[("h.md", "[[q]] and [x](q.md)\n")]);
    fixture.foreign("q.md", super::UNDECODABLE);
    let resolution = fixture.planned(vec![deleting("q.md")]);
    assert_eq!(resolution.unresolved, []);
    assert_eq!(resolution.plan.conditions, []);
    let (previewed, _) = fixture
        .preview(resolution.plan.clone())
        .expect("the plan previews");
    assert_eq!(previewed, resolution.plan);
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("q.md"), None);
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("h.md", "[[a]]\n")]);
    fixture.foreign("q.md", super::UNDECODABLE);
    let resolution = fixture.planned(vec![rewriting("a.md", "q")]);
    assert!(unresolved_detail(&resolution).contains("names no one document"));
    assert!(resolution.plan.transitions.is_empty());

    let holder = "---\nsee: [\"[[a]]\"]\n---\nbody\n";
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", holder)]);
    assert_eq!(
        fixture.planned(vec![deleting("a.md")]).unresolved,
        [UnresolvedOperation::new(
            deleting("a.md"),
            UnresolvedReason::has_backlinks(vec![path("h.md")], 1),
        )]
    );
    let link = key("h.md", LinkFamily::Wikilink, "a");
    let rewritten = fixture.resolution(vec![rewriting("a.md", "c")]);
    assert_eq!(
        rewritten.forecast.links,
        vec![LinkAdvisory::skipped_unplaced(link)]
    );
    applied(fixture.apply(rewritten.plan));
    assert_eq!(fixture.read("a.md"), None);
    assert_eq!(fixture.read("h.md").as_deref(), Some(holder));
    fixture.assert_store_is_a_build_from_zero();
}
