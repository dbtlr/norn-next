//! `norn token …`: add, list and revoke the bearer tokens this channel's host
//! accepts, over the shared verified dispatch.
//!
//! **The host mints; the client never sees a secret.** Each command is one
//! installation-scoped request on the native route. `token add` names a label
//! and the host draws the bytes and stores them in the channel's token file;
//! its report names the file the secret is read from, and nothing here prints
//! or logs the secret. A token command selects no vault.
//!
//! `token add` and `token revoke` change the token file, so an answer that
//! never arrives ends with exit 7 and the command is not sent again; `token
//! list` is a read.

use loomcli_core::{Command, Context, Error, GroupCommand, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TableConfig, literal,
    record_set, report_views, table,
};
use norn_wire::{
    ErrorDetail, ErrorEnvelope, TokenAddParams, TokenAddReport, TokenEntry, TokenLabel,
    TokenListParams, TokenListReport, TokenRevokeParams, TokenRevokeReport, Verb,
};
use serde_json::Value;

use super::dispatch::{Client, Effect};
use super::{Globals, usage};

const GLOBALS: &str = "See norn --help for global options.";

pub(super) fn command(client: Client) -> GroupCommand {
    Command::new("token")
        .description("Add, list and revoke the bearer tokens this host accepts.")
        .extend([HELP_COMMAND.value(HelpCommandFacts::new().details(
            "Every token command asks the running host, which mints each token and stores it \
             in the channel's token file. No command prints a secret: read a new token's \
             secret from the token file. Token commands are not MCP tools. \
             See norn --help for global options.",
        ))])
        .command(add(client.clone()))
        .command(list(client.clone()))
        .command(revoke(client))
}

fn help(details: &str, examples: &[&str]) -> HelpCommandFacts {
    HelpCommandFacts::new()
        .details(format!("{details} {GLOBALS}"))
        .examples(examples.iter().map(|example| CommandExample::new(*example)))
}

/// Why the token commands declare no `--vault`: the hint under Loom's
/// refusal of it (`lib.rs`).
pub(super) const NO_VAULT: &str = "Tokens belong to the installation, not to one vault.";

/// A label typed at the command line, read through the wire grammar before
/// anything is sent.
fn label(text: &str) -> Result<TokenLabel, Error> {
    TokenLabel::new(text).map_err(|e| usage(literal(&e.to_string())))
}

/// The command a next step names, with the invocation's own globals.
fn suggested(globals: &Globals, rest: &str) -> Option<String> {
    globals
        .invocation()
        .map(|command| format!("{command} token {rest}"))
}

// ---- add ---------------------------------------------------------------

#[derive(Inputs)]
struct Add {
    /// The label to store the new token under: lowercase letters, digits,
    /// `.`, `_` and `-`, at most 64 bytes.
    #[argument]
    label: String,
}

fn add(client: Client) -> Command<Add, ValueResult<TokenAddReport>> {
    Command::new("add")
        .description("Mint a token under a label.")
        .extend([HELP_COMMAND.value(help(
            "The host mints 32 random bytes and stores them in the token file under the \
             label, and accepts the token from the next request on. The secret is not \
             printed: read it from the token file the answer names, and give it to a client \
             through an environment variable rather than a command line. A label already in \
             use is refused.",
            &["token add laptop", "token add ci.runner"],
        ))])
        .inputs::<Add>()
        .result(report_views(added, TokenAddReport::clone))
        .action(move |ctx: Context<Add, ValueResult<TokenAddReport>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let label = label(&ctx.inputs.label)?;
                let mut link = client.connect(&ctx, &globals).await?;
                let report: TokenAddReport = link
                    .call_with_next_step(
                        Verb::TokenAdd,
                        &TokenAddParams::new(label),
                        None,
                        Effect::of(Verb::TokenAdd),
                        |error| taken_guidance(error, &globals),
                    )
                    .await?;
                ctx.out.results(report).await?;
                client.finish(&ctx, 0).await?;
                Ok(())
            }
        })
}

fn taken_guidance(error: &ErrorEnvelope, globals: &Globals) -> Option<String> {
    let ErrorDetail::TokenLabelTaken { label, .. } = error.detail() else {
        return None;
    };
    Some(match suggested(globals, &format!("revoke {label}")) {
        Some(command) => format!("Choose another label, or revoke the old token with {command}"),
        None => "Choose another label, or revoke the old token first".to_owned(),
    })
}

fn added(report: &TokenAddReport, _: &ViewContext) -> Result<String, Error> {
    let label = report.token.label.as_str();
    Ok(format!(
        "Added token \"{label}\", created {}.\nIts secret is in {} under {}. Give it to a \
         client through an environment variable, not a command line.\n",
        utc(report.token.created),
        literal(&report.tokens_file),
        table_header(&report.token.label),
    ))
}

/// The TOML table header a token is stored under. A label holding a dot is
/// quoted, as the token file writes it, so the header names one table.
fn table_header(label: &TokenLabel) -> String {
    let label = label.as_str();
    if label.contains('.') {
        format!("[tokens.\"{label}\"]")
    } else {
        format!("[tokens.{label}]")
    }
}

// ---- list --------------------------------------------------------------

fn list(client: Client) -> Command<loomcli_core::NoInputs, ValueResult<TokenListReport>> {
    Command::new("list")
        .description("List every stored token by label.")
        .extend([HELP_COMMAND.value(help(
            "Tokens are listed by label with the time each was created. Secrets are never \
             listed.",
            &["token list"],
        ))])
        .result(
            report_views(listed, TokenListReport::clone)
                .view(norn_console::TABLE, loomcli_core::View::new(grid)),
        )
        .action(
            move |ctx: Context<loomcli_core::NoInputs, ValueResult<TokenListReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let report: TokenListReport = link
                        .call(
                            Verb::TokenList,
                            &TokenListParams::new(),
                            None,
                            Effect::of(Verb::TokenList),
                        )
                        .await?;
                    ctx.out.results(report).await?;
                    client.finish(&ctx, 0).await?;
                    Ok(())
                }
            },
        )
}

fn listed(report: &TokenListReport, ctx: &ViewContext) -> Result<String, Error> {
    let entries = |token: &TokenEntry| -> Entries {
        vec![
            ("label".to_owned(), literal(token.label.as_str())),
            ("created".to_owned(), utc(token.created)),
        ]
    };
    let rows: Vec<Entries> = report.tokens.iter().map(entries).collect();
    record_set("label", &rows, ctx)
}

fn grid(report: &TokenListReport, ctx: &ViewContext) -> Result<String, Error> {
    if report.tokens.is_empty() {
        return Ok("No tokens are stored.\n".to_owned());
    }
    let columns = vec![
        Column::new("label").header("Label"),
        Column::new("created")
            .header("Created")
            .format(|value: &Value, _: &TokenEntry, _| {
                value.as_u64().map_or_else(String::new, utc)
            }),
    ];
    table(TableConfig::new().columns(columns)).render(&report.tokens, ctx)
}

// ---- revoke ------------------------------------------------------------

#[derive(Inputs)]
struct Revoke {
    /// The label of the token to revoke.
    #[argument]
    label: String,
}

fn revoke(client: Client) -> Command<Revoke, ValueResult<TokenRevokeReport>> {
    Command::new("revoke")
        .description("Revoke the token stored under a label.")
        .extend([HELP_COMMAND.value(help(
            "The token is removed from the token file, and the host refuses a request \
             presenting it from the next request on, with no restart. The last stored token \
             cannot be revoked: add another first.",
            &["token revoke laptop"],
        ))])
        .inputs::<Revoke>()
        .result(report_views(revoked, TokenRevokeReport::clone))
        .action(
            move |ctx: Context<Revoke, ValueResult<TokenRevokeReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    let label = label(&ctx.inputs.label)?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let report: TokenRevokeReport = link
                        .call_with_next_step(
                            Verb::TokenRevoke,
                            &TokenRevokeParams::new(label),
                            None,
                            Effect::of(Verb::TokenRevoke),
                            |error| revoke_guidance(error, &globals),
                        )
                        .await?;
                    ctx.out.results(report).await?;
                    client.finish(&ctx, 0).await?;
                    Ok(())
                }
            },
        )
}

fn revoke_guidance(error: &ErrorEnvelope, globals: &Globals) -> Option<String> {
    match error.detail() {
        ErrorDetail::TokenUnknownLabel { .. } => Some(match suggested(globals, "list") {
            Some(command) => format!("See the stored labels with {command}"),
            None => "List the stored tokens to see their labels".to_owned(),
        }),
        _ => None,
    }
}

fn revoked(report: &TokenRevokeReport, _: &ViewContext) -> Result<String, Error> {
    Ok(format!(
        "Revoked token \"{}\". The host refuses a request presenting it from now on.\n",
        report.label
    ))
}

// ---- time --------------------------------------------------------------

/// `seconds` since the Unix epoch as a UTC date and time,
/// `YYYY-MM-DD HH:MM:SS UTC`: the token file's `created`, as a person reads
/// it. The machine views keep the number.
pub(super) fn utc(seconds: u64) -> String {
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01: Howard Hinnant's
/// `civil_from_days`, over unsigned days since the stamp is never negative.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use loomcli_testing::{ViewValues, view_context};

    use super::*;

    /// The list is a record set, and says it is empty by its count alone.
    #[test]
    fn a_token_list_is_a_record_set() {
        let context = view_context(ViewValues::new());
        let shown = |tokens: &[(&str, u64)]| {
            let tokens = tokens
                .iter()
                .map(|(label, created)| TokenEntry::new(TokenLabel::new(label).unwrap(), *created));
            context.plain(&listed(&TokenListReport::new(tokens), &context).unwrap())
        };
        assert_eq!(
            shown(&[("default", 0), ("ci.runner", 1_753_900_000)]),
            "label    ci.runner\n\
             created  2025-07-30 18:26:40 UTC\n\
             \n\
             label    default\n\
             created  1970-01-01 00:00:00 UTC\n\
             \n\
             2 records\n"
        );
        assert_eq!(shown(&[]), "0 records\n");
    }

    #[test]
    fn a_stamp_reads_as_a_utc_date_and_time() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(utc(1_753_900_000), "2025-07-30 18:26:40 UTC");
        assert_eq!(utc(4_107_542_399), "2100-02-28 23:59:59 UTC");
    }

    #[test]
    fn a_dotted_label_names_one_table() {
        assert_eq!(
            table_header(&TokenLabel::new("laptop").unwrap()),
            "[tokens.laptop]"
        );
        assert_eq!(
            table_header(&TokenLabel::new("ci.runner").unwrap()),
            "[tokens.\"ci.runner\"]"
        );
    }
}
