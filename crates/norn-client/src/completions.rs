//! `norn completions SHELL`: a Bash, Zsh or Fish completion script, printed
//! on stdout and generated from the command graph this binary runs.
//!
//! **No second grammar.** Every command, option and closed set of values a
//! script offers is read from the built Loom graph through [`findable`], so a
//! command or option added to the grammar reaches the scripts with no edit
//! here, and a hidden or deprecated one never does. A script is plain text
//! that walks the typed words with the tables it carries; it never runs
//! `norn` while completing, so pressing Tab contacts no host and reads no
//! settings. The same build prints the same bytes.
//!
//! **Local.** Like `manpage`, this command touches no vault, reads no
//! settings file, dials no host and writes no file: the operator redirects
//! the output where their shell loads completions.

use loomcli_core::{Command, CommandGraph, Context, Inputs};
use loomcli_validators::one_of;
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, generated_text};

use super::findable::{self, Findable, Spelled};

/// The shells a script is generated for.
const SHELLS: [&str; 3] = ["bash", "zsh", "fish"];

/// Why `completions` declares no `--vault`: the hint under Loom's refusal of
/// it (`lib.rs`).
pub(super) const NO_VAULT: &str = "A completion script covers every vault.";

const HELP: &str = "The script is generated from this binary's command graph. It reads no \
    settings, starts no host and completes commands, options and their fixed values without \
    running norn. Print it again after an update. \
    To install it for your user, redirect it where your shell loads completions, then start a new \
    shell: for Bash with the bash-completion package, \
    ~/.local/share/bash-completion/completions/norn; for Zsh, a file named _norn in a directory \
    on fpath, such as ~/.zfunc with fpath=(~/.zfunc $fpath) before compinit in ~/.zshrc; for \
    Fish, ~/.config/fish/completions/norn.fish. \
    To load it for the current shell only, run source <(norn completions bash) or \
    source <(norn completions zsh), or norn completions fish | source.";

#[derive(Inputs)]
pub(crate) struct Shell {
    /// The shell to complete for.
    #[argument(validate = one_of(SHELLS))]
    shell: String,
}

pub(super) fn command() -> Command<Shell> {
    Command::new("completions")
        .description("Print a shell completion script for this command line.")
        .extend([
            HELP_COMMAND.value(HelpCommandFacts::new().details(HELP).examples([
                CommandExample::new(
                    "completions bash > ~/.local/share/bash-completion/completions/norn",
                ),
                CommandExample::new("completions zsh > ~/.zfunc/_norn"),
                CommandExample::new("completions fish > ~/.config/fish/completions/norn.fish"),
            ])),
        ])
        .inputs::<Shell>()
        .action(|context: Context<Shell>| async move {
            let script = script(&context.graph, &context.inputs.shell);
            context.out.render(&script, &generated_text()).await
        })
}

/// The script for `shell`, one of [`SHELLS`].
pub(crate) fn script(graph: &CommandGraph, shell: &str) -> String {
    let tables = Tables::read(graph);
    match shell {
        "zsh" => zsh(&tables),
        "fish" => fish(&tables),
        _ => bash(&tables),
    }
}

/// What every script carries, read from the graph.
struct Tables<'g> {
    /// The application's name, as the shell calls it.
    name: &'g str,
    /// A shell identifier derived from the name.
    id: String,
    commands: Vec<Findable<'g>>,
    globals: Vec<Spelled<'g>>,
}

impl<'g> Tables<'g> {
    fn read(graph: &'g CommandGraph) -> Self {
        let id = graph
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Tables {
            name: &graph.name,
            id,
            commands: findable::commands(graph),
            globals: findable::options(&graph.globals),
        }
    }

    /// `(path, word)` for every word that moves the walk from `path` into a
    /// child command, hidden aliases included, since the parser accepts them.
    fn steps(&self) -> Vec<(String, &'g str)> {
        let mut steps = Vec::new();
        for command in &self.commands {
            for child in &command.children {
                for word in findable::names(child) {
                    steps.push((command.joined(), word));
                }
            }
        }
        steps
    }

    /// `(path, spelling, values)` for every spelling of an option that takes
    /// the next word as its value; a global's path is `None`, matching any
    /// command.
    fn valued(&self) -> Vec<(Option<String>, &str, &[String])> {
        let mut valued = Vec::new();
        for command in &self.commands {
            for name in command.forwarded_values() {
                valued.push((Some(command.joined()), name, &[] as &[String]));
            }
            for option in command.options.iter().filter(|option| option.takes_next) {
                if let Some(values) = &option.value {
                    for spelling in &option.accepted {
                        valued.push((Some(command.joined()), spelling.as_str(), &values[..]));
                    }
                }
            }
        }
        for option in self.globals.iter().filter(|option| option.takes_next) {
            if let Some(values) = &option.value {
                for spelling in &option.accepted {
                    valued.push((None, spelling.as_str(), &values[..]));
                }
            }
        }
        valued
    }
}

/// The words a command offers where a word that is not an option is typed:
/// its children, or else the fixed values of its arguments.
fn words(command: &Findable<'_>) -> Vec<(String, String)> {
    if !command.children.is_empty() {
        return command
            .children
            .iter()
            .flat_map(|child| {
                let description = child.description.clone().unwrap_or_default();
                findable::offered_names(child)
                    .map(move |name| (name.to_owned(), description.clone()))
            })
            .collect();
    }
    command
        .node
        .arguments
        .iter()
        .flat_map(|argument| findable::choices(&argument.schema))
        .map(|value| (value, String::new()))
        .collect()
}

/// After `--` a leaf still accepts positional values, but a group no
/// longer accepts a subcommand.
fn word_pattern(command: &Findable<'_>) -> String {
    let path = quoted(&command.joined());
    if command.children.is_empty() {
        format!("{path}|{path}' --'")
    } else {
        path
    }
}

/// `text` in POSIX single quotes.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `text` in Fish single quotes.
fn fish_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\\', r"\\").replace('\'', r"\'"))
}

/// The POSIX `case` pattern for a step or a valued option at `path`, where
/// `None` matches every path.
fn pattern(path: Option<&str>, word: &str) -> String {
    match path {
        Some(path) => quoted(&format!("{path}|{word}")),
        None => format!("*{}", quoted(&format!("|{word}"))),
    }
}

/// The Fish `case` pattern, as [`pattern`]. Fish keeps a quoted `*` a
/// wildcard in `case` and globs an unquoted one against files. No word the
/// graph holds contains `*` or `?`, so nothing else is a wildcard.
fn fish_pattern(path: Option<&str>, word: &str) -> String {
    fish_quoted(&format!("{}|{word}", path.unwrap_or("*")))
}

const SH_HEADER: &str = "completion for @NAME@, generated by `@NAME@ completions @SHELL@` from \
the command graph of the\n# build that printed it. Print it again after updating @NAME@.\n";

fn header(shell_name: &str, shell: &str, tables: &Tables<'_>) -> String {
    format!(
        "# {shell_name} {}",
        SH_HEADER
            .replace("@NAME@", tables.name)
            .replace("@SHELL@", shell)
    )
}

/// The lookup functions Bash and Zsh share: whether a word enters a child
/// command, and whether an option takes the next word as its value.
fn posix_lookups(tables: &Tables<'_>, out: &mut String) {
    let id = &tables.id;
    out.push_str(&format!("\n_{id}_child() {{\n    case \"$1|$2\" in\n"));
    for (path, word) in tables.steps() {
        out.push_str(&format!(
            "        {}) return 0 ;;\n",
            pattern(Some(&path), word)
        ));
    }
    out.push_str("    esac\n    return 1\n}\n");

    out.push_str(&format!(
        "\n_{id}_takes_value() {{\n    case \"$1|$2\" in\n"
    ));
    for (path, spelling, _) in tables.valued() {
        out.push_str(&format!(
            "        {}) return 0 ;;\n",
            pattern(path.as_deref(), spelling)
        ));
    }
    out.push_str("    esac\n    return 1\n}\n");
}

fn bash(tables: &Tables<'_>) -> String {
    let id = &tables.id;
    let mut out = header("Bash", "bash", tables);
    posix_lookups(tables, &mut out);

    out.push_str(&format!(
        "\n_{id}_values() {{\n    REPLY=\n    case \"$1|$2\" in\n"
    ));
    for (path, spelling, values) in tables.valued() {
        if !values.is_empty() {
            out.push_str(&format!(
                "        {}) REPLY={} ;;\n",
                pattern(path.as_deref(), spelling),
                quoted(&values.join(" "))
            ));
        }
    }
    out.push_str("    esac\n}\n");

    out.push_str(&format!("\n_{id}_words() {{\n    case $1 in\n"));
    for command in &tables.commands {
        let words = words(command);
        if !words.is_empty() {
            let words: Vec<&str> = words.iter().map(|(word, _)| word.as_str()).collect();
            out.push_str(&format!(
                "        {}) REPLY={} ;;\n",
                word_pattern(command),
                quoted(&words.join(" "))
            ));
        }
    }
    out.push_str("        *) return 1 ;;\n    esac\n}\n");

    let globals: Vec<&str> = offered(&tables.globals);
    out.push_str(&format!("\n_{id}_options() {{\n    case $1 in\n"));
    for command in &tables.commands {
        let local = offered(&command.options);
        if !local.is_empty() {
            out.push_str(&format!(
                "        {}) REPLY={} ;;\n",
                quoted(&command.joined()),
                quoted(&local.join(" "))
            ));
        }
    }
    out.push_str(&format!(
        "        *) REPLY= ;;\n    esac\n    REPLY=\"$REPLY \"{}\n}}\n",
        quoted(&globals.join(" "))
    ));

    out.push_str(
        &BASH_MAIN
            .replace("@ID@", id)
            .replace("@NAME@", &quoted(tables.name)),
    );
    out
}

/// Every offered spelling of `options`, in order.
fn offered<'a>(options: &'a [Spelled<'_>]) -> Vec<&'a str> {
    options
        .iter()
        .flat_map(|option| option.offered.iter().map(String::as_str))
        .collect()
}

/// The walk Bash runs: the words before the cursor give the command path and
/// whether the cursor stands on an option's value. Bash splits `--opt=value`
/// at `=`, which the walk steps over.
const BASH_MAIN: &str = r#"
_@ID@() {
    local cur=${COMP_WORDS[COMP_CWORD]} at= word expect= i
    [[ $cur == = ]] && cur=
    for ((i = 1; i < COMP_CWORD; i++)); do
        word=${COMP_WORDS[i]}
        [[ $word == = ]] && continue
        if [[ -n $expect ]]; then
            expect=
            continue
        fi
        case $word in
            --) at="$at --"; break ;;
            -*=*) ;;
            -*) _@ID@_takes_value "$at" "$word" && expect=$word ;;
            *) _@ID@_child "$at" "$word" && at=${at:+$at }$word ;;
        esac
    done
    COMPREPLY=()
    if [[ -n $expect ]]; then
        _@ID@_values "$at" "$expect"
        [[ -n $REPLY ]] && COMPREPLY=($(compgen -W "$REPLY" -- "$cur"))
        return 0
    fi
    if [[ $at == *' --' && $cur == -* ]]; then return 0; fi
    if [[ $cur == -*=* ]]; then
        _@ID@_values "$at" "${cur%%=*}"
        [[ -n $REPLY ]] && COMPREPLY=($(compgen -W "$REPLY" -- "${cur#*=}"))
        return 0
    fi
    if [[ $cur == -* ]]; then
        _@ID@_options "$at"
        COMPREPLY=($(compgen -W "$REPLY" -- "$cur"))
        return 0
    fi
    _@ID@_words "$at" && COMPREPLY=($(compgen -W "$REPLY" -- "$cur"))
    return 0
}

complete -o default -F _@ID@ @NAME@
"#;

fn zsh(tables: &Tables<'_>) -> String {
    let id = &tables.id;
    let mut out = format!("#compdef {}\n", tables.name);
    out.push_str(&header("Zsh", "zsh", tables));
    posix_lookups(tables, &mut out);

    out.push_str(&format!(
        "\n_{id}_values() {{\n    reply=()\n    case \"$1|$2\" in\n"
    ));
    for (path, spelling, values) in tables.valued() {
        if !values.is_empty() {
            let values: Vec<String> = values.iter().map(|value| quoted(value)).collect();
            out.push_str(&format!(
                "        {}) reply=({}) ;;\n",
                pattern(path.as_deref(), spelling),
                values.join(" ")
            ));
        }
    }
    out.push_str("    esac\n}\n");

    let described = |entries: Vec<(String, String)>| -> String {
        entries
            .iter()
            .map(|(word, description)| {
                let word = word.replace(':', r"\:");
                if description.is_empty() {
                    quoted(&word)
                } else {
                    quoted(&format!("{word}:{description}"))
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    out.push_str(&format!("\n_{id}_words() {{\n    case $1 in\n"));
    for command in &tables.commands {
        let words = words(command);
        if !words.is_empty() {
            out.push_str(&format!(
                "        {}) reply=({}) ;;\n",
                word_pattern(command),
                described(words)
            ));
        }
    }
    out.push_str("        *) return 1 ;;\n    esac\n}\n");

    let option_entries = |options: &[Spelled<'_>]| -> Vec<(String, String)> {
        options
            .iter()
            .flat_map(|option| {
                option
                    .offered
                    .iter()
                    .map(|spelling| (spelling.clone(), option.description().to_owned()))
            })
            .collect()
    };
    out.push_str(&format!("\n_{id}_options() {{\n    case $1 in\n"));
    for command in &tables.commands {
        if !command.options.is_empty() {
            out.push_str(&format!(
                "        {}) reply=({}) ;;\n",
                quoted(&command.joined()),
                described(option_entries(&command.options))
            ));
        }
    }
    out.push_str(&format!(
        "        *) reply=() ;;\n    esac\n    reply+=({})\n}}\n",
        described(option_entries(&tables.globals))
    ));

    out.push_str(&ZSH_MAIN.replace("@ID@", id).replace("@NAME@", tables.name));
    out
}

/// The walk Zsh runs, as Bash's, over `words` up to `CURRENT`. It runs as an
/// autoloaded completion function, and registers itself when sourced.
const ZSH_MAIN: &str = r#"
_@ID@() {
    local cur=${words[CURRENT]} at= word expect= i
    local -a reply
    for (( i = 2; i < CURRENT; i++ )); do
        word=${words[i]}
        if [[ -n $expect ]]; then
            expect=
            continue
        fi
        case $word in
            --) at="$at --"; break ;;
            -*=*) ;;
            -*) _@ID@_takes_value "$at" "$word" && expect=$word ;;
            *) _@ID@_child "$at" "$word" && at=${at:+$at }$word ;;
        esac
    done
    if [[ -n $expect ]]; then
        _@ID@_values "$at" "$expect"
        if (( ${#reply} )); then compadd -a reply; else _files; fi
        return
    fi
    if [[ $at == *' --' && $cur == -* ]]; then _files; return; fi
    if [[ $cur == -*=* ]]; then
        _@ID@_takes_value "$at" "${cur%%=*}" || return 1
        _@ID@_values "$at" "${cur%%=*}"
        compset -P '*='
        if (( ${#reply} )); then compadd -a reply; else _files; fi
        return
    fi
    if [[ $cur == -* ]]; then
        _@ID@_options "$at"
        _describe -t options option reply
        return
    fi
    if _@ID@_words "$at"; then
        _describe -t commands command reply
    else
        _files
    fi
}

if [[ $zsh_eval_context[-1] == loadautofunc ]]; then
    _@ID@ "$@"
else
    compdef _@ID@ @NAME@
fi
"#;

fn fish(tables: &Tables<'_>) -> String {
    let id = &tables.id;
    let name = tables.name;
    let mut out = header("Fish", "fish", tables);

    let switch = |function: &str, cases: Vec<String>| -> String {
        let mut text = format!("\nfunction __{id}_{function}\n    switch \"$argv[1]|$argv[2]\"\n");
        if !cases.is_empty() {
            text.push_str(&format!(
                "        case {}\n            return 0\n",
                cases.join(" ")
            ));
        }
        text.push_str("    end\n    return 1\nend\n");
        text
    };
    out.push_str(&switch(
        "child",
        tables
            .steps()
            .into_iter()
            .map(|(path, word)| fish_pattern(Some(&path), word))
            .collect(),
    ));
    out.push_str(&switch(
        "takes_value",
        tables
            .valued()
            .into_iter()
            .map(|(path, spelling, _)| fish_pattern(path.as_deref(), spelling))
            .collect(),
    ));
    out.push_str(&FISH_MAIN.replace("@ID@", id));

    let complete = format!("complete -c {}", fish_quoted(name));
    for command in &tables.commands {
        let at = format!("__{id}_at {}", fish_quoted(&command.joined()));
        let words = words(command);
        if !command.children.is_empty() || !words.is_empty() {
            out.push_str(&format!("{complete} -n \"{at} words\" -f\n"));
        }
        for (word, description) in words {
            let described = if description.is_empty() {
                String::new()
            } else {
                format!(" -d {}", fish_quoted(&description))
            };
            out.push_str(&format!(
                "{complete} -n \"{at} words\" -a {}{described}\n",
                fish_quoted(&word)
            ));
        }
        for option in &command.options {
            out.push_str(&format!("{complete} -n \"{at}\"{}\n", fish_option(option)));
        }
    }
    for option in &tables.globals {
        out.push_str(&format!("{complete}{}\n", fish_option(option)));
    }
    out
}

/// The `complete` arguments that declare one option: its spellings, whether
/// it takes a value and which, and its description.
fn fish_option(option: &Spelled<'_>) -> String {
    let mut text = String::new();
    for spelling in &option.offered {
        match spelling.strip_prefix("--") {
            Some(long) => text.push_str(&format!(" -l {}", fish_quoted(long))),
            None => text.push_str(&format!(
                " -s {}",
                fish_quoted(spelling.trim_start_matches('-'))
            )),
        }
    }
    match &option.value {
        Some(values) if !values.is_empty() => {
            text.push_str(&format!(" -x -a {}", fish_quoted(&values.join(" "))));
        }
        Some(_) => text.push_str(" -r"),
        None => {}
    }
    if !option.description().is_empty() {
        text.push_str(&format!(" -d {}", fish_quoted(option.description())));
    }
    text
}

/// The walk Fish runs over the tokens before the cursor; `__ID_at PATH`
/// holds where the walk ends at `PATH`.
const FISH_MAIN: &str = r#"
function __@ID@_at
    set -l tokens (commandline -opc)
    set -e tokens[1]
    set -l at ''
    set -l expect 0
    for token in $tokens
        if test $expect = 1
            set expect 0
            continue
        end
        switch $token
            case '-*=*'
            case '-*'
                __@ID@_takes_value "$at" $token; and set expect 1
            case '*'
                if __@ID@_child "$at" $token
                    if test -z "$at"
                        set at $token
                    else
                        set at "$at $token"
                    end
                end
        end
    end
    # Fish needs the option declaration active to complete its value, but
    # must not offer subcommands in the value position.
    if test $expect = 1; and test "$argv[2]" = words
        return 1
    end
    test "$at" = "$argv[1]"
end

"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_a_single_quote_in_each_shell() {
        assert_eq!(quoted("it's"), r"'it'\''s'");
        assert_eq!(fish_quoted(r"it's \ ok"), r"'it\'s \\ ok'");
    }

    /// Every script offers what the graph declares and nothing it hides:
    /// no hidden command or option, and no deprecated option.
    #[test]
    fn scripts_carry_the_visible_graph_and_nothing_it_hides() {
        let graph = super::super::findable::fixture::graph();
        for shell in SHELLS {
            let text = script(&graph, shell);
            assert_eq!(text, script(&graph, shell), "{shell} is deterministic");
            for word in ["group", "leaf", "mode", "fast", "slow", "round", "flat"] {
                assert!(text.contains(word), "{shell} lacks {word}");
            }
            for hidden in super::super::findable::fixture::HIDDEN {
                assert!(!text.contains(hidden), "{shell} leaks {hidden}");
            }
        }
    }

    #[test]
    fn a_global_pattern_matches_any_path() {
        assert_eq!(pattern(None, "--port"), "*'|--port'");
        assert_eq!(pattern(Some("vault set"), "--watch"), "'vault set|--watch'");
        assert_eq!(fish_pattern(None, "--port"), "'*|--port'");
    }
}
