//! Compose one document's edits in the order the caller gives them.
use loomcli_core::{Command, Context, Error, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{DocumentEdit, DocumentPath, EditParams, Verb};

use super::dispatch::Client;
use super::plan::{self, Approval, Guards, Output, TextInput};
use super::reads::SELECT_HELP;
use super::select::VaultOption;
use super::usage;

#[derive(Inputs)]
#[inputs(exclusive(
    "replace",
    "replace-body",
    "replace-section",
    "append-to-section",
    "delete-section",
    "insert-before-heading",
    "insert-after-heading",
    "edit"
))]
pub(super) struct Edit {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Vault-relative document path, including its extension. Put a leading hyphen after --.
    #[argument]
    document: String,
    /// Replace this exact text. It must occur once.
    #[option]
    replace: Option<String>,
    /// Replace the entire body, keeping the frontmatter.
    #[option]
    replace_body: bool,
    /// Replace a section's body, keeping its heading.
    #[option]
    replace_section: Option<String>,
    /// Append text to the section with this heading.
    #[option]
    append_to_section: Option<String>,
    /// Remove this heading and its section.
    #[option]
    delete_section: Option<String>,
    /// Insert text before this heading line.
    #[option]
    insert_before_heading: Option<String>,
    /// Insert text after this heading line.
    #[option]
    insert_after_heading: Option<String>,
    #[inputs(flatten)]
    text: TextInput,
    /// Supply a native edit object as JSON. Repeat in execution order.
    #[option]
    edit: Vec<String>,
    #[inputs(flatten)]
    approval: Approval,
    #[inputs(flatten)]
    guards: Guards,
}

impl Edit {
    async fn edits(&self, host: &loomcli_core::Host) -> Result<Vec<DocumentEdit>, Error> {
        if self.delete_section.is_some() || !self.edit.is_empty() {
            if self.text.provided() {
                return Err(usage(
                    "Omit --content and --stdin with --delete-section or --edit.",
                ));
            }
            if let Some(heading) = &self.delete_section {
                return Ok(vec![DocumentEdit::delete_section(heading)]);
            }
            return self
                .edit
                .iter()
                .map(|word| {
                    serde_json::from_str(word)
                        .map_err(|e| usage(literal(&format!("Expected --edit JSON. {e}"))))
                })
                .collect();
        }
        let content = async {
            self.text
                .read(host)
                .await?
                .ok_or_else(|| usage("Supply --content TEXT or --stdin for a text edit."))
        };
        let edit = if let Some(old) = &self.replace {
            DocumentEdit::str_replace(old, content.await?)
        } else if self.replace_body {
            DocumentEdit::replace_body(content.await?)
        } else if let Some(heading) = &self.replace_section {
            DocumentEdit::replace_section(heading, content.await?)
        } else if let Some(heading) = &self.append_to_section {
            DocumentEdit::append_to_section(heading, content.await?)
        } else if let Some(heading) = &self.insert_before_heading {
            DocumentEdit::insert_before_heading(heading, content.await?)
        } else if let Some(heading) = &self.insert_after_heading {
            DocumentEdit::insert_after_heading(heading, content.await?)
        } else {
            return Err(usage(
                "Choose one edit such as --replace OLD. See norn edit --help.",
            ));
        };
        Ok(vec![edit])
    }
}

pub(super) fn command(client: Client) -> Command<Edit, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Choose one edit. Supply --content TEXT or --stdin except with --delete-section or --edit. \
            Body and section edits use the document's line endings. Headings resolve as in get. For several changes, repeat --edit JSON in order. Each sees the result of the preceding edit. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("edit notes/a.md --replace draft --content final"),
            CommandExample::new("edit notes/a.md --append-to-section Notes --stdin < update.txt"),
            CommandExample::new(r#"edit notes/a.md --edit '{"edit":"delete_section","heading":"Old"}' --edit '{"edit":"replace_section","heading":"Notes","content":"Done"}'"#),
        ]);
    Command::new("edit")
        .description("Change text in one document.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Edit>()
        .result(plan::views())
        .action(move |ctx: Context<Edit, Output>| {
            let client = client.clone();
            async move {
                let path = DocumentPath::new(&ctx.inputs.document)
                    .map_err(|e| usage(literal(&e.to_string())))?;
                let conditions = ctx.inputs.guards.conditions()?;
                let force = ctx.inputs.guards.force;
                let edits = ctx.inputs.edits(&ctx.host).await?;
                plan::document(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    &ctx.inputs.approval,
                    Verb::Edit,
                    move |vault, mode| {
                        EditParams::new(vault, mode, path, edits)
                            .with_conditions(conditions)
                            .with_force(force)
                    },
                )
                .await
            }
        })
}
