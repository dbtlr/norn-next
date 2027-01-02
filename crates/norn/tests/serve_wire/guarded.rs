//! **A write that requires a match set counts every note saved before it**
//! (`docs/approvals.md`, "An approved write"), over the wire and MCP and
//! against the files on disk: claimants saved the moment before, a wait that
//! runs out, and what ends one early.
#![allow(clippy::disallowed_types)] // Harness scaffolding: files another program holds and ages.

#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::audit_contract::{Case, notes};
use super::*;

const TASK: &str = "---\nid: T-41\nstatus: todo\n---\n# Task\n";
const CLAIMANT: &str = "---\nid: T-41\n---\n";

fn a_case(label: &str) -> Case {
    Case::new(label, &[("a.md", TASK), ("tasks/b.md", "# B\n\nfirst\n")])
}

fn polled(case: &Case) {
    case.cli(&["vault", "set", "--vault", "notes", "--watch", "poll"], 0);
    // Attached and serving, so that what follows meets a standing watch.
    case.cli(&["find", "--vault", "notes", "--eq", "id:T-41"], 0);
}

/// Set `a.md`'s status to `status` while it alone has the id `T-41`.
fn guarded(status: &str) -> Value {
    json!({"vault": notes(), "path": "a.md", "mode": "apply",
        "changes": [{"change": "set", "field": "status", "value": status}],
        "conditions": [{"condition": "match_set", "expected": ["a.md"],
            "match": {"by": "fields", "eq": [{"key": "id", "value": "T-41"}]}}]})
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Surface {
    Wire,
    Mcp,
}

/// Send `body` as a set, and answer its report or its error.
fn send(case: &Case, surface: Surface, body: &Value) -> Value {
    send_to((case.port, &case.bearer), surface, body)
}

/// [`send`], for a thread beside the one that holds the case.
fn send_to((port, bearer): (u16, &str), surface: Surface, body: &Value) -> Value {
    let within = Duration::from_secs(20);
    let post = |path: &str, headers: &[(&str, &str)], body: &Value| {
        let bytes = serde_json::to_vec(body).unwrap();
        let reply =
            support::exchange_with(port, "POST", path, Some(bearer), headers, &bytes, within);
        json_of(&reply)
    };
    match surface {
        // The wire tells an error by its status. MCP names it, as is done here.
        Surface::Wire => match post("/v1/wire/set", &[], body) {
            answer if answer["report"].is_object() => answer,
            error => json!({"error": error}),
        },
        Surface::Mcp => {
            let mut arguments = body.clone();
            arguments.as_object_mut().unwrap().remove("mode");
            let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "set", "arguments": arguments}});
            let answer = post("/mcp", &[("MCP-Protocol-Version", "2025-11-25")], &call);
            answer["result"]["structuredContent"].clone()
        }
    }
}

/// The one check a refused plan failed.
fn check(answer: &Value) -> &Value {
    let detail = &answer["error"]["detail"];
    assert_eq!(detail["code"], "vault/plan-refused", "{answer}");
    let checks = detail["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 1, "{answer}");
    &checks[0]
}

/// The files in `folder` that Norn waits with.
fn markers(folder: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(".norn-received-")
        })
        .collect()
}

/// How many claimants a run saves. A proof on a release build asks for more.
fn rounds(ordinary: usize) -> usize {
    std::env::var("NORN_TEST_GUARDED_ROUNDS")
        .map_or(ordinary, |asked| asked.parse().expect("a number of rounds"))
}

/// **A note that joins the set and is closed just before the write is always
/// counted**, saved new, renamed into place or written over a note that did not
/// match, and one that left just before is counted out. So the write is refused
/// for the one and goes through after the other, with nothing in between that
/// waits for the index.
#[test]
fn a_claimant_closed_just_before_a_guarded_write_is_counted() {
    for (label, poll, ordinary) in [("native", false, 40), ("polled", true, 6)] {
        let case = a_case(&format!("guarded-{label}"));
        if poll {
            polled(&case);
        }
        let mut times = [Vec::new(), Vec::new()];
        for surface in [Surface::Wire, Surface::Mcp] {
            let many = if poll {
                rounds(ordinary).min(60)
            } else {
                rounds(ordinary)
            };
            for round in 0..many {
                let at = format!("{label} {surface:?} {round}");
                let claimant = case.root.join(format!("tasks/c{round}.md"));
                let aside = case.root.join("tasks/aside.txt");
                match round % 3 {
                    0 => std::fs::write(&claimant, CLAIMANT).unwrap(),
                    1 => {
                        std::fs::write(&aside, CLAIMANT).unwrap();
                        std::fs::rename(&aside, &claimant).unwrap();
                    }
                    _ => {
                        std::fs::write(&claimant, CLAIMANT.replace("41", "40")).unwrap();
                        std::fs::write(&claimant, CLAIMANT).unwrap();
                    }
                }
                let refused = send(&case, surface, &guarded("done"));
                let failed = check(&refused);
                assert_eq!(failed["check"], "match_set_differs", "{at}: {refused}");
                assert_eq!(
                    failed["unexpected"]["paths"],
                    json!([format!("tasks/c{round}.md")]),
                    "{at}"
                );
                if round % 2 == 0 {
                    std::fs::remove_file(&claimant).unwrap();
                } else {
                    std::fs::rename(&claimant, &aside).unwrap();
                }
                let status = format!("{surface:?}-{round}");
                let began = Instant::now();
                let applied = send(&case, surface, &guarded(&status));
                times[0].push(began.elapsed());
                assert!(applied["report"].is_object(), "{at}: {applied}");
                let read = std::fs::read_to_string(case.root.join("a.md")).unwrap();
                assert!(
                    read.contains(&format!("status: {status}\n")),
                    "{at}: {read}"
                );
                let mut unguarded = guarded("plain");
                unguarded.as_object_mut().unwrap().remove("conditions");
                let began = Instant::now();
                let applied = send(&case, surface, &unguarded);
                times[1].push(began.elapsed());
                assert!(applied["report"].is_object(), "{at}: {applied}");
            }
        }
        for (what, times) in ["guarded", "unguarded"].iter().zip(&mut times) {
            times.sort();
            let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)];
            eprintln!("{label} {what}: median {:?}, p95 {:?}", at(50), at(95));
        }
        // The hidden file is no part of the vault: gone, no finding, no record.
        assert!(markers(&case.root).is_empty());
        let found = case.json(&["validate", "--vault", "notes"]);
        assert!(!found.to_string().contains(".norn-received"), "{found}");
        let recorded = json!(case.entries(&[], "1024"));
        assert!(!recorded.to_string().contains(".norn-received"));
    }
}

/// **An approved write counts a claimant saved since its review**, and says so
/// in place of the approval.
#[test]
fn a_claimant_closed_just_before_an_approved_write_is_counted() {
    let case = a_case("guarded-approved");
    for round in 0..rounds(20).min(200) {
        let mut asked = guarded(&format!("done-{round}"));
        asked.as_object_mut().unwrap().remove("mode");
        let shown = case.mcp("preview", json!({"action": "set", "arguments": asked}));
        let approval = &shown["report"]["review"]["approval"];
        assert!(approval.is_string(), "{shown}");
        asked["approve"] = approval.clone();
        let claimant = case.root.join("tasks/claimant.md");
        std::fs::write(&claimant, CLAIMANT).unwrap();
        let refused = send(&case, Surface::Mcp, &asked);
        let detail = &refused["error"]["detail"];
        assert_eq!(detail["code"], "vault/approval-refused", "{refused}");
        let fresh = &detail["fresh"]["refusal"];
        assert_eq!(
            fresh["detail"]["checks"][0]["check"], "match_set_differs",
            "{refused}"
        );
        std::fs::remove_file(&claimant).unwrap();
        // The set is what the review showed again, so the approval holds.
        let applied = send(&case, Surface::Mcp, &asked);
        assert!(applied["report"].is_object(), "{round}: {applied}");
    }
}

/// A note of the vault that no other process can open for reading, which stops
/// a polling scan in its middle until it is dropped.
///
/// It is held by a file lease, and moved into place after that, so the scan
/// that meets it is certain to stop.
#[cfg(target_os = "linux")]
struct HeldScan {
    file: std::fs::File,
    path: PathBuf,
}

#[cfg(target_os = "linux")]
impl HeldScan {
    fn over(case: &Case) -> HeldScan {
        HeldScan::in_vault(case, &case.root)
    }

    fn in_vault(case: &Case, root: &Path) -> HeldScan {
        use std::os::fd::AsRawFd;
        const F_SETSIG: libc::c_int = 10;

        let aside = case.fixture.sandbox.work_dir().join("held");
        std::fs::write(&aside, "# Held\n").unwrap();
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .open(&aside)
            .unwrap();
        // SAFETY: a plain call on a descriptor this case holds open. The signal
        // that says a reader waits is one that is ignored by default.
        unsafe { assert_eq!(libc::fcntl(file.as_raw_fd(), F_SETSIG, libc::SIGURG), 0) };
        // A program that another case starts holds a copy of every descriptor
        // until it runs, and no lease is given while such a copy is open.
        support::eventually("the lease on the held note", || {
            // SAFETY: as above.
            let leased = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) };
            let error = std::io::Error::last_os_error();
            assert!(
                leased == 0 || error.kind() == std::io::ErrorKind::WouldBlock,
                "{error}"
            );
            leased == 0
        });
        let path = root.join("held.md");
        std::fs::rename(&aside, &path).unwrap();
        let held = HeldScan { file, path };
        support::eventually("a scan to meet the held note", || held.stops_a_scan());
        held
    }

    /// Whether a reader waits for the note: a lease then answers what it is
    /// asked to become.
    fn stops_a_scan(&self) -> bool {
        use std::os::fd::AsRawFd;
        // SAFETY: as above.
        unsafe { libc::fcntl(self.file.as_raw_fd(), libc::F_GETLEASE) != libc::F_WRLCK }
    }
}

#[cfg(target_os = "linux")]
impl Drop for HeldScan {
    fn drop(&mut self) {
        // Closing the file gives the lease back, and the scan goes on.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// **A wait that runs out refuses the write and holds up nobody else.** The scan
/// is stopped, so the wait lasts its five seconds. Reads go on all through it,
/// though notes are saved meanwhile. Another write queues, and so do a recovery
/// of the history and a change of the registration: each goes through once the
/// write has ended, and none is refused as held. An approved call that had made
/// its change is told so.
#[cfg(target_os = "linux")]
#[test]
fn a_wait_that_runs_out_refuses_its_write_and_lets_everyone_else_go_on() {
    let case = a_case("guarded-late");
    polled(&case);
    let mut asked = guarded("approved");
    asked.as_object_mut().unwrap().remove("mode");
    let shown = case.mcp("preview", json!({"action": "set", "arguments": asked}));
    asked["approve"] = shown["report"]["review"]["approval"].clone();
    let applied = send(&case, Surface::Mcp, &asked);
    assert!(applied["report"].is_object(), "{applied}");
    let before = std::fs::read(case.root.join("a.md")).unwrap();

    let held = HeldScan::over(&case);
    let (host, root) = ((case.port, case.bearer.as_str()), case.root.as_path());
    let waiting = AtomicBool::new(true);
    let (refused, lasted) = std::thread::scope(|scope| {
        let write = scope.spawn(|| {
            let began = Instant::now();
            let refused = send_to(host, Surface::Wire, &guarded("late"));
            waiting.store(false, Ordering::SeqCst);
            (refused, began.elapsed())
        });
        support::eventually("the write to wait", || !markers(&case.root).is_empty());
        let reads = scope.spawn(|| {
            let mut times = Vec::new();
            while waiting.load(Ordering::SeqCst) {
                let at = format!("tasks/during{}.md", times.len() % 20);
                std::fs::write(root.join(at), "saved during the wait\n").unwrap();
                let began = Instant::now();
                let read = call::<FindParams>(
                    host.0,
                    host.1,
                    Verb::Find,
                    &json!({"vault": notes(), "predicates": [
                        {"op": "eq", "key": "id", "value": "T-41"}], "columns": []}),
                );
                times.push(began.elapsed());
                assert_eq!(read.status, 200, "{}", read.body_text());
                assert!(read.body_text().contains("a.md"), "{}", read.body_text());
                std::thread::sleep(Duration::from_millis(20));
            }
            times
        });
        let began = Instant::now();
        case.cli(&["doctor", "--recover-audit", "--vault", "notes"], 0);
        let recovery = began.elapsed();
        assert!(
            !waiting.load(Ordering::SeqCst),
            "the recovery queued behind it"
        );
        let edited = case.mcp(
            "edit",
            json!({"vault": notes(), "path": "tasks/b.md",
                "edits": [{"edit": "str_replace", "old_str": "first", "new_str": "second"}]}),
        );
        assert!(edited["report"].is_object(), "{edited}");
        let (refused, lasted) = write.join().unwrap();
        let mut times = reads.join().unwrap();
        times.sort();
        eprintln!(
            "waited {lasted:?}; {} reads, median {:?}, longest {:?}; recovery {recovery:?}",
            times.len(),
            times[times.len() / 2],
            times[times.len() - 1]
        );
        assert!(times.len() > 20, "reads went on: {}", times.len());
        assert!(times[times.len() - 1] < Duration::from_secs(2), "{times:?}");
        (refused, lasted)
    });
    let failed = check(&refused);
    assert_eq!(failed["check"], "match_set_unknown", "{refused}");
    let why = failed["detail"].as_str().unwrap();
    assert!(
        why.contains("within 5 seconds") && why.contains("send the plan again"),
        "{why}"
    );
    assert!(why.contains("polling"), "{why}");
    assert!(
        lasted >= Duration::from_secs(5) && lasted < Duration::from_secs(8),
        "{lasted:?}"
    );
    assert_eq!(std::fs::read(case.root.join("a.md")).unwrap(), before);
    assert!(markers(&case.root).is_empty());

    let again = std::thread::scope(|scope| {
        let repeat = scope.spawn(|| (send_to(host, Surface::Mcp, &asked), Instant::now()));
        support::eventually("the repeat to wait", || !markers(&case.root).is_empty());
        case.cli(
            &["vault", "set", "--vault", "notes", "--watch", "native"],
            0,
        );
        let changed = Instant::now();
        let (answer, ended) = repeat.join().unwrap();
        assert!(ended <= changed, "the change waited for the write");
        answer
    });
    assert!(held.stops_a_scan(), "the wait of the repeat failed too");
    assert_eq!(again["report"]["outcome"], "already_applied", "{again}");
    drop(held);
    let applied = send(&case, Surface::Wire, &guarded("later"));
    assert!(applied["report"].is_object(), "{applied}");
}

/// **However many vaults have a guarded write waiting, another vault is served
/// as if none had.** Each scan is stopped, so each wait lasts its five seconds,
/// and reads, unguarded and guarded writes of a further vault go through before
/// any of them ends. There are more of them than the host has workers and the
/// server has threads for writes.
///
/// `NORN_TEST_WAITING_VAULTS` measures any other number.
#[cfg(target_os = "linux")]
#[test]
fn waits_in_many_vaults_hold_up_no_other_vault() {
    let set = std::env::var("NORN_TEST_WAITING_VAULTS").ok();
    let waits: usize = set.map_or(12, |set| set.parse().unwrap());
    let case = a_case(&format!("guarded-many-{waits}"));
    case.cli(&["find", "--vault", "notes", "--eq", "id:T-41"], 0);
    let names: Vec<String> = (0..waits).map(|n| format!("waits{n}")).collect();
    let held: Vec<_> = names
        .iter()
        .map(|name| {
            let root = case.fixture.sandbox.work_dir().join(name);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("a.md"), TASK).unwrap();
            case.register(name, &root);
            case.cli(&["vault", "set", "--vault", name, "--watch", "poll"], 0);
            case.cli(&["find", "--vault", name, "--eq", "id:T-41"], 0);
            let held = HeldScan::in_vault(&case, &root);
            (root, held)
        })
        .collect();
    let host = (case.port, case.bearer.as_str());
    let ended = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let writes: Vec<_> = names
            .iter()
            .map(|name| {
                let ended = &ended;
                scope.spawn(move || {
                    let mut body = guarded("late");
                    body["vault"] = json!({"by": "name", "name": name});
                    let began = Instant::now();
                    let refused = send_to(host, Surface::Wire, &body);
                    ended.store(true, Ordering::SeqCst);
                    (refused, began.elapsed())
                })
            })
            .collect();
        support::eventually("every write to wait", || {
            held.iter().all(|(root, _)| !markers(root).is_empty())
        });
        let mut took = [
            ("edit", vec![]),
            ("read of a save", vec![]),
            ("guarded", vec![]),
        ];
        let mut timed = |of: usize, act: &dyn Fn() -> Value| {
            let began = Instant::now();
            let answer = act();
            took[of].1.push(began.elapsed());
            assert!(answer["error"].is_null(), "{answer}");
            answer
        };
        let mut before_any_ended = 0;
        for round in 0..20 {
            let (old, new) = [("first", "second"), ("second", "first")][round % 2];
            let edit = json!({"vault": notes(), "path": "tasks/b.md",
                "edits": [{"edit": "str_replace", "old_str": old, "new_str": new}]});
            timed(0, &|| case.mcp("edit", edit.clone()));
            std::fs::write(
                case.root.join(format!("late{round}.md")),
                "---\nid: LATE\n---\n",
            )
            .unwrap();
            timed(1, &|| {
                loop {
                    let found = call::<FindParams>(
                        host.0,
                        host.1,
                        Verb::Find,
                        &json!({"vault": notes(), "columns": [], "predicates": [
                            {"op": "eq", "key": "id", "value": "LATE"}]}),
                    );
                    if found.body_text().contains(&format!("late{round}.md")) {
                        return json_of(&found);
                    }
                }
            });
            timed(2, &|| send(&case, Surface::Wire, &guarded(new)));
            if ended.load(Ordering::SeqCst) {
                break;
            }
            before_any_ended += 1;
        }
        // One round is enough: held up, it would have lasted until then.
        assert!(before_any_ended > 0, "a wait ended first: {took:?}");
        for (what, times) in &mut took {
            times.sort();
            eprintln!(
                "{waits} waiting: {what} median {:?}, longest {:?}",
                times[times.len() / 2],
                times[times.len() - 1]
            );
        }
        for write in writes {
            let (refused, lasted) = write.join().unwrap();
            assert_eq!(check(&refused)["check"], "match_set_unknown", "{refused}");
            assert!(lasted >= Duration::from_secs(5), "{lasted:?}");
        }
    });
    for (root, _) in &held {
        assert!(markers(root).is_empty(), "{}", root.display());
    }
}

/// **A host stopped while a write waits exits within its margin**, with the
/// write not run and the hidden file gone.
#[cfg(target_os = "linux")]
#[test]
fn a_host_stopped_during_a_wait_ends_it() {
    let mut case = a_case("guarded-stopped");
    polled(&case);
    drop(case.served.take());
    case.fixture
        .write_settings("[serve]\ndrain_bound = \"1s\"\n");
    case.start(&[]);
    case.cli(&["find", "--vault", "notes", "--eq", "id:T-41"], 0);
    let before = std::fs::read(case.root.join("a.md")).unwrap();
    let held = HeldScan::over(&case);
    let served = case.served.take().unwrap();
    let host = (case.port, case.bearer.as_str());
    std::thread::scope(|scope| {
        let write = scope.spawn(move || send_to(host, Surface::Wire, &guarded("stopped")));
        support::eventually("the write to wait", || !markers(&case.root).is_empty());
        let began = Instant::now();
        let (code, log) = served.terminate();
        let took = began.elapsed();
        eprintln!("stopped in {took:?}");
        assert_eq!(code.code(), Some(0), "{log:?}");
        // The drain it was given, and well inside the five seconds after it.
        assert!(took < Duration::from_secs(4), "{took:?} {log:#?}");
        let answer = write.join().unwrap();
        assert_eq!(
            answer["error"]["detail"]["code"], "host/apply-not-run",
            "{answer}"
        );
    });
    assert!(markers(&case.root).is_empty());
    assert_eq!(std::fs::read(case.root.join("a.md")).unwrap(), before);
    drop(held);
}

/// **What a crash leaves is removed later, and nothing else is.** The next host
/// leaves a young one, which another host could be waiting with, and removes an
/// old one. A file a person gave a similar name stays.
#[cfg(target_os = "linux")]
#[test]
fn a_marker_left_by_a_crash_is_removed_later() {
    let mut case = a_case("guarded-crash");
    polled(&case);
    let held = HeldScan::over(&case);
    let (port, bearer) = (case.port, case.bearer.as_str());
    std::thread::scope(|scope| {
        let write = scope.spawn(move || {
            // The host dies with the request, so no reply comes.
            let body = serde_json::to_vec(&guarded("crash")).unwrap();
            let sent = std::panic::catch_unwind(|| {
                exchange(port, "POST", "/v1/wire/set", Some(bearer), &body)
            });
            assert!(sent.is_err(), "a killed host answered");
        });
        support::eventually("the write to wait", || !markers(&case.root).is_empty());
        // SAFETY: a signal to the child this case started and has not reaped.
        let pid = case.served.as_ref().unwrap().child.id();
        assert_eq!(
            unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), libc::SIGKILL) },
            0
        );
        write.join().unwrap();
    });
    drop(case.served.take());
    drop(held);
    let left = markers(&case.root);
    assert_eq!(left.len(), 1, "a crash removes nothing");
    let similar = case.root.join(".norn-received-41-0-notes");
    std::fs::write(&similar, "").unwrap();
    let age = |path: &Path| {
        let then = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::open(path)
            .unwrap()
            .set_modified(then)
            .unwrap();
    };
    age(&similar);
    for (old, stands) in [(false, true), (true, false)] {
        if old {
            age(&left[0]);
        }
        case.start(&[]);
        case.cli(&["find", "--vault", "notes", "--eq", "id:T-41"], 0);
        assert_eq!(left[0].exists(), stands, "old: {old}");
        assert!(similar.exists());
        case.stop();
    }
}

/// Take the root of `case` away, and put another directory in its place where
/// `replaced`. Answers where it went.
fn lose_the_root(root: &Path, replaced: bool) -> PathBuf {
    let aside = root.with_file_name("aside");
    std::fs::rename(root, &aside).unwrap();
    if replaced {
        std::fs::create_dir(root).unwrap();
        std::fs::write(root.join("a.md"), TASK).unwrap();
    }
    aside
}

/// Hold `answer`, of a guarded write to a vault whose root was lost, to the
/// refusal that any write is given then.
fn refused_for_the_root(label: &str, answer: &Value) {
    let code = answer["error"]["detail"]["code"].as_str();
    let code = code.unwrap_or_else(|| panic!("{label}: {answer}"));
    assert!(
        code.starts_with("host/") || code == "vault/root-changed",
        "{label}: {answer}"
    );
    assert!(
        !answer.to_string().contains("match_set_"),
        "{label}: {answer}"
    );
}

/// **A root lost before a guarded write is no unknown set.** The write is
/// refused for the root, or the directory that stands there now was attached by
/// then and takes a write that no review was of. Neither directory is left with
/// a file of Norn's.
#[test]
fn a_root_lost_before_a_guarded_write_is_refused_for_that() {
    for (label, poll, replaced, approved) in [
        ("replaced-native", false, true, false),
        ("replaced-polled", true, true, true),
        ("missing-native", false, false, true),
        ("missing-polled", true, false, false),
    ] {
        let case = a_case(&format!("guarded-{label}"));
        if poll {
            polled(&case);
        }
        let mut asked = guarded("lost");
        asked.as_object_mut().unwrap().remove("mode");
        if approved {
            let shown = case.mcp("preview", json!({"action": "set", "arguments": asked}));
            asked["approve"] = shown["report"]["review"]["approval"].clone();
        }
        let aside = lose_the_root(&case.root, replaced);
        let began = Instant::now();
        let answer = send(&case, Surface::Mcp, &asked);
        assert!(began.elapsed() < Duration::from_secs(4), "{label}");
        if answer["error"].is_object()
            && answer["error"]["detail"]["code"] != "vault/approval-refused"
        {
            refused_for_the_root(label, &answer);
        } else {
            assert!(replaced, "{label}: {answer}");
            assert!(
                !answer.to_string().contains("match_set_unknown"),
                "{answer}"
            );
        }
        assert!(markers(&aside).is_empty(), "{label}");
        assert_eq!(std::fs::read_to_string(aside.join("a.md")).unwrap(), TASK);
        if replaced {
            assert!(markers(&case.root).is_empty(), "{label}");
        }
    }
}

/// **A root lost while a write waits ends the wait at once**, with the refusal
/// any write gets then, and looks for no earlier call. The hidden file goes from
/// the directory that left, and the one that took its place never had one.
#[cfg(target_os = "linux")]
#[test]
fn a_root_lost_during_the_wait_ends_it_at_once() {
    for replaced in [true, false] {
        let case = a_case(&format!("guarded-lost-{replaced}"));
        polled(&case);
        let mut asked = guarded("lost");
        asked.as_object_mut().unwrap().remove("mode");
        let shown = case.mcp("preview", json!({"action": "set", "arguments": asked}));
        asked["approve"] = shown["report"]["review"]["approval"].clone();
        let held = HeldScan::over(&case);
        let host = (case.port, case.bearer.as_str());
        let aside = std::thread::scope(|scope| {
            let write = scope.spawn(|| send_to(host, Surface::Mcp, &asked));
            support::eventually("the write to wait", || !markers(&case.root).is_empty());
            let began = Instant::now();
            let aside = lose_the_root(&case.root, replaced);
            let answer = write.join().unwrap();
            let took = began.elapsed();
            assert!(took < Duration::from_secs(2), "{took:?}");
            refused_for_the_root("during", &answer);
            aside
        });
        assert!(markers(&aside).is_empty());
        assert_eq!(std::fs::read_to_string(aside.join("a.md")).unwrap(), TASK);
        if replaced {
            assert!(markers(&case.root).is_empty());
            assert_eq!(
                std::fs::read_to_string(case.root.join("a.md")).unwrap(),
                TASK
            );
        }
        drop(held);
    }
}

/// The wait succeeded. The worker then took a failure, and the last check
/// before publication runs either side of the worker's send.
#[cfg(feature = "induced-failure")]
#[test]
fn a_guarded_apply_refuses_a_known_watcher_failure_before_publication() {
    for delivery in ["healthy", "sent", "held"] {
        let mut case = a_case(&format!("guarded-last-check-{delivery}"));
        if delivery != "healthy" {
            case.stop();
            case.start(&[("NORN_TEST_WATCH_FAILURE_AT_LAST_CHECK", delivery)]);
        }
        polled(&case);
        await_standing(case.port, &case.bearer, "notes");
        let answer = send(&case, Surface::Wire, &guarded("done"));
        let after = std::fs::read_to_string(case.root.join("a.md")).unwrap();
        assert_eq!(
            std::fs::read_to_string(case.root.join("tasks/b.md")).unwrap(),
            "# B\n\nfirst\n"
        );
        if delivery == "healthy" {
            assert_eq!(answer["report"]["outcome"], "applied", "{answer}");
            assert_eq!(after, TASK.replace("todo", "done"));
            continue;
        }
        assert_eq!(after, TASK, "{delivery}: {answer}");
        let detail = &answer["error"]["detail"];
        assert_eq!(detail["code"], "host/apply-not-run", "{delivery}: {answer}");
        let cause = &detail["cause"]["detail"];
        assert_eq!(cause["code"], "host/entry-untrusted", "{answer}");
        assert_eq!(cause["reason"]["kind"], "watcher_lost", "{answer}");
        assert_eq!(cause["reason"]["cause"], "backend", "{answer}");
        assert_eq!(
            cause["reason"]["detail"], "filesystem watcher failed: injected stream failure",
            "{answer}"
        );
    }
}

/// **A watcher that fails answers with its own refusal**, and the next write
/// finds the vault watched again.
#[cfg(feature = "induced-failure")]
#[test]
fn a_watcher_that_fails_answers_with_its_own_refusal() {
    let mut case = a_case("guarded-watcher");
    case.stop();
    let hits = case.fixture.sandbox.root().join("watch-hits");
    case.start(&[
        ("NORN_FS_WATCH_ARMED_STAGES", "stream=fails"),
        ("NORN_FS_WATCH_ARMED_WATCHES", "1"),
        ("NORN_FS_ARM_HITS", hits.to_str().unwrap()),
    ]);
    case.cli(&["find", "--vault", "notes", "--eq", "id:T-41"], 0);
    // Find can answer during the initial heal. Only a change after that
    // window closes can trigger the armed stream failure.
    await_standing(case.port, &case.bearer, "notes");
    std::fs::write(case.root.join("tasks/claimant.md"), CLAIMANT).unwrap();
    let refused = send(&case, Surface::Wire, &guarded("lost"));
    let detail = &refused["error"]["detail"];
    // A write already admitted when the watcher fails wraps the cause.
    let cause = if detail["code"] == "host/apply-not-run" {
        &detail["cause"]["detail"]
    } else {
        detail
    };
    assert_eq!(cause["code"], "host/entry-untrusted", "{refused}");
    assert_eq!(cause["reason"]["kind"], "watcher_lost", "{refused}");
    assert_eq!(cause["reason"]["cause"], "backend", "{refused}");
    assert_eq!(
        std::fs::read_to_string(hits).unwrap(),
        "seam=norn-fs/watch stage=stream answer=fails\n"
    );
    assert_eq!(
        std::fs::read_to_string(case.root.join("a.md")).unwrap(),
        TASK
    );
    support::observed("the vault watched again", || {
        let answer = send(&case, Surface::Wire, &guarded("again"));
        assert!(!answer["report"].is_object(), "{answer}");
        if answer["error"]["detail"]["code"] != "vault/plan-refused" {
            return Observed::pending(answer.to_string());
        }
        let failed = check(&answer);
        // The replacement watcher can miss one write's five-second window.
        if failed["check"] == "match_set_unknown"
            && failed["detail"]
                == "Norn did not receive every change made before this write within 5 seconds, \
                    so which documents match is not known; send the plan again"
        {
            return Observed::pending(answer.to_string());
        }
        assert_eq!(failed["check"], "match_set_differs", "{answer}");
        assert_eq!(
            failed["unexpected"]["paths"],
            json!(["tasks/claimant.md"]),
            "{answer}"
        );
        Observed::Met(())
    });
    assert!(markers(&case.root).is_empty());
}

/// **A root that takes no new file refuses a guarded write and no other**, and
/// says so.
#[test]
fn a_root_that_takes_no_new_file_refuses_only_a_guarded_write() {
    use std::os::unix::fs::PermissionsExt;

    let case = a_case("guarded-read-only");
    // The history stands, so that its first write is not what refuses.
    assert!(send(&case, Surface::Wire, &guarded("first"))["report"].is_object());
    let mode = |mode| {
        std::fs::set_permissions(&case.root, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o555);
    if std::fs::write(case.root.join("probe"), "").is_ok() {
        mode(0o755);
        eprintln!("this account bypasses directory modes; a read-only root is unasserted");
        return;
    }
    let refused = send(&case, Surface::Wire, &guarded("second"));
    let edited = case.mcp(
        "edit",
        json!({"vault": notes(), "path": "tasks/b.md",
            "edits": [{"edit": "str_replace", "old_str": "first", "new_str": "second"}]}),
    );
    let mut asked = guarded("second");
    asked["mode"] = json!("preview");
    let shown = send(&case, Surface::Wire, &asked);
    mode(0o755);
    let failed = check(&refused);
    assert_eq!(failed["check"], "match_set_unknown", "{refused}");
    let why = failed["detail"].as_str().unwrap();
    assert!(why.contains("root takes no new file"), "{why}");
    assert!(edited["report"].is_object(), "{edited}");
    assert!(
        shown["report"].is_object(),
        "a preview makes no file: {shown}"
    );
    assert!(send(&case, Surface::Wire, &guarded("second"))["report"].is_object());
}

/// After a watcher overflow, writes are refused until the vault is read again.
/// The case probe, root open or directory walk may still report the earlier
/// denial, and the reset's own changes can overtake its plan. Other unknown
/// match sets, such as unreadable fields, must still fail the case.
#[cfg(target_os = "linux")]
fn reset_pending(answer: &Value, root: &Path) -> bool {
    let detail = &answer["error"]["detail"];
    match detail["code"].as_str() {
        Some("host/entry-untrusted") => {
            let reason = &detail["reason"];
            if reason["kind"] != "environmental_refusal" {
                return reason["kind"] == "watcher_overflow";
            }
            let denied = std::io::Error::from_raw_os_error(libc::EACCES);
            reason["detail"] == format!("reading directory : {denied}")
                || reason["detail"]
                    == format!("cannot inspect vault root {}: {denied}", root.display())
                || reason["detail"] == format!("opening directory {}: {denied}", root.display())
        }
        Some("vault/plan-refused") => {
            let failed = check(answer);
            failed["check"] == "match_set_unknown"
                && failed["detail"]
                    == "files in the vault changed while the plan was being checked, so which \
                        documents match is not known; send the plan again"
        }
        _ => false,
    }
}

/// **A change of mode hides no claimant**: neither one of the vault's root, nor
/// one of a folder above it, of which no report comes, nor one within. Each is
/// denied while the watcher looks at a new folder, and searched again before the
/// write is sent. The claimant is saved before that or after it, in a folder that
/// stood or in the new one.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_denied_for_a_moment_hides_no_claimant() {
    use std::os::unix::fs::PermissionsExt;

    let case = a_case("guarded-denied");
    let above = case.root.parent().unwrap().join("above");
    let root = above.join("vault");
    for folder in ["a/b", "tasks"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    std::fs::write(root.join("a.md"), TASK).unwrap();
    case.register("denied", &root);
    let asked = |status: &str| {
        let mut asked = guarded(status);
        asked["vault"]["name"] = json!("denied");
        asked
    };
    let mode = |at: &Path, mode| {
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    assert!(send(&case, Surface::Wire, &asked("first"))["report"].is_object());
    mode(&above, 0o600);
    let is_held = std::fs::symlink_metadata(&root).is_err();
    mode(&above, 0o755);
    if !is_held {
        eprintln!("this account bypasses directory modes; a denied folder is unasserted");
        return;
    }
    let mut wrong = Vec::new();
    let mut round = 0;
    for turn in 0..rounds(3) {
        for (label, denied) in [
            ("root", &root),
            ("above", &above),
            ("within", &root.join("a")),
        ] {
            // `new`: whether it is in the folder that the watcher could not reach.
            for (saved_first, new) in [(true, false), (true, true), (false, false), (false, true)] {
                for wait in [0, 5, 60] {
                    round += 1;
                    let folder = root.join(format!("a/x{round}"));
                    let claimant = if new { &folder } else { &root.join("a/b") };
                    let claimant = claimant.join(format!("c{round}.md"));
                    std::fs::create_dir(&folder).unwrap();
                    if saved_first {
                        std::fs::write(&claimant, CLAIMANT).unwrap();
                    }
                    mode(denied, 0o600);
                    std::thread::sleep(Duration::from_millis(wait));
                    mode(denied, 0o755);
                    if !saved_first {
                        std::fs::write(&claimant, CLAIMANT).unwrap();
                    }
                    let status = format!("lost{round}");
                    let answer = send(&case, Surface::Wire, &asked(&status));
                    let on_disk = std::fs::read_to_string(root.join("a.md")).unwrap();
                    if answer["report"].is_object() || on_disk.contains(&status) {
                        wrong.push(format!(
                            "{turn} {label} saved first {saved_first}, new {new}, {wait} ms"
                        ));
                    }
                    // The next round begins with one match. What the host read
                    // while it was denied it reads again when it is told to.
                    std::fs::remove_file(&claimant).unwrap();
                    mode(&root.join("a"), 0o755);
                    std::fs::write(root.join("a.md"), TASK).unwrap();
                    support::observed("the vault to take a write", || {
                        let applied = send(&case, Surface::Wire, &asked("todo"));
                        if applied["report"].is_object() {
                            return Observed::Met(());
                        }
                        let why = format!("{label} {saved_first} {new} {wait}: {applied}");
                        assert!(reset_pending(&applied, &root), "{why}");
                        Observed::pending(why)
                    });
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "applied {} of {round}: {wrong:#?}",
        wrong.len()
    );
    assert!(markers(&root).is_empty());
}
