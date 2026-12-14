//! The planning workload the memory lanes run, shared by the two suites that
//! run it: `norn-host`'s `memory` heap pairs, through a host in a child of
//! that test binary, and `norn`'s `serve_memory` peak, through the wire on a
//! real `norn serve`.
//!
//! **One workload, one spelling.** The subjects planted beside a generated
//! tree, the schema they are attached under, the writes they plan and how
//! many targets each lands are fixed here, so the heap pairs and the
//! resident-set ceiling are statements about the same plans. Each suite drives
//! the plans through its own surface and holds what came back to the pins and
//! guards below.
//!
//! The workload is fixed at both per-PR profiles, so only the vault's size
//! varies between them: a `set --where` matching [`SET_MATCHES`] planted
//! documents, a move of a hub that [`HUB_IN_LINKS`] documents link by its bare
//! stem, so its cascade rewrites each of them, a delete of a document no link
//! names, and a repair over [`REPAIR_FIELD_DOCS`] documents breaching two
//! field rules each, a misplaced document [`REPAIR_ROUTE_IN_LINKS`] documents
//! link by its path, and one holder that needs every fix family the repair
//! planner has: a link following a move, a similarity rewrite, a closest
//! heading, a `one_of` member and a tag. Its move-following fix needs a
//! tombstone, so a suite renames [`MOVED_AWAY`] to [`MOVED_LIVE`] from outside
//! norn once the vault is attached and waits for the host to derive the move.
#![allow(clippy::disallowed_methods)] // Harness scaffolding: planting a generated tree the suite owns.

use std::path::Path;

use norn_wire::{
    ApplyReport, AuthoredValue, ChangesetOutcome, DocumentPath, LinkFamily, OperationKind,
    RepairAdvisories, ResolvedPlan, TargetResult, WriteTarget,
};

/// The frontmatter field the `set --where` matches and rewrites. No
/// generated document carries it, so the documents it matches are the
/// planted ones alone, at both profiles.
pub const SET_FIELD: &str = "memory_plan_wave";

/// The value the planted documents carry in [`SET_FIELD`], and the one the
/// set writes.
pub const SET_FROM: &str = "flip";
pub const SET_TO: &str = "flipped";

/// How many documents the `set --where` matches.
pub const SET_MATCHES: usize = 10;

/// Where the hub the workload moves stands, and where it is moved to. No
/// generated document shares either stem.
pub const HUB_FROM: &str = "memory-plan-hub/memory-plan-hub.md";
pub const HUB_TO: &str = "memory-plan-moved/memory-plan-moved-hub.md";

/// The hub's stem, which its in-links name, and the folder they stand under.
const HUB_STEM: &str = "memory-plan-hub";
const HUB_LINKS_DIR: &str = "memory-plan-hub-links";

/// How many documents link the hub by its bare stem, so its move plans a
/// cascade of as many rewrites.
pub const HUB_IN_LINKS: usize = 20;

/// The document the workload deletes, which no link names.
pub const DELETED: &str = "memory-plan-delete/memory-plan-lonely.md";

/// The vault schema the workload is attached under. Its rules read the repair
/// workload's documents alone, by the `memory_plan_kind` they carry, which no
/// generated document does: one repairs a document's `memory_plan_state` by a
/// synonym and its missing `memory_plan_owner` by a default, one answers a
/// `memory_plan_choice` outside its `one_of` by its closest member, and one
/// routes a misplaced document into `0-memory-plan-repair/routed/`. The
/// declared `regression` tag makes every undeclared tag a finding, the
/// generated documents' too, which sort after the workload and so stand
/// outside the repair's batch. No rule reads the set, hub or delete subjects,
/// so the schema leaves those plans as they were.
pub const SCHEMA: &str = "version: 1
tags: { declared: [regression], undeclared: report }
rules:
  memory-plan-fields:
    match: { frontmatter: { memory_plan_kind: fixable } }
    one_of:
      memory_plan_state: { values: [open, closed], synonyms: { complete: closed } }
    required:
      memory_plan_owner: { default: me }
  memory-plan-near:
    match: { frontmatter: { memory_plan_kind: near } }
    one_of:
      memory_plan_choice: { values: [azure, teal] }
  memory-plan-route:
    match: { frontmatter: { memory_plan_kind: routed } }
    allowed_paths: { paths: ['0-memory-plan-repair/routed/**'], route: '0-memory-plan-repair/routed/' }
";

/// How many documents breach the synonym rule and the default rule, two
/// findings each.
pub const REPAIR_FIELD_DOCS: usize = 5;

/// How many documents link the misplaced document by its path. A move keeps a
/// bare stem valid, so only a path link is rewritten.
pub const REPAIR_ROUTE_IN_LINKS: usize = 20;

/// The repair's batch: every planted finding, the holder's five included, and
/// none of the generated documents' tag findings.
pub const REPAIR_LIMIT: u32 = 2 * REPAIR_FIELD_DOCS as u32 + 1 + 5;

/// The misplaced document's stem, and the folder its in-links stand under,
/// before every generated path.
const REPAIR_ROUTED_STEM: &str = "memory-plan-repair-routed";
const REPAIR_LINKS_DIR: &str = "0-memory-plan-repair/links";

/// The document a suite renames from outside norn once the vault is attached,
/// and where it renames it to, so the holder's link to it is a link a
/// tombstone follows.
pub const MOVED_AWAY: &str = "0-memory-plan-repair/old-move.md";
pub const MOVED_LIVE: &str = "0-memory-plan-repair/moved-live.md";

/// The document carrying every fix family, and the prefix every repair
/// operation and rewrite stays under.
const HOLDER: &str = "0-memory-plan-repair/zz-holder.md";
const REPAIR_PREFIX: &str = "0-memory-plan-repair/";

/// What each planned write writes, as its apply answers its targets: the
/// set's matches, the hub with its in-links' rewrites and its new place, and
/// the deleted document.
pub const WRITES: [(&str, usize); 3] = [
    ("set", SET_MATCHES),
    ("move", HUB_IN_LINKS + 2),
    ("delete", 1),
];

/// What the repair writes, as its apply answers its targets: each field
/// document, the routed document's two places, each in-link's rewrite, and
/// the holder carrying every fix family.
pub const REPAIR_WRITE: (&str, usize) =
    ("repair", REPAIR_FIELD_DOCS + 2 + REPAIR_ROUTE_IN_LINKS + 1);

/// Every write the workload lands, in the order a suite lands them.
pub const WRITES_AND_REPAIR: [(&str, usize); 4] = [WRITES[0], WRITES[1], WRITES[2], REPAIR_WRITE];

/// How many documents [`plant`] plants, the holder's three targets included.
pub const PLANTED: usize =
    SET_MATCHES + 1 + HUB_IN_LINKS + 1 + REPAIR_FIELD_DOCS + 1 + REPAIR_ROUTE_IN_LINKS + 4;

/// How many more documents the vault derives once every write has landed than
/// the tree held before [`plant`]: every planted one, less the one deleted.
/// The rename from outside norn keeps the count.
pub const ADDED_ONCE_LANDED: usize = PLANTED - 1;

/// Plant the workload into the vault at `root`, before anything attaches it:
/// [`SCHEMA`] as its schema, and every subject above. `root/.norn` must stand.
pub fn plant(root: &Path) -> std::io::Result<()> {
    let plant = |at: &str, content: &[u8]| -> std::io::Result<()> {
        let path = root.join(at);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::write(&path, content)
    };
    std::fs::write(root.join(".norn/schema.yaml"), SCHEMA)?;
    for at in 0..SET_MATCHES {
        plant(
            &format!("memory-plan-set/{at:04}.md"),
            format!("---\n{SET_FIELD}: {SET_FROM}\n---\na matched document\n").as_bytes(),
        )?;
    }
    plant(HUB_FROM, b"the hub\n")?;
    for at in 0..HUB_IN_LINKS {
        plant(
            &format!("{HUB_LINKS_DIR}/{at:04}.md"),
            format!("See [[{HUB_STEM}]].\n").as_bytes(),
        )?;
    }
    plant(DELETED, b"no link names me\n")?;
    for at in 0..REPAIR_FIELD_DOCS {
        plant(
            &format!("0-memory-plan-repair/fields/{at:04}.md"),
            b"---\nmemory_plan_kind: fixable\nmemory_plan_state: complete\n---\na repairable document\n",
        )?;
    }
    plant(
        &format!("0-memory-plan-repair/loose/{REPAIR_ROUTED_STEM}.md"),
        b"---\nmemory_plan_kind: routed\n---\na misplaced document\n",
    )?;
    for at in 0..REPAIR_ROUTE_IN_LINKS {
        plant(
            &format!("{REPAIR_LINKS_DIR}/{at:04}.md"),
            format!("See [[0-memory-plan-repair/loose/{REPAIR_ROUTED_STEM}]].\n").as_bytes(),
        )?;
    }
    plant(MOVED_AWAY, b"# Unique memory followed document\n")?;
    plant(
        "0-memory-plan-repair/qzxvbnjkpl.md",
        b"# Rare similarity target\n",
    )?;
    plant(
        "0-memory-plan-repair/heading-target.md",
        b"# Important Heading\n",
    )?;
    plant(
        HOLDER,
        b"---\nmemory_plan_kind: near\nmemory_plan_choice: azur\n---\n#regressiom [[old-move]] [[qzxvbnjkpx]] [[heading-target#Important Headinh]]\n",
    )
}

/// Refuse a repair preview other than the one the workload plants for: every
/// field fix, the route with one rewrite per in-link, and the holder's five
/// fixes, all inside the workload's folder, planned from computed advisories
/// with no finding skipped.
pub fn check_repair_preview(plan: &ResolvedPlan) -> Result<(), String> {
    let fixes = plan.operations.len();
    let rewrites: usize = plan
        .operations
        .iter()
        .map(|operation| operation.cascade.len())
        .sum();
    if (fixes, rewrites) != (2 * REPAIR_FIELD_DOCS + 1 + 5, REPAIR_ROUTE_IN_LINKS) {
        return Err(format!(
            "the repair planned {fixes} fixes and {rewrites} rewrites, not the field fixes, the \
             route cascade and the holder's five fixes"
        ));
    }
    let held = DocumentPath::new(HOLDER).expect("the holder's path");
    for kind in [
        OperationKind::rewrite_link(held.clone(), LinkFamily::Wikilink, "old-move", "moved-live"),
        OperationKind::rewrite_link(
            held.clone(),
            LinkFamily::Wikilink,
            "qzxvbnjkpx",
            "qzxvbnjkpl",
        ),
        OperationKind::rewrite_anchor(
            held.clone(),
            LinkFamily::Wikilink,
            "heading-target",
            "Important Headinh",
            "Important Heading",
        ),
        OperationKind::set_frontmatter(
            WriteTarget::path(held.clone()),
            "memory_plan_choice",
            AuthoredValue::string("azure"),
        ),
        OperationKind::rewrite_tag(held, "regressiom", "regression"),
    ] {
        if !plan
            .operations
            .iter()
            .any(|operation| operation.kind == kind)
        {
            return Err(format!("the repair planned no {kind:?}"));
        }
    }
    for operation in &plan.operations {
        let paths: Vec<&DocumentPath> = match &operation.kind {
            OperationKind::SetFrontmatter { target, .. } => match target.as_path() {
                Some(path) => vec![path],
                None => return Err(format!("a repair fix with no path: {target:?}")),
            },
            OperationKind::MoveDocument { from, to } => vec![from, to],
            OperationKind::RewriteLink { path, .. }
            | OperationKind::RewriteAnchor { path, .. }
            | OperationKind::RewriteTag { path, .. } => vec![path],
            other => return Err(format!("an unexpected repair operation: {other:?}")),
        };
        let outside = paths
            .into_iter()
            .chain(operation.cascade.iter().map(|rewrite| &rewrite.path))
            .find(|path| !path.as_str().starts_with(REPAIR_PREFIX));
        if let Some(path) = outside {
            return Err(format!("the repair reached `{path}`, outside its workload"));
        }
    }
    let Some(provenance) = plan.provenance.as_ref() else {
        return Err("the repair plan carries no provenance".to_string());
    };
    if !matches!(provenance.advisories, Some(RepairAdvisories::Computed(_))) {
        return Err(format!(
            "the repair computed no advisories: {:?}",
            provenance.advisories
        ));
    }
    if !provenance.skipped.is_empty() {
        return Err(format!(
            "every planted finding has a fix, and the repair skipped {:?}",
            provenance.skipped
        ));
    }
    Ok(())
}

/// The plan `write`'s preview answered with, or why the answer is none.
pub fn previewed(write: &str, report: ApplyReport) -> Result<ResolvedPlan, String> {
    match report {
        ApplyReport::Previewed { plan, .. } => Ok(plan),
        other => Err(format!("the {write} preview answered {other:?}")),
    }
}

/// How many targets `write`'s apply wrote, refused unless its changeset
/// committed and every target came back as written.
///
/// **A target answered as found cost the apply no write**, because it already
/// stood at its after-state; counting it would let a plan that landed nothing
/// pass as one that landed its targets.
pub fn landed(write: &str, report: ApplyReport) -> Result<usize, String> {
    let ApplyReport::Applied {
        changeset, targets, ..
    } = report
    else {
        return Err(format!("the {write} apply answered {report:?}"));
    };
    if changeset != ChangesetOutcome::Committed {
        return Err(format!(
            "the {write} apply committed no changeset: {changeset:?}"
        ));
    }
    let unwritten: Vec<_> = targets
        .iter()
        .filter(|target| target.result != TargetResult::Wrote)
        .collect();
    if !unwritten.is_empty() {
        return Err(format!(
            "the {write} apply came back with targets it did not write: {unwritten:?}"
        ));
    }
    Ok(targets.len())
}

/// Refuse a landing other than the workload's: every write of
/// [`WRITES_AND_REPAIR`], in order, writing as many targets as it pins.
pub fn landed_as_pinned(landed: &[(&str, usize)]) -> Result<(), String> {
    if landed != WRITES_AND_REPAIR {
        return Err(format!(
            "the planning workload landed {landed:?} where it lands {WRITES_AND_REPAIR:?}, so the \
             reading is not a reading over its plans"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::{AppliedTarget, RootIdentity, VaultAddress, VaultName};

    fn applied(changeset: ChangesetOutcome, results: &[TargetResult]) -> ApplyReport {
        let plan = ResolvedPlan::new(
            VaultAddress::name(VaultName::new("notes").unwrap()),
            RootIdentity::from_device_and_inode(1, 2),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let targets = results
            .iter()
            .enumerate()
            .map(|(at, result)| {
                AppliedTarget::new(DocumentPath::new(format!("{at}.md")).unwrap(), *result)
            })
            .collect();
        ApplyReport::applied(plan, changeset, targets, Vec::new(), Vec::new())
    }

    /// A landing counts only targets the apply wrote, in a changeset that
    /// committed: a target found at its after-state, a healing changeset or a
    /// preview is refused rather than counted as a cheap landing.
    #[test]
    fn a_landing_counts_only_targets_written_in_a_committed_changeset() {
        let wrote = [TargetResult::Wrote, TargetResult::Wrote];
        assert_eq!(
            landed("set", applied(ChangesetOutcome::Committed, &wrote)),
            Ok(2)
        );
        let found = landed(
            "set",
            applied(
                ChangesetOutcome::Committed,
                &[TargetResult::Wrote, TargetResult::Found],
            ),
        )
        .expect_err("a found target");
        assert!(found.contains("did not write"), "{found}");
        let healing = landed("set", applied(ChangesetOutcome::Healing, &wrote))
            .expect_err("a changeset that did not commit");
        assert!(healing.contains("committed no changeset"), "{healing}");
        let ApplyReport::Applied { plan, .. } = applied(ChangesetOutcome::Committed, &wrote) else {
            unreachable!()
        };
        let preview = ApplyReport::previewed(
            plan,
            norn_wire::Forecast::new(Vec::new(), Vec::new(), Vec::new()),
        );
        assert!(landed("set", preview).is_err());
    }

    /// A workload is held to every write landing as pinned, so one that was
    /// skipped, landed nothing or ran out of order fails its reading.
    #[test]
    fn a_planning_reading_stands_only_on_every_write_landing_as_pinned() {
        assert_eq!(landed_as_pinned(&WRITES_AND_REPAIR), Ok(()));
        let skipped: Vec<_> = WRITES_AND_REPAIR[..3].to_vec();
        assert!(landed_as_pinned(&skipped).is_err());
        let mut empty = WRITES_AND_REPAIR;
        empty[0].1 = 0;
        assert!(landed_as_pinned(&empty).is_err());
        let mut reordered = WRITES_AND_REPAIR;
        reordered.swap(0, 1);
        assert!(landed_as_pinned(&reordered).is_err());
    }
}
