//! The norn skill and the CLI guide held to the shipped command graph.
//!
//! The graph is read from the binary's own help (`support::cli_graph`), the
//! served verbs from the wire registry. A document that teaches a command
//! line the grammar rejects, names a command the graph lacks or omits one it
//! has fails here, naming the file and line.
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::Duration;

use super::*;
use crate::support::cli_graph::{self, Example, Graph, expected_cli_paths};

const SKILL: &str = "skills/norn/SKILL.md";
const GUIDE: &str = "docs/cli.md";

/// The root help's order of commands: the contract's job grouping. Read,
/// change documents, set up and diagnose, registrations, host and bridge,
/// credentials.
const ROOT_ORDER: [&str; 25] = [
    "find",
    "search",
    "get",
    "count",
    "validate",
    "describe",
    "new",
    "set",
    "edit",
    "move",
    "delete",
    "rewrite-wikilink",
    "repair",
    "apply",
    "init",
    "doctor",
    "vault",
    "serve",
    "service",
    "mcp",
    "token",
    "completions",
    "manpage",
    "install",
    "self-update",
];

/// A file of this repository, by its path from the root.
fn repo_file(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// What a finished `norn` run left.
struct Finished {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// `norn args` in the fixture's sandbox with `stdin` piped in, bounded.
fn run_with_stdin(fixture: &Fixture, args: &[String], stdin: &str) -> Finished {
    let mut child = Command::new(&fixture.binary)
        .args(args)
        .env_clear()
        .envs(fixture.sandbox.environment())
        .current_dir(fixture.sandbox.work_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("starting norn");
    let pid = child.id();
    let mut input = child.stdin.take().unwrap();
    let _ = input.write_all(stdin.as_bytes());
    drop(input);
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let _ = sender.send(child.wait_with_output());
    });
    match receiver.recv_timeout(Duration::from_secs(90)) {
        Ok(Ok(output)) => Finished {
            code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        other => {
            let _ = Command::new("kill").arg(pid.to_string()).status();
            panic!(
                "norn {args:?} did not finish: {:?}",
                other.map(|r| r.is_ok())
            );
        }
    }
}

/// The command of `words` that a parse-only run must not run: `serve`, the
/// host itself, a `service` command, which runs or installs one, `install`,
/// which needs a release to install, or `self-update`, which needs a release
/// origin and a managed copy.
fn unrun_command(words: &[String]) -> Option<&'static str> {
    ["serve", "service", "install", "self-update"]
        .into_iter()
        .find(|command| words.iter().any(|word| word == command))
}

/// The words an example runs with. A `~/` path is under the sandbox's work
/// directory, and any `--port` it names is replaced by `port`.
fn words_of(fixture: &Fixture, example: &Example, port: &str) -> Vec<String> {
    let work = fixture.sandbox.work_dir();
    let mut words = vec!["--port".to_owned(), port.to_owned()];
    let mut args = example.args.iter();
    while let Some(word) = args.next() {
        if word == "--port" {
            args.next();
            continue;
        }
        words.push(match word.strip_prefix("~/") {
            Some(rest) => work.join(rest).to_string_lossy().into_owned(),
            None => word.clone(),
        });
    }
    words
}

/// The files the documents' examples read, and the directories they name,
/// under the sandbox's work directory.
fn arrange_files(fixture: &Fixture) {
    let work = fixture.sandbox.work_dir();
    for directory in ["notes", "notes-dir", "scratch"] {
        std::fs::create_dir_all(work.join(directory)).unwrap();
    }
    let plan = r#"{"plan":"operations","vault":{"by":"name","name":"notes"},"operations":[]}"#;
    std::fs::write(work.join("plan.json"), plan).unwrap();
    for file in ["update.txt", "capture.txt"] {
        std::fs::write(work.join(file), "text\n").unwrap();
    }
}

/// Run `example` as far as the grammar: against a port nothing listens on,
/// so no host answers. A line the grammar rejects exits 2 before any
/// connection; a `serve`, `service` or `install` line gets `--vault`, which none
/// declares, so the grammar refuses it after reading the rest and nothing
/// starts or is installed.
fn parse_only(fixture: &Fixture, example: &Example, port: &str) -> Finished {
    let mut words = words_of(fixture, example, port);
    if unrun_command(&words).is_some() {
        words.extend(["--vault".to_owned(), "parse-only".to_owned()]);
    }
    run_with_stdin(fixture, &words, &stdin_of(fixture, example))
}

/// What the example reads on stdin: the file its `<` names, else some text.
fn stdin_of(fixture: &Fixture, example: &Example) -> String {
    example.stdin_file.as_ref().map_or_else(
        || "text\n".to_owned(),
        |file| std::fs::read_to_string(fixture.sandbox.work_dir().join(file)).unwrap(),
    )
}

fn example_of(args: &[&str]) -> Example {
    Example {
        line: 0,
        args: args.iter().map(ToString::to_string).collect(),
        text: args.join(" "),
        stdin_file: None,
        stdout_file: None,
        piped: false,
    }
}

/// **The documents' examples are the grammar's.** Every `norn …` line in the
/// skill's and the guide's `sh` fences — pipelines and redirections reduced
/// to the `norn` end — runs against a port nothing listens on, with the
/// aliases the document's own TOML defines. An unknown command, an unknown
/// option or a malformed value exits 2 before any connection, and fails here
/// naming the file and line. The first two checks show the detector can fail:
/// a made-up option and a made-up command are each caught.
#[test]
fn every_command_line_in_the_skill_and_the_guide_parses_against_the_grammar() {
    let fixture = Fixture::new("skill-parse");
    let port = free_port().to_string();
    for wrong in [
        &["describe", "--no-such-option", "x"][..],
        &["no-such-command"][..],
        &["find", "--where", "status=[]"][..],
    ] {
        let found = parse_only(&fixture, &example_of(wrong), &port);
        assert_eq!(found.code, Some(2), "{wrong:?}: {}", found.stderr);
    }
    for (file, at_least) in [(SKILL, 40), (GUIDE, 30)] {
        let text = repo_file(file);
        arrange_files(&fixture);
        fixture.write_settings(&cli_graph::toml_fences(&text));
        let examples = cli_graph::examples(&text);
        assert!(
            examples.len() >= at_least,
            "{file}: found only {} command lines",
            examples.len()
        );
        for example in &examples {
            let found = parse_only(&fixture, example, &port);
            // `serve`, `service` and `install` end with `--vault`, which none
            // declares: the grammar reports the first fault in word order, so
            // the refusal of `--vault` means every earlier word parsed.
            let accepted = if let Some(command) = unrun_command(&example.args) {
                found.code == Some(2)
                    && (found.stderr.contains("Unknown option \"--vault\"")
                        || found.stderr.contains(r#"Unknown option \"--vault\""#))
                    && found.stderr.contains(command)
                    && found.stderr.contains(" takes no --vault.")
            } else {
                found.code != Some(2)
            };
            assert!(
                accepted,
                "{file}:{}: the grammar rejects `{}`\nexit {:?}: {}",
                example.line, example.text, found.code, found.stderr
            );
        }
    }
}

/// The first column of the skill's command table, in order.
fn table_commands(skill: &str) -> Vec<String> {
    skill
        .lines()
        .skip_while(|line| *line != "## Commands")
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|rest| rest.split_once('`').map(|(name, _)| name.to_owned()))
        .collect()
}

/// **The skill covers exactly the command set.** The commands the binary
/// declares are the commands the wire registry serves plus the ones that run
/// locally, whatever their number; the root help lists every one of them (a group by its name) in the
/// contract's job order and nothing else; the skill's table names each once
/// and no other; and every command has at least one example in the skill.
#[test]
fn the_skill_and_the_root_help_name_exactly_the_commands_the_graph_declares() {
    let fixture = Fixture::new("skill-command-set");
    let graph = Graph::read(&fixture);
    let expected = expected_cli_paths();
    assert_eq!(graph.paths(), expected, "the graph and the registry differ");

    assert_eq!(
        graph.root_order, ROOT_ORDER,
        "the root help lists commands in the contract's job order"
    );

    let skill = repo_file(SKILL);
    let mut documented = table_commands(&skill);
    let listed = documented.len();
    documented.sort();
    documented.dedup();
    assert_eq!(documented.len(), listed, "a command is tabled twice");
    assert_eq!(documented, expected, "the skill's command table");

    let taught: BTreeSet<String> = cli_graph::examples(&skill)
        .iter()
        .filter_map(|example| cli_graph::command_path(&example.args, &graph))
        .collect();
    for path in &expected {
        assert!(
            taught.contains(path),
            "the skill has no example of `{path}`"
        );
    }

    assert!(
        cli_graph::examples(&skill).iter().any(|example| {
            example
                .args
                .windows(2)
                .any(|pair| pair == ["--type", "note"])
        }),
        "teach field equality in a runnable example"
    );

    // Terms from the tool this one replaced stay out of the skill.
    for stale in [
        "--fields",
        "norn config",
        "norn cache",
        "norn audit",
        "--paths",
    ] {
        assert!(!skill.contains(stale), "the skill teaches `{stale}`");
    }
}

/// The vault the skill's examples are written against: the documents, fields,
/// headings and links its first example of each command names.
fn skill_vault(root: &Path) {
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "projects/plan.md",
        "---\ntype: note\nstatus: draft\nproject: apollo\ntags: [work]\ndue: 2026-03-01\n---\n\
         # Plan\n\n## Next steps\n\nShip the release plan. See [[retro]] and [[old-plan]].\n",
    );
    write("projects/current.md", "# Current\n\nThe live plan.\n");
    write("obsolete.md", "# Obsolete\n\nReplaced.\n");
    write(
        "retro.md",
        "---\ntype: note\nstatus: done\n---\n# Retro\n\nLooks back at [[projects/plan]] and [[obsolete]].\n",
    );
}

/// The commands the representative run walks, in an order that lets each
/// example meet the state it assumes: a vault is registered before it is
/// read, and nothing is unregistered or revoked before its use. `serve` is
/// the host every one of them runs against.
const RUN_ORDER: [&str; 31] = [
    "vault register",
    "vault set",
    "find",
    "search",
    "get",
    "count",
    "validate",
    "describe",
    "new",
    "set",
    "edit",
    "move",
    "delete",
    "rewrite-wikilink",
    "repair",
    "apply",
    "init",
    "doctor",
    "vault list",
    "vault resolve",
    "vault status",
    "vault reload",
    "vault rebuild",
    "vault migrate",
    "token add",
    "token list",
    "token revoke",
    "mcp",
    "completions",
    "manpage",
    "vault unregister",
];

/// **A skill example of every command works on a disposable host.** The
/// first example the skill gives for each command (but `serve`, which is the
/// host itself, started by the fixture, and the `service` commands, whose
/// examples the service suite runs in a session with no host of its own)
/// runs against a real host, in the
/// order the examples assume, over a vault arranged to match them. Each
/// exits 0, and because the skill teaches a preview first, no document in
/// the vault changes.
#[test]
fn a_representative_skill_example_of_each_command_runs_on_a_disposable_host() {
    let (fixture, served, port, bearer) = host("skill-run", "");
    let work = fixture.sandbox.work_dir();
    let notes = work.join("notes");
    skill_vault(&notes);
    let scratch = work.join("scratch");
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(scratch.join("one.md"), "# One\n").unwrap();
    assert_eq!(register(port, &bearer, "scratch", &scratch).status, 200);

    let graph = Graph::read(&fixture);
    let services = graph
        .paths()
        .iter()
        .filter(|path| path.starts_with("service "))
        .count();
    assert_eq!(services, 6);
    assert_eq!(
        RUN_ORDER.len() + 3 + services,
        graph.commands.len(),
        "every command but serve, install, self-update and the service commands is walked"
    );
    let examples = cli_graph::examples(&repo_file(SKILL));
    let before = |path: &str| std::fs::read(notes.join(path)).unwrap();
    let (plan_before, retro_before) = (before("projects/plan.md"), before("retro.md"));

    for path in RUN_ORDER {
        let example = examples
            .iter()
            .find(|example| cli_graph::command_path(&example.args, &graph).as_deref() == Some(path))
            .unwrap_or_else(|| panic!("the skill has no example of `{path}`"));
        let words = words_of(&fixture, example, &port.to_string());
        let found = run_with_stdin(&fixture, &words, &stdin_of(&fixture, example));
        assert_eq!(
            found.code,
            Some(0),
            "{SKILL}:{}: `{}`\nstdout: {}\nstderr: {}",
            example.line,
            example.text,
            found.stdout,
            found.stderr
        );
        // A saved JSON preview feeds the plan recipe; a generated file the
        // skill redirects to a user's home is not written into the sandbox.
        if let Some(file) = example
            .stdout_file
            .as_ref()
            .filter(|file| file.ends_with(".json"))
        {
            std::fs::write(work.join(file), &found.stdout).unwrap();
            // The recipe's next step: `report.plan` of the saved preview,
            // kept intact as `plan.json`.
            let saved: Value = serde_json::from_str(&found.stdout).unwrap();
            assert_eq!(saved["report"]["outcome"], "previewed", "{saved}");
            std::fs::write(
                work.join("plan.json"),
                serde_json::to_vec(&saved["report"]["plan"]).unwrap(),
            )
            .unwrap();
        }
    }
    assert_eq!(before("projects/plan.md"), plan_before);
    assert_eq!(before("retro.md"), retro_before);
    assert!(notes.join("obsolete.md").exists() && !notes.join("projects/ideas.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}
