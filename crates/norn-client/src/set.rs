//! `set` writes one document or a conjunction expanded by the host.
use std::collections::HashMap;

use loomcli_core::{Command, Context, Error, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{AuthoredValue, DocumentPath, FieldChange, SetParams, Verb, WriteTarget};

use super::dispatch::Client;
use super::grammar::Filters;
use super::plan::{self, Approval, Guards, Output};
use super::reads::{FILTER_HELP, SELECT_HELP};
use super::usage;

#[derive(Inputs)]
pub(super) struct Set {
    /// One vault-relative document path, including its extension. Omit when filtering.
    #[argument]
    document: Option<String>,
    #[inputs(flatten)]
    filters: Filters,
    /// Assign FIELD=TEXT literally.
    #[option]
    set: Vec<String>,
    /// Assign FIELD=JSON with its exact type.
    #[option(name = "set-json")]
    set_json: Vec<String>,
    /// Append one element to a list as FIELD=JSON.
    #[option]
    push: Vec<String>,
    /// Remove all matching list elements as FIELD=JSON.
    #[option]
    pop: Vec<String>,
    /// Remove FIELD.
    #[option]
    remove: Vec<String>,
    #[inputs(flatten)]
    approval: Approval,
    #[inputs(flatten)]
    guards: Guards,
}

fn assignment<'a>(pair: &'a str, option: &str) -> Result<(&'a str, &'a str), Error> {
    pair.split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .ok_or_else(|| usage(format!("Use {option} FIELD=VALUE.")))
}

impl Set {
    fn target(&self) -> Result<WriteTarget, Error> {
        let filters = self.filters.predicates()?;
        match (&self.document, filters.is_empty()) {
            (Some(path), true) => DocumentPath::new(path)
                .map(WriteTarget::path)
                .map_err(|e| usage(literal(&e.to_string()))),
            (None, false) => Ok(WriteTarget::matching(filters)),
            _ => Err(usage(
                "Supply one document path or filters such as --where KEY=VALUE.",
            )),
        }
    }

    fn changes(&self) -> Result<Vec<FieldChange>, Error> {
        let mut changes = Vec::new();
        // Loom preserves order within each option only. Never silently
        // reorder two different operations on the same field.
        let mut options = HashMap::new();
        let mut record = |key, option| {
            if let Some(previous) = options.insert(key, option)
                && previous != option
            {
                return Err(usage(literal(&format!(
                    "Use only one change option for {key:?}. To combine {previous} and {option} in order, use an authored plan with norn apply."
                ))));
            }
            Ok(())
        };
        for pair in &self.set {
            let (key, value) = assignment(pair, "--set")?;
            record(key, "--set")?;
            changes.push(FieldChange::set(key, AuthoredValue::string(value)));
        }
        for (option, pairs, change) in [
            (
                "--set-json",
                &self.set_json,
                FieldChange::set as fn(String, AuthoredValue) -> FieldChange,
            ),
            ("--push", &self.push, FieldChange::push),
            ("--pop", &self.pop, FieldChange::pop),
        ] {
            for pair in pairs {
                let (key, value) = assignment(pair, option)?;
                record(key, option)?;
                let value = serde_json::from_str(value)
                    .map_err(|e| usage(literal(&format!("Use {option} FIELD=JSON. {e}"))))?;
                changes.push(change(key.to_owned(), value));
            }
        }
        for field in &self.remove {
            if field.is_empty() {
                return Err(usage("Use --remove FIELD."));
            }
            record(field.as_str(), "--remove")?;
            changes.push(FieldChange::remove(field));
        }
        if changes.is_empty() {
            return Err(usage(
                "Supply at least one change, such as --set FIELD=TEXT.",
            ));
        }
        Ok(changes)
    }
}

pub(super) fn command(client: Client) -> Command<Set, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Supply one document path or filters. {FILTER_HELP} \
            Use one kind of change per field. Repeat the same option to apply changes \
            in order. For mixed changes to one field, use an authored plan with norn apply. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("set notes/a.md --set status=done --dry-run"),
            CommandExample::new("set --where 'status=[draft, review]' --set-json checked=true"),
            CommandExample::new(r#"set notes/a.md --push 'tags="work"' --yes"#),
        ]);
    Command::new("set")
        .description("Change document frontmatter.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Set>()
        .result(plan::views())
        .action(move |ctx: Context<Set, Output>| {
            let client = client.clone();
            async move {
                let target = ctx.inputs.target()?;
                let changes = ctx.inputs.changes()?;
                let conditions = ctx.inputs.guards.conditions()?;
                let force = ctx.inputs.guards.force;
                plan::document(
                    &client,
                    &ctx,
                    &ctx.inputs.approval,
                    Verb::Set,
                    move |vault, mode| {
                        SetParams::new(vault, mode, target, changes)
                            .with_conditions(conditions)
                            .with_force(force)
                    },
                )
                .await
            }
        })
}
