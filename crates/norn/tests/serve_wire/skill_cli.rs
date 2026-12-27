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

const GUIDE: &str = "docs/cli.md";

/// The root help's order of commands: the contract's job grouping. Read,
/// change documents, set up and diagnose, registrations, host and bridge,
/// credentials.
const ROOT_ORDER: [&str; 27] = [
    "find",
    "search",
    "get",
    "cat",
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
    "audit",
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
    for file in ["plan.json", "operations.yaml"] {
        std::fs::write(work.join(file), plan).unwrap();
    }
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
    let skill = cli_graph::installed_skill(&fixture);
    let guide = [(GUIDE.to_owned(), repo_file(GUIDE))];
    for (files, minimum) in [(skill.as_slice(), 40), (guide.as_slice(), 30)] {
        let count: usize = files
            .iter()
            .map(|(_, text)| cli_graph::examples(text).len())
            .sum();
        assert!(
            count >= minimum,
            "{}: found only {count} command lines",
            files[0].0
        );
    }
    arrange_files(&fixture);
    for (file, text) in skill.iter().chain(&guide) {
        fixture.write_settings(&cli_graph::toml_fences(text));
        let examples = cli_graph::examples(text);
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

/// The index is distributed across the guides. Backticks in headings
/// identify the commands that guide owns, once each across the tree.
fn indexed_commands(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| line.starts_with('#'))
        .flat_map(|line| line.split('`').skip(1).step_by(2))
}

/// **The skill covers exactly the command set.** The commands the binary
/// declares are the commands the wire registry serves plus the ones that run
/// locally, whatever their number; the root help lists every one of them (a group by its name) in the
/// contract's job order and nothing else; the skill's headings name each once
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

    let skill = cli_graph::installed_skill(&fixture);
    let mut documented: Vec<_> = skill
        .iter()
        .flat_map(|(_, text)| indexed_commands(text))
        .collect();
    let listed = documented.len();
    documented.sort();
    documented.dedup();
    assert_eq!(documented.len(), listed, "a command is indexed twice");
    assert_eq!(documented, expected, "the skill's command headings");

    let examples: Vec<_> = skill
        .iter()
        .flat_map(|(_, text)| cli_graph::examples(text))
        .collect();
    let taught: BTreeSet<String> = examples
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
        examples.iter().any(|example| {
            example
                .args
                .windows(2)
                .any(|pair| pair == ["--type", "note"])
        }),
        "teach field equality in a runnable example"
    );

    // Terms from the tool this one replaced stay out of the skill.
    for stale in ["--fields", "norn config", "norn cache", "--paths"] {
        assert!(
            !skill.iter().any(|(_, text)| text.contains(stale)),
            "the skill teaches `{stale}`"
        );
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
const RUN_ORDER: [&str; 35] = [
    "vault register",
    "vault set",
    "find",
    "search",
    "get",
    "cat",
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
    "audit",
    "audit export",
    "vault unregister",
    "audit archives",
];

/// **A skill example of every command works on a disposable host.** The
/// first example the skill gives for each command (but `serve`, which is the
/// host itself, started by the fixture, `audit purge`, which is refused until
/// a person approves it and is run by its own suite, and the `service` commands, whose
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
        RUN_ORDER.len() + 4 + services,
        graph.commands.len(),
        "every command but serve, audit purge, install, self-update and the service commands is \
         walked"
    );
    let skill = cli_graph::installed_skill(&fixture);
    let examples: Vec<_> = skill
        .iter()
        .flat_map(|(file, text)| {
            cli_graph::examples(text)
                .into_iter()
                .map(move |example| (file, example))
        })
        .collect();
    let before = |path: &str| std::fs::read(notes.join(path)).unwrap();
    let (plan_before, retro_before) = (before("projects/plan.md"), before("retro.md"));

    for path in RUN_ORDER {
        let (file, example) = examples
            .iter()
            .find(|(_, example)| {
                cli_graph::command_path(&example.args, &graph).as_deref() == Some(path)
            })
            .unwrap_or_else(|| panic!("the skill has no example of `{path}`"));
        let words = words_of(&fixture, example, &port.to_string());
        let found = run_with_stdin(&fixture, &words, &stdin_of(&fixture, example));
        assert_eq!(
            found.code,
            Some(0),
            "{file}:{}: `{}`\nstdout: {}\nstderr: {}",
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

/// Every shared job with static inputs has a paired, typed tool example.
/// Applying a reviewed plan requires the actual preview, never a sample plan.
#[test]
fn paired_examples_match_their_commands_and_advertised_input_schemas() {
    let fixture = Fixture::new("skill-pairs");
    let graph = Graph::read(&fixture);
    let tools = norn_mcp::ToolList::derive(Verb::ALL).unwrap().tools;
    let mut seen = BTreeSet::new();
    for (file, text) in cli_graph::installed_skill(&fixture) {
        let pairs = cli_graph::paired_examples(&text);
        assert_eq!(pairs.len(), text.matches("```json\n").count(), "{file}");
        for (cli, name, args) in pairs {
            let advertised = |name: &str, args: &Value| {
                let tool = tools.iter().find(|tool| tool.name == name);
                let tool = tool.unwrap_or_else(|| panic!("{file}: unknown tool {name}"));
                jsonschema::validator_for(&tool.input_schema)
                    .unwrap()
                    .validate(args)
                    .unwrap_or_else(|e| panic!("{file}: {name}: {e}"));
            };
            advertised(&name, &args);
            let (name, args, previewed) = cli_graph::written(&name, &args);
            advertised(&name, &args);
            let tool = tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{file}: unknown tool {name}"));
            let norn_mcp::Target::Wire { verb, .. } = tool.target else {
                panic!("{file}: {name} has no CLI command")
            };
            let path = cli_graph::cli_path_of(verb);
            assert_eq!(
                cli_graph::command_path(&cli.args, &graph),
                Some(path),
                "{file}: {name}"
            );
            assert_eq!(previewed, verb.takes_mode(), "{file}: {name}");
            let dry_run = matches!(verb, Verb::VaultReload | Verb::VaultRebuild);
            if dry_run {
                assert_eq!(args["dry_run"], true, "{file}: {name} acts immediately");
            }
            if verb.takes_mode() || dry_run {
                assert!(
                    cli.args.iter().any(|word| word == "--dry-run"),
                    "{}",
                    cli.text
                );
            }
            assert!(args.get("mode").is_none(), "{file}: {name}");
            seen.insert(verb.as_str());
        }
    }
    for verb in Verb::ALL {
        if !norn_mcp::NATIVE_ONLY.contains(&verb) && verb != Verb::Apply {
            assert!(
                seen.contains(verb.as_str()),
                "missing paired example for {verb}"
            );
        }
    }
}

/// The native schema with only what a tool leaves to its name or description
/// taken out: the mode, and the root's rules for which arguments go together.
fn native_input_schema(verb: Verb) -> Value {
    let mut schema = verb.params_schema().to_value();
    let root = schema.as_object_mut().unwrap();
    for key in ["oneOf", "anyOf", "allOf", "not"] {
        root.remove(key);
    }
    root.insert("type".into(), json!("object"));
    if verb.takes_mode() {
        root["properties"].as_object_mut().unwrap().remove("mode");
        root["required"]
            .as_array_mut()
            .unwrap()
            .retain(|key| key != "mode");
    }
    schema
}

/// Every string a schema compares against, by `const` or by `enum`.
fn constants(schema: &Value, found: &mut BTreeSet<String>) {
    match schema {
        Value::Object(map) => {
            let listed = map.get("enum").and_then(Value::as_array);
            let literals = map
                .get("const")
                .into_iter()
                .chain(listed.into_iter().flatten());
            found.extend(literals.filter_map(Value::as_str).map(str::to_owned));
            map.values().for_each(|value| constants(value, found));
        }
        Value::Array(items) => items.iter().for_each(|value| constants(value, found)),
        _ => {}
    }
}

/// `value` with one place changed at a time: each member or item dropped, a
/// member added, each value given other types, and each string the schema
/// compares against exchanged for every other one.
fn altered(value: &Value, constants: &BTreeSet<String>) -> Vec<Value> {
    let mut copies = vec![
        Value::Null,
        json!(true),
        json!(7),
        json!(""),
        json!("other"),
        json!([]),
        json!({}),
    ];
    match value {
        Value::Object(map) => {
            let mut wider = map.clone();
            wider.insert("extra".into(), json!("other"));
            copies.push(Value::Object(wider));
            for (key, child) in map {
                let mut without = map.clone();
                without.remove(key);
                copies.push(Value::Object(without));
                for child in altered(child, constants) {
                    let mut changed = map.clone();
                    changed[key] = child;
                    copies.push(Value::Object(changed));
                }
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                let mut without = items.clone();
                without.remove(index);
                copies.push(Value::Array(without));
                for child in altered(child, constants) {
                    let mut changed = items.clone();
                    changed[index] = child;
                    copies.push(Value::Array(changed));
                }
            }
        }
        Value::String(text) if constants.contains(text) => {
            copies.extend(constants.iter().map(|other| json!(other)));
        }
        _ => {}
    }
    copies
}

/// **Shortening a schema changes no verdict.** The advertised schema and the
/// native one it is derived from agree on every paired example and on altered
/// copies of each. They differ in two places no example or copy reaches:
/// discovery leaves out the pinned vault address, and leaves the values inside
/// a returned resolved plan to the host.
#[test]
fn advertised_and_native_schemas_agree_on_paired_examples_and_altered_copies() {
    let fixture = Fixture::new("skill-verdicts");
    let tools = norn_mcp::ToolList::derive(Verb::ALL).unwrap().tools;
    let mut verdicts = [0usize; 2];
    for (file, text) in cli_graph::installed_skill(&fixture) {
        for (_, name, args) in cli_graph::paired_examples(&text) {
            let (name, args, _) = cli_graph::written(&name, &args);
            let tool = tools.iter().find(|tool| tool.name == name).unwrap();
            let norn_mcp::Target::Wire { verb, .. } = tool.target else {
                panic!("{file}: {name} has no native schema")
            };
            let native = native_input_schema(verb);
            let mut compared = BTreeSet::new();
            constants(&native, &mut compared);
            let native = jsonschema::validator_for(&native).unwrap();
            let advertised = jsonschema::validator_for(&tool.input_schema).unwrap();
            assert!(native.is_valid(&args), "{file}: {name}");
            for call in std::iter::once(args.clone()).chain(altered(&args, &compared)) {
                let expected = native.is_valid(&call);
                assert_eq!(advertised.is_valid(&call), expected, "{name}: {call}");
                verdicts[usize::from(expected)] += 1;
            }
        }
    }
    let [refused, accepted] = verdicts;
    eprintln!("schema verdicts: {accepted} accepted, {refused} refused");
    // Both answers have to be common for their agreement to say anything.
    assert!(accepted > 500 && refused > 1_000, "{accepted} {refused}");
}

/// Select a command as printed in a single installed guide, including
/// whether the caller has reached the explicit approval step.
fn recipe(root: &Path, guide: &str, command: &str) -> Vec<String> {
    let text = std::fs::read_to_string(root.join(guide)).unwrap();
    cli_graph::examples(&text)
        .into_iter()
        .find(|example| example.text.starts_with(&format!("norn {command} ")))
        .unwrap_or_else(|| panic!("{guide}: no example for {command}"))
        .args
}

fn report(fixture: &Fixture, port: u16, args: &[String], exit: i32) -> Value {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let result = cli::cli(fixture, port, &words, exit);
    serde_json::from_slice(if result.stdout.is_empty() {
        &result.stderr
    } else {
        &result.stdout
    })
    .unwrap()
}

#[test]
fn the_entry_projects_one_field_and_the_read_guide_pages_and_detects_missing_fields() {
    let (fixture, served, port, bearer) = host("skill-read", "");
    let notes = fixture.sandbox.work_dir().join("notes");
    skill_vault(&notes);
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    let root = cli_graph::install_skill(&fixture);
    let get = recipe(&root, "SKILL.md", "get");
    let narrow = report(&fixture, port, &get, 0);
    assert_eq!(
        narrow["report"]["document"],
        json!({
            "path":"projects/plan.md",
            "fields":{"state":"known","value":{"status":{"kind":"scalar","raw":"draft"}}}
        })
    );

    let mut find = recipe(&root, "references/read.md", "find");
    support::eventually("a ready selection", || {
        report(&fixture, port, &find, 0)["reading"]["trust"]["state"] == "ready"
    });
    let first = report(&fixture, port, &find, 0);
    let page = &first["report"]["page"];
    assert_eq!(page["rows"][0]["path"], "projects/plan.md");
    let mut missing = find.clone();
    let field = missing.iter_mut().find(|word| *word == "--type").unwrap();
    *field = "--unknown".into();
    let partial = report(&fixture, port, &missing, 3);
    assert_eq!(partial["unsatisfied"][0]["key"], "unknown");
    assert_eq!(partial["report"]["page"]["rows"], json!([]));
    find.extend(["--cursor".into(), page["next"].as_str().unwrap().into()]);
    let next = report(&fixture, port, &find, 0);
    let page = &next["report"]["page"];
    assert_eq!(page["rows"][0]["path"], "retro.md");
    assert_eq!(page["moved"], json!([]));
    assert!(page["next"].is_null());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn the_repair_guide_distinguishes_warnings_and_skipped_fixes_from_errors() {
    let (fixture, served, port, bearer) = host("skill-validate", "");
    let notes = fixture.sandbox.work_dir().join("notes");
    skill_vault(&notes);
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    let root = cli_graph::install_skill(&fixture);
    let validate = recipe(&root, "references/validate.md", "validate");
    let summary = report(&fixture, port, &validate, 0);
    assert_eq!(summary["report"]["has_errors"], false);
    assert_eq!(
        summary["report"]["by_kind"],
        json!([
            {"kind":"link/broken", "count":1, "severity":"warning"}
        ])
    );
    let repair = recipe(&root, "references/repair.md", "repair");
    let preview = report(&fixture, port, &repair, 0);
    let plan = &preview["report"]["plan"];
    assert_eq!(plan["operations"], json!([]));
    assert_eq!(
        plan["provenance"]["skipped"][0]["reason"],
        "no_declared_fix"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn the_edit_recipe_submits_the_reviewed_plan_and_refuses_a_stale_one() {
    let (fixture, served, port, bearer) = host("skill-edit", "");
    let work = fixture.sandbox.work_dir();
    let notes = work.join("notes");
    skill_vault(&notes);
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    let root = cli_graph::install_skill(&fixture);
    let run = |guide, command, exit| report(&fixture, port, &recipe(&root, guide, command), exit);
    let read = || std::fs::read_to_string(notes.join("projects/plan.md")).unwrap();
    let original = read();
    let edit = run("references/edit.md", "edit", 0);
    let stale = run("references/set.md", "set", 0);
    let reviewed = &edit["report"]["plan"];
    assert_eq!(reviewed["plan"], "resolved");
    let save = |plan: &Value| std::fs::write(work.join("plan.json"), plan.to_string()).unwrap();
    save(reviewed);
    assert_eq!(
        run("references/change.md", "apply plan.json --dry-run", 0)["report"]["plan"],
        *reviewed
    );
    assert_eq!(read(), original);
    let applied = run("references/change.md", "apply plan.json --yes", 0);
    assert_eq!(applied["report"]["plan"], *reviewed);
    assert_eq!(applied["report"]["targets"][0]["result"], "wrote");
    assert_eq!(applied["report"]["links"], json!([]));
    let expected = original.replace("Ship the release plan.", "Ship tomorrow.");
    assert_eq!(read(), expected);
    save(&stale["report"]["plan"]);
    let conflict = run("references/change.md", "apply plan.json --yes", 22);
    assert_eq!(conflict["error"]["code"], "vault/plan-refused");
    assert_eq!(read(), expected);
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The file the guide shows is what its recipe previews, and the preview
/// writes nothing.
#[test]
fn the_hand_written_operations_guide_previews_the_file_it_shows() {
    let (fixture, served, port, bearer) = host("skill-operations", "");
    let work = fixture.sandbox.work_dir();
    let notes = work.join("notes");
    skill_vault(&notes);
    assert_eq!(register(port, &bearer, "notes", &notes).status, 200);
    let root = cli_graph::install_skill(&fixture);
    let guide = "references/operations.md";
    let text = std::fs::read_to_string(root.join(guide)).unwrap();
    let file = text
        .split_once("```yaml\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .expect("the guide shows a YAML file")
        .0;
    std::fs::write(work.join("operations.yaml"), file).unwrap();
    let preview = report(
        &fixture,
        port,
        &recipe(&root, guide, "apply operations.yaml"),
        0,
    );
    assert_eq!(preview["report"]["outcome"], "previewed", "{preview}");
    assert_eq!(preview["report"]["plan"]["plan"], "resolved");
    assert!(!notes.join("projects/handoff.md").exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The client loses its reply while the host is still able to publish.
/// Inspect what landed with the recovery recipe, without another write.
#[cfg(feature = "induced-failure")]
#[test]
fn the_recovery_guide_previews_a_timed_out_plan_without_resubmitting_the_edit() {
    let fixture = Fixture::new("skill-recover");
    let work = fixture.sandbox.work_dir();
    let port = free_port();
    let notes = work.join("notes");
    skill_vault(&notes);
    let mut served = fixture.start_with(&["serve", "--port", &port.to_string()], |cmd| {
        cmd.env("NORN_FS_ARMED_STAGES", "swap@1=hold")
            .env("NORN_FS_ARM_HITS", work.join("hits"))
            .env("NORN_FS_HOLD_LOCK", work.join("hold"));
    });
    assert_eq!(served.listening_port(), port);
    assert_eq!(
        register(port, &fixture.default_bearer(), "notes", &notes).status,
        200
    );
    let root = cli_graph::install_skill(&fixture);
    let preview = recipe(&root, "references/set.md", "set");
    let saved = report(&fixture, port, &preview, 0);
    let plan = &saved["report"]["plan"];
    std::fs::write(work.join("plan.json"), plan.to_string()).unwrap();

    let gate = support::hold_file_lock(&work.join("hold"));
    let mut apply = recipe(&root, "references/change.md", "apply plan.json --yes");
    apply.extend(["--timeout".into(), "1s".into()]);
    let unknown = report(&fixture, port, &apply, 7);
    drop(gate);
    let recovered = &unknown["error"]["detail"]["plan"];
    assert_eq!(recovered, plan);
    support::eventually("publication after timeout", || {
        std::fs::read_to_string(notes.join("projects/plan.md"))
            .unwrap()
            .contains("status: done")
    });
    std::fs::write(work.join("plan.json"), recovered.to_string()).unwrap();
    let inspect = recipe(&root, "references/recover.md", "apply");
    let checked = report(&fixture, port, &inspect, 0);
    assert_eq!(checked["report"]["outcome"], "previewed");
    assert_eq!(
        checked["report"]["forecast"]["landed"],
        json!(["projects/plan.md"])
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
