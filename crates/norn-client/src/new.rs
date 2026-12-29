//! The host supplies defaults and resolves creation rules when planning.
use loomcli_core::{Command, Context, Error, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{AuthoredValue, DocumentPath, NewParams, NewSubject, ValueMap, Variables, Verb};

use super::dispatch::Client;
use super::grammar::assignment;
use super::plan::{self, Approval, Guards, Output, TextInput};
use super::reads::SELECT_HELP;
use super::select::VaultOption;
use super::usage;

#[derive(Inputs)]
#[inputs(requires("var", "as"), exclusive("set", "set-json"))]
pub(super) struct New {
    #[inputs(flatten)]
    vault: VaultOption,
    /// New vault-relative document path, including its extension. Put a leading hyphen after --.
    #[argument]
    document: Option<String>,
    /// Use this creation rule instead of the inbox.
    #[option(name = "as")]
    rule: Option<String>,
    /// Supply a rule variable as NAME=TEXT.
    #[option]
    var: Vec<String>,
    /// Supply a rule or inbox field as FIELD=TEXT.
    #[option]
    set: Vec<String>,
    /// Supply a rule or inbox field as FIELD=JSON with its exact type.
    #[option]
    set_json: Vec<String>,
    #[inputs(flatten)]
    text: TextInput,
    #[inputs(flatten)]
    approval: Approval,
    #[inputs(flatten)]
    guards: Guards,
}

impl New {
    fn fields(&self) -> Result<ValueMap, Error> {
        let mut fields = Vec::new();
        for pair in &self.set {
            let (key, value) = assignment(pair, "--set")?;
            fields.push((key.to_owned(), AuthoredValue::string(value)));
        }
        for pair in &self.set_json {
            let (key, value) = assignment(pair, "--set-json")?;
            let value = AuthoredValue::written(value)
                .map_err(|e| usage(literal(&format!("Use --set-json FIELD=JSON. {e}"))))?;
            fields.push((key.to_owned(), value));
        }
        ValueMap::new(fields).map_err(|e| usage(literal(&e.to_string())))
    }

    async fn subject(&self, host: &loomcli_core::Host) -> Result<NewSubject, Error> {
        if let Some(path) = &self.document {
            if self.rule.is_some() || !self.set.is_empty() || !self.set_json.is_empty() {
                return Err(usage(
                    "With a path, supply only the full text via --content or --stdin. Omit the path to use a rule or the inbox.",
                ));
            }
            let path = DocumentPath::new(path).map_err(|e| usage(literal(&e.to_string())))?;
            let content =
                self.text.read(host).await?.ok_or_else(|| {
                    usage("Supply --content TEXT or --stdin with the document path.")
                })?;
            return Ok(NewSubject::document(path, content));
        }
        let fields = self.fields()?;
        let Some(rule) = &self.rule else {
            return Ok(NewSubject::inbox(fields, self.text.read(host).await?));
        };
        if rule.is_empty() {
            return Err(usage("Supply --as RULE or omit it for the inbox."));
        }
        let mut variables = Vec::new();
        for pair in &self.var {
            let (key, value) = assignment(pair, "--var")?;
            variables.push((key.to_owned(), value.to_owned()));
        }
        let variables = Variables::new(variables).map_err(|e| usage(literal(&e.to_string())))?;
        Ok(NewSubject::by_rule(
            rule,
            variables,
            fields,
            self.text.read(host).await?,
        ))
    }
}

pub(super) fn command(client: Client) -> Command<New, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} With a path, supply full text via --content or --stdin. The host fills required defaults and refuses an occupied path. \
            Without a path, use --as RULE or capture in the inbox. Text then supplies the optional body. \
            Repeat --set or --set-json in field order. For mixed types use --set-json throughout, quoting strings as JSON. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("new notes/a.md --content '# A' --dry-run"),
            CommandExample::new("new --as task --var project=docs --set status=draft"),
            CommandExample::new("new --stdin < capture.txt"),
        ]);
    Command::new("new")
        .description("Create a document by path, creation rule or inbox.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<New>()
        .result(plan::views())
        .action(move |ctx: Context<New, Output>| {
            let client = client.clone();
            async move {
                let conditions = ctx.inputs.guards.conditions()?;
                let force = ctx.inputs.guards.force;
                let subject = ctx.inputs.subject(&ctx.host).await?;
                plan::document(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    &ctx.inputs.approval,
                    Verb::New,
                    move |vault, mode| {
                        NewParams::for_subject(vault, mode, subject)
                            .with_conditions(conditions)
                            .with_force(force)
                    },
                )
                .await
            }
        })
}
