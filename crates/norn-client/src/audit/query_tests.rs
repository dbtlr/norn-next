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

fn mark(kind: &str, facts: Value) -> String {
    let entry = json!({"position": 1, "at": "2026-12-21T10:30:05.250Z", "mark": kind,
        "facts": facts});
    mark_text(&serde_json::from_value(entry).unwrap())
}

/// A person reads when, what, which files and what came of each, and nothing a
/// path or a field's name could do to a terminal.
#[test]
fn a_record_is_shown_in_words() {
    let mut complete = record("complete");
    complete.forced = true;
    complete.approval = Some(Approval::of([3; 8], [3; 8], [5; 32], None));
    let mut moved = target("new.md");
    moved.change = "move".to_owned();
    moved.earlier_path = Some(DocumentPath::new("old.md").unwrap());
    moved.result = Some("already".to_owned());
    let mut written = target("a.md");
    written.fields = vec!["sta\u{1b}[2Jtus".to_owned()];
    written.result = Some("wrote".to_owned());
    complete.targets = vec![written, moved];
    complete.target_count = 40;
    complete.holds_text = true;
    let text = record_text(&complete, false);
    for part in [
        "2026-12-21T10:30:05.250Z  complete  set, forced, approved  0101",
        "  edit a.md (sta",
        "  move old.md -> new.md (status): already",
        "and 38 more targets",
        "Holds the text of its files: --record 0101",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(
        !text.contains('\u{1b}') && !text.contains("wrote"),
        "{text:?}"
    );

    let approval = complete.approval.clone().unwrap();
    assert!(!text.contains(approval.as_str()), "{text}");
    let named = record_text(&complete, true);
    assert!(
        named.contains(&format!("  Approval: {approval}\n")),
        "{named}"
    );

    let mut settled = record("unknown");
    settled.settled = Some(UtcTime::from_unix_ms(0));
    let mut seen = target("a.md");
    seen.result = Some("unknown".to_owned());
    seen.observed = Some("planned".to_owned());
    settled.targets = vec![seen];
    settled.target_count = 1;
    let text = record_text(&settled, false);
    assert!(text.contains("edit a.md (status): unknown, it matched the planned state"));
    assert!(text.contains("at 1970-01-01T00:00:00.000Z"), "{text}");
}

/// A list that shows as many folders as it may says so, since a longer one
/// was cut to that many. A record that was named shows them all.
#[test]
fn a_list_of_folders_that_may_be_cut_says_so() {
    let folders = |count: usize| -> Vec<String> { (0..count).map(|at| at.to_string()).collect() };
    let mut moved = record("complete");
    moved.folders_made = folders(LISTED_FOLDERS);
    moved.folders_removed = folders(LISTED_FOLDERS - 1);
    let listed = record_text(&moved, false);
    let line = |what: &str| listed.lines().find(|line| line.contains(what)).unwrap();
    assert!(line("Folders made").contains("(a list shows 20 at most: --record 0101"));
    assert!(!line("Folders removed").contains("at most"), "{listed}");
    assert!(!record_text(&moved, true).contains("at most"));
}

/// A record that was named shows its text, says where that was cut, and names
/// the way to the rest.
#[test]
fn a_named_record_shows_its_text() {
    let mut named = record("complete");
    let mut long = target("a.md");
    long.before = Some(AuditText::head(b"line one\nline \x1b two\n", 20));
    long.after = Some(AuditText::head(b"line", 9_000));
    named.targets = vec![long];
    named.target_count = 1;
    let text = record_text(&named, true);
    for part in [
        "Before, 20 bytes:\nline one\n",
        "After, the beginning of 9000 bytes (norn audit export writes it whole):\nline\n",
        "Audit detail: full",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains('\u{1b}'), "{text:?}");
    let binary = AuditText::head(&[0xff], 1);
    assert_eq!(binary.encoding, Some(AuditTextEncoding::Base64));
    assert!(length(&binary).contains("base64"));
}

/// Each mark this build writes is a sentence, and one of a later build is
/// shown as it stands.
#[test]
fn a_mark_is_a_sentence() {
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
    let recovered = mark(
        "recovery",
        json!({"cause": "no_space", "log_missing": true}),
    );
    assert!(
        recovered.contains("(no_space). Its log was gone"),
        "{recovered}"
    );
    assert!(mark("recovery", json!({})).contains("found usable.\n"));
    let moved = mark("root", json!({"from": "/a", "to": "/b"}));
    assert!(moved.contains("moved from /a to /b"), "{moved}");
    let later = mark("renamed", json!({"by": 1, "unsaved": [1]}));
    assert!(
        later.contains("Mark renamed: {\"by\":1,\"unsaved\":[1]}\n"),
        "{later}"
    );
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
