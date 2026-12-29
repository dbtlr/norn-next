//! The files `norn completions` and `norn manpage` generate, held to the
//! command graph help reads back: the same bytes on every run, no host
//! contact, no settings read or written, real shell syntax, the suggestions
//! each shell makes, a manual that renders without warnings, and exactly the
//! commands and options help lists, with nothing hidden.
//!
//! The shells and `groff` are external programs. A case that needs one it
//! cannot find says so on stderr and checks the rest, so an ordinary
//! workspace run passes on a machine without them. Set
//! `NORN_REQUIRE_GENERATED_TOOLS=1`, as hosted CI does, to make a missing
//! program a failure instead.
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use norn_testkit::process::{Run, RunStatus};

use super::*;
use crate::support::bind_unissued;
use crate::support::cli_graph::Graph;

/// Every generated file, by the words that print it.
const GENERATED: [&[&str]; 4] = [
    &["completions", "bash"],
    &["completions", "zsh"],
    &["completions", "fish"],
    &["manpage"],
];

/// What no generated file may name: the launch marker `norn serve` takes
/// from the client that starts a host, and options this CLI retired.
const NEVER_NAMED: [&str; 4] = ["auto-launched", "--fields", "--paths", "__complete"];

/// What `norn words` printed, which must have been a success with nothing on
/// stderr.
fn generated(fixture: &Fixture, words: &[&str]) -> Vec<u8> {
    let outcome = Run::new(&fixture.sandbox, &fixture.binary)
        .args(words)
        .wait()
        .expect("running norn");
    assert_eq!(
        outcome.status,
        RunStatus::Exited(0),
        "norn {words:?}: {}",
        outcome.stderr_text()
    );
    assert!(outcome.stderr.is_empty(), "{}", outcome.stderr_text());
    assert!(!outcome.stdout.is_empty(), "norn {words:?} printed nothing");
    outcome.stdout
}

fn text(fixture: &Fixture, words: &[&str]) -> String {
    String::from_utf8(generated(fixture, words)).expect("generated text is UTF-8")
}

/// Every file the started binary could reach as its own, with its bytes,
/// and every directory: under the sandbox's home, configuration, data,
/// state, cache and temporary roots and its working directory. A file or
/// directory created, changed or removed there shows as a difference. The
/// harness keeps its captures of each run beside these, outside them.
fn tree(fixture: &Fixture) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let environment = fixture.sandbox.environment();
    let mut pending: Vec<PathBuf> = [
        "HOME",
        "TMPDIR",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
    ]
    .iter()
    .map(|name| PathBuf::from(&environment[*name]))
    .chain([fixture.sandbox.work_dir()])
    .collect();
    let mut found = BTreeMap::new();
    for root in &pending {
        found.insert(root.clone(), root.exists().then(Vec::new));
    }
    while let Some(dir) = pending.pop() {
        if !dir.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_dir() {
                pending.push(path.clone());
                found.insert(path, None);
            } else if kind.is_file() {
                let bytes = std::fs::read(&path).unwrap();
                found.insert(path, Some(bytes));
            } else {
                found.insert(path, None);
            }
        }
    }
    found
}

/// Fail naming every path that differs between two [`tree`] readings.
fn assert_unchanged(
    before: &BTreeMap<PathBuf, Option<Vec<u8>>>,
    after: &BTreeMap<PathBuf, Option<Vec<u8>>>,
) {
    let changed: Vec<&PathBuf> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(
        changed.is_empty(),
        "a generator changed the sandbox: {changed:?}"
    );
}

/// **Generated files are the build's, not the machine's.** Each prints the
/// same bytes twice, under settings that name a listening endpoint and under
/// settings that do not parse. The endpoint's listener never sees a
/// connection, and nothing under the sandbox (configuration, data, state or
/// the working directory) is created, changed or removed: no settings
/// write, no token, no lock, no host log, no launched host.
#[test]
fn generated_files_print_the_same_bytes_offline_and_touch_nothing() {
    let fixture = Fixture::new("generated-offline");
    let listener = bind_unissued();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    fixture.write_settings(&format!("[endpoint]\nport = {port}\n"));
    let before = tree(&fixture);

    let mut first = Vec::new();
    for words in GENERATED {
        let bytes = generated(&fixture, words);
        assert_eq!(bytes, generated(&fixture, words), "norn {words:?} twice");
        let text = String::from_utf8_lossy(&bytes);
        for never in NEVER_NAMED {
            assert!(!text.contains(never), "norn {words:?} names {never}");
        }
        first.push(bytes);
    }
    match listener.accept() {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        other => panic!("a generator dialed the endpoint: {other:?}"),
    }
    assert_unchanged(&before, &tree(&fixture));

    fixture.write_settings("this is [not toml\n");
    let before = tree(&fixture);
    for (words, bytes) in GENERATED.iter().zip(&first) {
        assert_eq!(
            &generated(&fixture, words),
            bytes,
            "norn {words:?} read the settings"
        );
    }
    assert_unchanged(&before, &tree(&fixture));

    // The commands are local: they take no --vault, say why, and refuse an
    // unknown shell before printing anything.
    let refused = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["completions", "bash", "--vault", "notes"])
        .wait()
        .unwrap();
    assert_eq!(refused.status, RunStatus::Exited(2));
    assert!(refused.stdout.is_empty());
    assert!(
        refused
            .stderr_text()
            .contains("A completion script covers every vault."),
        "{}",
        refused.stderr_text()
    );
    let unknown = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["completions", "powershell"])
        .wait()
        .unwrap();
    assert_eq!(unknown.status, RunStatus::Exited(2));
    assert!(unknown.stdout.is_empty());
}

/// The roff source's text with its escapes for `-` and `\` undone.
fn unroff(text: &str) -> String {
    text.replace("\\-", "-").replace("\\(rs", "\\")
}

/// The page's command subsections, `vault set` for `.SS "norn vault set"`,
/// in page order, each with the option names its Options list gives (a long
/// name without `--`, or a short-only option's letter).
fn manual_sections(page: &str) -> Vec<(String, Vec<String>)> {
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    let mut lines = page.lines().map(unroff).peekable();
    let mut in_options = false;
    while let Some(line) = lines.next() {
        if let Some(title) = line.strip_prefix(".SS \"norn ") {
            sections.push((title.trim_end_matches('"').to_owned(), Vec::new()));
            in_options = false;
        } else if line.starts_with(".SH") {
            in_options = false;
        } else if line == "Options:" {
            in_options = true;
        } else if line == ".TP" && in_options {
            let tag = lines.next().unwrap_or_default();
            sections
                .last_mut()
                .expect("an Options list sits in a section")
                .1
                .push(option_name(&tag));
        } else if line.starts_with(".PP") && lines.peek().is_some_and(|next| next.ends_with(':')) {
            in_options = false;
        }
    }
    sections
}

/// The name an option's `.TP` tag shows first as a long spelling, or its
/// letter: `\fB-C\fR \fIdirectory\fR` is `C`, `\fB-h\fR, \fB--help\fR` is
/// `help`.
fn option_name(tag: &str) -> String {
    let spellings: Vec<&str> = tag
        .split("\\fB")
        .skip(1)
        .filter_map(|part| part.split("\\fR").next())
        .collect();
    spellings
        .iter()
        .find_map(|spelling| spelling.strip_prefix("--"))
        .or_else(|| spellings.first().and_then(|s| s.strip_prefix('-')))
        .expect("an option tag spells the option")
        .to_owned()
}

/// The option names a `.SH` section of the page lists.
fn manual_section_options(page: &str, title: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut lines = page
        .lines()
        .map(unroff)
        .skip_while(|line| line != title)
        .skip(1)
        .take_while(|line| !line.starts_with(".SH"));
    while let Some(line) = lines.next() {
        if line == ".TP" {
            names.push(option_name(&lines.next().unwrap_or_default()));
        }
    }
    names
}

/// **The manual is help's graph.** Its subsections are the commands the root
/// help lists, groups included, in help's order, each command's Options list
/// is exactly the options its long help lists, and its global options are
/// the root help's. It never names the hidden launch marker. Where `groff`
/// is installed, the page renders with every warning on and none raised.
#[test]
fn the_manual_documents_exactly_the_commands_and_options_help_lists() {
    let fixture = Fixture::new("generated-manual");
    let graph = Graph::read(&fixture);
    let page = text(&fixture, &["manpage"]);
    assert!(page.is_ascii(), "the page is ASCII roff");
    let sections = manual_sections(&page);

    let mut expected_order = Vec::new();
    for name in &graph.root_order {
        expected_order.push(name.clone());
        let prefix = format!("{name} ");
        expected_order.extend(
            graph
                .commands
                .keys()
                .filter(|path| path.starts_with(&prefix))
                .cloned(),
        );
    }
    let mut titles: Vec<String> = sections.iter().map(|(title, _)| title.clone()).collect();
    // Within a group the page keeps declaration order; the graph's map is
    // sorted, so compare a group's children as a set.
    let sort_children = |titles: &mut Vec<String>| {
        titles.sort_by_key(|title| {
            let group = title.split(' ').next().unwrap().to_owned();
            let rank = graph.root_order.iter().position(|name| *name == group);
            (rank, title.contains(' '), title.clone())
        });
    };
    sort_children(&mut titles);
    sort_children(&mut expected_order);
    assert_eq!(titles, expected_order, "the page's command subsections");

    for (title, options) in &sections {
        if let Some(facts) = graph.commands.get(title) {
            assert_eq!(options, &facts.options, "`{title}`: page and help options");
        }
    }
    assert_eq!(
        manual_section_options(&page, ".SH \"GLOBAL OPTIONS\""),
        graph.globals,
        "the page's global options"
    );
    assert!(
        !page.contains("auto\\-launched"),
        "the page names the launch marker"
    );

    let Some(groff) = program("groff") else {
        return;
    };
    let rendered = Command::new(groff)
        .args(["-man", "-Tascii", "-ww"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(page.as_bytes())?;
            child.wait_with_output()
        })
        .expect("running groff");
    assert!(rendered.status.success());
    assert!(
        rendered.stderr.is_empty(),
        "groff warns: {}",
        String::from_utf8_lossy(&rendered.stderr)
    );
    let shown = String::from_utf8_lossy(&rendered.stdout);
    // Overstrike bold and underline: keep the last of each struck pair.
    let plain: String = {
        let mut out = String::new();
        for character in shown.chars() {
            if character == '\u{8}' {
                out.pop();
                continue;
            }
            out.push(character);
        }
        out
    };
    for heading in [
        "NAME",
        "SYNOPSIS",
        "DESCRIPTION",
        "GLOBAL OPTIONS",
        "COMMANDS",
    ] {
        assert!(plain.contains(heading), "the rendered page lacks {heading}");
    }
    assert!(plain.contains("norn vault set"), "{plain}");
    assert!(plain.contains("--watch"), "{plain}");
}

/// The program `name` on `PATH`; `None` when it is missing and the run does
/// not require it.
fn program(name: &str) -> Option<PathBuf> {
    let found = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
    });
    if found.is_none() {
        assert!(
            std::env::var_os("NORN_REQUIRE_GENERATED_TOOLS").is_none(),
            "{name} is required and not on PATH"
        );
        eprintln!("{name} is not installed; skipping its checks");
    }
    found
}

/// A shell run that sees the sandbox's home and none of the user's start-up
/// files, so it reads nothing but the script it is given.
fn shell(fixture: &Fixture, program: &Path, args: &[&str]) -> std::process::Output {
    let work = fixture.sandbox.work_dir();
    Command::new(program)
        .args(args)
        .env_clear()
        .envs(fixture.sandbox.environment())
        .env("HOME", &work)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LC_ALL", "C")
        .current_dir(&work)
        .stdin(Stdio::null())
        .output()
        .expect("running a shell")
}

/// **Each script is its shell's syntax.** `bash -n`, `zsh -n` and `fish -n`
/// accept the script `norn completions` prints for that shell.
#[test]
fn each_completion_script_parses_in_its_shell() {
    let fixture = Fixture::new("generated-syntax");
    let work = fixture.sandbox.work_dir();
    for (shell_name, flags) in [
        ("bash", &["--norc", "--noprofile", "-n"][..]),
        ("zsh", &["-f", "-n"]),
        ("fish", &["--no-config", "-n"]),
    ] {
        let script = work.join(format!("norn.{shell_name}"));
        std::fs::write(&script, generated(&fixture, &["completions", shell_name])).unwrap();
        let Some(program) = program(shell_name) else {
            continue;
        };
        let mut args = flags.to_vec();
        let path = script.to_string_lossy().into_owned();
        args.push(&path);
        let checked = shell(&fixture, &program, &args);
        assert!(
            checked.status.success() && checked.stderr.is_empty(),
            "{shell_name} rejects its script: {}",
            String::from_utf8_lossy(&checked.stderr)
        );
    }
}

/// One completion request: the words after `norn`, the last being the
/// partial word under the cursor.
type Query = Vec<String>;

/// The requests every shell answers, each with the sorted words it must
/// offer: the root, each group, `--` after each command (the long options
/// its help lists, then the globals), and the fixed values a sample of
/// options and arguments take, with global options and `--vault` given
/// before the command.
fn cases(graph: &Graph) -> Vec<(Query, Vec<String>)> {
    let long = |names: &[String]| -> Vec<String> {
        names
            .iter()
            .filter(|name| name.len() > 1)
            .map(|name| format!("--{name}"))
            .collect()
    };
    let mut cases: Vec<(String, Vec<String>)> = vec![(String::new(), graph.root_order.clone())];
    for group in graph
        .root_order
        .iter()
        .filter(|name| !graph.commands.contains_key(*name))
    {
        let prefix = format!("{group} ");
        let children = graph
            .commands
            .keys()
            .filter_map(|path| path.strip_prefix(&prefix))
            .map(str::to_owned)
            .collect();
        cases.push((prefix, children));
    }
    for (path, facts) in &graph.commands {
        let mut options = long(&facts.options);
        options.extend(long(&graph.globals));
        cases.push((format!("{path} --"), options));
    }
    // Every command that prints data offers its formats after `--format`.
    for (path, facts) in &graph.commands {
        if facts.options.iter().any(|name| name == "format") {
            cases.push((format!("{path} --format "), formats_of(path)));
        }
    }
    for (typed, words) in [
        ("va", &["validate", "vault"][..]),
        ("vault set --watch ", &["native", "poll"]),
        ("vault register --watch po", &["poll"]),
        (
            "--port 4100 search --mode ",
            &["hybrid", "lexical", "semantic"],
        ),
        (
            "search --mode lexical --format ",
            &["json", "jsonl", "records", "table"],
        ),
        (
            "-C notes find --vault notes --sort path --format j",
            &["json", "jsonl"],
        ),
        ("completions ", &["bash", "fish", "zsh"]),
        ("completions -- ", &["bash", "fish", "zsh"]),
        (
            "get target --collection ",
            &["blocks", "findings", "headings", "links", "tags"],
        ),
        ("vault --vault notes s", &["set", "status"]),
        // No subcommand where the hidden group option takes a name. A name
        // that itself spells a command must still be consumed as the value.
        ("vault --vault reg", &[]),
        ("vault --vault set st", &["status"]),
        ("find -- --form", &[]),
    ] {
        cases.push((
            typed.to_owned(),
            words.iter().map(|w| (*w).to_owned()).collect(),
        ));
    }
    cases
        .into_iter()
        .map(|(typed, mut words)| {
            words.sort();
            words.dedup();
            (typed.split(' ').map(str::to_owned).collect(), words)
        })
        .collect()
}

/// The commands that print no result, so take no `--format`: a document's
/// own bytes, a protocol stream, a generated file and an export written as
/// JSON Lines whatever the terminal is. A new command belongs here only when
/// it returns no data.
const NO_RESULT: [&str; 5] = ["audit export", "cat", "completions", "manpage", "mcp"];

/// The commands whose answer can be a set of comparable rows: the only ones
/// that offer a grid.
const ROW_SETS: [&str; 8] = [
    "count",
    "describe",
    "find",
    "get",
    "search",
    "token list",
    "validate",
    "vault list",
];

/// The formats `path` takes, in the order help lists them.
fn formats_of(path: &str) -> Vec<String> {
    let grid = ROW_SETS.contains(&path).then_some("table");
    ["records", "json", "jsonl"]
        .into_iter()
        .chain(grid)
        .map(str::to_owned)
        .collect()
}

/// **Every command that returns data prints records by default.** Each one
/// takes `--format`, names `records` first and as the default, and offers a
/// grid only where its answer can be a set of rows. Help and the manual say
/// so in the same words, and the shells suggest the same formats
/// ([`every_shell_suggests_the_commands_options_and_values_help_lists`]). A
/// command that takes no `--format` is one of the few that return no data,
/// so a new command cannot ship without the default.
#[test]
fn every_data_returning_command_takes_records_as_its_default_format() {
    let fixture = Fixture::new("generated-formats");
    let graph = Graph::read(&fixture);
    let page = unroff(&text(&fixture, &["manpage"]));
    let manual: BTreeMap<&str, &str> = page
        .split(".SS \"norn ")
        .skip(1)
        .filter_map(|section| section.split_once("\"\n"))
        .collect();

    let mut without: Vec<&str> = Vec::new();
    for (path, facts) in &graph.commands {
        let Some(described) = facts.described.get("format") else {
            without.push(path);
            continue;
        };
        let expected = format!(
            "Select the output format, records by default. One of: {}.",
            formats_of(path).join(", ")
        );
        assert_eq!(*described, expected, "`{path} --help`");
        let section = manual
            .get(path.as_str())
            .unwrap_or_else(|| panic!("the manual has no section for `{path}`"));
        assert!(
            section.contains(&format!("\\fB--format\\fR \\fIformat\\fR\n{expected}\n")),
            "the manual's `{path}` section does not say: {expected}"
        );
    }
    assert_eq!(without, NO_RESULT, "the commands that take no --format");
}

/// The answers a shell printed, one `index<TAB>words` line per query, as
/// sorted word lists by query.
fn answers(output: &std::process::Output, shell_name: &str) -> Vec<Vec<String>> {
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{shell_name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut answered: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let (index, word) = line.split_once('\t').expect("an answer line");
        let entry = answered.entry(index.parse().unwrap()).or_default();
        if !word.is_empty() {
            // Fish answers `--name=value` for an attached value.
            let word = word.rsplit_once('=').map_or(word, |(_, value)| value);
            entry.push(word.to_owned());
        }
    }
    answered
        .into_values()
        .map(|mut words| {
            words.sort();
            words.dedup();
            words
        })
        .collect()
}

/// `word` in POSIX single quotes, for a driver script.
fn sq(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Bash's answers: `COMP_WORDS` as Bash splits a line, `=` its own word.
fn bash_answers(
    fixture: &Fixture,
    program: &Path,
    script: &Path,
    queries: &[Query],
) -> Vec<Vec<String>> {
    let mut driver = format!(
        "source {}\nq() {{ local id=$1; shift; COMP_WORDS=(norn \"$@\"); COMP_CWORD=$(( ${{#COMP_WORDS[@]}} - 1 )); COMPREPLY=(); _norn; printf '%s\\t\\n' \"$id\"; local w; for w in \"${{COMPREPLY[@]}}\"; do printf '%s\\t%s\\n' \"$id\" \"$w\"; done; }}\n",
        sq(&script.to_string_lossy())
    );
    for (index, query) in queries.iter().enumerate() {
        let words: Vec<String> = query.iter().map(|word| sq(word)).collect();
        driver.push_str(&format!("q {index} {}\n", words.join(" ")));
    }
    let file = fixture.sandbox.work_dir().join("driver.bash");
    std::fs::write(&file, driver).unwrap();
    answers(
        &shell(
            fixture,
            program,
            &["--norc", "--noprofile", &file.to_string_lossy()],
        ),
        "bash",
    )
}

/// Zsh's answers: the completion function run with `words` and `CURRENT`
/// set as the completion system sets them, and the system's builtins
/// replaced by functions that print what they are handed and the word under
/// the cursor (the function's `cur`) begins, as the system matches.
fn zsh_answers(
    fixture: &Fixture,
    program: &Path,
    script: &Path,
    queries: &[Query],
) -> Vec<Vec<String>> {
    let mut driver = String::from(
        "compdef() { : }\ncompset() { : }\n_files() { : }\n\
         offer() { [[ $1 == ${cur}* ]] && print -r -- \"$id\t$1\"; return 0 }\n\
         compadd() { local w; [[ $1 == -a ]] && for w in ${(P)2}; do offer $w; done }\n\
         _describe() { local e; for e in ${(P)4}; do offer ${e%%:*}; done }\n",
    );
    driver.push_str(&format!("source {}\n", sq(&script.to_string_lossy())));
    driver.push_str("q() { id=$1; shift; words=(norn \"$@\"); CURRENT=${#words}; print -r -- \"$id\t\"; _norn }\n");
    for (index, query) in queries.iter().enumerate() {
        let words: Vec<String> = query.iter().map(|word| sq(word)).collect();
        driver.push_str(&format!("q {index} {}\n", words.join(" ")));
    }
    let file = fixture.sandbox.work_dir().join("driver.zsh");
    std::fs::write(&file, driver).unwrap();
    answers(
        &shell(fixture, program, &["-f", &file.to_string_lossy()]),
        "zsh",
    )
}

/// Fish's answers: its own `complete -C` over the typed line.
fn fish_answers(
    fixture: &Fixture,
    program: &Path,
    script: &Path,
    queries: &[Query],
) -> Vec<Vec<String>> {
    let mut driver = format!("source {}\n", sq(&script.to_string_lossy()));
    for (index, query) in queries.iter().enumerate() {
        let line = format!("norn {}", query.join(" "));
        driver.push_str(&format!(
            "echo {index}\\t\nfor c in (complete -C {}); echo {index}\\t(string split -f1 \\t -- $c); end\n",
            sq(&line)
        ));
    }
    let file = fixture.sandbox.work_dir().join("driver.fish");
    std::fs::write(&file, driver).unwrap();
    answers(
        &shell(fixture, program, &["--no-config", &file.to_string_lossy()]),
        "fish",
    )
}

/// **Every shell suggests what help lists.** Bash, Zsh and Fish, each
/// running the script `norn completions` prints for it, answer the same
/// requests the same way: the root help's commands, each group's commands,
/// after `--` exactly the long options a command's help lists with the
/// global ones, and the fixed values of a sample of options and arguments,
/// with a global option and `--vault` given before the command. No answer
/// names the launch marker.
#[test]
fn every_shell_suggests_the_commands_options_and_values_help_lists() {
    let fixture = Fixture::new("generated-suggest");
    let graph = Graph::read(&fixture);
    let (queries, expected): (Vec<Query>, Vec<Vec<String>>) = cases(&graph).into_iter().unzip();

    let work = fixture.sandbox.work_dir();
    let mut checked = 0;
    for (shell_name, answer) in [
        (
            "bash",
            bash_answers as fn(&Fixture, &Path, &Path, &[Query]) -> Vec<Vec<String>>,
        ),
        ("zsh", zsh_answers),
        ("fish", fish_answers),
    ] {
        let Some(program) = program(shell_name) else {
            continue;
        };
        let script = work.join(format!("norn.{shell_name}"));
        std::fs::write(&script, generated(&fixture, &["completions", shell_name])).unwrap();
        let answered = answer(&fixture, &program, &script, &queries);
        assert_eq!(
            answered.len(),
            queries.len(),
            "{shell_name} answered every query"
        );
        for ((query, got), want) in queries.iter().zip(&answered).zip(&expected) {
            assert_eq!(got, want, "{shell_name}: norn {}", query.join(" "));
            assert!(!got.iter().any(|word| word.contains("auto-launched")));
        }
        checked += 1;
    }
    if checked == 0 {
        eprintln!("no supported shell is installed; no suggestion was checked");
    }
}

/// **The installation instructions agree.** The help of `completions` and
/// `manpage`, the CLI guide and the skill name the same per-user locations.
#[test]
fn the_help_the_guide_and_the_skill_give_the_same_install_locations() {
    let fixture = Fixture::new("generated-install");
    let help = format!(
        "{}{}",
        crate::support::cli_graph::help_of(&fixture, &["completions"], "--help"),
        crate::support::cli_graph::help_of(&fixture, &["manpage"], "--help")
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
    let guide = read("docs/cli.md");
    let skill = crate::support::cli_graph::installed_skill(&fixture);
    for location in [
        "~/.local/share/bash-completion/completions/norn",
        "~/.zfunc/_norn",
        "~/.config/fish/completions/norn.fish",
        "~/.local/share/man/man1/norn.1",
    ] {
        assert!(help.contains(location), "help lacks {location}");
        assert!(guide.contains(location), "docs/cli.md lacks {location}");
        assert!(
            skill.iter().any(|(_, text)| text.contains(location)),
            "the skill lacks {location}"
        );
    }
}
