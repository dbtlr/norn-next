//! **A validation exemption keeps a template in the vault and out of
//! judgment, and every route that moves the exemption lands where a build
//! from zero under it lands.**
//!
//! The tree holds a template with a placeholder link, a placeholder date, an
//! undeclared tag and no required fields; an ordinary note with the same
//! bytes; a linker naming the template and a template that is not there; and
//! a template whose frontmatter never closes. Only the exempt template is
//! spared its schema and link findings; its unclosed sibling still reports
//! the block nothing read, and a link to the template from a judged note is
//! judged as ever. Each phase moves the exemption — an attach, accepted
//! reloads adding and removing it, a watcher edit inside the exempt place,
//! an exclusion over the same place — and holds the store equal, field by
//! field and finding by finding as sorted sets, to a fresh derivation from
//! zero at a machine directory of its own.

use crate::attach;

use std::collections::BTreeSet;
use std::path::Path;

use norn_host::ReloadRefusal;
use norn_store::DocumentPath;
use norn_testkit::equivalence::StoreProjection;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::TrustState;

const RULES: &str = "version: 1
fields:
  date: { type: date }
tags:
  declared: [meeting]
  undeclared: report
rules:
  meeting:
    match: { frontmatter: { type: [meeting] } }
    required: { status: , date: }
";

/// The template and its bytes, shared by the ordinary note.
const TEMPLATE: &str =
    "---\ntype: meeting\ndate: \"{{date}}\"\n---\n# {{title}}\n\n[[{{project}}]] #draft\n";

fn schema(paths: &str) -> Vec<u8> {
    format!("{RULES}{paths}").into_bytes()
}

fn exempting() -> Vec<u8> {
    schema("paths:\n  validation_exempt: [\"templates/**\"]\n")
}

fn judging() -> Vec<u8> {
    schema("")
}

fn excluding_too() -> Vec<u8> {
    schema("paths:\n  exclude: [\"templates/**\"]\n  validation_exempt: [\"templates/**\"]\n")
}

fn sandbox(label: &str) -> Sandbox {
    Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox")
}

fn arrange(root: &Path, schema: &[u8]) -> attach::Vault {
    let vault = root.join("vault");
    for (path, bytes) in [
        ("templates/meeting.md", TEMPLATE),
        ("notes/meeting.md", TEMPLATE),
        (
            "notes/hub.md",
            "# Hub\n\n[[templates/meeting]] [[templates/gone]]\n",
        ),
        (
            "templates/broken.md",
            "---\ntype: meeting\n# never closed\n",
        ),
    ] {
        let at = vault.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    std::fs::create_dir_all(vault.join(".norn")).unwrap();
    std::fs::write(vault.join(".norn/schema.yaml"), schema).unwrap();
    attach::Vault::adopt(root)
}

fn set_schema(vault: &attach::Vault, schema: &[u8]) {
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).unwrap();
}

fn assert_equals_a_rebuild(vault: &attach::Vault, sandbox: &Sandbox, machine: &str) {
    let second = vault.beside(&sandbox.work_dir().join(machine));
    {
        let host = second.host();
        drop(attach::attach_and_wait(&host, second.name()));
    }
    StoreProjection::read(&mut vault.store())
        .expect("projecting the served store")
        .assert_equivalent(
            &StoreProjection::read(&mut second.store()).expect("projecting the rebuild"),
            machine,
        );
}

/// The kinds of finding standing at `path`, each with its target, sorted.
fn findings(vault: &attach::Vault, path: &str) -> BTreeSet<(String, Option<String>)> {
    vault
        .store()
        .begin_request()
        .stored_findings(&DocumentPath::new(path).expect("a document path"))
        .expect("reading findings")
        .into_iter()
        .map(|finding| (finding.kind, finding.target))
        .collect()
}

fn kinds(vault: &attach::Vault, path: &str) -> BTreeSet<String> {
    findings(vault, path)
        .into_iter()
        .map(|(kind, _)| kind)
        .collect()
}

fn holds(vault: &attach::Vault, path: &str) -> bool {
    vault
        .store()
        .begin_request()
        .stored_document(&DocumentPath::new(path).expect("a stored path"))
        .expect("a document read")
        .is_some()
}

fn reload(host: &attach::ServingHost, vault: &attach::Vault) -> Result<(), ReloadRefusal> {
    let mut answer = None;
    wait_until(
        "the explicit reload to run",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Err(ReloadRefusal::Unavailable(standing)) => {
                Observed::pending(format!("the entry stands at {standing:?}"))
            }
            other => {
                answer = Some(other.map(drop));
                Observed::Met(())
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    answer.expect("the reload ran")
}

/// Every kind the ordinary note's bytes conclude: its two missing fields,
/// its placeholder date, its undeclared tag and its placeholder link.
fn judged_kinds() -> BTreeSet<String> {
    [
        "field/required-missing",
        "field/type-mismatch",
        "document/undeclared-tag",
        "link/broken",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn assert_exempt(vault: &attach::Vault) {
    assert!(
        holds(vault, "templates/meeting.md"),
        "the template is indexed"
    );
    assert_eq!(
        findings(vault, "templates/meeting.md"),
        BTreeSet::new(),
        "an exempt template originates no finding"
    );
    assert_eq!(kinds(vault, "notes/meeting.md"), judged_kinds());
    // The template's unread block is a fact about its bytes, and stands.
    assert_eq!(
        kinds(vault, "templates/broken.md"),
        BTreeSet::from(["document/frontmatter-unclosed".to_string()])
    );
    // A link to the template resolves; a link to a template that is not
    // there is judged broken as ever.
    assert_eq!(
        findings(vault, "notes/hub.md"),
        BTreeSet::from([(
            "link/broken".to_string(),
            Some("templates/gone".to_string())
        )])
    );
}

fn assert_judged(vault: &attach::Vault) {
    assert_eq!(kinds(vault, "templates/meeting.md"), judged_kinds());
    assert_eq!(kinds(vault, "notes/meeting.md"), judged_kinds());
    assert_eq!(
        kinds(vault, "templates/broken.md"),
        BTreeSet::from(["document/frontmatter-unclosed".to_string()])
    );
}

/// Attach under an exemption, accepted reloads both ways, a watcher edit
/// inside the exempt place and an exclusion over it each equal a build from
/// zero; with no exemption the template is judged as any note is.
#[test]
fn every_exemption_change_equals_a_build_from_zero() {
    let sandbox = sandbox("exemption-scope");
    let vault = arrange(&sandbox.work_dir().join("attached"), &exempting());

    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_exempt(&vault);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "attach-exempting");

    // A reload that removes the exemption judges the template; one that adds
    // it back spares it again. Neither walks the vault, and each equals a
    // build from zero.
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        set_schema(&vault, &judging());
        reload(&host, &vault).expect("the judging schema is accepted");
        assert_judged(&vault);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "reload-judging");
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        set_schema(&vault, &exempting());
        reload(&host, &vault).expect("the exempting schema is accepted");
        assert_exempt(&vault);

        // A watcher edit inside the exempt place keeps it exempt.
        std::fs::write(
            vault.path().join("templates/meeting.md"),
            format!("{TEMPLATE}[[{{{{other}}}}]]\n"),
        )
        .unwrap();
        std::fs::write(vault.path().join("templates/fresh.md"), TEMPLATE).unwrap();
        wait_until(
            "the watcher to derive the fresh template",
            attach::state_budget(attach::READY_LIMIT),
            || {
                if host.state(vault.name()) == Ok(TrustState::Ready)
                    && holds(&vault, "templates/fresh.md")
                {
                    Observed::Met(())
                } else {
                    Observed::pending("templates/fresh.md is not stored yet")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(findings(&vault, "templates/fresh.md"), BTreeSet::new());
        assert_eq!(findings(&vault, "templates/meeting.md"), BTreeSet::new());

        // A template moved out byte for byte is judged where it lands.
        std::fs::rename(
            vault.path().join("templates/fresh.md"),
            vault.path().join("notes/fresh.md"),
        )
        .unwrap();
        wait_until(
            "the watcher to derive the moved template",
            attach::state_budget(attach::READY_LIMIT),
            || {
                if host.state(vault.name()) == Ok(TrustState::Ready)
                    && holds(&vault, "notes/fresh.md")
                    && !holds(&vault, "templates/fresh.md")
                {
                    Observed::Met(())
                } else {
                    Observed::pending("notes/fresh.md is not stored yet")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(kinds(&vault, "notes/fresh.md"), judged_kinds());
    }
    assert_equals_a_rebuild(&vault, &sandbox, "watcher-exempting");

    // An exclusion over the exempt place wins: the place is out of the vault.
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        set_schema(&vault, &excluding_too());
        reload(&host, &vault).expect("the excluding schema is accepted");
        assert!(!holds(&vault, "templates/meeting.md"));
        assert!(!holds(&vault, "templates/broken.md"));
        assert_eq!(
            kinds(&vault, "notes/hub.md"),
            BTreeSet::from(["link/broken".to_string()])
        );
        assert_eq!(findings(&vault, "notes/hub.md").len(), 2);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "reload-excluding");

    // A schema edited while no host serves the vault moves the exemption at
    // the next attach.
    set_schema(&vault, &judging());
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_judged(&vault);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "attach-judging");
    set_schema(&vault, &exempting());
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_eq!(findings(&vault, "templates/meeting.md"), BTreeSet::new());
        assert_eq!(kinds(&vault, "notes/fresh.md"), judged_kinds());
    }
    assert_equals_a_rebuild(&vault, &sandbox, "attach-exempting-again");
}

/// An exemption matches another ASCII case exactly where the vault root
/// folds case, as an exclusion does, and the store agrees with a build from
/// zero either way.
#[test]
fn an_exemption_follows_the_roots_case_behavior() {
    let sandbox = sandbox("exemption-case");
    let vault = arrange(
        &sandbox.work_dir().join("attached"),
        &schema("paths:\n  validation_exempt: [\"Templates/**\"]\n"),
    );
    let folds = norn_fs::PathNormalizer::detect(vault.path())
        .unwrap()
        .case_sensitivity()
        == norn_fs::CaseSensitivity::Insensitive;
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_eq!(
            findings(&vault, "templates/meeting.md").is_empty(),
            folds,
            "folds: {folds}"
        );
    }
    assert_equals_a_rebuild(&vault, &sandbox, "case");
}
