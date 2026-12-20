//! Link rewrites planned over a vault on disk and the store beside it, then
//! judged and applied by the applier: end-to-end wikilink, authored link,
//! anchor, and tag rewrites, unrecorded-link refusal/refresh, and re-send.

use norn_wire::{
    LinkAdvisory, LinkFamily, LinkKey, LinkRewrite, Operation, OperationKind, PlanCondition,
    RefusedCheck, ResolutionTarget, Resolves, UnresolvedReason,
};

use super::{Fixture, applied, creating, deleting, path};

/// A rewrite of every wikilink naming `old` to name `new`.
fn retargeting(old: &str, new: &str) -> Operation {
    let target = |text: &str| ResolutionTarget::new(text).expect("a target");
    Operation::new(OperationKind::rewrite_wikilink(target(old), target(new)))
}

/// A `rewrite_link` of the links of `syntax` in `holder` written `from`, to
/// `to`.
fn relinking(holder: &str, syntax: LinkFamily, from: &str, to: &str) -> Operation {
    Operation::new(OperationKind::rewrite_link(path(holder), syntax, from, to))
}

fn wikilink(holder: &str, from: &str, to: &str) -> LinkRewrite {
    LinkRewrite::new(path(holder), LinkFamily::Wikilink, from, to)
}

fn key(holder: &str, address: &str) -> LinkKey {
    LinkKey::new(path(holder), LinkFamily::Wikilink, address)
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

/// **An `old` naming one document retargets every spelling of its wikilinks**,
/// leaving Markdown links untouched; preview agrees with planning and apply
/// commits what a build from zero holds.
#[test]
fn an_old_naming_one_document_retargets_every_spelling_of_its_wikilinks() {
    let mut fixture = Fixture::new(&[
        ("notes/a.md", "A\n"),
        ("archive/c.md", "C\n"),
        (
            "h.md",
            "[[a]] ![[a#Part|it]] [[notes/a]] [[a.md]] [[vault://notes/a]]\n\n[t](notes/a.md)\n",
        ),
        ("k.md", "---\nsee: \"[[a]]\"\n---\nbody\n"),
    ]);
    let resolution = fixture.resolution(vec![retargeting("a", "c")]);
    assert_eq!(
        resolution.plan.operations[0].cascade,
        [
            wikilink("h.md", "a", "c"),
            wikilink("h.md", "a.md", "c.md"),
            wikilink("h.md", "notes/a", "archive/c"),
            wikilink("h.md", "vault://notes/a", "vault://archive/c"),
            wikilink("k.md", "a", "c"),
        ]
    );
    assert!(resolution.forecast.links.is_empty());
    let (previewed, forecast) = fixture
        .preview(resolution.plan.clone())
        .expect("the planned cascade previews");
    assert_eq!(previewed, resolution.plan);
    assert_eq!(forecast.links, resolution.forecast.links);
    applied(fixture.apply(resolution.plan));
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some(
            "[[c]] ![[c#Part|it]] [[archive/c]] [[c.md]] [[vault://archive/c]]\n\n[t](notes/a.md)\n"
        )
    );
    assert_eq!(
        fixture.read("k.md").as_deref(),
        Some("---\nsee: \"[[c]]\"\n---\nbody\n")
    );
    assert_eq!(fixture.read("notes/a.md").as_deref(), Some("A\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// **An `old` naming no document or a quarantined file repairs broken
/// wikilinks to that place**, while a `new` naming a quarantined file is
/// unresolved.
#[test]
fn broken_and_quarantined_targets_in_wikilink_rewrites_plan_and_apply() {
    let mut fixture = Fixture::new(&[
        ("c.md", "C\n"),
        (
            "h.md",
            "[[Old Note]] [[old note|x]] [[Other Gone]] [[sub/Old Note]] [[Old Note.md]] [[vault://Old Note]]\n",
        ),
    ]);
    let resolution = fixture.resolution(vec![retargeting("Old Note", "c")]);
    assert_eq!(
        resolution.plan.operations[0].cascade,
        vec![
            wikilink("h.md", "Old Note", "c"),
            wikilink("h.md", "Old Note.md", "c.md"),
            wikilink("h.md", "old note", "c"),
            wikilink("h.md", "vault://Old Note", "vault://c"),
        ]
    );
    applied(fixture.apply(resolution.plan));
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some("[[c]] [[c|x]] [[Other Gone]] [[sub/Old Note]] [[c.md]] [[vault://c]]\n")
    );
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("c.md", "C\n"), ("h.md", "[[q]] [[q.md]] [x](q.md)\n")]);
    fixture.foreign("q.md", super::UNDECODABLE);
    let resolution = fixture.resolution(vec![retargeting("q", "c")]);
    assert_eq!(
        resolution.plan.operations[0].cascade,
        [wikilink("h.md", "q", "c"), wikilink("h.md", "q.md", "c.md")]
    );
    let (previewed, forecast) = fixture
        .preview(resolution.plan.clone())
        .expect("the planned cascade previews");
    assert_eq!(previewed, resolution.plan);
    assert_eq!(forecast.links, resolution.forecast.links);
    applied(fixture.apply(resolution.plan));
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some("[[c]] [[c.md]] [x](q.md)\n")
    );
    assert_eq!(
        std::fs::read(fixture.vault.join("q.md")).ok().as_deref(),
        Some(super::UNDECODABLE)
    );

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("h.md", "[[a]]\n")]);
    fixture.foreign("q.md", super::UNDECODABLE);
    let resolution = fixture.planned(vec![retargeting("a", "q")]);
    assert!(unresolved_detail(&resolution).contains("names no one document"));
    assert!(resolution.plan.transitions.is_empty());
}

/// **A wikilink another writer adds after the preview refuses the apply,
/// and the fresh plan rewrites it too.**
#[test]
fn a_wikilink_added_after_preview_refuses_and_the_fresh_plan_rewrites_it() {
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![retargeting("a", "c")]);
    assert_eq!(plan.operations[0].cascade, [wikilink("h.md", "a", "c")]);
    fixture.foreign("k.md", "[[a]]\n");
    let refused = super::refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        [RefusedCheck::condition_unrecorded(
            PlanCondition::link_resolution(
                key("k.md", "a"),
                Resolves::one(path("a.md")),
                Resolves::one(path("a.md")),
            )
        )]
    );
    assert_eq!(
        refused.plan.operations,
        [retargeting("a", "c")
            .with_cascade(vec![wikilink("h.md", "a", "c"), wikilink("k.md", "a", "c")])]
    );
    applied(fixture.apply(refused.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[c]]\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// **Re-sending an interrupted wikilink or authored link rewrite finishes
/// the remaining targets** once one holder has already landed.
#[test]
fn resending_an_interrupted_link_rewrite_finishes_remaining_targets() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("c.md", "C\n"),
        ("h.md", "[[a]]\n"),
        ("k.md", "[[a]] too\n"),
    ]);
    let plan = fixture.plan(vec![retargeting("a", "c")]);
    fixture.foreign("h.md", "[[c]]\n");
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[c]] too\n"));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("a.md", "draft\n"), ("c.md", "C\n"), ("h.md", "[[b]]\n")]);
    let plan = fixture.plan(vec![
        relinking("h.md", LinkFamily::Wikilink, "b", "c"),
        super::editing("a.md", "draft", "final"),
    ]);
    fixture.foreign("h.md", "[[c]]\n");
    applied(fixture.apply(plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("a.md").as_deref(), Some("final\n"));
    fixture.assert_store_is_a_build_from_zero();
}

#[test]
fn a_retry_keeps_independent_warnings_in_a_landed_holder() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("c.md", "C\n"),
        ("gone.md", "Gone\n"),
        ("h.md", "---\nsee: [\"[[a]]\"]\n---\n[[a]] [[gone]]\n"),
        ("k.md", "---\nsee: [\"[[a]]\"]\n---\n"),
    ]);
    let resolution = fixture.resolution(vec![retargeting("a", "c"), super::breaking("gone.md")]);
    let broken = LinkAdvisory::left_broken(key("h.md", "gone"));
    let unchanged = LinkAdvisory::skipped_unplaced(key("k.md", "a"));
    assert_eq!(
        resolution.forecast.links,
        [
            LinkAdvisory::skipped_unplaced(key("h.md", "a")),
            broken.clone(),
            unchanged.clone()
        ]
    );
    fixture.foreign("h.md", "---\nsee: [\"[[a]]\"]\n---\n[[c]] [[gone]]\n");
    let (plan, forecast) = fixture.preview(resolution.plan).expect("a retry previews");
    assert_eq!(
        forecast.incomplete_link_holders.as_deref(),
        Some([path("h.md")].as_slice())
    );
    assert_eq!(forecast.links, [broken, unchanged]);
    let report = applied(fixture.apply(plan));
    assert_eq!(
        report.links.incomplete_holders,
        forecast.incomplete_link_holders
    );
    assert_eq!(report.links.advisories, forecast.links);
    assert_eq!(fixture.read("gone.md"), None);
    fixture.assert_store_is_a_build_from_zero();
}

#[test]
fn a_retry_cannot_reclassify_a_kept_link_at_a_rewrite_destination() {
    let mut fixture = Fixture::new(&[
        ("p/x.md", "P\n"),
        ("q/x.md", "Q\n"),
        ("a.md", "A\n"),
        ("h.md", "[[x]] [[a]]\n"),
    ]);
    let resolution = fixture.resolution(vec![
        relinking("h.md", LinkFamily::Wikilink, "a", "x"),
        super::moving("p/x.md", "r/p.md"),
        super::moving("q/x.md", "r/q.md"),
    ]);
    assert_eq!(
        resolution.forecast.links,
        [LinkAdvisory::skipped_ambiguous(key("h.md", "x"))]
    );

    // The two identical destinations no longer reveal which link was kept.
    fixture.foreign("h.md", "[[x]] [[x]]\n");
    let (plan, forecast) = fixture.preview(resolution.plan).expect("a retry previews");
    let report = applied(fixture.apply(plan));
    assert_eq!(report.links.advisories, forecast.links);
    assert!(forecast.links.is_empty(), "{:?}", forecast.links);
    assert_eq!(
        forecast.incomplete_link_holders.as_deref(),
        Some([path("h.md")].as_slice())
    );
    assert_eq!(
        report.links.incomplete_holders,
        forecast.incomplete_link_holders
    );
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[x]] [[x]]\n"));
}

#[test]
fn a_retry_withholds_both_markdown_spellings_of_a_rewrite_destination() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("new name.md", "N\n"),
        ("h.md", "[plain](a.md) [angle](<a.md>)\n"),
    ]);
    let plan = fixture.plan(vec![
        relinking("h.md", LinkFamily::Markdown, "a.md", "new name.md"),
        super::breaking("new name.md"),
    ]);
    fixture.foreign("h.md", "[plain](new%20name.md) [angle](<new name.md>)\n");
    let report = applied(fixture.apply(plan));
    assert!(report.links.advisories.is_empty(), "{:?}", report.links);
    assert_eq!(
        report.links.incomplete_holders.as_deref(),
        Some([path("h.md")].as_slice())
    );
}

#[test]
fn a_landed_move_can_still_verify_skips_until_its_source_is_gone() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("c.md", "C\n"),
        ("h.md", "---\nsee: [\"[[a]]\"]\n---\n[[a]]\n"),
    ]);
    let plan = fixture.plan(vec![
        super::moving("h.md", "moved.md"),
        retargeting("a", "c"),
    ]);
    let after = "---\nsee: [\"[[a]]\"]\n---\n[[c]]\n";
    fixture.foreign("moved.md", after);
    let found = applied(fixture.apply(plan.clone()));
    assert!(found.links.incomplete_holders.is_none());
    assert_eq!(
        found.links.advisories,
        [LinkAdvisory::skipped_unplaced(key("moved.md", "a"))]
    );
    assert_eq!(fixture.read("h.md"), None);
    let replay = applied(fixture.apply(plan));
    assert_eq!(
        replay.links.incomplete_holders.as_deref(),
        Some([path("moved.md")].as_slice())
    );
    assert!(replay.links.advisories.is_empty());
    assert_eq!(fixture.read("moved.md").as_deref(), Some(after));
}

/// **An authored link rewrite composes in one batch with a move's cascade**,
/// encodes Markdown spaces per delimiter style, and advises skipped links
/// (unplaced frontmatter or unrepresentable syntax).
#[test]
fn authored_link_rewrite_batches_with_cascade_encodes_markdown_and_advises_skips() {
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", "[[a]] [[c]]\n")]);
    let resolution = fixture.resolution(vec![
        super::moving("a.md", "b.md"),
        creating("a.md", "new A\n"),
        relinking("h.md", LinkFamily::Wikilink, "c", "a"),
    ]);
    let moved = resolution
        .plan
        .operations
        .iter()
        .find(|operation| matches!(operation.kind, OperationKind::MoveDocument { .. }))
        .expect("the move");
    assert_eq!(moved.cascade, [wikilink("h.md", "a", "b")]);
    assert!(
        resolution
            .plan
            .conditions
            .contains(&PlanCondition::link_resolution(
                key("h.md", "a"),
                Resolves::one(path("a.md")),
                Resolves::one(path("a.md")),
            ))
    );
    let (previewed, forecast) = fixture
        .preview(resolution.plan.clone())
        .expect("the plan previews");
    assert_eq!(previewed, resolution.plan);
    assert_eq!(forecast.links, resolution.forecast.links);
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[b]] [[a]]\n"));
    assert_eq!(fixture.read("b.md").as_deref(), Some("A\n"));
    assert_eq!(fixture.read("a.md").as_deref(), Some("new A\n"));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[
        ("old.md", "Old\n"),
        ("new name.md", "New\n"),
        ("h.md", "[plain](old.md) [angle](<old.md>)\n"),
    ]);
    let resolution = fixture.resolution(vec![relinking(
        "h.md",
        LinkFamily::Markdown,
        "old.md",
        "new name.md",
    )]);
    applied(fixture.apply(resolution.plan));
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some("[plain](new%20name.md) [angle](<new name.md>)\n")
    );
    fixture.assert_store_is_a_build_from_zero();

    let holder = "---\nsee: [\"[[a]]\"]\n---\n[[a]]\n";
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("h.md", holder)]);
    let resolution = fixture.resolution(vec![relinking("h.md", LinkFamily::Wikilink, "a", "x]]y")]);
    assert_eq!(
        resolution.forecast.links,
        [LinkAdvisory::skipped_unrepresentable(key("h.md", "a"))]
    );
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some(holder));

    let unplaced = "---\nsee: \"\\x5B[a]]\"\n---\nbody\n";
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", unplaced)]);
    let resolution = fixture.resolution(vec![retargeting("a", "c")]);
    assert_eq!(
        resolution.forecast.links,
        vec![LinkAdvisory::skipped_unplaced(key("h.md", "a"))]
    );
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some(unplaced));
}

/// **Authored and wikilink rewrites clear a forbidding delete's backlinks
/// only where they actually respell them**, and authored rewrites take
/// precedence over a move's cascade.
#[test]
fn link_rewrites_clear_a_forbidding_delete_only_where_they_respell_its_backlinks() {
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", "[[a]]\n")]);
    let moved = fixture.resolution(vec![
        super::moving("a.md", "b.md"),
        relinking("h.md", LinkFamily::Wikilink, "a", "x]]y"),
    ]);
    assert!(
        moved
            .plan
            .operations
            .iter()
            .all(|operation| operation.cascade.is_empty())
    );
    assert_eq!(
        moved.forecast.links,
        [LinkAdvisory::skipped_unrepresentable(key("h.md", "a"))]
    );

    let refused = fixture.planned(vec![
        deleting("a.md"),
        relinking("h.md", LinkFamily::Wikilink, "a", "x]]y"),
    ]);
    assert_eq!(
        refused
            .unresolved
            .iter()
            .map(|left| left.reason.clone())
            .collect::<Vec<_>>(),
        [UnresolvedReason::has_backlinks(vec![path("h.md")], 1)]
    );

    let cleared = fixture.resolution(vec![
        deleting("a.md"),
        relinking("h.md", LinkFamily::Wikilink, "a", "c"),
    ]);
    let (previewed, forecast) = fixture
        .preview(cleared.plan.clone())
        .expect("the plan previews");
    assert_eq!(previewed, cleared.plan);
    assert_eq!(forecast.links, cleared.forecast.links);
    applied(fixture.apply(cleared.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("a.md"), None);
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("c.md", "C\n"), ("h.md", "[[a]]\n")]);
    let resolution = fixture.resolution(vec![deleting("a.md"), retargeting("a", "c")]);
    assert_eq!(
        resolution.plan.operations[1].cascade,
        [wikilink("h.md", "a", "c")]
    );
    applied(fixture.apply(resolution.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("a.md"), None);
    fixture.assert_store_is_a_build_from_zero();
}

/// **Anchor and tag rewrites follow target/holder moves and apply in
/// original-name batches.**
#[test]
fn anchor_and_tag_rewrites_follow_moves_and_apply_in_batches() {
    for (documents, moved, holder, address, landed, expected) in [
        (
            vec![("t.md", "# old\n# new\n"), ("h.md", "[x](./t.md#old)\n")],
            super::moving("t.md", "sub/t.md"),
            "h.md",
            "./t.md",
            "h.md",
            "[x](./sub/t.md#new)\n",
        ),
        (
            vec![("t.md", "# old\n# new\n"), ("a/h.md", "[x](../t.md#old)\n")],
            super::moving("a/h.md", "b/c/h.md"),
            "b/c/h.md",
            "../t.md",
            "b/c/h.md",
            "[x](../../t.md#new)\n",
        ),
    ] {
        let mut fixture = Fixture::new(&documents);
        let resolution = fixture.resolution(vec![
            moved,
            Operation::new(OperationKind::rewrite_anchor(
                path(holder),
                LinkFamily::Markdown,
                address,
                "old",
                "new",
            )),
        ]);
        applied(fixture.apply(resolution.plan));
        assert_eq!(fixture.read(landed).as_deref(), Some(expected));
    }

    for tags in [false, true] {
        let source = if tags {
            "---\ntags: bad\n---\n#old #new\n"
        } else {
            "[[t#old]] [[t#new]] [[t#bad]]\n"
        };
        let mut fixture = Fixture::new(&[("h.md", source), ("t.md", "# new\n# done\n")]);
        let make = |from: &str, to: &str| {
            Operation::new(if tags {
                OperationKind::rewrite_tag(path("h.md"), from, to)
            } else {
                OperationKind::rewrite_anchor(path("h.md"), LinkFamily::Wikilink, "t", from, to)
            })
        };
        let plan = fixture.plan(vec![make("old", "new"), make("new", "done")]);
        applied(fixture.apply(plan));
        let expected = if tags {
            "---\ntags: bad\n---\n#new #done\n"
        } else {
            "[[t#new]] [[t#done]] [[t#bad]]\n"
        };
        assert_eq!(fixture.read("h.md").as_deref(), Some(expected));
    }
}
