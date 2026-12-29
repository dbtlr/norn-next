//! **The audit contract, end to end** (`docs/audit.md`): what a disposable
//! vault's files hold, against what its history says of them, through the
//! installed CLI, the wire and MCP. The parts of it that need a store or a
//! host in hand are proven beside those.
use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use norn_testkit::process::Outcome;
use norn_wire::VerbEffect;
use sha2::{Digest, Sha256};

use super::cli::cli;
use super::plan_cli::terminal::terminal;
use super::read_cli::{mcp, mcp_preview};
use super::*;

/// One host over one vault, and the ways to ask it.
pub(super) struct Case {
    pub(super) fixture: Fixture,
    pub(super) served: Option<Served>,
    pub(super) port: u16,
    pub(super) bearer: String,
    pub(super) root: PathBuf,
}

impl Case {
    pub(super) fn new(label: &str, files: &[(&str, &str)]) -> Case {
        let (fixture, served, port, bearer) = host(label, "");
        let root = fixture.sandbox.work_dir().join("notes");
        std::fs::create_dir_all(&root).unwrap();
        let case = Case {
            fixture,
            served: Some(served),
            port,
            bearer,
            root,
        };
        for (path, text) in files {
            case.write(path, text);
        }
        case.register("notes", &case.root);
        case
    }

    pub(super) fn register(&self, name: &str, root: &Path) {
        let reply = register(self.port, &self.bearer, name, root);
        assert_eq!(reply.status, 200, "{}", reply.body_text());
    }

    pub(super) fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub(super) fn cli(&self, args: &[&str], exit: i32) -> Outcome {
        cli(&self.fixture, self.port, args, exit)
    }

    pub(super) fn json(&self, args: &[&str]) -> Value {
        let out = self.cli(&[args, &["--format", "json"]].concat(), 0);
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", out.stdout_text()))
    }

    pub(super) fn mcp(&self, tool: &str, arguments: Value) -> Value {
        mcp(self.port, &self.bearer, tool, &arguments)
    }

    pub(super) fn preview(&self, action: &str, arguments: &Value) -> Value {
        mcp_preview(self.port, &self.bearer, action, arguments)
    }

    /// Every entry `filters` select, newest first, by pages of `limit`.
    pub(super) fn entries(&self, filters: &[&str], limit: &str) -> Vec<Value> {
        let (mut all, mut cursor) = (Vec::new(), None::<String>);
        loop {
            let mut args = vec!["audit", "--limit", limit];
            args.extend(filters);
            if !filters.contains(&"--history") {
                args.extend(["--vault", "notes"]);
            }
            if let Some(cursor) = &cursor {
                args.extend(["--cursor", cursor]);
            }
            let page = self.json(&args);
            all.extend(page["entries"].as_array().unwrap().clone());
            match page["next"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => return all,
            }
        }
    }

    /// The newest record.
    pub(super) fn last(&self) -> Value {
        self.entries(&[], "1024").remove(0)
    }

    pub(super) fn hash(&self, path: &str) -> Option<String> {
        let bytes = std::fs::read(self.root.join(path)).ok()?;
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        Some(format!("sha256:{}", norn_wire::hex::encode(&digest)))
    }

    /// Hold each target of `record` whose result says what its file holds to
    /// the file itself.
    pub(super) fn agrees_with_the_files(&self, record: &Value) {
        for target in record["targets"].as_array().unwrap() {
            let path = target["path"].as_str().unwrap();
            let expected = match target["result"].as_str().unwrap() {
                "wrote" | "already" => &target["after_hash"],
                "not_written" => &target["before_hash"],
                other => panic!("{other} says nothing of the file: {record}"),
            };
            let held = self.hash(path);
            assert_eq!(held.as_deref(), expected.as_str(), "{path}: {record}");
            if let Some(earlier) = target["earlier_path"].as_str() {
                assert!(!self.root.join(earlier).exists(), "{earlier}: {record}");
            }
        }
    }

    /// Send a plan that another writer's edit has made stale, which is refused
    /// and recorded, and put the file back.
    pub(super) fn refused(&self, path: &str, old: &str) {
        let before = std::fs::read_to_string(self.root.join(path)).unwrap();
        let preview = self.preview("edit", &edit(path, old, "never written"));
        let plan = preview["report"]["plan"].clone();
        assert!(plan.is_object(), "{preview}");
        self.write(path, "someone else's\n");
        let refused = self.mcp("apply", json!({"plan": plan}));
        assert!(refused["error"]["record"]["id"].is_string(), "{refused}");
        self.write(path, &before);
    }

    /// The registered vault's history, and its directory.
    pub(super) fn history(&self) -> (String, PathBuf) {
        let status = self.json(&["vault", "status", "--vault", "notes"]);
        let id = status["status"]["audit"]["history"].as_str().unwrap();
        (id.to_owned(), self.fixture.dirs().audit_dir().join(id))
    }

    pub(super) fn stop(&mut self) -> Vec<String> {
        let (code, log) = self.served.take().unwrap().terminate();
        assert_eq!(code.code(), Some(0));
        log
    }

    /// Start the host again, with `environment` beside its own.
    pub(super) fn start(&mut self, environment: &[(&str, &str)]) {
        let port = self.port.to_string();
        let mut served = self
            .fixture
            .start_with(&["serve", "--port", &port], |command| {
                command.envs(environment.iter().copied());
            });
        assert_eq!(served.listening_port(), self.port);
        self.served = Some(served);
    }

    pub(super) fn kill(&mut self) {
        self.served.take().unwrap().signal(libc::SIGKILL);
    }
}

pub(super) fn notes() -> Value {
    address("notes")
}

fn edit(path: &str, old: &str, new: &str) -> Value {
    json!({"vault": notes(), "path": path,
        "edits": [{"edit": "str_replace", "old_str": old, "new_str": new}]})
}

/// The authored plan that replaces `old` with `new` in each of `paths`.
pub(super) fn replacing(paths: &[&str], old: &str, new: &str) -> Value {
    let operations: Vec<_> = paths
        .iter()
        .map(|path| {
            json!({"kind": "str_replace", "fields": {"path": path, "old_str": old,
                "new_str": new}})
        })
        .collect();
    json!({"plan": {"plan": "operations", "vault": notes(), "operations": operations}})
}

/// The lines of an export: its first, its entries and its last.
fn lines(text: &str) -> (Value, Vec<Value>, Value) {
    assert!(text.ends_with('\n'), "{text}");
    let mut lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let end = lines.pop().unwrap();
    let head = lines.remove(0);
    assert_eq!(
        (&head["type"], &end["type"]),
        (&"export".into(), &"end".into())
    );
    assert_eq!(end["entries"], lines.len(), "the last line's number");
    (head, lines, end)
}

/// **Each outcome says what the files say.** Written, already there, refused,
/// failed before a file was written, and stopped part-way: every target's
/// result is held to the file's own hash.
#[test]
fn each_outcome_agrees_with_the_actual_files() {
    let case = Case::new(
        "audit-outcomes",
        &[
            ("a/one.md", "one\n"),
            ("b/two.md", "one\n"),
            ("c/three.md", "one\n"),
        ],
    );
    let last = |outcome: &str, results: &[&str]| {
        let record = case.last();
        assert_eq!(record["outcome"], outcome, "{record}");
        let targets = record["targets"].as_array().unwrap();
        let found: Vec<_> = targets
            .iter()
            .map(|target| target["result"].clone())
            .collect();
        assert_eq!(found, results, "{record}");
        case.agrees_with_the_files(&record);
        assert_eq!(case.entries(&["--outcome", outcome], "10")[0], record);
        record
    };

    let plan = case.preview(
        "apply",
        &replacing(&["a/one.md", "c/three.md"], "one", "two"),
    );
    let plan = json!({"plan": plan["report"]["plan"]});
    let applied = case.mcp("apply", plan.clone());
    let record = last("complete", &["wrote", "wrote"]);
    assert_eq!(record["id"], applied["report"]["record"]["id"]);
    assert_eq!(
        (&record["command"], &record["forced"]),
        (&"apply".into(), &false.into())
    );

    // The same plan sent again, whole and with one file put back.
    case.mcp("apply", plan.clone());
    let again = last("unchanged", &["already", "already"]);
    assert_ne!(again["id"], record["id"]);
    case.write("a/one.md", "one\n");
    case.mcp("apply", plan.clone());
    last("complete", &["wrote", "already"]);

    // Another writer's edit refuses it.
    case.write("a/one.md", "elsewhere\n");
    let before = case.hash("c/three.md");
    let refused = case.mcp("apply", plan);
    let record = case.last();
    assert_eq!(record["id"], refused["error"]["record"]["id"], "{refused}");
    assert_eq!(record["outcome"], "refused", "{record}");
    assert_eq!(record["cause"]["kind"], "drifted", "{record}");
    assert_eq!(case.hash("c/three.md"), before);
    assert_eq!(
        std::fs::read(case.root.join("a/one.md")).unwrap(),
        b"elsewhere\n"
    );

    // A folder that takes no new file stops a write, at the first or later.
    let chmod = |folder: &str, mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(case.root.join(folder), mode).unwrap();
    };
    chmod("b", 0o500);
    case.mcp("apply", replacing(&["b/two.md"], "one", "two"));
    let record = last("failed", &["not_written"]);
    assert_eq!(record["cause"]["kind"], "io", "{record}");
    case.write("a/one.md", "one\n");
    let stopped = case.mcp("apply", replacing(&["a/one.md", "b/two.md"], "one", "two"));
    let record = last("interrupted", &["wrote", "not_written"]);
    assert_eq!(record["cause"]["kind"], "io", "{record}");
    chmod("b", 0o700);

    // The interrupted answer holds the plan in full, though a short answer was
    // asked for, and a preview and an approval of that plan finish it.
    let mut rest = json!({"plan": stopped["error"]["detail"]["plan"]});
    let shown = case.mcp("preview", json!({"action": "apply", "arguments": rest}));
    let review = &shown["report"]["review"];
    assert_eq!(
        review["warnings"],
        json!([{"warning": "already_landed", "paths": ["a/one.md"]}]),
        "{shown}"
    );
    rest["approve"] = review["approval"].clone();
    let finished = case.mcp("apply", rest);
    assert_eq!(
        finished["report"]["wrote"],
        json!(["b/two.md"]),
        "{finished}"
    );
    last("complete", &["already", "wrote"]);
}

/// **Every way to ask for a change is recorded as the command it was**, a
/// moved file is found by both its names, and what changes nothing through
/// Norn leaves no record: a preview, a declined prompt, a read and an edit
/// made outside it.
#[test]
fn what_asked_for_a_change_is_recorded_and_nothing_else() {
    let case = Case::new(
        "audit-commands",
        &[
            (
                ".norn/schema.yaml",
                "version: 1\nrules:\n  tasks:\n    match: {path: \"tasks/**\"}\n    required:\n      status: {default: todo}\n      owner: {}\n",
            ),
            ("tasks/a.md", "---\nowner: me\n---\n"),
            ("tasks/b.md", "---\nstatus: open\n---\n"),
            ("plan.md", "---\nstatus: draft\n---\nsee [[old]]\n"),
            ("old.md", "old\n"),
        ],
    );
    let count = || case.entries(&[], "1024").len();
    let commands = || -> Vec<String> {
        let entries = case.entries(&[], "1024");
        let commands = entries.iter().rev();
        commands
            .map(|entry| entry["command"].as_str().unwrap().to_owned())
            .collect()
    };
    let nothing = case.cli(&["audit", "--vault", "notes"], 0).stdout_text();
    assert_eq!(nothing, "Norn has recorded no change to this vault yet.\n");

    // Nothing of these is a change of Norn's.
    let set = |value: &str| format!("status={value}");
    let wanted = set("review");
    let args = ["set", "plan.md", "--set", &wanted, "--vault", "notes"];
    case.cli(&[&args[..], &["--dry-run"]].concat(), 0);
    terminal(
        &case.fixture,
        case.port,
        &args,
        false,
        5,
        Some("n\r"),
        |_| {},
    );
    case.cli(&["get", "plan.md", "--vault", "notes"], 0);
    case.cli(&["repair", "--vault", "notes", "--dry-run"], 0);
    case.write("outside.md", "made elsewhere\n");
    // The host sees a file made beside it a moment later.
    let everything = ["find", "--vault", "notes"];
    support::eventually("the note made elsewhere is found", || {
        case.cli(&everything, 0)
            .stdout_text()
            .contains("outside.md")
    });
    case.cli(&["cat", "outside.md", "--vault", "notes"], 0);
    assert_eq!(count(), 0);
    assert_eq!(
        std::fs::read(case.root.join("plan.md")).unwrap()[..18],
        *b"---\nstatus: draft\n"
    );

    // An approved prompt, by the command that was run.
    let (shown, _) = terminal(
        &case.fixture,
        case.port,
        &args,
        false,
        0,
        Some("y\r"),
        |_| {},
    );
    let record = case.last();
    assert_eq!(record["command"], "set", "{record}");
    let id = record["id"].as_str().unwrap();
    assert!(shown.contains(&format!("Audit record {id}")), "{shown}");
    assert_eq!(record["targets"][0]["fields"], json!(["status"]));
    case.agrees_with_the_files(&record);

    // A direct change, a saved plan, a move and a repair.
    case.cli(
        &[
            "edit",
            "old.md",
            "--replace-body",
            "--content",
            "new",
            "--yes",
            "--vault",
            "notes",
        ],
        0,
    );
    let args = [
        "edit",
        "old.md",
        "--replace-body",
        "--content",
        "newer",
        "--vault",
        "notes",
        "--dry-run",
    ];
    let preview = case.json(&args);
    let saved = case.fixture.sandbox.work_dir().join("plan.json");
    std::fs::write(&saved, preview["report"]["plan"].to_string()).unwrap();
    case.cli(&["apply", saved.to_str().unwrap(), "--yes"], 0);
    case.cli(
        &[
            "move",
            "old.md",
            "archive/new.md",
            "--yes",
            "--vault",
            "notes",
        ],
        0,
    );
    case.mcp("repair", json!({"vault": notes()}));
    assert_eq!(commands(), ["set", "edit", "apply", "move", "repair"]);
    let repair = case.last();
    assert_eq!(repair["targets"][0]["path"], "tasks/a.md", "{repair}");
    assert_eq!(repair["skipped"], json!({"no_declared_fix": 1}), "{repair}");
    case.agrees_with_the_files(&repair);

    // Both names, the folder of either, and the note whose link followed.
    let moves = |path: &str| {
        let found = case.entries(&["--path", path], "10");
        found
            .iter()
            .filter(|entry| entry["command"] == "move")
            .count()
    };
    for path in ["old.md", "archive/new.md", "archive", "archive/", "plan.md"] {
        assert_eq!(moves(path), 1, "{path}");
    }
    for path in ["new.md", "arch", "ld.md", "archive/*"] {
        assert_eq!(moves(path), 0, "{path}");
    }
    let moved = case.entries(&["--path", "old.md"], "10").remove(0);
    let targets = moved["targets"].as_array().unwrap();
    let target = targets
        .iter()
        .find(|target| target["change"] == "move")
        .unwrap();
    assert_eq!(
        (&target["earlier_path"], &target["path"]),
        (&"old.md".into(), &"archive/new.md".into())
    );
    case.agrees_with_the_files(&moved);
}

/// The request that changes the case's vault through `verb`.
fn changing(verb: Verb) -> Value {
    let to = |more: Value| {
        let mut body = json!({"vault": notes(), "mode": "apply"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        body
    };
    match verb {
        Verb::Apply => {
            let mut body = replacing(&["apply.md"], "old", "new");
            body["mode"] = "apply".into();
            body
        }
        Verb::Set => to(json!({"path": "set.md",
            "changes": [{"change": "set", "field": "status", "value": "done"}]})),
        Verb::Edit => to(json!({"path": "edit.md",
            "edits": [{"edit": "str_replace", "old_str": "old", "new_str": "new"}]})),
        Verb::New => to(json!({"path": "new.md", "content": "new\n"})),
        Verb::Move => to(json!({"from": "move.md", "to": "moved.md"})),
        Verb::Delete => to(json!({"path": "delete.md"})),
        Verb::RewriteWikilink => to(json!({"old": "from", "new": "to"})),
        Verb::Repair => to(json!({})),
        other => panic!("`{other}` writes documents and no case here records it"),
    }
}

/// **Every mutation reaches a durable audit record.** The verbs come from the
/// wire's own vocabulary, so one that is added and writes documents fails here
/// until it is recorded. Each record is still there after the host is killed.
#[test]
fn every_mutation_reaches_a_durable_audit_record() {
    let mut case = Case::new(
        "audit-every-mutation",
        &[
            (
                ".norn/schema.yaml",
                "version: 1\nrules:\n  tasks:\n    match: {path: \"tasks/**\"}\n    required:\n      status: {default: todo}\n",
            ),
            ("apply.md", "old\n"),
            ("set.md", "---\nstatus: open\n---\n"),
            ("edit.md", "old\n"),
            ("move.md", "m\n"),
            ("delete.md", "d\n"),
            ("from.md", "f\n"),
            ("to.md", "t\n"),
            ("holder.md", "[[from]]\n"),
            ("tasks/a.md", "text\n"),
        ],
    );
    let mut expected = Vec::new();
    for verb in Verb::ALL {
        if !matches!(verb.effect(), VerbEffect::Writes { .. }) {
            continue;
        }
        let reply = exchange(
            case.port,
            "POST",
            &format!("/v1/wire/{verb}"),
            Some(&case.bearer),
            &serde_json::to_vec(&changing(verb)).unwrap(),
        );
        let answer = json_of(&reply);
        assert_eq!(answer["report"]["outcome"], "applied", "{verb}: {answer}");
        let id = answer["report"]["record"]["id"].clone();
        let record = case.last();
        assert_eq!(
            (&record["id"], &record["command"]),
            (&id, &json!(verb)),
            "{record}"
        );
        case.agrees_with_the_files(&record);
        expected.push(id);
    }
    assert!(expected.len() >= 8);
    case.kill();
    case.start(&[]);
    let mut stored: Vec<_> = case
        .entries(&["--outcome", "complete"], "3")
        .iter()
        .map(|entry| entry["id"].clone())
        .collect();
    stored.reverse();
    assert_eq!(stored, expected);
}

/// **A list, MCP and an export show one history alike**, page by page and
/// filter by filter, and an answer says in UTC what the host read in its own
/// zone.
#[test]
fn every_surface_answers_the_same_selection() {
    let mut case = Case::new("audit-surfaces", &[("a.md", "0\n"), ("plans/b.md", "0\n")]);
    case.stop();
    case.start(&[("TZ", "America/New_York")]);
    for round in 0..5 {
        for path in ["a.md", "plans/b.md"] {
            case.mcp(
                "edit",
                edit(path, &round.to_string(), &(round + 1).to_string()),
            );
        }
    }
    // A request that never had a plan leaves no record, and a refused plan does.
    case.mcp("edit", edit("a.md", "gone", "x"));
    case.refused("a.md", "5");
    case.json(&["vault", "set", "--vault", "notes", "--audit-max-age", "400"]);
    let all = case.entries(&[], "1024");
    let first = all.last().unwrap()["started"].as_str().unwrap().to_owned();
    let middle = all[5]["started"].as_str().unwrap().to_owned();
    let named = all[4]["id"].as_str().unwrap().to_owned();
    let day = |text: &str| text[..10].to_owned();
    for (filters, arguments, count) in [
        (vec![], json!({}), all.len()),
        (vec!["--path", "plans"], json!({"path": "plans"}), 5),
        (
            vec!["--outcome", "refused"],
            json!({"outcomes": ["refused"]}),
            1,
        ),
        (
            vec!["--outcome", "failed", "--outcome", "refused"],
            json!({"outcomes": ["failed", "refused"]}),
            1,
        ),
        (vec!["--record", &named], json!({"record": named}), 1),
        (vec!["--since", &middle], json!({"since": middle}), 6),
        (vec!["--until", &first], json!({"until": first}), 1),
        (
            vec!["--until", "2001-02-03"],
            json!({"until": "2001-02-03"}),
            0,
        ),
        (
            vec!["--since", &middle, "--path", "a.md", "--outcome", "refused"],
            json!({"since": middle, "path": "a.md", "outcomes": ["refused"]}),
            1,
        ),
    ] {
        let list = case.entries(&filters, "1024");
        assert_eq!(list.len(), count, "{filters:?}");
        for limit in ["1", "2", "5"] {
            assert_eq!(
                case.entries(&filters, limit),
                list,
                "{filters:?} by {limit}"
            );
        }
        let mut arguments = arguments;
        arguments["vault"] = notes();
        let tool = case.mcp("audit", arguments);
        assert_eq!(tool["entries"], json!(list), "{filters:?} over MCP");

        let args = [&["audit", "export", "--vault", "notes"], &filters[..]].concat();
        let out = case.cli(&args, 0);
        assert!(out.stderr.is_empty(), "{}", out.stderr_text());
        let (head, mut entries, _) = lines(&out.stdout_text());
        entries.reverse();
        assert_eq!(entries, list, "{filters:?} exported");
        assert_eq!(head["vault"], "notes");
        let file = case.fixture.sandbox.work_dir().join("audit.jsonl");
        let to = ["--output", "audit.jsonl", "--replace"];
        let said = case.cli(&[&args[..], &to].concat(), 0).stdout_text();
        assert!(
            said.contains(&format!("Exported {count} records")),
            "{said}"
        );
        let written = std::fs::read_to_string(&file).unwrap();
        assert_eq!(lines(&written).1.len(), count);
    }
    // A day is the host's own, and the answer says which instants that is.
    let args = [
        "audit",
        "export",
        "--vault",
        "notes",
        "--since",
        "2026-07-01",
        "--until",
    ];
    let out = case
        .cli(&[&args[..], &["2026-07-01"]].concat(), 0)
        .stdout_text();
    let selection = lines(&out).0["selection"].clone();
    assert_eq!(
        selection,
        json!({"since": "2026-07-01T04:00:00.000Z", "until": "2026-07-02T03:59:59.999Z"})
    );
    let out = case.cli(&[&args[..], &["2026-07-01T09:30+02:00"]].concat(), 0);
    assert_eq!(
        lines(&out.stdout_text()).0["selection"]["until"],
        "2026-07-01T07:30:00.000Z"
    );
    let today = case.entries(&["--since", &day(&first), "--until", "9999-01-01"], "1024");
    assert!(today.len() <= all.len());

    // What is no filter is refused before anything is asked.
    for args in [
        &["--since", "yesterday"][..],
        &["--outcome", "done"],
        &["--record", "abc"],
        &["--path", ""],
        &["--limit", "0"],
        &["--cursor", "x"],
        &["--history", &"a".repeat(32)],
    ] {
        let out = case.cli(&[&["audit", "--vault", "notes"], args].concat(), 2);
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    let unknown = case
        .cli(&["audit", "--history", &"a".repeat(32)], 21)
        .stderr_text();
    assert!(unknown.contains("norn audit archives"), "{unknown}");
    let (live, _) = case.history();
    let live = case.cli(&["audit", "--history", &live], 22).stderr_text();
    assert!(live.contains("--vault notes"), "{live}");
}

/// **An export that fails leaves nothing under its name, and the next one is
/// whole**: an existing file, a full disk, a closed pipe and a killed client.
/// None of it changes the history or holds a write back.
#[test]
fn a_failed_export_leaves_the_history_and_no_file() {
    let case = Case::new("audit-export-fails", &[("a.md", "0\n")]);
    case.json(&["vault", "set", "--vault", "notes", "--audit-detail", "full"]);
    // Text enough that an export has several parts.
    let long = "padding ".repeat(60_000);
    for round in 0..8 {
        case.write("long.md", &format!("{long}{round}\n"));
        let next = format!("{long}{round}+\n");
        let body = json!({"vault": notes(), "path": "long.md",
            "edits": [{"edit": "replace_body", "content": next}]});
        let answer = case.mcp("edit", body);
        assert_eq!(answer["report"]["outcome"], "written", "{answer}");
    }
    let work = case.fixture.sandbox.work_dir();
    let before = case.entries(&[], "1024");
    let names = || -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&work)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.contains("jsonl") || name.contains("partial"))
            .collect();
        names.sort();
        names
    };
    let export = ["audit", "export", "--vault", "notes"];
    let to_file = [&export[..], &["--output", "out.jsonl"]].concat();

    // A file that stands keeps what it holds.
    std::fs::write(work.join("out.jsonl"), "mine\n").unwrap();
    let refused = case.cli(&to_file, 2).stderr_text();
    assert!(refused.contains("--replace"), "{refused}");
    assert_eq!(std::fs::read(work.join("out.jsonl")).unwrap(), b"mine\n");
    std::fs::remove_file(work.join("out.jsonl")).unwrap();

    let shell = |script: &str| {
        let mut command = Command::new("sh");
        command
            .env_clear()
            .envs(case.fixture.sandbox.environment())
            .current_dir(&work)
            .args(["-c", script, "sh"])
            .arg(&case.fixture.binary)
            .args(["--port", &case.port.to_string()]);
        command
    };
    // No room for the file, and none where standard output goes.
    let limited = shell("trap '' XFSZ; ulimit -f 64; exec \"$@\"")
        .args(&to_file)
        .output()
        .unwrap();
    assert_eq!(limited.status.code(), Some(1), "{limited:?}");
    assert_eq!(names(), Vec::<String>::new());
    let full = shell("exec \"$@\" > /dev/full")
        .args(export)
        .output()
        .unwrap();
    assert_eq!(full.status.code(), Some(1));
    let told = String::from_utf8_lossy(&full.stderr);
    assert!(told.contains("The export is incomplete"), "{told}");
    let closed = shell("\"$@\" | head -c 100 > /dev/null; exec test \"$?\" -eq 0")
        .args(export)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(closed.stderr.is_empty(), "{closed:?}");

    // A client killed part-way, whose output is full and stops it.
    let mut child = shell("exec \"$@\"")
        .args(export)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut begun = [0; 4096];
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_exact(&mut begun).unwrap();
    let began = Instant::now();
    case.mcp("edit", edit("a.md", "0", "1"));
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "a write waited for an export"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    let mut rest = String::new();
    let _ = stdout.read_to_string(&mut rest);
    assert!(
        !rest.contains("\"type\":\"end\""),
        "a killed export was whole"
    );

    case.cli(&to_file, 0);
    assert_eq!(names(), ["out.jsonl"]);
    let (_, mut entries, _) = lines(&std::fs::read_to_string(work.join("out.jsonl")).unwrap());
    entries.reverse();
    assert_eq!(entries.len(), before.len() + 1);
    let ids = |entries: &[Value]| -> Vec<Value> {
        entries
            .iter()
            .map(|entry| entry["position"].clone())
            .collect()
    };
    assert_eq!(ids(&entries[1..]), ids(&before));
}

/// **A host that dies part-way fails the export**, which leaves no file, and
/// one begun again from the restarted host misses nothing and repeats nothing.
#[cfg(feature = "induced-failure")]
#[test]
fn a_host_that_dies_fails_the_export_and_the_next_one_is_whole() {
    let mut case = Case::new("audit-export-host-dies", &[("long.md", "0\n")]);
    case.json(&["vault", "set", "--vault", "notes", "--audit-detail", "full"]);
    let long = "padding ".repeat(150_000);
    for round in 0..4 {
        let body = json!({"vault": notes(), "path": "long.md",
            "edits": [{"edit": "replace_body", "content": format!("{long}{round}\n")}]});
        case.mcp("edit", body);
    }
    let before = case.entries(&[], "1024");
    case.stop();
    case.start(&[("NORN_AUDIT_STOP_AT", "exported-a-part")]);
    let args = [
        "audit",
        "export",
        "--vault",
        "notes",
        "--output",
        "out.jsonl",
    ];
    let out = norn_testkit::process::Run::new(&case.fixture.sandbox, &case.fixture.binary)
        .args(["--port", &case.port.to_string()])
        .args(args)
        .wait()
        .unwrap();
    assert_eq!(
        out.status,
        norn_testkit::process::RunStatus::Exited(24),
        "{}",
        out.stderr_text()
    );
    let work = case.fixture.sandbox.work_dir();
    let left = std::fs::read_dir(&work)
        .unwrap()
        .map(|entry| entry.unwrap().file_name());
    assert!(
        left.into_iter()
            .all(|name| !name.to_string_lossy().contains("jsonl"))
    );
    drop(case.served.take());
    case.start(&[]);
    case.cli(&args, 0);
    let (_, mut entries, _) = lines(&std::fs::read_to_string(work.join("out.jsonl")).unwrap());
    entries.reverse();
    let places = |entries: &[Value]| -> Vec<Value> {
        entries
            .iter()
            .map(|entry| entry["position"].clone())
            .collect()
    };
    assert_eq!(places(&entries), places(&before));
}

/// **A host killed inside a write leaves a pending record, which the next
/// write settles as unknown with what the files hold**, and no more is
/// claimed than that.
#[cfg(feature = "induced-failure")]
#[test]
fn a_killed_write_is_pending_then_unknown() {
    let mut case = Case::new("audit-killed", &[("a.md", "one\n"), ("b.md", "one\n")]);
    case.mcp("edit", edit("a.md", "one", "first"));
    case.stop();
    let hits = case.fixture.sandbox.work_dir().join("hits");
    std::fs::write(&hits, "").unwrap();
    let hits = hits.to_str().unwrap().to_owned();
    case.start(&[
        ("NORN_FS_ARMED_STAGES", "swap@2=ends"),
        ("NORN_FS_ARM_HITS", &hits),
    ]);
    let plan = replacing(&["a.md", "b.md"], "e", "E");
    let mut plan = plan;
    plan["plan"]["operations"][0]["fields"]["old_str"] = "first".into();
    plan["plan"]["operations"][0]["fields"]["new_str"] = "second".into();
    let plan = plan.to_string();
    let saved = case.fixture.sandbox.work_dir().join("plan.json");
    let document: Value = serde_json::from_str(&plan).unwrap();
    std::fs::write(&saved, document["plan"].to_string()).unwrap();
    let out = norn_testkit::process::Run::new(&case.fixture.sandbox, &case.fixture.binary)
        .args(["--port", &case.port.to_string()])
        .args(["apply", saved.to_str().unwrap(), "--yes"])
        .wait()
        .unwrap();
    assert_ne!(out.status, norn_testkit::process::RunStatus::Exited(0));
    drop(case.served.take());
    case.start(&[]);
    let pending = case.last();
    assert_eq!(pending["outcome"], "pending", "{pending}");
    assert!(pending.get("ended").is_none() && pending["targets"][0].get("result").is_none());
    assert_eq!(
        case.entries(&["--outcome", "pending"], "10"),
        std::slice::from_ref(&pending)
    );

    case.write("later.md", "x\n");
    case.mcp("edit", edit("later.md", "x", "y"));
    let settled = case.entries(&["--outcome", "unknown"], "10").remove(0);
    assert_eq!(settled["id"], pending["id"]);
    assert!(
        settled["settled"].is_string() && settled.get("ended").is_none(),
        "{settled}"
    );
    for target in settled["targets"].as_array().unwrap() {
        assert_eq!(target["result"], "unknown", "{settled}");
        let held = case.hash(target["path"].as_str().unwrap()).unwrap();
        let expected = match target["observed"].as_str().unwrap() {
            "planned" => &target["after_hash"],
            "earlier" => &target["before_hash"],
            other => panic!("{other}: {settled}"),
        };
        assert_eq!(*expected, held, "{settled}");
    }
    let words = case
        .cli(&["audit", "--vault", "notes", "--outcome", "unknown"], 0)
        .stdout_text();
    assert!(
        words.contains("The host stopped before it saved the outcome"),
        "{words}"
    );
}

/// **The log of one vault's history beside another's is refused by everything
/// that meets it, in the words of the contract**: the reproduction of a mistake
/// with a backup, after a host that was killed. Putting the right log back and
/// recovering ends it, and no file was changed until then.
#[test]
fn another_vaults_log_is_refused_until_the_right_one_is_back() {
    let mut case = Case::new("audit-mixed", &[("a.md", "0\n")]);
    let work = a_vault(&case.fixture, "work");
    case.register("work", &work);
    let history = |case: &Case, vault: &str| {
        let status = case.json(&["vault", "status", "--vault", vault]);
        let id = status["status"]["audit"]["history"]
            .as_str()
            .unwrap()
            .to_owned();
        let file = case
            .fixture
            .dirs()
            .audit_dir()
            .join(&id)
            .join("history.sqlite3");
        (id, file)
    };
    let log = |file: &Path| file.with_file_name("history.sqlite3-wal");
    case.mcp("edit", edit("a.md", "0", "1"));
    let mut other = edit("beta.md", "beta", "gamma");
    other["vault"] = address("work");
    case.mcp("edit", other);
    // Folded in once, so that each log holds the last change alone.
    case.stop();
    case.start(&[]);
    case.mcp("edit", edit("a.md", "1", "2"));
    let mut other = edit("beta.md", "gamma", "delta");
    other["vault"] = address("work");
    case.mcp("edit", other);
    let ((_, own), (other, others)) = (history(&case, "notes"), history(&case, "work"));
    case.kill();

    let right = std::fs::read(log(&own)).unwrap();
    std::fs::copy(log(&others), log(&own)).unwrap();
    let files = || {
        [
            std::fs::read(&own).unwrap(),
            std::fs::read(log(&own)).unwrap(),
        ]
    };
    let mixed = files();
    let check = |case: &Case, exit| {
        let out = norn_testkit::process::Run::new(&case.fixture.sandbox, &case.fixture.binary)
            .args(["serve", "--check"])
            .wait()
            .unwrap();
        let expected = norn_testkit::process::RunStatus::Exited(exit);
        assert_eq!(out.status, expected, "{}", out.stdout_text());
        out.stdout_text()
    };
    let says_why = |told: &str| {
        assert!(
            told.contains("the `-wal` file beside its database file"),
            "{told}"
        );
        assert!(told.contains(&other), "{told}");
    };
    says_why(&check(&case, 9));
    case.start(&[]);
    says_why(&case.cli(&["doctor"], 0).stdout_text());
    let recover = ["doctor", "--recover-audit", "--vault", "notes"];
    let told = case.cli(&recover, 25).stderr_text();
    says_why(&told);
    assert!(
        told.contains("put a backup") && told.contains("--start-new"),
        "{told}"
    );
    for args in [
        &["set", "a.md", "--set", "x=1", "--vault", "notes", "--yes"][..],
        &["audit", "--vault", "notes"],
        &["audit", "export", "--vault", "notes"],
    ] {
        let out = case.cli(args, 25);
        says_why(&out.stderr_text());
    }
    says_why(&case.cli(&["doctor"], 0).stdout_text());
    assert!(files() == mixed, "a refusal changed a file");
    assert_eq!(std::fs::read(case.root.join("a.md")).unwrap(), b"2\n");

    case.stop();
    assert!(files() == mixed, "a stop changed a file");
    std::fs::write(log(&own), right).unwrap();
    case.start(&[]);
    case.cli(&recover, 0);
    let entries = case.entries(&[], "10");
    assert_eq!(entries.len(), 3, "{entries:?}");
    assert!(
        entries[1..]
            .iter()
            .all(|entry| entry["targets"][0]["path"] == "a.md")
    );
    case.mcp("edit", edit("a.md", "2", "3"));
    check(&case, 0);
}

/// **`metadata` shows no text of a note anywhere**: not in the store, a list,
/// one record, MCP, an export, an error or the log. **`full` shows it where a
/// record is named and in an export**, and nowhere else.
#[test]
fn private_text_is_only_where_the_contract_says() {
    const VALUE: &str = "zanzibar-value";
    const BODY: &str = "quixotic-body";
    const SCHEMA: &str = "umbrella-schema";
    let private = [VALUE, BODY, SCHEMA];
    let mut case = Case::new(
        "audit-private",
        &[("a.md", "---\nstatus: open\n---\nbody\n")],
    );
    let outside = case.fixture.sandbox.work_dir().join("elsewhere/rules.yaml");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::write(&outside, format!("version: 1\n# {SCHEMA}\nrules: {{}}\n")).unwrap();
    case.json(&[
        "vault",
        "set",
        "--vault",
        "notes",
        "--schema",
        outside.to_str().unwrap(),
    ]);
    let change = |case: &Case, old: &str| {
        let field = format!("status={VALUE}");
        case.cli(
            &["set", "a.md", "--set", &field, "--yes", "--vault", "notes"],
            0,
        );
        case.mcp("edit", edit("a.md", old, BODY));
        case.refused("a.md", BODY);
    };
    let answers = |case: &Case| -> BTreeMap<&'static str, String> {
        let vault = ["--vault", "notes"];
        let mut shown = BTreeMap::new();
        let list = case.json(&[&["audit"], &vault[..]].concat());
        shown.insert("list", list.to_string());
        let words = case
            .cli(&[&["audit"], &vault[..]].concat(), 0)
            .stdout_text();
        shown.insert("list in words", words);
        shown.insert(
            "tool list",
            case.mcp("audit", json!({"vault": notes()})).to_string(),
        );
        let (mut records, mut tools) = (String::new(), String::new());
        for entry in list["entries"].as_array().unwrap() {
            if let Some(id) = entry["id"].as_str() {
                let args = [&["audit", "--record", id], &vault[..]].concat();
                records.push_str(&case.cli(&args, 0).stdout_text());
                tools.push_str(
                    &case
                        .mcp("audit", json!({"vault": notes(), "record": id}))
                        .to_string(),
                );
            }
        }
        shown.insert("records", records);
        shown.insert("tool records", tools);
        let export = case.cli(&[&["audit", "export"], &vault[..]].concat(), 0);
        shown.insert("export", export.stdout_text());
        let (_, directory) = case.history();
        let stored: Vec<u8> = std::fs::read_dir(directory)
            .unwrap()
            .flat_map(|file| std::fs::read(file.unwrap().path()).unwrap())
            .collect();
        shown.insert("store", String::from_utf8_lossy(&stored).into_owned());
        shown
    };
    change(&case, "body");
    let (_, directory) = case.history();
    for (place, shown) in answers(&case) {
        for text in private {
            assert!(!shown.contains(text), "{text} in {place}: {shown}");
        }
    }
    let list = case.entries(&[], "1024");
    assert!(
        list.iter().all(|entry| entry["holds_text"] != true),
        "{list:?}"
    );
    // A history that refuses says so without quoting a note.
    let chmod = |mode| {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    chmod(0o755);
    let told = case.cli(&["audit", "--vault", "notes"], 25).stderr_text();
    let exported = case.cli(&["audit", "export", "--vault", "notes"], 25);
    assert!(
        exported.stdout.is_empty() && told.contains("mode 0700"),
        "{told}"
    );
    assert!(private.iter().all(|text| !told.contains(text)), "{told}");
    chmod(0o700);

    case.json(&["vault", "set", "--vault", "notes", "--audit-detail", "full"]);
    case.write("a.md", "---\nstatus: open\n---\nother\n");
    change(&case, "other");
    for (place, shown) in answers(&case) {
        let held = matches!(place, "records" | "tool records" | "export" | "store");
        for text in [VALUE, BODY] {
            assert_eq!(shown.contains(text), held, "{text} in {place}");
        }
        assert!(
            !shown.contains(SCHEMA),
            "an unchanged schema's text is in {place}"
        );
    }
    let log = case.stop().join("\n");
    assert!(private.iter().all(|text| !log.contains(text)), "{log}");
}

/// **A history says the same after a restart, a rebuild and an
/// unregistration**, as the vault's and then as the archive, and a vault that
/// takes the name sees nothing of it.
#[test]
fn a_history_outlives_its_index_its_host_and_its_vaults_name() {
    let mut case = Case::new("audit-outlives", &[("a.md", "0\n")]);
    let other = a_vault(&case.fixture, "other");
    case.register("other", &other);
    for round in 0..4 {
        case.mcp(
            "edit",
            edit("a.md", &round.to_string(), &(round + 1).to_string()),
        );
    }
    let mut body = edit("beta.md", "beta", "gamma");
    body["vault"] = address("other");
    case.mcp("edit", body);
    let before = case.entries(&[], "2");
    assert_eq!(before.len(), 4);
    let others = case.json(&["audit", "--vault", "other"]);
    assert_eq!(others["entries"].as_array().unwrap().len(), 1);
    assert_eq!(others["entries"][0]["targets"][0]["path"], "beta.md");

    case.stop();
    case.start(&[]);
    assert_eq!(case.entries(&[], "3"), before);
    case.cli(&["vault", "rebuild", "--vault", "notes"], 0);
    // The history needs no index, so it answers while that is built.
    assert_eq!(case.entries(&[], "3"), before);
    support::eventually("the rebuilt vault to let go", || {
        case.mcp("edit", edit("a.md", "4", "5"))["report"]["outcome"] == "written"
    });
    let before = case.entries(&[], "1024");

    let (history, _) = case.history();
    let mut left = Value::Null;
    support::eventually("the vault to be unregistered", || {
        let body = json!({"name": "notes", "keep_state": false});
        let gone = Verb::VaultUnregister;
        let reply = call::<UnregisterParams>(case.port, &case.bearer, gone, &body);
        left = json_of(&reply);
        reply.status == 200
    });
    assert_eq!(left["archived"]["history"], history);
    let archived = case.entries(&["--history", &history], "3");
    assert_eq!(archived, before);
    case.register("notes", &case.root);
    assert_eq!(case.entries(&[], "10"), Vec::<Value>::new());
    case.mcp("edit", edit("a.md", "5", "6"));
    let new = case.entries(&[], "10");
    assert_eq!((new.len(), &new[0]["position"]), (1, &json!(1)));
    assert_eq!(case.entries(&["--history", &history], "10"), before);
    let out = case.cli(&["audit", "export", "--history", &history], 0);
    let (head, entries, _) = lines(&out.stdout_text());
    assert_eq!(
        (&head["archived"], entries.len()),
        (&json!(true), before.len())
    );

    // Gone for good, for a reader too.
    let refused = case.cli(&["audit", "purge", &history, "--format", "json"], 22);
    let refused: Value = serde_json::from_slice(&refused.stderr).unwrap();
    let token = refused["error"]["detail"]["refused"]["approval"]
        .as_str()
        .unwrap()
        .to_owned();
    case.cli(&["audit", "purge", &history, "--approve", &token], 0);
    case.cli(&["audit", "--history", &history], 21);
    case.cli(&["audit", "export", "--history", &history], 21);
    assert_eq!(case.entries(&[], "10"), new);
}

/// **A gap is never hidden**: after a new history starts, every query and
/// export of the vault shows it, whatever else they select.
#[test]
fn a_gap_is_visible_in_every_selection() {
    let mut case = Case::new("audit-gap", &[("a.md", "0\n")]);
    case.mcp("edit", edit("a.md", "0", "1"));
    let (earlier, directory) = case.history();
    case.stop();
    std::fs::remove_dir_all(&directory).unwrap();
    case.start(&[]);
    let refused = case.cli(&["audit", "--vault", "notes"], 25).stderr_text();
    assert!(refused.contains("--recover-audit"), "{refused}");
    let start = [
        "doctor",
        "--recover-audit",
        "--vault",
        "notes",
        "--start-new",
    ];
    let shown = case.cli(&[&start[..], &["--format", "json"]].concat(), 22);
    let shown: Value = serde_json::from_slice(&shown.stderr).unwrap();
    let token = shown["error"]["detail"]["refused"]["approval"]
        .as_str()
        .unwrap()
        .to_owned();
    case.cli(&[&start[..], &["--approve", &token]].concat(), 0);
    case.mcp("edit", edit("a.md", "1", "2"));
    for filters in [
        &[][..],
        &["--path", "nowhere.md"],
        &["--outcome", "failed"],
        &["--record", &"0".repeat(32)],
    ] {
        let found = case.entries(filters, "10");
        let gap = found.last().unwrap();
        assert_eq!(
            (&gap["type"], &gap["mark"]),
            (&"mark".into(), &"gap".into()),
            "{filters:?}"
        );
        assert_eq!(gap["facts"]["earlier"], earlier);
        let args = [&["audit", "export", "--vault", "notes"], filters].concat();
        let exported = lines(&case.cli(&args, 0).stdout_text()).1;
        assert_eq!(exported[0], *gap, "{filters:?}");
        assert_eq!(found.len(), if filters.is_empty() { 2 } else { 1 });
    }
    assert!(case.entries(&["--until", "2001-01-01"], "10").is_empty());
    let args = ["audit", "--vault", "notes", "--until", "2001-01-01"];
    assert_eq!(case.cli(&args, 0).stdout_text(), "0 records\n");
    let words = case.cli(&["audit", "--vault", "notes"], 0).stdout_text();
    assert!(
        words.contains("mark   gap\nat     ")
            && words.contains("\nfacts  Gap: this history took the place of")
            && words.ends_with("\n\n2 records\n"),
        "{words}"
    );
}

/// **An export writes nothing where only Norn writes**: not over a note or
/// beside one, through a link or not, and not over the history itself.
/// `--replace` approves neither. What passes through a vault and ends outside
/// it is written.
#[test]
fn an_export_goes_to_no_vault_and_none_of_norns_files() {
    let case = Case::new("audit-export-place", &[("folder/a.md", "old\n")]);
    case.mcp("edit", edit("folder/a.md", "old", "new"));
    let work = case.fixture.sandbox.work_dir();
    std::os::unix::fs::symlink(case.root.join("folder"), work.join("link")).unwrap();
    let (_, history) = case.history();
    let everything = |folder: &Path| -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect();
        files.sort();
        files
    };
    let folder = case.root.join("folder");
    let before = (everything(&folder), everything(&history));
    let out = |to: &Path| to.to_str().unwrap().to_owned();
    for (to, whose) in [
        (out(&folder.join("a.md")), "in the vault notes"),
        (out(&folder.join("new.jsonl")), "in the vault notes"),
        (out(&work.join("link/a.md")), "in the vault notes"),
        (out(&history.join("history.sqlite3")), "Norn's own files"),
        (
            out(&case.fixture.dirs().config_dir().join("audit.jsonl")),
            "Norn's own files",
        ),
    ] {
        let args = [
            "audit",
            "export",
            "--vault",
            "notes",
            "--replace",
            "--output",
            &to,
        ];
        let refused = case.cli(&args, 2).stderr_text();
        assert!(refused.contains(whose), "{to}: {refused}");
    }
    assert!((everything(&folder), everything(&history)) == before);
    let through = out(&folder.join("../../through.jsonl"));
    case.cli(
        &["audit", "export", "--vault", "notes", "--output", &through],
        0,
    );
    let written = case.root.parent().unwrap().join("through.jsonl");
    lines(&std::fs::read_to_string(written).unwrap());
}

/// **An export is written where the host was asked about**, though the link it
/// was named through leads into a vault by the time of the answer.
#[cfg(feature = "induced-failure")]
#[test]
fn an_export_is_written_to_the_folder_that_was_checked() {
    use std::io::Write;
    let mut case = Case::new("audit-export-link", &[("a.md", "one\n")]);
    case.mcp("edit", edit("a.md", "one", "two"));
    case.stop();
    let gate = support::bind_unissued();
    gate.set_nonblocking(true).unwrap();
    let port = gate.local_addr().unwrap().port().to_string();
    case.start(&[("NORN_TEST_RESOLVED_PORT", &port)]);
    let work = case.fixture.sandbox.work_dir();
    let (elsewhere, link) = (work.join("elsewhere"), work.join("link"));
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let output = link.join("a.md");
    let output = output.to_str().unwrap();
    let (fixture, port) = (&case.fixture, case.port);
    let said = std::thread::scope(|scope| {
        let export = scope.spawn(|| {
            let to = ["--replace", "--output", output];
            let args = [&["audit", "export", "--vault", "notes"][..], &to].concat();
            cli(fixture, port, &args, 0).stdout_text()
        });
        let mut resolving = None;
        support::eventually("the host to resolve the folder", || {
            resolving = gate.accept().ok();
            resolving.is_some()
        });
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&case.root, &link).unwrap();
        resolving.unwrap().0.write_all(&[1]).unwrap();
        export.join().unwrap()
    });
    assert!(said.contains(output), "it is named as it was typed: {said}");
    let note = std::fs::read_to_string(case.root.join("a.md")).unwrap();
    assert_eq!(note, "two\n");
    lines(&std::fs::read_to_string(elsewhere.join("a.md")).unwrap());
}
