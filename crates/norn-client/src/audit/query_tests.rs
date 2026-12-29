use loomcli_testing::{ViewValues, view_context};
use norn_wire::{
    Approval, AuditDetail, AuditTextEncoding, DocumentPath, HistoryId, RootIdentity, UtcTime,
};
use serde_json::json;

use super::*;

fn record(outcome: &str) -> AuditRecord {
    AuditRecord::new(
        RecordId::from_bytes([1; 16]),
        (3, UtcTime::from_unix_ms(1_797_849_005_250)),
        "set",
        outcome,
        (
            RootIdentity::from_device_and_inode(7, 42),
            "0.0.0".to_owned(),
            AuditDetail::Full,
        ),
    )
}

fn target(path: &str) -> AuditTarget {
    let mut target = AuditTarget::new(DocumentPath::new(path).unwrap(), "edit");
    target.fields = vec!["status".to_owned()];
    target
}

fn mark(kind: &str, facts: Value) -> AuditMark {
    let entry = json!({"position": 1, "at": "2026-12-21T10:30:05.250Z", "mark": kind,
        "facts": facts});
    serde_json::from_value(entry).unwrap()
}

/// The page of `entries` as a person reads it off a terminal, uncoloured.
fn page(entries: Vec<AuditEntry>, named: bool) -> String {
    let report = AuditReport::new(Some(HistoryId::from_bytes([1; 16])), entries, None);
    said(&Listed { named, report })
}

fn said(listed: &Listed) -> String {
    let context = view_context(ViewValues::new());
    context.plain(&human(listed, &context).unwrap())
}

fn one(record: AuditRecord, named: bool) -> String {
    page(vec![AuditEntry::Record(Box::new(record))], named)
}

/// A person reads when, what, which files and what came of each, and nothing a
/// path or a field's name could do to a terminal.
#[test]
fn a_record_shows_what_it_holds() {
    let mut complete = record("complete");
    complete.forced = true;
    complete.approval = Some(Approval::of([3; 8], [3; 8], [5; 32], None));
    let approval = complete.approval.clone().unwrap();
    let mut moved = target("new.md");
    moved.change = "move".to_owned();
    moved.earlier_path = Some(DocumentPath::new("old.md").unwrap());
    moved.result = Some("already".to_owned());
    let mut written = target("a.md");
    written.fields = vec!["sta\u{1b}[2Jtus".to_owned(), "due".to_owned()];
    written.result = Some("wrote".to_owned());
    complete.targets = vec![written, moved];
    complete.target_count = 40;
    complete.holds_text = true;
    complete.skipped = [("ambiguous".to_owned(), 2), ("no_fix".to_owned(), 1)].into();
    let id = complete.id.clone();
    assert_eq!(
        one(complete, false),
        format!(
            "id          {id}\n\
             started     2026-12-21T10:30:05.250Z\n\
             outcome     complete\n\
             command     set\n\
             targets     edit a.md (sta\\u001b[2Jtus, due)\n\
             \x20           move old.md -> new.md (status): already\n\
             \x20           and 38 more targets: --record shows more\n\
             forced      true\n\
             approval    {approval}\n\
             skipped     2 ambiguous\n\
             \x20           1 no_fix\n\
             holds_text  true: --record {id}\n\
             \n\
             1 record\n"
        )
    );
}

/// A record whose outcome was settled later says so, and what Norn saw then.
#[test]
fn a_settled_record_says_what_norn_saw() {
    let mut settled = record("unknown");
    settled.settled = Some(UtcTime::from_unix_ms(0));
    let mut seen = target("a.md");
    seen.result = Some("unknown".to_owned());
    seen.observed = Some("planned".to_owned());
    settled.targets = vec![seen];
    settled.target_count = 1;
    let text = one(settled, false);
    assert!(
        text.contains("targets  edit a.md (status): unknown, it matched the planned state\n"),
        "{text}"
    );
    assert!(
        text.contains("settled  The host stopped before it saved the outcome.")
            && text.contains("at 1970-01-01T00:00:00.000Z.\n"),
        "{text}"
    );
}

/// A vault with no history says so and counts nothing, and a selection that
/// matches nothing is an empty set.
#[test]
fn no_history_is_a_status_line_and_no_match_an_empty_set() {
    let report = AuditReport::new(None, Vec::new(), None);
    assert_eq!(
        said(&Listed {
            named: false,
            report
        }),
        "Norn has recorded no change to this vault yet.\n"
    );
    assert_eq!(page(Vec::new(), false), "0 records\n");
}

/// A list that shows as many folders as it may says so, since a longer one
/// was cut to that many. A record that was named shows them all.
#[test]
fn a_list_of_folders_that_may_be_cut_says_so() {
    let folders = |count: usize| -> Vec<String> { (0..count).map(|at| at.to_string()).collect() };
    let mut moved = record("complete");
    moved.folders_made = folders(LISTED_FOLDERS);
    moved.folders_removed = folders(LISTED_FOLDERS - 1);
    let listed = one(moved.clone(), false);
    let (made, removed) = listed.split_once("folders_removed").unwrap();
    assert!(
        made.contains("folders_made     0\n") && made.contains("(a list shows 20 at most: --rec"),
        "{listed}"
    );
    assert!(!removed.contains("at most"), "{listed}");
    assert!(!one(moved, true).contains("at most"));
}

/// A record that was named shows everything it holds: its text under the
/// target, where that was cut and the way to the rest. No line of a note
/// stands where a target or a field does.
#[test]
fn a_named_record_shows_everything_it_holds() {
    let mut named = record("complete");
    named.ended = Some(UtcTime::from_unix_ms(1_797_849_006_000));
    let mut long = target("a.md");
    long.before = Some(AuditText::head(b"line one\n\nedit \x1b b.md\n", 22));
    long.after = Some(AuditText::head(b"line", 9_000));
    named.targets = vec![long];
    named.target_count = 1;
    named.holds_text = true;
    let root = data_of(&named.root);
    let id = named.id.clone();
    let text = one(named, true);
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    assert_eq!(
        lines,
        [
            &format!("id          {id}"),
            "started     2026-12-21T10:30:05.250Z",
            "ended       2026-12-21T10:30:06.000Z",
            "outcome     complete",
            "command     set",
            "targets     edit a.md (status)",
            "              Before, 22 bytes:",
            "                line one",
            "",
            "                edit \\u001b b.md",
            "              After, the beginning of 9000 bytes (norn audit export writes it whole):",
            "                line",
            "holds_text  true",
            "position    3",
            "build       0.0.0",
            &format!("root        {root}"),
            "detail      full",
            "",
            "1 record",
        ]
    );
    let binary = AuditText::head(&[0xff], 1);
    assert_eq!(binary.encoding, Some(AuditTextEncoding::Base64));
    assert!(length(&binary).contains("base64"));
}

/// A mark is a record of its own shape among the others.
#[test]
fn a_mark_is_a_record_whose_first_field_is_its_kind() {
    let moved = mark("root", json!({"from": "/a\u{1b}[2J", "to": "/b"}));
    let entries = vec![
        AuditEntry::Mark(moved),
        AuditEntry::Record(Box::new(record("complete"))),
    ];
    let text = page(entries, false);
    assert!(
        text.starts_with(
            "mark   root\n\
             at     2026-12-21T10:30:05.250Z\n\
             facts  The vault moved from /a\\u001b[2J to /b.\n\
             \n\
             id       0101"
        ) && text.ends_with("\n\n2 records\n"),
        "{text}"
    );
}

/// Each mark this build writes is a sentence, and one of a later build is
/// shown as it stands.
#[test]
fn a_mark_is_a_sentence() {
    let mark = |kind: &str, facts: Value| mark_text(&mark(kind, facts));
    let gap = mark(
        "gap",
        json!({"earlier": "ab", "cause": "damaged", "files": "/data/audit/ab"}),
    );
    assert!(
        gap.contains("took the place of ab, which was damaged"),
        "{gap}"
    );
    // Nothing may be there, after a loss or a purge.
    assert!(gap.contains("The directory of that one was /data/audit/ab"));
    let settings = |detail: &str, days: Value| json!({"detail": detail, "max_age_days": days});
    let changed = mark(
        "settings",
        json!({"from": settings("metadata", Value::Null), "to": settings("full", json!(30))}),
    );
    assert!(
        changed.contains("detail metadata, kept forever, now detail full, kept for 30 days"),
        "{changed}"
    );
    let one_day = mark(
        "settings",
        json!({"from": settings("full", json!(30)), "to": settings("full", json!(1))}),
    );
    assert!(one_day.ends_with("kept for 1 day."), "{one_day}");
    let recovered = mark(
        "recovery",
        json!({"cause": "no_space", "log_missing": true}),
    );
    assert!(
        recovered.contains("(no_space). Its log was gone"),
        "{recovered}"
    );
    assert!(mark("recovery", json!({})).ends_with("found usable."));
    let moved = mark("root", json!({"from": "/a", "to": "/b"}));
    assert!(moved.contains("moved from /a to /b"), "{moved}");
    let later = mark("renamed", json!({"by": 1, "unsaved": [1]}));
    assert_eq!(later, "{\"by\":1,\"unsaved\":[1]}");
}

/// **Every filter is checked before a connection**, and each says what to
/// write.
#[test]
fn a_filter_that_does_not_read_is_a_usage_error() {
    let id = "01".repeat(16);
    let all = Filters {
        history: Some(id.clone()),
        since: Some("2026-12-21".into()),
        until: Some("2026-12-21T10:30".into()),
        path: Some("plans".into()),
        record: Some(id.clone()),
        outcome: vec!["failed".into(), "pending".into()],
    };
    let read = all.selection().unwrap();
    assert_eq!(read.history, Some(HistoryId::from_bytes([1; 16])));
    assert_eq!(read.outcomes, [AuditOutcome::Failed, AuditOutcome::Pending]);
    assert_eq!(read.path.as_deref(), Some("plans"));
    let one = |fill: &dyn Fn(&mut Filters)| {
        let mut filters = Filters::default();
        fill(&mut filters);
        filters.selection()
    };
    assert_eq!(one(&|_| ()).unwrap(), AuditSelection::default());
    for (refused, says) in [
        (
            one(&|f| f.since = Some("yesterday".into())),
            "2026-12-21T10:30",
        ),
        (one(&|f| f.until = Some("2026-02-30".into())), "a real day"),
        (one(&|f| f.record = Some("01".into())), "whole ID"),
        (one(&|f| f.history = Some("notes".into())), "history ID"),
        (
            one(&|f| f.outcome = vec!["done".into()]),
            "interrupted, unknown, pending",
        ),
        (one(&|f| f.path = Some(String::new())), "--path"),
    ] {
        let told = crate::grammar::tests::message(refused.unwrap_err());
        assert!(told.contains(says), "{says}: {told}");
    }
}
