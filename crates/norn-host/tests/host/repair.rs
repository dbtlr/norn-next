//! **The `repair` verb, end to end**: `Host::repair` over a real vault and a
//! real attachment.
//!
//! The verb's core is pinned over a schema declaring no fix: the findings a
//! request selects are read in batches of whole documents in path order,
//! every one is left alone for the reason it has, the plan that comes back is
//! the resolved plan an apply would land (none of it), and the provenance it
//! carries counts what remains, names where the next batch continues, and
//! decides nothing an apply does. Declared fixes are pinned over schemas of
//! their own: a missing required field filled from its rule default, a value
//! outside a closed set replaced by its synonym's member (a list's elements
//! one by one into one change), a forbidden field removed or renamed, and
//! each reason such a fix is skipped for; a misplaced document moved into the
//! folder its rule's route names, its move's link cascade with it, and each
//! reason such a route is skipped for, a cascade that may respell a link a
//! rule reads by value among them. Derived fixes are pinned over schemas of
//! their own, each through a preview then an apply: a shape mismatch wrapped
//! or unwrapped, a boolean spelled by case written as the boolean, a value
//! differing from a closed set's member by case or white space written as the
//! member, the excluded classes, the request's threshold taking effect alike
//! in both modes, and a declared fix outranking the derived answer. Over a
//! schema declaring every kind of fix, that the validator flags nothing a repair wrote.
use crate::attach;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_host::ReloadRefusal;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuthoredValue, ChangesetOutcome, Citation, CitedFinding,
    Confidence, Cursor, DocumentPath, ErrorDetail, ErrorEnvelope, FieldChange, FindingKind,
    FindingSelector, Operation, OperationId, OperationKind, PagedRows, PlanDocument, Predicate,
    Provenance, ReasonCode, RepairParams, RequiredField, RequiredFieldHead, ResolvedPlan,
    SetParams, Severity, SkipReason, SkippedCandidates, SkippedFinding, Unsatisfied,
    ValidateParams, ValidateReport, ValueCandidate, ValueCandidateHead, VaultAddress, WriteTarget,
};

/// The generated profile every case here attaches.
const PROFILE: &str = "tiny";

/// The schema the batch cases pin: one rule, so a task missing its `status`
/// or holding one outside its closed set is a finding that cites it. It
/// declares no default, so no finding here has a fix.
const SCHEMA: &str = "version: 1\nrules:\n  tasks:\n    severity: error\n    match: {frontmatter: {type: task}}\n    required:\n      status:\n    one_of:\n      status: {values: [todo, done]}\n";

/// Where every document the cases judge stands, so a path predicate leaves
/// the profile's own documents out.
const FOLDER: &str = "zz-repair/";

/// The documents the cases judge, in the path order a repair reads them, and
/// the findings each one stands under:
///
/// - `a.md` is a task missing its `status` (`field/required-missing`) and
///   names a document nothing holds (`link/broken`);
/// - `b.md` is a task holding `status: stalled` (`field/not-one-of`);
/// - `c.md` opens a frontmatter block it never closes
///   (`document/frontmatter-unclosed`);
/// - `d.md` is a task holding `status: stalled` and names a document nothing
///   holds;
/// - `e.md` has a body that is not UTF-8 (`document/body-bytes-not-utf8`).
const DOCUMENTS: [(&str, &[u8]); 5] = [
    ("a.md", b"---\ntype: task\n---\nSee [[nowhere-a]].\n"),
    ("b.md", b"---\ntype: task\nstatus: stalled\n---\n# B\n"),
    ("c.md", b"---\ntype: task\n# C\n"),
    (
        "d.md",
        b"---\ntype: task\nstatus: stalled\n---\nSee [[nowhere-d]].\n",
    ),
    (
        "e.md",
        b"---\ntype: task\nstatus: done\n---\n\xff\xfe body\n",
    ),
];

/// How many findings the documents stand under: two, one, one, two, one.
const FINDINGS: usize = 7;

/// A sandbox and a vault holding [`DOCUMENTS`] under [`SCHEMA`], attached.
fn a_vault(label: &str) -> (Sandbox, attach::Vault, attach::ServingHost) {
    a_vault_holding(label, &DOCUMENTS)
}

/// A sandbox and a vault holding `documents`, each named beneath [`FOLDER`],
/// under [`SCHEMA`], attached.
fn a_vault_holding(
    label: &str,
    documents: &[(&str, &[u8])],
) -> (Sandbox, attach::Vault, attach::ServingHost) {
    a_vault_under(label, SCHEMA, documents)
}

/// A sandbox and a vault holding `documents`, each named beneath [`FOLDER`],
/// under `schema`, attached.
fn a_vault_under(
    label: &str,
    schema: &str,
    documents: &[(&str, &[u8])],
) -> (Sandbox, attach::Vault, attach::ServingHost) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), PROFILE).unmeasured();
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).expect("write the schema");
    for (name, bytes) in documents {
        let at = vault.path().join(FOLDER).join(name);
        std::fs::create_dir_all(at.parent().expect("a parent folder")).expect("make the folder");
        std::fs::write(at, bytes).expect("write a document");
    }
    let host = vault.host();
    (sandbox, vault, host)
}

fn address(vault: &attach::Vault) -> VaultAddress {
    VaultAddress::name(vault.name().clone())
}

/// A repair of the documents [`DOCUMENTS`] holds, in `mode`.
fn repairing(vault: &attach::Vault, mode: ApplyMode) -> RepairParams {
    RepairParams::new(address(vault), mode).with_predicates([Predicate::path(format!("{FOLDER}*"))])
}

/// The plan a repair answered, previewed or applied.
fn planned(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ApplyReport {
    answered
        .expect("the repair is answered")
        .wait()
        .expect("the repair answers a report")
        .report
}

/// The resolved plan a previewed repair answered.
fn previewed(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ResolvedPlan {
    match planned(answered) {
        ApplyReport::Previewed { plan, .. } => plan,
        other => panic!("a preview answered {other:?}"),
    }
}

/// The provenance a plan carries.
fn provenance(plan: &ResolvedPlan) -> &Provenance {
    plan.provenance
        .as_ref()
        .expect("a repair plan carries its provenance")
}

/// The refusal a repair answered.
fn refused(answered: Result<norn_host::PendingApply, ErrorEnvelope>) -> ErrorEnvelope {
    match answered {
        Ok(pending) => pending.wait().expect_err("the repair was refused"),
        Err(refusal) => refusal,
    }
}

/// Every finding a validate of `kinds` over the repair's documents stands
/// under: its id, and the path and kind it is filed at. The validate is the
/// independent account of what a repair selects.
fn standing(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    narrowing: impl FnOnce(ValidateParams) -> ValidateParams,
) -> BTreeMap<u64, (String, FindingKind)> {
    let request = ValidateParams::new(address(vault))
        .with_predicates([Predicate::path(format!("{FOLDER}*"))])
        .with_limit(1000);
    let answered = host
        .validate(&narrowing(request))
        .expect("a validate answers");
    let ValidateReport::Findings { page, .. } = answered.answer.report else {
        panic!("a validate answered a tally");
    };
    page.rows
        .into_iter()
        .map(|row| (row.id, (row.path.as_str().to_string(), row.kind)))
        .collect()
}

/// The finding ids a plan's provenance skipped, in the order it lists them.
fn skipped_ids(plan: &ResolvedPlan) -> Vec<u64> {
    provenance(plan)
        .skipped
        .iter()
        .map(|skipped| skipped.finding)
        .collect()
}

/// The paths of the findings a plan skipped, resolved through `by_id`.
fn skipped_paths(plan: &ResolvedPlan, by_id: &BTreeMap<u64, (String, FindingKind)>) -> Vec<String> {
    skipped_ids(plan)
        .into_iter()
        .map(|id| {
            by_id
                .get(&id)
                .unwrap_or_else(|| panic!("finding {id} is no finding of the selection"))
                .0
                .rsplit('/')
                .next()
                .expect("a file name")
                .to_string()
        })
        .collect()
}

/// **A document that does not read is skipped as unreadable**: a frontmatter
/// block that never closes, and a body that is not UTF-8, which the derivation
/// quarantines.
#[test]
fn a_document_that_does_not_read_is_skipped_as_unreadable() {
    let (_sandbox, vault, host) = a_vault("host-repair-unreadable");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let by_id = standing(&host, &vault, |request| request);

    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));

    let unreadable: Vec<_> = provenance(&plan)
        .skipped
        .iter()
        .filter(|skipped| skipped.reason == SkipReason::Unreadable)
        .map(|skipped| by_id[&skipped.finding].clone())
        .collect();
    assert_eq!(
        unreadable,
        [
            (format!("{FOLDER}c.md"), FindingKind::FrontmatterUnclosed),
            (format!("{FOLDER}e.md"), FindingKind::BodyBytesNotUtf8),
        ]
    );
}

/// Every Markdown document under `root` and the schema, with the bytes each
/// holds: the vault's own files, which the host's bookkeeping files beside
/// them come and go among.
fn tree_bytes(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, at: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(at).expect("read a folder") {
            let path = entry.expect("an entry").path();
            let kind = std::fs::symlink_metadata(&path)
                .expect("a file's kind")
                .file_type();
            if kind.is_dir() {
                walk(root, &path, into);
            } else if kind.is_file()
                && (path.extension().is_some_and(|ext| ext == "md")
                    || path.ends_with(".norn/schema.yaml"))
            {
                let name = path
                    .strip_prefix(root)
                    .expect("beneath the root")
                    .display()
                    .to_string();
                into.insert(name, std::fs::read(&path).expect("read a file"));
            }
        }
    }
    let mut into = BTreeMap::new();
    walk(root, root, &mut into);
    into
}

/// **A batch whose limit falls inside a document extends through it, the next
/// batch begins at the next document, and across the batches every selected
/// finding appears exactly once.**
#[test]
fn a_batch_never_splits_a_document_and_the_batches_cover_every_finding_once() {
    let (_sandbox, vault, host) = a_vault("host-repair-batches");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let by_id = standing(&host, &vault, |request| request);

    // A limit of one falls inside a.md's two findings.
    let mut batches = Vec::new();
    let mut request = repairing(&vault, ApplyMode::Preview).with_limit(1);
    loop {
        let plan = previewed(host.repair(request.clone()));
        let next = provenance(&plan).cursor.clone();
        batches.push(skipped_paths(&plan, &by_id));
        match next {
            Some(cursor) => request = request.with_after(*cursor),
            None => break,
        }
    }

    assert_eq!(
        batches,
        [
            vec!["a.md", "a.md"],
            vec!["b.md"],
            vec!["c.md"],
            vec!["d.md", "d.md"],
            vec!["e.md"],
        ]
    );
}

/// **The first batch carries the exact count that remains after it; a
/// continuation carries none; the last batch carries no cursor; one batch that
/// covers everything says nothing remains and carries no cursor.**
#[test]
fn the_first_batch_counts_what_remains_and_the_last_names_no_cursor() {
    let (_sandbox, vault, host) = a_vault("host-repair-remaining");
    let _lease = attach::attach_and_wait(&host, vault.name());

    let first = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_limit(3)));
    // a.md's two findings and b.md's: three read, and c.md, d.md and e.md's
    // four remain.
    assert_eq!(provenance(&first).skipped.len(), 3);
    assert_eq!(provenance(&first).remaining, Some(4));
    let cursor = provenance(&first)
        .cursor
        .clone()
        .expect("more remain, so the batch names where the next begins");

    let rest = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_after(*cursor)));
    assert_eq!(provenance(&rest).skipped.len(), 4);
    assert_eq!(provenance(&rest).remaining, None);
    assert_eq!(provenance(&rest).cursor, None);

    let whole = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));
    assert_eq!(provenance(&whole).skipped.len(), FINDINGS);
    assert_eq!(provenance(&whole).remaining, Some(0));
    assert_eq!(provenance(&whole).cursor, None);
}

/// **An apply's first batch counts what remains as its preview did, before
/// its own writes change the findings.** a.md's missing `status` fills from
/// its default and its broken link stays, so the first batch (a.md, at a limit
/// of two) fixes one selected finding and skips one; the three tasks after it
/// each stand under one. The count is the selection's total before the batch
/// less the batch's findings, though the apply leaves the selection one
/// smaller.
#[test]
fn an_applys_first_batch_counts_what_remains_before_its_own_writes() {
    let defaulting = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-remaining-before-writes",
        defaulting,
        &[
            ("a.md", b"---\ntype: task\n---\nSee [[nowhere-a]].\n"),
            ("b.md", b"---\ntype: task\n---\n"),
            ("c.md", b"---\ntype: task\n---\n"),
            ("d.md", b"---\ntype: task\n---\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let selected = standing(&host, &vault, |request| request).len() as u64;
    assert_eq!(selected, 5);

    let preview = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_limit(2)));
    let ApplyReport::Applied { plan: apply, .. } =
        planned(host.repair(repairing(&vault, ApplyMode::Apply).with_limit(2)))
    else {
        panic!("the repair applies");
    };

    let in_batch = |plan: &ResolvedPlan| {
        let cited: usize = provenance(plan)
            .citations
            .iter()
            .map(|citation| citation.findings.len())
            .sum();
        (cited + provenance(plan).skipped.len()) as u64
    };
    assert_eq!(in_batch(&apply), 2, "{:?}", provenance(&apply));
    assert_eq!(provenance(&apply).remaining, provenance(&preview).remaining);
    assert_eq!(
        provenance(&apply).remaining,
        Some(selected - in_batch(&apply))
    );
    let after = standing(&host, &vault, |request| request).len() as u64;
    assert_eq!(after, selected - 1, "the apply changed no finding");
}

/// **A cursor survives the findings it covered being derived again.** After
/// a batch minted its cursor at a.md, a write to a.md files its findings anew
/// under new identities at a later generation; the continuation reads only the
/// documents after a.md, whatever became of a.md's findings.
#[test]
fn a_cursor_continues_after_the_documents_before_it_are_derived_again() {
    let (_sandbox, vault, host) = a_vault("host-repair-rederived");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let first = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_limit(2)));
    let cursor = provenance(&first)
        .cursor
        .clone()
        .expect("b.md and the rest remain");
    let generation = provenance(&first).finding_generation;

    let write = SetParams::new(
        address(&vault),
        ApplyMode::Apply,
        WriteTarget::path(
            norn_wire::DocumentPath::new(format!("{FOLDER}a.md")).expect("a document path"),
        ),
        vec![FieldChange::set("status", AuthoredValue::string("done"))],
    );
    host.set(write)
        .expect("the write is admitted")
        .wait()
        .expect("a.md is written");
    let by_id = standing(&host, &vault, |request| request);

    let rest = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_after(*cursor)));

    assert!(provenance(&rest).finding_generation > generation);
    assert_eq!(
        skipped_paths(&rest, &by_id),
        ["b.md", "c.md", "d.md", "d.md", "e.md"]
    );
}

/// **A validate's cursor sent as `after` is refused as naming no position
/// among a repair's documents.**
#[test]
fn a_validates_cursor_is_refused_as_a_repairs_after() {
    let (_sandbox, vault, host) = a_vault("host-repair-foreign-cursor");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let validated = host
        .validate(
            &ValidateParams::new(address(&vault))
                .with_predicates([Predicate::path(format!("{FOLDER}*"))])
                .with_limit(1),
        )
        .expect("a validate answers");
    let ValidateReport::Findings { page, .. } = validated.answer.report else {
        panic!("a validate answered a tally");
    };
    let foreign: Cursor = page.next.expect("more findings stand than one");

    let refusal = refused(host.repair(repairing(&vault, ApplyMode::Preview).with_after(foreign)));

    assert_eq!(refusal.code(), &ReasonCode::RequestCursorNotTaken);
    assert_eq!(
        refusal.detail(),
        &norn_wire::ErrorDetail::cursor_not_taken(PagedRows::Finding, PagedRows::RepairDocument)
    );
}

/// **The selection narrows to the findings it names**: a kind, a severity, a
/// rule and a path predicate each select only theirs.
#[test]
fn the_selection_narrows_by_kind_severity_rule_and_path() {
    let (_sandbox, vault, host) = a_vault("host-repair-narrowing");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let by_id = standing(&host, &vault, |request| request);
    let paths_of = |plan: &ResolvedPlan| skipped_paths(plan, &by_id);

    let by_kind = previewed(
        host.repair(repairing(&vault, ApplyMode::Preview).with_kinds([FindingKind::NotOneOf])),
    );
    assert_eq!(paths_of(&by_kind), ["b.md", "d.md"]);

    // Errors: the rule's two, the unclosed block and the undecodable body.
    let by_severity = previewed(
        host.repair(repairing(&vault, ApplyMode::Preview).with_severity(Severity::Error)),
    );
    assert_eq!(
        paths_of(&by_severity),
        ["a.md", "b.md", "c.md", "d.md", "e.md"]
    );

    // The rule's findings: a.md's missing status and the two stalled ones.
    let by_rule = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_rule("tasks")));
    assert_eq!(paths_of(&by_rule), ["a.md", "b.md", "d.md"]);

    let by_path = previewed(
        host.repair(
            RepairParams::new(address(&vault), ApplyMode::Preview)
                .with_predicates([Predicate::path(format!("{FOLDER}d.md"))]),
        ),
    );
    assert_eq!(paths_of(&by_path), ["d.md", "d.md"]);
}

/// **A selection the builder cannot apply as asked is refused, in both modes,
/// naming the part.** A read answers a predicate on a key the vault does not
/// hold in-band and matches nothing; a repair goes no further than that
/// nothing, so it is refused as `request/unsatisfied` with every such part,
/// and nothing is written.
#[test]
fn a_selection_naming_a_key_the_vault_does_not_hold_is_refused_in_both_modes() {
    let (_sandbox, vault, host) = a_vault("host-repair-unsatisfied");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = tree_bytes(vault.path());

    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        let refusal = refused(host.repair(
            RepairParams::new(address(&vault), mode).with_predicates([
                Predicate::path(format!("{FOLDER}*")),
                Predicate::equal_to("stauts", "open"),
                Predicate::equal_to("prioritee", "high"),
            ]),
        ));

        assert_eq!(refusal.code(), &ReasonCode::RequestUnsatisfied, "{mode:?}");
        let ErrorDetail::Unsatisfied { parts, .. } = refusal.detail() else {
            panic!("{mode:?} refused with {:?}", refusal.detail());
        };
        let keys: Vec<&str> = parts
            .iter()
            .map(|part| match part {
                Unsatisfied::UnknownPredicateKey { key, .. } => key.as_str(),
                other => panic!("{mode:?} named another part: {other:?}"),
            })
            .collect();
        assert_eq!(keys, ["stauts", "prioritee"], "{mode:?}");
        assert_eq!(tree_bytes(vault.path()), before, "{mode:?} wrote");
    }
}

/// **A vault drained in apply mode, batch by batch along each plan's cursor,
/// covers every selected finding once.** The cursor an applied plan carries is
/// the one that continues the repair.
#[test]
fn an_apply_drains_the_selection_along_its_cursors_covering_every_finding_once() {
    let (_sandbox, vault, host) = a_vault("host-repair-apply-drain");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let by_id = standing(&host, &vault, |request| request);

    let mut batches = Vec::new();
    let mut seen = Vec::new();
    let mut request = repairing(&vault, ApplyMode::Apply).with_limit(2);
    // Each batch covers at least one finding, so a drain that has not ended
    // after one batch per finding is following a cursor that does not advance.
    for drained in 0.. {
        assert!(
            drained <= by_id.len(),
            "the drain did not end after {drained} batches: {batches:?}"
        );
        let ApplyReport::Applied { plan, .. } = planned(host.repair(request.clone())) else {
            panic!("an apply answered another report");
        };
        batches.push(skipped_paths(&plan, &by_id));
        seen.extend(skipped_ids(&plan));
        match provenance(&plan).cursor.clone() {
            Some(cursor) => request = request.with_after(*cursor),
            None => break,
        }
    }

    assert!(
        batches.len() >= 2,
        "one batch drained the vault: {batches:?}"
    );
    seen.sort_unstable();
    assert_eq!(seen, by_id.keys().copied().collect::<Vec<_>>());
}

/// **A block that changes nothing about what applies, shown on a real repair
/// plan.** A repair under [`DEFAULTING`] writes two cited operations and skips
/// a finding. Every part of its block is then altered: the generation, a
/// citation (an operation the plan does not hold, a finding that never stood,
/// another confidence, a value and notes), a skipped finding carrying every
/// kind of decision data (a proposed delete included), the count and the
/// cursor. The altered plan applies with the operations, transitions,
/// changeset, targets and written bytes the unaltered plan does.
#[test]
fn a_cited_repair_plan_applies_the_same_whatever_every_part_of_its_block_says() {
    let docs: [(&str, &[u8]); 2] = [
        ("a.md", b"---\ntype: task\n---\nSee [[nowhere-a]].\n"),
        ("b.md", b"---\ntype: task\n---\n# B\n"),
    ];
    let landing = |label: &str, alter: bool| {
        let (_sandbox, vault, host) = a_vault_under(label, DEFAULTING, &docs);
        let _lease = attach::attach_and_wait(&host, vault.name());
        let mut plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));
        let original = provenance(&plan).clone();
        assert_eq!(plan.operations.len(), 2, "{:?}", plan.operations);
        assert_eq!(original.citations.len(), 2, "the plan cites: {original:?}");
        assert!(!original.skipped.is_empty(), "the plan skips: {original:?}");
        assert!(original.cursor.is_none());
        if alter {
            let cursor = provenance(&previewed(
                host.repair(repairing(&vault, ApplyMode::Preview).with_limit(1)),
            ))
            .cursor
            .clone()
            .expect("a cursor");
            let altered = norn_store::value_head("altered");
            plan.provenance = Some(
                Provenance::new(
                    original.finding_generation.wrapping_add(1_000_000),
                    vec![
                        SkippedFinding::new(u64::MAX, SkipReason::Tie)
                            .at(at("ghost.md"), FindingKind::Broken)
                            .with_field("ghost")
                            .with_link("ghost")
                            .with_value(altered.clone())
                            .with_candidates(candidates(&[("x", "nobody"), ("y", "nobody")]))
                            .with_required_fields(
                                RequiredFieldHead::new([RequiredField::new("ghost")], 1)
                                    .expect("a head"),
                            )
                            .with_proposed(Operation::new(OperationKind::delete_document(at(
                                "b.md",
                            ))))
                            .with_note("altered"),
                    ],
                )
                .with_citations(vec![Citation::new(
                    OperationId::new("repair-99").expect("an id"),
                    vec![
                        CitedFinding::new(u64::MAX, Confidence::Suggested)
                            .with_value(altered)
                            .with_notes(vec!["altered".into()]),
                    ],
                )])
                .with_remaining(12345)
                .continued_by(*cursor),
            );
        }
        let applied = host
            .apply(ApplyParams::new(
                ApplyMode::Apply,
                PlanDocument::resolved(plan),
            ))
            .expect("the plan is admitted")
            .wait()
            .expect("the plan applies")
            .report;
        let ApplyReport::Applied {
            plan,
            changeset,
            targets,
            ..
        } = applied
        else {
            panic!("an apply answered {applied:?}");
        };
        // The plan's root is the fixture's own, so only the parts that
        // would differ with the block are compared, not the whole plan.
        (
            plan.operations,
            plan.transitions,
            changeset,
            targets,
            written(&vault, "a.md"),
            written(&vault, "b.md"),
        )
    };

    let unaltered = landing("host-repair-block-unaltered", false);
    let altered = landing("host-repair-block-altered", true);

    assert!(unaltered.4.contains("status: todo"), "{}", unaltered.4);
    assert!(unaltered.5.contains("status: todo"), "{}", unaltered.5);
    assert_eq!(altered, unaltered);
}

/// The document beneath [`FOLDER`] at `name`, as a path.
fn at(name: &str) -> DocumentPath {
    DocumentPath::new(format!("{FOLDER}{name}")).expect("a document path")
}

/// The operation `repair-<n>`, setting `field` of the document at `name` to
/// `value`.
fn setting(n: usize, name: &str, field: &str, value: &str) -> Operation {
    Operation::new(OperationKind::set_frontmatter(
        WriteTarget::path(at(name)),
        field,
        AuthoredValue::string(value),
    ))
    .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
}

/// The id of the one finding of `kind` on `field` the validate of the
/// repair's documents reports for the document at `name`.
fn finding_of(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    name: &str,
    kind: FindingKind,
    field: &str,
) -> u64 {
    let request = ValidateParams::new(address(vault))
        .with_predicates([Predicate::path(format!("{FOLDER}*"))])
        .with_limit(1000);
    let answered = host.validate(&request).expect("a validate answers");
    let ValidateReport::Findings { page, .. } = answered.answer.report else {
        panic!("a validate answered a tally");
    };
    let ids: Vec<u64> = page
        .rows
        .iter()
        .filter(|row| {
            row.path == at(name) && row.kind == kind && row.target.as_deref() == Some(field)
        })
        .map(|row| row.id)
        .collect();
    let [id] = ids.as_slice() else {
        panic!("one {kind:?} on `{field}` of {name}: {:?}", page.rows);
    };
    *id
}

/// The value candidates `values` name, each with the rule proposing it.
fn candidates(values: &[(&str, &str)]) -> SkippedCandidates {
    SkippedCandidates::values(
        ValueCandidateHead::new(
            values.iter().map(|(value, rule)| {
                ValueCandidate::new(norn_store::value_head(value)).by_rule(*rule)
            }),
            values.len() as u64,
        )
        .expect("a head"),
    )
}

/// One rule requiring a task's `status`, defaulting it to `todo`.
const DEFAULTING: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n";

/// **A missing required field fills from its rule default.** The preview's
/// plan sets the default, cited at the declared level; its apply writes it,
/// and the finding no longer stands.
#[test]
fn a_missing_required_field_fills_from_its_rule_default() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-default",
        DEFAULTING,
        &[("a.md", b"---\ntype: task\n---\n# A\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let missing = finding_of(
        &host,
        &vault,
        "a.md",
        FindingKind::RequiredMissing,
        "status",
    );

    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));

    assert_eq!(plan.operations, vec![setting(1, "a.md", "status", "todo")]);
    assert_eq!(
        provenance(&plan).citations,
        vec![Citation::new(
            OperationId::new("repair-1").expect("an id"),
            vec![CitedFinding::new(missing, Confidence::Declared)]
        )]
    );
    assert!(provenance(&plan).skipped.is_empty());

    let ApplyReport::Applied { changeset, .. } =
        planned(host.repair(repairing(&vault, ApplyMode::Apply)))
    else {
        panic!("the repair applies");
    };
    assert_eq!(changeset, ChangesetOutcome::Committed);
    let written = std::fs::read_to_string(vault.path().join(FOLDER).join("a.md")).expect("read");
    assert_eq!(written, "---\ntype: task\nstatus: todo\n---\n# A\n");
    assert!(standing(&host, &vault, |request| request).is_empty());
}

/// The id of the one finding of `kind` on `field` the validate of the
/// repair's documents reports for the document at `name`, offending with
/// `value`.
fn finding_valued(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    name: &str,
    kind: FindingKind,
    field: &str,
    value: &str,
) -> u64 {
    let request = ValidateParams::new(address(vault))
        .with_predicates([Predicate::path(format!("{FOLDER}*"))])
        .with_limit(1000);
    let answered = host.validate(&request).expect("a validate answers");
    let ValidateReport::Findings { page, .. } = answered.answer.report else {
        panic!("a validate answered a tally");
    };
    let ids: Vec<u64> = page
        .rows
        .iter()
        .filter(|row| {
            row.path == at(name)
                && row.kind == kind
                && row.target.as_deref() == Some(field)
                && row.value.as_ref().map(|head| head.text()) == Some(value)
        })
        .map(|row| row.id)
        .collect();
    let [id] = ids.as_slice() else {
        panic!(
            "one {kind:?} on `{field}` of {name} offending with `{value}`: {:?}",
            page.rows
        );
    };
    *id
}

/// What the document at `name` holds now.
fn written(vault: &attach::Vault, name: &str) -> String {
    std::fs::read_to_string(vault.path().join(FOLDER).join(name)).expect("read a document")
}

/// The operation `repair-<n>`, setting `field` of the document at `name` to
/// the list of strings `items`.
fn setting_list(n: usize, name: &str, field: &str, items: &[&str]) -> Operation {
    Operation::new(OperationKind::set_frontmatter(
        WriteTarget::path(at(name)),
        field,
        AuthoredValue::List(
            items
                .iter()
                .map(|item| AuthoredValue::string(*item))
                .collect(),
        ),
    ))
    .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
}

/// The citation of `repair-<n>` fixing the findings `ids`, each at the
/// declared level.
fn citing(n: usize, ids: &[u64]) -> Citation {
    Citation::new(
        OperationId::new(format!("repair-{n}")).expect("an id"),
        ids.iter()
            .map(|id| CitedFinding::new(*id, Confidence::Declared))
            .collect(),
    )
}

/// The finding `id` as a citation carries it, with its offending `value`.
fn cited_valued(id: u64, value: &str) -> CitedFinding {
    CitedFinding::new(id, Confidence::Declared).with_value(norn_store::value_head(value))
}

/// A list-shaped `status`, closed over `todo` and `done`, with `complete`
/// mapped to `done`.
const LISTED: &str = "version: 1\nfields:\n  status: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n";

/// **A list's element with a synonym is repaired and the element without one
/// stands, still reported**: `status: [complete, bogus]` repairs to
/// `[done, bogus]` in one operation, `bogus` is skipped as having no declared
/// fix, and a validate afterwards reports it and nothing else; and
/// `status: [todo, done]` has no finding at all.
#[test]
fn a_list_repairs_the_element_with_a_synonym_and_the_other_stands_reported() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-list-synonym",
        LISTED,
        &[
            (
                "a.md",
                b"---\ntype: task\nstatus: [complete, bogus]\n---\n# A\n",
            ),
            ("b.md", b"---\ntype: task\nstatus: [todo, done]\n---\n# B\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let by_id = standing(&host, &vault, |request| request);
    assert!(
        by_id.values().all(|(path, _)| path.ends_with("a.md")),
        "`[todo, done]` stands under no finding: {by_id:?}"
    );
    let complete = finding_valued(
        &host,
        &vault,
        "a.md",
        FindingKind::NotOneOf,
        "status",
        "complete",
    );
    let bogus = finding_valued(
        &host,
        &vault,
        "a.md",
        FindingKind::NotOneOf,
        "status",
        "bogus",
    );

    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));

    assert_eq!(
        plan.operations,
        vec![setting_list(1, "a.md", "status", &["done", "bogus"])]
    );
    assert_eq!(
        provenance(&plan).citations,
        vec![Citation::new(
            OperationId::new("repair-1").expect("an id"),
            vec![cited_valued(complete, "complete")]
        )]
    );
    assert_eq!(
        provenance(&plan).skipped,
        vec![
            SkippedFinding::new(bogus, SkipReason::NoDeclaredFix)
                .at(at("a.md"), FindingKind::NotOneOf)
                .with_field("status")
                .with_value(norn_store::value_head("bogus"))
        ]
    );

    let ApplyReport::Applied { changeset, .. } =
        planned(host.repair(repairing(&vault, ApplyMode::Apply)))
    else {
        panic!("the repair applies");
    };
    assert_eq!(changeset, ChangesetOutcome::Committed);
    let after = standing(&host, &vault, |request| request);
    let still: Vec<_> = after.values().cloned().collect();
    assert_eq!(
        still,
        [(format!("{FOLDER}a.md"), FindingKind::NotOneOf)],
        "{after:?}"
    );
    // The finding is filed again with the re-derived document, under the value
    // that stands.
    finding_valued(
        &host,
        &vault,
        "a.md",
        FindingKind::NotOneOf,
        "status",
        "bogus",
    );
    assert_eq!(
        written(&vault, "a.md"),
        "---\ntype: task\nstatus: [done, bogus]\n---\n# A\n"
    );
}

/// One rule fixing three forbidden fields: `scratch` is removed, `due_date`
/// renamed to `due`, and `legacy` has no fix.
const BANNED: &str = "version: 1\nrules:\n  bans:\n    match: {frontmatter: {type: task}}\n    forbidden:\n      scratch: remove\n      due_date: {rename_to: due}\n      legacy:\n";

/// **A forbidden field a rule renames is one rename, cited for the finding.**
#[test]
fn a_forbidden_field_a_rule_renames_is_renamed() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-forbidden-rename",
        BANNED,
        &[("a.md", b"---\ntype: task\ndue_date: soon\n---\n# A\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let due_date = finding_of(&host, &vault, "a.md", FindingKind::Forbidden, "due_date");

    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));

    assert_eq!(
        plan.operations,
        vec![
            Operation::new(OperationKind::rename_frontmatter(
                WriteTarget::path(at("a.md")),
                "due_date",
                "due"
            ))
            .with_id(OperationId::new("repair-1").expect("an id"))
        ]
    );
    assert_eq!(
        provenance(&plan).citations,
        vec![citing(1, &[due_date])]
            .into_iter()
            .map(|citation| Citation::new(citation.operation, vec![cited_valued(due_date, "soon")]))
            .collect::<Vec<_>>()
    );

    planned(host.repair(repairing(&vault, ApplyMode::Apply)));
    assert_eq!(
        written(&vault, "a.md"),
        "---\ntype: task\ndue: soon\n---\n# A\n"
    );
    assert!(standing(&host, &vault, |request| request).is_empty());
}

/// [`STAMPED`], its rule also routing each task into the day's folder of
/// `log/`.
const STAMPED_AND_ROUTED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      created: {default: '{{now}}'}\n      day: {default: '{{date}}'}\n    allowed_paths: {paths: ['zz-repair/log/**'], route: 'zz-repair/log/{{date}}/'}\n";

/// **Every route and default a repair plan fills comes from one clock
/// reading**: three clock routes and five clock defaults across three
/// documents read the host's clock once, read off its read account, in both
/// modes, and write one instant — each route's folder the day each `day`
/// default writes — each noting it is the repair's time.
#[test]
fn every_route_and_default_a_repair_plan_fills_comes_from_one_clock_reading() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-one-clock-reading",
        STAMPED_AND_ROUTED,
        &[
            ("a.md", b"---\ntype: task\n---\n"),
            ("b.md", b"---\ntype: task\ncreated: then\n---\n"),
            ("c.md", b"---\ntype: task\n---\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());

    let account = host.read_evidence();
    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));
    assert_eq!(host.read_evidence().since(account).clock_reads, 1);
    assert_eq!(plan.operations.len(), 8, "{:?}", plan.operations);
    let days: BTreeSet<String> = plan
        .operations
        .iter()
        .filter_map(|operation| match &operation.kind {
            OperationKind::MoveDocument { to, .. } => Some(
                to.as_str()
                    .split('/')
                    .nth(2)
                    .expect("a day's folder")
                    .to_string(),
            ),
            OperationKind::SetFrontmatter { field, value, .. } if field == "day" => {
                Some(value.scalar_text().expect("a day"))
            }
            _ => None,
        })
        .collect();
    assert_eq!(days.len(), 1, "one day: {days:?}");
    let created: BTreeSet<String> = plan
        .operations
        .iter()
        .filter_map(|operation| match &operation.kind {
            OperationKind::SetFrontmatter { field, value, .. } if field == "created" => {
                Some(format!("{value:?}"))
            }
            _ => None,
        })
        .collect();
    assert_eq!(created.len(), 1, "one instant: {created:?}");
    for citation in &provenance(&plan).citations {
        assert!(
            citation.findings[0]
                .notes
                .iter()
                .any(|note| note.contains("the repair's time")),
            "{citation:?}"
        );
    }

    let account = host.read_evidence();
    planned(host.repair(repairing(&vault, ApplyMode::Apply)));
    assert_eq!(host.read_evidence().since(account).clock_reads, 1);
}

/// **A repair plan filling no default that reads the clock reads it not at
/// all.**
#[test]
fn a_repair_plan_filling_no_clock_default_reads_no_clock() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-no-clock-reading",
        DEFAULTING,
        &[("a.md", b"---\ntype: task\n---\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let account = host.read_evidence();
    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));
    assert_eq!(plan.operations.len(), 1);
    assert_eq!(host.read_evidence().since(account).clock_reads, 0);
}

/// A repair of every document beneath [`FOLDER`], at any depth, in `mode`.
fn repairing_beneath(vault: &attach::Vault, mode: ApplyMode) -> RepairParams {
    RepairParams::new(address(vault), mode)
        .with_predicates([Predicate::path(format!("{FOLDER}**"))])
}

/// Every finding a validate reports beneath [`FOLDER`], at any depth.
fn findings_beneath(
    host: &attach::ServingHost,
    vault: &attach::Vault,
) -> Vec<norn_wire::FindingRow> {
    let request = ValidateParams::new(address(vault))
        .with_predicates([Predicate::path(format!("{FOLDER}**"))])
        .with_limit(1000);
    let answered = host.validate(&request).expect("a validate answers");
    let ValidateReport::Findings { page, .. } = answered.answer.report else {
        panic!("a validate answered a tally");
    };
    page.rows
}

/// Whether a document stands at `name` beneath [`FOLDER`].
fn stands(vault: &attach::Vault, name: &str) -> bool {
    vault.path().join(FOLDER).join(name).exists()
}

/// The kinds of `plan`'s operations, in plan order, without their cascades.
fn kinds(plan: &ResolvedPlan) -> Vec<OperationKind> {
    plan.operations
        .iter()
        .map(|operation| operation.kind.clone())
        .collect()
}

/// One rule placing a task in `tasks/` beneath [`FOLDER`] and routing it
/// there.
const TASKED: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['zz-repair/tasks/**'], route: 'zz-repair/tasks/'}\n";

/// One rule declaring every kind of fix a repair applies: a plain default
/// (`status`), a default filled from a capture (`area`) and one from the
/// clock (`created`), a synonym on a scalar (`status`) and on a list
/// (`labels`), a forbidden field removed (`scratch`), one renamed
/// (`due_date`), one with no fix (`legacy`), and a route into the area's
/// `tasks/` folder; and a rule forbidding `noisy` there, so a route can be
/// refused.
const EVERY_FIX: &str = "version: 1\nfields:\n  labels: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}, path: 'zz-repair/<area>/**'}\n    required:\n      status: {default: todo}\n      area: {default: '{{path.area}}'}\n      created: {default: '{{date}}'}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n      labels: {values: [red, blue], synonyms: {crimson: red}}\n    forbidden:\n      scratch: remove\n      due_date: {rename_to: due}\n      legacy:\n    allowed_paths: {paths: ['zz-repair/*/tasks/**'], route: 'zz-repair/{{path.area}}/tasks/'}\n  quiet:\n    match: {path: 'zz-repair/home/tasks/**'}\n    forbidden:\n      noisy:\n";

/// A finding as the validator reports it, apart from its identity: where it
/// stands, its kind, its field and the value it judged.
type Reported = (String, String, Option<String>, Option<String>);

/// `row` as [`Reported`] names it, standing at `path`.
fn reported(row: &norn_wire::FindingRow, path: &str) -> Reported {
    (
        path.to_string(),
        row.kind.as_str().to_string(),
        row.target.clone(),
        row.value.as_ref().map(|value| value.text().to_string()),
    )
}

/// **A configured repair never writes what the validator flags.** Over a
/// schema declaring every kind of fix — a default, a templated default, a
/// synonym on a scalar and on a list, a forbidden field removed and one
/// renamed, and a route — a repair applies, and a validate afterwards
/// reports no finding on any field or path the repair wrote but the ones it
/// skipped, each still standing as it stood where the plan's moves left it:
/// what is skipped is skipped, not written. Each moved document's fixes are
/// written where it lands, and a document whose route the judge refuses at
/// its destination (`noisy` in `home/tasks/`) stays, its finding skipped.
#[test]
fn a_configured_repair_never_writes_what_the_validator_flags() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-never-writes-flagged",
        EVERY_FIX,
        &[
            (
                "work/a.md",
                b"---\ntype: task\nstatus: complete\nlabels: [crimson, bogus]\nscratch: x\ndue_date: soon\nlegacy: old\n---\n# A\n",
            ),
            ("home/b.md", b"---\ntype: task\n---\n# B\n"),
            ("work/tasks/c.md", b"---\ntype: task\nstatus: complete\narea: work\ncreated: '2026-01-01'\n---\n# C\n"),
            ("home/d.md", b"---\ntype: task\nnoisy: yes\nstatus: todo\narea: home\ncreated: '2026-01-01'\n---\n# D\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before: BTreeMap<u64, norn_wire::FindingRow> = findings_beneath(&host, &vault)
        .into_iter()
        .map(|row| (row.id, row))
        .collect();

    let ApplyReport::Applied {
        plan, changeset, ..
    } = planned(host.repair(repairing_beneath(&vault, ApplyMode::Apply)))
    else {
        panic!("the repair applies");
    };
    assert_eq!(changeset, ChangesetOutcome::Committed);

    // Every kind of fix was made: two routes, the defaults, both synonyms,
    // the removal and the rename.
    let mut moved: BTreeMap<String, String> = BTreeMap::new();
    let mut wrote: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    for operation in &plan.operations {
        match &operation.kind {
            OperationKind::MoveDocument { from, to } => {
                moved.insert(from.as_str().to_string(), to.as_str().to_string());
                wrote.insert((to.as_str().to_string(), None));
            }
            OperationKind::SetFrontmatter {
                target: WriteTarget::Path(at),
                field,
                ..
            }
            | OperationKind::RemoveFrontmatter {
                target: WriteTarget::Path(at),
                field,
            } => {
                wrote.insert((at.as_str().to_string(), Some(field.clone())));
            }
            OperationKind::RenameFrontmatter {
                target: WriteTarget::Path(at),
                field,
                to,
            } => {
                for name in [field, to] {
                    wrote.insert((at.as_str().to_string(), Some(name.clone())));
                }
            }
            other => panic!("a repair made {other:?}"),
        }
    }
    let to = |name: &str| format!("{FOLDER}{name}");
    assert_eq!(
        moved,
        BTreeMap::from([
            (to("home/b.md"), to("home/tasks/b.md")),
            (to("work/a.md"), to("work/tasks/a.md")),
        ])
    );
    for (name, field) in [
        ("work/tasks/a.md", "status"),
        ("work/tasks/a.md", "labels"),
        ("work/tasks/a.md", "scratch"),
        ("work/tasks/a.md", "due"),
        ("work/tasks/a.md", "due_date"),
        ("work/tasks/a.md", "area"),
        ("work/tasks/a.md", "created"),
        ("home/tasks/b.md", "status"),
        ("work/tasks/c.md", "status"),
    ] {
        assert!(
            wrote.contains(&(to(name), Some(field.to_string()))),
            "`{field}` of {name} was not written: {wrote:?}"
        );
    }

    // What was skipped, where it stands after the plan's moves.
    let skipped: BTreeSet<Reported> = provenance(&plan)
        .skipped
        .iter()
        .map(|skipped| {
            let row = &before[&skipped.finding];
            let path = moved
                .get(row.path.as_str())
                .cloned()
                .unwrap_or_else(|| row.path.as_str().to_string());
            reported(row, &path)
        })
        .collect();
    let expected_skips: BTreeSet<Reported> = [
        (
            "work/tasks/a.md",
            "field/not-one-of",
            Some("labels"),
            Some("bogus"),
        ),
        (
            "work/tasks/a.md",
            "field/forbidden",
            Some("legacy"),
            Some("old"),
        ),
        ("home/d.md", "document/misplaced", None, None),
    ]
    .into_iter()
    .map(|(name, kind, field, value)| {
        (
            to(name),
            kind.to_string(),
            field.map(str::to_string),
            value.map(str::to_string),
        )
    })
    .collect();
    assert_eq!(skipped, expected_skips);

    // The validator flags nothing the repair wrote: every finding standing
    // after it is one it skipped, unchanged, and every one it skipped still
    // stands.
    let after: BTreeSet<Reported> = findings_beneath(&host, &vault)
        .iter()
        .map(|row| reported(row, row.path.as_str()))
        .collect();
    for finding in &after {
        let (path, _, field, _) = finding;
        let on_written =
            wrote.contains(&(path.clone(), field.clone())) || wrote.contains(&(path.clone(), None));
        assert!(
            skipped.contains(finding),
            "the validator flags {finding:?}, which the repair did not skip (on what it wrote: \
             {on_written})"
        );
    }
    assert_eq!(
        after, skipped,
        "a skipped finding no longer stands as it stood"
    );
    assert!(
        written(&vault, "work/tasks/a.md").contains("labels: [red, bogus]"),
        "{}",
        written(&vault, "work/tasks/a.md")
    );
}

/// **A preview's route plan lands through `apply`**: the resolved plan a
/// repair's preview answers — two routes, their cascades, and a routed
/// document's fix where it lands — applies as sent, and leaves no finding.
/// (A preview and an apply of one repair plan the same operations wherever a
/// case holds the repair to what it guarantees, the routes' cases here
/// among them.)
#[test]
fn a_previews_route_plan_lands_through_apply() {
    let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n    allowed_paths: {paths: ['zz-repair/tasks/**'], route: 'zz-repair/tasks/'}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-route-preview-applies",
        schema,
        &[
            ("loose/a.md", b"---\ntype: task\n---\n# A\n"),
            ("loose/b.md", b"---\ntype: task\nstatus: done\n---\n# B\n"),
            (
                "h.md",
                b"---\nsee: \"[[zz-repair/loose/a]]\"\n---\nUp [[zz-repair/loose/b]]\n",
            ),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let preview = previewed(host.repair(repairing_beneath(&vault, ApplyMode::Preview)));
    assert_eq!(
        kinds(&preview),
        vec![
            OperationKind::move_document(at("loose/a.md"), at("tasks/a.md")),
            OperationKind::set_frontmatter(
                WriteTarget::path(at("tasks/a.md")),
                "status",
                AuthoredValue::string("todo"),
            ),
            OperationKind::move_document(at("loose/b.md"), at("tasks/b.md")),
        ]
    );

    let ApplyReport::Applied { changeset, .. } = planned(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(preview),
    ))) else {
        panic!("the preview's plan applies");
    };
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(
        written(&vault, "tasks/a.md"),
        "---\ntype: task\nstatus: todo\n---\n# A\n"
    );
    assert_eq!(
        written(&vault, "h.md"),
        "---\nsee: \"[[zz-repair/tasks/a]]\"\n---\nUp [[zz-repair/tasks/b]]\n"
    );
    assert!(!stands(&vault, "loose/a.md") && !stands(&vault, "loose/b.md"));
    assert!(findings_beneath(&host, &vault).is_empty());
}

/// **A skipped finding names the note it was observed at, before any move the
/// same plan makes**, and an apply of the plan keeps that name.
#[test]
fn a_skip_keeps_the_path_its_finding_was_observed_at_when_the_plan_moves_the_note() {
    let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      owner:\n    allowed_paths: {paths: ['zz-repair/tasks/**'], route: 'zz-repair/tasks/'}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-skip-moved",
        schema,
        &[(
            "loose/a.md",
            b"---\ntype: task\n---\nSee [[nowhere-a#Part|A]].\n",
        )],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let preview = previewed(host.repair(repairing_beneath(&vault, ApplyMode::Preview)));
    assert_eq!(
        kinds(&preview),
        vec![OperationKind::move_document(
            at("loose/a.md"),
            at("tasks/a.md")
        )]
    );
    let named: Vec<_> = provenance(&preview)
        .skipped
        .iter()
        .map(|skip| {
            (
                skip.path.clone().expect("a note"),
                skip.kind.expect("a kind"),
                skip.field.as_deref(),
                skip.link.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        named,
        [
            (
                at("loose/a.md"),
                FindingKind::RequiredMissing,
                Some("owner"),
                None
            ),
            (
                at("loose/a.md"),
                FindingKind::Broken,
                None,
                Some("nowhere-a#Part")
            ),
        ]
    );

    let ApplyReport::Applied { plan, .. } = planned(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(preview.clone()),
    ))) else {
        panic!("the preview's plan applies");
    };
    assert_eq!(plan, preview);
    assert!(stands(&vault, "tasks/a.md") && !stands(&vault, "loose/a.md"));
}

/// The operation `repair-<n>`, setting `field` of the document at `name` to
/// `value`.
fn setting_value(n: usize, name: &str, field: &str, value: AuthoredValue) -> Operation {
    Operation::new(OperationKind::set_frontmatter(
        WriteTarget::path(at(name)),
        field,
        value,
    ))
    .with_id(OperationId::new(format!("repair-{n}")).expect("an id"))
}

/// The plan `host` previews for the repair, then the one it applies, which
/// must be the same whole plan: the planner is shared, and an apply holds no
/// more than its preview.
fn previewed_then_applied(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    request: impl Fn(RepairParams) -> RepairParams,
) -> ResolvedPlan {
    let preview = previewed(host.repair(request(repairing(vault, ApplyMode::Preview))));
    let ApplyReport::Applied {
        plan, changeset, ..
    } = planned(host.repair(request(repairing(vault, ApplyMode::Apply))))
    else {
        panic!("the repair applies");
    };
    assert_eq!(changeset, ChangesetOutcome::Committed);
    assert_eq!(plan, preview, "an apply plans what its preview did");
    preview
}

/// Each repair probe previews and applies one derived operation, recording its written links.
fn probe_repaired(
    label: &str,
    schema: &str,
    document: &[u8],
    field: &str,
    kind: FindingKind,
    value: AuthoredValue,
    conditions: Vec<norn_wire::PlanCondition>,
) {
    let (_sandbox, vault, host) = a_vault_under(
        label,
        schema,
        &[("zz-holder.md", document), ("zz-b.md", b"# B\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let mismatch = finding_of(&host, &vault, "zz-holder.md", kind, field);
    let plan = previewed_then_applied(&host, &vault, |request| request);
    assert_eq!(
        plan.operations,
        vec![setting_value(1, "zz-holder.md", field, value)]
    );
    assert_eq!(plan.conditions, conditions);
    let citations = &provenance(&plan).citations;
    assert_eq!(citations.len(), 1);
    assert_eq!(citations[0].findings.len(), 1);
    assert_eq!(
        (
            citations[0].findings[0].finding,
            citations[0].findings[0].confidence
        ),
        (mismatch, Confidence::Derived)
    );
    assert!(provenance(&plan).skipped.is_empty());
    assert!(standing(&host, &vault, |request| request).is_empty());
}

/// **An unquoted wikilink on a link field without a shape is written as one link string.**
#[test]
fn probe_p01_an_unquoted_wikilink_in_a_single_link_field_is_written_as_the_link_string() {
    probe_repaired(
        "host-repair-p01",
        "version: 1\nfields:\n  up: {type: link}\n",
        b"---\nup: [[zz-b]]\n---\n",
        "up",
        FindingKind::TypeMismatch,
        AuthoredValue::string("[[zz-b]]"),
        vec![norn_wire::PlanCondition::address_resolution(
            norn_wire::LinkKey::new(at("zz-holder.md"), norn_wire::LinkFamily::Wikilink, "zz-b"),
            norn_wire::Resolves::one(at("zz-b.md")),
        )],
    );
}

/// **A derived fix below the request's threshold is skipped in both modes,
/// carrying its value and the operation the plan would have held; the same
/// plan at the default threshold writes it.** A declared fix is written at
/// every threshold.
#[test]
fn a_derived_fix_below_the_threshold_is_skipped_in_preview_and_apply_alike() {
    let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done], synonyms: {complete: done}}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-threshold",
        schema,
        &[
            ("a.md", b"---\ntype: task\nstatus: Done\n---\n# A\n"),
            ("b.md", b"---\ntype: task\nstatus: complete\n---\n# B\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let folded = finding_valued(
        &host,
        &vault,
        "a.md",
        FindingKind::NotOneOf,
        "status",
        "Done",
    );
    let synonym = finding_valued(
        &host,
        &vault,
        "b.md",
        FindingKind::NotOneOf,
        "status",
        "complete",
    );
    let before = tree_bytes(vault.path());

    let plan = previewed_then_applied(&host, &vault, |request| {
        request.with_threshold(Confidence::Declared)
    });

    assert_eq!(plan.operations, vec![setting(1, "b.md", "status", "done")]);
    assert_eq!(
        provenance(&plan).citations,
        vec![Citation::new(
            OperationId::new("repair-1").expect("an id"),
            vec![cited_valued(synonym, "complete")]
        )]
    );
    let proposed = Operation::new(OperationKind::set_frontmatter(
        WriteTarget::path(at("a.md")),
        "status",
        AuthoredValue::string("done"),
    ));
    assert_eq!(
        provenance(&plan).skipped,
        vec![
            SkippedFinding::new(folded, SkipReason::BelowThreshold)
                .at(at("a.md"), FindingKind::NotOneOf)
                .with_field("status")
                .with_value(norn_store::value_head("Done"))
                .with_proposed(proposed)
        ]
    );
    let after = tree_bytes(vault.path());
    assert_eq!(
        after.get(&format!("{FOLDER}a.md")),
        before.get(&format!("{FOLDER}a.md"))
    );
    assert_ne!(
        after.get(&format!("{FOLDER}b.md")),
        before.get(&format!("{FOLDER}b.md"))
    );

    // At the default threshold the fold is written.
    let plan = previewed_then_applied(&host, &vault, |request| request);
    assert_eq!(plan.operations.len(), 1, "{:?}", plan.operations);
    assert_eq!(
        written(&vault, "a.md"),
        "---\ntype: task\nstatus: done\n---\n# A\n"
    );
}

/// **A declared synonym decides over the fold, and the citation notes the
/// derived answer when it differs; a declared fix the judge refuses blocks
/// the derived answer, and the finding skips with both candidates.**
#[test]
fn a_declared_fix_outranks_the_derived_answer_through_preview_then_apply() {
    let schema = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done, finished], synonyms: {Done: finished, Todo: finished}}\n  strict:\n    match: {frontmatter: {type: task, strict: yes}}\n    one_of:\n      status: {values: [todo, done]}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-precedence",
        schema,
        &[
            ("a.md", b"---\ntype: task\nstatus: Done\n---\n# A\n"),
            (
                "b.md",
                b"---\ntype: task\nstrict: yes\nstatus: Todo\n---\n# B\n",
            ),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let decided = finding_valued(
        &host,
        &vault,
        "a.md",
        FindingKind::NotOneOf,
        "status",
        "Done",
    );
    let blocked = finding_valued(
        &host,
        &vault,
        "b.md",
        FindingKind::NotOneOf,
        "status",
        "Todo",
    );

    let plan = previewed_then_applied(&host, &vault, |request| request);

    assert_eq!(
        plan.operations,
        vec![setting(1, "a.md", "status", "finished")]
    );
    let cited = &provenance(&plan).citations[0].findings[0];
    assert_eq!(
        (cited.finding, cited.confidence),
        (decided, Confidence::Declared)
    );
    assert_eq!(cited.notes.len(), 1, "{:?}", cited.notes);
    assert!(cited.notes[0].contains("`done`"), "{:?}", cited.notes);
    let skipped = &provenance(&plan).skipped;
    assert_eq!(skipped.len(), 1, "{skipped:?}");
    assert_eq!(
        (skipped[0].finding, skipped[0].reason),
        (blocked, SkipReason::JudgeWouldRefuse)
    );
    let Some(SkippedCandidates::Values { head, .. }) = &skipped[0].candidates else {
        panic!("candidates: {skipped:?}");
    };
    let named: Vec<(String, Option<String>)> = head
        .candidates()
        .iter()
        .map(|candidate| (candidate.value.text().to_string(), candidate.rule.clone()))
        .collect();
    assert_eq!(
        named,
        vec![
            ("finished".to_string(), Some("tasks".to_string())),
            ("todo".to_string(), None)
        ]
    );
    assert_eq!(
        written(&vault, "b.md"),
        "---\ntype: task\nstrict: yes\nstatus: Todo\n---\n# B\n"
    );
}

/// The refusal an apply of `plan` met, with the plan the refusal carries.
fn apply_refused(
    host: &attach::ServingHost,
    mode: ApplyMode,
    plan: &ResolvedPlan,
) -> (ErrorEnvelope, ResolvedPlan, Vec<norn_wire::RefusedCheck>) {
    let refusal = refused(host.apply(ApplyParams::new(mode, PlanDocument::resolved(plan.clone()))));
    assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused, "{refusal:?}");
    let ErrorDetail::PlanRefused { plan, checks, .. } = refusal.detail() else {
        panic!("refused with {:?}", refusal.detail());
    };
    let plan = plan.clone().expect("a full answer");
    let checks = checks.clone();
    (refusal, plan, checks)
}

/// Whether `checks` fail the address resolution `condition`.
fn fails(checks: &[norn_wire::RefusedCheck], condition: &norn_wire::PlanCondition) -> bool {
    checks.iter().any(|check| {
        matches!(check, norn_wire::RefusedCheck::ConditionFailed { condition: failed, .. } if failed == condition)
    })
}

/// What the link judgments of a repair's preview cost on the store's
/// resolution door, over a vault where a route moves `loose/x.md` and
/// `holders` documents each hold a bare value of `up`: every even one naming
/// a document of its own, every odd one a stem two documents share.
fn link_judgments_of_a_preview(label: &str, holders: usize) -> u64 {
    let mut documents: Vec<(String, Vec<u8>)> = vec![
        ("loose/x.md".to_string(), b"---\ntype: task\n---\n".to_vec()),
        ("a/zz-twin.md".to_string(), b"# A\n".to_vec()),
        ("b/zz-twin.md".to_string(), b"# B\n".to_vec()),
    ];
    for at in 0..holders {
        let up = if at % 2 == 0 {
            documents.push((format!("zz-t{at}.md"), b"# T\n".to_vec()));
            format!("zz-t{at}")
        } else {
            "zz-twin".to_string()
        };
        documents.push((
            format!("h{at}.md"),
            format!("---\nup: {up}\n---\n").into_bytes(),
        ));
    }
    let documents: Vec<(&str, &[u8])> = documents
        .iter()
        .map(|(at, bytes)| (at.as_str(), bytes.as_slice()))
        .collect();
    let schema = format!("{TASKED}fields:\n  up: {{type: link}}\n");
    let (_sandbox, vault, host) = a_vault_under(label, &schema, &documents);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let account = host.read_evidence();
    let plan = previewed(host.repair(repairing_beneath(&vault, ApplyMode::Preview)));
    let judged = host.read_evidence().since(account).preview_link_judgments;
    let written = plan
        .operations
        .iter()
        .filter(|operation| matches!(operation.kind, OperationKind::SetFrontmatter { .. }))
        .count();
    assert_eq!(written, holders.div_ceil(2), "{plan:?}");
    assert_eq!(
        provenance(&plan).skipped.len(),
        holders / 2,
        "every odd holder's value names two documents"
    );
    judged.judgments
}

/// **A repair resolves every link its fixes write in one judgment, however
/// many there are**: the preview of two link fixes and of six, beside a
/// route, judges as often — once for the batch's links, once more for the
/// heads of those naming several — so the cost of resolving them follows the
/// links, never the links times the routes.
#[test]
fn every_link_a_repair_writes_is_resolved_in_one_judgment_however_many() {
    let few = link_judgments_of_a_preview("host-repair-link-judgments-few", 2);
    let many = link_judgments_of_a_preview("host-repair-link-judgments-many", 6);
    assert_eq!(few, many);
}

/// The `link/*` findings standing over the document at `name`, in id order.
fn link_findings_of(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    name: &str,
) -> Vec<norn_wire::FindingRow> {
    let mut rows: Vec<_> = findings_beneath(host, vault)
        .into_iter()
        .filter(|row| {
            row.path == at(name)
                && matches!(
                    row.kind,
                    FindingKind::Broken
                        | FindingKind::MissingHeading
                        | FindingKind::MissingBlock
                        | FindingKind::Ambiguous
                )
        })
        .collect();
    rows.sort_by_key(|row| row.id);
    rows
}

/// The schema the reload cases preview under: a task's `status` is required,
/// defaulting to `todo`, and one of `todo` and `done`.
const FILLING_STATUS: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      status: {default: todo}\n    one_of:\n      status: {values: [todo, done]}\n";

/// Rewrite the vault's schema to `schema` and wait for the host to reload it.
fn reloaded_under(host: &attach::ServingHost, vault: &attach::Vault, schema: &str) {
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).expect("rewrite the schema");
    wait_until(
        "the reload to activate the rewritten schema",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Ok(_) => Observed::Met(()),
            Err(ReloadRefusal::Unavailable(standing)) => {
                Observed::pending(format!("the entry stands at {standing:?}"))
            }
            Err(refused) => panic!("the reload was refused: {refused:?}"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// The plan [`FILLING_STATUS`] previews for `vault`'s task missing its
/// `status` (one operation, setting `status: todo`), the vault reloaded under
/// `schema` before the plan is returned to be sent back to apply.
fn previewed_across_a_reload_to(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    schema: &str,
) -> ResolvedPlan {
    let plan = previewed(host.repair(repairing(vault, ApplyMode::Preview)));
    assert_eq!(plan.operations, vec![setting(1, "a.md", "status", "todo")]);
    reloaded_under(host, vault, schema);
    plan
}

/// A vault holding one task missing its `status`, under [`FILLING_STATUS`].
fn a_vault_missing_a_status(label: &str) -> (Sandbox, attach::Vault, attach::ServingHost) {
    a_vault_under(
        label,
        FILLING_STATUS,
        &[("a.md", b"---\ntype: task\n---\n# A\n")],
    )
}

/// **A repair plan previewed before a schema reload is refused where the new
/// declaration makes the value it writes a violation.** The reload drops
/// `todo` from the closed set, and the default that wrote it; the apply refuses
/// with the schema violation the plan would introduce, and the document is left
/// as it was.
#[test]
fn a_repair_plan_previewed_before_a_reload_is_refused_where_the_new_declaration_rejects_its_value()
{
    let (_sandbox, vault, host) = a_vault_missing_a_status("host-repair-reload-rejects");
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = previewed_across_a_reload_to(
        &host,
        &vault,
        &FILLING_STATUS
            .replace("[todo, done]", "[done]")
            .replace(": {default: todo}", ":"),
    );

    let (_refusal, _plan, checks) = apply_refused(&host, ApplyMode::Apply, &plan);

    let [norn_wire::RefusedCheck::SchemaViolation { violation, .. }] = checks.as_slice() else {
        panic!("one introduced schema violation: {checks:?}");
    };
    assert_eq!(violation.path, at("a.md"));
    assert_eq!(violation.kind, FindingKind::NotOneOf);
    assert_eq!(violation.target.as_deref(), Some("status"));
    assert_eq!(written(&vault, "a.md"), "---\ntype: task\n---\n# A\n");
}

/// Tag comparisons count even when the read gate finds no possible fix.
#[test]
fn an_unfixable_undeclared_tag_counts_each_declared_tag_the_read_gate_compares() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-unfixable-tag-reading",
        "version: 1\ntags:\n  declared: [alpha, bravo, delta]\n  undeclared: report\n",
        &[("a.md", b"#zzzzzz\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = host.read_evidence();

    let plan = previewed(
        host.repair(repairing(&vault, ApplyMode::Preview).with_threshold(Confidence::Suggested)),
    );

    assert!(plan.operations.is_empty());
    assert_eq!(
        host.read_evidence()
            .since(before)
            .repair_suggestions
            .declared_tags,
        3
    );
}

/// A Markdown suggestion scores the decoded anchor and rewrites its written fragment.
#[test]
fn a_percent_encoded_markdown_anchor_gets_its_closest_heading_fix_and_resolves() {
    let (_sandbox, vault, host) = a_vault_under(
        "repair-percent-encoded-anchor",
        "version: 1\n",
        &[
            ("zz-holder.md", b"[x](zz-target.md#Importnt%20Heading)\n"),
            ("zz-target.md", b"# Important Heading\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = previewed(
        host.repair(repairing(&vault, ApplyMode::Preview).with_threshold(Confidence::Suggested)),
    );

    assert_eq!(plan.operations.len(), 1, "{plan:?}");
    assert_eq!(
        plan.operations[0].kind,
        OperationKind::rewrite_anchor(
            at("zz-holder.md"),
            norn_wire::LinkFamily::Markdown,
            "zz-target.md",
            "Importnt%20Heading",
            "important-heading",
        )
    );
    assert_eq!(
        provenance(&plan).citations[0].findings[0].confidence,
        Confidence::Suggested
    );
    let report = planned(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan),
    )));
    assert!(matches!(report, ApplyReport::Applied { .. }), "{report:?}");
    assert_eq!(
        written(&vault, "zz-holder.md"),
        "[x](zz-target.md#important-heading)\n"
    );
    assert!(standing(&host, &vault, |request| request).is_empty());
}

/// **A repair filtered by either kind, or by the shorthand for both, covers
/// that selection and changes nothing else**: only a missing heading has a fix,
/// so a repair of missing blocks writes nothing, and a finding two selectors
/// cover is cited or skipped once.
#[test]
fn a_repair_of_a_missing_heading_a_block_or_both_changes_only_its_selection() {
    const HOLDER: &str =
        "[[zz-target#Importnt Heading]] [[zz-target#^importnt-block]] [[zz-nowhere]]\n";
    let (_sandbox, vault, host) = a_vault_under(
        "repair-missing-kinds",
        "version: 1\n",
        &[
            ("zz-holder.md", HOLDER.as_bytes()),
            (
                "zz-target.md",
                b"# Important Heading\n\nText. ^important-block\n",
            ),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let id = |of: FindingKind| {
        let found = standing(&host, &vault, |request| request.with_kinds([of]));
        let ids: Vec<u64> = found.into_keys().collect();
        let [id] = ids[..] else {
            panic!("`{of}` stands {} times", ids.len());
        };
        id
    };
    let (heading, block) = (
        id(FindingKind::MissingHeading),
        id(FindingKind::MissingBlock),
    );
    let repairing = |mode, kinds: &[FindingSelector]| {
        repairing(&vault, mode)
            .with_kinds(kinds.to_vec())
            .with_threshold(Confidence::Suggested)
    };
    let of_heading = FindingSelector::from(FindingKind::MissingHeading);
    let of_block = FindingSelector::from(FindingKind::MissingBlock);
    let both = FindingSelector::MissingAnchor;
    for (kinds, fixed, skipped) in [
        (vec![of_heading], vec![heading], vec![]),
        (vec![of_block], vec![], vec![block]),
        (vec![both], vec![heading], vec![block]),
        (vec![of_heading, of_block], vec![heading], vec![block]),
        (vec![both, of_heading, both], vec![heading], vec![block]),
        (vec![of_block, both], vec![heading], vec![block]),
    ] {
        let plan = previewed(host.repair(repairing(ApplyMode::Preview, &kinds)));
        let cited: Vec<u64> = provenance(&plan)
            .citations
            .iter()
            .flat_map(|citation| &citation.findings)
            .map(|cited| cited.finding)
            .collect();
        assert_eq!(cited, fixed, "{kinds:?}");
        assert_eq!(skipped_ids(&plan), skipped, "{kinds:?}");
        assert_eq!(plan.operations.len(), fixed.len(), "{kinds:?}");
    }

    let report = planned(host.repair(repairing(ApplyMode::Apply, &[of_block])));
    assert!(matches!(report, ApplyReport::Applied { .. }), "{report:?}");
    assert_eq!(written(&vault, "zz-holder.md"), HOLDER);
    let report = planned(host.repair(repairing(ApplyMode::Apply, &[both])));
    assert!(matches!(report, ApplyReport::Applied { .. }), "{report:?}");
    assert_eq!(
        written(&vault, "zz-holder.md"),
        HOLDER.replace("Importnt", "Important")
    );
    let left: Vec<FindingKind> = standing(&host, &vault, |request| request)
        .into_values()
        .map(|(_, kind)| kind)
        .collect();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(left.contains(&FindingKind::MissingBlock) && left.contains(&FindingKind::Broken));
}

/// **A repair of a family plans and writes what naming each of its kinds
/// does**: the same operations, citations and skips at every threshold, with an
/// exact kind or the shorthand beside it adding nothing twice, and the same
/// bytes once applied. A family with no finding plans and writes nothing, and a
/// link repair leaves the missing field to the field family.
#[test]
fn a_repair_of_a_family_changes_what_naming_each_of_its_kinds_changes() {
    const TASK: &str = "---\ntype: task\n---\n[[zz-target#Importnt Heading]] [[zz-nowhere]]\n";
    let documents: [(&str, &[u8]); 2] = [
        ("zz-holder.md", TASK.as_bytes()),
        ("zz-target.md", b"# Important Heading\n"),
    ];
    let exactly = |prefix: &str| -> Vec<FindingSelector> {
        FindingKind::ALL
            .into_iter()
            .filter(|kind| kind.as_str().starts_with(prefix))
            .map(FindingSelector::from)
            .collect()
    };
    let family = |word: &str| FindingSelector::try_from(word).expect("a family");
    for (label, kinds, names) in [
        (
            "repair-link-family",
            vec![
                family("link/*"),
                FindingSelector::MissingAnchor,
                FindingKind::MissingHeading.into(),
            ],
            exactly("link/"),
        ),
        (
            "repair-field-family",
            vec![family("field/*")],
            exactly("field/"),
        ),
    ] {
        let (_sandbox, vault, host) = a_vault_under(label, FILLING_STATUS, &documents);
        let _lease = attach::attach_and_wait(&host, vault.name());
        let asked = |mode, kinds: &[FindingSelector], threshold| {
            repairing(&vault, mode)
                .with_kinds(kinds.to_vec())
                .with_threshold(threshold)
        };
        for threshold in [
            Confidence::Declared,
            Confidence::Derived,
            Confidence::Suggested,
        ] {
            let previewing = |kinds: &[FindingSelector]| {
                previewed(host.repair(asked(ApplyMode::Preview, kinds, threshold)))
            };
            assert_eq!(
                previewing(&kinds),
                previewing(&names),
                "{label} {threshold:?}"
            );
        }
        let preview =
            previewed(host.repair(asked(ApplyMode::Preview, &kinds, Confidence::Suggested)));
        assert_eq!(preview.operations.len(), 1, "{preview:?}");
        let empty = previewed(host.repair(asked(
            ApplyMode::Preview,
            &[family("directory/*")],
            Confidence::Suggested,
        )));
        assert!(empty.operations.is_empty(), "{empty:?}");
        assert!(skipped_ids(&empty).is_empty(), "{empty:?}");

        let report = planned(host.repair(asked(ApplyMode::Apply, &kinds, Confidence::Suggested)));
        let ApplyReport::Applied { plan, .. } = report else {
            panic!("the repair applies: {report:?}");
        };
        assert_eq!(plan, preview, "an apply plans what its preview did");
        let expected = if label == "repair-link-family" {
            TASK.replace("Importnt", "Important")
        } else {
            TASK.replace("type: task\n", "type: task\nstatus: todo\n")
        };
        assert_eq!(written(&vault, "zz-holder.md"), expected, "{label}");
    }
}

/// Wait until the out-of-band move has been derived and the holder is broken.
fn moved_on_disk(host: &attach::ServingHost, vault: &attach::Vault, from: &str, to: &str) {
    let destination = vault.path().join(FOLDER).join(to);
    std::fs::create_dir_all(destination.parent().expect("a parent")).expect("make destination");
    std::fs::rename(vault.path().join(FOLDER).join(from), destination).expect("move outside norn");
    wait_until(
        "the move and broken link are derived",
        attach::read_budget(attach::READY_LIMIT),
        || {
            let mut store = vault.store();
            let snapshot = store.begin_request();
            let held = snapshot
                .stored_document(&norn_store::DocumentPath::new(at(to).as_str()).expect("path"))
                .expect("live document");
            let dead = snapshot
                .stored_tombstone(&norn_store::DocumentPath::new(at(from).as_str()).expect("path"))
                .expect("death");
            let broken = link_findings_of(host, vault, "zz-holder.md");
            if held.is_some()
                && dead.is_some()
                && broken.iter().any(|row| row.kind == FindingKind::Broken)
            {
                Observed::Met(())
            } else {
                Observed::pending(format!("{held:?} {dead:?} {broken:?}"))
            }
        },
    )
    .expect("the move settles");
}

/// **A broken wikilink follows one tombstone to one live holder outside its selection.**
#[test]
fn a_broken_wikilink_follows_one_tombstone_to_one_live_holder() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-follow-wiki",
        "version: 1\n",
        &[
            ("old.md", b"# Followed\n"),
            ("zz-holder.md", b"See [[old#Heading|Title]] and ![[old]].\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    moved_on_disk(&host, &vault, "old.md", "new.md");
    let findings = link_findings_of(&host, &vault, "zz-holder.md");
    let broken: Vec<_> = findings
        .iter()
        .filter(|row| row.kind == FindingKind::Broken)
        .collect();
    assert_eq!(broken.len(), 2);
    let strict = previewed(
        host.repair(
            RepairParams::new(address(&vault), ApplyMode::Preview)
                .with_predicates([Predicate::path(format!("{FOLDER}zz-holder.md"))])
                .with_threshold(Confidence::Declared),
        ),
    );
    assert!(strict.operations.is_empty(), "{strict:?}");
    assert_eq!(provenance(&strict).skipped.len(), 2);
    for skipped in &provenance(&strict).skipped {
        assert_eq!(skipped.reason, SkipReason::BelowThreshold);
        let proposed = skipped.proposed.as_ref().expect("the derived operation");
        assert_eq!(
            proposed.kind,
            OperationKind::rewrite_link(
                at("zz-holder.md"),
                norn_wire::LinkFamily::Wikilink,
                "old",
                "new"
            )
        );
        assert_eq!(proposed.conditions.len(), 1);
    }
    let plan = previewed(
        host.repair(
            RepairParams::new(address(&vault), ApplyMode::Preview)
                .with_predicates([Predicate::path(format!("{FOLDER}zz-holder.md"))]),
        ),
    );
    assert_eq!(plan.operations.len(), 1, "{plan:?}");
    let operation = &plan.operations[0];
    assert_eq!(
        operation.kind,
        OperationKind::rewrite_link(
            at("zz-holder.md"),
            norn_wire::LinkFamily::Wikilink,
            "old",
            "new"
        )
    );
    let hash = norn_wire::ContentHash::new(format!(
        "sha256:{}",
        norn_fs::ContentHash::of(b"# Followed\n").to_hex()
    ))
    .expect("hash");
    assert_eq!(
        operation.conditions,
        vec![norn_wire::AuthorCondition::content_hash(
            at("new.md"),
            hash.clone()
        )]
    );
    assert!(
        plan.conditions
            .contains(&norn_wire::PlanCondition::content_hash(at("new.md"), hash))
    );
    for (address, after) in [
        ("new", norn_wire::Resolves::one(at("new.md"))),
        ("old", norn_wire::Resolves::none()),
    ] {
        assert!(
            plan.conditions
                .contains(&norn_wire::PlanCondition::address_resolution(
                    norn_wire::LinkKey::new(
                        at("zz-holder.md"),
                        norn_wire::LinkFamily::Wikilink,
                        address
                    ),
                    after
                )),
            "{plan:?}"
        );
    }
    let citations = &provenance(&plan).citations;
    assert_eq!(citations.len(), 1);
    let cited: BTreeSet<_> = citations[0]
        .findings
        .iter()
        .map(|finding| {
            assert_eq!(finding.confidence, Confidence::Derived);
            finding.finding
        })
        .collect();
    assert_eq!(cited, broken.iter().map(|row| row.id).collect());
    let report = planned(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan),
    )));
    assert!(matches!(report, ApplyReport::Applied { .. }), "{report:?}");
    assert_eq!(
        written(&vault, "zz-holder.md"),
        "See [[new#Heading|Title]] and ![[new]].\n"
    );
}

/// **Wait for a live row or a death at an exact path.**
fn wait_for_stored_path(vault: &attach::Vault, name: &str, dead: bool) {
    wait_until(
        "the disk change is derived",
        attach::state_budget(attach::READY_LIMIT),
        || {
            let mut store = vault.store();
            let snapshot = store.begin_request();
            let path = norn_store::DocumentPath::new(at(name).as_str()).expect("path");
            let present = if dead {
                snapshot.stored_tombstone(&path).expect("death").is_some()
            } else {
                snapshot.stored_document(&path).expect("live row").is_some()
            };
            if present {
                Observed::Met(())
            } else {
                Observed::pending(name)
            }
        },
    )
    .expect("the row settles");
}

/// **Run a check against a previewed follow while the attachment stays held.**
fn with_followed_plan(
    label: &str,
    check: impl FnOnce(&attach::ServingHost, &attach::Vault, ResolvedPlan),
) {
    let (_sandbox, vault, host) = a_vault_under(
        label,
        "version: 1\n",
        &[
            ("old.md", b"# Followed\n"),
            ("zz-holder.md", b"See [[old]].\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    moved_on_disk(&host, &vault, "old.md", "new.md");
    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));
    assert_eq!(plan.operations.len(), 1, "{plan:?}");
    check(&host, &vault, plan);
}

/// **Recreating the old target refuses the replaced address's recorded resolution.**
#[test]
fn recreating_the_old_target_between_preview_and_apply_refuses_through_the_replaced_address() {
    with_followed_plan("host-repair-follow-recreated", |host, vault, plan| {
        std::fs::write(vault.path().join(FOLDER).join("old.md"), b"# Recreated\n")
            .expect("recreate old target");
        wait_for_stored_path(vault, "old.md", false);
        let (_, _, checks) = apply_refused(host, ApplyMode::Apply, &plan);
        let replaced = norn_wire::PlanCondition::address_resolution(
            norn_wire::LinkKey::new(at("zz-holder.md"), norn_wire::LinkFamily::Wikilink, "old"),
            norn_wire::Resolves::none(),
        );
        assert!(fails(&checks, &replaced), "{checks:?}");
        assert_eq!(written(vault, "zz-holder.md"), "See [[old]].\n");
    });
}

/// **A broken wikilink suggests its best stem, guards both addresses and applies only when suggestions are admitted.**
#[test]
fn a_broken_wikilink_suggests_its_most_similar_stem_through_preview_then_apply() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-similarity",
        "version: 1\n",
        &[
            ("abcdefghij.md", b"# Target\n"),
            ("zz-holder.md", b"See [[abcdefghix]].\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let strict = previewed(host.repair(repairing(&vault, ApplyMode::Preview)));
    let skipped = &provenance(&strict).skipped[0];
    assert_eq!(skipped.reason, SkipReason::BelowThreshold);
    assert_eq!(
        skipped.note.as_deref(),
        Some("similarity 0.69 (trigram, cutoff 0.50)")
    );
    let operation = skipped.proposed.as_ref().expect("suggested rewrite");
    assert_eq!(
        operation.kind,
        OperationKind::rewrite_link(
            at("zz-holder.md"),
            norn_wire::LinkFamily::Wikilink,
            "abcdefghix",
            "abcdefghij"
        )
    );
    assert!(operation.conditions.is_empty());
    let plan = previewed(
        host.repair(repairing(&vault, ApplyMode::Preview).with_threshold(Confidence::Suggested)),
    );
    assert_eq!(plan.operations.len(), 1);
    let cited = &provenance(&plan).citations[0].findings[0];
    assert_eq!(cited.confidence, Confidence::Suggested);
    assert_eq!(cited.notes, vec!["similarity 0.69 (trigram, cutoff 0.50)"]);
    for (address, after) in [
        ("abcdefghix", norn_wire::Resolves::none()),
        ("abcdefghij", norn_wire::Resolves::one(at("abcdefghij.md"))),
    ] {
        assert!(
            plan.conditions
                .contains(&norn_wire::PlanCondition::address_resolution(
                    norn_wire::LinkKey::new(
                        at("zz-holder.md"),
                        norn_wire::LinkFamily::Wikilink,
                        address
                    ),
                    after
                ))
        );
    }
    assert!(matches!(
        planned(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(plan.clone())
        ))),
        ApplyReport::Applied { .. }
    ));
    assert_eq!(written(&vault, "zz-holder.md"), "See [[abcdefghij]].\n");
}

/// **A repair keeps a table's cells.** A link repair and a missing-heading
/// repair respell what stands before the escaped bar and leave the bar, the
/// title and every other byte of the row.
#[test]
fn a_repair_of_a_link_in_a_table_keeps_the_escaped_bar() {
    const TABLE: &str = "| a | b |\n|---|---|\n\
        | [[abcdefghix\\|text]] | [[zz-target#Importnt Heading\\|part]] |\n\
        | [[abcdefghij\\|whole]] | ![[ abcdefghix \\| 200 ]] |\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-table",
        "version: 1\n",
        &[
            ("abcdefghij.md", b"# Target\n"),
            ("zz-holder.md", TABLE.as_bytes()),
            ("zz-target.md", b"# Important Heading\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found: BTreeSet<_> = subjects(&host, &vault)
        .into_iter()
        .map(|(_, kind, target)| (kind, target))
        .collect();
    assert_eq!(
        found,
        BTreeSet::from([
            ("link/broken".to_string(), "abcdefghix".to_string()),
            (
                "link/missing-heading".to_string(),
                "zz-target#Importnt Heading".to_string()
            ),
        ])
    );
    let report = planned(
        host.repair(repairing(&vault, ApplyMode::Apply).with_threshold(Confidence::Suggested)),
    );
    assert!(matches!(report, ApplyReport::Applied { .. }), "{report:?}");
    assert_eq!(
        written(&vault, "zz-holder.md"),
        TABLE
            .replace("abcdefghix", "abcdefghij")
            .replace("Importnt", "Important")
    );
    assert!(standing(&host, &vault, |request| request).is_empty());
}

/// **A resolved 5C preview and an apply-mode repair write every expected fix identically.**
#[test]
fn a_5c_previews_plan_lands_through_apply() {
    let (_first_box, first, first_host, first_lease) =
        a_vault_with_every_5c_fix("repair-5c-direct");
    let direct =
        planned(first_host.repair(
            repairing_beneath(&first, ApplyMode::Apply).with_threshold(Confidence::Suggested),
        ));
    assert!(matches!(direct, ApplyReport::Applied { .. }), "{direct:?}");
    drop(first_lease);
    drop(first_host);
    let (_second_box, second, second_host, _second_lease) =
        a_vault_with_every_5c_fix("repair-5c-resolved");
    let preview = previewed(second_host.repair(
        repairing_beneath(&second, ApplyMode::Preview).with_threshold(Confidence::Suggested),
    ));
    let sent = planned(second_host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(preview),
    )));
    assert!(matches!(sent, ApplyReport::Applied { .. }), "{sent:?}");
    assert_eq!(
        std::fs::read(second.path().join(FOLDER).join("zz-holder.md")).expect("resolved holder"),
        std::fs::read(first.path().join(FOLDER).join("zz-holder.md")).expect("direct holder"),
    );
    assert_eq!(
        std::fs::read(second.path().join(FOLDER).join("zz-holder.md")).expect("repaired holder"),
        b"---\ntype: task\nstatus: todo\n---\n[[new]] [[abcdefghij]] [[zz-target#Important Heading]] #draft\n",
    );
}

/// One holder under one schema needs move-following and all four 5C suggestions.
fn a_vault_with_every_5c_fix(
    label: &str,
) -> (
    Sandbox,
    attach::Vault,
    attach::ServingHost,
    norn_host::DemandLease<norn_host::ProductionEntryOps>,
) {
    let (sandbox, vault, host) = a_vault_under(
        label,
        "version: 1\ntags: {declared: [draft], undeclared: report}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      status: {values: [todo, done]}\n",
        &[
            ("old.md", b"# Unique followed document\n"),
            ("abcdefghij.md", b"# Similar target\n"),
            ("zz-target.md", b"# Important Heading\n"),
            ("zz-holder.md", b"---\ntype: task\nstatus: todx\n---\n[[old]] [[abcdefghix]] [[zz-target#Important Headinh]] #darft\n"),
        ],
    );
    let lease = attach::attach_and_wait(&host, vault.name());
    moved_on_disk(&host, &vault, "old.md", "new.md");
    (sandbox, vault, host, lease)
}

/// The rules the wrong target type cases repair under: a task's `project` and
/// `lead` link to a project and a person, `owner` is renamed to `keeper`, which
/// no rule constrains, and a task belongs outside `inbox/`, beyond the reach of
/// the rule there. A note in `people/` defaults to a person and one in
/// `plans/` to a plan, and a `proj` is a project.
const LINKED_TYPES: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    target_type: {project: project, lead: person, owner: person}\n    forbidden: {owner: {rename_to: keeper}, scratch: remove}\n    allowed_paths: {paths: ['zz-repair/tasks/**'], route: 'zz-repair/tasks/'}\n  inbox:\n    match: {path: 'zz-repair/inbox/**'}\n    target_type: {area: area}\n  people:\n    match: {path: 'zz-repair/people/**'}\n    required: {type: {default: person}}\n  plans:\n    match: {path: 'zz-repair/plans/**'}\n    required: {type: {default: plan}}\n  projects:\n    match: {path: 'zz-repair/projects/**'}\n    one_of: {type: {values: [project, note], synonyms: {proj: project}}}\n";

/// **No repair fixes a wrong target type, and none lists one its own plan
/// ends.** Each is skipped for having no declared fix, unless the plan gives
/// the note reached a type the rules allow, renames or removes the field the
/// link stands in, or routes the holder out of the rule: then it is neither
/// fixed nor skipped. Where the plan's default is another wrong type, or
/// touches neither note, it is skipped as it stands. What the preview skips is
/// what a validate reports once the plan is applied.
#[test]
fn a_repair_skips_a_wrong_target_type_unless_its_own_plan_ends_it() {
    let (_sandbox, vault, host) = a_vault_under(
        "host-repair-target-type",
        LINKED_TYPES,
        &[
            (
                "tasks/a.md",
                b"---\ntype: task\nlead: \"[[people/p]]\"\nproject: [\"[[projects/x]]\", \"[[projects/y]]\", \"[[plans/q]]\"]\n---\n# A\n",
            ),
            (
                "tasks/b.md",
                b"---\ntype: task\nowner: \"[[projects/y]]\"\nscratch: \"[[projects/y]]\"\n---\n# B\n",
            ),
            (
                "inbox/c.md",
                b"---\ntype: task\narea: \"[[projects/y]]\"\nproject: \"[[projects/y]]\"\n---\n# C\n",
            ),
            ("people/p.md", b"# P\n"),
            ("plans/q.md", b"# Q\n"),
            ("projects/x.md", b"---\ntype: proj\n---\n# X\n"),
            ("projects/y.md", b"---\ntype: note\n---\n# Y\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let wrong = |rows: Vec<norn_wire::FindingRow>| -> BTreeMap<u64, (String, String, String)> {
        rows.into_iter()
            .filter(|row| row.kind == FindingKind::WrongTargetType)
            .map(|row| {
                let about = row.target_type.expect("what the finding is about");
                let holder = row.path.as_str().rsplit('/').next().unwrap().to_string();
                (row.id, (holder, row.target.expect("its field"), about.link))
            })
            .collect()
    };
    let before = wrong(findings_beneath(&host, &vault));
    assert_eq!(before.len(), 7, "{before:?}");

    let plan = previewed(host.repair(repairing_beneath(&vault, ApplyMode::Preview)));
    let skipped: BTreeSet<(String, String, String)> = provenance(&plan)
        .skipped
        .iter()
        .filter_map(|skipped| {
            let about = before.get(&skipped.finding)?.clone();
            assert_eq!(skipped.reason, SkipReason::NoDeclaredFix, "{about:?}");
            Some(about)
        })
        .collect();
    let named = |holder: &str, field: &str, link: &str| {
        (holder.to_string(), field.to_string(), link.to_string())
    };
    assert_eq!(
        skipped,
        BTreeSet::from([
            named("a.md", "project", "plans/q"),
            named("a.md", "project", "projects/y"),
            named("c.md", "project", "projects/y"),
        ])
    );

    let ApplyReport::Applied { .. } =
        planned(host.repair(repairing_beneath(&vault, ApplyMode::Apply)))
    else {
        panic!("the repair applies");
    };
    let after: BTreeSet<_> = wrong(findings_beneath(&host, &vault))
        .into_values()
        .collect();
    assert_eq!(after, skipped, "what is skipped is what still stands");

    let alone = previewed(
        host.repair(
            repairing_beneath(&vault, ApplyMode::Preview)
                .with_kinds([FindingSelector::Kind(FindingKind::WrongTargetType)]),
        ),
    );
    assert_eq!(alone.operations, vec![]);
    assert_eq!(provenance(&alone).skipped.len(), 3);
}

/// A task requires `owner` and `status`, each with a default, and `kind`
/// brings in a rule of its own.
const FILLING_BOTH: &str = "version: 1\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    required:\n      owner: {default: sam}\n      status: {default: todo}\n  works:\n    match: {frontmatter: {type: work}}\n    required:\n      kind: {default: chore}\n  chores:\n    match: {frontmatter: {kind: chore}}\n    required:\n      due:\n";

/// What each finding beneath [`FOLDER`] is: its document, kind and subject,
/// sorted. A finding's id moves when its document is derived again.
fn subjects(host: &attach::ServingHost, vault: &attach::Vault) -> Vec<(String, String, String)> {
    let mut held: Vec<_> = findings_beneath(host, vault)
        .into_iter()
        .map(|row| {
            (
                row.path.to_string(),
                row.kind.to_string(),
                row.target.unwrap_or_default(),
            )
        })
        .collect();
    held.sort();
    held
}

fn cited_ids(plan: &ResolvedPlan) -> Vec<u64> {
    provenance(plan)
        .citations
        .iter()
        .flat_map(|citation| &citation.findings)
        .map(|cited| cited.finding)
        .collect()
}

/// **A repair of one field fixes that field and nothing else**: of two
/// missing fields with declared defaults, only the one named is planned, cited
/// and written, in every document of the selection and in batches of one. The
/// other field, the links and every other byte stand, and a fresh validate
/// reports exactly the findings left.
#[test]
fn a_repair_of_one_missing_field_leaves_the_other_and_every_other_byte() {
    const TASK: &str =
        "---\ntype: task # kept\n---\n# A\n\nSee [[gone-one#Part]] and [[gone-two]].\n";
    let (_sandbox, vault, host) = a_vault_under(
        "repair-one-field",
        FILLING_BOTH,
        &[("a.md", TASK.as_bytes()), ("b.md", TASK.as_bytes())],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = subjects(&host, &vault);
    assert_eq!(before.len(), 8, "{before:?}");
    let owner = finding_of(&host, &vault, "a.md", FindingKind::RequiredMissing, "owner");
    let asked = |mode, field: &str| repairing(&vault, mode).with_fields([field]).with_limit(1);

    let plan = previewed(host.repair(asked(ApplyMode::Preview, "owner")));
    assert_eq!(plan.operations, vec![setting(1, "a.md", "owner", "sam")]);
    assert_eq!(cited_ids(&plan), [owner]);
    assert!(skipped_ids(&plan).is_empty(), "{plan:?}");
    assert_eq!(provenance(&plan).remaining, Some(1));
    // The other field is its own selection, asked of the same host.
    let other = previewed(host.repair(asked(ApplyMode::Preview, "status")));
    assert_eq!(other.operations, vec![setting(1, "a.md", "status", "todo")]);

    let mut request = asked(ApplyMode::Apply, "owner");
    loop {
        let ApplyReport::Applied { plan, .. } = planned(host.repair(request.clone())) else {
            panic!("the repair applies");
        };
        match provenance(&plan).cursor.clone() {
            Some(cursor) => request = request.with_after(*cursor),
            None => break,
        }
    }
    for name in ["a.md", "b.md"] {
        assert_eq!(
            written(&vault, name),
            TASK.replace("# kept\n", "# kept\nowner: sam\n"),
            "{name}"
        );
    }
    let left: Vec<_> = before
        .into_iter()
        .filter(|(.., subject)| subject != "owner")
        .collect();
    assert_eq!(subjects(&host, &vault), left);
}

/// **A repair of one written target follows that link alone**: of two broken
/// destinations in one document, each with a fix, the one named is rewritten
/// under every spelling of the request, and the other stands reported.
#[test]
fn a_repair_of_one_broken_target_leaves_the_other_destination() {
    const HOLDER: &str = "[[first#Part|One]] [[second]] [[first]]\n";
    let (_sandbox, vault, host) = a_vault_under(
        "repair-one-target",
        "version: 1\n",
        &[
            ("first.md", b"# Part\n"),
            ("second.md", b"# Second\n"),
            ("zz-holder.md", HOLDER.as_bytes()),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    moved_on_disk(&host, &vault, "second.md", "moved/two.md");
    moved_on_disk(&host, &vault, "first.md", "moved/one.md");
    wait_until(
        "every link of the holder to be broken",
        attach::read_budget(attach::READY_LIMIT),
        || match subjects(&host, &vault).len() {
            3 => Observed::Met(()),
            stood => Observed::pending(format!("{stood} findings stand")),
        },
    )
    .expect("both moves settle");
    let previewing = |target: &str| {
        previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_targets([target])))
    };
    let rewrites = |plan: &ResolvedPlan| -> Vec<(String, String)> {
        plan.operations
            .iter()
            .map(|operation| match &operation.kind {
                OperationKind::RewriteLink { from, to, .. } => (from.clone(), to.clone()),
                other => panic!("a link repair planned {other:?}"),
            })
            .collect()
    };
    let to_one = [("first".to_string(), "one".to_string())];
    let whole = previewing("first");
    assert_eq!(rewrites(&whole), to_one);
    assert_eq!(cited_ids(&whole).len(), 2);
    assert_eq!(previewing("[[first|One]]"), whole);
    assert_eq!(
        rewrites(&previewing("second")),
        [("second".into(), "two".into())]
    );
    let nothing = previewing("First");
    assert!(nothing.operations.is_empty() && skipped_ids(&nothing).is_empty());

    // An operation respells every link to its address in the document, so a
    // fix of one heading's link takes the other along, and its citation says
    // so. The plan cites the one selected.
    let notes = |plan: &ResolvedPlan| provenance(plan).citations[0].findings[0].notes.clone();
    assert_eq!(notes(&whole), Vec::<String>::new());
    let part = previewing("first#Part");
    assert_eq!(rewrites(&part), to_one);
    assert_eq!(cited_ids(&part).len(), 1);
    assert_eq!(
        notes(&part),
        ["also respells 1 other link to `first` in this document"]
    );

    let report = planned(host.repair(repairing(&vault, ApplyMode::Apply).with_targets(["first"])));
    assert!(matches!(report, ApplyReport::Applied { .. }), "{report:?}");
    assert_eq!(
        written(&vault, "zz-holder.md"),
        "[[one#Part|One]] [[second]] [[one]]\n"
    );
    assert_eq!(
        subjects(&host, &vault),
        [(
            at("zz-holder.md").to_string(),
            "link/broken".to_string(),
            "second".to_string()
        )]
    );
}

/// **The count of the other links a rewrite takes along is of the links left**:
/// a selected link that an earlier fix of the same repair removed, with the
/// field holding it, is none of them.
#[test]
fn a_rewrite_counts_the_links_it_takes_along_after_the_fields_a_fix_removed() {
    const SCHEMA: &str = "version: 1\nrules:\n  t:\n    match: {frontmatter: {type: task}}\n    \
                          forbidden: {scratch: remove}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "repair-along-removed",
        SCHEMA,
        &[
            ("n.md", b"# H\n"),
            (
                "a.md",
                b"---\ntype: task\nscratch: \"[[vault://zz-repair/n]]\"\n---\n[[vault://zz-repair/n]] [[vault://zz-repair/n#Nope]]\n",
            ),
            (
                "b.md",
                b"---\ntype: task\n---\n[[vault://zz-repair/n]] [[vault://zz-repair/n#Nope]]\n",
            ),
            (
                "c.md",
                b"---\ntype: task\nscratch: \"[[vault://zz-repair/n]]\"\n---\n[[vault://zz-repair/n]]\n",
            ),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = previewed(
        host.repair(
            repairing(&vault, ApplyMode::Preview)
                .with_kinds([FindingKind::Forbidden, FindingKind::VaultScheme]),
        ),
    );
    let mut notes: BTreeMap<String, Vec<Vec<String>>> = BTreeMap::new();
    for (operation, citation) in plan.operations.iter().zip(&provenance(&plan).citations) {
        if let OperationKind::RewriteLink { path, .. } = &operation.kind {
            let said = citation.findings.iter().map(|found| found.notes.clone());
            notes.entry(path.to_string()).or_default().extend(said);
        }
    }
    let along =
        vec!["also respells 1 other link to `vault://zz-repair/n` in this document".to_string()];
    assert_eq!(
        notes,
        BTreeMap::from([
            (at("a.md").to_string(), vec![along.clone(), along.clone()]),
            (at("b.md").to_string(), vec![along]),
            (at("c.md").to_string(), vec![Vec::new(), Vec::new()]),
        ]),
        "{plan:?}"
    );
}

/// **A fix whose consequence reaches past its field is not made silently**:
/// filling `kind` would bring in a rule requiring `due`, so a repair of `kind`
/// alone skips it naming `due`, and writes nothing.
#[test]
fn a_repair_of_a_field_reports_the_fields_its_fix_would_bring_in() {
    let (_sandbox, vault, host) = a_vault_under(
        "repair-field-consequence",
        FILLING_BOTH,
        &[("a.md", b"---\ntype: work\n---\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = previewed(host.repair(repairing(&vault, ApplyMode::Preview).with_fields(["kind"])));
    assert!(plan.operations.is_empty());
    let [skipped] = provenance(&plan).skipped.as_slice() else {
        panic!("one skip: {plan:?}");
    };
    assert_eq!(skipped.reason, SkipReason::BringsInRequiredFields);
    assert_eq!(
        skipped.required_fields,
        Some(RequiredFieldHead::new([RequiredField::new("due")], 1).expect("a head"))
    );
}

/// **A selection that finds nothing writes nothing, and one that names
/// nothing is refused before anything is planned**: a known field with no
/// finding, a written link nothing is broken about, and a field beside a kind
/// it cannot match are empty repairs; an unknown field and a text that is no
/// link are refused, by a repair in both modes and by a validate alike.
#[test]
fn an_empty_field_or_target_repair_writes_nothing_and_an_unknown_one_is_refused() {
    let (_sandbox, vault, host) = a_vault_under(
        "repair-subject-empty",
        FILLING_BOTH,
        &[("a.md", b"---\ntype: task\n---\n[[gone]]\n")],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let bytes = tree_bytes(vault.path());
    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        for empty in [
            repairing(&vault, mode).with_fields(["due"]),
            repairing(&vault, mode).with_targets(["elsewhere"]),
            repairing(&vault, mode)
                .with_fields(["owner"])
                .with_kinds([FindingKind::Broken]),
        ] {
            let plan = match planned(host.repair(empty.clone())) {
                ApplyReport::Previewed { plan, .. } | ApplyReport::Applied { plan, .. } => plan,
                other => panic!("{other:?}"),
            };
            assert!(plan.operations.is_empty(), "{empty:?}");
            assert!(skipped_ids(&plan).is_empty(), "{empty:?}");
            assert_eq!(provenance(&plan).remaining, Some(0), "{empty:?}");
        }
        for (field, near) in [("onwer", vec!["owner".to_string()]), ("zzz", Vec::new())] {
            let detail = ErrorDetail::unknown_field(field, near);
            let refusal =
                refused(host.repair(repairing(&vault, mode).with_fields(["owner", field])));
            assert_eq!(refusal.code(), &ReasonCode::VaultUnknownField);
            assert_eq!(refusal.detail(), &detail);
            let asked = ValidateParams::new(address(&vault)).with_fields([field]);
            let refusal = host.validate(&asked).expect_err("the field is unknown");
            assert_eq!(refusal.detail(), &detail);
        }
        for text in ["", "[[gone", "see [[gone]]"] {
            let detail = ErrorDetail::unreadable_target(text);
            let refusal = refused(host.repair(repairing(&vault, mode).with_targets([text])));
            assert_eq!(refusal.code(), &ReasonCode::RequestUnreadableTarget);
            assert_eq!(refusal.detail(), &detail);
            let asked = ValidateParams::new(address(&vault)).with_targets([text]);
            let refusal = host.validate(&asked).expect_err("the text names no link");
            assert_eq!(refusal.detail(), &detail);
        }
    }
    assert_eq!(tree_bytes(vault.path()), bytes);
}

/// The plan `host` previews for a repair of every document beneath
/// [`FOLDER`] down to `threshold`, then the one it applies, which must be the
/// same whole plan, whether or not it writes.
fn answered_alike(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    threshold: Confidence,
) -> ResolvedPlan {
    let preview = previewed(
        host.repair(repairing_beneath(vault, ApplyMode::Preview).with_threshold(threshold)),
    );
    let ApplyReport::Applied { plan, .. } =
        planned(host.repair(repairing_beneath(vault, ApplyMode::Apply).with_threshold(threshold)))
    else {
        panic!("the repair applies");
    };
    assert_eq!(plan, preview, "an apply plans what its preview did");
    preview
}

/// Each skip of `plan`: the note, the finding's kind and why it was skipped.
fn skips(plan: &ResolvedPlan) -> Vec<(DocumentPath, FindingKind, SkipReason)> {
    provenance(plan)
        .skipped
        .iter()
        .map(|skip| {
            (
                skip.path.clone().expect("a note"),
                skip.kind.expect("a kind"),
                skip.reason,
            )
        })
        .collect()
}

/// **A route whose cascade cannot respell a link leaves the note holding it
/// as it stands**, and that note's own finding is skipped beside the move.
#[test]
fn a_route_leaving_a_link_it_cannot_respell_answers_beside_the_holders_own_finding() {
    let schema = "version: 1\nrules:\n  t:\n    match: {frontmatter: {kind: template}}\n    allowed_paths: {paths: ['zz-repair/tmpl/**'], route: 'zz-repair/tmpl/'}\n  cats:\n    match: {path: 'zz-repair/cats/**'}\n    required: {status: }\n";
    let holder = b"---\nsee: [\"[[/zz-repair/people/a]]\"]\n---\n";
    let (_sandbox, vault, host) = a_vault_under(
        "repair-route-unrespelled-link",
        schema,
        &[
            ("cats/n.md", holder),
            ("people/a.md", b"---\nkind: template\n---\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = answered_alike(&host, &vault, Confidence::Declared);
    assert_eq!(
        kinds(&plan),
        [OperationKind::move_document(
            at("people/a.md"),
            at("tmpl/a.md")
        )]
    );
    assert_eq!(
        skips(&plan),
        [(
            at("cats/n.md"),
            FindingKind::RequiredMissing,
            SkipReason::NoDeclaredFix
        )]
    );
    let named = plan
        .transitions
        .iter()
        .find(|transition| transition.path == at("cats/n.md"))
        .expect("the plan names the holder");
    assert_eq!(named.before, named.after);
    assert_eq!(written(&vault, "cats/n.md").as_bytes(), holder);
    assert!(stands(&vault, "tmpl/a.md") && !stands(&vault, "people/a.md"));
}

/// **A misplaced note whose own field holds a relative link the move would
/// respell answers a plan at every threshold**: where a finding or a rule reads
/// that field by value the route is skipped as respelling a judged link, naming
/// the note and the field, and the batch's other route still lands.
#[test]
fn a_route_that_would_respell_the_notes_own_judged_relative_link_answers_a_plan() {
    let placing = "  inbox:\n    match: {path: 'zz-repair/x/**'}\n    allowed_paths: {paths: ['zz-repair/a/**'], route: 'zz-repair/a/'}\n";
    let closed = format!(
        "version: 1\nrules:\n{placing}  every:\n    one_of: {{status: {{values: [todo, done]}}}}\n"
    );
    let shaped =
        format!("version: 1\nfields: {{up: {{type: link, shape: list}}}}\nrules:\n{placing}");
    let all = [
        Confidence::Declared,
        Confidence::Derived,
        Confidence::Suggested,
    ];
    for (label, schema, field, beside, thresholds) in [
        ("own-link-closed", &closed, "status", "b/n1.md", &all[..]),
        ("own-link-shape", &shaped, "up", "b/n1.md", &all[..1]),
    ] {
        let holder = format!("---\n{field}: \"[[./n1]]\"\n---\n");
        let (_sandbox, vault, host) = a_vault_under(
            label,
            schema,
            &[
                ("x/n2.md", holder.as_bytes()),
                ("x/other.md", b"plain\n"),
                (beside, b"x\n"),
            ],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        for threshold in thresholds {
            let plan =
                previewed(host.repair(
                    repairing_beneath(&vault, ApplyMode::Preview).with_threshold(*threshold),
                ));
            let skipped = provenance(&plan)
                .skipped
                .iter()
                .find(|skip| skip.kind == Some(FindingKind::Misplaced))
                .unwrap_or_else(|| panic!("{label} {threshold:?}: the route is skipped: {plan:?}"));
            assert_eq!(skipped.path, Some(at("x/n2.md")), "{label}");
            assert_eq!(skipped.reason, SkipReason::RespellsAJudgedLink, "{label}");
            let note = skipped.note.as_deref().unwrap_or_default();
            assert!(
                note.contains(&format!("`{field}`")) && note.contains("`zz-repair/x/n2.md`"),
                "{label}: {note}"
            );
        }
        let plan = answered_alike(&host, &vault, Confidence::Declared);
        assert_eq!(
            kinds(&plan),
            [OperationKind::move_document(
                at("x/other.md"),
                at("a/other.md")
            )],
            "{label}"
        );
        assert_eq!(written(&vault, "x/n2.md"), holder, "{label}");
    }

    // The shape case as filed: the note its link names stands beside it and
    // is routed too.
    let (_sandbox, vault, host) = a_vault_under(
        "own-link-beside",
        &shaped,
        &[
            ("x/n1.md", b"x\n"),
            ("x/n2.md", b"---\nup: \"[[./n1]]\"\n---\n"),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let whole = |mode| repairing_beneath(&vault, mode).with_threshold(Confidence::Declared);
    let placed = |mode| whole(mode).with_kinds([FindingKind::Misplaced]);
    let narrowed = previewed(host.repair(placed(ApplyMode::Preview)));
    let plan = answered_alike(&host, &vault, Confidence::Declared);
    // The shape finding stands below the threshold, and moving either note
    // alone would respell the link it is about, so both wait.
    for plan in [&narrowed, &plan] {
        assert!(kinds(plan).is_empty(), "{plan:?}");
        for note in ["x/n1.md", "x/n2.md"] {
            assert!(skips(plan).contains(&(
                at(note),
                FindingKind::Misplaced,
                SkipReason::RespellsAJudgedLink
            )));
        }
    }
    // The default threshold fixes the shape, and the next repair moves both.
    for _ in 0..2 {
        answered_alike(&host, &vault, Confidence::Derived);
    }
    assert!(stands(&vault, "a/n1.md") && stands(&vault, "a/n2.md"));
    assert!(findings_beneath(&host, &vault).is_empty());
}

/// **A route whose note holds a relative link in a judged field moves unless
/// the new spelling breaks a rule, and a heading fix made after it is held to
/// the same**: the fix is skipped, never the whole repair refused.
#[test]
fn a_routes_own_relative_link_moves_within_its_limit_and_holds_back_a_heading_fix_past_it() {
    let note = b"---\nup: \"[[./n#Quarterly Goal]]\"\n---\n";
    for (label, limit, up, skipped) in [
        ("own-link-within", 80, "[[../x/n#Quarterly Goals]]", None),
        (
            "own-link-heading",
            25,
            "[[../x/n#Quarterly Goal]]",
            Some(SkipReason::JudgeWouldRefuse),
        ),
    ] {
        let schema = format!(
            "version: 1\nrules:\n  inbox:\n    match: {{path: 'zz-repair/x/a.md'}}\n    allowed_paths: {{paths: ['zz-repair/p/**'], route: 'zz-repair/p/'}}\n  len:\n    max_length: {{up: {limit}}}\n"
        );
        let (_sandbox, vault, host) = a_vault_under(
            label,
            &schema,
            &[("x/a.md", &note[..]), ("x/n.md", b"# Quarterly Goals\n")],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        let plan = answered_alike(&host, &vault, Confidence::Suggested);
        assert_eq!(
            written(&vault, "p/a.md"),
            format!("---\nup: \"{up}\"\n---\n"),
            "{label}"
        );
        let heading: Vec<_> = skips(&plan)
            .into_iter()
            .filter(|(_, kind, _)| *kind == FindingKind::MissingHeading)
            .map(|(_, _, reason)| reason)
            .collect();
        assert_eq!(heading, Vec::from_iter(skipped), "{label}");
    }
}

/// **A relative link several files answer holds no route back**, since the move
/// leaves it as written: only a link the move would respell past a rule does.
#[test]
fn a_routes_own_ambiguous_link_holds_it_back_no_more_than_the_move_respells_it() {
    let schema = "version: 1\nrules:\n  inbox:\n    match: {path: 'zz-repair/x/a.md'}\n    allowed_paths: {paths: ['zz-repair/p/**'], route: 'zz-repair/p/'}\n  len:\n    max_length: {up: 10}\n";
    let note = b"---\nup: '[[./n.md]]'\n---\n";
    let files: [(&str, &[u8]); 3] = [("x/a.md", note), ("x/n.md", b"n\n"), ("x/n.md.md", b"m\n")];
    for (label, files, moves) in [
        ("own-link-ambiguous", &files[..], true),
        ("own-link-unique", &files[..2], false),
    ] {
        let (_sandbox, vault, host) = a_vault_under(label, schema, files);
        let _lease = attach::attach_and_wait(&host, vault.name());
        let plan = answered_alike(&host, &vault, Confidence::Declared);
        let (stands, reason) = match moves {
            true => ("p/a.md", None),
            false => ("x/a.md", Some(SkipReason::RespellsAJudgedLink)),
        };
        assert_eq!(written(&vault, stands).as_bytes(), note, "{label}");
        let misplaced = skips(&plan)
            .into_iter()
            .find(|(_, kind, _)| *kind == FindingKind::Misplaced)
            .map(|(_, _, reason)| reason);
        assert_eq!(misplaced, reason, "{label}");
    }
}

/// **A misplaced note no route moves stays reported beside a fix below the
/// threshold**: what lowering the threshold would write is composed with the
/// note's route already decided.
#[test]
fn a_misplaced_note_with_no_route_is_skipped_beside_a_fix_below_the_threshold() {
    let schema = "version: 1\ntags: {declared: [draft], undeclared: report}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    allowed_paths: {paths: ['zz-repair/tasks/**']}\n";
    let note = b"---\ntype: task\n---\nx #darft\n";
    let (_sandbox, vault, host) =
        a_vault_under("repair-misplaced-unrouted", schema, &[("t.md", note)]);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = answered_alike(&host, &vault, Confidence::Declared);
    assert!(plan.operations.is_empty());
    let mut skipped = skips(&plan);
    skipped.sort_by_key(|(_, kind, _)| kind.as_str());
    assert_eq!(
        skipped,
        [
            (
                at("t.md"),
                FindingKind::Misplaced,
                SkipReason::NoDeclaredFix
            ),
            (
                at("t.md"),
                FindingKind::UndeclaredTag,
                SkipReason::BelowThreshold
            ),
        ]
    );
    assert_eq!(written(&vault, "t.md").as_bytes(), note);
}

/// **A route the batch refuses leaves its note misplaced and reported** at
/// every threshold, however its other fixes compose.
#[test]
fn a_route_skipped_in_a_batch_of_renames_and_defaults_answers_a_plan() {
    let schema = "version: 1\nfields: {up: {type: link, shape: list}}\npaths: {validation_exempt: ['zz-repair/x/**']}\nrules:\n  task:\n    match: {frontmatter: {type: task}}\n    forbidden: {old: remove, was: {rename_to: project}}\n    allowed_paths: {paths: ['zz-repair/a/**'], route: 'zz-repair/a/'}\n  proj:\n    severity: error\n    match: {frontmatter: {type: project}}\n    allowed_paths: {paths: ['zz-repair/proj/**'], route: 'zz-repair/proj/'}\n  tmpl:\n    match: {frontmatter: {type: tmpl}}\n    allowed_paths: {paths: ['zz-repair/x/**'], route: 'zz-repair/x/'}\n  area:\n    match: {path: 'zz-repair/b/**'}\n    required: {type: {default: project}}\n    one_of: {type: {values: [project, phase, task, tmpl, goal], synonyms: {proj: project, ph: phase}}}\n  every:\n    forbidden: {kind: {rename_to: type}}\n";
    let (_sandbox, vault, host) = a_vault_under(
        "repair-route-skipped-batch",
        schema,
        &[
            (
                "n3.md",
                b"---\ntype: task\nwas: \"[[zz-repair/inbox/n16]]\"\n---\n",
            ),
            ("b/n10.md", b"---\n---\n"),
            (
                "inbox/n16.md",
                b"---\ntype: project\nold: \"[[n1]]\"\n---\n# Head One\n\npara ^b\n\n[[proj/n10]] [[n8#Haed Onee]]\n",
            ),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    for threshold in [
        Confidence::Declared,
        Confidence::Derived,
        Confidence::Suggested,
    ] {
        let plan = previewed(
            host.repair(repairing_beneath(&vault, ApplyMode::Preview).with_threshold(threshold)),
        );
        assert!(!plan.operations.is_empty(), "{threshold:?}");
    }
    let plan = answered_alike(&host, &vault, Confidence::Derived);
    let standing: BTreeSet<_> = findings_beneath(&host, &vault)
        .into_iter()
        .map(|row| row.kind.as_str())
        .collect();
    let skipped: BTreeSet<_> = skips(&plan)
        .into_iter()
        .map(|(_, kind, _)| kind.as_str())
        .collect();
    assert_eq!(standing, skipped, "every finding left standing is reported");
}

/// A task's `labels` hold a closed set whose synonyms name its members, and its
/// `old` is renamed to `new`.
const COMMENTED: &str = "version: 1\nfields:\n  labels: {type: text, shape: list}\nrules:\n  tasks:\n    match: {frontmatter: {type: task}}\n    one_of:\n      labels: {values: [red, blue, green], synonyms: {crimson: red, navy: blue}}\n    forbidden:\n      old: {rename_to: new}\n";

/// The state of a document holding `text`, as a plan records it.
fn holding(text: &str) -> norn_wire::FileState {
    norn_wire::FileState::present(
        norn_wire::ContentHash::new(format!(
            "sha256:{}",
            norn_fs::ContentHash::of(text.as_bytes()).to_hex()
        ))
        .expect("a hash"),
    )
}

/// **A fix writes the item or the name it fixes, and nothing else of the
/// author's**: block and flow lists, several offending items in one list, a
/// CRLF file, comments on the key line, on an item and between items, a
/// derived fix beside a declared one, and a rename. The preview records the
/// bytes the apply writes. An item whose own bytes hold a comment the fix
/// would lose is skipped with its reason, while the list's other item and the
/// document's other finding are fixed.
#[test]
fn a_repair_keeps_the_comments_and_spelling_it_does_not_fix() {
    let cases = [
        (
            "a.md",
            "---\ntype: task\nlabels: # ask Sam\n  - crimson # from the audit\n  # between\n  - 'blue' # keep\n  - \"NAVY\"\n  - navy\n---\n# A\n",
            "---\ntype: task\nlabels: # ask Sam\n  - red # from the audit\n  # between\n  - 'blue' # keep\n  - \"NAVY\"\n  - blue\n---\n# A\n",
        ),
        (
            "b.md",
            "---\r\ntype: task\r\nlabels: ['crimson', # audit\r\n  \"blue\", Green] # keep\r\n---\r\n# B\r\n",
            "---\r\ntype: task\r\nlabels: ['red', # audit\r\n  \"blue\", green] # keep\r\n---\r\n# B\r\n",
        ),
        (
            "c.md",
            "---\ntype: task\nold: \"x\"  # agreed with Kim\nz: 1\n---\n# C\n",
            "---\ntype: task\nnew: \"x\"  # agreed with Kim\nz: 1\n---\n# C\n",
        ),
        (
            "d.md",
            "---\ntype: task\nold: x # Kim\nlabels:\n  - >- # why\n    crimson\n  - navy # n\n---\n# D\n",
            "---\ntype: task\nnew: x # Kim\nlabels:\n  - >- # why\n    crimson\n  - blue # n\n---\n# D\n",
        ),
    ];
    let documents: Vec<(&str, &[u8])> = cases
        .iter()
        .map(|(name, before, _)| (*name, before.as_bytes()))
        .collect();
    let (_sandbox, vault, host) = a_vault_under("host-repair-comments", COMMENTED, &documents);
    let _lease = attach::attach_and_wait(&host, vault.name());

    let plan = previewed_then_applied(&host, &vault, |request| request);

    for (name, before, after) in cases {
        assert_eq!(written(&vault, name), after, "{name}");
        let transition = plan
            .transitions
            .iter()
            .find(|transition| transition.path == at(name))
            .expect("the document's transition");
        assert_eq!(transition.before, holding(before), "{name}");
        assert_eq!(transition.after, holding(after), "{name}");
    }
    let lost: Vec<_> = provenance(&plan)
        .skipped
        .iter()
        .filter(|skipped| skipped.path == Some(at("d.md")))
        .collect();
    let [lost] = lost.as_slice() else {
        panic!("one skip in d.md: {:?}", provenance(&plan).skipped);
    };
    assert_eq!(lost.reason, SkipReason::JudgeWouldRefuse);
    assert_eq!(lost.field.as_deref(), Some("labels"));
    assert!(
        lost.note
            .as_deref()
            .is_some_and(|note| note.contains("carries a comment this edit cannot keep")),
        "{lost:?}"
    );
}

/// **A set over a commented list keeps each comment with its item or writes
/// nothing**, and its preview records the bytes its apply writes.
#[test]
fn a_set_over_a_commented_list_keeps_its_comments_or_is_refused() {
    let before =
        "---\ntype: note\nlabels: # ask Sam\n  - crimson # audit\n  - 'blue' # keep\n---\n# A\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-set-commented-list",
        COMMENTED,
        &[("a.md", before.as_bytes())],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let set = |mode, items: &[&str]| {
        host.set(SetParams::new(
            address(&vault),
            mode,
            WriteTarget::path(at("a.md")),
            vec![FieldChange::set(
                "labels",
                AuthoredValue::list(items.iter().map(|item| AuthoredValue::string(*item))),
            )],
        ))
    };
    for mode in [ApplyMode::Preview, ApplyMode::Apply] {
        let refusal = refused(set(mode, &["crimson"]));
        assert!(
            format!("{refusal:?}").contains("carries a comment this edit cannot keep"),
            "{refusal:?}"
        );
    }
    assert_eq!(written(&vault, "a.md"), before);

    let after = "---\ntype: note\nlabels: # ask Sam\n  - red # audit\n  - 'blue' # keep\n  - green\n---\n# A\n";
    let plan = previewed(set(ApplyMode::Preview, &["red", "blue", "green"]));
    assert_eq!(plan.transitions[0].after, holding(after));
    planned(set(ApplyMode::Apply, &["red", "blue", "green"]));
    assert_eq!(written(&vault, "a.md"), after);
}

/// **A plan resolved before lists were written by their items still applies,
/// and lands the bytes it recorded**: a list set, a push onto a flow list, a
/// tag rewrite in one, and a rename planned as a set and a removal. Its
/// after-states are the check: a plan recording bytes neither way of writing
/// its lists gives is refused and writes nothing.
#[test]
fn a_plan_resolved_when_lists_were_written_whole_lands_what_it_recorded() {
    let before = "---\nlabels: # ask Sam\n- crimson # audit\n- 'blue'\nnames: ['a', b]\ntags: [\"work\", home]\nold: \"x\" # Kim\n---\n# A\n";
    let after = "---\nlabels:\n  - red\n  - blue\nnames: [a, b, c]\ntags: [place, home]\nnew: x\n---\n# A\n";
    let (_sandbox, vault, host) = a_vault_under(
        "host-apply-whole-list-plan",
        COMMENTED,
        &[("a.md", before.as_bytes())],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let target = || WriteTarget::path(at("a.md"));
    let texts =
        |items: &[&str]| AuthoredValue::list(items.iter().map(|item| AuthoredValue::string(*item)));
    let operations: Vec<Operation> = [
        OperationKind::set_frontmatter(target(), "labels", texts(&["red", "blue"])),
        OperationKind::push_frontmatter(target(), "names", AuthoredValue::string("c")),
        OperationKind::rewrite_tag(at("a.md"), "work", "place"),
        OperationKind::set_frontmatter(target(), "new", AuthoredValue::string("x")),
        OperationKind::remove_frontmatter(target(), "old"),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, kind)| {
        Operation::new(kind).with_id(OperationId::new(format!("op-{n}")).expect("an id"))
    })
    .collect();
    let mut plan = previewed(host.apply(ApplyParams::new(
        ApplyMode::Preview,
        PlanDocument::operations(norn_wire::AuthoredPlan::new(address(&vault), operations)),
    )));
    assert_ne!(plan.transitions[0].after, holding(after));

    plan.transitions[0].after = holding("neither");
    let refusal = refused(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan.clone()),
    )));
    assert_eq!(
        *refusal.code(),
        ReasonCode::RequestPlanInvalid,
        "{refusal:?}"
    );
    assert_eq!(written(&vault, "a.md"), before);

    plan.transitions[0].after = holding(after);
    let saved = serde_json::to_string(&plan).expect("a plan is written");
    let plan: ResolvedPlan = serde_json::from_str(&saved).expect("and read");
    planned(host.apply(ApplyParams::new(
        ApplyMode::Apply,
        PlanDocument::resolved(plan),
    )));
    assert_eq!(written(&vault, "a.md"), after);
}

/// The schema routing a note out of `inbox/` by its fields, `route` beneath
/// `p/`.
fn by_fields(route: &str) -> String {
    format!(
        "version: 1\npaths: {{exclude: ['zz-repair/p/Secret/**']}}\nrules:\n  inbox:\n    match: {{path: 'zz-repair/inbox/**'}}\n    allowed_paths: {{paths: ['zz-repair/p/**'], route: 'zz-repair/p/{route}'}}\n"
    )
}

/// The folder and file templates the cases compare.
const BY_FOLDER: &str = "{{frontmatter.project}}/";
const BY_FILE: &str = "{{frontmatter.project}}/{{frontmatter.title | slug}}.md";

/// The note the cases route, holding a relative link of its own.
const UNTITLED: &str = "---\nproject: Rail\ntitle: Spring Launch\n---\n# Plan\n\n[k](../keep.md)\n";

/// **A folder template keeps the file name and a file template names it, over
/// one vault**: the preview is the plan applied, links in both syntaxes follow
/// with their anchors and display text, no finding is left, and the store holds
/// what a rebuild derives.
#[test]
fn routes_by_fields_move_and_rename_with_every_link_following() {
    let holder = "[[Untitled]] [[Untitled#Plan|the plan]] ![[zz-repair/inbox/Untitled]]\n[a](inbox/Untitled.md#plan \"t\") [b](./inbox/Untitled.md)\n";
    for (label, route, to, links) in [
        (
            "by-folder",
            BY_FOLDER,
            "p/Rail/Untitled.md",
            "[[Untitled]] [[Untitled#Plan|the plan]] ![[p/Rail/Untitled]]\n[a](Rail/Untitled.md#plan \"t\") [b](./p/Rail/Untitled.md)\n",
        ),
        (
            "by-file",
            BY_FILE,
            "p/Rail/spring-launch.md",
            "[[spring-launch]] [[spring-launch#Plan|the plan]] ![[p/Rail/spring-launch]]\n[a](Rail/spring-launch.md#plan \"t\") [b](./p/Rail/spring-launch.md)\n",
        ),
    ] {
        let (sandbox, vault, host) = a_vault_under(
            label,
            &by_fields(route),
            &[
                ("inbox/Untitled.md", UNTITLED.as_bytes()),
                ("keep.md", b"k\n"),
                ("h.md", holder.as_bytes()),
            ],
        );
        let lease = attach::attach_and_wait(&host, vault.name());
        let plan = answered_alike(&host, &vault, Confidence::Declared);
        assert_eq!(
            kinds(&plan),
            [OperationKind::move_document(
                at("inbox/Untitled.md"),
                at(to)
            )]
        );
        assert!(provenance(&plan).skipped.is_empty(), "{plan:?}");
        assert_eq!(
            written(&vault, to),
            UNTITLED.replace("(../keep.md)", "(../../keep.md)"),
            "{label}"
        );
        assert_eq!(written(&vault, "h.md"), links, "{label}");
        assert!(!stands(&vault, "inbox/Untitled.md"));
        assert!(findings_beneath(&host, &vault).is_empty(), "{label}");
        drop(lease);
        drop(host);
        let second = vault.beside(&sandbox.work_dir().join("rebuilt"));
        {
            let host = second.host();
            drop(attach::attach_and_wait(&host, second.name()));
        }
        norn_testkit::equivalence::StoreProjection::read(&mut vault.store())
            .expect("projecting the served store")
            .assert_equivalent(
                &norn_testkit::equivalence::StoreProjection::read(&mut second.store())
                    .expect("projecting the rebuild"),
                label,
            );
    }
}

/// **A note that cannot be routed stays, says why, and holds back no other**:
/// a value that gives no name, a frontmatter that does not read, a name too
/// long for a file, an excluded place, an occupied one, and the later of two
/// notes sent to one.
#[test]
fn notes_a_route_by_fields_cannot_place_stay_with_their_reason() {
    let note =
        |project: &str, title: &str| format!("---\nproject: {project}\ntitle: {title}\n---\n");
    let long = note("Rail", &"x".repeat(300));
    let held = [
        ("inbox/a.md", note("Rail", "Same")),
        ("inbox/b.md", note("Rail", "Same")),
        ("inbox/c.md", note("Rail", "Taken")),
        ("inbox/d.md", note("Secret", "d")),
        ("inbox/e.md", note("\"[[Rail]]\"", "e")),
        ("inbox/f.md", note("a/b", "f")),
        ("inbox/g.md", "---\ntitle: g\n---\n".to_string()),
        (
            "inbox/h.md",
            "---\nproject: Rail\nproject: Sea\ntitle: h\n---\n".to_string(),
        ),
        ("inbox/i.md", long),
        ("p/Rail/taken.md", "mine\n".to_string()),
    ];
    let documents: Vec<(&str, &[u8])> = held
        .iter()
        .map(|(path, text)| (*path, text.as_bytes()))
        .collect();
    let (_sandbox, vault, host) = a_vault_under("by-fields-stay", &by_fields(BY_FILE), &documents);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = answered_alike(&host, &vault, Confidence::Declared);
    assert_eq!(
        kinds(&plan),
        [OperationKind::move_document(
            at("inbox/a.md"),
            at("p/Rail/same.md")
        )]
    );
    let reasons: Vec<(String, SkipReason)> = provenance(&plan)
        .skipped
        .iter()
        .filter(|skip| skip.kind == Some(FindingKind::Misplaced))
        .map(|skip| {
            let path = skip.path.as_ref().expect("a note").as_str();
            (path.trim_start_matches(FOLDER).to_string(), skip.reason)
        })
        .collect();
    let expected = [
        ("inbox/b.md", SkipReason::DestinationTaken),
        ("inbox/c.md", SkipReason::DestinationTaken),
        ("inbox/d.md", SkipReason::JudgeWouldRefuse),
        ("inbox/e.md", SkipReason::RouteFieldUnusable),
        ("inbox/f.md", SkipReason::RouteFieldUnusable),
        ("inbox/g.md", SkipReason::RouteFieldUnusable),
        ("inbox/i.md", SkipReason::JudgeWouldRefuse),
    ]
    .map(|(path, reason)| (path.to_string(), reason));
    assert_eq!(reasons, expected);
    // No rule judges a frontmatter that does not read, so none calls the note
    // misplaced.
    assert!(skips(&plan).contains(&(
        at("inbox/h.md"),
        FindingKind::FrontmatterUnreadable,
        SkipReason::Unreadable
    )));
    for (path, text) in &held[1..] {
        assert_eq!(&written(&vault, path), text, "{path}");
    }
}

/// **A field naming the file never gives a name a wikilink may not reach**: the
/// note stays, naming the field, and every link still names what it named.
#[test]
fn a_route_by_fields_never_names_a_file_a_wikilink_may_not_reach() {
    let held = [
        ("inbox/h.md", "---\ntitle: H\n---\n[[./n]]\n"),
        ("inbox/n.md", "---\ntitle: \"C# notes\"\n---\n"),
        ("k.md", "[[inbox/n]] ![[inbox/n]]\n"),
        ("p/n.md", "unrelated\n"),
    ];
    let (_sandbox, vault, host) = a_vault_under(
        "by-fields-unlinkable",
        &by_fields("{{frontmatter.title}}.md"),
        &held.map(|(path, text)| (path, text.as_bytes())),
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let plan = answered_alike(&host, &vault, Confidence::Declared);
    assert_eq!(
        kinds(&plan),
        [OperationKind::move_document(at("inbox/h.md"), at("p/H.md"))]
    );
    assert_eq!(
        skips(&plan),
        [(
            at("inbox/n.md"),
            FindingKind::Misplaced,
            SkipReason::RouteFieldUnusable
        )]
    );
    assert!(written(&vault, "p/H.md").contains("[[../inbox/n]]"));
    assert_eq!(written(&vault, "k.md"), held[2].1);
}

/// **What changes after the preview refuses the reviewed plan**: a field the
/// route read, or a file made at the destination; neither redirects the move
/// nor writes anything.
#[test]
fn a_reviewed_route_by_fields_refuses_a_changed_field_or_a_taken_place() {
    for (label, edited, text) in [
        (
            "by-fields-stale",
            "inbox/Untitled.md",
            UNTITLED.replace("Spring", "Autumn"),
        ),
        (
            "by-fields-occupied",
            "p/Rail/spring-launch.md",
            "mine\n".to_string(),
        ),
    ] {
        let (_sandbox, vault, host) = a_vault_under(
            label,
            &by_fields(BY_FILE),
            &[("inbox/Untitled.md", UNTITLED.as_bytes())],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        let preview = previewed(host.repair(repairing_beneath(&vault, ApplyMode::Preview)));
        assert_eq!(preview.operations.len(), 1);
        let changed = vault.path().join(FOLDER).join(edited);
        std::fs::create_dir_all(changed.parent().unwrap()).unwrap();
        std::fs::write(&changed, &text).unwrap();
        let before = tree_bytes(vault.path());
        let refusal = refused(host.apply(ApplyParams::new(
            ApplyMode::Apply,
            PlanDocument::resolved(preview),
        )));
        assert_eq!(refusal.code(), &ReasonCode::VaultPlanRefused, "{label}");
        let ErrorDetail::PlanRefused { forecast, .. } = refusal.detail() else {
            panic!("{label}: {:?}", refusal.detail());
        };
        let forecast = forecast.as_ref().expect("a full answer");
        assert!(
            forecast.drifted.contains(&at(edited)),
            "{label}: {forecast:?}"
        );
        assert_eq!(tree_bytes(vault.path()), before, "{label}");
    }
}

/// **A repair moving a root note that shares its name skips that one route
/// where the bare link it respells breaks a rule, and makes the rest**: the
/// link's new text passes a limit, is outside a closed set, or meets a
/// selector. Where it breaks nothing the note moves and the link follows.
#[test]
fn a_root_notes_route_waits_alone_where_the_bare_link_it_respells_breaks_a_rule() {
    let hubs = "  hubs:\n    match: {frontmatter: {type: hub}}\n    ";
    let task: &[u8] = b"---\ntype: task\n---\n";
    let hub: &[u8] = b"---\ntype: hub\nup: \"[[zz-twin]]\"\n---\n";
    for (label, rule, moves) in [
        (
            "root-link-past",
            format!("{hubs}max_length: {{up: 12}}\n"),
            false,
        ),
        (
            "root-link-within",
            format!("{hubs}max_length: {{up: 13}}\n"),
            true,
        ),
        (
            "root-link-closed",
            format!("{hubs}one_of: {{up: {{values: [todo]}}}}\n"),
            false,
        ),
        (
            "root-link-selected",
            "  linked:\n    match: {frontmatter: {up: '[[p/zz-twin]]'}}\n    required: {owner: }\n"
                .to_string(),
            false,
        ),
    ] {
        let schema = format!(
            "version: 1\nrules:\n  tasks:\n    match: {{frontmatter: {{type: task}}}}\n    allowed_paths: {{paths: ['p/**'], route: 'p/'}}\n{rule}"
        );
        // Each note but the namesake stands at the vault's root.
        let (_sandbox, vault, host) = a_vault_under(
            label,
            &schema,
            &[
                ("zz-twin.md", b"o\n"),
                ("../zz-twin.md", task),
                ("../zz-other.md", task),
                ("../zz-hub.md", hub),
            ],
        );
        let _lease = attach::attach_and_wait(&host, vault.name());
        let ApplyReport::Applied { plan, .. } = planned(
            host.repair(
                RepairParams::new(address(&vault), ApplyMode::Apply)
                    .with_kinds([FindingKind::Misplaced]),
            ),
        ) else {
            panic!("{label}: the repair applies");
        };
        let root = |name: &str| vault.path().join(name);
        assert!(root("p/zz-other.md").exists(), "{label}: the other route");
        assert_eq!(root("p/zz-twin.md").exists(), moves, "{label}");
        assert_eq!(root("zz-twin.md").exists(), !moves, "{label}");
        let up = if moves { "p/zz-twin" } else { "zz-twin" };
        assert_eq!(
            std::fs::read_to_string(root("zz-hub.md")).expect("read the hub"),
            format!("---\ntype: hub\nup: \"[[{up}]]\"\n---\n"),
            "{label}"
        );
        let expected = (!moves).then(|| {
            (
                DocumentPath::new("zz-twin.md").expect("a document path"),
                FindingKind::Misplaced,
                SkipReason::RespellsAJudgedLink,
            )
        });
        assert_eq!(skips(&plan), Vec::from_iter(expected), "{label}");
    }
}
