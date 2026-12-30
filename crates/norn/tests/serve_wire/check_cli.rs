//! `serve --check` as a real process: the invoked binary judges the
//! installation with its own readers, never asks the host already serving
//! it, and changes nothing — no file, token, database or host.
use std::collections::BTreeMap;

use norn_testkit::process::{Run, RunStatus};

use super::cli::cli;
use super::*;

/// Every path under `root` with a digest of its bytes, for a file; a
/// database's shared-memory file only by presence, since a host serving it
/// moves it. The installed binary and the harness's captures are left out.
fn tree(root: &Path) -> BTreeMap<PathBuf, Option<u64>> {
    use std::hash::{Hash, Hasher};
    let mut seen = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        if metadata.is_dir() {
            if path.file_name().is_some_and(|name| name == "bin") {
                continue;
            }
            for entry in std::fs::read_dir(&path).unwrap() {
                pending.push(entry.unwrap().path());
            }
            seen.insert(path, None);
        } else if path.parent() == Some(root)
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("run-"))
        {
            // The harness's own capture of each run's streams.
            continue;
        } else if path.to_string_lossy().ends_with("-shm") {
            seen.insert(path, None);
        } else {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            std::fs::read(&path).ok().hash(&mut hasher);
            seen.insert(path, Some(hasher.finish()));
        }
    }
    seen
}

/// The paths whose presence or bytes differ between two trees.
fn changed(
    before: &BTreeMap<PathBuf, Option<u64>>,
    after: &BTreeMap<PathBuf, Option<u64>>,
) -> Vec<PathBuf> {
    before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// A check run with no `--port`, as an installer runs one, exiting `exit`.
fn check(fixture: &Fixture, args: &[&str], exit: i32) -> norn_testkit::process::Outcome {
    let output = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["serve", "--check"])
        .args(args)
        .wait()
        .unwrap();
    assert_eq!(
        output.status,
        RunStatus::Exited(exit),
        "{args:?}: {} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    output
}

/// What the vault `notes` answers a count of all its documents.
fn count_of(port: u16, bearer: &str) -> Value {
    let count = json!({"vault":address("notes"),"by":[],"predicates":[],"limit":null,"after":null});
    json_of(&call::<CountParams>(port, bearer, Verb::Count, &count))
}

/// Wait until the vault `notes` stands Ready and counts `documents`.
fn serves(port: u16, bearer: &str, documents: u64) {
    support::observed(&format!("{documents} documents counted"), || {
        let answer = count_of(port, bearer);
        if answer["report"]["rows"][0]["count"] == documents {
            Observed::Met(())
        } else {
            Observed::pending(answer.to_string())
        }
    });
    await_standing(port, bearer, "notes");
}

/// Put a note named `name` in the vault `notes` at `root`, and wait until the
/// host has taken it in and stands Ready. The note is written outside the vault
/// and outside its parent, which the host also watches, and is renamed in. So
/// the watcher has one event to tell of it, and it tells of changes in order:
/// the host has then taken in every change made before the note too. The wait
/// asks for the note itself, since another new note would answer for a count.
fn take_in(fixture: &Fixture, root: &Path, port: u16, bearer: &str, name: &str) {
    let outside = fixture.sandbox.root().join(name);
    std::fs::write(&outside, "# Sentinel\n\nbody\n").unwrap();
    std::fs::rename(outside, root.join(name)).unwrap();
    let vault = norn_wire::VaultAddress::name(norn_wire::VaultName::new("notes").unwrap());
    let get = serde_json::to_value(GetParams::new(vault, target(name))).unwrap();
    support::observed(&format!("{name} read back"), || {
        let reply = call::<GetParams>(port, bearer, Verb::Get, &get);
        if reply.status == 200 {
            Observed::Met(())
        } else {
            Observed::pending(reply.body_text())
        }
    });
    await_standing(port, bearer, "notes");
}

/// **The target judges with its own readers.** A host serves a vault under
/// the declaration it activated; the schema on disk then changes to one this
/// build cannot read. `serve --check` reports the vault blocked over the
/// schema on disk, while the running host stays the same process on the
/// same port, still answering, still serving the vault as it did, and the
/// vault, the token file, the registry and the derived databases keep their
/// bytes. The host was not asked: its status reads the same after.
#[test]
fn serve_check_judges_with_its_own_readers_and_leaves_a_running_host_untouched() {
    let (fixture, mut served, port, bearer) = host("cli-check-running", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    serves(port, &bearer, 3);
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(".norn/schema.yaml"), "version: 99\n").unwrap();
    // The host heals once its watcher tells it of these files, and is Ready on
    // both sides of that heal. A note it meets after them says it is over.
    take_in(&fixture, &root, port, &bearer, "after-the-schema.md");
    let status = || {
        json_of(&call::<StatusParams>(
            port,
            &bearer,
            Verb::VaultStatus,
            &json!({"vault": address("notes")}),
        ))
    };
    let status_before = status();
    let standing = &status_before["status"];
    assert_eq!(
        (&standing["published"]["state"], &standing["drift"]),
        (
            &json!({"state": "ready"}),
            &json!({"state": "reload_pending"})
        ),
        "{status_before}"
    );
    let pid = served.child.id();
    let before = tree(fixture.sandbox.root());

    let out = check(&fixture, &["--format", "json"], 9);
    assert!(out.stderr.is_empty(), "{}", out.stderr_text());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["verdict"], "blocked", "{report}");
    let notes = &report["registrations"][0];
    assert_eq!(notes["name"], "notes");
    assert_eq!(notes["compatibility"], "blocked");
    let finding = &notes["findings"][0];
    assert_eq!(finding["subject"], "schema", "{report}");
    assert_eq!(
        finding["path"],
        root.join(".norn/schema.yaml").to_str().unwrap()
    );
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .starts_with("this build cannot act on the vault schema: "),
        "{finding}"
    );
    assert_eq!(report["machine"]["tokens"], "ready");
    // A blocked registration's derived state is not judged: nothing it
    // holds could unblock it.
    assert_eq!(
        report["cost"],
        json!({"registrations": 1, "roots_listed": 1, "control_files_read": 2,
            "databases_inspected": 0})
    );

    // Nothing the check could reach changed, and the host never heard of it.
    assert_eq!(
        changed(&before, &tree(fixture.sandbox.root())),
        Vec::<PathBuf>::new()
    );
    assert!(served.running(), "the check stopped the running host");
    assert_eq!(served.child.id(), pid);
    assert_eq!(support::hello(port, "default").status, 200);
    assert_eq!(status(), status_before);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// Copy a live database and its shared memory, leaving the log behind.
/// Neither the first check nor a retry may complete the pair on disk.
#[test]
fn serve_check_blocks_shared_memory_without_a_log_for_each_database() {
    let (live, served, port, bearer) = host("cli-check-live-source", "");
    let root = a_vault(&live, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    cli(
        &live,
        port,
        &["find", "--vault", "notes", "--format", "json"],
        0,
    );
    // The find may be answered while the index is still being built, and an
    // unfinished index is one an open would build again.
    await_standing(port, &bearer, "notes");
    let ready = check(&live, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&ready.stdout).unwrap();
    assert_eq!(
        report["registrations"][0]["compatibility"], "compatible",
        "{report}"
    );
    let name = norn_wire::VaultName::new("notes").unwrap();
    let store = live.dirs().derived_dir(&name).join("store.sqlite3");
    let sidecar = live.sandbox.work_dir().join("semantic.sqlite3");
    let _engine = norn_semantic::Engine::open(
        &sidecar,
        std::sync::Arc::new(norn_embed::StubEmbedder::new()),
    )
    .unwrap();

    for (subject, source) in [("store", store), ("sidecar", sidecar)] {
        let fixture = Fixture::new("cli-check-missing-log");
        let notes = a_vault(&fixture, "notes");
        super::install_cli::registered(&fixture, &[("notes", &notes)]);
        let derived = fixture.dirs().derived_dir(&name);
        std::fs::create_dir_all(&derived).unwrap();
        let database = derived.join(source.file_name().unwrap());
        let shared = database.with_extension("sqlite3-shm");
        let log = database.with_extension("sqlite3-wal");
        std::fs::copy(&source, &database).unwrap();
        std::fs::copy(source.with_extension("sqlite3-shm"), &shared).unwrap();
        let bytes = std::fs::read(&shared).unwrap();
        if subject == "sidecar" {
            // Only an enabled engine depends on its sidecar.
            check(&fixture, &[], 0);
            std::fs::create_dir_all(notes.join(".norn")).unwrap();
            std::fs::write(
                notes.join(".norn/config.toml"),
                "[engine.semantic]\nenabled = true\n",
            )
            .unwrap();
        }
        let before = tree(fixture.sandbox.root());
        for _ in 0..2 {
            let out = check(&fixture, &["--format", "json"], 9);
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(report["verdict"], "blocked", "{report}");
            let registration = &report["registrations"][0];
            assert_eq!(registration["compatibility"], "blocked", "{report}");
            let finding = &registration["findings"][0];
            assert_eq!(finding["subject"], subject, "{report}");
            assert_eq!(finding["path"], database.to_str().unwrap());
            assert_eq!(finding["level"], "refusal");
            assert!(
                finding["message"]
                    .as_str()
                    .unwrap()
                    .contains("no write-ahead log"),
                "{finding}"
            );
            assert!(
                finding["remedy"].as_str().unwrap().contains("complete"),
                "{finding}"
            );
            assert!(!log.exists());
            assert_eq!(std::fs::read(&shared).unwrap(), bytes);
            assert_eq!(
                changed(&before, &tree(fixture.sandbox.root())),
                Vec::<PathBuf>::new()
            );
        }
    }
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The bytes at `database` and at each file SQLite keeps beside it, `None`
/// where nothing stands.
fn database_files(database: &Path) -> [Option<Vec<u8>>; 4] {
    ["", "-wal", "-shm", "-journal"].map(|suffix| {
        let mut name = database.as_os_str().to_os_string();
        name.push(suffix);
        std::fs::read(name).ok()
    })
}

/// The sidecar at `path`, held open by the engine's own open.
fn engine_at(path: &Path) -> norn_semantic::Engine {
    norn_semantic::Engine::open(path, std::sync::Arc::new(norn_embed::StubEmbedder::new())).unwrap()
}

/// A served vault with the engine enabled, and its store and sidecar, each
/// open in a process of its own: the host holds the store, and this one the
/// sidecar.
fn a_vault_with_an_engine(
    label: &str,
) -> (
    Fixture,
    Served,
    norn_semantic::Engine,
    u16,
    [(&'static str, PathBuf); 2],
) {
    let (fixture, served, port, bearer) = host(label, "");
    let root = a_vault(&fixture, "notes");
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(
        root.join(".norn/config.toml"),
        "[engine.semantic]\nenabled = true\n",
    )
    .unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let find = ["find", "--vault", "notes", "--format", "json"];
    cli(&fixture, port, &find, 0);
    let derived = fixture
        .dirs()
        .derived_dir(&norn_wire::VaultName::new("notes").unwrap());
    let databases = [
        ("store", derived.join("store.sqlite3")),
        ("sidecar", derived.join("semantic.sqlite3")),
    ];
    let engine = engine_at(&databases[1].1);
    support::eventually("the check to find both databases compatible", || {
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["serve", "--check", "--format", "json"])
            .wait()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["registrations"][0]["compatibility"] == "compatible"
            && report["registrations"][0]["work"] == json!([])
    });
    (fixture, served, engine, port, databases)
}

/// Two checks in a row reach one verdict over each arrangement of files at
/// rest, and every file keeps its presence and its bytes, shared memory
/// included: a clean close, what a crash leaves, and an empty main file
/// beside both companions, whose log SQLite would delete.
#[test]
fn serve_check_keeps_every_byte_of_a_database_at_rest() {
    let (fixture, served, engine, _, databases) = a_vault_with_an_engine("cli-check-at-rest");
    let live = databases
        .each_ref()
        .map(|(_, database)| database_files(database));
    drop(engine);
    assert_eq!(served.terminate().0.code(), Some(0));
    // SQLite removes a log only for a connection that closes alone, so two of
    // the host's that close at one moment can leave an emptied one. It holds
    // nothing, and goes here as the last of them would have removed it.
    let closed = databases.each_ref().map(|(name, database)| {
        let mut files = database_files(database);
        let left = files.each_ref().map(|file| file.as_ref().map(Vec::len));
        assert!(
            matches!(
                left,
                [Some(_), None, None, _] | [Some(_), Some(0), Some(_), _]
            ),
            "{name}: {left:?}"
        );
        for (companion, suffix) in [(1, "-wal"), (2, "-shm")] {
            if files[companion].take().is_some() {
                let mut path = database.as_os_str().to_os_string();
                path.push(suffix);
                std::fs::remove_file(path).unwrap();
            }
        }
        files
    });
    let twice = |arrangement: &str, exit: i32| -> Value {
        let before = databases
            .each_ref()
            .map(|(_, database)| database_files(database));
        let tree_before = tree(fixture.sandbox.root());
        let [first, second] = [(); 2].map(|()| {
            let out = check(&fixture, &["--format", "json"], exit);
            let after = databases
                .each_ref()
                .map(|(_, database)| database_files(database));
            assert!(before == after, "{arrangement}: a database file changed");
            assert_eq!(
                changed(&tree_before, &tree(fixture.sandbox.root())),
                Vec::<PathBuf>::new(),
                "{arrangement}"
            );
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        });
        assert_eq!(first, second, "{arrangement}");
        first["registrations"][0].clone()
    };
    let put = |database: &Path, files: &[Option<Vec<u8>>; 4]| {
        for (suffix, bytes) in ["", "-wal", "-shm", "-journal"].iter().zip(files) {
            let mut name = database.as_os_str().to_os_string();
            name.push(suffix);
            match bytes {
                Some(bytes) => std::fs::write(name, bytes).unwrap(),
                None => {
                    let _ = std::fs::remove_file(name);
                }
            }
        }
    };

    assert_eq!(twice("closed", 0)["compatibility"], "compatible");
    for (index, (subject, database)) in databases.iter().enumerate() {
        assert!(live[index][1].is_some() && live[index][2].is_some());
        put(database, &live[index]);
        let judged = twice(&format!("{subject} after a crash"), 0);
        assert_eq!(judged["compatibility"], "compatible", "{judged}");

        let mut emptied = live[index].clone();
        emptied[0] = Some(Vec::new());
        emptied[1] = Some(b"wal-bytes".to_vec());
        put(database, &emptied);
        let judged = twice(&format!("{subject} with an empty main file"), 9);
        assert_eq!(judged["compatibility"], "blocked", "{judged}");
        let finding = &judged["findings"][0];
        assert_eq!(finding["subject"], *subject, "{judged}");
        assert_eq!(finding["path"], database.to_str().unwrap());
        let message = finding["message"].as_str().unwrap();
        assert!(message.contains("main file is empty"), "{message}");
        assert!(message.contains("restore a complete copy"), "{message}");
        put(database, &closed[index]);
    }
}

/// A host that stops while a check runs closes its databases under the check.
/// Whichever ends first, the check reaches the verdict of a healthy vault,
/// and each database is left closed or, where the check was still reading it,
/// with its complete pair: never one companion without the other, which is
/// what a check that made or removed a file would leave.
#[test]
fn serve_check_adds_nothing_beside_a_host_that_is_stopping() {
    let (fixture, served, engine, port, databases) = a_vault_with_an_engine("cli-check-stopping");
    let mut running = Some((served, engine));
    for delay_ms in [0, 5, 15, 40] {
        let (host, engine) = running
            .take()
            .unwrap_or_else(|| (fixture.serve_on(port).0, engine_at(&databases[1].1)));
        cli(
            &fixture,
            port,
            &["find", "--vault", "notes", "--format", "json"],
            0,
        );
        let out = Run::new(&fixture.sandbox, &fixture.binary)
            .args(["serve", "--check", "--format", "json"])
            .wait_controlled(|_| {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                drop(engine);
                assert_eq!(host.terminate().0.code(), Some(0));
            })
            .unwrap();
        assert_eq!(
            out.status,
            RunStatus::Exited(0),
            "{delay_ms} ms: {} {}",
            out.stdout_text(),
            out.stderr_text()
        );
        for (subject, database) in &databases {
            let left = database_files(database);
            assert_eq!(
                left[1].is_some(),
                left[2].is_some(),
                "{delay_ms} ms: the {subject} was left half a pair"
            );
            check(&fixture, &[], 0);
            assert!(
                database_files(database) == left,
                "{delay_ms} ms: a later check changed the {subject}"
            );
        }
    }
}

/// With no host, a check starts none and writes nothing: no token is
/// minted, no lock, log, data directory or store appears. Its exit status is
/// its verdict — ready, a decision for an offline root, blocked over a
/// config this build cannot read — in every format, and the human view
/// says the verdict in words.
#[test]
fn serve_check_exits_by_its_verdict_and_creates_nothing() {
    let fixture = Fixture::new("cli-check-verdicts");
    let notes = a_vault(&fixture, "notes");
    let gone = fixture.sandbox.work_dir().join("gone");
    let registry = fixture.config_dir().join("registry.toml");
    std::fs::write(
        &registry,
        format!(
            "version = 1\n\n[vaults.notes]\nroot = {:?}\n",
            notes.to_str().unwrap()
        ),
    )
    .unwrap();
    let before = tree(fixture.sandbox.root());

    let out = check(&fixture, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let cost = &report["cost"];
    let out = check(&fixture, &[], 0);
    let human = out.stdout_text();
    assert!(human.contains("ready (exit 0)"), "{human}");
    let (_, registrations) = human.split_once("\n\nRegistrations\n").expect(&human);
    assert_eq!(
        registrations,
        format!(
            "name           notes\n\
             compatibility  lossless work\n\
             root           {root}\n\
             schema_path    {root}/.norn/schema.yaml\n\
             semantic       absent\n\
             work           build the index from the vault\n\
             \n\
             1 record\n\
             Read 1 registrations, 1 roots, {} control files and {} databases.\n",
            cost["control_files_read"],
            cost["databases_inspected"],
            root = notes.display()
        ),
        "{human}"
    );
    assert_eq!(report["verdict"], "ready");
    assert_eq!(report["machine"]["tokens"], "absent");
    assert_eq!(report["registrations"][0]["work"][0]["work"], "build_index");
    let out = check(&fixture, &["--format", "jsonl"], 0);
    assert_eq!(out.stdout_text().lines().count(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        report
    );
    assert_eq!(
        changed(&before, &tree(fixture.sandbox.root())),
        Vec::<PathBuf>::new(),
        "the check wrote something"
    );
    assert!(!fixture.tokens_file().exists());

    std::fs::write(
        &registry,
        format!(
            "version = 1\n\n[vaults.notes]\nroot = {:?}\n\n[vaults.gone]\nroot = {:?}\n",
            notes.to_str().unwrap(),
            gone.to_str().unwrap()
        ),
    )
    .unwrap();
    let out = check(&fixture, &["--format", "json"], 8);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["verdict"], "decision_needed");
    assert_eq!(report["registrations"][0]["name"], "gone");
    assert_eq!(report["registrations"][0]["compatibility"], "offline");

    std::fs::create_dir_all(notes.join(".norn")).unwrap();
    std::fs::write(notes.join(".norn/config.toml"), "engine = 3\n").unwrap();
    let out = check(&fixture, &[], 9);
    let human = out.stdout_text();
    assert!(human.contains("blocked (exit 9)"), "{human}");
    assert!(
        human.contains("the vault config is invalid: `engine` is integer, and it must be a table"),
        "{human}"
    );
    assert!(!fixture.tokens_file().exists());
    assert!(
        !fixture.dirs().data_dir().exists(),
        "the check made derived state"
    );
}

/// A schema whose templates filter their tokens is one this build reads, and
/// one naming a filter it does not is blocked as any unreadable schema is.
#[test]
fn serve_check_reads_template_filters_and_blocks_an_unknown_one() {
    let fixture = Fixture::new("cli-check-filters");
    let notes = a_vault(&fixture, "notes");
    std::fs::create_dir_all(fixture.config_dir()).unwrap();
    std::fs::write(
        fixture.config_dir().join("registry.toml"),
        format!(
            "version = 1\n\n[vaults.notes]\nroot = {:?}\n",
            notes.to_str().unwrap()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(notes.join(".norn")).unwrap();
    let write_schema = |filters: &str| {
        std::fs::write(
            notes.join(".norn/schema.yaml"),
            format!(
                "version: 1\ncreatable:\n  note:\n    target: \"{{{{var.title|slug}}}}.md\"\n    variables: [title]\n    body: \"{{{{var.title{filters}}}}} {{{{title}}}}\"\n"
            ),
        )
        .unwrap();
    };

    write_schema(" | strip_date_prefix | titlecase | sentencecase | lower | upper | unsep");
    let out = check(&fixture, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["verdict"], "ready", "{report}");

    write_schema("|slugify");
    let out = check(&fixture, &["--format", "json"], 9);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let finding = &report["registrations"][0]["findings"][0];
    assert_eq!(finding["subject"], "schema", "{report}");
    let message = finding["message"].as_str().unwrap();
    assert!(message.contains("`slug`, not `slugify`"), "{finding}");
}

/// A schema writing formats in a named locale is one this build reads, and one
/// naming a locale it does not know is blocked as any unreadable schema is.
#[test]
fn serve_check_reads_template_formats_and_blocks_an_unknown_locale() {
    let fixture = Fixture::new("cli-check-locale");
    let notes = a_vault(&fixture, "notes");
    std::fs::create_dir_all(fixture.config_dir()).unwrap();
    std::fs::write(
        fixture.config_dir().join("registry.toml"),
        format!(
            "version = 1\n\n[vaults.notes]\nroot = {:?}\n",
            notes.to_str().unwrap()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(notes.join(".norn")).unwrap();
    let write_schema = |locale: &str| {
        std::fs::write(
            notes.join(".norn/schema.yaml"),
            format!(
                "version: 1\nlocale: {locale}\ncreatable:\n  log:\n    target: \"{{{{date:YYYY-MM-DD}}}}.md\"\n    body: \"{{{{time:LT}}}}\"\n"
            ),
        )
        .unwrap();
    };

    write_schema("en-GB");
    let out = check(&fixture, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["verdict"], "ready", "{report}");

    write_schema("en_GB");
    let out = check(&fixture, &["--format", "json"], 9);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let finding = &report["registrations"][0]["findings"][0];
    assert_eq!(finding["subject"], "schema", "{report}");
    let message = finding["message"].as_str().unwrap();
    assert!(message.contains("`en-gb`"), "{finding}");
}

/// **The transition ledger is judged and never touched.** An absent ledger
/// and a readable one leave the verdict alone; a ledger this build refuses
/// blocks (exit 9) naming its path, and the ledger's bytes, like every other
/// byte in the tree, are what they were.
#[test]
fn serve_check_judges_the_transition_ledger_and_never_writes_it() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new("cli-check-ledger");
    let notes = a_vault(&fixture, "notes");
    std::fs::write(
        fixture.config_dir().join("registry.toml"),
        format!(
            "version = 1\n\n[vaults.notes]\nroot = {:?}\n",
            notes.to_str().unwrap()
        ),
    )
    .unwrap();
    let ledger = fixture.config_dir().join("transitions.toml");

    let out = check(&fixture, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["machine"]["ledger"],
        json!({"state": "read", "records": 0})
    );
    assert!(!ledger.exists(), "the check created the ledger");
    let human = check(&fixture, &[], 0).stdout_text();
    assert!(human.contains("0 records"), "{human}");

    let place = |text: &str, mode: u32| {
        std::fs::write(&ledger, text).unwrap();
        std::fs::set_permissions(&ledger, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    place("version = 1\n[vaults.notes]\nroot = \"/n\"\n", 0o600);
    let out = check(&fixture, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["machine"]["ledger"],
        json!({"state": "read", "records": 1})
    );

    for (text, mode) in [
        ("version = 2\n", 0o600),
        ("version = 1\n", 0o644),
        ("\u{0} not toml [[[", 0o600),
    ] {
        place(text, mode);
        let before = tree(fixture.sandbox.root());
        let bytes = std::fs::read(&ledger).unwrap();
        let out = check(&fixture, &["--format", "json"], 9);
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["verdict"], "blocked", "{text:?}");
        assert_eq!(report["machine"]["ledger"], json!({"state": "refused"}));
        let finding = report["machine"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|finding| finding["subject"] == "transition ledger")
            .unwrap_or_else(|| panic!("{report}"));
        assert!(
            finding["message"]
                .as_str()
                .unwrap()
                .contains(ledger.to_str().unwrap()),
            "{finding}"
        );
        assert!(finding["remedy"].is_string());
        assert_eq!(std::fs::read(&ledger).unwrap(), bytes);
        assert_eq!(
            changed(&before, &tree(fixture.sandbox.root())),
            Vec::<PathBuf>::new(),
            "the check wrote something"
        );
        let human = check(&fixture, &[], 9).stdout_text();
        assert!(human.contains("refused"), "{human}");
    }
}

/// The check is a `serve` option: it takes no `--vault`, and an automatically
/// launched host cannot be asked to check.
#[test]
fn serve_check_refuses_what_serve_refuses() {
    let fixture = Fixture::new("cli-check-usage");
    let out = check(&fixture, &["--vault", "notes"], 2);
    assert!(
        out.stderr_text()
            .contains("The host serves every registration."),
        "{}",
        out.stderr_text()
    );
    let out = check(&fixture, &["--auto-launched"], 2);
    assert!(
        out.stderr_text()
            .contains("An automatically launched host cannot run --check or --prepare."),
        "{}",
        out.stderr_text()
    );
    // The help states the check and its exit statuses.
    let out = cli(&fixture, support::free_port(), &["serve", "--help"], 0);
    let help = out.stdout_text();
    assert!(help.contains("--check"), "{help}");
    assert!(help.contains("serve --check --format json"), "{help}");
}

/// **The running host's own counters say the check did nothing to it.**
///
/// A counters build of the binary serves its host's cumulative job account:
/// every attach, re-attach, heal, reconcile, recovery, rebuild and from-zero
/// build counts the documents it opened and read, the stats and directory
/// entries it walked, the documents it derived, the changesets it applied,
/// the rows it wrote and the recoveries, rebuilds and builds it ran
/// (`host.jobs.*`). The probe is a sentinel note the suite writes and waits
/// to read back: the watcher delivers changes in order, so once the
/// sentinel is read, anything the vault met before it has been
/// reconciled. The probe is measured once on the settled host; the same
/// probe after `serve --check` must move every job counter by exactly that
/// much, so a check that touched the vault or its derived state shows as job
/// work. Request counters move with the polling, so they are not compared.
///
/// The shipped host composes no semantic engine, so no vector or embedding
/// counter exists on its route to compare; the check builds no embedder.
#[cfg(feature = "counters")]
#[test]
fn serve_check_moves_no_counter_of_the_running_host() {
    type Counters = BTreeMap<String, u64>;
    let (fixture, mut served, port, bearer) = host("cli-check-counters", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    serves(port, &bearer, 3);
    let jobs = || -> Counters {
        let reply = support::get(port, "/v1/debug/counters", Some(&bearer));
        assert_eq!(reply.status, 200, "{}", reply.body_text());
        let all: Counters =
            serde_json::from_slice(&reply.body).expect("one object of name to integer");
        all.into_iter()
            .filter(|(name, _)| name.starts_with("host.jobs."))
            .collect()
    };
    let probe = |sentinel: &str| {
        take_in(&fixture, &root, port, &bearer, sentinel);
        jobs()
    };
    let delta = |before: &Counters, after: &Counters| -> Counters {
        after
            .iter()
            .map(|(name, value)| (name.clone(), value - before.get(name).copied().unwrap_or(0)))
            .collect()
    };
    // The attach was counted, so these counters move when a host works.
    let settled = jobs();
    for name in [
        "host.jobs.document_opens",
        "host.jobs.walk_dirents",
        "host.jobs.documents_derived",
        "host.jobs.from_zero_builds",
    ] {
        assert!(
            settled[name] > 0,
            "{name} did not count the attach: {settled:?}"
        );
    }
    let before = probe("sentinel-1.md");
    let ordinary = delta(&settled, &before);
    assert!(ordinary["host.jobs.documents_derived"] > 0, "{ordinary:?}");
    let pid = served.child.id();

    let out = check(&fixture, &["--format", "json"], 0);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        report["registrations"][0]["compatibility"], "compatible",
        "{report}"
    );

    let after = probe("sentinel-2.md");
    assert_eq!(
        delta(&before, &after),
        ordinary,
        "the check moved the running host's job counters"
    );
    let held = count_of(port, &bearer);
    assert_eq!(
        held["report"]["rows"][0]["count"], 5,
        "the check changed what the vault holds: {held}"
    );
    assert_eq!(served.child.id(), pid);
    assert!(served.running());
    assert_eq!(served.terminate().0.code(), Some(0));
}
