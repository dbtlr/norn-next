//! The command graph as a person can find it, read from the graph Loom built
//! for this run: what the generated completion scripts offer and what the
//! manual page documents.
//!
//! Both generators read only this view, so neither keeps a grammar of its
//! own. A hidden command or option, such as the launch marker `norn serve`
//! takes from the client that starts a host, and a deprecated option stay
//! out of both, as they stay out of help.

use loomcli_core::{CommandGraph, CommandNode, InputSchema, OptionNode, Polarity};

/// One command a person can reach: the root, or a visible command under
/// visible commands, with its visible children and options.
pub(crate) struct Findable<'g> {
    pub node: &'g CommandNode,
    /// The words after the application name: empty for the root.
    pub path: Vec<&'g str>,
    pub children: Vec<&'g CommandNode>,
    pub options: Vec<Spelled<'g>>,
}

impl Findable<'_> {
    /// The path as one string: `""`, `find`, `vault register`.
    pub fn joined(&self) -> String {
        self.path.join(" ")
    }

    /// A group can forward a child's public option without advertising it
    /// itself. Consume its value while walking, but offer it only on the child.
    pub fn forwarded_values(&self) -> impl Iterator<Item = &str> {
        self.node.options.iter().filter_map(|option| {
            if !option.hidden() || option.deprecated().is_some() || !spelled(option).takes_next {
                return None;
            }
            let name = option.long()?;
            self.children
                .iter()
                .flat_map(|child| &child.options)
                .any(|child| {
                    !child.hidden() && child.deprecated().is_none() && child.long() == Some(name)
                })
                .then_some(name)
        })
    }
}

/// One option as the command line spells it.
pub(crate) struct Spelled<'g> {
    pub node: &'g OptionNode,
    /// The spellings help lists: the short one, then the long one and its
    /// visible aliases, each with its dashes.
    pub offered: Vec<String>,
    /// Every spelling the parser accepts, hidden aliases included.
    pub accepted: Vec<String>,
    /// `None` for a flag; for an option that takes a value, the closed set of
    /// values its schema publishes, empty when the set is open.
    pub value: Option<Vec<String>>,
    /// Whether the next word is its value. An option with an implied value
    /// takes one only attached, as `--name=value`.
    pub takes_next: bool,
}

impl Spelled<'_> {
    /// The description help prints for it.
    pub fn description(&self) -> &str {
        description(self.node).unwrap_or_default()
    }
}

/// Every findable command, the root first, then depth first in the order
/// the graph declares them.
pub(crate) fn commands(graph: &CommandGraph) -> Vec<Findable<'_>> {
    let mut found = Vec::new();
    walk(&graph.root, &mut found);
    found
}

fn walk<'g>(node: &'g CommandNode, found: &mut Vec<Findable<'g>>) {
    let children: Vec<&CommandNode> = node
        .children
        .iter()
        .map(AsRef::as_ref)
        .filter(|child| !child.hidden)
        .collect();
    found.push(Findable {
        node,
        path: node.path.iter().map(String::as_str).collect(),
        children: children.clone(),
        options: options(&node.options),
    });
    for child in children {
        walk(child, found);
    }
}

/// The options a person can find among `nodes`, in declaration order.
pub(crate) fn options(nodes: &[std::sync::Arc<OptionNode>]) -> Vec<Spelled<'_>> {
    nodes
        .iter()
        .map(AsRef::as_ref)
        .filter(|node| !node.hidden() && node.deprecated().is_none())
        .map(spelled)
        .collect()
}

fn spelled(node: &OptionNode) -> Spelled<'_> {
    // The graph stores spellings with their dashes and aliases bare.
    let mut offered: Vec<String> = node.short().iter().map(|s| (*s).to_owned()).collect();
    match node {
        OptionNode::Boolean(flag) => {
            let positive = flag.long.iter();
            let negative = flag.negative.iter();
            match flag.polarity {
                Polarity::Positive => offered.extend(positive.cloned()),
                Polarity::Negative => offered.extend(negative.cloned()),
                _ => offered.extend(positive.chain(negative).cloned()),
            }
        }
        other => offered.extend(other.long().map(str::to_owned)),
    }
    let dashed = |names: &[String]| -> Vec<String> {
        names.iter().map(|name| format!("--{name}")).collect()
    };
    offered.extend(dashed(node.visible_aliases()));
    let mut accepted = offered.clone();
    for alias in dashed(node.aliases()) {
        if !accepted.contains(&alias) {
            accepted.push(alias);
        }
    }
    let (value, takes_next) = match node {
        OptionNode::String(option) => (Some(choices(&option.schema)), option.implied.is_none()),
        OptionNode::Content(option) => (Some(choices(&option.schema)), option.implied.is_none()),
        _ => (None, false),
    };
    Spelled {
        node,
        offered,
        accepted,
        value,
        takes_next,
    }
}

/// The closed set of strings a schema publishes as `enum`, or as its items'
/// `enum` for a repeated input; empty for any other schema.
pub(crate) fn choices(schema: &InputSchema) -> Vec<String> {
    let Some(schema) = schema else {
        return Vec::new();
    };
    let listed = schema
        .get("enum")
        .or_else(|| schema.get("items").and_then(|items| items.get("enum")));
    listed
        .and_then(|values| values.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// An option's description, as every kind of option node carries it.
pub(crate) fn description(node: &OptionNode) -> Option<&str> {
    match node {
        OptionNode::String(option) => option.description.as_deref(),
        OptionNode::Content(option) => option.description.as_deref(),
        OptionNode::Boolean(option) => option.description.as_deref(),
        OptionNode::Count(option) => option.description.as_deref(),
        _ => None,
    }
}

/// Whether an option may be given more than once.
pub(crate) fn repeatable(node: &OptionNode) -> bool {
    match node {
        OptionNode::String(option) => option.multiple,
        OptionNode::Content(option) => option.multiple,
        _ => false,
    }
}

/// The names a command answers to on the command line: its name and every
/// alias, visible or not.
pub(crate) fn names(node: &CommandNode) -> impl Iterator<Item = &str> {
    node.name.iter().chain(&node.aliases).map(String::as_str)
}

/// The names a command is offered under: its name and its visible aliases.
pub(crate) fn offered_names(node: &CommandNode) -> impl Iterator<Item = &str> {
    node.name
        .iter()
        .chain(&node.visible_aliases)
        .map(String::as_str)
}

/// A small graph with one of each kind of declaration a generator must
/// keep or drop, for the generators' unit tests.
#[cfg(test)]
pub(crate) mod fixture {
    use std::sync::Arc;

    use loomcli_core::{Application, Arg, Command, CommandGraph, Opt};
    use loomcli_validators::one_of;

    /// Spellings and names no generated file may carry.
    pub const HIDDEN: [&str; 4] = ["secret-launch", "retired", "__answer", "covert"];

    pub fn graph() -> Arc<CommandGraph> {
        let leaf = Command::new("leaf")
            .description("A visible leaf.")
            .argument("shape", Arg::string().validate(one_of(["round", "flat"])))
            .option("mode", Opt::string().validate(one_of(["fast", "slow"])))
            .option("secret-launch", Opt::boolean().hidden())
            .option("retired", Opt::string().deprecated("Use --mode."))
            .action(|_| async { Ok(()) });
        let group = Command::new("group")
            .description("A visible group.")
            .command(leaf)
            .command(Command::new("covert").hidden().action(|_| async { Ok(()) }));
        Application::new("demo")
            .description("A demo application.")
            .command(group)
            .command(
                Command::new("__answer")
                    .hidden()
                    .action(|_| async { Ok(()) }),
            )
            .inspect()
            .expect("the demo graph builds")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_visible_commands_and_current_options_are_findable() {
        let graph = fixture::graph();
        let found = commands(&graph);
        let paths: Vec<String> = found.iter().map(Findable::joined).collect();
        assert_eq!(paths, ["", "group", "group leaf"]);
        let leaf = &found[2];
        let offered: Vec<&str> = leaf
            .options
            .iter()
            .flat_map(|option| option.offered.iter().map(String::as_str))
            .collect();
        assert_eq!(offered, ["--mode"]);
        assert_eq!(
            leaf.options[0].value.as_deref(),
            Some(&["fast".to_owned(), "slow".to_owned()][..])
        );
        assert_eq!(choices(&leaf.node.arguments[0].schema), ["round", "flat"]);
    }
}
