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
    Choose one with `vault_list`. Read with `find` and `get`. To change documents, call a \
    tool's `_preview` form, which writes nothing, and review its paths, changes and \
    warnings. After approval, pass `structuredContent.report.plan` unchanged to `apply` as \
    `plan`. `init` and `vault_migrate` instead take `structuredContent.report.approval` \
    as `approve`. Other \
    write calls plan again and write immediately. After a lost reply, check the vault \
    before trying again.\n\n\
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
         value or list item. Case counts and there are no wildcards. The tag operator also finds nested tags: area finds \
         area/work. Use tag_exact for the complete name only. Check isError and structuredContent.unsatisfied. Correct unknown \
         fields even if report.page.rows is empty. Repeat the same find with report.page.next \
         unchanged as after until null. Check report.page.moved before combining pages. \
         Restart without after if the cursor is refused. To write only while the same notes \
         match, add a match_set condition: match by stem, fields or created_stem, and expected \
         as every matching path, or [] for none yet."
            .into(),
        json!([{"name":"find","arguments":{
            "vault":{"by":"name","name":"notes"},
            "predicates":[{"op":"eq","key":"type","value":"note"}],
            "columns":[{"col":"field","key":"status"}],"limit":1
        }}]),
    )
}

const APPROVAL: &str = "Review operations, transitions and rewrite warnings in report.forecast.links. \
    Only after approval call apply with the entire structuredContent.report.plan unchanged \
    as plan, preserving number spellings. Check report.targets and report.links. If links \
    is absent, coverage is unknown. Otherwise report.incomplete_link_holders lists files \
    that may lack warnings (omitted if none). Check the original preview for those files. \
    For uncertain writes see help on recover.";

fn repair() -> (String, Value) {
    (
        format!(
            "Check isError and structuredContent.unsatisfied before trusting validate. \
             Read report.by_kind even if has_errors is false. Set summary false for rows. \
             Choose kinds from the findings. link/missing-anchor selects missing headings \
             and blocks. repair_preview writes nothing. Direct repair replans and writes \
             immediately. tag also selects nested tags; tag_exact does not. Threshold \
             declared admits schema fixes, default derived unique answers too. Use suggested \
             only for guesses you will review. Check report.plan.provenance for unresolved \
             skipped findings and advisories. {APPROVAL} Validate again. For another batch \
             pass provenance.cursor as after to the same repair_preview."
        ),
        json!([
            {"name":"validate","arguments":{
                "vault":{"by":"name","name":"notes"},"predicates":[],"kinds":[],"summary":true
            }},
            {"name":"repair_preview","arguments":{
                "vault":{"by":"name","name":"notes"},"kinds":["link/broken"],"threshold":"declared"
            }}
        ]),
    )
}

fn edit() -> (String, Value) {
    (
        format!(
            "Use edit_preview for text or set_preview for fields. Each writes nothing. \
             Direct edit and set replan and write immediately. For str_replace, old_str \
             must match exactly once. Read the current text and add context if needed. \
             For set_preview give exactly one of path or where. In where, tag also selects \
             nested tags and tag_exact only the complete name. Check isError before \
             reading the preview. Neither preview checks for links added or broken by \
             your changes. {APPROVAL} Run validate after applying to check links."
        ),
        json!([
            {"name":"edit_preview","arguments":{
                "vault":{"by":"name","name":"notes"},"path":"projects/plan.md",
                "edits":[{"edit":"str_replace","old_str":"Ship the release plan.","new_str":"Ship tomorrow."}]
            }},
            {"name":"set_preview","arguments":{
                "vault":{"by":"name","name":"notes"},"path":"projects/plan.md",
                "changes":[{"change":"set","field":"status","value":"done"}]
            }}
        ]),
    )
}

fn control() -> (String, Value) {
    (
        "Choose init_preview for a starter schema or vault_migrate_preview to migrate \
         control files. Neither writes. Check isError and structuredContent.outcome. \
         Only scaffolded or migrated offers a plan. Review the targets and forecast. \
         After approval call init or vault_migrate respectively with the same vault \
         and structuredContent.report.approval as approve. \
         Omitting approve requests a fresh immediate write. vault/approval-refused writes \
         nothing. Its error.detail.fresh gives the current plan and approval. Review it \
         again. Check the actual outcome and reload_refused before assuming \
         activation."
            .into(),
        json!([
            {"name":"init_preview","arguments":{"vault":{"by":"name","name":"notes"}}},
            {"name":"vault_migrate_preview","arguments":{"vault":{"by":"name","name":"notes"}}}
        ]),
    )
}

fn recover() -> (String, Value) {
    (
        "On isError inspect structuredContent.class, error.code, error.message and \
         error.detail. Correct bad arguments. Check vault_status for availability. Review \
         changed plans separately. For vault/plan-interrupted inspect error.detail.landed \
         and cause. A lost reply or unknown outcome can still finish. Never retry blindly. \
         Inspect actual files and links. For document writes pass the submitted plan or \
         error.detail.plan as plan to apply_preview. Review report.forecast.landed and \
         warnings. Files in report.forecast.incomplete_link_holders may have missing \
         warnings. Identify them and check the original preview. Continuing could redo \
         a reversed edit. Confirm approval still holds \
         before sending the unchanged plan to apply."
            .into(),
        json!([{"name":"vault_status","arguments":{"vault":{"by":"name","name":"notes"}}}]),
    )
}
