//! Link cascades planned over a vault on disk and the store beside it, then
//! judged and applied by the applier: publication ordering, preview
//! recomposition, unrecorded-link refusal/refresh, part-landed and interrupted
//! re-send, batch/crossing/refilled-path semantics, quarantined files, and
//! skip/retargeted advisories.

use std::collections::BTreeSet;

use norn_wire::{
    AuthoredPlan, LinkAdvisory, LinkFamily, LinkKey, LinkRewrite, Operation, PlanCondition,
    Resolves, UnresolvedReason,
};

use super::{Fixture, applied, editing, moving, path};
use crate::planner::control::SchemaPlace;
use crate::planner::resolve::Resolution;
use crate::planner::view::TreeView;

fn wikilink(holder: &str, from: &str, to: &str) -> LinkRewrite {
    LinkRewrite::new(path(holder), LinkFamily::Wikilink, from, to)
}

fn key(holder: &str, syntax: LinkFamily, address: &str) -> LinkKey {
    LinkKey::new(path(holder), syntax, address)
}

impl Fixture {
    /// `operations` planned against the vault, its links judged on the store
    /// as it stands, whether or not every operation resolves.
    pub(super) fn planned(&self, operations: Vec<Operation>) -> Resolution {
        let view = TreeView::open(&self.vault, &self.exclusions, &SchemaPlace::default())
            .expect("a vault");
        let links = self.links();
        crate::planner::resolve::resolve(
            AuthoredPlan::new(crate::planner::links::testing::vault(), operations),
            self.root_identity(),
            &BTreeSet::new(),
            &view,
            &links.index(),
        )
        .unwrap_or_else(|failure| panic!("the plan is planned: {failure:?}"))
    }

    /// Plan `operations`, apply the plan, and hand back the cascade each
    /// operation carried, once the store is shown to be a build from zero
    /// over what landed.
    fn moved(&mut self, operations: Vec<Operation>) -> Vec<Vec<LinkRewrite>> {
        let plan = self.plan(operations);
        let cascades = plan
            .operations
            .iter()
            .map(|operation| operation.cascade.clone())
            .collect();
        applied(self.apply(plan));
        self.assert_store_is_a_build_from_zero();
        cascades
    }

    /// Plan `operations`, preview the plan — whose judgment recomputes it and
    /// its forecast, which must agree with planning's — and apply it, handing
    /// back what planning resolved, once the store is shown to be a build
    /// from zero over what landed.
    fn previewed_and_applied(&mut self, operations: Vec<Operation>) -> Resolution {
        let resolution = self.resolution(operations);
        let (previewed, forecast) = self
            .preview(resolution.plan.clone())
            .expect("the plan previews");
        assert_eq!(previewed, resolution.plan);
        assert_eq!(forecast.links, resolution.forecast.links);
        assert_eq!(
            applied(self.apply(resolution.plan.clone()))
                .links
                .advisories,
            forecast.links
        );
        self.assert_store_is_a_build_from_zero();
        resolution
    }
}

/// **Every cascade rewrite publishes after the moved document's destination
/// and before the move removes its source**, so a crash between any two
/// publications leaves every link naming a document that stands.
#[test]
fn a_moves_cascade_rewrites_publish_before_its_source_is_removed() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("h.md", "[[a]]\n"),
        ("deep/k.md", "![[a#Part]]\n"),
    ]);
    let plan = fixture.plan(vec![moving("a.md", "x/b.md")]);
    assert_eq!(
        plan.operations[0].cascade,
        [wikilink("deep/k.md", "a", "b"), wikilink("h.md", "a", "b")]
    );
    applied(fixture.apply(plan));
    let recorded = fixture.recorded.calls.borrow();
    let landed = |at: &str| {
        recorded
            .iter()
            .position(|(published, holds)| *holds && published == std::path::Path::new(at))
            .unwrap_or_else(|| panic!("`{at}` is recorded landing: {recorded:?}"))
    };
    let removed = landed("a.md");
    for holder in ["deep/k.md", "h.md"] {
        assert!(
            landed("x/b.md") < landed(holder) && landed(holder) < removed,
            "`{holder}` lands between the destination and the source's removal: {recorded:?}"
        );
    }
    assert_eq!(recorded.len(), 4, "{recorded:?}");
}

/// **A planned cascade recomposes and its resolution set reproduces** on
/// preview and apply across wikilinks, Markdown links, frontmatter links,
/// ambiguous links, and concurrent edits on a holder.
#[test]
fn a_planned_cascade_recomposes_and_its_set_reproduces() {
    let mut fixture = Fixture::new(&[
        ("x/a.md", "A [[c]]\n"),
        ("y/a.md", "Y\n"),
        ("c.md", "C\n"),
        (
            "h.md",
            "---\nsee: \"[[x/a|first]]\"\n---\n[[x/a]] [[a]] [t](c.md)\n",
        ),
    ]);
    let resolution = fixture.previewed_and_applied(vec![
        moving("x/a.md", "z/q.md"),
        moving("c.md", "w/c2.md"),
        editing("h.md", "[t]", "[u]"),
    ]);
    assert!(
        resolution
            .plan
            .operations
            .iter()
            .any(|operation| !operation.cascade.is_empty())
    );
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some("---\nsee: \"[[z/q|first]]\"\n---\n[[z/q]] [[a]] [u](c2.md)\n")
    );
    assert_eq!(fixture.read("z/q.md").as_deref(), Some("A [[c2]]\n"));
}

/// **A backlink added after preview refuses the plan and its fresh cascade
/// holds it**, whether the move vacates its path or another move refills it.
#[test]
fn a_backlink_added_after_preview_refuses_and_the_fresh_cascade_holds_it() {
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("h.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![moving("a.md", "b.md")]);
    assert_eq!(plan.operations[0].cascade, [wikilink("h.md", "a", "b")]);
    fixture.foreign("k.md", "[[a]]\n");

    let refused = super::refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::condition_unrecorded(
            PlanCondition::link_resolution(
                key("k.md", LinkFamily::Wikilink, "a"),
                Resolves::one(path("a.md")),
                Resolves::none(),
            )
        )]
    );
    assert!(refused.unresolved.is_empty(), "{:?}", refused.unresolved);
    assert_eq!(
        refused.plan.operations,
        [moving("a.md", "b.md")
            .with_cascade(vec![wikilink("h.md", "a", "b"), wikilink("k.md", "a", "b")])]
    );
    applied(fixture.apply(refused.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[b]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[b]]\n"));
    fixture.assert_store_is_a_build_from_zero();

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("b.md", "B\n"), ("h.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![moving("a.md", "c.md"), moving("b.md", "a.md")]);
    fixture.foreign("k.md", "[[a]]\n");
    let refused = super::refused(fixture.apply(plan));
    assert_eq!(
        refused.checks,
        vec![norn_wire::RefusedCheck::condition_unrecorded(
            PlanCondition::link_resolution(
                key("k.md", LinkFamily::Wikilink, "a"),
                Resolves::one(path("a.md")),
                Resolves::one(path("a.md")),
            )
        )]
    );
    applied(fixture.apply(refused.plan));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[c]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[c]]\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// **A landed holder with an unlanded destination is part-landed** when the
/// source drifts, listed with the cascade the refused plan carried.
#[test]
fn a_landed_holder_with_an_unlanded_destination_is_part_landed() {
    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("h.md", "[[a]]\n")]);
    let plan = fixture.plan(vec![moving("a.md", "b.md")]);
    fixture.foreign("h.md", "[[b]]\n");
    fixture.foreign("a.md", "A, edited\n");

    let refused = super::refused(fixture.apply(plan));
    let [left] = &refused.unresolved[..] else {
        panic!("the move is left unresolved: {:?}", refused.unresolved);
    };
    assert_eq!(left.reason, UnresolvedReason::part_landed());
    assert_eq!(
        left.operation,
        moving("a.md", "b.md").with_cascade(vec![wikilink("h.md", "a", "b")])
    );
    assert!(refused.plan.operations.is_empty());
    assert_eq!(fixture.read("a.md").as_deref(), Some("A, edited\n"));
}

/// **Re-sending an interrupted move finishes its cascade**: targets already
/// landed are found, remaining holders are rewritten, and the source is
/// removed.
#[test]
fn resending_an_interrupted_move_finishes_its_cascade() {
    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("h.md", "[[a]]\n"),
        ("k.md", "[[a]] too\n"),
    ]);
    let plan = fixture.plan(vec![moving("a.md", "x/b.md")]);
    assert_eq!(
        plan.operations[0].cascade,
        [wikilink("h.md", "a", "b"), wikilink("k.md", "a", "b")]
    );
    fixture.write("x/b.md", "A\n");
    fixture.foreign("h.md", "[[b]]\n");

    applied(fixture.apply(plan));
    assert_eq!(fixture.read("a.md"), None);
    assert_eq!(fixture.read("x/b.md").as_deref(), Some("A\n"));
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[b]]\n"));
    assert_eq!(fixture.read("k.md").as_deref(), Some("[[b]] too\n"));
    fixture.assert_store_is_a_build_from_zero();
}

/// **Rewrites on one holder land as one batch without chaining, even when
/// spellings cross or after a refusal refresh.**
#[test]
fn rewrites_on_one_holder_never_chain_and_cross_safely() {
    for operations in [
        vec![moving("a.md", "r/b.md"), moving("p/b.md", "q/z.md")],
        vec![moving("p/b.md", "q/z.md"), moving("a.md", "r/b.md")],
    ] {
        let mut fixture = Fixture::new(&[
            ("p/b.md", "B\n"),
            ("a.md", "A\n"),
            ("h.md", "[[a]] [[b]]\n"),
        ]);
        fixture.moved(operations);
        assert_eq!(fixture.read("h.md").as_deref(), Some("[[b]] [[z]]\n"));
    }

    let mut fixture = Fixture::new(&[
        ("old/a.md", "[nested](./x.md) [root](../x.md)\n"),
        ("old/x.md", "Nested\n"),
        ("x.md", "Root\n"),
    ]);
    let plan = fixture.plan(vec![moving("old/a.md", "a.md")]);
    fixture.foreign("old/a.md", "foreign [nested](./x.md) [root](../x.md)\n");
    let refused = super::refused(fixture.apply(plan));
    applied(fixture.apply(refused.plan));
    assert_eq!(
        fixture.read("a.md").as_deref(),
        Some("foreign [nested](./old/x.md) [root](./x.md)\n")
    );
    fixture.assert_store_is_a_build_from_zero();
}

/// **Backlinks to a vacated and refilled path follow the document that left**,
/// a rewrite onto a vacated address leaves no spurious advisory, and a link
/// left behind on a refilled path is recorded and advised on.
#[test]
fn backlinks_to_a_vacated_and_refilled_path_follow_or_advise() {
    for refill in [moving("b.md", "a.md"), super::creating("a.md", "new\n")] {
        let mut fixture = Fixture::new(&[
            ("a.md", "A\n"),
            ("b.md", "B\n"),
            ("h.md", "[[a]] [t](a.md) [[vault://a]]\n"),
        ]);
        fixture.moved(vec![moving("a.md", "c.md"), refill]);
        assert_eq!(
            fixture.read("h.md").as_deref(),
            Some("[[c]] [t](c.md) [[vault://c]]\n")
        );
    }

    let mut fixture = Fixture::new(&[("x.md", "X\n"), ("n.md", "N\n"), ("h.md", "[[x]] [[n]]\n")]);
    let resolution =
        fixture.previewed_and_applied(vec![moving("n.md", "m.md"), moving("x.md", "n.md")]);
    assert_eq!(resolution.forecast.links, Vec::<LinkAdvisory>::new());
    assert_eq!(fixture.read("h.md").as_deref(), Some("[[n]] [[m]]\n"));

    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("b.md", "B\n"),
        ("h.md", "---\nsee: '[[a]]'\n---\nbody\n"),
    ]);
    let resolution =
        fixture.previewed_and_applied(vec![moving("a.md", "it's.md"), moving("b.md", "a.md")]);
    let link = key("h.md", LinkFamily::Wikilink, "a");
    assert!(
        resolution
            .plan
            .conditions
            .contains(&PlanCondition::link_resolution(
                link.clone(),
                Resolves::one(path("a.md")),
                Resolves::one(path("a.md")),
            ))
    );
    assert_eq!(
        resolution.forecast.links,
        vec![LinkAdvisory::skipped_would_corrupt_frontmatter(link)]
    );
}

/// **Moving a quarantined target or quarantined holder generates no cascade**,
/// previews as planned, and lands the undecodable bytes unchanged.
#[test]
fn a_move_of_a_quarantined_file_or_holder_generates_no_cascade() {
    let mut fixture = Fixture::new(&[("h.md", "[[q]] [[notes/q]] [q](notes/q.md)\n")]);
    fixture.foreign("notes/q.md", super::UNDECODABLE);
    let resolution = fixture.previewed_and_applied(vec![moving("notes/q.md", "archive/r.md")]);
    assert_eq!(resolution.plan.operations[0].cascade, []);
    assert_eq!(resolution.plan.conditions, []);
    assert_eq!(
        fixture.read("h.md").as_deref(),
        Some("[[q]] [[notes/q]] [q](notes/q.md)\n")
    );
    assert_eq!(
        std::fs::read(fixture.vault.join("archive/r.md"))
            .ok()
            .as_deref(),
        Some(super::UNDECODABLE)
    );

    let undecodable_holder = b"\xff\xfe [d](./d.md)\n";
    let mut fixture = Fixture::new(&[("notes/d.md", "D\n")]);
    fixture.foreign("notes/q.md", undecodable_holder);
    let resolution = fixture.previewed_and_applied(vec![moving("notes/q.md", "archive/q.md")]);
    assert_eq!(resolution.plan.operations[0].cascade, []);
    assert_eq!(resolution.plan.conditions, []);
    assert_eq!(
        std::fs::read(fixture.vault.join("archive/q.md"))
            .ok()
            .as_deref(),
        Some(undecodable_holder.as_slice())
    );
}

/// **Cascade skip reasons, ambiguity advisories, and retargeted links
/// reproduce identically across planning, preview, and apply.**
#[test]
fn cascade_skip_and_retargeted_advisories_reproduce_on_preview_and_apply() {
    let mut fixture = Fixture::new(&[("x/a.md", "X\n"), ("y/a.md", "Y\n"), ("h.md", "[[a]]\n")]);
    let resolution = fixture.previewed_and_applied(vec![moving("x/a.md", "z/c.md")]);
    assert_eq!(
        resolution.forecast.links,
        vec![LinkAdvisory::skipped_ambiguous(key(
            "h.md",
            LinkFamily::Wikilink,
            "a"
        ))]
    );

    let mut fixture = Fixture::new(&[
        ("a.md", "A\n"),
        ("h.md", "---\nsee: [\"[[a]]\"]\n---\nbody\n"),
    ]);
    let resolution = fixture.previewed_and_applied(vec![moving("a.md", "b.md")]);
    assert_eq!(
        resolution.forecast.links,
        vec![LinkAdvisory::skipped_unplaced(key(
            "h.md",
            LinkFamily::Wikilink,
            "a"
        ))]
    );

    let mut fixture = Fixture::new(&[("p/n.md", "P\n"), ("a.md", "A\n"), ("h.md", "[[n]]\n")]);
    let resolution =
        fixture.previewed_and_applied(vec![moving("a.md", "q/n.md"), editing("p/n.md", "P", "P2")]);
    assert_eq!(
        resolution.forecast.links,
        vec![LinkAdvisory::made_ambiguous(key(
            "h.md",
            LinkFamily::Wikilink,
            "n"
        ))]
    );

    let mut fixture = Fixture::new(&[("deep/a.md", "D\n"), ("h.md", "[[a]]\n")]);
    let resolution = fixture.previewed_and_applied(vec![super::creating("a.md", "Exact\n")]);
    assert_eq!(
        resolution.forecast.links,
        vec![LinkAdvisory::retargeted(key(
            "h.md",
            LinkFamily::Wikilink,
            "a"
        ))]
    );
}
