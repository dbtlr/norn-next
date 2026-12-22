//! `norn vault rebuild` through a real `norn serve` and the installed CLI: a
//! healthy vault rebuilt with `vault reload` unchanged beside it, a preview
//! that changes nothing, and the first use after a version change recovered
//! through the approval a preview printed, answering as a build from zero.
use super::cli::cli;
use super::transition_cli::{OLD, activated_by, ledger};
use super::*;
use norn_testkit::process::{Outcome, Run, RunStatus};
use norn_wire::VaultName;

const ENABLED: &str = "[engine.semantic]\nenabled = true\n";

/// Every file under `root` with its bytes.
fn file_bytes(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                files.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
    }
    files
}

fn json_out(out: &Outcome) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stdout_text()))
}

fn refusal_of(out: &Outcome) -> Value {
    serde_json::from_slice(&out.stderr)
        .unwrap_or_else(|_| panic!("not JSON: {}", out.stderr_text()))
}

/// Run the CLI until it exits other than with `host/entry-held` (24), which
/// a rebuild meets while the host's own work on the vault winds down, and
/// hold that exit to `exit`. A JSON refusal carries the code. A human one
/// carries no code, so it is known by the words the three refusals of a held
/// registration share. A withdrawn entry's refusal has the same code and other
/// words, and no call here meets one.
pub(super) fn cli_past_held(fixture: &Fixture, port: u16, args: &[&str], exit: i32) -> Outcome {
    let mut last = None;
    support::eventually("the vault to be free of held work", || {
        let output = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["--port", &port.to_string()])
            .args(args)
            .wait()
            .unwrap();
        let said = output.stderr_text();
        let held = output.status == RunStatus::Exited(24)
            && (said.contains("host/entry-held") || said.contains("its registration stands"));
        last = Some(output);
        !held
    });
    let output = last.unwrap();
    assert_eq!(
        output.status,
        RunStatus::Exited(exit),
        "{args:?}: {} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    output
}

/// Every document path `find` answers for `notes`, sorted.
fn paths(fixture: &Fixture, port: u16) -> Vec<String> {
    let out = cli(
        fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        0,
    );
    let answer = json_out(&out);
    let mut paths: Vec<String> = answer["report"]["page"]["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("no rows: {answer}"))
        .iter()
        .map(|row| row["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    paths
}

/// Wait until `notes` stands Ready, as `vault status` reports it.
fn until_ready(fixture: &Fixture, port: u16) {
    support::eventually("notes to stand ready", || {
        let out = cli(
            fixture,
            port,
            &["vault", "status", "--vault", "notes", "--format", "json"],
            0,
        );
        json_out(&out)["status"]["published"]["state"]["state"] == "ready"
    });
}

/// **A healthy vault rebuilds, and `vault reload` is unchanged beside it.**
/// The preview reports the index rebuilt and nothing about embeddings, and
/// changes nothing; the rebuild starts and says how to follow it; the vault
/// serves the same documents after it, no authored byte moved; and a reload
/// still activates the control files.
#[test]
fn a_healthy_vault_rebuilds_and_reload_is_unchanged() {
    let (fixture, served, port, bearer) = host("rebuild-healthy", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let before = paths(&fixture, port);
    let authored = file_bytes(&root);
    let store = fixture
        .dirs()
        .derived_dir(&VaultName::new("notes").unwrap())
        .join("store.sqlite3");
    let inode = |path: &Path| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).unwrap().ino()
    };
    let built = inode(&store);
    // A second name keeps the store's inode allocated, so a rebuilt store
    // cannot be given the same number.
    std::fs::hard_link(&store, fixture.sandbox.work_dir().join("store-before")).unwrap();

    let preview = json_out(&cli(
        &fixture,
        port,
        &[
            "vault",
            "rebuild",
            "--vault",
            "notes",
            "--dry-run",
            "--format",
            "json",
        ],
        0,
    ));
    assert_eq!(preview["started"], false, "{preview}");
    assert_eq!(preview["reason"], "requested");
    assert_eq!(preview["vectors"], "none");
    assert_eq!(preview["observe"], "vault_status");
    assert_eq!(preview["work"][0]["work"], "rebuild_index");
    assert_eq!(inode(&store), built, "a preview discards nothing");

    let human = cli_past_held(&fixture, port, &["vault", "rebuild", "--vault", "notes"], 0);
    let said = human.stdout_text();
    assert!(said.contains("Rebuilding \"notes\""), "{said}");
    assert!(
        said.contains(&format!("norn --port {port} vault status --vault notes")),
        "the follow-up keeps the endpoint: {said}"
    );
    until_ready(&fixture, port);
    assert_ne!(inode(&store), built, "the index was built again");
    assert_eq!(paths(&fixture, port), before);
    assert_eq!(file_bytes(&root), authored, "no authored byte moved");

    let reloaded = cli_past_held(&fixture, port, &["vault", "reload", "--vault", "notes"], 0);
    assert!(
        reloaded.stdout_text().contains("Reloaded \"notes\""),
        "{}",
        reloaded.stdout_text()
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// A sidecar written for a model this build does not embed with, in the
/// derived directory of `notes`.
fn foreign_sidecar(fixture: &Fixture) {
    use norn_embed::{Model, StubEmbedder};
    let sidecar = fixture
        .dirs()
        .derived_dir(&VaultName::new("notes").unwrap())
        .join("semantic.sqlite3");
    norn_semantic::Engine::discard_at(&sidecar).unwrap();
    let embedder = StubEmbedder::with_model(
        Model::new("other", "9"),
        std::num::NonZeroUsize::new(8).unwrap(),
    )
    .unwrap();
    drop(norn_semantic::Engine::open(&sidecar, std::sync::Arc::new(embedder)).unwrap());
}

/// A host that served `notes` with the semantic engine on, then stopped,
/// with the ledger naming an older build and the sidecar another model's: the
/// first use after a version change that would discard the embeddings.
pub(super) fn withheld_installation(label: &str) -> (Fixture, PathBuf) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/config.toml"), ENABLED).unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    cli(
        &fixture,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        0,
    );
    assert_eq!(served.terminate().0.code(), Some(0));
    activated_by(&fixture, OLD);
    foreign_sidecar(&fixture);
    (fixture, root)
}

/// **The first use after a version change recovers through the rebuild
/// command, and answers as a build from zero does.** The withheld read names
/// the command; a rebuild without the approval is refused and changes
/// nothing; the preview prints the approval; the approved rebuild leaves the
/// park, the vault serves, no authored byte moved, and a build from zero
/// answers the same documents.
#[test]
fn a_withheld_vault_recovers_through_the_approval_its_preview_printed() {
    let (fixture, root) = withheld_installation("rebuild-recovers");
    let port = free_port();
    let (served, _bearer) = fixture.serve_on(port);
    let authored = file_bytes(&root);

    let withheld = cli(&fixture, port, &["find", "--vault", "notes"], 22);
    assert!(
        withheld
            .stderr_text()
            .contains("norn vault rebuild --vault notes"),
        "{}",
        withheld.stderr_text()
    );
    let ledger_before = std::fs::read(ledger(&fixture)).unwrap();
    let declined = refusal_of(&cli(
        &fixture,
        port,
        &["vault", "rebuild", "--vault", "notes", "--format", "json"],
        22,
    ));
    assert_eq!(
        declined["error"]["code"], "vault/rebuild-refused",
        "{declined}"
    );
    assert_eq!(
        declined["error"]["detail"]["refused"]["kind"],
        "regeneration_unapproved"
    );
    let human = cli(
        &fixture,
        port,
        &["vault", "rebuild", "--vault", "notes"],
        22,
    );
    assert!(
        human
            .stderr_text()
            .contains("--approve-regeneration regenerate-"),
        "{}",
        human.stderr_text()
    );
    assert_eq!(std::fs::read(ledger(&fixture)).unwrap(), ledger_before);

    let preview = json_out(&cli(
        &fixture,
        port,
        &[
            "vault",
            "rebuild",
            "--vault",
            "notes",
            "--dry-run",
            "--format",
            "json",
        ],
        0,
    ));
    assert_eq!(preview["reason"], "version_transition", "{preview}");
    assert_eq!(preview["vectors"], "regenerated");
    let approval = preview["regeneration"]["approval"]
        .as_str()
        .unwrap()
        .to_owned();
    let said = cli(
        &fixture,
        port,
        &["vault", "rebuild", "--vault", "notes", "--dry-run"],
        0,
    )
    .stdout_text();
    assert!(
        said.contains(&format!(
            "norn --port {port} vault rebuild --vault notes --approve-regeneration {approval}"
        )),
        "the human preview prints it on this endpoint: {said}"
    );

    let stale = refusal_of(&cli(
        &fixture,
        port,
        &[
            "vault",
            "rebuild",
            "--vault",
            "notes",
            "--approve-regeneration",
            "regenerate-0000000000000000",
            "--format",
            "json",
        ],
        22,
    ));
    assert_eq!(
        stale["error"]["detail"]["refused"]["kind"],
        "approval_stale"
    );

    let started = json_out(&cli_past_held(
        &fixture,
        port,
        &[
            "vault",
            "rebuild",
            "--vault",
            "notes",
            "--approve-regeneration",
            &approval,
            "--format",
            "json",
        ],
        0,
    ));
    assert_eq!(started["started"], true, "{started}");
    until_ready(&fixture, port);
    let recovered = paths(&fixture, port);
    assert_eq!(file_bytes(&root), authored, "no authored byte moved");
    assert_eq!(served.terminate().0.code(), Some(0));

    // The oracle: every derived database gone, a build from zero.
    let derived = fixture
        .dirs()
        .derived_dir(&VaultName::new("notes").unwrap());
    for database in ["store.sqlite3", "semantic.sqlite3"] {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let _ = std::fs::remove_file(derived.join(format!("{database}{suffix}")));
        }
    }
    let port = free_port();
    let (served, _bearer) = fixture.serve_on(port);
    assert_eq!(
        paths(&fixture, port),
        recovered,
        "a build from zero answers the same"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
