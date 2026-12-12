//! The resolution change set's store half: what each link a plan reaches
//! resolves to before the plan and after it, read on one snapshot with the
//! plan's targets overlaid on the documents the store holds.
//!
//! Every case runs over a root that tells spellings apart and over one that
//! folds ASCII case, and the documents are derived from Markdown through the
//! text layer, as the host derives them.

use norn_store::{
    ContentModel, LinkChange, LinkFact, PathOverlay, PlanSide, ProbedLink, Provenance,
    ResolutionStatement, ResolutionWork, Snapshot, Store, StoredPathOrder, TargetNaming,
};
use std::collections::{BTreeMap, BTreeSet};

use norn_wire::{
    CandidateHead, Column, FindParams, LinkHealth, Pattern, Predicate, ResolutionTarget, Resolves,
    Unsatisfied, VaultAddress, VaultName,
};

use crate::common::known;
use crate::common::{Scratch, path};
use crate::health::derived;

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

/// The fingerprint the suite's schema is pinned under.
const SCHEMA: &str = "resolution-schema";

/// The declaration every plan here is judged under: `archive/**` kept out of
/// every class a target that does not name it opens.
fn declared() -> ContentModel {
    ContentModel::under(SCHEMA)
        .declare_ambiguity_ignore(Pattern::parse("archive/**").expect("a glob"))
}

/// One judged link as a case reads it: the holder after the plan, the
/// address as written, and what it resolves to before and after.
type Judged = (String, String, String, String);

/// A store over a root proven to have one case behaviour, its schema pinned.
struct Vault {
    _scratch: Scratch,
    store: Store,
    order: StoredPathOrder,
}

impl Vault {
    fn new(label: &str, order: StoredPathOrder) -> Self {
        let scratch = Scratch::new(label);
        let mut store = scratch.open_under(order);
        store
            .begin_request()
            .pin_vault_schema(SCHEMA.as_bytes(), SCHEMA)
            .expect("pinning the suite's schema");
        Vault {
            _scratch: scratch,
            store,
            order,
        }
    }

    /// Write each `(path, body)` in one changeset.
    fn write(&mut self, documents: &[(&str, &str)]) {
        let mut request = self.store.begin_request();
        request
            .apply_increment(
                norn_store::IncrementProvenance::Derived,
                documents
                    .iter()
                    .map(|(at, body)| norn_store::Change::Upsert(derived(at, body))),
                &[],
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("{:?}: a changeset: {refusal}", self.order));
    }

    /// Kill each document at `paths` in one changeset.
    fn kill(&mut self, paths: &[&str]) {
        let mut request = self.store.begin_request();
        request
            .apply_increment(
                norn_store::IncrementProvenance::Derived,
                paths.iter().map(|at| norn_store::Change::Death {
                    path: path(at),
                    provenance: Provenance::WatcherRemoval,
                }),
                &[],
                &declared(),
            )
            .unwrap_or_else(|refusal| panic!("{:?}: a changeset: {refusal}", self.order));
    }

    fn snapshot(&self) -> Snapshot {
        std::sync::Arc::new(self.store.open_reader().reader.expect("a reader"))
            .try_take()
            .expect("a handle nothing is reading holds its connection")
            .establish()
            .expect("a snapshot")
    }

    /// Every link the plan `overlay` with `probed` reaches, in the order the
    /// store hands them back, and what the judgment cost.
    fn judge(&self, overlay: &PathOverlay, probed: &[ProbedLink]) -> (Vec<Judged>, ResolutionWork) {
        let snapshot = self.snapshot();
        let mut judged = Vec::new();
        let work = snapshot
            .resolution_changes(overlay, probed, &declared(), |change| {
                judged.push(read(&change));
            })
            .unwrap_or_else(|refusal| panic!("{:?}: a judgment: {refusal}", self.order));
        (judged, work)
    }
}

/// `change` as a case reads it.
fn read(change: &LinkChange) -> Judged {
    let protocol = change
        .link
        .protocol
        .as_deref()
        .map(|protocol| format!("{protocol}://"))
        .unwrap_or_default();
    (
        change.holder.as_str().to_string(),
        format!("{protocol}{}", change.link.target),
        resolved(&change.before),
        resolved(&change.after),
    )
}

fn resolved(resolved: &Resolves) -> String {
    match resolved {
        Resolves::None {} => "none".to_string(),
        Resolves::One { path } => format!("one:{}", path.as_str()),
        Resolves::Several {} => "several".to_string(),
    }
}

fn judged(holder: &str, address: &str, before: &str, after: &str) -> Judged {
    (
        holder.to_string(),
        address.to_string(),
        before.to_string(),
        after.to_string(),
    )
}

/// The one link `body` writes, as the text layer reads it.
fn link(body: &str) -> LinkFact {
    let mut links = derived("probe.md", body).links;
    assert_eq!(links.len(), 1, "`{body}` writes one link");
    links.remove(0)
}

/// `body`'s one link, held at `after` after the plan and read from `before`
/// before it.
fn probed(before: &str, after: &str, body: &str, written: bool) -> ProbedLink {
    ProbedLink {
        before_holder: path(before),
        after_holder: path(after),
        link: link(body),
        written,
    }
}

/// A plan creating each of `created` and removing each of `removed`.
fn overlay(created: &[&str], removed: &[&str]) -> PathOverlay {
    let overlay = created.iter().fold(PathOverlay::new(), |overlay, at| {
        overlay.with(path(at), false, true)
    });
    removed
        .iter()
        .fold(overlay, |overlay, at| overlay.with(path(at), true, false))
}

fn both_orders(label: &str, case: impl Fn(Vault)) {
    for order in [Sensitive, Folding] {
        case(Vault::new(&format!("{label}-{order:?}"), order));
    }
}

/// Every link `overlay` reaches, each with the places among those the plan
/// reaches that it could name before the plan
/// ([`LinkChange::before_targets`]), sorted.
fn could_name(vault: &Vault, overlay: &PathOverlay) -> Vec<(String, Vec<String>)> {
    let snapshot = vault.snapshot();
    let mut named = Vec::new();
    snapshot
        .resolution_changes(overlay, &[], &declared(), |change| {
            named.push((
                address_of(&change),
                change
                    .before_targets
                    .iter()
                    .map(|target| target.as_str().to_string())
                    .collect(),
            ));
        })
        .unwrap_or_else(|refusal| panic!("{:?}: a judgment: {refusal}", vault.order));
    named.sort();
    named
}

/// `change`'s link's address as written, its protocol prefix included.
fn address_of(change: &LinkChange) -> String {
    match &change.link.protocol {
        Some(protocol) => format!("{protocol}://{}", change.link.target),
        None => change.link.target.clone(),
    }
}

// ---- base cases ----

/// **Creates, deletes, ambiguity, ignored places, rooted links, and exact-path
/// precedence over a plan.**
#[test]
fn plan_creates_deletes_ambiguity_ignored_rooted_and_exact_paths() {
    both_orders("resolution-base", |mut vault| {
        vault.write(&[
            ("b1.md", "[[a1]] and [[zzz]]\n"),
            ("x/a2.md", "alpha\n"),
            ("b2.md", "[[a2]]\n"),
            ("x/a3.md", "alpha\n"),
            ("b3.md", "[[a3]]\n\n[[archive/a3]]\n"),
            ("deep/notes/a4.md", "alpha\n"),
            ("b4.md", "[[vault://notes/a4]]\n"),
            ("deep/a/x.md", "x\n"),
            ("other/a/x.md", "x\n"),
            ("h_exact.md", "[[a/x]] [x](a/x.md)\n"),
        ]);

        // Create and delete move a link between none and one; unlinked stems stay silent.
        let (created, _) = vault.judge(&overlay(&["a1.md"], &[]), &[]);
        assert_eq!(created, [judged("b1.md", "a1", "none", "one:a1.md")]);
        vault.write(&[("a1.md", "alpha\n")]);
        let (removed, _) = vault.judge(&overlay(&[], &["a1.md"]), &[]);
        assert_eq!(removed, [judged("b1.md", "a1", "one:a1.md", "none")]);

        // A second document of the same stem makes a link ambiguous.
        let (ambiguous, _) = vault.judge(&overlay(&["y/a2.md"], &[]), &[]);
        assert_eq!(ambiguous, [judged("b2.md", "a2", "one:x/a2.md", "several")]);

        // Before-targets list only plan targets the link could name, excluding ignored places.
        vault.write(&[("y/a2.md", "alpha\n"), ("archive/a2.md", "alpha\n")]);
        let moving = PathOverlay::new()
            .with(path("x/a2.md"), true, false)
            .with(path("z/a2.md"), false, true)
            .with(path("archive/a2.md"), true, false);
        assert_eq!(
            could_name(&vault, &moving),
            [("a2".to_string(), vec!["x/a2.md".to_string()])]
        );

        // An ignored place joins only classes that explicitly name it.
        let (ignored, _) = vault.judge(&overlay(&["archive/a3.md"], &[]), &[]);
        assert_eq!(
            ignored,
            [
                judged("b3.md", "a3", "one:x/a3.md", "one:x/a3.md"),
                judged("b3.md", "archive/a3", "none", "one:archive/a3.md"),
            ]
        );

        // A `vault://` wikilink names the root path it spells, never a deeper copy.
        let (rooted, _) = vault.judge(&overlay(&["notes/a4.md"], &[]), &[]);
        assert_eq!(
            rooted,
            [judged(
                "b4.md",
                "vault://notes/a4",
                "none",
                "one:notes/a4.md"
            )]
        );

        // An exact-path document decides suffix links on the side it stands (ADR 0040).
        let (exact_created, _) = vault.judge(&overlay(&["a/x.md"], &[]), &[]);
        assert_eq!(
            exact_created,
            [
                judged("h_exact.md", "a/x", "several", "one:a/x.md"),
                judged("h_exact.md", "a/x.md", "several", "one:a/x.md"),
            ]
        );
        vault.write(&[("a/x.md", "x\n")]);
        let (exact_deleted, _) = vault.judge(&overlay(&[], &["a/x.md"]), &[]);
        assert_eq!(
            exact_deleted,
            [
                judged("h_exact.md", "a/x", "one:a/x.md", "several"),
                judged("h_exact.md", "a/x.md", "one:a/x.md", "several"),
            ]
        );
    });
}

/// **Moved holders, written vs. untouched probes, replaced paths, overlay
/// last-write deduplication, and unpinned-declaration refusal.**
#[test]
fn moved_written_replaced_overlay_dedup_and_unpinned_refusal() {
    both_orders("resolution-moved-replaced", |mut vault| {
        vault.write(&[
            ("x/a.md", "alpha\n"),
            ("x/b.md", "[t](./a.md)\n"),
            ("x/s.md", "# h\n\n[[#h]]\n"),
            ("k.md", "alpha\n"),
            ("bw.md", "[[k]]\n"),
            ("r.md", "alpha\n"),
            ("hr.md", "[[r]] [t](r.md)\n"),
            ("bo.md", "[[o]]\n"),
        ]);

        // Relative link in a moved document is read from its source before the plan.
        let moved_rel = overlay(&["y/b.md"], &["x/b.md"]);
        let (rel, _) = vault.judge(
            &moved_rel,
            &[probed("x/b.md", "y/b.md", "[t](./a.md)\n", false)],
        );
        assert_eq!(rel, [judged("y/b.md", "./a.md", "one:x/a.md", "none")]);

        // Anchor-only link in a moved document follows its holder.
        let moved_self = overlay(&["y/s.md"], &["x/s.md"]);
        let (anchor, _) = vault.judge(
            &moved_self,
            &[probed("x/s.md", "y/s.md", "[[#h]]\n", false)],
        );
        assert_eq!(anchor, [judged("y/s.md", "", "one:x/s.md", "one:y/s.md")]);

        // A written link is handed back; an untouched one is not.
        let keep_bw = PathOverlay::new().with(path("bw.md"), true, true);
        let (written, _) = vault.judge(&keep_bw, &[probed("bw.md", "bw.md", "[[k]]\n", true)]);
        assert_eq!(written, [judged("bw.md", "k", "one:k.md", "one:k.md")]);
        let (untouched, work) =
            vault.judge(&keep_bw, &[probed("bw.md", "bw.md", "[[k]]\n", false)]);
        assert_eq!(untouched, []);
        assert_eq!(
            work,
            ResolutionWork {
                overlay_targets_indexed: 1,
                ..ResolutionWork::default()
            }
        );

        // Replacing a path reaches links naming it with `members_moved = true`; keeping does not.
        let kept = PathOverlay::new().with(path("r.md"), true, true);
        assert_eq!(vault.judge(&kept, &[]).0, []);
        let replaced = PathOverlay::new().replacing(path("r.md"));
        let mut reached = Vec::new();
        vault
            .snapshot()
            .resolution_changes(&replaced, &[], &declared(), |change| {
                reached.push((read(&change), change.members_moved));
            })
            .expect("a judgment");
        reached.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(
            reached,
            [
                (judged("hr.md", "r", "one:r.md", "one:r.md"), true),
                (judged("hr.md", "r.md", "one:r.md", "one:r.md"), true),
            ]
        );

        // An overlay keeps each path once, as listed last.
        let dedup =
            PathOverlay::new()
                .with(path("o.md"), true, false)
                .with(path("o.md"), false, true);
        assert_eq!(dedup.len(), 1);
        assert_eq!(
            vault.judge(&dedup, &[]).0,
            [judged("bo.md", "o", "none", "one:o.md")]
        );

        // A declaration the snapshot does not pin is refused.
        let refused = vault.snapshot().resolution_changes(
            &overlay(&["o.md"], &[]),
            &[],
            &ContentModel::under("another-schema"),
            |_| {},
        );
        assert!(
            matches!(
                refused,
                Err(norn_store::PageRefusal::DeclarationNotPinned { .. })
            ),
            "{refused:?}"
        );
    });
}

// ---- links a plan reaches without changing what they name ----

/// **Reached documents, ambiguous reached targets, empty places, and
/// deduplication across multiple keys or reaching paths.**
#[test]
fn reached_documents_ambiguous_empty_places_and_dedup() {
    both_orders("resolution-reached", |mut vault| {
        vault.write(&[
            ("notes/a.md", "alpha\n"),
            ("b.md", "beta\n"),
            (
                "h1.md",
                "[[a]] [[notes/a]] [[a.md]] [[vault://notes/a]] [t](notes/a.md) [[b]]\n",
            ),
            ("x/amb.md", "alpha\n"),
            ("y/amb.md", "alpha\n"),
            ("h2.md", "[[amb]]\n"),
            (
                "h3.md",
                "[[Old Note]] [[old note]] [[Old Note.md]] [[sub/Old Note]] [[vault://Old Note]] [t](Old%20Note.md) [[v1]] [[v1.2]]\n",
            ),
            ("h4.md", "[[once]]\n"),
            ("h5.md", "[[v2.md]]\n"),
        ]);

        // A reached document hands back every link naming it, however spelled.
        let (mut reached, _) = vault.judge(&PathOverlay::new().reaching(path("notes/a.md")), &[]);
        reached.sort();
        let named = "one:notes/a.md";
        assert_eq!(
            reached,
            [
                judged("h1.md", "a", named, named),
                judged("h1.md", "a.md", named, named),
                judged("h1.md", "notes/a", named, named),
                judged("h1.md", "notes/a.md", named, named),
                judged("h1.md", "vault://notes/a", named, named),
            ]
        );

        // An ambiguous link lists the reached document in `before_targets` without `members_moved`.
        let mut amb = Vec::new();
        vault
            .snapshot()
            .resolution_changes(
                &PathOverlay::new().reaching(path("x/amb.md")),
                &[],
                &declared(),
                |change| {
                    amb.push((
                        read(&change),
                        change.members_moved,
                        change
                            .before_targets
                            .iter()
                            .map(|target| target.as_str().to_string())
                            .collect::<Vec<_>>(),
                    ));
                },
            )
            .expect("a judgment");
        assert_eq!(
            amb,
            [(
                judged("h2.md", "amb", "several", "several"),
                false,
                vec!["x/amb.md".to_string()]
            )]
        );

        // An empty place reaches every link that could name a document there under the comparison key.
        let place = |at: &str| {
            could_name(&vault, &PathOverlay::new().reaching(path(at)))
                .into_iter()
                .filter(|(_, places)| places.iter().any(|named| named == at))
                .map(|(address, _)| address)
                .collect::<Vec<_>>()
        };
        let mut note = vec![
            "Old Note",
            "Old Note.md",
            "Old%20Note.md",
            "old note",
            "vault://Old Note",
        ];
        note.sort_unstable();
        assert_eq!(place("Old Note.md"), note, "{:?}", vault.order);
        assert_eq!(place("v1.2.md"), ["v1.2"], "{:?}", vault.order);

        // A link reached both by a change and by a reached place is judged once.
        let plan_once = overlay(&["once.md"], &[]).reaching(path("x/once.md"));
        assert_eq!(
            vault.judge(&plan_once, &[]).0,
            [judged("h4.md", "once", "none", "one:once.md")]
        );

        // A `.md` link held under two changed keys is judged once.
        let (two_keys, work) = vault.judge(&overlay(&["v2.md.md", "v2.md"], &[]), &[]);
        assert_eq!(two_keys, [judged("h5.md", "v2.md", "none", "several")]);
        assert_eq!(work.links_evaluated, 1);
    });
}

// ---- robustness ----

/// **Landed plan progress, landed head targets, and case-variant renames.**
#[test]
fn landed_targets_and_case_variant_renames() {
    both_orders("resolution-landed-case", |mut vault| {
        vault.write(&[
            ("old/a.md", "alpha\n"),
            ("b1.md", "[[a]]\n\n[[n]]\n"),
            ("0/m.md", "landed\n"),
            ("a/m.md", "a\n"),
            ("z/m.md", "z\n"),
            ("b2.md", "[[m]]\n"),
            ("Notes/Case.md", "alpha\n"),
            ("b3.md", "[[notes/case]]\n"),
        ]);

        // Progress already landed in the store answers identically to before it landed.
        let plan = overlay(&["n.md"], &["old/a.md"]);
        let (first, _) = vault.judge(&plan, &[]);
        assert_eq!(
            first,
            [
                judged("b1.md", "a", "one:old/a.md", "none"),
                judged("b1.md", "n", "none", "one:n.md"),
            ]
        );
        vault.write(&[("n.md", "landed\n")]);
        vault.kill(&["old/a.md"]);
        assert_eq!(vault.judge(&plan, &[]).0, first);

        // A landed target heading its class still leaves two stored documents to read.
        assert_eq!(
            vault.judge(&overlay(&["0/m.md"], &[]), &[]).0,
            [judged("b2.md", "m", "several", "several")]
        );

        // A case-variant rename updates the resolved spelling on either root.
        assert_eq!(
            vault
                .judge(&overlay(&["notes/case.md"], &["Notes/Case.md"]), &[])
                .0,
            [judged(
                "b3.md",
                "notes/case",
                "one:Notes/Case.md",
                "one:notes/case.md"
            )]
        );
    });
}

/// **Directory-mark gaps across rooted, relative, same-note, and stem links,
/// plus zero probes when no mark exists.**
#[test]
fn directory_mark_gaps_across_link_forms() {
    use norn_wire::TargetGap::{Marked, None as Unmarked};
    both_orders("resolution-directory-gaps", |mut vault| {
        vault.write(&[
            (
                "ref.md",
                "[a](/locked/gone.md) [b](/open/gone.md) [c](/locked/new.md) [d](/open/new.md)\n",
            ),
            ("locked/gone.md", "gone\n"),
            ("open/gone.md", "gone\n"),
            ("ref2.md", "[[locked/brand]] [r](./locked/brand.md)\n"),
        ]);
        let plan = overlay(
            &["locked/new.md", "open/new.md"],
            &["locked/gone.md", "open/gone.md"],
        );
        let gaps = |vault: &Vault, plan: &PathOverlay, probes: &[ProbedLink]| {
            let mut gaps = BTreeMap::new();
            let work = vault
                .snapshot()
                .resolution_changes(plan, probes, &declared(), |change| {
                    gaps.insert(
                        (
                            change.holder.as_str().to_string(),
                            change.link.target.clone(),
                        ),
                        (change.before_gap, change.after_gap),
                    );
                })
                .unwrap_or_else(|refusal| panic!("{:?}: a judgment: {refusal}", vault.order));
            let dir_probes = work
                .ran
                .iter()
                .filter(|ran| **ran == ResolutionStatement::DirectoryMarks)
                .count();
            (gaps, dir_probes)
        };

        let (unmarked, dir_probes) = gaps(&vault, &plan, &[]);
        assert_eq!(dir_probes, 0);
        assert!(
            unmarked.values().all(|g| *g == (Unmarked, Unmarked)),
            "{unmarked:?}"
        );

        vault
            .store
            .begin_request()
            .record_finding(&crate::health::directory_mark("locked"))
            .unwrap();
        let (marked, dir_probes) = gaps(&vault, &plan, &[]);
        assert_eq!(
            marked,
            BTreeMap::from([
                (
                    ("ref.md".into(), "/locked/gone.md".into()),
                    (Unmarked, Marked)
                ),
                (
                    ("ref.md".into(), "/locked/new.md".into()),
                    (Marked, Unmarked)
                ),
                (
                    ("ref.md".into(), "/open/gone.md".into()),
                    (Unmarked, Unmarked)
                ),
                (
                    ("ref.md".into(), "/open/new.md".into()),
                    (Unmarked, Unmarked)
                ),
            ])
        );
        // Each of the four links is held under two path keys, probed in turn
        // until one is marked: both of each `open/` link's, the first of each `locked/` link's.
        assert_eq!(
            dir_probes, 6,
            "one probe per path key of a link resolving to nothing"
        );

        // Same-note and stem links carry no gap; a relative path link beneath the mark carries it.
        let (forms, _) = gaps(
            &vault,
            &overlay(&["locked/brand.md"], &[]),
            &[probed(
                "locked/brand.md",
                "locked/brand.md",
                "[[#heading]]\n",
                true,
            )],
        );
        assert_eq!(
            forms,
            BTreeMap::from([
                (
                    ("locked/brand.md".into(), String::new()),
                    (Unmarked, Unmarked)
                ),
                (
                    ("ref2.md".into(), "locked/brand".into()),
                    (Unmarked, Unmarked)
                ),
                (
                    ("ref2.md".into(), "./locked/brand.md".into()),
                    (Marked, Unmarked)
                ),
            ])
        );
    });
}

/// **A mass delete no link reaches costs a statement per chunk of the keys it
/// changes, and no statement per key.**
#[test]
fn a_link_free_mass_delete_costs_a_statement_per_chunk_of_its_keys() {
    const DEATHS: usize = 180;
    let mut vault = Vault::new("resolution-mass-delete", Sensitive);
    let paths: Vec<String> = (0..DEATHS).map(|at| format!("d/{at:05}.md")).collect();
    let documents: Vec<(&str, &str)> = paths.iter().map(|at| (at.as_str(), "alpha\n")).collect();
    vault.write(&documents);
    let plan = paths.iter().fold(PathOverlay::new(), |overlay, at| {
        overlay.with(path(at), true, false)
    });

    let snapshot = vault.snapshot();
    let before = snapshot.counters().statements_executed();
    let work = snapshot
        .resolution_changes(&plan, &[], &declared(), |change| {
            panic!("no link reaches the deleted documents: {change:?}")
        })
        .expect("a judgment");
    let keys = (DEATHS * 3) as u64;
    assert_eq!(
        snapshot.counters().statements_executed() - before,
        1 + keys.div_ceil(256),
        "the pin's read and one occupancy read per 256 of the {keys} keys"
    );
    assert_eq!(
        work,
        ResolutionWork {
            ran: vec![ResolutionStatement::Occupied; keys.div_ceil(256) as usize],
            overlay_targets_indexed: DEATHS as u64,
            ..ResolutionWork::default()
        }
    );
    assert_eq!(snapshot.counters().full_scan_steps(), 0);
}

/// **The keys a hub's in-links share are resolved once, and the head read
/// for each is bounded by the targets it could name.**
#[test]
fn a_hubs_in_links_resolve_one_key_once() {
    both_orders("resolution-hub", |mut vault| {
        let holders: Vec<String> = (0..20).map(|at| format!("in/{at:02}.md")).collect();
        let mut documents: Vec<(&str, &str)> = holders
            .iter()
            .map(|at| (at.as_str(), "[[hub]]\n"))
            .collect();
        documents.push(("hub.md", "the hub\n"));
        vault.write(&documents);
        let (judged_links, work) = vault.judge(&overlay(&[], &["hub.md"]), &[]);
        assert_eq!(judged_links.len(), 20);
        assert!(
            judged_links
                .iter()
                .all(|(_, _, before, after)| before == "one:hub.md" && after == "none")
        );
        assert_eq!(work.links_evaluated, 20);
        assert_eq!(work.keys_resolved, 1);
        assert_eq!(work.head_rows, 1);
        assert_eq!(
            work.ran,
            [
                ResolutionStatement::Occupied,
                ResolutionStatement::KeyLinks,
                ResolutionStatement::Heads,
            ],
            "one occupancy read, one page of the hub key's links, one head read"
        );
    });
}

/// **A stem's targets and multi-key places are read once per key however many
/// links hold them, sharing one target list per key and eligibility.**
#[test]
fn a_stems_targets_and_multi_key_places_are_read_once_across_holders() {
    const MOVED: usize = 20;
    let single_stem = |holders: usize| {
        let mut vault = Vault::new(&format!("resolution-stem-{holders}"), Sensitive);
        let moved: Vec<String> = (0..MOVED).map(|at| format!("a/{at:04}/t.md")).collect();
        let held: Vec<String> = (0..holders).map(|at| format!("h/{at:04}.md")).collect();
        let mut documents: Vec<(&str, &str)> =
            moved.iter().map(|at| (at.as_str(), "a task\n")).collect();
        documents.extend(held.iter().map(|at| (at.as_str(), "[[t]]\n")));
        vault.write(&documents);
        let plan = (0..MOVED).fold(PathOverlay::new(), |overlay, at| {
            overlay
                .with(path(&format!("a/{at:04}/t.md")), true, false)
                .with(path(&format!("b/{at:04}/t.md")), false, true)
        });
        assert_eq!(plan.len(), 2 * MOVED);
        let (judged_links, work) = vault.judge(&plan, &[]);
        assert_eq!(judged_links.len(), holders);
        assert!(
            judged_links
                .iter()
                .all(|(_, _, before, after)| before == "several" && after == "several")
        );
        assert_eq!(work.links_evaluated, holders as u64);
        work.targets_read
    };
    let few = single_stem(10);
    let many = single_stem(60);
    assert_eq!(few, many);
    assert_eq!(few, 2 * MOVED as u64, "the stem's targets, each read once");

    let multi_key = |holders: usize| {
        let mut vault = Vault::new(&format!("resolution-reductions-{holders}"), Sensitive);
        let moved: Vec<String> = (0..MOVED)
            .map(|at| {
                format!(
                    "a/{at:04}/{}.md",
                    if at.is_multiple_of(2) { "t.md" } else { "t" }
                )
            })
            .collect();
        let held: Vec<String> = (0..holders).map(|at| format!("h/{at:04}.md")).collect();
        let mut documents: Vec<(&str, &str)> =
            moved.iter().map(|at| (at.as_str(), "a task\n")).collect();
        documents.extend(held.iter().enumerate().map(|(at, holder)| {
            let body = if at.is_multiple_of(2) {
                "[[t.md]]\n"
            } else {
                "[[t]]\n"
            };
            (holder.as_str(), body)
        }));
        vault.write(&documents);
        let plan = moved.iter().fold(PathOverlay::new(), |overlay, origin| {
            overlay.with(path(origin), true, false).with(
                path(&origin.replacen("a/", "b/", 1)),
                false,
                true,
            )
        });
        let snapshot = vault.snapshot();
        let mut named: BTreeMap<String, BTreeSet<Vec<String>>> = BTreeMap::new();
        let mut lists: Vec<std::sync::Arc<[norn_store::DocumentPath]>> = Vec::new();
        let work = snapshot
            .resolution_changes(&plan, &[], &declared(), |change| {
                for list in change.before_targets.lists() {
                    if !lists.iter().any(|seen| std::sync::Arc::ptr_eq(seen, list)) {
                        lists.push(std::sync::Arc::clone(list));
                    }
                }
                let mut places: Vec<String> = change
                    .before_targets
                    .iter()
                    .map(|place| place.as_str().to_string())
                    .collect();
                places.sort();
                named
                    .entry(change.link.target.clone())
                    .or_default()
                    .insert(places);
            })
            .expect("a judgment");
        assert_eq!(work.links_evaluated, holders as u64);
        let mut stems = moved.clone();
        stems.sort();
        let stem: Vec<String> = stems
            .iter()
            .filter(|at| at.ends_with("/t.md"))
            .cloned()
            .collect();
        assert_eq!(
            named,
            BTreeMap::from([
                ("t".to_string(), BTreeSet::from([stem])),
                ("t.md".to_string(), BTreeSet::from([stems])),
            ]),
            "each link names every moved document its keys could name"
        );
        assert_eq!(
            lists.len(),
            3,
            "one shared list per key and file eligibility, however many links"
        );
        work.targets_read
    };
    assert_eq!(multi_key(10), multi_key(60));
}

/// **A key's targets are read once per judgment however its links
/// interleave with another key's.**
#[test]
fn two_stems_links_taken_in_turn_read_each_stems_targets_once() {
    const MOVED: usize = 20;
    const BLOCK: usize = 256;
    let work = |blocks: usize| {
        let mut vault = Vault::new(&format!("resolution-turns-{blocks}"), Sensitive);
        let moved: Vec<String> = (0..MOVED)
            .map(|at| {
                format!(
                    "a/{at:04}/{}.md",
                    if at.is_multiple_of(2) { "t" } else { "u" }
                )
            })
            .collect();
        vault.write(
            &moved
                .iter()
                .map(|at| (at.as_str(), "a task\n"))
                .collect::<Vec<_>>(),
        );
        let plan = moved.iter().fold(PathOverlay::new(), |overlay, origin| {
            overlay.with(path(origin), true, false).with(
                path(&origin.replacen("a/", "b/", 1)),
                false,
                true,
            )
        });
        let probes: Vec<ProbedLink> = (0..blocks)
            .flat_map(|block| {
                let stem = if block.is_multiple_of(2) { "t" } else { "u" };
                let holder = format!("h/{block:04}.md");
                std::iter::repeat_n(
                    probed(&holder, &holder, &format!("[[{stem}]]\n"), true),
                    BLOCK,
                )
            })
            .collect();
        let (judged_links, work) = vault.judge(&plan, &probes);
        assert_eq!(judged_links.len(), blocks * BLOCK);
        assert!(
            judged_links
                .iter()
                .all(|(_, _, before, after)| before == "several" && after == "several")
        );
        (work.targets_read, work.head_rows, work.keys_resolved)
    };

    let few = work(2);
    let many = work(6);

    assert_eq!(few, many, "(targets read, head rows, keys resolved)");
    assert_eq!(few.0, 2 * MOVED as u64, "each stem's targets, read once");
}

/// **What a judgment keeps between chunks costs each chunk its own keys,
/// never the keys kept for the whole judgment.**
#[test]
fn a_chunks_cache_upkeep_visits_its_own_keys_never_the_keys_kept_for_the_judgment() {
    let work = |moved: usize| {
        let mut vault = Vault::new(&format!("resolution-upkeep-{moved}"), Sensitive);
        let origins: Vec<String> = (0..moved)
            .map(|at| format!("a/{at:04}/t{at:04}.md"))
            .collect();
        let held: Vec<(String, String)> = (0..moved)
            .map(|at| (format!("h/{at:04}.md"), format!("[[t{at:04}]]\n")))
            .collect();
        let mut documents: Vec<(&str, &str)> =
            origins.iter().map(|at| (at.as_str(), "a task\n")).collect();
        documents.extend(held.iter().map(|(at, body)| (at.as_str(), body.as_str())));
        vault.write(&documents);
        let plan = origins.iter().fold(PathOverlay::new(), |overlay, origin| {
            overlay.with(path(origin), true, false).with(
                path(&origin.replacen("a/", "b/", 1)),
                false,
                true,
            )
        });
        let probes: Vec<ProbedLink> = (0..moved)
            .flat_map(|at| {
                let holder = format!("p/{at:04}.md");
                [
                    probed(&holder, &holder, &format!("[[t{at:04}]]\n"), true),
                    probed(&holder, &holder, &format!("[[n{at:04}]]\n"), true),
                ]
            })
            .collect();
        let (judged_links, work) = vault.judge(&plan, &probes);
        assert_eq!(judged_links.len(), 3 * moved);
        (work.keys_swept, work.links_evaluated)
    };

    let few = work(100);
    let many = work(200);

    assert_eq!(many.1, 2 * few.1, "twice the links judged");
    assert!(
        // Two chunks of 256 links, where the halves split a chunk apart.
        many.0 <= 2 * few.0 + 512,
        "the keys swept grow as the links do: {few:?} then {many:?}"
    );
    assert!(
        many.0 <= 2 * many.1,
        "each chunk visits its own keys and the chunk before's: {many:?}"
    );
}

/// What judging a plan that creates `new/index.md` cost over `vault` holding
/// `members` documents `{place}/aNNNN/index.md` beside `zz/index.md` and
/// `holder.md` linking `[[index]]`: the links it judged, its work, and the
/// steps its snapshot took.
fn create_beside(
    mut vault: Vault,
    place: &str,
    members: usize,
) -> (Vec<Judged>, ResolutionWork, u64) {
    let paths: Vec<String> = (0..members)
        .map(|at| format!("{place}/a{at:04}/index.md"))
        .collect();
    let mut documents: Vec<(&str, &str)> =
        paths.iter().map(|at| (at.as_str(), "index\n")).collect();
    documents.push(("zz/index.md", "index\n"));
    documents.push(("holder.md", "[[index]]\n"));
    vault.write(&documents);

    let snapshot = vault.snapshot();
    let before = snapshot.counters().vm_steps();
    let mut judged_links = Vec::new();
    let work = snapshot
        .resolution_changes(
            &overlay(&["new/index.md"], &[]),
            &[],
            &declared(),
            |change| {
                judged_links.push(read(&change));
            },
        )
        .expect("a judgment");
    assert_eq!(snapshot.counters().full_scan_steps(), 0);
    (judged_links, work, snapshot.counters().vm_steps() - before)
}

/// [`create_beside`] over ten and over one hundred fifty members at `place`,
/// each on a fresh store under `order`.
fn create_beside_few_and_many(
    order: StoredPathOrder,
    place: &str,
) -> [(Vec<Judged>, ResolutionWork, u64); 2] {
    [10, 150].map(|members| {
        create_beside(
            Vault::new(
                &format!("resolution-beside-{order:?}-{place}-{members}"),
                order,
            ),
            place,
            members,
        )
    })
}

/// **A key's head work is independent of ignored or admitted class size, and
/// each admitting count's run is bounded independently.**
#[test]
fn a_heads_work_is_independent_of_ignored_and_admitted_class_size() {
    for (order, place) in [
        (Sensitive, "archive"),
        (Folding, "archive"),
        (Folding, "Archive"),
    ] {
        let at = format!("{order:?} {place}");
        let [(few, few_work, few_steps), (many, many_work, many_steps)] =
            create_beside_few_and_many(order, place);
        let expected = vec![judged("holder.md", "index", "one:zz/index.md", "several")];
        assert_eq!(few, expected, "{at}");
        assert_eq!(many, expected, "{at}");
        assert_eq!(few_work.links_evaluated, 1, "{at}");
        assert_eq!(few_work.keys_resolved, 1, "{at}");
        assert_eq!(few_work.head_rows, 1, "{at}");
        assert_eq!(many_work, few_work, "{at}");
        assert_eq!(
            many_steps, few_steps,
            "{at}: more ignored members moved the judgment's steps"
        );
    }

    for order in [Sensitive, Folding] {
        let [(few, few_work, few_steps), (many, many_work, many_steps)] =
            create_beside_few_and_many(order, "x");
        let expected = vec![judged("holder.md", "index", "several", "several")];
        assert_eq!(few, expected, "{order:?}");
        assert_eq!(many, expected, "{order:?}");
        assert_eq!(few_work.keys_resolved, 1, "{order:?}");
        assert_eq!(few_work.head_rows, 3, "{order:?}");
        assert_eq!(many_work, few_work, "{order:?}");
        assert_eq!(
            many_steps, few_steps,
            "{order:?}: more admitted members moved the judgment's steps"
        );
    }

    // Across admitting counts, each count's run is cut to its bound.
    both_orders("resolution-two-counts", |mut vault| {
        vault.write(&[
            ("p/archive/index.md", "p\n"),
            ("q/archive/index.md", "q\n"),
            ("r/archive/index.md", "r\n"),
            ("s/archive/index.md", "s\n"),
            ("archive/index.md", "ignored\n"),
            ("holder.md", "[[archive/index]]\n"),
        ]);
        let (judged_links, work) = vault.judge(&overlay(&["new/archive/index.md"], &[]), &[]);
        assert_eq!(
            judged_links,
            [judged(
                "holder.md",
                "archive/index",
                "one:archive/index.md",
                "one:archive/index.md"
            )]
        );
        assert_eq!(work.keys_resolved, 1);
        assert_eq!(work.head_rows, 4);
    });
}

// ---- a target named over a plan ----

/// What `address` names over the plan `overlay` on `vault`, as the door reads
/// it, headed where it names several after the plan.
fn named(vault: &Vault, overlay: &PathOverlay, address: &str) -> TargetNaming {
    named_headed(vault, overlay, address, PlanSide::After)
}

/// What `address` names over the plan `overlay` on `vault`, headed where it
/// names several on the side `headed`.
fn named_headed(
    vault: &Vault,
    overlay: &PathOverlay,
    address: &str,
    headed: PlanSide,
) -> TargetNaming {
    vault
        .snapshot()
        .target_naming(overlay, address, headed, &declared())
        .unwrap_or_else(|refusal| panic!("{:?}: naming `{address}`: {refusal}", vault.order))
        .0
}

fn wire(text: &str) -> norn_wire::DocumentPath {
    norn_wire::DocumentPath::new(text).expect("a document path")
}

/// What the store's own reads say `address` names on `vault`: every document
/// a find's `resolves` part matches, and, where it matches several, the head
/// a links-to part reports of them.
fn read_naming(vault: &Vault, address: &str) -> (Resolves, Option<CandidateHead>) {
    let target = ResolutionTarget::new(address).expect("a target");
    let find = |predicate: Predicate| {
        vault
            .snapshot()
            .find(
                &FindParams::new(VaultAddress::name(VaultName::new("notes").expect("a name")))
                    .with_predicates([predicate])
                    .with_limit(500),
                &declared(),
            )
            .expect("a find")
    };
    let resolved = find(Predicate::resolves(target.clone()));
    match &resolved.rows[..] {
        [] => (Resolves::none(), None),
        [one] => (Resolves::one(one.path.clone()), None),
        _ => {
            let reported = find(Predicate::links_to(target));
            let [Unsatisfied::LinksToAmbiguous { candidates, .. }] = &reported.unsatisfied[..]
            else {
                panic!("`{address}` names several, and its links-to part reported {reported:?}");
            };
            (Resolves::several(), Some(candidates.clone()))
        }
    }
}

/// **Target naming on each side of a plan, batched target naming, and
/// heading the before-side when asked.**
#[test]
fn target_naming_sides_batched_and_before_head() {
    both_orders("target-naming-core", |mut vault| {
        vault.write(&[("x/a.md", "a\n"), ("b.md", "b\n")]);
        let plan = overlay(&["y/c.md"], &["x/a.md"]);
        assert_eq!(
            named(&vault, &plan, "a"),
            TargetNaming::new(Resolves::one(wire("x/a.md")), Resolves::none(), None)
        );
        assert_eq!(
            named(&vault, &plan, "b"),
            TargetNaming::new(
                Resolves::one(wire("b.md")),
                Resolves::one(wire("b.md")),
                None
            )
        );
        assert_eq!(
            named(&vault, &plan, "c"),
            TargetNaming::new(Resolves::none(), Resolves::one(wire("y/c.md")), None)
        );
        assert_eq!(
            named(&vault, &plan, "zzz"),
            TargetNaming::new(Resolves::none(), Resolves::none(), None)
        );

        // Add a second `a` so batched and before-side heading both exercise ambiguity.
        vault.write(&[("y/a.md", "a\n")]);
        let batch_plan = overlay(&["y/c.md"], &["b.md"]);
        let addresses = ["a", "b", "c", "zzz"];
        let (namings, _) = vault
            .snapshot()
            .target_namings(&batch_plan, &addresses, PlanSide::After, &declared())
            .expect("a naming of every address");
        let alone: Vec<TargetNaming> = addresses
            .iter()
            .map(|address| named(&vault, &batch_plan, address))
            .collect();
        assert_eq!(namings, alone);
        assert!(namings[0].candidates.is_some(), "{namings:?}");

        let disambig = overlay(&[], &["y/a.md"]);
        let (before, candidates) = read_naming(&vault, "a");
        assert_eq!(
            named_headed(&vault, &disambig, "a", PlanSide::Before),
            TargetNaming::new(before, Resolves::one(wire("x/a.md")), candidates)
        );
        assert_eq!(
            named(&vault, &disambig, "a"),
            TargetNaming::new(Resolves::several(), Resolves::one(wire("x/a.md")), None)
        );
    });
}

/// A deeper vault file does not displace the exact-document count when the
/// exact candidates fill the head, even though both kinds supply rows.
#[test]
fn a_target_head_counts_exact_documents_past_its_bound_beside_a_deeper_file() {
    let mut vault = Vault::new("target-naming-mixed-exact-head", Sensitive);
    let paths: Vec<String> = (0..8u8)
        .map(|bits| {
            let stem: String = "abc"
                .chars()
                .enumerate()
                .map(|(at, letter)| {
                    if bits & (1 << at) == 0 {
                        letter
                    } else {
                        letter.to_ascii_uppercase()
                    }
                })
                .collect();
            format!("{stem}.png.md")
        })
        .collect();
    let documents: Vec<(&str, &str)> = paths.iter().map(|at| (at.as_str(), "x\n")).collect();
    vault.write(&documents);
    vault
        .store
        .begin_request()
        .apply_increment(
            norn_store::IncrementProvenance::Derived,
            [norn_store::Change::FileBirth {
                path: path("deep/abc.png"),
            }],
            &[],
            &declared(),
        )
        .expect("a deeper file sharing the documents' class");
    let naming = named(&vault, &PathOverlay::new(), "abc.png");
    assert_eq!(naming.before, Resolves::several());
    assert_eq!(naming.after, Resolves::several());
    let head = naming.candidates.expect("an ambiguous head");
    assert_eq!(head.total(), 8);
    assert_eq!(
        head.candidates()
            .iter()
            .map(|candidate| candidate.path.as_str())
            .collect::<Vec<_>>(),
        [
            "ABC.png.md",
            "ABc.png.md",
            "AbC.png.md",
            "Abc.png.md",
            "aBC.png.md"
        ]
    );
}

/// **A target naming several documents after a plan carries the head of
/// them, as a store built at the plan's after-state reads it.**
#[test]
fn a_target_naming_several_after_a_plan_is_headed_as_the_store_built_there_reads_it() {
    let stored: Vec<(String, String)> = (0..7)
        .map(|at| (format!("f{at}/c.md"), "c\n".to_string()))
        .chain([
            ("x/a.md".to_string(), "a\n".to_string()),
            ("y/a.md".to_string(), "a\n".to_string()),
            ("archive/a.md".to_string(), "a\n".to_string()),
            ("p/q/d.md".to_string(), "d\n".to_string()),
        ])
        .collect();
    let documents: Vec<(&str, &str)> = stored
        .iter()
        .map(|(at, body)| (at.as_str(), body.as_str()))
        .collect();
    let plans: [(&[&str], &[&str], &[&str]); 3] = [
        (&["z/a.md"], &["y/a.md"], &["a", "x/a", "archive/a"]),
        (
            &["e/c.md", "f9/c.md"],
            &["f0/c.md", "f3/c.md"],
            &["c", "f1/c"],
        ),
        (&["r/q/d.md"], &[], &["d", "q/d"]),
    ];
    for order in [Sensitive, Folding] {
        let mut was = Vault::new(&format!("target-naming-head-{order:?}-before"), order);
        was.write(&documents);
        for (created, removed, addresses) in plans {
            let label = format!(
                "target-naming-head-{order:?}-{}-after",
                created[0].replace('/', "-")
            );
            let mut is = Vault::new(&label, order);
            let after: Vec<(&str, &str)> = documents
                .iter()
                .filter(|(at, _)| !removed.contains(at))
                .copied()
                .chain(created.iter().map(|at| (*at, "new\n")))
                .collect();
            is.write(&after);
            let plan = overlay(created, removed);
            for address in addresses {
                let naming = named(&was, &plan, address);
                let (after, candidates) = read_naming(&is, address);
                assert_eq!(
                    (naming.after, naming.candidates),
                    (after, candidates),
                    "{order:?}: `{address}` over {created:?} created and {removed:?} removed"
                );
                assert_eq!(
                    naming.before,
                    read_naming(&was, address).0,
                    "{order:?}: `{address}` before the plan"
                );
            }
        }
    }
}

// ---- the store's own reads as the oracle ----

/// A deterministic draw, so every run judges the same vaults and plans.
struct Draw(u64);

impl Draw {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[(self.next() as usize) % from.len()]
    }
}

/// Where drawn documents stand: nested, ignored by the declaration, and
/// spelled in another case.
const FOLDERS: &[&str] = &["", "x/", "y/", "x/z/", "archive/", "X/"];
/// The stems drawn documents are named by, a dotted one among them.
const STEMS: &[&str] = &["a", "b", "v1", "v1.2", "A", "c"];
/// The links a drawn document holds: suffix, rooted, relative, attachment
/// and empty addresses, in both syntaxes.
const LINKS: &[&str] = &[
    "[[a]]",
    "[[x/a]]",
    "[[z/a]]",
    "[[vault://x/a]]",
    "[t](a.md)",
    "[t](../a.md)",
    "[t](z/b.md)",
    "[[#h]]",
    "[t](#h)",
    "[[v1.2]]",
    "[[v1]]",
    "[[archive/a]]",
    "[[A]]",
    "[[b.md]]",
    "[[c]]",
];

/// The targets each drawn plan names, as a delete's `rewrite_to` would.
const TARGETS: &[&str] = &[
    "a",
    "x/a",
    "z/a",
    "v1.2",
    "v1",
    "A",
    "c",
    "archive/a",
    "b.md",
];

/// Every link the document at `at` holds, keyed by syntax, address and
/// offset, with what the store's own find reads it as resolving to.
fn found_links(vault: &Vault, at: &str) -> BTreeMap<(String, String, Option<u64>), String> {
    let found = vault
        .snapshot()
        .find(
            &FindParams::new(VaultAddress::name(VaultName::new("notes").expect("a name")))
                .with_predicates([Predicate::path(at)])
                .with_columns([Column::links()]),
            &declared(),
        )
        .expect("a find");
    let [row] = &found.rows[..] else {
        panic!("`{at}` is not one row: {:?}", found.rows);
    };
    let links = known(row.links.as_ref().expect("the links column")).clone();
    assert_eq!(
        links.total,
        links.items.len() as u64,
        "every link of `{at}`"
    );
    links
        .items
        .iter()
        .map(|link| {
            let protocol = link
                .protocol
                .as_deref()
                .map(|protocol| format!("{protocol}://"))
                .unwrap_or_default();
            let resolves = match link.health() {
                LinkHealth::Healthy => {
                    format!(
                        "one:{}",
                        link.targets.as_ref().expect("known targets").candidates()[0]
                            .path
                            .as_str()
                    )
                }
                LinkHealth::Ambiguous => "several".to_string(),
                _ => "none".to_string(),
            };
            (
                (
                    format!("{:?}", link.family),
                    format!("{protocol}{}", link.target),
                    link.span.map(|span| span.byte_offset),
                ),
                resolves,
            )
        })
        .collect()
}

/// One drawn trial: a vault, a plan of deletes, moves and creates over it,
/// and every link the door says the plan moves compared with the store's
/// own reads of a store holding the vault before the plan and of one built
/// at the vault after it. Answers how many moved links were compared.
fn trial(order: StoredPathOrder, seed: u64) -> Result<usize, String> {
    let mut draw = Draw(seed);
    let identity = |at: &str| match order {
        Sensitive => at.to_string(),
        Folding => at.to_ascii_lowercase(),
    };
    let mut before: BTreeMap<String, String> = BTreeMap::new();
    for _ in 0..4 + draw.next() % 7 {
        let at = format!("{}{}.md", draw.pick(FOLDERS), draw.pick(STEMS));
        if before.keys().all(|held| identity(held) != identity(&at)) {
            let body: String = (0..draw.next() % 4)
                .map(|_| format!("{}\n\n", draw.pick(LINKS)))
                .collect();
            before.insert(at, format!("# h\n\n{body}"));
        }
    }
    let mut after = before.clone();
    let mut targets: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    let taken = |after: &BTreeMap<String, String>, targets: &BTreeMap<String, _>, at: &str| {
        after
            .keys()
            .chain(targets.keys())
            .any(|held| identity(held) == identity(at))
    };
    for at in before.keys() {
        match draw.next() % 5 {
            0 => {
                after.remove(at);
                targets.insert(at.clone(), (true, false));
            }
            1 => {
                let to = format!("{}{}.md", draw.pick(FOLDERS), draw.pick(STEMS));
                if !taken(&after, &targets, &to) {
                    let body = after.remove(at).expect("a document the vault holds");
                    after.insert(to.clone(), body);
                    targets.insert(at.clone(), (true, false));
                    targets.insert(to.clone(), (false, true));
                    sources.insert(to, at.clone());
                }
            }
            _ => {}
        }
    }
    let to = format!("{}{}.md", draw.pick(FOLDERS), draw.pick(STEMS));
    if !taken(&after, &targets, &to) {
        after.insert(to.clone(), "# h\n".to_string());
        targets.insert(to, (false, true));
    }

    let built = |side: &str, documents: &BTreeMap<String, String>| {
        let mut vault = Vault::new(&format!("resolution-oracle-{order:?}-{seed}-{side}"), order);
        let documents: Vec<(&str, &str)> = documents
            .iter()
            .map(|(at, body)| (at.as_str(), body.as_str()))
            .collect();
        vault.write(&documents);
        vault
    };
    let was = built("before", &before);
    let is = built("after", &after);

    let mut expected = BTreeSet::new();
    for holder in after.keys() {
        let source = sources.get(holder).unwrap_or(holder);
        if !before.contains_key(source) {
            continue;
        }
        let then = found_links(&was, source);
        for (link, now) in found_links(&is, holder) {
            let resolved = &then[&link];
            if *resolved != now {
                expected.insert((holder.clone(), link.1, link.2, resolved.clone(), now));
            }
        }
    }

    let overlay = targets
        .iter()
        .fold(PathOverlay::new(), |overlay, (at, (was, is))| {
            overlay.with(path(at), *was, *is)
        });
    let probed: Vec<ProbedLink> = sources
        .iter()
        .flat_map(|(to, from)| {
            derived(to, &after[to])
                .links
                .into_iter()
                .map(|link| ProbedLink {
                    before_holder: path(from),
                    after_holder: path(to),
                    link,
                    written: false,
                })
        })
        .collect();
    let mut moved = BTreeSet::new();
    was.snapshot()
        .resolution_changes(&overlay, &probed, &declared(), |change| {
            let (holder, address, before, after) = read(&change);
            if before != after {
                moved.insert((
                    holder,
                    address,
                    change.link.span.map(|span| span.byte_offset),
                    before,
                    after,
                ));
            }
        })
        .map_err(|refusal| format!("the door refused: {refusal}"))?;
    for address in TARGETS {
        let (naming, _) = was
            .snapshot()
            .target_naming(&overlay, address, PlanSide::After, &declared())
            .map_err(|refusal| format!("the door refused to name `{address}`: {refusal}"))?;
        let read = (read_naming(&was, address).0, read_naming(&is, address));
        if (&naming.before, (&naming.after, &naming.candidates))
            != (&read.0, (&read.1.0, &read.1.1))
        {
            return Err(format!(
                "{order:?} seed {seed}\nbefore {before:#?}\nplan {targets:?}\n`{address}` named \
                 {naming:?}\nthe store's reads name {read:?}"
            ));
        }
    }
    if moved != expected {
        return Err(format!(
            "{order:?} seed {seed}\nbefore {before:#?}\nplan {targets:?}\nmoved from {sources:?}\n\
             missing {:#?}\nspurious {:#?}",
            expected.difference(&moved).collect::<Vec<_>>(),
            moved.difference(&expected).collect::<Vec<_>>(),
        ));
    }
    Ok(expected.len())
}

/// **The door agrees with the store rebuilt at the plan's after-state.**
#[test]
fn the_door_agrees_with_the_store_rebuilt_at_the_after_state() {
    let mut compared = 0;
    for order in [Sensitive, Folding] {
        for seed in 0..6 {
            compared += trial(order, seed).unwrap_or_else(|failure| panic!("{failure}"));
        }
    }
    assert!(
        compared > 0,
        "the draws moved no link, so nothing was compared"
    );
}
