//! **The folder inventory follows the documents a vault holds, and every route
//! that moves a document lands where a build from zero lands.**
//!
//! The tree holds a note at the root, notes in a folder and, below it, in a
//! folder two levels down; an exempt folder holding a template; an excluded
//! folder; a folder holding only a picture; and an empty folder. Only the
//! folders that directly hold an included note are listed. Each phase then
//! moves the inventory — an attach, a watcher move of a folder's last note, a
//! delete, a new note in a folder that held none, accepted reloads that
//! exclude and restore a place — and holds `describe --facets folder` equal to
//! the same read of a fresh derivation from zero at a machine directory of its
//! own, and to the folders the documents on disk stand in.

use crate::attach;

use std::path::Path;

use norn_testkit::equivalence::StoreProjection;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{DescribeParams, Facet, FacetKind, TrustState, VaultAddress};

const RULES: &str = "version: 1\n";

fn schema(paths: &str) -> Vec<u8> {
    format!("{RULES}{paths}").into_bytes()
}

fn base() -> Vec<u8> {
    schema("paths:\n  exclude: [\"private/**\"]\n  validation_exempt: [\"templates/**\"]\n")
}

fn excluding_projects() -> Vec<u8> {
    schema(
        "paths:\n  exclude: [\"private/**\", \"projects/**\"]\n  validation_exempt: [\"templates/**\"]\n",
    )
}

fn sandbox(label: &str) -> Sandbox {
    Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox")
}

fn arrange(root: &Path) -> attach::Vault {
    let vault = root.join("vault");
    for (path, bytes) in [
        ("home.md", "# Home\n"),
        ("projects/alpha.md", "# Alpha\n"),
        ("projects/beta.md", "# Beta\n"),
        ("projects/deep/inner/note.md", "# Inner\n"),
        ("templates/meeting.md", "# Meeting\n"),
        ("private/secret.md", "# Secret\n"),
        ("media/pic.png", "not a note"),
    ] {
        let at = vault.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
    std::fs::create_dir_all(vault.join("hollow")).unwrap();
    std::fs::create_dir_all(vault.join(".norn")).unwrap();
    std::fs::write(vault.join(".norn/schema.yaml"), base()).unwrap();
    attach::Vault::adopt(root)
}

/// Every folder the host lists, read three at a time to the last page.
fn folders(host: &attach::ServingHost, vault: &attach::Vault) -> Vec<String> {
    let mut listed = Vec::new();
    let mut params = DescribeParams::new(VaultAddress::name(vault.name().clone()))
        .with_facets([FacetKind::Folder])
        .with_limit(3);
    loop {
        let answered = host.describe(&params).expect("describe answers");
        for facet in &answered.answer.report.rows {
            let Facet::Folder { path, .. } = facet else {
                panic!("a folder page held {facet:?}");
            };
            listed.push(path.clone());
        }
        match answered.answer.report.next.clone() {
            Some(next) => params = params.with_after(next),
            None => return listed,
        }
    }
}

/// The folders the Markdown files under `root` stand in, minus the places
/// `skipping` names, in byte order: what a walk of the disk says.
fn folders_on_disk(root: &Path, skipping: &[&str]) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, into: &mut std::collections::BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name == ".norn") {
                    continue;
                }
                walk(&path, root, into);
            } else if path.extension().is_some_and(|ext| ext == "md") {
                let parent = path.parent().unwrap().strip_prefix(root).unwrap();
                let folder = parent.to_str().unwrap();
                into.insert(if folder.is_empty() {
                    ".".into()
                } else {
                    folder.into()
                });
            }
        }
    }
    let mut found = std::collections::BTreeSet::new();
    walk(root, root, &mut found);
    found
        .into_iter()
        .filter(|folder| {
            !skipping
                .iter()
                .any(|skip| folder == skip || folder.starts_with(&format!("{skip}/")))
        })
        .collect()
}

/// A build from zero at a machine directory of its own lists the same
/// folders, and its store is the served store field by field.
fn assert_equals_a_rebuild(
    vault: &attach::Vault,
    sandbox: &Sandbox,
    machine: &str,
    expected: &[&str],
) {
    let second = vault.beside(&sandbox.work_dir().join(machine));
    {
        let host = second.host();
        drop(attach::attach_and_wait(&host, second.name()));
        assert_eq!(folders(&host, &second), expected, "{machine}: a rebuild");
    }
    StoreProjection::read(&mut vault.store())
        .expect("projecting the served store")
        .assert_equivalent(
            &StoreProjection::read(&mut second.store()).expect("projecting the rebuild"),
            machine,
        );
}

fn wait_for_folders(host: &attach::ServingHost, vault: &attach::Vault, expected: &[&str]) {
    wait_until(
        "the watcher to move the folder inventory",
        attach::state_budget(attach::READY_LIMIT),
        || {
            let listed = folders(host, vault);
            if host.state(vault.name()) == Ok(TrustState::Ready) && listed == expected {
                Observed::Met(())
            } else {
                Observed::pending(format!("the folders stand at {listed:?}"))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

#[test]
fn the_folder_inventory_follows_every_route_that_moves_a_document() {
    let sandbox = sandbox("folders-inventory");
    let vault = arrange(&sandbox.work_dir().join("attached"));
    let at = |path: &str| vault.path().join(path);

    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let attached = [".", "projects", "projects/deep/inner", "templates"];
        assert_eq!(folders(&host, &vault), attached);
        assert_eq!(folders_on_disk(vault.path(), &["private"]), attached);

        // A watcher move of the exempt folder's last note, a delete of one of
        // two notes in a folder and a new note in a folder that held none.
        std::fs::create_dir_all(at("archive")).unwrap();
        std::fs::rename(at("templates/meeting.md"), at("archive/meeting.md")).unwrap();
        std::fs::remove_file(at("projects/alpha.md")).unwrap();
        std::fs::write(at("media/new.md"), "# New\n").unwrap();
        wait_for_folders(
            &host,
            &vault,
            &[".", "archive", "media", "projects", "projects/deep/inner"],
        );

        // The last notes leaving `projects` drop it, and the folder below it
        // stays.
        std::fs::remove_file(at("projects/beta.md")).unwrap();
        wait_for_folders(
            &host,
            &vault,
            &[".", "archive", "media", "projects/deep/inner"],
        );
        std::fs::remove_file(at("home.md")).unwrap();
        wait_for_folders(&host, &vault, &["archive", "media", "projects/deep/inner"]);
        std::fs::write(at("home.md"), "# Home\n").unwrap();
        wait_for_folders(
            &host,
            &vault,
            &[".", "archive", "media", "projects/deep/inner"],
        );
        assert_eq!(
            folders_on_disk(vault.path(), &["private"]),
            [".", "archive", "media", "projects/deep/inner"]
        );
    }
    assert_equals_a_rebuild(
        &vault,
        &sandbox,
        "watcher",
        &[".", "archive", "media", "projects/deep/inner"],
    );

    // An accepted reload that excludes a place drops its folders, and one that
    // restores it brings them back, each as a build from zero lists them.
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        std::fs::write(at(".norn/schema.yaml"), excluding_projects()).unwrap();
        reload(&host, &vault);
        assert_eq!(folders(&host, &vault), [".", "archive", "media"]);
    }
    assert_equals_a_rebuild(&vault, &sandbox, "excluded", &[".", "archive", "media"]);
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        std::fs::write(at(".norn/schema.yaml"), base()).unwrap();
        reload(&host, &vault);
        assert_eq!(
            folders(&host, &vault),
            [".", "archive", "media", "projects/deep/inner"]
        );
    }
    assert_equals_a_rebuild(
        &vault,
        &sandbox,
        "restored",
        &[".", "archive", "media", "projects/deep/inner"],
    );
}

fn reload(host: &attach::ServingHost, vault: &attach::Vault) {
    wait_until(
        "the explicit reload to run",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Err(norn_host::ReloadRefusal::Unavailable(standing)) => {
                Observed::pending(format!("the entry stands at {standing:?}"))
            }
            other => {
                other.expect("the schema is accepted");
                Observed::Met(())
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}
