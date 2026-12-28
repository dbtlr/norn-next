//! The command graph the shipped binary declares, read from its own help, and
//! the command lines a Markdown document teaches.
//!
//! Help is rendered from the graph, so reading it back is reading the graph:
//! a command or option the grammar declares appears in it and one it does not
//! declare cannot. Help reads no vault and starts no host, so none of this
//! needs one.

use std::collections::BTreeMap;

use norn_testkit::process::{Run, RunStatus};
use norn_wire::Verb;

use super::Fixture;

/// One command of the graph, as its two help renderings show it.
pub struct CommandFacts {
    /// What `norn PATH --help` prints.
    pub long_help: String,
    /// What `norn PATH -h` prints.
    pub short_help: String,
    /// The long names of its own options, without `--`: the options its
    /// OPTIONS section lists, and not the global ones.
    pub options: Vec<String>,
    /// Each of those options' help text, as the OPTIONS section prints it.
    pub described: BTreeMap<String, String>,
    /// The long names of the options its short help lists under OPTIONS.
    pub short_options: Vec<String>,
    /// The names its long help lists under GLOBAL OPTIONS: a long name
    /// without `--`, or a short-only option's letter.
    pub globals: Vec<String>,
}

/// Every command that runs something, by path: `find`, `vault register`.
pub struct Graph {
    pub commands: BTreeMap<String, CommandFacts>,
    /// The root's command list in the order the root help prints it, with a
    /// group (`vault`, `token`) as its own name.
    pub root_order: Vec<String>,
    /// The root's long help.
    pub root_long_help: String,
    /// The global options the root help lists, by name.
    pub globals: Vec<String>,
}

/// The text a help request printed, which must have been a success.
pub fn help_of(fixture: &Fixture, path: &[&str], flag: &str) -> String {
    let outcome = Run::new(&fixture.sandbox, &fixture.binary)
        .args(path)
        .arg(flag)
        .wait()
        .expect("running norn for help");
    assert_eq!(
        outcome.status,
        RunStatus::Exited(0),
        "norn {path:?} {flag}: {}",
        outcome.stderr_text()
    );
    assert!(
        outcome.stderr.is_empty(),
        "help wrote to stderr: {}",
        outcome.stderr_text()
    );
    outcome.stdout_text()
}

/// The lines of the section a help text opens with `title` on a line of its
/// own, up to the first blank line.
fn section<'a>(help: &'a str, title: &str) -> Vec<&'a str> {
    help.lines()
        .skip_while(|line| *line != title)
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .collect()
}

/// How a COMMANDS section lists a command.
#[derive(Clone, Copy, PartialEq)]
enum Listed {
    Command,
    /// It runs nothing without one of its commands.
    Group,
    /// It runs something by itself too.
    Both,
}

/// The name of each entry in a COMMANDS section, and what it is.
fn listed_commands(help: &str) -> Vec<(String, Listed)> {
    section(help, "COMMANDS")
        .into_iter()
        .map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next().expect("a command line names a command");
            let listed = match words.next() {
                Some("<command>") => Listed::Group,
                Some("[command]") => Listed::Both,
                _ => Listed::Command,
            };
            (name.to_owned(), listed)
        })
        .collect()
}

/// The `(name, description)` of each option in the section titled `title`:
/// the long name without `--`, or for a short-only option its letter.
fn options_in(help: &str, title: &str) -> Vec<(String, String)> {
    section(help, title)
        .into_iter()
        .filter_map(|line| {
            let (flags, description) = line.trim_start().split_once("  ")?;
            let name = flags
                .split_whitespace()
                .map(|word| word.trim_end_matches(','))
                .find_map(|word| word.strip_prefix("--"))
                .or_else(|| {
                    flags
                        .split_whitespace()
                        .find_map(|word| word.strip_prefix('-'))
                })?;
            Some((name.to_owned(), description.trim().to_owned()))
        })
        .collect()
}

impl Graph {
    pub fn read(fixture: &Fixture) -> Graph {
        let root_long_help = help_of(fixture, &[], "--help");
        let root = listed_commands(&root_long_help);
        let mut commands = BTreeMap::new();
        let mut add = |path: Vec<&str>| {
            let long_help = help_of(fixture, &path, "--help");
            let short_help = help_of(fixture, &path, "-h");
            let listed = options_in(&long_help, "OPTIONS");
            let names = |help: &str, title: &str| -> Vec<String> {
                options_in(help, title)
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect()
            };
            commands.insert(
                path.join(" "),
                CommandFacts {
                    short_options: names(&short_help, "OPTIONS"),
                    globals: names(&long_help, "GLOBAL OPTIONS"),
                    long_help,
                    short_help,
                    options: listed.iter().map(|(name, _)| name.clone()).collect(),
                    described: listed.into_iter().collect(),
                },
            );
        };
        for (name, listed) in &root {
            if *listed != Listed::Group {
                add(vec![name]);
            }
            if *listed == Listed::Command {
                continue;
            }
            let group_help = help_of(fixture, &[name], "--help");
            for (child, nested) in listed_commands(&group_help) {
                assert!(
                    nested == Listed::Command,
                    "`{name} {child}` nests another group"
                );
                add(vec![name, &child]);
            }
        }
        let globals = options_in(&root_long_help, "GLOBAL OPTIONS")
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        Graph {
            commands,
            root_order: root.into_iter().map(|(name, _)| name).collect(),
            root_long_help,
            globals,
        }
    }

    /// The command paths, sorted.
    pub fn paths(&self) -> Vec<String> {
        self.commands.keys().cloned().collect()
    }
}

/// An option no command declares. Except for early help and version output,
/// it guarantees refusal (exit 2) before any action. The parser reports the first
/// fault in word order, so an earlier word's fault wins over it.
const SENTINEL: &str = "--no-such-option-ends-the-parse";

/// Whether the grammar accepts `spelling` (`--name`, or `-C`) where it stands
/// in `args`: the words after `norn`, run against `port`, where nothing
/// listens, and ended by [`SENTINEL`] so nothing runs. An option the
/// command does not declare is refused by name, as unknown, as one the command
/// does not take or as belonging to another command; a declared one at worst
/// lacks its value.
pub fn accepts(fixture: &Fixture, port: &str, args: &[&str], spelling: &str) -> bool {
    let outcome = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["--port", port])
        .args(args)
        .arg(SENTINEL)
        .wait()
        .expect("running norn");
    let stderr = outcome.stderr_text();
    if matches!(spelling, "--version" | "-V") {
        return outcome.status == RunStatus::Exited(0)
            && outcome.stdout_text().starts_with("norn ")
            && stderr.is_empty();
    }
    let help = matches!(spelling, "--help" | "-h");
    if !help {
        assert_eq!(
            outcome.status,
            RunStatus::Exited(2),
            "norn {args:?} {SENTINEL} must stop at the grammar: {stderr}"
        );
        assert!(outcome.stdout.is_empty(), "{}", outcome.stdout_text());
    }
    !stderr.contains(&format!("Unknown option \"{spelling}\""))
        && !stderr.contains(&format!("does not take \"{spelling}\""))
        && !stderr.contains(&format!("Option \"{spelling}\" belongs to"))
}

/// One command line a document teaches: where it stands and what it says.
pub struct Example {
    /// 1-based line of the line's first physical line.
    pub line: usize,
    /// The words after `norn`, shell-split, with redirections removed.
    pub args: Vec<String>,
    /// The whole logical line, for messages.
    pub text: String,
    /// The file a `< FILE` redirection reads as stdin.
    pub stdin_file: Option<String>,
    /// The file a `> FILE` redirection receives stdout in.
    pub stdout_file: Option<String>,
    /// Whether another command's output is piped in.
    pub piped: bool,
}

/// Every `norn …` line in the document's `sh` fences, line continuations
/// joined, a `producer | norn …` pipeline reduced to its `norn` end, and
/// redirections dropped.
pub fn examples(markdown: &str) -> Vec<Example> {
    let mut found = Vec::new();
    let mut in_sh = false;
    let mut in_other = false;
    let mut pending: Option<(usize, String)> = None;
    for (index, line) in markdown.lines().enumerate() {
        let number = index + 1;
        if let Some(info) = line.strip_prefix("```") {
            if in_sh || in_other {
                in_sh = false;
                in_other = false;
            } else if matches!(info.trim(), "sh" | "bash" | "shell") {
                in_sh = true;
            } else {
                in_other = true;
            }
            continue;
        }
        if !in_sh {
            continue;
        }
        let (start, mut text) = pending.take().unwrap_or((number, String::new()));
        if let Some(continued) = line.strip_suffix('\\') {
            text.push_str(continued);
            pending = Some((start, text));
            continue;
        }
        text.push_str(line);
        if let Some(example) = example_of(start, &text) {
            found.push(example);
        }
    }
    found
}

fn example_of(line: usize, text: &str) -> Option<Example> {
    let words = shell_words(text);
    let pipe = words.iter().rposition(|word| word == "|");
    let words = &words[pipe.map_or(0, |i| i + 1)..];
    if words.first().map(String::as_str) != Some("norn") {
        return None;
    }
    let mut args = Vec::new();
    let (mut stdin_file, mut stdout_file) = (None, None);
    let mut rest = words[1..].iter();
    while let Some(word) = rest.next() {
        match word.as_str() {
            "<" => stdin_file = rest.next().cloned(),
            ">" | ">>" => stdout_file = rest.next().cloned(),
            "2>" => {
                rest.next();
            }
            _ => args.push(word.clone()),
        }
    }
    Some(Example {
        line,
        args,
        text: text.trim().to_owned(),
        stdin_file,
        stdout_file,
        piped: pipe.is_some(),
    })
}

/// POSIX-shell word splitting for the quoting a document's examples use:
/// single quotes, double quotes with backslash escapes, and a backslash
/// outside quotes. `|` and the redirection operators stand as words.
fn shell_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut open = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                open = true;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        break;
                    }
                    word.push(inner);
                }
            }
            '"' => {
                open = true;
                while let Some(inner) = chars.next() {
                    match inner {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => word.push(escaped),
                            Some(other) => {
                                word.push('\\');
                                word.push(other);
                            }
                            None => word.push('\\'),
                        },
                        other => word.push(other),
                    }
                }
            }
            '\\' => {
                open = true;
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            c if c.is_whitespace() => {
                if open || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                    open = false;
                }
            }
            '|' | '<' | '>' if !open && word.is_empty() => {
                let mut operator = c.to_string();
                if c == '>' && chars.peek() == Some(&'>') {
                    operator.push(chars.next().unwrap());
                }
                words.push(operator);
            }
            other => {
                open = true;
                word.push(other);
            }
        }
    }
    if open || !word.is_empty() {
        words.push(word);
    }
    words
}

/// The text of every ```toml fence in the document, one after the other.
pub fn toml_fences(markdown: &str) -> String {
    let mut text = String::new();
    let mut inside = false;
    for line in markdown.lines() {
        if let Some(info) = line.strip_prefix("```") {
            inside = !inside && info.trim() == "toml";
            continue;
        }
        if inside {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

/// The command path an example's words name: the words that are not options
/// or option values, up to the command's own name. Global options and their
/// values are skipped; the path is the leading command word, plus its
/// subcommand for a group.
pub fn command_path(args: &[String], graph: &Graph) -> Option<String> {
    const GLOBAL_WITH_VALUE: [&str; 5] = ["--config", "--port", "--vault", "-C", "--timeout"];
    let mut words = args.iter().peekable();
    let mut path: Vec<&str> = Vec::new();
    while let Some(word) = words.next() {
        if GLOBAL_WITH_VALUE.contains(&word.as_str()) {
            words.next();
            continue;
        }
        if word.starts_with('-') {
            continue;
        }
        path.push(word);
        let joined = path.join(" ");
        if graph.commands.contains_key(&joined) {
            // A group that runs something by itself, before its subcommand.
            let child = words.peek().map(|next| format!("{joined} {next}"));
            let child = child.filter(|child| graph.commands.contains_key(child));
            return Some(child.unwrap_or(joined));
        }
        if path.len() == 2 {
            return None;
        }
    }
    None
}

/// The command path the CLI answers to a served verb: `vault_register` is
/// `vault register`, `rewrite_wikilink` is `rewrite-wikilink`, and the
/// registry half of the `doctor` composite is `doctor`.
pub fn cli_path_of(verb: Verb) -> String {
    let name = verb.as_str();
    if verb == Verb::DoctorRegistry {
        return "doctor".to_owned();
    }
    // The audit settings are flags of `vault set`, sent as their own verb so
    // no MCP tool carries them.
    if verb == Verb::VaultSetAudit {
        return "vault set".to_owned();
    }
    // A recovery is asked for as `doctor --recover-audit`.
    if verb == Verb::VaultRecoverAudit {
        return "doctor".to_owned();
    }
    // Preparation is the host entry's own step, `serve --prepare`.
    if verb == Verb::TransitionPrepare {
        return "serve".to_owned();
    }
    for group in ["vault", "audit", "token"] {
        if let Some(child) = name.strip_prefix(&format!("{group}_")) {
            return format!("{group} {child}");
        }
    }
    name.replace('_', "-")
}

/// The commands that serve no verb: the stdio MCP bridge, the
/// machine-local generators, the installer, the updater and the user
/// service's commands.
/// None of them is an MCP tool. `serve` is the host entry and
/// `transition_prepare`'s command, as `serve --prepare`.
pub const LOCAL_COMMANDS: [&str; 11] = [
    "mcp",
    "completions",
    "manpage",
    "install",
    "self-update",
    "service install",
    "service uninstall",
    "service start",
    "service stop",
    "service restart",
    "service status",
];

/// The commands the CLI must have: one per served verb, and the ones that
/// run locally. `help` is not a command; a bare `norn` and `--help` serve it.
pub fn expected_cli_paths() -> Vec<String> {
    let mut paths: Vec<String> = Verb::ALL.into_iter().map(cli_path_of).collect();
    paths.extend(LOCAL_COMMANDS.map(str::to_owned));
    paths.sort();
    paths.dedup();
    paths
}

/// Install only the files used at run time. A recipe can then open just
/// the entry and the references that job requires.
pub fn install_skill(fixture: &Fixture) -> std::path::PathBuf {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/norn");
    let root = fixture.sandbox.work_dir().join("skills/norn");
    let references = root.join("references");
    std::fs::create_dir_all(&references).unwrap();
    std::fs::copy(source.join("SKILL.md"), root.join("SKILL.md")).unwrap();
    for entry in std::fs::read_dir(source.join("references")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), references.join(entry.file_name())).unwrap();
    }
    root
}

/// Keep each source separate so grammar failures name the right line.
pub fn installed_skill(fixture: &Fixture) -> Vec<(String, String)> {
    let root = install_skill(fixture);
    let read = |file: &str| {
        std::fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("reading {file}: {e}"))
    };
    let entry = read("SKILL.md");
    let mut files = vec![("SKILL.md".into(), entry.clone())];
    for link in entry.split("](").skip(1) {
        let (file, _) = link.split_once(')').expect("closing link delimiter");
        assert!(
            file.starts_with("references/") && !file.contains("..") && file.ends_with(".md"),
            "{file}"
        );
        files.push((file.to_owned(), read(file)));
    }
    assert!(files.len() > 1, "no task guides linked from SKILL.md");
    files
}

/// The preceding shell command and the MCP tool with its JSON arguments.
/// Dynamic arguments (a cursor, a plan from a preview) come from real reports
/// and are described in prose rather than as placeholder JSON.
///
/// A preview pairs with the command of the write it reviews: see [`written`].
pub fn paired_examples(markdown: &str) -> Vec<(Example, String, serde_json::Value)> {
    let mut shell = examples(markdown).into_iter().peekable();
    let mut lines = markdown.lines().enumerate();
    let mut pairs = Vec::new();
    while let Some((index, line)) = lines.next() {
        let Some(name) = line.strip_prefix("MCP · `") else {
            continue;
        };
        let name = name.strip_suffix('`').expect("closing tool name");
        let example = std::iter::from_fn(|| shell.next_if(|example| example.line <= index))
            .last()
            .expect("MCP example needs a preceding CLI example");
        let (_, fence) = lines.find(|(_, line)| !line.is_empty()).unwrap();
        assert_eq!(fence, "```json", "{name}");
        let (_, args) = lines.next().unwrap();
        let args = serde_json::from_str(args).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(lines.next().unwrap().1, "```", "{name}");
        pairs.push((example, name.to_owned(), args));
    }
    pairs
}

/// The tool an example teaches and that tool's own arguments: for a `preview`,
/// the write it reviews, and `true`.
pub fn written(name: &str, arguments: &serde_json::Value) -> (String, serde_json::Value, bool) {
    if name != "preview" {
        return (name.to_owned(), arguments.clone(), false);
    }
    let action = arguments["action"].as_str().expect("a preview's action");
    (action.to_owned(), arguments["arguments"].clone(), true)
}
