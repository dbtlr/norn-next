//! Commands whose link cascades the host computes with the rest of the plan.
use loomcli_core::{Command, Context, Error, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{
    DeleteParams, DocumentPath, MoveParams, MoveSubject, ResolutionTarget, RewriteWikilinkParams,
    Verb,
};

use super::dispatch::Client;
use super::plan::{self, Approval, Guards, Output};
use super::reads::SELECT_HELP;
use super::select::VaultOption;
use super::usage;

#[derive(Inputs)]
pub(super) struct Move {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Vault-relative source: a document path with its extension, or a folder.
    #[argument]
    from: String,
    /// Vault-relative destination of the same kind.
    #[argument]
    to: String,
    #[inputs(flatten)]
    approval: Approval,
    #[inputs(flatten)]
    guards: Guards,
}

pub(super) fn move_path(client: Client) -> Command<Move, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Give two document paths ending in .md or two folder paths. \
            A folder move takes the documents beneath it and lists other files left behind. \
            The preview shows each link rewrite and warns about skipped links. \
            Put option-like paths after --. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("move drafts/a.md notes/b.md --dry-run"),
            CommandExample::new("move -- -drafts archive"),
        ]);
    Command::new("move")
        .description("Move a document or folder and update links.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Move>()
        .result(plan::views())
        .action(move |ctx: Context<Move, Output>| {
            let client = client.clone();
            async move {
                let subject = MoveSubject::new(&ctx.inputs.from, &ctx.inputs.to)
                    .map_err(|e| usage(literal(&e.to_string())))?;
                let conditions = ctx.inputs.guards.conditions()?;
                let force = ctx.inputs.guards.force;
                plan::document(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    &ctx.inputs.approval,
                    Verb::Move,
                    move |vault, mode| {
                        MoveParams::new(vault, mode, subject)
                            .with_conditions(conditions)
                            .with_force(force)
                    },
                )
                .await
            }
        })
}

fn document_target(word: &str) -> Result<ResolutionTarget, Error> {
    let target = ResolutionTarget::new(word).map_err(|e| usage(literal(&e.to_string())))?;
    if target.anchor().is_some() {
        return Err(usage(
            "Name a whole document without an anchor. Each rewritten link keeps its own anchor.",
        ));
    }
    Ok(target)
}

#[derive(Inputs)]
#[inputs(exclusive("rewrite-to", "allow-broken-links"))]
pub(super) struct Delete {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Vault-relative document path, including its extension. Put a leading hyphen after --.
    #[argument]
    document: String,
    /// Retarget backlinks to this document, named without an anchor.
    #[option]
    rewrite_to: Option<String>,
    /// Leave backlinks as written even if they break.
    #[option]
    allow_broken_links: bool,
    #[inputs(flatten)]
    approval: Approval,
    #[inputs(flatten)]
    guards: Guards,
}

pub(super) fn delete(client: Client) -> Command<Delete, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Backlinks prevent deletion by default, even with --force. \
            Choose --rewrite-to TARGET to update both wikilinks and Markdown links, \
            keeping their anchors, or --allow-broken-links to leave them alone. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("delete notes/old.md --dry-run"),
            CommandExample::new("delete notes/old.md --rewrite-to notes/current"),
        ]);
    Command::new("delete")
        .description("Remove one document and check its backlinks.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Delete>()
        .result(plan::views())
        .action(move |ctx: Context<Delete, Output>| {
            let client = client.clone();
            async move {
                let path = DocumentPath::new(&ctx.inputs.document)
                    .map_err(|e| usage(literal(&e.to_string())))?;
                let rewrite = ctx
                    .inputs
                    .rewrite_to
                    .as_deref()
                    .map(document_target)
                    .transpose()?;
                let allow_broken = ctx.inputs.allow_broken_links;
                let conditions = ctx.inputs.guards.conditions()?;
                let force = ctx.inputs.guards.force;
                plan::document(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    &ctx.inputs.approval,
                    Verb::Delete,
                    move |vault, mode| {
                        let request = DeleteParams::new(vault, mode, path)
                            .with_conditions(conditions)
                            .with_force(force);
                        if let Some(target) = rewrite {
                            request.rewriting_to(target)
                        } else if allow_broken {
                            request.breaking_links()
                        } else {
                            request
                        }
                    },
                )
                .await
            }
        })
}

#[derive(Inputs)]
pub(super) struct RewriteWikilink {
    #[inputs(flatten)]
    vault: VaultOption,
    /// Current document target or missing document's path, without an anchor.
    #[argument]
    old: String,
    /// New target naming one existing document, without an anchor.
    #[argument]
    new: String,
    #[inputs(flatten)]
    approval: Approval,
    #[inputs(flatten)]
    guards: Guards,
}

pub(super) fn rewrite_wikilink(client: Client) -> Command<RewriteWikilink, Output> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Retarget wikilinks in bodies and frontmatter across the vault. \
            A missing old target selects broken wikilinks to that path. Ambiguous targets are refused. \
            Anchors, titles, embed markers and Markdown links stay as written. \
            Put option-like targets after --. {}",
            plan::HELP
        ))
        .examples([
            CommandExample::new("rewrite-wikilink drafts/a notes/b --dry-run"),
            CommandExample::new("rewrite-wikilink 'Old name' 'New name'"),
        ]);
    Command::new("rewrite-wikilink")
        .description("Retarget wikilinks to another document.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<RewriteWikilink>()
        .result(plan::views())
        .action(move |ctx: Context<RewriteWikilink, Output>| {
            let client = client.clone();
            async move {
                let old = document_target(&ctx.inputs.old)?;
                let new = document_target(&ctx.inputs.new)?;
                let conditions = ctx.inputs.guards.conditions()?;
                let force = ctx.inputs.guards.force;
                plan::document(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    &ctx.inputs.approval,
                    Verb::RewriteWikilink,
                    move |vault, mode| {
                        RewriteWikilinkParams::new(vault, mode, old, new)
                            .with_conditions(conditions)
                            .with_force(force)
                    },
                )
                .await
            }
        })
}
