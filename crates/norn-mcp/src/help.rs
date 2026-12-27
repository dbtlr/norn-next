//! Standalone MCP guidance. No native dispatch or vault selection.
use crate::message::present;
use crate::{Answer, Reply, Target, Tool};
use serde::Deserialize;
use serde_json::{Value, json};

/// What a client tells its model about the whole server, sent in the
/// 2025-11-25 `initialize` answer and in each 2026-07-28 `server/discover`
/// answer. Clients cut this short, some after 512 characters, so those hold
/// the way to change a vault safely. Each tool's description says the rest.
pub const INSTRUCTIONS: &str = "Norn reads and changes registered Markdown vaults. \
    Choose one with `vault_list`. Read with `find` and `get`. To change files, call `preview` \
    with a write tool's name as `action` and its own `arguments`. It writes nothing. Review \
    every change and warning in `structuredContent.report.review`. After approval, call the \
    write tool with the same arguments and the review's `approval` as `approve`. Without \
    `approve`, it writes immediately. After a lost reply, send an approved call again \
    unchanged.\n\n\
    A write without `approve` has no such protection: check the vault before you repeat it. \
    `vault_reload` and `vault_rebuild` preview with `dry_run`. Registration changes have no \
    preview, so get approval first. Check `isError`, then `structuredContent.unsatisfied`: \
    if it lists anything, the answer is partial. Call `help` for guides to reading, \
    filtering, editing, repair, setup and recovery.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    #[serde(default, deserialize_with = "present")]
    topic: Option<String>,
}

pub(super) fn tool() -> Tool {
    Tool::new(
        "help".into(),
        "List topics with `{}` or request one guide with `{\"topic\":\"repair\"}`. \
         Use filter for paging, repair for validation, control for setup or migrations \
         and recover for failures. No vault needed. Examples grant no access."
            .into(),
        json!({
            "type":"object",
            "properties":{"topic":{"type":"string","enum":names()}},
            "additionalProperties":false,
        }),
        Target::Help,
    )
}

pub(super) fn answer(reply: &Reply, arguments: &[u8]) -> Answer {
    let bad_request = || {
        reply.bad_request(format!(
            "Call `help` with `{{}}` or only a `topic` string. Choose one of {}.",
            names().join(", ")
        ))
    };
    let Ok(params) = serde_json::from_slice::<Params>(arguments) else {
        return bad_request();
    };
    let report = if let Some(name) = params.topic {
        let Some(topic) = TOPICS.iter().find(|t| t.name == name) else {
            return bad_request();
        };
        let (guide, examples) = (topic.content)();
        json!({"topic":topic.name,"guide":guide,"examples":examples})
    } else {
        json!({"topics":names()})
    };
    reply.report(report.to_string().as_bytes())
}

fn names() -> Vec<&'static str> {
    TOPICS.iter().map(|t| t.name).collect()
}

// Only build the examples for the requested job. Each one is checked against
// a paired, executable example in the installed skill by the process suite.
struct Topic {
    name: &'static str,
    content: fn() -> (String, Value),
}

const TOPICS: &[Topic] = &[
    Topic {
        name: "select",
        content: select,
    },
    Topic {
        name: "read",
        content: read,
    },
    Topic {
        name: "filter",
        content: filter,
    },
    Topic {
        name: "repair",
        content: repair,
    },
    Topic {
        name: "edit",
        content: edit,
    },
    Topic {
        name: "control",
        content: control,
    },
    Topic {
        name: "recover",
        content: recover,
    },
];

fn select() -> (String, Value) {
    (
        "Call vault_list. Check isError first. Read structuredContent or parse content[0].text \
         as the same JSON. Confirm the intended name and root in registrations. On each vault \
         request set vault.by to name and vault.name to the listed name in place of notes. \
         Names follow the current registration. If missing, ambiguous or changed, confirm \
         the selection again before proceeding."
            .into(),
        json!([{"name":"vault_list","arguments":{}}]),
    )
}

fn read() -> (String, Value) {
    (
        "Replace notes with the selected name. Request only needed columns. Empty columns \
         can return a large record. For a section use a target like projects/plan#Next steps \
         with empty columns. On ambiguity give the full path. To guard a write, read the \
         content_hash column and pass it in a content_hash condition. Check isError, then \
         structuredContent.unsatisfied and advisories. Nonempty unsatisfied means a partial \
         answer. Check report.document.fields.state before using fields.value. Compare text \
         bytes with byte_length and collection sizes with total for truncation. For several \
         notes send one get with a targets list in place of target. report.results holds \
         one entry per target in order, with its document.path. A missing or ambiguous \
         target keeps its place there. To read headings by name, add a sections list: \
         each record carries one entry a name, section, missing or ambiguous. For the \
         whole file unchanged call cat. report.text is its exact source and \
         report.content_hash guards a write."
            .into(),
        json!([
            {"name":"get","arguments":{
                "vault":{"by":"name","name":"notes"},"target":"projects/plan",
                "columns":[{"col":"field","key":"status"}]
            }},
            {"name":"cat","arguments":{
                "vault":{"by":"name","name":"notes"},"target":"projects/plan"
            }}
        ]),
    )
}

fn filter() -> (String, Value) {
    (
        "All predicates must match. Use the in operator for alternatives and empty columns \
         for paths only. Use starts_with, ends_with or contains for part of a frontmatter \
         value or list item. Case counts and there are no wildcards. The tag operator also \
         finds nested tags: area finds area/work. Use tag_exact for the complete name only. \
         Check isError and structuredContent.unsatisfied. Correct unknown fields even if \
         report.page.rows is empty. Repeat the same find with report.page.next unchanged as \
         after until null. Check report.page.moved before combining pages. Restart without \
         after if the cursor is refused. To write only while the same notes match, add a \
         match_set condition: match by stem, fields or created_stem, and expected as every \
         matching path, or [] for none yet."
            .into(),
        json!([{"name":"find","arguments":{
            "vault":{"by":"name","name":"notes"},
            "predicates":[{"op":"eq","key":"type","value":"note"}],
            "columns":[{"col":"field","key":"status"}],"limit":1
        }}]),
    )
}

const APPROVAL: &str = "Read every change, folder and warning in \
    structuredContent.report.review. links_unchecked names files that may lack other link \
    warnings. Only after approval call the write tool with the same arguments and \
    review.approval as approve. Without approve it writes immediately. vault/approval-refused \
    writes nothing: read the notes and error.detail.fresh, then get approval again. A review \
    without an approval cannot be applied. Check report.wrote and report.warnings. After a \
    lost reply see help on recover.";

fn repair() -> (String, Value) {
    (
        format!(
            "Check isError and structuredContent.unsatisfied before trusting validate. Read \
             report.by_kind even if has_errors is false. Set summary false for rows. \
             link/missing-anchor selects missing headings and blocks. Then preview the repair, \
             which writes nothing. Threshold declared admits schema fixes, default derived \
             unique answers too. Use suggested only for guesses you will review. {APPROVAL} \
             review.repair counts skipped findings, which stay unresolved. answer full beside \
             arguments lists each in report.plan.provenance.skipped. Validate again. For \
             another batch add review.repair.cursor as after."
        ),
        json!([
            {"name":"validate","arguments":{
                "vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"summary":true
            }},
            {"name":"preview","arguments":{"action":"repair","arguments":{
                "vault":{"by":"name","name":"notes"},"kinds":["link/broken"],"threshold":"declared"
            }}}
        ]),
    )
}

fn edit() -> (String, Value) {
    (
        format!(
            "Preview edit for text or set for fields. A preview writes nothing. new, move, \
             delete, rewrite_wikilink and apply take the same path. For str_replace, old_str \
             must match exactly once. For set give exactly one of path or where. In where, tag \
             also selects nested tags and tag_exact only the complete name. Check isError \
             first. A preview does not check for links added or broken by your new text. \
             {APPROVAL} Run validate after applying to check links."
        ),
        json!([
            {"name":"preview","arguments":{"action":"edit","arguments":{
                "vault":{"by":"name","name":"notes"},"path":"projects/plan.md",
                "edits":[{"edit":"str_replace","old_str":"Ship the release plan.","new_str":"Ship tomorrow."}]
            }}},
            {"name":"preview","arguments":{"action":"set","arguments":{
                "vault":{"by":"name","name":"notes"},"path":"projects/plan.md",
                "changes":[{"change":"set","field":"status","value":"done"}]
            }}}
        ]),
    )
}

fn control() -> (String, Value) {
    (
        "Preview init for a starter schema or vault_migrate to migrate control files. \
         Neither preview writes. Check isError and structuredContent.outcome. Only \
         scaffolded or migrated has something to approve. Neither reads a legacy \
         .norn/config.yaml: its rules stay inactive until written in .norn/schema.yaml. \
         Review the changes and warnings in structuredContent.report.review. After approval call init or vault_migrate \
         with the same arguments and review.approval as approve. Omitting approve requests \
         a fresh immediate write. vault/approval-refused writes nothing. Its \
         error.detail.fresh gives a new review to approve, a refusal or nothing_to_change. After a \
         lost reply send the same approved call again. Check \
         the actual outcome and reload_refused before assuming activation."
            .into(),
        json!([
            {"name":"preview","arguments":{"action":"init","arguments":{"vault":{"by":"name","name":"notes"}}}},
            {"name":"preview","arguments":{"action":"vault_migrate","arguments":{"vault":{"by":"name","name":"notes"}}}}
        ]),
    )
}

fn recover() -> (String, Value) {
    (
        "On isError inspect structuredContent.class, error.code, error.message and \
         error.detail. Correct bad arguments. Check vault_status for availability. Review \
         changed plans separately. After a lost reply to a write that carried approve, send \
         the same call again with the same approve. It makes the change, or report.outcome \
         already_applied says that the first call did. If vault/approval-refused has \
         error.detail.earlier, nothing more was written: recorded gives what became of each \
         file of the first call, and unchecked means that it may have written. Inspect those \
         files before approving error.detail.fresh, which could repeat an edit. Any other \
         write with a lost reply or unknown outcome can still finish. Never retry it blindly. \
         Inspect actual files and links. For vault/plan-interrupted inspect \
         error.detail.landed and cause. To finish it call preview with \
         action apply and error.detail.plan unchanged as plan in arguments, preserving \
         number spellings. Its already_landed warning lists the files already written. \
         Files under links_unchecked may have missing warnings. Identify them and check \
         the original preview. Continuing could redo a reversed edit. After approval send \
         the same arguments to apply with review.approval as approve. A plan that holds \
         control files also needs vault_reload."
            .into(),
        json!([{"name":"vault_status","arguments":{"vault":{"by":"name","name":"notes"}}}]),
    )
}
