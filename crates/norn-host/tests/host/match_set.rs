//! What requiring a match set costs a preview, counted over two vault sizes.

use std::path::Path;

use norn_testkit::process::Sandbox;
use norn_wire::{
    ApplyMode, AuthorCondition, AuthorMatch, AuthoredValue, DocumentPath, FieldChange, FieldEquals,
    SetParams, VaultAddress, WriteTarget,
};

use crate::attach;

/// How many documents of every vault here share the value many match on.
const MANY: usize = 40;

fn path(at: &str) -> DocumentPath {
    DocumentPath::new(at).expect("a document path")
}

fn by(key: &str, value: &str) -> AuthorMatch {
    AuthorMatch::fields(vec![FieldEquals::new(key, value)])
}

/// A vault of `size` documents each with an id of its own, [`MANY`] of them
/// holding `team: red`, and the paths of those.
fn a_vault_of(label: &str, size: usize) -> (Sandbox, attach::Vault, Vec<DocumentPath>) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    let mut red = Vec::new();
    for at in 0..size {
        let name = format!("n{:02}/T-{at}.md", at % 50);
        let file = root.join("vault").join(&name);
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("make it");
        let team = if at < MANY { "red" } else { "blue" };
        let text = format!("---\nid: T-{at}\nteam: {team}\n---\n# Task {at}\n\nBody text.\n");
        std::fs::write(file, text).expect("write a document");
        if at < MANY {
            red.push(path(&name));
        }
    }
    (sandbox, attach::Vault::adopt(&root).unmeasured(), red)
}

/// The set of one field of `T-0`, requiring `matching` to select `expected`.
fn setting(
    vault: &attach::Vault,
    mode: ApplyMode,
    guard: Option<(AuthorMatch, Vec<DocumentPath>)>,
) -> SetParams {
    SetParams::new(
        VaultAddress::name(vault.name().clone()),
        mode,
        WriteTarget::path(path("n00/T-0.md")),
        vec![FieldChange::set("status", AuthoredValue::string("done"))],
    )
    .with_conditions(
        guard
            .map(|(matching, expected)| AuthorCondition::match_set(matching, expected))
            .into_iter()
            .collect(),
    )
}

/// **A match set costs the documents it matches, never the vault**: a
/// preview's statements, the steps they take and the files it opens are the
/// same over a vault ten times the size, for one match and for many, by field
/// and by stem, and none of its statements walks a table.
#[test]
fn a_match_set_costs_its_matches_not_the_vault() {
    let measured = |label: &str, size: usize| {
        let (_sandbox, vault, red) = a_vault_of(label, size);
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let one = vec![path("n00/T-0.md")];
        [
            None,
            Some((by("id", "T-0"), one.clone())),
            Some((AuthorMatch::stem("T-0"), one)),
            Some((by("team", "red"), red)),
        ]
        .map(|guard| {
            let before = host.read_evidence().planning_holds;
            let window = norn_fs::reads::ReadWindow::open();
            host.set(setting(&vault, ApplyMode::Preview, guard))
                .expect("a preview is answered")
                .wait()
                .expect("the set previews");
            let opened = window.finish().document_opens;
            let spent = host.read_evidence().planning_holds.since(before);
            assert_eq!(spent.full_scan_steps, 0, "{label}");
            (spent.statements_executed, spent.vm_steps, opened)
        })
    };
    let small = measured("match-set-cost-small", 120);
    let large = measured("match-set-cost-large", 1200);
    let [plain, by_id, by_stem, many] = large;
    for (small, large) in small.iter().zip(&large) {
        assert_eq!(
            (small.0, small.2),
            (large.0, large.2),
            "{small:?} {large:?}"
        );
        // The b-tree of a larger vault can be a level deeper; its rows are
        // not read.
        assert!(large.1 <= small.1 + 64, "{small:?} {large:?}");
    }
    assert_eq!(by_id.2, plain.2 + 1, "the one match is read to confirm it");
    assert_eq!(by_stem.2, plain.2 + 1);
    assert_eq!(many.2, plain.2 + MANY as u64);
}

/// **Guards that contradict each other cost one reading of what they match**:
/// each expects another one of the many documents matching, and refusing the
/// plan runs as many statements for forty of them as for five.
#[test]
fn guards_that_contradict_each_other_read_their_match_once() {
    let (_sandbox, vault, red) = a_vault_of("match-set-contradicting", 120);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let [few, many] = [5, MANY].map(|guards| {
        let conditions = red[..guards]
            .iter()
            .map(|one| AuthorCondition::match_set(by("team", "red"), vec![one.clone()]))
            .collect();
        let before = host.read_evidence().planning_holds;
        host.set(setting(&vault, ApplyMode::Preview, None).with_conditions(conditions))
            .expect("a preview is answered")
            .wait()
            .expect_err("no guard names every document matching");
        let spent = host.read_evidence().planning_holds.since(before);
        (spent.statements_executed, spent.vm_steps)
    });
    assert_eq!(few.0, many.0, "{few:?} {many:?}");
    assert!(many.1 <= few.1 + 64, "{few:?} {many:?}");
}

/// **What a match on fields pays for broken notes follows the broken notes,
/// never the vault**: with as many of them, exempt so that the plan goes on to
/// be judged whole, a preview over a vault ten times the size runs the same
/// statements, takes the same steps and opens the same files, and more of them
/// cost steps alone.
#[test]
fn a_match_on_fields_costs_the_broken_notes_not_the_vault() {
    let measured = |label: &str, size: usize, broken: usize| {
        let (_sandbox, vault, _) = a_vault_of(label, size);
        let root = vault.path();
        for (at, text) in [(
            ".norn/schema.yaml".to_string(),
            "version: 1\npaths:\n  validation_exempt: [\"broken/**\"]\n",
        )]
        .into_iter()
        .chain((0..broken).map(|at| (format!("broken/{at}.md"), "---\nid: [\n---\n")))
        {
            let file = root.join(at);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("make it");
            std::fs::write(file, text).expect("write a file");
        }
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let guard = Some((by("id", "T-0"), vec![path("n00/T-0.md")]));
        let before = host.read_evidence().planning_holds;
        let window = norn_fs::reads::ReadWindow::open();
        host.set(setting(&vault, ApplyMode::Preview, guard))
            .expect("a preview is answered")
            .wait()
            .expect("the set previews");
        let opened = window.finish().document_opens;
        let spent = host.read_evidence().planning_holds.since(before);
        assert_eq!(spent.full_scan_steps, 0, "{label}");
        (spent.statements_executed, spent.vm_steps, opened)
    };
    let few = measured("match-set-broken-few", 120, 5);
    let large = measured("match-set-broken-large", 1200, 5);
    let many = measured("match-set-broken-many", 120, 105);
    assert_eq!((few.0, few.2), (large.0, large.2), "{few:?} {large:?}");
    assert_eq!((few.0, few.2), (many.0, many.2), "{few:?} {many:?}");
    // A level more of a larger b-tree, as above; and the rows of the notes.
    assert!(large.1 <= few.1 + 64, "{few:?} {large:?}");
    let each = (many.1 - few.1) / 100;
    assert!((1..=200).contains(&each), "{few:?} {many:?}");
}
