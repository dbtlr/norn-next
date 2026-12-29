//! **A caller that lost the reply to an approved write sends the same call
//! again** (`docs/approvals.md`, "After a lost reply"), over MCP and against
//! the files on disk: a host killed at each point of the first call, and what
//! `norn audit` shows of the approval that ties the two together.

use super::audit_contract::{Case, notes};
use super::*;

/// The call that appends a line to each of two notes, with `approval`.
fn appending(approval: Option<&Value>) -> Value {
    let append = |path: &str| {
        json!({"kind": "append_to_section",
            "fields": {"path": path, "heading": "Log", "content": "- added\n"}})
    };
    let mut call = json!({"plan": {"plan": "operations", "vault": notes(),
        "operations": [append("a.md"), append("b.md")]}});
    if let Some(approval) = approval {
        call["approve"] = approval.clone();
    }
    call
}

const LOG: &str = "# Log\n\n- first\n";

fn a_case(label: &str) -> Case {
    Case::new(label, &[("a.md", LOG), ("b.md", LOG), ("z.md", "z\n")])
}

fn approval_of(case: &Case) -> Value {
    let shown = case.mcp(
        "preview",
        json!({"action": "apply", "arguments": appending(None)}),
    );
    let approval = shown["report"]["review"]["approval"].clone();
    assert!(approval.is_string(), "{shown}");
    approval
}

/// How often each note holds the line the call adds.
fn added(case: &Case) -> [usize; 2] {
    ["a.md", "b.md"].map(|path| {
        let text = std::fs::read_to_string(case.root.join(path)).unwrap();
        text.matches("- added").count()
    })
}

/// Send the approved call to a host that dies inside it, so no reply comes.
#[cfg(feature = "induced-failure")]
fn unanswered(case: &Case, approval: &Value) {
    use std::io::{Read, Write};
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "apply", "arguments": appending(Some(approval))}})
    .to_string();
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", case.port)).unwrap();
    let wait = std::time::Duration::from_secs(30);
    stream.set_read_timeout(Some(wait)).unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n\
         Authorization: Bearer {}\r\nMCP-Protocol-Version: 2025-11-25\r\n\r\n{body}",
        body.len(),
        case.bearer
    )
    .unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    assert!(support::parse(&answer).is_none(), "the host answered");
}

/// Where a host dies inside the first call, and what the second finds.
#[cfg(feature = "induced-failure")]
struct Killed {
    label: &'static str,
    armed: (&'static str, &'static str),
    /// Which of the two notes the first call wrote.
    wrote: [usize; 2],
    /// What the settled record says that each held, or `None` where the second
    /// call makes the change.
    observed: Option<[&'static str; 2]>,
}

/// **A host killed inside an approved write leaves the second call to tell.**
/// Killed before the first file is written, the call sent again makes the
/// change. Killed between files, or after the last and before it saved the
/// outcome, the call is refused with the record and what each file held, and
/// writes nothing. Killed once the outcome is saved, it is told that the change
/// is made. No note ever holds the text twice.
#[cfg(feature = "induced-failure")]
#[test]
fn a_host_killed_inside_an_approved_write_is_told_of_by_the_second_call() {
    let killed = |label, armed, wrote, observed| Killed {
        label,
        armed,
        wrote,
        observed,
    };
    let stopped = |step| ("NORN_AUDIT_STOP_AT", step);
    let stage = |stage| ("NORN_FS_ARMED_STAGES", stage);
    let cases = [
        killed("staging", stage("stage-sync=ends"), [0, 0], None),
        killed("begun", stopped("change-begun"), [0, 0], None),
        killed(
            "between",
            stage("swap@2=ends"),
            [1, 0],
            Some(["planned", "earlier"]),
        ),
        killed(
            "ended",
            stopped("change-ended"),
            [1, 1],
            Some(["planned", "planned"]),
        ),
        killed("saved", stopped("change-saved"), [1, 1], None),
    ];
    std::thread::scope(|scope| {
        for case in &cases {
            scope.spawn(move || told_by_the_second_call(case));
        }
    });
}

#[cfg(feature = "induced-failure")]
fn told_by_the_second_call(killed: &Killed) {
    let label = killed.label;
    let mut case = a_case(&format!("repeat-killed-{label}"));
    // The history stands before the call that dies.
    let edit = json!({"vault": notes(), "path": "z.md",
        "edits": [{"edit": "str_replace", "old_str": "z", "new_str": "y"}]});
    assert!(case.mcp("edit", edit)["report"]["record"]["id"].is_string());
    let approval = approval_of(&case);
    case.stop();
    let hits = case.fixture.sandbox.work_dir().join("hits");
    std::fs::write(&hits, "").unwrap();
    case.start(&[killed.armed, ("NORN_FS_ARM_HITS", hits.to_str().unwrap())]);
    unanswered(&case, &approval);
    drop(case.served.take());
    assert_eq!(added(&case), killed.wrote, "{label}");

    case.start(&[]);
    let first = case.last();
    for round in 0..2 {
        let answer = case.mcp("apply", appending(Some(&approval)));
        let Some(observed) = killed.observed else {
            let made_now = round == 0 && killed.wrote == [0, 0];
            let outcome = if made_now {
                "written"
            } else {
                "already_applied"
            };
            assert_eq!(answer["report"]["outcome"], outcome, "{label}: {answer}");
            assert_eq!(added(&case), [1, 1], "{label}");
            if killed.wrote == [1, 1] {
                assert_eq!(answer["report"]["attempt"]["record"], first["id"]);
            }
            continue;
        };
        let error = &answer["error"];
        assert_eq!(error["code"], "vault/approval-refused", "{label}: {answer}");
        let detail = &error["detail"];
        let attempt = &detail["earlier"]["attempt"];
        assert_eq!(attempt["record"], first["id"], "{label}: {answer}");
        assert_eq!(attempt["outcome"], "unknown", "{label}");
        assert_eq!(
            attempt["files"],
            json!([
                {"path": "a.md", "change": "edit", "result": "unknown", "observed": observed[0]},
                {"path": "b.md", "change": "edit", "result": "unknown", "observed": observed[1]},
            ]),
            "{label}"
        );
        // What planning gives now is only offered. A blind repeat of the
        // append would add the text again, so it takes an approval of its own.
        let fresh = &detail["fresh"];
        assert_eq!(fresh["gave"], "review", "{label}: {answer}");
        assert_ne!(fresh["review"]["approval"], approval, "{label}");
        assert_eq!(added(&case), killed.wrote, "{label}: a repeated call wrote");
    }
}

/// **A record says which approval its change carried**, in `norn audit`, over
/// MCP and in an export, and a change without one says nothing. What is shown
/// is what is stored: the approval without the time that its preview read.
#[test]
fn a_record_shows_the_approval_it_carried() {
    let case = a_case("repeat-shown");
    let edit = json!({"vault": notes(), "path": "z.md",
        "edits": [{"edit": "str_replace", "old_str": "z", "new_str": "y"}]});
    case.mcp("edit", edit);
    let approval = approval_of(&case);
    case.mcp("apply", appending(Some(&approval)));
    let again = case.mcp("apply", appending(Some(&approval)));
    assert_eq!(again["report"]["outcome"], "already_applied", "{again}");
    assert_eq!(added(&case), [1, 1]);
    let [approved, direct] = &case.entries(&[], "10")[..] else {
        panic!("two changes");
    };
    assert_eq!(approved["approval"], approval);
    assert!(direct.get("approval").is_none(), "{direct}");
    let over_mcp = case.mcp("audit", json!({"vault": notes()}));
    assert_eq!(over_mcp["entries"][0]["approval"], approval, "{over_mcp}");
    case.cli(
        &[
            "audit",
            "export",
            "--vault",
            "notes",
            "--output",
            "all.jsonl",
        ],
        0,
    );
    let exported = case.fixture.sandbox.work_dir().join("all.jsonl");
    let exported = std::fs::read_to_string(exported).unwrap();
    assert_eq!(exported.matches(approval.as_str().unwrap()).count(), 1);
    let listed = case.cli(&["audit", "--vault", "notes"], 0).stdout_text();
    let shown = |record: &str| -> std::collections::BTreeMap<String, String> {
        let fields = record.lines().filter_map(|line| line.split_once("  "));
        fields
            .map(|(label, value)| (label.to_owned(), value.trim_start().to_owned()))
            .collect()
    };
    let records: Vec<_> = listed.split("\n\n").map(shown).collect();
    assert_eq!(records[0]["command"], "apply", "{listed}");
    assert_eq!(
        records[0]["approval"],
        approval.as_str().unwrap(),
        "{listed}"
    );
    assert_eq!(records[1]["command"], "edit", "{listed}");
    assert!(!records[1].contains_key("approval"), "{listed}");
    let id = approved["id"].as_str().unwrap();
    let named = case.cli(&["audit", "--vault", "notes", "--record", id], 0);
    let named = named.stdout_text();
    assert!(named.contains(approval.as_str().unwrap()), "{named}");
}
