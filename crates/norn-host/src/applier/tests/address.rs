//! An address-resolution condition judged at a plan's after-state, in a
//! preview and in an apply alike: the condition holds where the link's
//! address resolves from its holder, with every target of the plan at its
//! after-state, to what the plan records; where it does not, the plan is
//! refused as a failed condition and its fresh plan carries the condition as
//! recorded.

use norn_wire::{
    ErrorDetail, LinkFamily, LinkKey, PlanCondition, ReasonCode, RefusedCheck, ResolvedPlan,
    Resolves,
};

use super::{
    Fixture, TAG_SCHEMA, applied, breaking, creating, editing, moving, path, present,
    pushing_a_stray_tag, refused,
};

/// The files most cases start from: `b.md` links `a.md`, and `c.md` is the
/// document the plan edits.
const FILES: [(&str, &str); 3] = [("a.md", "A\n"), ("b.md", "[[a]]\n"), ("c.md", "draft\n")];

/// The plan editing `c.md`, which writes no link and moves no document.
fn editing_c(fixture: &Fixture) -> ResolvedPlan {
    fixture.plan(vec![editing("c.md", "draft", "final")])
}

/// `plan` carrying `condition` beside what planning recorded.
fn carrying(plan: &ResolvedPlan, condition: PlanCondition) -> ResolvedPlan {
    let mut carrying = plan.clone();
    carrying.conditions.push(condition);
    carrying
}

/// The condition that the wikilink `[[address]]` in `holder` resolves to
/// `after`.
fn wikilink_resolving(holder: &str, address: &str, after: Resolves) -> PlanCondition {
    PlanCondition::address_resolution(
        LinkKey::new(path(holder), LinkFamily::Wikilink, address),
        after,
    )
}

/// The condition that `[[a]]` in `b.md` resolves to `after`.
fn a_resolving(after: Resolves) -> PlanCondition {
    wikilink_resolving("b.md", "a", after)
}

fn failed(condition: PlanCondition) -> RefusedCheck {
    RefusedCheck::condition_failed(condition)
}

impl Fixture {
    /// Another writer removes the file at `at`, and the store takes it in.
    pub(super) fn foreign_removal(&mut self, at: &str) {
        std::fs::remove_file(self.vault.join(at)).expect("another writer removes it");
        crate::production::heal_from_zero(&mut self.store, &self.vault, &self.exclusions)
            .expect("a heal");
    }

    /// The checks a preview refuses `plan` with.
    fn previewed_refusal(&mut self, plan: ResolvedPlan) -> Vec<RefusedCheck> {
        let envelope = self
            .preview(plan)
            .expect_err("a preview of a plan that is refused");
        assert_eq!(envelope.code(), &ReasonCode::VaultPlanRefused);
        let ErrorDetail::PlanRefused { checks, .. } = envelope.detail() else {
            panic!("the preview is not a plan refusal: {envelope:?}");
        };
        checks.clone()
    }

    /// Hold that `plan` is refused with exactly `checks` by a preview and by
    /// an apply alike, and that the apply published nothing.
    fn refuses_with(&mut self, plan: &ResolvedPlan, checks: &[RefusedCheck]) {
        assert_eq!(self.previewed_refusal(plan.clone()), checks, "the preview");
        assert_eq!(
            refused(self.apply(plan.clone())).checks,
            checks,
            "the apply"
        );
        assert!(self.recorded.calls.borrow().is_empty(), "nothing published");
    }

    /// Hold that `plan` previews as itself and then applies.
    fn previews_and_applies(&mut self, plan: &ResolvedPlan) {
        let (previewed, _) = self.preview(plan.clone()).expect("the plan previews");
        assert_eq!(&previewed, plan);
        applied(self.apply(plan.clone()));
    }
}

/// **A condition that holds at the after-state previews and applies**,
/// across wikilink, Markdown, and `vault://` protocols.
#[test]
fn an_address_resolution_that_holds_previews_and_applies() {
    let mut fixture = Fixture::new(&FILES);
    let plan = carrying(
        &editing_c(&fixture),
        a_resolving(Resolves::one(path("a.md"))),
    );
    fixture.previews_and_applies(&plan);
    assert_eq!(fixture.read("c.md").as_deref(), Some("final\n"));
    assert!(!fixture.recorded.calls.borrow().is_empty());

    let mut fixture = Fixture::new(&FILES[..]);
    fixture.write("b.md", "[[vault://a]] [x](vault://a.md) [y](a.md)\n");
    let plan = editing_c(&fixture);
    let conditions = [
        ("vault://a", LinkFamily::Wikilink),
        ("vault://a.md", LinkFamily::Markdown),
        ("a.md", LinkFamily::Markdown),
    ]
    .map(|(address, family)| {
        PlanCondition::address_resolution(
            LinkKey::new(path("b.md"), family, address),
            Resolves::one(path("a.md")),
        )
    });
    let mut carrying = plan.clone();
    carrying.conditions.extend(conditions);
    fixture.previews_and_applies(&carrying);
}

/// **Address drift since planning refuses preview and apply without
/// publishing**: a target deleted, a competing target created making it
/// ambiguous, or a previously missing target recreated.
#[test]
fn address_drift_since_planning_refuses_preview_and_apply() {
    let mut fixture = Fixture::new(&FILES);
    let condition = a_resolving(Resolves::one(path("a.md")));
    let plan = carrying(&editing_c(&fixture), condition.clone());
    fixture.foreign_removal("a.md");
    fixture.refuses_with(&plan, &[failed(condition)]);
    assert_eq!(fixture.read("c.md").as_deref(), Some("draft\n"));

    let mut fixture = Fixture::new(&[("x/a.md", "A\n"), ("b.md", "[[a]]\n"), ("c.md", "draft\n")]);
    let condition = a_resolving(Resolves::one(path("x/a.md")));
    let plan = carrying(&editing_c(&fixture), condition.clone());
    fixture.foreign("other/a.md", "another\n");
    fixture.refuses_with(&plan, &[failed(condition)]);
    assert_eq!(fixture.read("c.md").as_deref(), Some("draft\n"));

    let mut fixture = Fixture::new(&[("b.md", "[[missing]]\n"), ("c.md", "draft\n")]);
    let condition = wikilink_resolving("b.md", "missing", Resolves::none());
    let plan = carrying(&editing_c(&fixture), condition.clone());
    fixture.foreign("missing.md", "back\n");
    fixture.refuses_with(&plan, &[failed(condition)]);
    assert_eq!(fixture.read("c.md").as_deref(), Some("draft\n"));
}

/// **Addresses are judged at the plan's after-state**: with created targets,
/// without deleted targets, at moved target paths, and from moved holders'
/// landing folders.
#[test]
fn an_address_is_judged_at_the_plans_after_state() {
    let mut fixture = Fixture::new(&[("b.md", "[[new]]\n")]);
    let plan = carrying(
        &fixture.plan(vec![creating("new.md", "N\n")]),
        wikilink_resolving("b.md", "new", Resolves::one(path("new.md"))),
    );
    fixture.previews_and_applies(&plan);

    let mut fixture = Fixture::new(&[("b.md", "[[new]]\n")]);
    let stale_create = wikilink_resolving("b.md", "new", Resolves::none());
    let plan = carrying(
        &fixture.plan(vec![creating("new.md", "N\n")]),
        stale_create.clone(),
    );
    fixture.refuses_with(&plan, &[failed(stale_create)]);
    assert_eq!(fixture.read("new.md"), None);

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("b.md", "[[a]]\n")]);
    let plan = carrying(
        &fixture.plan(vec![breaking("a.md")]),
        a_resolving(Resolves::none()),
    );
    fixture.previews_and_applies(&plan);

    let mut fixture = Fixture::new(&FILES);
    let plan = carrying(
        &fixture.plan(vec![moving("a.md", "x/a.md")]),
        a_resolving(Resolves::one(path("x/a.md"))),
    );
    fixture.previews_and_applies(&plan);

    let mut fixture = Fixture::new(&[("notes/b.md", "[z](./c.md)\n"), ("archive/c.md", "C\n")]);
    let key = LinkKey::new(path("archive/b.md"), LinkFamily::Markdown, "./c.md");
    let plan = carrying(
        &fixture.plan(vec![moving("notes/b.md", "archive/b.md")]),
        PlanCondition::address_resolution(key.clone(), Resolves::one(path("archive/c.md"))),
    );
    fixture.previews_and_applies(&plan);
    assert_eq!(
        fixture.read("archive/b.md").as_deref(),
        Some("[z](../notes/c.md)\n")
    );

    let mut fixture = Fixture::new(&[("notes/b.md", "[z](./c.md)\n"), ("archive/c.md", "C\n")]);
    let from_source = PlanCondition::address_resolution(key, Resolves::none());
    let plan = carrying(
        &fixture.plan(vec![moving("notes/b.md", "archive/b.md")]),
        from_source.clone(),
    );
    fixture.refuses_with(&plan, &[failed(from_source)]);
}

/// **A refusal's fresh plan keeps carried address resolutions and forced
/// forecasts**: it refuses again until the evidence is restored, and a
/// forced plan whose address resolution fails still forecasts its schema
/// violations.
#[test]
fn the_fresh_plan_of_a_refusal_checks_address_resolutions_and_keeps_forced_forecast() {
    let mut fixture = Fixture::new(&FILES);
    let condition = a_resolving(Resolves::one(path("a.md")));
    let plan = carrying(&editing_c(&fixture), condition.clone());
    fixture.foreign_removal("a.md");

    let fresh = refused(fixture.apply(plan.clone())).plan;
    assert_eq!(fresh, plan);
    assert_eq!(fresh.conditions.last(), Some(&condition));
    fixture.refuses_with(&fresh, &[failed(condition)]);
    fixture.foreign("a.md", "A\n");
    fixture.previews_and_applies(&fresh);
    assert_eq!(fixture.read("c.md").as_deref(), Some("final\n"));

    let mut fixture = Fixture::with_schema(
        TAG_SCHEMA,
        &[("a.md", "---\ntags: [project]\n---\n"), ("b.md", "[[a]]\n")],
    );
    let plan = fixture.plan(vec![pushing_a_stray_tag()]);
    let unforced = super::refused_for(fixture.apply(plan.clone()));
    let [RefusedCheck::SchemaViolation { violation, .. }] = unforced.as_slice() else {
        panic!("the unforced plan refuses on the schema: {unforced:?}");
    };
    let failing = a_resolving(Resolves::none());
    let mut carrying = plan;
    carrying.force = true;
    carrying.conditions.push(failing.clone());
    let refusal = refused(fixture.apply(carrying));
    assert_eq!(refusal.checks, vec![failed(failing.clone())]);
    assert_eq!(refusal.forecast.forced, vec![violation.clone()]);
    assert_eq!(refusal.plan.conditions.last(), Some(&failing));
}

/// **Shape, recomposition, and contradicted-delete faults precede address
/// resolutions**, while a failed change-set entry and a failed address
/// resolution are both listed in order.
#[test]
fn plan_invalid_precedes_address_resolutions_and_mixed_conditions_list_both() {
    let failing = a_resolving(Resolves::none());

    let mut fixture = Fixture::new(&FILES);
    let mut missing = carrying(&fixture.plan(vec![moving("a.md", "d.md")]), failing.clone());
    missing
        .transitions
        .retain(|transition| transition.path != path("d.md"));
    assert_eq!(fixture.refuses_disagreeing(missing), vec![path("d.md")]);

    let mut fixture = Fixture::new(&FILES);
    let mut altered = carrying(&editing_c(&fixture), failing.clone());
    altered.transitions[0].after = present("not what the edit writes\n");
    assert_eq!(fixture.refuses_disagreeing(altered), vec![path("c.md")]);

    let mut fixture = Fixture::new(&[("a.md", "A\n"), ("b.md", "[[a]]\n")]);
    let mut contradicted = fixture.plan(vec![breaking("a.md")]);
    let norn_wire::OperationKind::DeleteDocument { backlinks, .. } =
        &mut contradicted.operations[0].kind
    else {
        panic!("a delete");
    };
    *backlinks = norn_wire::Backlinks::Forbidden;
    let contradicted = carrying(&contradicted, a_resolving(Resolves::one(path("a.md"))));
    assert_eq!(
        fixture.refuses_disagreeing(contradicted),
        vec![path("a.md")]
    );

    let mut fixture = Fixture::new(&FILES);
    let entry = super::link_entry(
        "b.md",
        "a",
        Resolves::one(path("a.md")),
        Resolves::one(path("a.md")),
    );
    let mut mixed = editing_c(&fixture);
    mixed.conditions.push(entry.clone());
    mixed.conditions.push(failing.clone());
    fixture.refuses_with(&mixed, &[failed(entry), failed(failing)]);
}

/// **A case-only respell of the target is judged at the spelling the plan
/// leaves.** `Note.md` becomes `note.md`: a condition recording `note.md`
/// holds, and one recording `Note.md` does not.
#[test]
fn a_recorded_path_is_judged_against_the_spelling_a_case_only_respell_leaves() {
    if !super::volume_folds(
        "a_recorded_path_is_judged_against_the_spelling_a_case_only_respell_leaves",
    ) {
        return;
    }
    let files = [("Note.md", "N\n"), ("b.md", "[[note]]\n")];
    let respelled = |fixture: &Fixture| fixture.plan(vec![moving("Note.md", "note.md")]);

    let mut fixture = Fixture::new(&files);
    let holds = wikilink_resolving("b.md", "note", Resolves::one(path("note.md")));
    let plan = carrying(&respelled(&fixture), holds);
    fixture.previews_and_applies(&plan);

    let mut fixture = Fixture::new(&files);
    let stale = wikilink_resolving("b.md", "note", Resolves::one(path("Note.md")));
    let plan = carrying(&respelled(&fixture), stale.clone());
    fixture.refuses_with(&plan, &[failed(stale)]);
}

impl Fixture {
    /// What applying `plan` cost the link index it was judged on.
    fn judgments_of_applying(&mut self, plan: &ResolvedPlan) -> crate::evidence::LinkJudgmentCost {
        let links = self.links();
        let index = links.index();
        let applier = super::Applier {
            anchor: &self.vault,
            root: self.root,
            exclusions: &self.exclusions,
            schema: &self.schema,
            shadows: &self.shadows,
            own_writes: &self.recorded,
            recorder: &self.tape,
            publishing: &|| true,
            overtaken: &|| false,
            links: &index,
            approving: None,
        };
        applied(applier.apply(plan.clone(), &std::cell::RefCell::new(&mut self.store)));
        index.link_judgment_cost()
    }
}

/// **Address resolutions cost one batched judgment of only the probed links**,
/// zero when none are carried, and add one judgment without full scans over
/// deletes with backlinks or creates with incoming links.
#[test]
fn address_resolutions_cost_one_judgment_without_full_scans() {
    let mut fixture = Fixture::new(&FILES);
    let plain = editing_c(&fixture);
    let cost = fixture.judgments_of_applying(&plain);
    assert_eq!((cost.judgments, cost.statements_executed), (0, 0));

    let mut fixture = Fixture::new(&FILES);
    fixture.write("b.md", "[[a]] [[b]] [[c]]\n");
    let mut plan = editing_c(&fixture);
    for (address, target) in [("a", "a.md"), ("b", "b.md"), ("c", "c.md")] {
        plan.conditions.push(wikilink_resolving(
            "b.md",
            address,
            Resolves::one(path(target)),
        ));
    }
    let cost = fixture.judgments_of_applying(&plan);
    assert_eq!((cost.judgments, cost.links_evaluated), (1, 3));
    assert_eq!(cost.full_scan_steps, 0);

    let del_files = [
        ("a.md", "A\n"),
        ("b.md", "[[a]]\n"),
        ("d.md", "[[a]]\n"),
        ("e.md", "[[a]]\n"),
        ("f.md", "[[a]]\n"),
    ];
    let mut fixture = Fixture::new(&del_files);
    let plain = fixture.plan(vec![breaking("a.md")]);
    let without = fixture.judgments_of_applying(&plain);
    let mut fixture = Fixture::new(&del_files);
    let mut plan = fixture.plan(vec![breaking("a.md")]);
    for holder in ["b.md", "d.md", "e.md"] {
        plan.conditions
            .push(wikilink_resolving(holder, "a", Resolves::none()));
    }
    let with = fixture.judgments_of_applying(&plan);
    assert_eq!(
        (
            with.judgments - without.judgments,
            with.links_evaluated - without.links_evaluated
        ),
        (1, 3)
    );
    assert_eq!(with.full_scan_steps, without.full_scan_steps);

    let create_files = [
        ("b.md", "[[new]]\n"),
        ("d.md", "[[new]]\n"),
        ("e.md", "[[new]]\n"),
        ("f.md", "[[new]]\n"),
    ];
    let mut fixture = Fixture::new(&create_files);
    let plain = fixture.plan(vec![creating("new.md", "N\n")]);
    let without = fixture.judgments_of_applying(&plain);
    let mut fixture = Fixture::new(&create_files);
    let mut plan = fixture.plan(vec![creating("new.md", "N\n")]);
    plan.conditions.push(wikilink_resolving(
        "b.md",
        "new",
        Resolves::one(path("new.md")),
    ));
    let with = fixture.judgments_of_applying(&plan);
    assert_eq!(
        (
            with.judgments - without.judgments,
            with.links_evaluated - without.links_evaluated
        ),
        (1, 1)
    );
    assert_eq!(with.full_scan_steps, without.full_scan_steps);
}
