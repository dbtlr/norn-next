//! Aliases from `[client.aliases]`, expanded into a built-in invocation.
//!
//! Loom identifies the unknown command and its remaining arguments. Only
//! a root alias asks for another run of the same grammar. Its definition
//! always comes from the channel. A host settings override must never change
//! which command runs or whether the alias carries approval.
//!
//! The final run validates and dispatches the built-in as if it were typed:
//! an approval flag in a definition is the flag typed, and nothing else
//! grants one. Expansion fails before any host contact. Invalid aliases
//! and malformed tables exit 2. Unreadable settings or invalid TOML exit 1.
//! Built-in commands skip alias lookup.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::sync::{Arc, Mutex};

use loomcli_core::{
    Activation, Error, FatalError, InvokedBy, MiddlewareContext, Next, NoOptions, Plugin,
};
use norn_config::ConfigDirs;
use norn_config::machine::settings::{AliasEntry, ClientAliases};

use super::usage;

/// The state shared by one invocation's runs: what the next run carries.
#[derive(Default)]
pub(crate) struct Expansion {
    next: Mutex<Option<Vec<OsString>>>,
}

impl Expansion {
    /// The argv the next run carries, or `None` when this one was the last.
    pub(crate) fn next_run(&self) -> Option<Vec<OsString>> {
        lock(&self.next).take()
    }

    /// The plugin whose middleware holds an unknown root word for expansion.
    /// Install after the formatter so expansion errors use the requested
    /// format, and before routing so expansion leaves the signal mask intact.
    pub(crate) fn plugin(self: &Arc<Self>) -> Plugin {
        let expansion = Arc::clone(self);
        Plugin::new("norn/aliases").middleware(
            Activation::Always,
            move |ctx: MiddlewareContext<NoOptions>, next: Next| {
                let step = expansion.step(&ctx);
                async move {
                    match step {
                        Ok(true) => Ok(()),
                        Ok(false) => next.run().await.map(|_| ()),
                        Err(error) => Err(error),
                    }
                }
            },
        )
    }

    /// Whether this run is taken over, after arranging the next one.
    fn step(&self, ctx: &MiddlewareContext<NoOptions>) -> Result<bool, Error> {
        let Some(unknown) = &ctx.unknown_command else {
            return Ok(false);
        };
        if !ctx.command.path.is_empty() || ctx.invoked_by != InvokedBy::Argv {
            return Ok(false);
        }
        let Some(word) = unknown.word.to_str() else {
            return Ok(false);
        };
        let argv = &ctx.host.argv;
        let Some(at) = argv.len().checked_sub(unknown.rest.len() + 1) else {
            return Ok(false);
        };
        if argv[at] != unknown.word || argv[at + 1..] != unknown.rest[..] {
            return Ok(false);
        }
        let dirs = ConfigDirs::from_environment().map_err(|e| {
            Error::from_failure(FatalError::new(norn_console::literal(&e.to_string())))
        })?;
        let aliases = ClientAliases::read(&dirs).map_err(|e| {
            Error::from_failure(FatalError::new(norn_console::literal(&format!(
                "Cannot read the aliases for {word}: {e}"
            ))))
        })?;
        let commands: Vec<&str> = ctx
            .graph
            .root
            .children
            .iter()
            .flat_map(|child| child.name.iter().chain(&child.aliases))
            .map(String::as_str)
            .collect();
        let lookup = |name: &str| aliases.entry(name);
        let words = match expand(word, &unknown.rest, &lookup, &|name| {
            commands.contains(&name)
        }) {
            Ok(words) => words,
            Err(AliasError::NotAlias) => return Ok(false),
            Err(error) => return Err(usage(norn_console::literal(&error.to_string()))),
        };
        *lock(&self.next) = Some(argv[..at].iter().cloned().chain(words).collect());
        Ok(true)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The most aliases one invocation passes through before reaching a command.
const MAX_STEPS: usize = 32;

/// The most argument bytes one expansion step may produce. Twice the usual
/// whole-argv ceiling, so forwarding what a shell can pass never trips it,
/// while placeholders repeated through a chain stop well short of memory.
const MAX_BYTES: usize = 4 << 20;

/// Expand `name` applied to `args` into a built-in command's words, starting
/// with its name.
///
/// Each alias consumes as many of its own following arguments as its highest
/// placeholder names, substitutes them in one pass over its definition, never
/// into the substituted text, and forwards the rest after its own elements in
/// order. A built-in name ends the chain, so the table never shadows one.
pub(crate) fn expand<'a>(
    name: &str,
    args: &[OsString],
    aliases: &dyn Fn(&str) -> AliasEntry<'a>,
    is_command: &dyn Fn(&str) -> bool,
) -> Result<Vec<OsString>, AliasError> {
    let mut chain = vec![name.to_owned()];
    let mut args = args.to_vec();
    loop {
        let alias = chain.last().map(String::as_str).unwrap_or(name);
        let definition = match aliases(alias) {
            AliasEntry::Defined(definition) => definition,
            AliasEntry::Malformed(problem) => {
                return Err(AliasError::Malformed(problem.to_owned()));
            }
            AliasEntry::Absent if chain.len() == 1 => return Err(AliasError::NotAlias),
            AliasEntry::Absent => unreachable!("a chain step was checked to be an alias"),
        };
        let Some((target, elements)) = definition.split_first() else {
            return Err(AliasError::Empty(alias.to_owned()));
        };
        let written = target;
        let target = match resolve_target(written) {
            Some(name) if !name.is_empty() && !name.starts_with('-') => name,
            _ => {
                return Err(AliasError::Target {
                    alias: alias.to_owned(),
                    target: written.clone(),
                });
            }
        };
        let target = &target;
        let needed = positions(alias, elements)?;
        if args.len() < needed {
            return Err(AliasError::Missing {
                alias: alias.to_owned(),
                needed,
            });
        }
        let (values, forwarded) = args.split_at(needed);
        let mut budget = Budget { alias, used: 0 };
        budget.take(target.len())?;
        let mut words = Vec::with_capacity(elements.len() + forwarded.len() + 1);
        words.push(OsString::from(target));
        for element in elements {
            words.push(substitute(element, values, &mut budget)?);
        }
        for word in forwarded {
            budget.take(word.len())?;
            words.push(word.clone());
        }
        if is_command(target) {
            return Ok(words);
        }
        if chain.iter().any(|step| step == target) {
            chain.push(target.clone());
            return Err(AliasError::Loop(chain));
        }
        if !matches!(
            aliases(target),
            AliasEntry::Defined(_) | AliasEntry::Malformed(_)
        ) {
            return Err(AliasError::UnknownTarget {
                alias: alias.to_owned(),
                target: target.clone(),
            });
        }
        if chain.len() == MAX_STEPS {
            return Err(AliasError::TooDeep(name.to_owned()));
        }
        chain.push(target.clone());
        words.remove(0);
        args = words;
    }
}

/// The name a definition's first element spells, read by the escape rule
/// of every other element: `$$` is a literal `$` and a `$` before anything
/// else is itself. `None` when the element holds a positional reference,
/// because a target stays fixed.
fn resolve_target(element: &str) -> Option<String> {
    let mut name = String::with_capacity(element.len());
    for piece in pieces(element) {
        match piece {
            Piece::Text(text) => name.push_str(text),
            Piece::Position(_) => return None,
        }
    }
    Some(name)
}

/// The highest position `elements` reference, after checking every lower
/// one is referenced too.
fn positions(alias: &str, elements: &[String]) -> Result<usize, AliasError> {
    let mut used = [false; 9];
    for element in elements {
        for piece in pieces(element) {
            if let Piece::Position(n) = piece {
                used[n - 1] = true;
            }
        }
    }
    let highest = used.iter().rposition(|u| *u).map_or(0, |i| i + 1);
    match used[..highest].iter().position(|u| !u) {
        Some(gap) => Err(AliasError::Gap {
            alias: alias.to_owned(),
            missing: gap + 1,
            highest,
        }),
        None => Ok(highest),
    }
}

/// One element's literal text and placeholders. `$1` to `$9` is a position,
/// `$$` a literal `$`, and any other `$` itself.
enum Piece<'a> {
    Text(&'a str),
    Position(usize),
}

fn pieces(element: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = element;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let Some(dollar) = rest.find('$') else {
            return Some(Piece::Text(std::mem::take(&mut rest)));
        };
        if dollar > 0 {
            let (text, tail) = rest.split_at(dollar);
            rest = tail;
            return Some(Piece::Text(text));
        }
        let piece = match rest.as_bytes().get(1) {
            Some(digit @ b'1'..=b'9') => Piece::Position(usize::from(digit - b'0')),
            Some(b'$') => Piece::Text("$"),
            _ => {
                rest = &rest[1..];
                return Some(Piece::Text("$"));
            }
        };
        rest = &rest[2..];
        Some(piece)
    })
}

fn substitute(
    element: &str,
    values: &[OsString],
    budget: &mut Budget<'_>,
) -> Result<OsString, AliasError> {
    let mut word = OsString::new();
    for piece in pieces(element) {
        match piece {
            Piece::Text(text) => {
                budget.take(text.len())?;
                word.push(text);
            }
            Piece::Position(n) => {
                let value: &OsStr = &values[n - 1];
                budget.take(value.len())?;
                word.push(value);
            }
        }
    }
    Ok(word)
}

/// The bytes one step has produced, checked before each piece is copied.
struct Budget<'a> {
    alias: &'a str,
    used: usize,
}

impl Budget<'_> {
    fn take(&mut self, bytes: usize) -> Result<(), AliasError> {
        self.used = self.used.saturating_add(bytes);
        if self.used > MAX_BYTES {
            return Err(AliasError::TooLarge(self.alias.to_owned()));
        }
        Ok(())
    }
}

/// Why an alias cannot be expanded.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AliasError {
    /// The word names no alias.
    NotAlias,
    /// The settings file's own description of a malformed entry or table.
    Malformed(String),
    /// The definition has no elements.
    Empty(String),
    /// The first element names no command or alias.
    Target { alias: String, target: String },
    /// The first element is a name, but neither a command nor an alias.
    UnknownTarget { alias: String, target: String },
    /// A placeholder position is skipped below the highest one.
    Gap {
        alias: String,
        missing: usize,
        highest: usize,
    },
    /// Fewer arguments follow the alias than its placeholders need.
    Missing { alias: String, needed: usize },
    /// The chain returns to an alias it passed, named in order.
    Loop(Vec<String>),
    /// The chain from this alias passes [`MAX_STEPS`].
    TooDeep(String),
    /// This alias's step produced more than [`MAX_BYTES`].
    TooLarge(String),
}

impl fmt::Display for AliasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let quoted = |text: &str| serde_json::json!(text).to_string();
        match self {
            Self::NotAlias => write!(f, "No alias has this name."),
            Self::Malformed(problem) => write!(f, "{problem}"),
            Self::Empty(alias) => write!(
                f,
                "Alias {alias} is empty. Start client.aliases.{alias} with a command or alias name."
            ),
            Self::Target { alias, target } => write!(
                f,
                "Alias {alias} starts with {}. Start client.aliases.{alias} with a command or alias name.",
                quoted(target)
            ),
            Self::UnknownTarget { alias, target } => write!(
                f,
                "Alias {alias} names {}, which is neither a command nor an alias. Run norn --help for the commands.",
                quoted(target)
            ),
            Self::Gap {
                alias,
                missing,
                highest,
            } => write!(
                f,
                "Alias {alias} uses ${highest} but not ${missing}. Number the placeholders in client.aliases.{alias} from $1 without gaps."
            ),
            Self::Missing { alias, needed } => {
                let plural = if *needed == 1 { "" } else { "s" };
                let slots: Vec<String> = (1..=*needed).map(|n| format!("ARG{n}")).collect();
                write!(
                    f,
                    "Alias {alias} needs {needed} argument{plural}. Use norn {alias} {}.",
                    slots.join(" ")
                )
            }
            Self::Loop(chain) => write!(
                f,
                "Alias loop: {}. Change one alias to name a command.",
                chain.join(" → ")
            ),
            Self::TooDeep(alias) => write!(
                f,
                "Alias {alias} passes through more than {MAX_STEPS} aliases. Point an alias nearer a command."
            ),
            Self::TooLarge(alias) => write!(
                f,
                "Alias {alias} expands past {} MiB of arguments. Repeat fewer placeholders.",
                MAX_BYTES >> 20
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMANDS: [&str; 4] = ["find", "set", "count", "vault"];

    fn words(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn table(entries: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        entries
            .iter()
            .map(|(name, words)| {
                (
                    (*name).to_owned(),
                    words.iter().map(|word| (*word).to_owned()).collect(),
                )
            })
            .collect()
    }

    fn run(entries: &[(&str, &[&str])], invocation: &[&str]) -> Result<Vec<OsString>, AliasError> {
        let defined = table(entries);
        let lookup = |name: &str| {
            defined
                .iter()
                .find(|(key, _)| key == name)
                .map_or(AliasEntry::Absent, |(_, words)| AliasEntry::Defined(words))
        };
        let args = words(&invocation[1..]);
        expand(invocation[0], &args, &lookup, &|name| {
            COMMANDS.contains(&name)
        })
    }

    fn message(entries: &[(&str, &[&str])], invocation: &[&str]) -> String {
        run(entries, invocation).unwrap_err().to_string()
    }

    #[test]
    fn a_placeholder_takes_one_whole_argument_and_the_rest_follow_in_order() {
        let tasks: &[&str] = &["find", "--eq", "type:task", "--eq", "project:$1"];
        assert_eq!(
            run(
                &[("tasks", tasks)],
                &["tasks", "Release notes", "--limit", "5"]
            )
            .unwrap(),
            words(&[
                "find",
                "--eq",
                "type:task",
                "--eq",
                "project:Release notes",
                "--limit",
                "5"
            ])
        );
    }

    #[test]
    fn format_words_fill_positions_literally_and_the_option_terminator_is_forwarded() {
        let flags: &[&str] = &["find", "--eq", "project:$1 $2 $3"];
        let args = ["flags", "--format", "json", "--format=jsonl", "--", "tail"];
        assert_eq!(
            run(&[("flags", flags)], &args).unwrap(),
            words(&[
                "find",
                "--eq",
                "project:--format json --format=jsonl",
                "--",
                "tail"
            ])
        );
    }

    #[test]
    fn a_trailing_format_can_leave_an_alias_short_of_its_highest_position() {
        let triple: &[&str] = &["find", "--eq", "$1:$2$3"];
        for args in [
            &["triple", "--format", "json"][..],
            &["triple", "--format=jsonl"],
        ] {
            assert_eq!(
                run(&[("triple", triple)], args),
                Err(AliasError::Missing {
                    alias: "triple".into(),
                    needed: 3
                })
            );
        }
    }

    #[test]
    fn substitution_is_one_literal_pass_and_repeats_positions() {
        let pair: &[&str] = &["set", "$2", "--set", "$1=$2 $1", "$$1", "cost:$", "$0"];
        assert_eq!(
            run(&[("pair", pair)], &["pair", "$2 a", "-b c", "--yes"]).unwrap(),
            words(&[
                "set",
                "-b c",
                "--set",
                "$2 a=-b c $2 a",
                "$1",
                "cost:$",
                "$0",
                "--yes"
            ])
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_argument_keeps_its_bytes() {
        use std::os::unix::ffi::OsStrExt as _;
        let bytes = OsStr::from_bytes(b"caf\xe9").to_os_string();
        let defined = table(&[("open", &["find", "--path", "$1", "pre-$1"])]);
        let lookup = |name: &str| {
            defined
                .iter()
                .find(|(key, _)| key == name)
                .map_or(AliasEntry::Absent, |(_, words)| AliasEntry::Defined(words))
        };
        let expanded = expand("open", std::slice::from_ref(&bytes), &lookup, &|n| {
            COMMANDS.contains(&n)
        })
        .unwrap();
        let mut prefixed = OsString::from("pre-");
        prefixed.push(&bytes);
        assert_eq!(
            expanded,
            vec!["find".into(), "--path".into(), bytes, prefixed]
        );
    }

    #[test]
    fn a_chain_expands_each_alias_against_its_own_following_arguments() {
        let entries: &[(&str, &[&str])] = &[
            ("done", &["mark", "$1", "--yes"]),
            ("mark", &["set", "$1", "--set", "status=done"]),
        ];
        assert_eq!(
            run(entries, &["done", "a b.md", "--vault", "notes"]).unwrap(),
            words(&[
                "set",
                "a b.md",
                "--set",
                "status=done",
                "--yes",
                "--vault",
                "notes"
            ])
        );
    }

    #[test]
    fn a_built_in_name_is_never_read_from_the_table() {
        let entries: &[(&str, &[&str])] = &[("list", &["vault", "list"]), ("vault", &["list"])];
        assert_eq!(run(entries, &["list"]).unwrap(), words(&["vault", "list"]));
    }

    #[test]
    fn direct_and_indirect_loops_name_the_chain() {
        assert_eq!(
            message(&[("a", &["a"])], &["a"]),
            "Alias loop: a → a. Change one alias to name a command."
        );
        let entries: &[(&str, &[&str])] = &[("a", &["b", "x"]), ("b", &["c"]), ("c", &["a"])];
        assert_eq!(
            message(entries, &["a"]),
            "Alias loop: a → b → c → a. Change one alias to name a command."
        );
    }

    #[test]
    fn a_gap_or_missing_argument_is_reported_before_dispatch() {
        let gap = message(&[("g", &["find", "$1", "$3"])], &["g", "x", "y", "z"]);
        assert!(
            gap.contains("$3") && gap.contains("$2") && gap.contains("client.aliases.g"),
            "{gap}"
        );
        let missing = message(&[("m", &["find", "$1", "$2"])], &["m", "x"]);
        assert!(
            missing.contains("needs 2 arguments") && missing.contains("norn m ARG1 ARG2"),
            "{missing}"
        );
        // A chained alias counts its own arguments.
        let chained = message(&[("a", &["b"]), ("b", &["find", "$1"])], &["a"]);
        assert!(chained.contains("Alias b needs 1 argument"), "{chained}");
    }

    #[test]
    fn a_definition_must_start_with_a_command_or_alias_name() {
        for (definition, expected) in [
            (&[][..], "is empty"),
            (&["--yes"][..], "\"--yes\""),
            (&["$1"][..], "\"$1\""),
            (&[""][..], "\"\""),
            (
                &["fnd", "x"][..],
                "\"fnd\", which is neither a command nor an alias",
            ),
        ] {
            let text = message(&[("bad", definition)], &["bad", "x"]);
            assert!(text.contains(expected), "{definition:?}: {text}");
        }
    }

    #[test]
    fn a_target_reads_dollars_as_every_other_element_does() {
        // `$$` and a lone `$` both spell the alias named `cash$flow`.
        for written in ["cash$$flow", "cash$flow"] {
            let entries: &[(&str, &[&str])] = &[
                ("cash", &[written, "x"]),
                ("cash$flow", &["count", "--all"]),
            ];
            assert_eq!(
                run(entries, &["cash", "y"]).unwrap(),
                words(&["count", "--all", "x", "y"]),
                "{written}"
            );
        }
        // A trailing dollar and a dollar before a non-digit stay literal.
        let entries: &[(&str, &[&str])] = &[("a", &["b$"]), ("b$", &["find"]), ("c", &["d$x"])];
        assert_eq!(run(entries, &["a"]).unwrap(), words(&["find"]));
        assert!(message(entries, &["c"]).contains("neither a command nor an alias"));
    }

    #[test]
    fn a_chain_and_a_loop_run_through_a_dollar_name() {
        let chain: &[(&str, &[&str])] = &[
            ("one", &["t$$wo"]),
            ("t$wo", &["thr$ee", "$1"]),
            ("thr$ee", &["find", "--eq"]),
        ];
        assert_eq!(
            run(chain, &["one", "v"]).unwrap(),
            words(&["find", "--eq", "v"])
        );
        let looped: &[(&str, &[&str])] = &[("a$b", &["c"]), ("c", &["a$$b"])];
        assert_eq!(
            message(looped, &["c"]),
            "Alias loop: c → a$b → c. Change one alias to name a command."
        );
    }

    #[test]
    fn a_positional_reference_in_a_target_is_still_refused() {
        for written in ["$1", "find$1", "a$$$1"] {
            let text = message(&[("bad", &[written, "x"])], &["bad", "y"]);
            assert!(
                text.contains(&format!("\"{written}\"")) && text.contains("starts with"),
                "{written}: {text}"
            );
        }
        // An escaped dollar before a digit is a literal, not a reference.
        let entries: &[(&str, &[&str])] = &[("a", &["b$$1"]), ("b$1", &["find"])];
        assert_eq!(run(entries, &["a"]).unwrap(), words(&["find"]));
    }

    #[test]
    fn a_malformed_entry_reports_its_problem_only_when_reached() {
        let defined = table(&[("good", &["count"])]);
        let lookup = |name: &str| match name {
            "bad" => AliasEntry::Malformed("Write client.aliases.bad as an array of strings."),
            _ => defined
                .iter()
                .find(|(key, _)| key == name)
                .map_or(AliasEntry::Absent, |(_, words)| AliasEntry::Defined(words)),
        };
        let is_command = |name: &str| COMMANDS.contains(&name);
        assert_eq!(
            expand("good", &[], &lookup, &is_command).unwrap(),
            words(&["count"])
        );
        assert_eq!(
            expand("bad", &[], &lookup, &is_command)
                .unwrap_err()
                .to_string(),
            "Write client.aliases.bad as an array of strings."
        );
        assert_eq!(
            expand("other", &[], &lookup, &is_command),
            Err(AliasError::NotAlias)
        );
    }

    #[test]
    fn byte_limit_includes_the_target_and_forwarded_arguments() {
        let entries: &[(&str, &[&str])] = &[("f", &["find"])];
        let exact = "x".repeat(MAX_BYTES - "find".len());
        assert!(run(entries, &["f", &exact]).is_ok());
        assert!(matches!(
            run(entries, &["f", &exact, "x"]),
            Err(AliasError::TooLarge(_))
        ));
    }

    #[test]
    fn amplifying_placeholders_stop_at_the_expansion_bound() {
        let wide = "$1".repeat(64);
        let entries: Vec<(String, Vec<String>)> = (0..8)
            .map(|step| {
                let next = if step == 7 {
                    "find".to_owned()
                } else {
                    format!("a{}", step + 1)
                };
                (format!("a{step}"), vec![next, wide.clone()])
            })
            .collect();
        let lookup = |name: &str| {
            entries
                .iter()
                .find(|(key, _)| key == name)
                .map_or(AliasEntry::Absent, |(_, words)| AliasEntry::Defined(words))
        };
        let error = expand("a0", &words(&["xxxxxxxx"]), &lookup, &|n| {
            COMMANDS.contains(&n)
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("expands past"), "{error}");
    }

    #[test]
    fn a_long_chain_stops_at_the_step_bound() {
        let entries: Vec<(String, Vec<String>)> = (0..200)
            .map(|step| (format!("a{step}"), vec![format!("a{}", step + 1)]))
            .collect();
        let lookup = |name: &str| {
            entries
                .iter()
                .find(|(key, _)| key == name)
                .map_or(AliasEntry::Absent, |(_, words)| AliasEntry::Defined(words))
        };
        let error = expand("a0", &[], &lookup, &|n| COMMANDS.contains(&n))
            .unwrap_err()
            .to_string();
        assert!(error.contains("more than 32 aliases"), "{error}");
    }

    #[test]
    fn quotes_and_commas_inside_an_element_stay_literal() {
        assert_eq!(
            run(&[("q", &["find", "--matches", "\"$1\""])], &["q", "a,b"]).unwrap(),
            words(&["find", "--matches", "\"a,b\""])
        );
    }
}
