//! The `records` text of the registry commands, whole, off a terminal.
use loomcli_testing::{ViewValues, view_context};
use norn_wire::RollUp;

use super::*;

/// What `human` prints of `value`, uncoloured.
fn shown<T>(human: fn(&T, &ViewContext) -> Result<String, Error>, value: Value) -> String
where
    T: serde::de::DeserializeOwned,
{
    said(human, &serde_json::from_value(value).unwrap())
}

fn said<T>(human: fn(&T, &ViewContext) -> Result<String, Error>, value: &T) -> String {
    let context = view_context(ViewValues::new());
    context.plain(&human(value, &context).unwrap())
}

fn notes() -> Value {
    json!({"name": "notes", "root": "/srv/notes", "schema_source": null, "poll_backend": null})
}

fn unattached() -> Value {
    json!({"answer": "state", "state": {"state": "unattached"}})
}

#[test]
fn a_registration_list_is_a_record_set() {
    let other = json!({"name": "work", "root": "/srv/a\u{1b}[2J\nb",
        "schema_source": "/etc/work.yaml", "poll_backend": "poll"});
    let text = shown(listed, json!({"registrations": [notes(), other]}));
    assert_eq!(
        text,
        "name    notes\n\
         root    /srv/notes\n\
         schema  (in-vault default)\n\
         watch   native\n\
         \n\
         name    work\n\
         root    /srv/a\\u001b[2J\\u000ab\n\
         schema  /etc/work.yaml\n\
         watch   poll\n\
         \n\
         2 records\n"
    );
    assert_eq!(shown(listed, json!({"registrations": []})), "0 records\n");
}

#[test]
fn a_new_registration_follows_its_status_line_as_one_block() {
    let text = shown(
        registered,
        json!({"registration": notes(), "published": unattached()}),
    );
    assert_eq!(
        text,
        "Registered \"notes\".\n\
         \n\
         name    notes\n\
         root    /srv/notes\n\
         schema  (in-vault default)\n\
         watch   native\n\
         state   unattached\n"
    );
}

/// An edit shows the registration it leaves, and a warning after the block
/// stands apart from it.
#[test]
fn an_edit_shows_the_block_and_then_its_warning() {
    let mark = json!({"cause": "no_space", "detail": "disk full"});
    let report = json!({"registration": notes(), "published": unattached(), "unsaved_mark": mark});
    let edit = Edited::Registration(serde_json::from_value(report).unwrap());
    assert_eq!(
        said(edited, &edit),
        "Registration of \"notes\" now stands as:\n\
         \n\
         name    notes\n\
         root    /srv/notes\n\
         schema  (in-vault default)\n\
         watch   native\n\
         state   unattached\n\
         \n\
         Warning: the change was made, and the audit history has no mark of it (no_space): \
         disk full\n"
    );
    let settings = json!({"detail": "full", "max_age_days": 1, "history": null});
    let report = json!({"registration": notes(), "audit": settings});
    let edit = Edited::Audit(serde_json::from_value(report).unwrap());
    assert_eq!(
        said(edited, &edit),
        "Audit settings of \"notes\" on this machine:\n\
         \n\
         name    notes\n\
         root    /srv/notes\n\
         schema  (in-vault default)\n\
         watch   native\n\
         audit   full (stores the whole text of each changed note)\n\
         kept    for 1 day\n"
    );
}

/// The archive a vault leaves says how long its records are kept, in the words
/// a record's `kept` uses.
#[test]
fn an_unregistration_says_how_long_the_archive_is_kept() {
    let archive = |days: Value| {
        let archive = json!({"history": "01".repeat(16), "max_age_days": days});
        archived(&serde_json::from_value(archive).unwrap())
    };
    for (days, kept) in [
        (json!(1), "for 1 day"),
        (json!(30), "for 30 days"),
        (Value::Null, "until it is purged"),
    ] {
        let text = archive(days);
        assert!(
            text.ends_with(&format!("Each record is kept {kept}.\n")),
            "{text}"
        );
    }
}

#[test]
fn a_resolution_is_a_status_line_and_a_block() {
    let resolution = |report: Value| Resolution {
        directory: Directory::new("/srv/notes/sub").unwrap(),
        setup: "Run norn -C '/srv/notes/sub' init".to_owned(),
        report: serde_json::from_value(report).unwrap(),
    };
    let found = resolution(json!({"outcome": "registered", "registration": notes()}));
    assert_eq!(
        said(resolved, &found),
        "/srv/notes/sub is in vault \"notes\".\n\
         \n\
         name    notes\n\
         root    /srv/notes\n\
         schema  (in-vault default)\n\
         watch   native\n"
    );
    let none = resolution(json!({"outcome": "none", "suggested_name": "sub"}));
    assert_eq!(
        said(resolved, &none),
        "No registered vault contains /srv/notes/sub.\n\
         \n\
         name  sub\n\
         \n\
         Run norn -C '/srv/notes/sub' init\n"
    );
}

fn standing_of(report: Value) -> Standing {
    Standing {
        invocation: Some("norn".to_owned()),
        report: serde_json::from_value(report).unwrap(),
    }
}

/// A vault that never attached shows no field for what it has none of.
#[test]
fn an_idle_vaults_status_is_one_block() {
    let status = json!({"registration": notes(), "published": unattached(),
        "fingerprints": null, "drift": {"state": "inactive"}, "last_reload_failure": null,
        "reads_refusing": null, "engine": {"state": "off"}, "section": {"state": "undelivered"},
        "advisories": [], "transition": {"activated": null, "pending": null}});
    assert_eq!(
        said(
            standing,
            &standing_of(json!({"shape": "vault", "status": status}))
        ),
        "name           notes\n\
         root           /srv/notes\n\
         schema         (in-vault default)\n\
         watch          native\n\
         state          unattached\n\
         control_files  None are active yet.\n\
         engine         off\n\
         section        undelivered\n"
    );
}

/// Everything the host holds for a vault is a field, and an advisory is a
/// warning after the block.
#[test]
fn a_vaults_status_shows_everything_the_host_holds() {
    let failure = json!({"file": "schema", "stage": "parse", "detail": "bad key"});
    let status = json!({
        "registration": notes(),
        "published": {"answer": "state", "state": {"state": "warming", "phase": "healing",
            "run": 2, "step": "content", "healed": 3, "total_estimate": 9}},
        "fingerprints": {"schema": "aa", "config": "bb"},
        "drift": {"state": "current"},
        "last_reload_failure": failure,
        "reads_refusing": "no handle.",
        "engine": {"state": "on", "last_drain_error": null, "freshness": null,
            "coverage": {"embedded": 3, "total": 4}},
        "section": {"state": "malformed", "detail": "odd\u{1b}[2J"},
        "advisories": [{"kind": "symlink_skipped", "path": "linked"}],
        "rolling_heal": {"pass": null, "last_completed_unix_seconds": null,
            "next_due_unix_seconds": 1_753_900_000,
            "watcher_misses": {"changed": 1, "created": 0, "deleted": 0}},
        "transition": {"activated": "0.1.0+abc", "pending": {"previous": null,
            "target": "0.2.0+def", "direction": "unknown", "offline": false,
            "consent_stands": true}},
        "audit": {"detail": "metadata", "max_age_days": null, "history": "01".repeat(16)},
        "audit_trouble": {"cause": "io", "writes_refused": false, "detail": "its log is gone",
            "remedy": "act"},
    });
    let text = said(
        standing,
        &standing_of(json!({"shape": "vault", "status": status})),
    );
    assert_eq!(
        text,
        "name                 notes\n\
         root                 /srv/notes\n\
         schema               (in-vault default)\n\
         watch                native\n\
         state                warming\n\
         \x20                    phase healing\n\
         \x20                    run 2\n\
         \x20                    step content\n\
         \x20                    healed 3\n\
         \x20                    total_estimate 9\n\
         reads_refusing       no handle. Other commands on the vault still work. See the host \
         log for the cause, and restart the host if reads keep refusing.\n\
         control_files        Current.\n\
         last_reload_failure  bad key. Fix the schema. If the vault is serving, run norn vault \
         reload --vault notes; if not, the next command that reads it picks the fix up.\n\
         fingerprints         schema aa\n\
         \x20                    config bb\n\
         engine               on\n\
         \x20                    coverage embedded 3, total 4\n\
         section              malformed\n\
         \x20                    detail odd\\u001b[2J\n\
         rolling_heal         next_due 2025-07-30 18:26:40 UTC\n\
         \x20                    watcher_misses changed 1, created 0, deleted 0\n\
         activated            norn 0.1.0+abc\n\
         pending              from an unknown build to norn 0.2.0+def, a change that cannot be \
         ordered. Regeneration consent stands.\n\
         audit                metadata (no field values or note text)\n\
         kept                 forever\n\
         history              01010101010101010101010101010101\n\
         audit_trouble        Audit history incomplete. The audit history records changes, and \
         its log is gone. To correct it, act. Reads are not affected.\n\
         \n\
         Warning: The symbolic link linked was not followed, so nothing behind it is served. \
         Replace the link with the files it points to if they belong in the vault.\n"
    );
}

#[test]
fn a_roll_up_is_a_tally_whose_header_holds_the_total() {
    let status = |name: &str, published: Value, drift: &str| {
        let mut registration = notes();
        registration["name"] = json!(name);
        serde_json::from_value(json!({"registration": registration, "published": published,
            "fingerprints": null, "drift": {"state": drift}, "last_reload_failure": null,
            "reads_refusing": null, "engine": {"state": "off"},
            "section": {"state": "undelivered"}, "advisories": []}))
        .unwrap()
    };
    let ready = json!({"answer": "state", "state": {"state": "ready"}});
    let statuses = [
        status("notes", ready, "reload_pending"),
        status("work", unattached(), "inactive"),
    ];
    let roll_up = |of| standing_of(json!({"shape": "roll_up", "roll_up": json!(RollUp::of(of))}));
    assert_eq!(
        said(standing, &roll_up(&statuses)),
        "  2 vaults by state\n\
         \x20   ready       ··········  1\n\
         \x20   warming     ··········  0\n\
         \x20   untrusted   ··········  0\n\
         \x20   parked      ··········  0\n\
         \x20   unattached  ··········  1\n\
         Attention: notes: reload pending. The vault's control files changed and the changes \
         are not active. Run norn vault reload --vault notes to activate them.\n"
    );
    let one = said(standing, &roll_up(&statuses[1..]));
    assert!(one.starts_with("  1 vault by state\n"), "{one}");
}

fn rebuild_report(more: Value) -> SelectedRebuild {
    let mut report = json!({
        "check": {"name": "notes", "root": "/srv/notes", "schema_source": null,
            "schema_path": "/srv/notes/.norn/schema.yaml", "poll_backend": null,
            "semantic": {"state": "enabled"}, "compatibility": "compatible",
            "findings": [], "work": []},
        "reason": "requested",
        "work": [{"work": "rebuild_index", "reason": "a rebuild was asked for"}],
        "vectors": "kept", "started": false, "observe": "vault_status"});
    for (key, value) in more.as_object().unwrap() {
        report[key] = value.clone();
    }
    SelectedRebuild {
        name: VaultName::new("notes").unwrap(),
        invocation: Some("norn".to_owned()),
        report: serde_json::from_value(report).unwrap(),
    }
}

/// A rebuild says in one sentence what happens, then shows the judgment it
/// was made from: the work of the rebuild, not only what the judgment owed.
#[test]
fn a_rebuild_is_a_status_line_and_the_block_of_its_judgment() {
    let block = "\n\
         name           notes\n\
         compatibility  compatible\n\
         root           /srv/notes\n\
         schema_path    /srv/notes/.norn/schema.yaml\n\
         semantic       on\n\
         work           rebuild the index from the vault: a rebuild was asked for\n\
         reason         requested\n";
    assert_eq!(
        said(rebuilt, &rebuild_report(json!({}))),
        format!(
            "Dry run for \"notes\": the index is built again from the vault's documents, and its \
             embeddings are kept. Nothing was discarded.\n{block}\
             observe        vault_status\n"
        )
    );
    assert_eq!(
        said(rebuilt, &rebuild_report(json!({"started": true}))),
        format!(
            "Rebuilding \"notes\": the index is built again from the vault's documents, and its \
             embeddings are kept. Follow it with `norn vault status --vault notes`.\n{block}"
        )
    );
}

/// A person approving a regeneration sees the file it discards, the build
/// that computes the embeddings again and each finding of the judgment.
#[test]
fn a_rebuild_that_regenerates_shows_the_sidecar_the_target_and_the_findings() {
    let mut report = rebuild_report(json!({"vectors": "regenerated",
        "work": [{"work": "rebuild_index", "reason": "an earlier format"},
            {"work": "discard_embeddings", "reason": "another model"}],
        "regeneration": {"target": "0.2.0+b", "sidecar": "/d/semantic.sqlite3",
            "discard": "model other@9", "approval": "regenerate-01"}}));
    report.report.check.findings = vec![norn_wire::CheckFinding::new(
        norn_wire::CheckLevel::Warning,
        "sidecar",
        "another model wrote it.",
    )];
    let text = said(rebuilt, &report);
    assert!(
        text.ends_with(
            "\nwork           rebuild the index from the vault: an earlier format\n\
             \x20              discard and recompute the embeddings: another model\n\
             findings       warning (sidecar): another model wrote it.\n\
             reason         requested\n\
             sidecar        /d/semantic.sqlite3\n\
             target         0.2.0+b\n\
             observe        vault_status\n"
        ),
        "{text}"
    );
}

/// The block shows the check's own work only where the rebuild's work leaves
/// some of it out, and names the verb to follow a rebuild with wherever the
/// status line does not.
#[test]
fn a_rebuild_shows_the_work_and_the_verb_that_nothing_else_names() {
    let mut report = rebuild_report(json!({"reason": "version_transition", "started": true}));
    report.report.check.work = report.report.work.clone();
    let text = said(rebuilt, &report);
    assert!(
        text.ends_with("\nreason         version_transition\n"),
        "{text}"
    );
    assert!(!text.contains("first-use work"), "{text}");

    report
        .report
        .check
        .work
        .push(PlannedWork::ComputeEmbeddings);
    report.report.observe = Verb::VaultList;
    let text = said(rebuilt, &report);
    assert!(
        text.ends_with(
            "\nfirst-use work  rebuild the index from the vault: a rebuild was asked for\n\
             \x20               compute embeddings\n\
             reason          version_transition\n\
             observe         vault_list\n"
        ),
        "{text}"
    );
}
