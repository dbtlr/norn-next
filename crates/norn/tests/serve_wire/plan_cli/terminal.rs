//! A real terminal on stdin and stderr, with stdout separately redirected.
#![allow(clippy::disallowed_types)] // Harness-owned pseudo-terminal and redirected stdout.

use super::*;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// How long a command at a terminal may run, without what its case does at the
/// prompt. This bounds only a command that never ends, so it is longer than any
/// `--timeout` a case here passes: a slow run then ends with what the command
/// says of it.
const ENDS_WITHIN: Duration = Duration::from_secs(30);

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Terminal text without its colours, for a case about the words and where
/// they stand.
pub(super) fn plain(text: &str) -> String {
    let mut parts = text.split("\u{1b}[");
    let mut plain = parts.next().unwrap_or_default().replace('\r', "");
    for part in parts {
        let end = part.find(|c: char| c.is_ascii_alphabetic());
        plain.push_str(&end.map_or("", |end| &part[end + 1..]).replace('\r', ""));
    }
    plain
}

pub(in super::super) fn terminal(
    fixture: &Fixture,
    port: u16,
    args: &[&str],
    ci: bool,
    exit: i32,
    reply: Option<&str>,
    at_prompt: impl FnOnce(&str),
) -> (String, String) {
    let replies: Vec<(&str, &str)> = reply
        .map(|reply| vec![("Apply this plan?", reply)])
        .unwrap_or_default();
    answering(fixture, port, args, ci, exit, &replies, at_prompt)
}

/// Run `args` at a terminal, answering each `(prompt, reply)` in order once
/// its prompt text appears after the previous answer. `at_prompt` sees the
/// terminal text when the first prompt appears. A prompt with no reply left
/// fails the case.
pub(super) fn answering(
    fixture: &Fixture,
    port: u16,
    args: &[&str],
    ci: bool,
    exit: i32,
    replies: &[(&str, &str)],
    at_prompt: impl FnOnce(&str),
) -> (String, String) {
    let mut master = -1;
    let mut slave = -1;
    let mut size = libc::winsize {
        ws_row: 40,
        ws_col: 120,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty writes two fresh descriptors to valid pointers. Each
    // file takes ownership exactly once, and only the master is nonblocking.
    let (mut terminal, input) = unsafe {
        assert_eq!(
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size
            ),
            0
        );
        for fd in [master, slave] {
            assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        }
        assert_eq!(libc::fcntl(master, libc::F_SETFL, libc::O_NONBLOCK), 0);
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    let result = fixture.sandbox.work_dir().join("stdout");
    let mut child = Running(
        Command::new(&fixture.binary)
            .env_clear()
            .envs(fixture.sandbox.environment())
            .env("CI", if ci { "true" } else { "false" })
            .current_dir(fixture.sandbox.work_dir())
            .args(["--port", &port.to_string()])
            .args(args)
            .stdin(input.try_clone().unwrap())
            .stderr(input)
            .stdout(File::create(&result).unwrap())
            .spawn()
            .unwrap(),
    );
    let mut deadline = Instant::now() + ENDS_WITHIN;
    let mut buffer = [0_u8; 4096];
    let mut captured = Vec::new();
    let mut prompt = Some(at_prompt);
    let mut pending = replies.iter();
    let mut next = pending.next();
    // Only text after the last answer can show the next prompt.
    let mut answered_at = 0;
    loop {
        let read = terminal.read(&mut buffer);
        match read {
            Ok(n) if n > 0 => {
                captured.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&captured);
                let fresh = &text[answered_at.min(text.len())..];
                if replies.is_empty() && fresh.contains("Apply this plan?") {
                    panic!("unexpected prompt: {text}");
                }
                if let Some((marker, reply)) = next
                    && fresh.contains(marker)
                {
                    if let Some(check) = prompt.take() {
                        // What a case does at the prompt is its own time.
                        let asked = Instant::now();
                        check(&text);
                        deadline += asked.elapsed();
                    }
                    terminal.write_all(reply.as_bytes()).unwrap();
                    answered_at = text.len();
                    next = pending.next();
                }
            }
            Err(e)
                if e.kind() != std::io::ErrorKind::WouldBlock
                    && e.raw_os_error() != Some(libc::EIO) =>
            {
                panic!("{e}")
            }
            _ => {
                if let Some(status) = child.0.try_wait().unwrap() {
                    // Drain any bytes written between the empty read and exit.
                    while let Ok(n @ 1..) = terminal.read(&mut buffer) {
                        captured.extend_from_slice(&buffer[..n]);
                    }
                    let text = String::from_utf8(captured).unwrap();
                    assert_eq!(status.code(), Some(exit), "{args:?}: {text}");
                    assert_eq!(prompt.is_none(), !replies.is_empty(), "{text}");
                    assert!(next.is_none(), "a prompt was never shown: {text}");
                    return (std::fs::read_to_string(result).unwrap(), text);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(
            Instant::now() < deadline,
            "waiting for {args:?}: {}",
            String::from_utf8_lossy(&captured)
        );
    }
}

#[test]
fn redirected_json_still_asks_on_stderr_and_enter_declines() {
    let (fixture, served, port, bearer) = host("cli-decline", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let before = std::fs::read(root.join("alpha.md")).unwrap();
    let args = [
        "set",
        "alpha.md",
        "--set",
        "status=done",
        "--vault",
        "notes",
        "--format",
        "json",
    ];
    let (out, _) = terminal(&fixture, port, &args, false, 5, Some("\r"), |text| {
        for part in ["Preview", "notes", "alpha.md", "status", "done"] {
            assert!(text.contains(part), "{text}");
        }
    });
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["report"]["outcome"],
        "previewed"
    );
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), before);
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn explicit_modes_ci_and_no_input_never_prompt_and_a_no_op_needs_no_approval() {
    let (fixture, served, port, bearer) = host("cli-terminal-modes", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let before = std::fs::read(root.join("alpha.md")).unwrap();
    let args = [
        "set",
        "alpha.md",
        "--set",
        "status=done",
        "--vault",
        "notes",
        "--format",
        "jsonl",
    ];
    for (extra, ci) in [
        (&["--dry-run"][..], false),
        (&["--no-input"], false),
        (&[][..], true),
    ] {
        let (out, _) = terminal(
            &fixture,
            port,
            &[&args[..], extra].concat(),
            ci,
            0,
            None,
            |_| {},
        );
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap()["report"]["outcome"],
            "previewed"
        );
        assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), before);
    }
    let (out, _) = terminal(
        &fixture,
        port,
        &[&args[..], &["--yes"]].concat(),
        false,
        0,
        None,
        |_| {},
    );
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["report"]["outcome"],
        "applied"
    );
    let (out, _) = terminal(&fixture, port, &args, false, 0, None, |_| {});
    let result: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(result["report"]["outcome"], "previewed");
    assert_eq!(result["report"]["forecast"]["landed"], json!(["alpha.md"]));
    assert_eq!(served.terminate().0.code(), Some(0));
}

/// The question stays unanswered for longer than the whole `--timeout`, so a
/// client that counted that time could not finish.
///
/// The client's start, the preview and the apply share the limit, and take about
/// a tenth of a second on an idle machine. The rest is room for a machine that
/// stalls. The limit stays well below 30 seconds, after which the host closes an
/// idle connection and the client would have to connect again.
#[test]
fn approval_uses_only_the_previewed_matches_and_excludes_time_at_the_prompt() {
    const LIMIT: Duration = Duration::from_secs(20);
    let limit = format!("{}s", LIMIT.as_secs());
    let (fixture, served, port, bearer) = host("cli-expansion", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "-C",
        "notes",
        "set",
        "--where",
        "status=[draft]",
        "--set",
        "status=done",
        "--format",
        "jsonl",
        "--timeout",
        &limit,
    ];
    let (out, _) = terminal(&fixture, port, &args, false, 0, Some("yes\r"), |text| {
        assert!(
            text.contains("alpha.md") && !text.contains("beta.md"),
            "{text}"
        );
        // A second matching document is indexed before the question is answered.
        cli(
            &fixture,
            port,
            &[
                "-C",
                "notes",
                "set",
                "beta.md",
                "--set",
                "status=draft",
                "--yes",
            ],
            0,
        );
        std::thread::sleep(LIMIT + Duration::from_millis(50));
    });
    let answer: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        answer["report"]["targets"],
        json!([{"path":"alpha.md","result":"wrote"}])
    );
    assert_eq!(answer["report"]["plan"]["vault"]["by"], "resolved");
    assert!(
        std::fs::read_to_string(root.join("beta.md"))
            .unwrap()
            .contains("draft")
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn drift_after_the_question_refuses_and_never_submits_the_fresh_plan() {
    let (fixture, served, port, bearer) = host("cli-drift", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let args = [
        "set",
        "--vault",
        "notes",
        "alpha.md",
        "--set",
        "status=done",
        "--format",
        "json",
    ];
    let (out, text) = terminal(&fixture, port, &args, false, 22, Some("y\r"), |_| {
        cli(
            &fixture,
            port,
            &[
                "--vault",
                "notes",
                "set",
                "alpha.md",
                "--set",
                "status=edited",
                "--yes",
            ],
            0,
        );
    });
    assert!(out.is_empty(), "{out}");
    assert!(
        text.contains("vault/plan-refused") && text.contains("drifted"),
        "{text}"
    );
    assert!(
        std::fs::read_to_string(root.join("alpha.md"))
            .unwrap()
            .contains("edited")
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn approval_after_a_restart_reuses_the_registration_and_rejects_changed_settings() {
    let (fixture, served, port, bearer) = host("cli-registration", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let before = std::fs::read(root.join("alpha.md")).unwrap();
    let args = [
        "-C",
        "notes",
        "set",
        "alpha.md",
        "--set",
        "status=done",
        "--format",
        "json",
    ];
    let mut restarted = None;
    let (_, text) = terminal(&fixture, port, &args, false, 22, Some("y\r"), |_| {
        assert_eq!(served.terminate().0.code(), Some(0));
        restarted = Some(fixture.serve_on(port).0);
        cli(
            &fixture,
            port,
            &["--vault", "notes", "vault", "set", "--watch", "poll"],
            0,
        );
    });
    assert!(text.contains("host/registration-changed"), "{text}");
    assert_eq!(std::fs::read(root.join("alpha.md")).unwrap(), before);
    assert_eq!(restarted.unwrap().terminate().0.code(), Some(0));
}

#[cfg(feature = "induced-failure")]
#[test]
fn a_lost_answer_after_approval_preserves_the_resolved_plan_for_separate_recovery() {
    let (fixture, served, port, root) = super::loss::armed("cli-approved-loss", "swap@1=hold");
    let gate = support::hold_file_lock(&fixture.sandbox.work_dir().join("hold"));
    let args = [
        "set",
        "alpha.md",
        "--set",
        "status=done",
        "-C",
        "notes",
        "--timeout",
        "1s",
        "--format",
        "jsonl",
    ];
    let (out, text) = terminal(&fixture, port, &args, false, 7, Some("yes\r"), |_| {});
    assert!(out.is_empty(), "{out}");
    assert!(
        text.contains("outcome-unknown") && text.contains("--timeout"),
        "{text}"
    );
    let plan: Value = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|value| resolved_plan(&value))
        .unwrap_or_else(|| panic!("no recovery plan: {text}"));
    assert_eq!(plan["vault"]["by"], "resolved");
    assert_eq!(plan["transitions"][0]["path"], "alpha.md");
    drop(gate);
    support::eventually("the abandoned write to finish", || {
        std::fs::read_to_string(root.join("alpha.md"))
            .unwrap()
            .contains("done")
    });
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn reapplying_a_deletion_only_prompts_for_folders_that_still_exist() {
    let (fixture, served, port, bearer) = host("cli-removed-folder", "");
    let root = a_vault(&fixture, "notes");
    let folder = root.join("archive");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.md"), "# Old\n").unwrap();
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let file = fixture.sandbox.work_dir().join("delete.json");
    let request = json!({"plan":"operations","vault":address("notes"),"operations":[
        {"kind":"delete_document","fields":{"path":"archive/a.md"}}
    ]});
    std::fs::write(&file, request.to_string()).unwrap();
    let preview = cli(
        &fixture,
        port,
        &["apply", "delete.json", "--dry-run", "--format", "json"],
        0,
    );
    let answer: Value = serde_json::from_slice(&preview.stdout).unwrap();
    std::fs::write(&file, answer["report"]["plan"].to_string()).unwrap();
    cli(&fixture, port, &["apply", "delete.json", "--yes"], 0);
    assert!(!folder.exists());

    let args = ["apply", "delete.json"];
    let (out, _) = terminal(&fixture, port, &args, false, 0, None, |_| {});
    assert!(
        out.contains("Nothing to change") && !out.contains("remove folder"),
        "{out}"
    );

    std::fs::create_dir(&folder).unwrap();
    terminal(&fixture, port, &args, false, 0, Some("y\r"), |shown| {
        let shown = plain(shown);
        assert!(
            shown.contains("- remove folder") && shown.contains("  archive\n"),
            "{shown}"
        );
        assert!(folder.is_dir());
    });
    assert!(!folder.exists());
    assert_eq!(served.terminate().0.code(), Some(0));
}

#[test]
fn approving_an_operations_file_uses_the_displayed_plan_even_if_the_file_changes() {
    let (fixture, served, port, bearer) = host("cli-apply-approve", "");
    let root = a_vault(&fixture, "notes");
    assert_eq!(register(port, &bearer, "notes", &root).status, 200);
    let operations = json!({"plan":"operations","vault":address("notes"),
        "footnote":"Verify the archive first.","operations":[
        {"kind":"create_document","fields":{"path":"new/created.md","content":"# New\n"},
            "footnote":"Keep the draft.\nWait for sync."}
    ]});
    let file = fixture.sandbox.work_dir().join("create.json");
    std::fs::write(&file, operations.to_string()).unwrap();
    let (out, _) = terminal(
        &fixture,
        port,
        &["apply", "create.json"],
        false,
        0,
        Some("y\r"),
        |text| {
            let text = plain(text);
            assert!(!root.join("new").exists());
            assert!(text.contains("Verify the archive first."), "{text}");
            assert!(text.contains(r"Keep the draft.\nWait for sync."), "{text}");
            assert!(
                text.contains("+ create folder") && text.contains("new/created.md"),
                "{text}"
            );
            std::fs::write(file, b"invalid plan").unwrap();
        },
    );
    assert!(
        out.contains("+ created folder") && out.contains("new/created.md"),
        "{out}"
    );
    assert_eq!(
        std::fs::read(root.join("new/created.md")).unwrap(),
        b"# New\n"
    );
    assert_eq!(served.terminate().0.code(), Some(0));
}
