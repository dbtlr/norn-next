//! Which registered vault a vault-scoped command addresses.
//!
//! `--vault NAME` is the [`VaultOption`] set: a command that addresses one
//! registered vault flattens it into its inputs, and the root declares it too,
//! so `norn --vault NAME find` binds the name to `find`. A command that
//! selects no registered vault does not declare it, so its help does not list
//! it and the parse refuses it with exit 2. Before the first word or after
//! the command's name, Loom reports an unknown option and the hint from
//! `lib.rs` names the command and says why. The `vault` group declares a
//! hidden `--vault` too, so between the group and its subcommand the value
//! reaches a subcommand that takes one, and a subcommand that takes none
//! gets the same refusal and hint, which also names the commands that do
//! take it. The `token` group declares none, so its refusal is Loom's own,
//! unknown and with no hint.
//!
//! An explicit `--vault NAME` selects that registration with no lookup.
//! Otherwise the host resolves the working directory, or the `-C DIR`
//! directory, on the command's verified connection (ADR 0033). The client
//! never reads the registry or a vault to decide: it sends the directory as
//! the process sees it, and the host judges containment on canonical paths.
//!
//! A directory no registration contains is missing (21), naming the
//! directory and the setup command. A resolution the host refuses, such as
//! two registrations over one root, keeps its refusal: it is not evidence
//! that the directory is unregistered.

use std::path::PathBuf;

use loomcli_core::{Context, Error, Failure, FatalError, Inputs};
use norn_console::literal;
use norn_wire::{Directory, RegistrationTarget, ResolveParams, ResolveReport, VaultName, Verb};

use super::dispatch::{Effect, Link, shell_word, unavailable};
use super::{Globals, usage};

/// `--vault NAME`, shared by every command that addresses one registered
/// vault and by the root (`lib.rs`), where the parser holds it and binds it
/// to the command routing reaches.
#[derive(Default, Inputs)]
#[inputs(option_set)]
pub(crate) struct VaultOption {
    /// Select a registered vault by name.
    #[option]
    vault: Option<String>,
}

impl VaultOption {
    /// The `--vault` name, checked locally.
    pub(crate) fn named(&self) -> Result<Option<VaultName>, Error> {
        self.vault
            .as_deref()
            .map(|name| VaultName::new(name).map_err(|e| usage(literal(&e.to_string()))))
            .transpose()
    }
}

/// A vault-scoped command's selection, checked before any connection.
pub(crate) enum Selection<'a> {
    Named(VaultName),
    Directory(Directory, &'a Globals),
}

impl<'a> Selection<'a> {
    /// The explicit name, or else the directory to resolve.
    pub(crate) fn of<I, R>(
        ctx: &Context<I, R>,
        vault: &VaultOption,
        globals: &'a Globals,
    ) -> Result<Self, Error> {
        match vault.named()? {
            Some(name) => Ok(Selection::Named(name)),
            None => Ok(Selection::Directory(directory(ctx, globals)?, globals)),
        }
    }

    /// Keep the host's complete answer for every request in the invocation,
    /// including a retry or an approval sent on another connection.
    pub(crate) async fn resolve<R>(self, link: &mut Link<R>) -> Result<RegistrationTarget, Error> {
        let (directory, globals) = match self {
            Selection::Named(name) => return Ok(RegistrationTarget::Name(name)),
            Selection::Directory(directory, globals) => (directory, globals),
        };
        let params = ResolveParams::new(directory.clone());
        match link
            .call::<_, ResolveReport>(Verb::VaultResolve, &params, None, Effect::Reads)
            .await?
        {
            ResolveReport::Registered { registration, .. } => {
                Ok(RegistrationTarget::resolved(registration))
            }
            ResolveReport::None { suggested_name, .. } => {
                Err(unregistered(&directory, &suggested_name, globals))
            }
            _ => Err(unavailable(
                "The host answered with a resolution this build cannot read.",
            )),
        }
    }
}

/// The directory a command works from: `-C DIR`, or the process's own.
pub(crate) fn working_directory<I, R>(ctx: &Context<I, R>, globals: &Globals) -> PathBuf {
    globals
        .directory
        .clone()
        .unwrap_or_else(|| ctx.host.cwd.clone())
}

/// [`working_directory`], as the absolute UTF-8 directory the wire carries.
pub(crate) fn directory<I, R>(ctx: &Context<I, R>, globals: &Globals) -> Result<Directory, Error> {
    Directory::new(working_directory(ctx, globals)).map_err(|e| usage(literal(&e.to_string())))
}

/// Only offer a copyable command when the paths survive terminal rendering.
pub(crate) fn setup(directory: &Directory, globals: &Globals) -> String {
    match setup_command(directory, globals, &[], None) {
        Some(command) => format!("Run {command}"),
        None => "Run init from that directory with the same endpoint options.".to_owned(),
    }
}

/// The exact `init` command for `directory` on the same endpoint, with
/// `flags` and an explicit `--name`, or `None` where the terminal could not
/// show it to copy.
pub(crate) fn setup_command(
    directory: &Directory,
    globals: &Globals,
    flags: &[&str],
    name: Option<&VaultName>,
) -> Option<String> {
    let command = globals.invocation()?;
    if !norn_console::copyable(directory.as_str()) {
        return None;
    }
    let mut command = format!("{command} -C {} init", shell_word(directory.as_str()));
    for flag in flags {
        command.push(' ');
        command.push_str(flag);
    }
    if let Some(name) = name {
        command.push_str(&format!(" --name {}", shell_word(name.as_str())));
    }
    Some(command)
}

#[derive(Debug, Failure)]
#[failure(code = "unregistered", exit_code = 21)]
struct Unregistered {
    #[failure(base)]
    base: FatalError,
}

fn unregistered(directory: &Directory, suggested: &VaultName, globals: &Globals) -> Error {
    Error::from_failure(Unregistered {
        base: FatalError::new(literal(&format!(
            "No registered vault contains {}. Suggested name: \"{suggested}\". {}",
            directory.as_str(),
            setup(directory, globals)
        ))),
    })
}
