use serde_json::json;

use super::*;

fn moment(text: &str) -> MomentRead {
    AuditMoment::new(text).unwrap().read()
}

/// **A day, a local time and an instant are told apart**, to the millisecond,
/// and what is none of them is refused with what to write.
#[test]
fn a_moment_is_a_day_a_local_time_or_an_instant() {
    let day: CalendarDay = "2026-12-21".parse().unwrap();
    assert_eq!(moment("2026-12-21"), MomentRead::Day(day));
    let half_past_ten = 37_800_000;
    for (text, into) in [
        ("2026-12-21T10:30", half_past_ten),
        ("2026-12-21 10:30:05", half_past_ten + 5_000),
        ("2026-12-21T10:30:05.2", half_past_ten + 5_200),
        ("2026-12-21T10:30:05.2509", half_past_ten + 5_250),
        ("2026-12-21T00:00", 0),
    ] {
        assert_eq!(moment(text), MomentRead::Local(day, into), "{text}");
    }
    let instant = 1_797_849_005_250;
    for text in [
        "2026-12-21T10:30:05.250Z",
        "2026-12-21T11:30:05.250+01:00",
        "2026-12-21T05:30:05.250-0500",
    ] {
        assert_eq!(moment(text), MomentRead::Instant(instant), "{text}");
    }
    assert_eq!(moment("1969-12-31T23:59:59.999Z"), MomentRead::Instant(-1));
    for refused in [
        "",
        "today",
        "2026-12",
        "2026-02-30",
        "2026-12-21T",
        "2026-12-21T25:00",
        "2026-12-21T10:30 ",
        "2026-12-21T10:30:60",
        "2026-12-21é0:30",
        "20261221",
    ] {
        let told = AuditMoment::new(refused).unwrap_err().to_string();
        assert!(told.contains("2026-12-21T10:30"), "{refused:?}: {told}");
        assert!(serde_json::from_value::<AuditMoment>(refused.into()).is_err());
    }
}

/// **Every time an answer gives is one instant and reads back as it**, however
/// far a clock was off, and a request can bound a history by an ordinary one.
#[test]
fn a_time_in_an_answer_is_one_instant() {
    for (at, text) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
        (1_797_849_005_250, "2026-12-21T10:30:05.250Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (253_402_300_799_999, "9999-12-31T23:59:59.999Z"),
        (253_402_300_800_000, "+010000-01-01T00:00:00.000Z"),
        (-62_167_219_200_000, "0000-01-01T00:00:00.000Z"),
        (-62_167_219_200_001, "-000001-12-31T23:59:59.999Z"),
        (i64::MAX, "+292278994-08-17T07:12:55.807Z"),
        (i64::MIN, "-292275055-05-16T16:47:04.192Z"),
    ] {
        let time = UtcTime::from_unix_ms(at);
        assert_eq!(time.to_string(), text);
        let read: UtcTime = serde_json::from_value(json!(text)).unwrap();
        assert_eq!(read.unix_ms(), at, "{text}");
        if (0..=253_402_300_799_999).contains(&at) {
            assert_eq!(moment(text), MomentRead::Instant(at));
        }
    }
    for refused in [
        "2026-12-21",
        "2026-12-21T10:30:05Z",
        "2026-13-21T10:30:05.250Z",
        "2026-12-21T10:30:05.250+01:00",
        "+2026-12-21T10:30:05.250Z",
    ] {
        assert!(
            serde_json::from_value::<UtcTime>(refused.into()).is_err(),
            "{refused}"
        );
    }
}

/// **A request names one history**, a vault's or an archive's, and an empty
/// path is no filter.
#[test]
fn a_selection_names_exactly_one_history() {
    let vault = json!({"by": "name", "name": "notes"});
    let history = "01".repeat(16);
    let read = |given: serde_json::Value| serde_json::from_value::<AuditParams>(given);
    let all = read(
        json!({"vault": vault, "since": "2026-12-21", "until": "2026-12-22",
        "path": "plans", "record": history, "outcomes": ["failed", "pending"], "limit": 5}),
    )
    .unwrap();
    assert_eq!(all.limit, Some(5));
    assert_eq!(
        all.selection.outcomes,
        [AuditOutcome::Failed, AuditOutcome::Pending]
    );
    assert_eq!(read(serde_json::to_value(&all).unwrap()).unwrap(), all);
    let archive = read(json!({"history": history})).unwrap();
    assert_eq!(
        archive.selection,
        AuditSelection::of_archive(HistoryId::from_bytes([1; 16]))
    );
    for refused in [
        json!({}),
        json!({"vault": vault, "history": history}),
        json!({"vault": vault, "path": ""}),
        json!({"vault": vault, "outcomes": ["fine"]}),
        json!({"vault": vault, "since": "yesterday"}),
        json!({"history": "notes"}),
    ] {
        assert!(read(refused.clone()).is_err(), "{refused}");
    }
    for outcome in AuditOutcome::ALL {
        assert_eq!(serde_json::to_value(outcome).unwrap(), outcome.as_str());
        assert_eq!(AuditOutcome::parse(outcome.as_str()), Some(outcome));
    }
}

/// **A cut text says how long the whole is and ends at a character**, and
/// bytes that are no text are written as base64, never replaced.
#[test]
fn a_text_is_whole_cut_or_base64() {
    let of = |head: &[u8], whole| serde_json::to_value(AuditText::head(head, whole)).unwrap();
    let whole = AuditText::head("é\n".as_bytes(), 3);
    assert!(!whole.is_truncated());
    assert_eq!(
        of("é\n".as_bytes(), 3),
        json!({"text": "é\n", "byte_length": 3})
    );
    let cut = AuditText::head(&"aé".as_bytes()[..2], 9);
    assert!(cut.is_truncated());
    assert_eq!(cut.text, "a");
    for (bytes, text) in [
        (&[0xff][..], "/w=="),
        (&[0xff, 0xfe], "//4="),
        (&[0xff, 0xfe, 0x00], "//4A"),
        // An incomplete character that nothing cut.
        (&[b'a', 0xc3], "YcM="),
    ] {
        let kept = AuditText::head(bytes, bytes.len() as u64);
        assert_eq!(kept.text, text);
        assert_eq!(kept.encoding, Some(AuditTextEncoding::Base64));
        assert!(!kept.is_truncated(), "{bytes:?}");
        assert!(AuditText::head(bytes, 9).is_truncated(), "{bytes:?}");
    }
    assert_eq!(of(b"", 0), json!({"text": "", "byte_length": 0}));
}

/// A record says what it lacks by leaving it out, and its targets stand last,
/// where an export writes them one at a time.
#[test]
fn an_entry_crosses_as_it_was_said() {
    let id = RecordId::from_bytes([1; 16]);
    let root = RootIdentity::from_device_and_inode(7, 42);
    let mut record = AuditRecord::new(
        id,
        (3, UtcTime::from_unix_ms(5)),
        "set",
        "pending",
        (root, "0.0.0".to_owned(), AuditDetail::Metadata),
    );
    record.approval = Some(Approval::of([3; 8], [3; 8], [5; 32], None));
    record.target_count = 1;
    let target = AuditTarget::new(DocumentPath::new("a.md").unwrap(), "edit");
    record.targets.push(target);
    let entry = AuditEntry::Record(Box::new(record));
    let text = serde_json::to_string(&entry).unwrap();
    assert_eq!(
        text,
        format!(
            r#"{{"type":"record","id":"{}","position":3,"started":"1970-01-01T00:00:00.005Z","command":"set","forced":false,"approval":"{}","outcome":"pending","root":"0000000000000007000000000000002a","build":"0.0.0","detail":"metadata","holds_text":false,"target_count":1,"targets":[{{"path":"a.md","change":"edit"}}]}}"#,
            "01".repeat(16),
            Approval::of([3; 8], [3; 8], [5; 32], None)
        )
    );
    assert_eq!(serde_json::from_str::<AuditEntry>(&text).unwrap(), entry);

    let sent = json!({"type": "mark", "position": 4, "at": "1970-01-01T00:00:00.006Z",
        "mark": "renamed", "facts": {"by": 1, "why": ["later", null]}});
    let mark: AuditEntry = serde_json::from_value(sent.clone()).unwrap();
    assert_eq!(mark.position(), 4);
    assert_eq!(serde_json::to_value(mark).unwrap(), sent);
    assert_eq!(
        serde_json::to_value(AuditExportEnd::new(3)).unwrap(),
        json!({"type": "end", "entries": 3})
    );
}
