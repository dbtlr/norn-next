//! **A schema exclusion takes places out of the vault, and every route that
//! moves the vault's scope lands where a build from zero under that scope
//! lands.**
//!
//! The tree holds included and excluded documents and vault files, with
//! same-name link targets on both sides: `[[target]]` is ambiguous while
//! `archive/` is in the vault and resolves to `notes/target.md` once it is
//! not, and `[[only-archived]]` loses its only candidate. Each phase moves the
//! scope one way — an attach over a schema edited while no host served the
//! vault, an accepted reload adding or removing an exclusion, watcher events
//! inside and outside an excluded place — and holds the store equal, field by
//! field and finding by finding as sorted sets, to a fresh derivation from
//! zero at a machine directory of its own. A refused reload keeps the scope
//! the vault was served under.

use crate::attach;

use std::path::Path;

use norn_host::ReloadRefusal;
use norn_store::DocumentPath;
use norn_testkit::equivalence::StoreProjection;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::TrustState;

const INCLUDED: &[u8] = b"version: 1\n";
const EXCLUDING: &[u8] = b"version: 1\npaths:\n  exclude: [\"archive/**\", \"**/*.pdf\"]\n";
/// A schema this build refuses: an exclusion with an empty segment.
const REFUSED: &[u8] = b"version: 1\npaths:\n  exclude: [\"archive//old\"]\n";

fn sandbox(label: &str) -> Sandbox {
    Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox")
}

/// The tree every phase starts from, under `root/vault`, with `schema`.
fn arrange(root: &Path, schema: &[u8]) -> attach::Vault {
    let vault = root.join("vault");
    for (path, bytes) in [
        (
            "notes/hub.md",
            &b"# Hub\n[[target]] [[only-archived]] ![[photo.png]] [[scan.pdf]]\n"[..],
        ),
        ("notes/target.md", b"# Target\n"),
        ("assets/photo.png", b"png"),
        ("archive/target.md", b"# Archived target\n[[hub]]\n"),
        ("archive/only-archived.md", b"# Only archived\n"),
        ("archive/photo.png", b"png"),
        ("archive/deep/old.md", b"# Old\n[[target]] [[missing]]\n"),
        ("archive-2024/kept.md", b"# Kept\n[[only-archived]]\n"),
        ("assets/scan.pdf", b"pdf"),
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

/// The store equals a derivation from zero over the tree as it stands now,
/// at a machine directory of its own.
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

/// Whether the store holds a row at `path`: a document, or a vault file.
fn holds(vault: &attach::Vault, path: &str) -> bool {
    let mut store = vault.store();
    let request = store.begin_request();
    let at = DocumentPath::new(path).expect("a stored path");
    request
        .stored_document(&at)
        .expect("a document read")
        .is_some()
        || request
            .vault_file_keys_after(None, 100)
            .expect("the vault-file inventory")
            .iter()
            .any(|file| file.path == at)
}

/// The kinds of link-health finding standing at `linker`, sorted.
fn link_health(vault: &attach::Vault, linker: &str) -> Vec<String> {
    let mut kinds: Vec<String> = vault
        .store()
        .begin_request()
        .stored_findings(&DocumentPath::new(linker).expect("a document path"))
        .expect("reading findings")
        .into_iter()
        .filter(|finding| finding.kind.starts_with("link/"))
        .map(|finding| finding.kind)
        .collect();
    kinds.sort();
    kinds
}

/// Reload until the host runs it, and answer what it decided.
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

fn assert_excluded_scope(vault: &attach::Vault) {
    for path in [
        "archive/target.md",
        "archive/only-archived.md",
        "archive/deep/old.md",
        "archive/photo.png",
        "assets/scan.pdf",
    ] {
        assert!(!holds(vault, path), "`{path}` is excluded yet stored");
    }
    for path in ["notes/hub.md", "archive-2024/kept.md", "assets/photo.png"] {
        assert!(
            holds(vault, path),
            "`{path}` is in the vault yet not stored"
        );
    }
    // `[[target]]` resolves to the one included candidate; `[[only-archived]]`
    // and `[[scan.pdf]]` lose theirs.
    assert_eq!(
        link_health(vault, "notes/hub.md"),
        ["link/broken", "link/broken"]
    );
}

fn assert_included_scope(vault: &attach::Vault) {
    for path in [
        "archive/target.md",
        "archive/deep/old.md",
        "assets/scan.pdf",
    ] {
        assert!(
            holds(vault, path),
            "`{path}` is in the vault yet not stored"
        );
    }
    // Two `target` candidates and two `photo.png` candidates.
    assert_eq!(
        link_health(vault, "notes/hub.md"),
        ["link/ambiguous", "link/ambiguous"]
    );
}

/// Attach, accepted reloads both ways, watcher events on both sides of the
/// boundary and an attach over an offline edit each equal a build from zero;
/// a refused reload keeps the scope it was served under.
#[test]
fn every_scope_change_equals_a_build_from_zero() {
    let sandbox = sandbox("exclusion-scope");
    let vault = arrange(&sandbox.work_dir().join("attached"), INCLUDED);

    // Attach with nothing excluded, then reload into an exclusion.
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_included_scope(&vault);
        set_schema(&vault, EXCLUDING);
        reload(&host, &vault).expect("the excluding schema is accepted");
        assert_excluded_scope(&vault);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "reload-excluding");

    // Watcher events inside the excluded place change nothing; events
    // outside it are derived as ever, and a link into the place stays broken.
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        std::fs::write(vault.path().join("archive/fresh.md"), "# Fresh\n").unwrap();
        std::fs::write(vault.path().join("archive/target.md"), "# Edited\n").unwrap();
        std::fs::remove_file(vault.path().join("archive/deep/old.md")).unwrap();
        std::fs::write(vault.path().join("assets/new.pdf"), "pdf").unwrap();
        std::fs::write(
            vault.path().join("notes/linker.md"),
            "# Linker\n[[fresh]]\n",
        )
        .unwrap();
        wait_until(
            "the watcher to derive the included document",
            attach::state_budget(attach::READY_LIMIT),
            || {
                if host.state(vault.name()) == Ok(TrustState::Ready)
                    && holds(&vault, "notes/linker.md")
                {
                    Observed::Met(())
                } else {
                    Observed::pending("notes/linker.md is not stored yet")
                }
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert!(!holds(&vault, "archive/fresh.md"));
        assert!(!holds(&vault, "assets/new.pdf"));
        assert_eq!(link_health(&vault, "notes/linker.md"), ["link/broken"]);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "watcher-excluding");

    // A refused reload keeps the scope the vault is served under; an accepted
    // one that drops the exclusion brings the place back.
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let before = StoreProjection::read(&mut vault.store()).unwrap();
        set_schema(&vault, REFUSED);
        assert!(
            reload(&host, &vault).is_err(),
            "a schema with an empty exclusion segment is refused"
        );
        attach::wait_for_ready(&host, vault.name(), attach::READY_LIMIT);
        StoreProjection::read(&mut vault.store())
            .unwrap()
            .assert_equivalent(&before, "a refused reload");
        assert!(!holds(&vault, "archive/fresh.md"));

        set_schema(&vault, INCLUDED);
        reload(&host, &vault).expect("the including schema is accepted");
        assert!(holds(&vault, "archive/fresh.md"));
        assert!(holds(&vault, "assets/new.pdf"));
        assert_eq!(link_health(&vault, "notes/linker.md"), Vec::<String>::new());
    }
    assert_equals_a_rebuild(&vault, &sandbox, "reload-including");

    // A schema edited while no host serves the vault moves the scope at the
    // next attach.
    set_schema(&vault, EXCLUDING);
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert!(!holds(&vault, "archive/fresh.md"));
        assert!(!holds(&vault, "assets/new.pdf"));
    }
    assert_equals_a_rebuild(&vault, &sandbox, "attach-excluding");
}

/// An exclusion matches another ASCII case exactly where the vault root folds
/// case, as the filesystem names the place, and the store agrees with a build
/// from zero either way.
#[test]
fn an_exclusion_follows_the_roots_case_behavior() {
    let sandbox = sandbox("exclusion-case");
    let vault = arrange(&sandbox.work_dir().join("attached"), EXCLUDING);
    std::fs::create_dir_all(vault.path().join("Archive-Case")).unwrap();
    std::fs::write(vault.path().join("Archive-Case/note.md"), "# Note\n").unwrap();
    std::fs::write(vault.path().join("notes/Scan.PDF"), "pdf").unwrap();
    set_schema(
        &vault,
        b"version: 1\npaths:\n  exclude: [\"archive-case/**\", \"**/*.pdf\"]\n",
    );
    let folds = norn_fs::PathNormalizer::detect(vault.path())
        .unwrap()
        .case_sensitivity()
        == norn_fs::CaseSensitivity::Insensitive;
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        assert_eq!(holds(&vault, "Archive-Case/note.md"), !folds);
        assert_eq!(holds(&vault, "notes/Scan.PDF"), !folds);
        assert!(!holds(&vault, "assets/scan.pdf"));
    }
    assert_equals_a_rebuild(&vault, &sandbox, "case");
}
