//! `norn audit …`: the records of a vault's audit history ([`query`]), the
//! same as JSON Lines ([`export`]), the histories no registration names, and
//! the one way to delete one.
//!
//! **A purge is a person's own decision.** Without `--approve` it deletes
//! nothing. The host then answers what would go and the token to give back, as
//! a refusal, so a script cannot take it for a deletion. Nothing prompts, no
//! other flag approves, and no MCP tool does this. The archive is named by its
//! whole ID: neither a vault's name nor a path reaches one.

use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, literal, record, record_set,
    report_views,
};
use norn_wire::{
    ArchiveContents, ArchiveFile, ArchiveToPurge, AuditArchive, AuditArchivesParams,
    AuditArchivesReport, AuditPurgeParams, AuditPurgeRefusal, AuditPurgeReport, ErrorDetail,
    ErrorEnvelope, HistoryId, Verb,
};

use super::dispatch::{Client, Effect};
use super::{Globals, usage};

mod export;
pub(crate) mod query;

const GLOBALS: &str = "See norn --help for global options.";

/// Why these commands declare no `--vault`: the hint under Loom's refusal of
/// it (`lib.rs`).
pub(super) const NO_VAULT: &str =
    "No registered vault has an archive: an archive is named by its history ID.";

pub(super) fn command(client: Client) -> Command<query::List, query::Listing> {
    let command = Command::new("audit")
        .description("Read the history of the changes Norn made to a vault.")
        .extend([HELP_COMMAND.value(help(
            "Lists records and marks newest first. A record is one change Norn made or refused: \
             its command, files, changed fields and outcome. A mark is an event such as a gap. \
             Edits made outside Norn are not in it. Select a vault with --vault NAME, or run \
             inside one. Different filters must all match, and gap and recovery marks are shown \
             whatever they are. Times are shown in UTC. A day or a time given without an offset \
             is in the host's time zone. A list never shows stored text: name one record with \
             --record to read it.",
            &[
                "audit --vault notes",
                "audit --vault notes --path projects/plan.md --since 2026-12-01",
                "audit --vault notes --outcome failed --outcome interrupted",
                "audit --vault notes --record 00112233445566778899aabbccddeeff",
                "audit --history 00112233445566778899aabbccddeeff",
            ],
        ))]);
    query::listing(command)
        .command(export::command(client.clone()))
        .command(archives(client.clone()))
        .command(purge(client.clone()))
        .action(move |ctx| query::list(client.clone(), ctx))
}

fn help(details: &str, examples: &[&str]) -> HelpCommandFacts {
    HelpCommandFacts::new()
        .details(format!("{details} {GLOBALS}"))
        .examples(examples.iter().map(|example| CommandExample::new(*example)))
}

fn history(text: &str) -> Result<HistoryId, Error> {
    HistoryId::new(text).map_err(|_| {
        usage(
            "Name one archive by its whole history ID, 32 lowercase hexadecimal digits, as norn \
             audit archives prints it.",
        )
    })
}

// ---- archives ----------------------------------------------------------

#[derive(Inputs)]
struct Archives {
    /// Set the page or batch size.
    #[option]
    limit: Option<String>,
    /// Continue from the cursor the previous page printed.
    #[option]
    cursor: Option<String>,
}

impl Archives {
    fn params(&self) -> Result<AuditArchivesParams, Error> {
        let mut params = AuditArchivesParams::new();
        if let Some(limit) = &self.limit {
            let limit = limit.parse().ok().filter(|limit| *limit > 0);
            let limit = limit.ok_or_else(|| usage("Supply a positive integer for --limit."))?;
            params = params.with_limit(limit);
        }
        if let Some(cursor) = &self.cursor {
            let cursor = HistoryId::new(cursor)
                .map_err(|_| usage("Use the cursor the previous page printed, unchanged."))?;
            params = params.with_after(cursor);
        }
        Ok(params)
    }
}

fn archives(client: Client) -> Command<Archives, ValueResult<AuditArchivesReport>> {
    Command::new("archives")
        .description("List the audit histories no registration names.")
        .extend([HELP_COMMAND.value(help(
            "Each archive is listed with its history ID, its vault's last name and root, how \
             many records it holds, the time they span and how long it keeps them. An archive \
             that cannot be read is listed with the cause. Listing changes no file.",
            &["audit archives", "audit archives --limit 20"],
        ))])
        .inputs::<Archives>()
        .result(report_views(listed, AuditArchivesReport::clone))
        .action(
            move |ctx: Context<Archives, ValueResult<AuditArchivesReport>>| {
                let client = client.clone();
                async move {
                    let globals = ctx.globals::<Globals>()?;
                    let params = ctx.inputs.params()?;
                    let mut link = client.connect(&ctx, &globals).await?;
                    let report: AuditArchivesReport = link
                        .call(
                            Verb::AuditArchives,
                            &params,
                            None,
                            Effect::of(Verb::AuditArchives),
                        )
                        .await?;
                    ctx.out.results(report).await?;
                    client.finish(&ctx, 0).await
                }
            },
        )
}

fn listed(report: &AuditArchivesReport, ctx: &ViewContext) -> Result<String, Error> {
    let rows = report.archives.iter().map(fields).map(super::vault::row);
    let rows: Vec<Entries> = rows.collect();
    let mut text = record_set("history", &rows, ctx)?;
    if let Some(next) = &report.next {
        text.push_str(&format!("More archives. Continue with --cursor {next}\n"));
    }
    Ok(text)
}

/// One archive as the fields of a record. One that holds no record has no
/// dates, and one that cannot be read says why.
fn fields(archive: &AuditArchive) -> super::vault::Fields {
    let mut fields = vec![("history", archive.history.to_string())];
    match &archive.contents {
        ArchiveContents::Readable {
            vault,
            root,
            records,
            oldest_unix_ms,
            newest_unix_ms,
            max_age_days,
            ..
        } => {
            fields.extend([
                ("vault", format!("\"{}\"", literal(vault.as_str()))),
                ("root", literal(&root.as_path().to_string_lossy())),
                ("records", records.to_string()),
            ]);
            fields.extend(oldest_unix_ms.map(|oldest| ("from", utc(oldest))));
            fields.extend(newest_unix_ms.map(|newest| ("to", utc(newest))));
            fields.push(("kept", super::vault::kept(*max_age_days)));
        }
        ArchiveContents::Unreadable { cause, detail, .. } => {
            fields.extend([("cause", cause.to_string()), ("detail", literal(detail))]);
        }
        other => fields.push(("contents", super::vault::data(&serde_json::json!(other)))),
    }
    fields
}

/// One archive, as the refusal of an unapproved purge shows it.
fn shown(archive: &AuditArchive) -> String {
    let about = match &archive.contents {
        ArchiveContents::Readable {
            vault,
            root,
            records,
            oldest_unix_ms,
            newest_unix_ms,
            max_age_days,
            ..
        } => {
            let held = match (records, oldest_unix_ms, newest_unix_ms) {
                (0, ..) => "none".to_owned(),
                (_, Some(oldest), Some(newest)) => {
                    format!("{records}, from {} to {}", utc(*oldest), utc(*newest))
                }
                _ => records.to_string(),
            };
            let kept = super::vault::kept(*max_age_days);
            format!(
                "  Last vault: \"{}\" at {}\n  Records: {held}\n  Kept: {kept}\n",
                literal(vault.as_str()),
                literal(&root.as_path().to_string_lossy()),
            )
        }
        ArchiveContents::Unreadable { cause, detail, .. } => {
            format!("  Cannot be read ({cause}): {}\n", literal(detail))
        }
        other => format!("  {}\n", super::vault::data(&serde_json::json!(other))),
    };
    format!("{}\n{about}", archive.history)
}

/// `milliseconds` since the Unix epoch as a UTC date and time. A clock before
/// it, or past what a date is written for, is shown as the number it is.
fn utc(milliseconds: i64) -> String {
    const LAST: u64 = 253_402_300_799;
    u64::try_from(milliseconds)
        .map(|milliseconds| milliseconds / 1000)
        .ok()
        .filter(|seconds| *seconds <= LAST)
        .map_or_else(|| format!("{milliseconds} ms"), super::token::utc)
}

// ---- purge -------------------------------------------------------------

#[derive(Inputs)]
struct Purge {
    /// The archive's history ID, as norn audit archives prints it.
    #[argument]
    history: String,
    /// Approve exactly what the command shows without this, by its token.
    #[option]
    approve: Option<String>,
}

fn purge(client: Client) -> Command<Purge, ValueResult<AuditPurgeReport>> {
    Command::new("purge")
        .description("Delete one archived audit history for good.")
        .extend([HELP_COMMAND.value(help(
            "Without --approve it deletes nothing: it shows the archive, every file that would \
             go and the token that approves exactly that. Give the token back with --approve to \
             delete them. Nothing can bring the records back. No other flag approves a purge, \
             and the history of a registered vault is refused. Run the command again to finish \
             a purge that was interrupted.",
            &[
                "audit purge 00112233445566778899aabbccddeeff",
                "audit purge 00112233445566778899aabbccddeeff --approve purge-0123456789abcdef",
            ],
        ))])
        .inputs::<Purge>()
        .result(report_views(purged, AuditPurgeReport::clone))
        .action(move |ctx: Context<Purge, ValueResult<AuditPurgeReport>>| {
            let client = client.clone();
            async move {
                let globals = ctx.globals::<Globals>()?;
                let history = history(&ctx.inputs.history)?;
                let params = AuditPurgeParams::new(history, ctx.inputs.approve.clone());
                let endpoint = (globals.port.is_some() || globals.config.is_some())
                    .then(|| globals.invocation())
                    .flatten();
                let mut link = client.connect(&ctx, &globals).await?;
                let report: AuditPurgeReport = link
                    .call_with_next_step(
                        Verb::AuditPurge,
                        &params,
                        None,
                        // Without an approval it can finish an approved one.
                        Effect::of(Verb::AuditPurge),
                        |error| what_would_go(error, endpoint.as_deref()),
                    )
                    .await?;
                ctx.out.results(report).await?;
                client.finish(&ctx, 0).await
            }
        })
}

/// What the refused purge would delete, for a person to decide on, and how to
/// reach the same host again.
fn what_would_go(error: &ErrorEnvelope, endpoint: Option<&str>) -> Option<String> {
    let ErrorDetail::AuditPurgeRefused { refused, .. } = error.detail() else {
        return None;
    };
    let mut text = match refused {
        AuditPurgeRefusal::Unapproved { would_delete, .. }
        | AuditPurgeRefusal::ApprovalStale { would_delete, .. } => {
            // A refusal is one line: a line break in it is shown as a character.
            let told = told(would_delete);
            let parts: Vec<_> = told.lines().map(str::trim).collect();
            format!("It would delete history {}. ", parts.join("; "))
        }
        _ => String::new(),
    };
    if let Some(endpoint) = endpoint {
        text.push_str(&format!(
            "To reach the same host, start each norn command above with `{endpoint}`."
        ));
    }
    (!text.is_empty()).then(|| text.trim_end().to_owned())
}

fn told(archive: &ArchiveToPurge) -> String {
    let files: Vec<_> = archive.files.iter().map(file).collect();
    format!(
        "{}  Directory: {}\n  Files: {}\n",
        shown(&archive.archive),
        literal(&archive.directory),
        files.join(", ")
    )
}

fn file(file: &ArchiveFile) -> String {
    format!("{} ({} bytes)", literal(&file.name), file.bytes)
}

fn purged(report: &AuditPurgeReport, ctx: &ViewContext) -> Result<String, Error> {
    Ok(match report {
        AuditPurgeReport::Purged { deleted, .. } => {
            let mut fields = fields(&deleted.archive);
            fields.push(("directory", literal(&deleted.directory)));
            if !deleted.files.is_empty() {
                let files: Vec<_> = deleted.files.iter().map(file).collect();
                fields.push(("files", files.join("\n")));
            }
            format!(
                "Purged. These are deleted for good:\n\n{}",
                record("history", &fields, ctx)?
            )
        }
        AuditPurgeReport::Finished { history, .. } => format!(
            "Finished an earlier purge of history {history}. What was left of it is deleted.\n"
        ),
        other => format!("{}\n", super::vault::data(&serde_json::json!(other))),
    })
}

#[cfg(test)]
mod tests {
    use loomcli_testing::{ViewValues, view_context};
    use norn_wire::{ArchivedRecords, AuditFault, AuditMaxAge, VaultName, VaultRoot};

    use super::*;

    fn id() -> HistoryId {
        HistoryId::from_bytes([1; 16])
    }

    fn archive(count: u64, started_unix_ms: Option<(i64, i64)>, days: Option<i64>) -> AuditArchive {
        AuditArchive::readable(
            id(),
            (
                VaultName::new("notes").unwrap(),
                VaultRoot::new("/srv/no\u{1b}[2Jtes").unwrap(),
            ),
            ArchivedRecords {
                count,
                started_unix_ms,
            },
            days.map(|days| AuditMaxAge::new(days).unwrap()),
        )
    }

    /// What `human` prints of `value`, uncoloured.
    fn said<T>(human: fn(&T, &ViewContext) -> Result<String, Error>, value: &T) -> String {
        let context = view_context(ViewValues::new());
        context.plain(&human(value, &context).unwrap())
    }

    /// The list is a record set: an archive with no record has no dates, one
    /// that cannot be read says why, and nothing a path holds reaches the
    /// terminal.
    #[test]
    fn a_list_of_archives_is_a_record_set() {
        let used = archive(2, Some((1_753_900_000_123, 1_753_900_060_000)), Some(30));
        let torn = AuditArchive::unreadable(id(), AuditFault::Damaged, "torn\u{1b}[2J");
        let archives = vec![used, archive(0, None, Some(1)), torn];
        let id = id();
        assert_eq!(
            said(
                listed,
                &AuditArchivesReport::new(archives, Some(id.clone()))
            ),
            format!(
                "history  {id}\n\
                 vault    \"notes\"\n\
                 root     /srv/no\\u001b[2Jtes\n\
                 records  2\n\
                 from     2025-07-30 18:26:40 UTC\n\
                 to       2025-07-30 18:27:40 UTC\n\
                 kept     for 30 days\n\
                 \n\
                 history  {id}\n\
                 vault    \"notes\"\n\
                 root     /srv/no\\u001b[2Jtes\n\
                 records  0\n\
                 kept     for 1 day\n\
                 \n\
                 history  {id}\n\
                 cause    damaged\n\
                 detail   torn\\u001b[2J\n\
                 \n\
                 3 records\n\
                 More archives. Continue with --cursor {id}\n"
            )
        );
        let none = AuditArchivesReport::new(Vec::new(), None);
        assert_eq!(said(listed, &none), "0 records\n");
        for (clock, told) in [(-5, "-5 ms"), (i64::MAX, "9223372036854775807 ms")] {
            assert_eq!(utc(clock), told);
        }
    }

    /// A purge shows the archive it deleted with its directory and each file.
    #[test]
    fn a_purge_shows_what_it_deleted() {
        let files = vec![
            ArchiveFile::new("history.sqlite3", 4096),
            ArchiveFile::new("odd\u{1b}[2J", 7),
        ];
        let deleted = ArchiveToPurge::new(archive(0, None, None), "/data/audit/x", files);
        assert_eq!(
            said(purged, &AuditPurgeReport::purged(deleted)),
            format!(
                "Purged. These are deleted for good:\n\
                 \n\
                 history    {}\n\
                 vault      \"notes\"\n\
                 root       /srv/no\\u001b[2Jtes\n\
                 records    0\n\
                 kept       forever\n\
                 directory  /data/audit/x\n\
                 files      history.sqlite3 (4096 bytes)\n\
                 \x20          odd\\u001b[2J (7 bytes)\n",
                id()
            )
        );
    }

    /// An unapproved purge shows what would go and the endpoint it was asked
    /// at, and every other refusal the endpoint alone.
    #[test]
    fn a_refused_purge_shows_what_would_go() {
        let would_delete = ArchiveToPurge::new(
            archive(2, Some((1_753_900_000_123, 1_753_900_060_000)), Some(30)),
            "/data/audit/x",
            vec![ArchiveFile::new("odd\u{1b}[2J", 7)],
        );
        let refused = |refused| {
            ErrorEnvelope::new("refused", ErrorDetail::audit_purge_refused(id(), refused))
        };
        let unapproved = refused(AuditPurgeRefusal::unapproved(would_delete, "purge-1"));
        let text = what_would_go(&unapproved, Some("norn --port 4100")).unwrap();
        for part in [
            "Last vault: \"notes\" at /srv/no",
            "Records: 2, from 2025-07-30 18:26:40 UTC to 2025-07-30 18:27:40 UTC",
            "Kept: for 30 days",
            "/data/audit/x",
            "(7 bytes)",
            "norn --port 4100",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!text.contains(char::is_control), "{text:?}");
        let one_day = ArchiveToPurge::new(archive(0, None, Some(1)), "/data/audit/x", vec![]);
        let unapproved = refused(AuditPurgeRefusal::unapproved(one_day, "purge-1"));
        let text = what_would_go(&unapproved, None).unwrap();
        assert!(text.contains("Kept: for 1 day;"), "{text}");
        let unknown = refused(AuditPurgeRefusal::unknown());
        assert_eq!(what_would_go(&unknown, None), None);
    }

    #[test]
    fn only_a_whole_id_names_an_archive() {
        assert_eq!(history(id().as_str()).unwrap(), id());
        for refused in ["", "notes", "0101", "../x", "/data/audit/x"] {
            assert!(history(refused).is_err(), "{refused:?}");
        }
        let page = |limit: Option<&str>, cursor: Option<&str>| {
            Archives {
                limit: limit.map(str::to_owned),
                cursor: cursor.map(str::to_owned),
            }
            .params()
        };
        let asked = AuditArchivesParams::new().with_limit(5).with_after(id());
        assert_eq!(page(Some("5"), Some(id().as_str())).unwrap(), asked);
        assert!(page(Some("0"), None).is_err());
        assert!(page(None, Some("x")).is_err());
    }
}
