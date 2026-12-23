//! `cat`: one whole document's source, byte for byte, on stdout.
//!
//! **Stdout holds the file and nothing else.** The command declares no
//! result, so it takes no `--format`, and it writes the answer's text through
//! [`norn_console::source`] with no view between them: no markup resolved, no
//! control character rewritten and no newline added. The command shows no
//! hash. A caller that will guard a later write makes the token from the
//! bytes printed, `sha256:` and their SHA-256, so the write is refused
//! unless the file still holds exactly those bytes. A token read through
//! `get --col content_hash` is the indexed file's at another moment and can
//! match text this command never printed. Every note and refusal goes to
//! stderr, and a refused document writes nothing to stdout.
use std::io;

use loomcli_core::{Command, Context, Inputs};
use norn_console::{CommandExample, HELP_COMMAND, HelpCommandFacts, literal};
use norn_wire::{CatParams, CatReport, ErrorDetail, VaultAnswer, Verb};

use super::Globals;
use super::dispatch::{Client, Effect};
use super::grammar::resolution_target;
use super::reads::{SELECT_HELP, notes, target_hint};
use super::select::{Selection, VaultOption};

/// The exit of a run whose reader closed stdout, as Loom ends one.
const CLOSED_PIPE: u8 = 141;

#[derive(Inputs)]
pub(super) struct Cat {
    #[inputs(flatten)]
    vault: VaultOption,
    /// The document, as a link names it: note or folder/note. Put a target that
    /// starts with a hyphen after --.
    #[argument]
    target: String,
}

pub(super) fn command(client: Client) -> Command<Cat> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} Prints the file's exact bytes, comments, line endings and final \
            newline included, and adds nothing. The file is read when the command runs, so \
            it can be newer than the index. A file over 8 MiB, or one that is not UTF-8, is \
            refused and prints nothing, as is one still changing after a short wait. A save \
            that pauses part-way can still print part-written. Use get for fields, a section \
            or a block. To guard a later write with the text printed, use sha256: and the \
            SHA-256 of the printed bytes as the content_hash condition's hash."
        ))
        .examples([
            CommandExample::new("cat --vault notes projects/plan"),
            CommandExample::new("cat --vault notes projects/plan > plan.md"),
            CommandExample::new("cat --vault notes -- -draft"),
        ]);
    Command::new("cat")
        .description("Print one whole document exactly as its file holds it.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Cat>()
        .action(move |ctx: Context<Cat>| {
            let client = client.clone();
            async move {
                let target = resolution_target(&ctx.inputs.target, "cat")?;
                let globals = ctx.globals::<Globals>()?;
                let selection = Selection::of(&ctx, &ctx.inputs.vault, &globals)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let address = selection.resolve(&mut link).await?.into_address();
                let answer: VaultAnswer<CatReport> = link
                    .call_with_next_step(
                        Verb::Cat,
                        &CatParams::new(address.clone(), target),
                        Some(&address),
                        Effect::of(Verb::Cat),
                        |error| match error.detail() {
                            ErrorDetail::AmbiguousTarget { head, .. } => Some(target_hint(head)),
                            _ => None,
                        },
                    )
                    .await?;
                match norn_console::source(&answer.report.text) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                        return client.finish(&ctx, CLOSED_PIPE).await;
                    }
                    Err(error) => {
                        return Err(ctx
                            .out
                            .fatal(literal(&format!("Writing the document failed: {error}."))));
                    }
                }
                let notes = notes(&answer);
                if !notes.is_empty() {
                    ctx.out.warn(notes).await?;
                }
                client.finish(&ctx, 0).await
            }
        })
}
