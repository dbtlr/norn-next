//! Real serving-process peaks: the measuring launcher reaps the server,
//! while the parent generates the fixture and drives the HTTP workload.
//!
//! **These are the resident-set bars for attach, read and plan.** Each subject
//! is a real `norn serve` the parent drives over the wire, and each bar reads
//! the server's own peak through testkit's measuring launcher. The in-process
//! heap pairs that hold what a read or a plan keeps per document stay in
//! `norn-host`'s `memory` suite, as does the fixed cost of an empty attach,
//! which a listening server without a registration does not measure.
//!
//! **A reading is only a statement about work that happened.** Every measured
//! server is held to a nonempty attachment of the documents its tree holds,
//! the read mix to the rows each of its eight shapes answers, and the
//! planning workload to the targets each of its writes lands, so a workload
//! that was skipped, answered nothing or landed nothing fails rather than
//! reading as a cheap one.
#![allow(clippy::disallowed_methods)] // Generated trees and isolated child state.

mod support;

use norn_testkit::memory_plan;
use norn_testkit::process::Run;
use norn_wire::{
    ApplyMode, ApplyParams, ApplyReport, AuthoredValue, Column, Confidence, CountParams,
    CountReport, DeleteParams, DescribeParams, DescribeReport, Direction, DocumentPath,
    FieldChange, FindParams, FindReport, GetParams, GetReport, GroupKey, MoveParams, MoveSubject,
    PlanDocument, Predicate, RepairParams, ResolutionTarget, ResolvedPlan, SearchParams,
    SearchReport, SetParams, Sort, SortKey, ValidateParams, ValidateReport, VaultAddress,
    VaultAnswer, WriteTarget,
};
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use support::{Fixture, exchange_within, free_port};

/// The seed every subject's tree is generated from, as `norn-host`'s memory
/// suite generates its own.
const SEED: u64 = 7;

/// The schema the attach and read subjects attach under: the minimal schema
/// and a tag vocabulary that leaves two of the generated tags out and reports
/// them, so the validate shape has findings to page over.
const READ_SCHEMA: &str = "version: 1\ntags:\n  declared: [research, writing, infra, reading, personal, planning, review, reference]\n  undeclared: report\n";

/// The document the parent's first request names, which starts the attach,
/// and the one document linking it by its bare stem. Both stand at the root
/// of every subject's tree, beside the generated documents.
const PROBE: &str = "memory-gate-probe.md";
const PROBE_STEM: &str = "memory-gate-probe";
const REFERRER: &str = "memory-gate-referrer.md";
const PROBED: usize = 2;

/// How long one request may take to answer: a runaway bound, far above any
/// answer at these profiles.
const ANSWER_WITHIN: Duration = Duration::from_secs(60);

/// What a measured server does once it first answers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Workload {
    /// Nothing: no vault is registered.
    Null,
    /// Attach the tree and wait for Ready.
    Attach,
    /// Attach, then run the read mix.
    Read,
    /// Attach the tree with the planning workload planted, then preview and
    /// apply every write of it.
    Plan,
}

impl Workload {
    fn name(self) -> &'static str {
        match self {
            Workload::Null => "null",
            Workload::Attach => "attach",
            Workload::Read => "read",
            Workload::Plan => "plan",
        }
    }
}

/// How many pages the read mix's find reads through its cursor, and the page
/// every shape is bounded at.
const READ_PAGES: usize = 8;
const PAGE: u32 = 25;

/// What each shape of the read mix answers, in the order it runs, at either
/// profile: rows for a page, the documents a links-to count tallies, one for a
/// record. The trees are generated from [`SEED`] and the requests are fixed,
/// so every answer is a known number, and a shape skipped, swapped for a
/// cheaper one or answered short reports a number other than its own. The
/// count groups the six generated types and the probe and referrer, which
/// carry none, as a seventh.
const READ_ANSWERS: [(&str, usize); 8] = [
    ("find", READ_PAGES * PAGE as usize),
    ("count", 7),
    ("get", 1),
    ("links-to", 1),
    ("backlinks", 1),
    ("validate", PAGE as usize),
    ("search", PAGE as usize),
    ("describe", 15),
];

/// One wire request, held to a 200 answer.
fn call(port: u16, bearer: &str, verb: &str, body: &impl serde::Serialize) -> serde_json::Value {
    let reply = exchange_within(
        port,
        "POST",
        &format!("/v1/wire/{verb}"),
        Some(bearer),
        &serde_json::to_vec(body).unwrap(),
        ANSWER_WITHIN,
    );
    assert_eq!(reply.status, 200, "{verb}: {}", reply.body_text());
    serde_json::from_slice(&reply.body).unwrap()
}

/// A read verb's report, held to every part of the request applied: a part
/// it could not apply is answered unsatisfied rather than refused, so an
/// answer with one is a shape that did not run as asked.
fn read<R: serde::de::DeserializeOwned>(
    port: u16,
    bearer: &str,
    shape: &str,
    verb: &str,
    params: &impl serde::Serialize,
) -> R {
    let answer: VaultAnswer<R> = serde_json::from_value(call(port, bearer, verb, params))
        .unwrap_or_else(|problem| panic!("the {shape} shape's answer: {problem}"));
    assert!(
        answer.unsatisfied.is_empty(),
        "the {shape} shape left parts unapplied: {:?}",
        answer.unsatisfied
    );
    answer.report
}

/// A write verb's report.
fn write(port: u16, bearer: &str, verb: &str, params: &impl serde::Serialize) -> ApplyReport {
    let answer = call(port, bearer, verb, params);
    serde_json::from_value(answer["report"].clone())
        .unwrap_or_else(|problem| panic!("the {verb} answer {answer}: {problem}"))
}

/// The plan a write verb's preview answered.
fn previewed(port: u16, bearer: &str, verb: &str, params: &impl serde::Serialize) -> ResolvedPlan {
    memory_plan::previewed(verb, write(port, bearer, verb, params))
        .unwrap_or_else(|problem| panic!("{problem}"))
}

/// How many documents the vault derives that `predicates` admit.
fn documents(
    port: u16,
    bearer: &str,
    address: &VaultAddress,
    predicates: impl IntoIterator<Item = Predicate>,
) -> usize {
    let tallies: CountReport = read(
        port,
        bearer,
        "document count",
        "count",
        &CountParams::new(address.clone()).with_predicates(predicates),
    );
    tallied(&tallies)
}

/// The documents a count's rows tally.
fn tallied(report: &CountReport) -> usize {
    let page = report.page().expect("a page of tallies");
    let tallied: u64 = page.rows.iter().map(|tally| tally.count).sum();
    usize::try_from(tallied).unwrap()
}

/// Lay `workload`'s tree for `profile` at `root`, and hand back how many
/// documents it holds.
fn lay_out(root: &Path, profile: &str, workload: Workload) -> usize {
    let generated = norn_fixtures::Profile::by_name(profile).unwrap();
    norn_fixtures::generate(&generated, SEED, root).unwrap();
    std::fs::create_dir_all(root.join(".norn")).unwrap();
    std::fs::write(root.join(PROBE), "---\nstatus: draft\n---\n# Probe\nbody\n").unwrap();
    std::fs::write(
        root.join(REFERRER),
        format!("# Referrer\n[[{PROBE_STEM}]]\n"),
    )
    .unwrap();
    if workload == Workload::Plan {
        memory_plan::plant(root).unwrap();
        generated.docs + PROBED + memory_plan::PLANTED
    } else {
        std::fs::write(root.join(".norn/schema.yaml"), READ_SCHEMA).unwrap();
        generated.docs + PROBED
    }
}

/// Generation, installation and HTTP-client allocations belong to the parent,
/// never to the measured child. A null child uses exactly the same executable
/// and launcher and reaches listening without registering any vault.
///
/// **The bars hold only for the build they were authored on**: the guard
/// refuses an optimized build or a profile override before anything runs, as
/// it does for every memory lane's children.
fn peak(profile: Option<&str>, workload: Workload) -> u64 {
    norn_testkit::build_subject::check_current_unoptimized()
        .unwrap_or_else(|message| panic!("{message}"));
    assert_eq!(profile.is_none(), workload == Workload::Null);
    let fixture = Fixture::new("serve-memory");
    let root = fixture.sandbox.work_dir().join("vault");
    let laid = profile.map(|profile| lay_out(&root, profile, workload));
    let port = free_port();
    let mut resident = None;
    let mut failed = None;
    let result = Run::new(&fixture.sandbox, &fixture.binary)
        .args(["serve", "--port", &port.to_string()])
        .deadline(Duration::from_secs(240))
        .wait_controlled(|group| {
            // The kernel completes a connection once the socket listens, which
            // is before the host leaves its start, and a SIGTERM in that window
            // ends the start with exit 1. Only an answered request proves the
            // host is serving; an unauthenticated one costs it the least.
            support::eventually("serve listening", || {
                std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            });
            assert_eq!(
                support::exchange(port, "GET", "/", None, b"").status,
                401,
                "the host answers before it is measured"
            );
            let prefaulted = prefault_the_server(group);
            // A failed workload is kept as its payload and raised once the
            // server is stopped: a panic here would unwind before SIGTERM, and
            // the launcher's waiter would hold the still-listening server until
            // its deadline. The same holds for a prefault or final-reading
            // failure, kept as a result below.
            let bearer = fixture.default_bearer();
            failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(laid) = laid {
                    run(port, &bearer, &root, laid, workload);
                }
            }))
            .err();
            let measured = prefaulted.map(|prefaulted| {
                let (server, after_prefault) = prefaulted?;
                let at_end = norn_testkit::image::residency_of(server)
                    .map_err(|error| format!("reading the final residency: {error}"))?
                    .ok_or_else(|| "the final residency is not reported".to_owned())?;
                norn_testkit::image::ResidencyReport {
                    after_prefault,
                    at_end,
                }
                .wholly_resident()
            });
            // SAFETY: this is the owned, still-running measuring group. Its
            // launcher shields SIGTERM and accounts for the server it reaps.
            assert_eq!(unsafe { libc::kill(-group, libc::SIGTERM) }, 0);
            resident = measured;
        })
        .unwrap();
    if let Some(payload) = failed {
        std::panic::resume_unwind(payload);
    }
    result.assert_success();
    let name = workload.name();
    if let Some(Err(problem)) = &resident {
        panic!("serve {profile:?} {name}: {problem}");
    }
    let resident = resident.and_then(Result::ok);
    eprintln!(
        "serve {profile:?} {name}: {} peak RSS bytes, executable {resident:?} bytes resident",
        result.peak_rss_bytes
    );
    result.peak_rss_bytes
}

/// Register the tree at `root`, which holds `laid` documents, attach it, and
/// run `workload` over it.
///
/// **The attachment is held to every document the tree holds**, counted once
/// it is Ready, so a server that attached nothing, or a part of the tree, is
/// not read as a cheap attach.
fn run(port: u16, bearer: &str, root: &Path, laid: usize, workload: Workload) {
    call(
        port,
        bearer,
        "vault_register",
        &json!({"registration":{"name":"notes", "root":root}}),
    );
    let address = VaultAddress::name(norn_wire::VaultName::new("notes").unwrap());
    call(
        port,
        bearer,
        "get",
        &GetParams::new(address.clone(), ResolutionTarget::new(PROBE).unwrap()),
    );
    let until = std::time::Instant::now() + Duration::from_secs(180);
    loop {
        let status = call(port, bearer, "vault_status", &json!({"vault":address}));
        if status["status"]["published"]["state"]["state"] == "ready" {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "attachment did not reach Ready: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let attached = documents(port, bearer, &address, []);
    assert_eq!(
        attached, laid,
        "the server attached {attached} of the tree's {laid} documents"
    );
    match workload {
        Workload::Null | Workload::Attach => {}
        Workload::Read => {
            let answered = read_mix(port, bearer, &address);
            assert_eq!(
                answered, READ_ANSWERS,
                "the read mix answered other than as pinned, so the peak is not a peak over the mix"
            );
        }
        Workload::Plan => {
            let landed = plan_mix(port, bearer, root, &address);
            memory_plan::landed_as_pinned(&landed).unwrap_or_else(|problem| panic!("{problem}"));
            let standing = documents(port, bearer, &address, []);
            assert_eq!(
                standing,
                laid - 1,
                "every planted document stands once the plans land, less the one deleted"
            );
        }
    }
}

/// Run the read mix's eight shapes, each through its own wire request, and
/// hand back the rows each answered, in [`READ_ANSWERS`] order.
///
/// The shapes are `norn-host`'s read mix: a find under a predicate, newest
/// `created` first, paged through its cursor with each row carrying its
/// fields, tags and links; a count grouped by `type`; a get of a bare stem,
/// resolved as a suffix; a links-to count and a backlinks find narrowed to the
/// documents linking that stem; a validate page narrowed by the path part of
/// the first top-level directory the find read; a lexical search page; and a
/// describe page of facets.
fn read_mix(port: u16, bearer: &str, address: &VaultAddress) -> Vec<(&'static str, usize)> {
    let mut answered = Vec::with_capacity(READ_ANSWERS.len());
    let find = FindParams::new(address.clone())
        .with_predicates([Predicate::not_equal_to("type", "meeting")])
        .with_columns([Column::fields(), Column::tags(), Column::links()])
        .with_sort(Sort::new(SortKey::field("created"), Direction::Descending))
        .with_limit(PAGE);
    let mut after = None;
    let mut found = 0;
    let mut directory = None;
    for _ in 0..READ_PAGES {
        let mut page = find.clone();
        if let Some(cursor) = after.take() {
            page = page.with_after(cursor);
        }
        let report: FindReport = read(port, bearer, "find", "find", &page);
        found += report.page.rows.len();
        directory = directory.or_else(|| {
            report
                .page
                .rows
                .iter()
                .find_map(|row| row.path.as_str().split_once('/'))
                .map(|(directory, _)| directory.to_string())
        });
        after = report.page.next;
        if after.is_none() {
            break;
        }
    }
    answered.push(("find", found));

    let tallies: CountReport = read(
        port,
        bearer,
        "count",
        "count",
        &CountParams::new(address.clone())
            .with_by([GroupKey::field("type")])
            .with_limit(PAGE),
    );
    let tallies = tallies.page().expect("a page of tallies");
    answered.push(("count", tallies.rows.len()));

    let target = || ResolutionTarget::new(PROBE_STEM).unwrap();
    let got: GetReport = read(
        port,
        bearer,
        "get",
        "get",
        &GetParams::new(address.clone(), target()),
    );
    let GetReport::Record { document, .. } = &got else {
        panic!("a get of the bare stem `{PROBE_STEM}` answered no record: {got:?}");
    };
    assert_eq!(
        document.path.as_str(),
        PROBE,
        "the bare stem resolved to another document"
    );
    answered.push(("get", 1));

    let linking: CountReport = read(
        port,
        bearer,
        "links-to",
        "count",
        &CountParams::new(address.clone()).with_predicates([Predicate::links_to(target())]),
    );
    answered.push(("links-to", tallied(&linking)));

    let backlinks: FindReport = read(
        port,
        bearer,
        "backlinks",
        "find",
        &FindParams::new(address.clone())
            .with_predicates([Predicate::links_to(target())])
            .with_limit(PAGE),
    );
    assert!(
        backlinks
            .page
            .rows
            .iter()
            .any(|row| row.path.as_str() == REFERRER),
        "the backlinks of `{PROBE_STEM}` leave out `{REFERRER}`, whose link names it"
    );
    // Both shapes narrow by the one links-to part, so where the backlinks fit
    // one page the count tallies exactly the documents the page lists.
    if backlinks.page.next.is_none() {
        assert_eq!(
            tallied(&linking),
            backlinks.page.rows.len(),
            "the links-to count and the backlinks page disagree on who links the probe"
        );
    }
    answered.push(("backlinks", backlinks.page.rows.len()));

    let directory = directory.expect("a row the find read sits in a directory");
    let findings: ValidateReport = read(
        port,
        bearer,
        "validate",
        "validate",
        &ValidateParams::new(address.clone())
            .with_predicates([Predicate::path(format!("{directory}/**"))])
            .with_limit(PAGE),
    );
    let ValidateReport::Findings { page, .. } = &findings else {
        panic!("a validate asking for findings answered {findings:?}");
    };
    answered.push(("validate", page.rows.len()));

    let hits: SearchReport = read(
        port,
        bearer,
        "search",
        "search",
        &SearchParams::new(address.clone(), "baseline").with_limit(PAGE),
    );
    answered.push(("search", hits.page.rows.len()));

    let facets: DescribeReport = read(
        port,
        bearer,
        "describe",
        "describe",
        &DescribeParams::new(address.clone()).with_limit(PAGE),
    );
    answered.push(("describe", facets.rows.len()));
    answered
}

/// Run the planning workload of [`memory_plan`] through the wire and hand
/// back the targets each write landed, in the order it landed them.
///
/// The order is `norn-host`'s planning child's: the outside move the repair
/// follows, derived before anything is planned; the repair's preview, held to
/// the fixes the workload plants; the set, move and delete previews; their
/// applies, each sending back exactly the plan its preview answered; and last
/// the repair, applied by its own verb once every other write has landed.
fn plan_mix(
    port: u16,
    bearer: &str,
    root: &Path,
    address: &VaultAddress,
) -> Vec<(&'static str, usize)> {
    std::fs::rename(
        root.join(memory_plan::MOVED_AWAY),
        root.join(memory_plan::MOVED_LIVE),
    )
    .expect("moving a document outside norn");
    let at = |path: &str| documents(port, bearer, address, [Predicate::path(path)]);
    support::eventually("the outside move is derived", || {
        at(memory_plan::MOVED_LIVE) == 1 && at(memory_plan::MOVED_AWAY) == 0
    });
    let document = |at: &str| DocumentPath::new(at).unwrap();
    let repair = |mode| {
        RepairParams::new(address.clone(), mode)
            .with_limit(memory_plan::REPAIR_LIMIT)
            .with_threshold(Confidence::Suggested)
    };

    let repaired = previewed(port, bearer, "repair", &repair(ApplyMode::Preview));
    memory_plan::check_repair_preview(&repaired).unwrap_or_else(|problem| panic!("{problem}"));
    drop(repaired);
    let set = previewed(
        port,
        bearer,
        "set",
        &SetParams::new(
            address.clone(),
            ApplyMode::Preview,
            WriteTarget::matching([Predicate::equal_to(
                memory_plan::SET_FIELD,
                memory_plan::SET_FROM,
            )]),
            vec![FieldChange::set(
                memory_plan::SET_FIELD,
                AuthoredValue::string(memory_plan::SET_TO),
            )],
        ),
    );
    let hub = previewed(
        port,
        bearer,
        "move",
        &MoveParams::new(
            address.clone(),
            ApplyMode::Preview,
            MoveSubject::document(
                document(memory_plan::HUB_FROM),
                document(memory_plan::HUB_TO),
            ),
        ),
    );
    assert_eq!(
        hub.operations[0].cascade.len(),
        memory_plan::HUB_IN_LINKS,
        "the hub's move planned a cascade other than one rewrite per in-link"
    );
    let deleted = previewed(
        port,
        bearer,
        "delete",
        &DeleteParams::new(
            address.clone(),
            ApplyMode::Preview,
            document(memory_plan::DELETED),
        ),
    );

    let mut landed = Vec::with_capacity(memory_plan::WRITES_AND_REPAIR.len());
    for (verb, plan) in [("set", set), ("move", hub), ("delete", deleted)] {
        let applied = write(
            port,
            bearer,
            "apply",
            &ApplyParams::new(ApplyMode::Apply, PlanDocument::resolved(plan)),
        );
        let targets =
            memory_plan::landed(verb, applied).unwrap_or_else(|problem| panic!("{problem}"));
        landed.push((verb, targets));
    }
    let repaired = write(port, bearer, "repair", &repair(ApplyMode::Apply));
    let targets =
        memory_plan::landed("repair", repaired).unwrap_or_else(|problem| panic!("{problem}"));
    landed.push(("repair", targets));
    landed
}

/// Make the server's executable wholly resident, as every `norn-host` memory
/// child makes its own, and hand back the server's pid and its residency.
///
/// **Without it the code term depends on the page cache, not on the server.**
/// The kernel maps a touched text page and, through fault-around, the cached
/// pages beside it. How far that reaches varies with the page cache's state for
/// the freshly copied binary, most likely the size of the folios it was written
/// into; the evidence below shows the effect, not that mechanism. In NORN-577
/// evidence run 44273242054, 72 of 1,200 null servers on 20 hosted
/// `ubuntu-latest` jobs, some on every job, held exactly 17,904 KiB of text
/// where the rest held 20,604–21,808 KiB. Their other resident pages, anonymous memory, threads
/// and stacks matched the rest, and they took more minor faults, not fewer:
/// each fault mapped less text. The suite subtracts the least of three nulls,
/// so one such server raised every above-null reading of its job by about
/// 3 MB. With the executable wholly resident in every server,
/// null and measured alike, the term is the file's mapped size at the two
/// sampled points, and the differences cancel it.
///
/// The server prefaults after its first answer rather than at its entry: it
/// runs no harness this suite could enter, and what it touched starting is
/// resident already. Linux only, where the bars gate; elsewhere `None`. A
/// failure to prefault is returned, not raised, so the caller can stop the
/// server before reporting it.
///
/// **The claim is two readings, not the whole run.** The suite checks that the
/// executable is wholly resident after the prefault and again just before
/// SIGTERM. Under memory pressure, executable pages reclaimed and faulted back
/// between those readings could lower the recorded peak, and neither reading
/// would show it.
fn prefault_the_server(
    group: libc::pid_t,
) -> Option<Result<(libc::pid_t, norn_testkit::image::Residency), String>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let server = server_in(group);
    let prefaulted = norn_testkit::image::prefault_process(server)
        .map_err(|error| format!("prefaulting the server: {error}"))
        .transpose()?;
    Some(prefaulted.map(|residency| (server, residency)))
}

/// The one process of the measuring `group` other than its launcher, which
/// leads it: the server the launcher started and will reap.
fn server_in(group: libc::pid_t) -> libc::pid_t {
    let members: Vec<libc::pid_t> = std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            entry
                .ok()?
                .file_name()
                .to_str()?
                .parse::<libc::pid_t>()
                .ok()
        })
        .filter(|&pid| pid != group)
        .filter(|&pid| {
            // `stat`'s fields after the parenthesised command are state,
            // parent and process group.
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')').and_then(|(_, rest)| {
                    rest.split_whitespace().nth(2)?.parse::<libc::pid_t>().ok()
                }) == Some(group)
            })
        })
        .collect();
    assert_eq!(
        members.len(),
        1,
        "the measuring group {group} holds one server: {members:?}"
    );
    members[0]
}

/// How far attach, read and plan may raise the server's peak above the null
/// server's, in bytes, at either profile. Read runs the eight-shape mix,
/// including eight rich find pages and report encoding. Plan runs the whole
/// planning workload of [`memory_plan`]: previews of a repair, a `set
/// --where`, a hub move and a delete, the last three applied as previewed and
/// the repair applied by its own verb.
///
/// **Every server holds its executable wholly resident** (see
/// [`prefault_the_server`]), so the code term cancels and these bound what
/// the work holds beyond an empty listening server. The ceilings are authored
/// by the rule of `norn-host`'s `tests/baselines`: 1.61x the highest hosted
/// reading, rounded up to a whole MiB, from at least three runs.
///
/// Measured on 45 hosted `ubuntu-latest` jobs, 15 in each of NORN-577 evidence
/// runs 44275100312, 44275119129 and 44275128386, tabled below. Their 135 null
/// peaks read 53,424,128–53,964,800 bytes in one population, each with the
/// executable's 51,081,216 bytes resident. Each job subtracts the least of its
/// three.
///
/// - **Attach: 12 MiB.** 4,923,392–5,611,520 bytes at 300 documents and
///   7,180,288–7,680,000 at 2,000; the highest is in run 44275100312, job 2,
///   over a null of 53,448,704. 1.61x is 11.79 MiB. It leaves 4.90 MB (64%) of
///   headroom over that reading.
/// - **Read: 31 MiB.** 16,470,016–17,072,128 and 19,001,344–19,714,048; the
///   highest is in run 44275119129, job 3, over 53,616,640. 1.61x is 30.27 MiB.
///   It leaves 12.79 MB (65%).
/// - **Plan: 24 MiB, from local readings** (NORN-602). The hosted readings
///   below are of the earlier plan subject, one `set` preview, which read
///   5,304,320–5,955,584 and 7,122,944–7,639,040 under a 12 MiB ceiling. The
///   whole planning workload read 9,625,600–10,280,960 bytes at 300 documents
///   and 14,471,168–14,987,264 at 2,000 over five local runs on
///   x86_64-linux-glibc on 2026-12-14, against nulls of 90,484,736–90,726,400
///   with a debug executable of 78,761,984 bytes resident; the highest is
///   14,987,264, and 1.61x is 23.01 MiB. It leaves 10.18 MB (68%) of headroom.
///   Three runs of the earlier workloads on the same machine read the earlier
///   plan subject at 5,128,192–5,472,256 and 7,229,440–7,450,624, inside the
///   hosted band, so a local reading of this subject stands near a hosted one.
///   Three hosted runs on `ubuntu-latest` agree (49304885661, 49309808809
///   and 49339996780): 10,375,168–10,498,048 at 300 documents and
///   14,479,360–14,995,456 at 2,000, over nulls of 91,779,072–92,225,536.
///   The highest is in run 49304885661, and 1.61x of it is 23.02 MiB, so the
///   bound stands by the hosted rule as well.
///
/// The attach and read readings are of the subjects before NORN-602 added the
/// attachment's document count, the read mix's bare-stem get and its
/// path-narrowed validate. Those changes moved neither on the local machine:
/// three runs before them read attach at 4,718,592–5,111,808 and
/// 7,069,696–7,438,336 and read at 16,334,848–16,433,152 and
/// 19,099,648–19,603,456, and five runs after them 4,677,632–5,431,296 and
/// 7,114,752–7,593,984, and 16,322,560–16,732,160 and 19,197,952–19,841,024.
///
/// They were 24, 40 and 28 MiB over a null whose text residency was left to
/// fault-around. That definition also carried the code each work path touched
/// beyond the null's, and about 4–6% of null servers held about 3 MB less text
/// than the rest (NORN-577), which left the attach ceiling 2.55 MB of headroom
/// over the highest of 73 hosted readings.
///
/// Readings in KiB: the job's null, then each subject above it, the plan being
/// the earlier single `set` preview.
///
/// | run, job | null | 300: attach, read, plan | 2,000: attach, read, plan |
/// | --- | --- | --- | --- |
/// | 44275100312, 1 | 52,264 | 5,248, 16,524, 5,524 | 7,368, 19,184, 7,272 |
/// | 44275100312, 2 | 52,196 | 5,176, 16,276, 5,484 | 7,500, 19,132, 7,228 |
/// | 44275100312, 3 | 52,356 | 5,084, 16,320, 5,564 | 7,156, 18,904, 7,220 |
/// | 44275100312, 4 | 52,276 | 5,448, 16,636, 5,444 | 7,404, 19,028, 7,460 |
/// | 44275100312, 5 | 52,448 | 5,128, 16,200, 5,516 | 7,184, 18,908, 7,308 |
/// | 44275100312, 6 | 52,256 | 5,324, 16,400, 5,404 | 7,388, 18,976, 7,352 |
/// | 44275100312, 7 | 52,348 | 5,232, 16,292, 5,588 | 7,316, 18,940, 7,220 |
/// | 44275100312, 8 | 52,396 | 5,060, 16,256, 5,440 | 7,172, 18,992, 7,152 |
/// | 44275100312, 9 | 52,344 | 5,012, 16,400, 5,700 | 7,088, 19,080, 7,212 |
/// | 44275100312, 10 | 52,292 | 5,240, 16,364, 5,468 | 7,408, 19,052, 7,320 |
/// | 44275100312, 11 | 52,332 | 5,132, 16,224, 5,460 | 7,260, 18,992, 7,188 |
/// | 44275100312, 12 | 52,516 | 4,808, 16,092, 5,228 | 7,092, 18,784, 7,180 |
/// | 44275100312, 13 | 52,260 | 5,060, 16,332, 5,816 | 7,312, 18,904, 7,312 |
/// | 44275100312, 14 | 52,308 | 5,432, 16,336, 5,436 | 7,364, 18,988, 7,364 |
/// | 44275100312, 15 | 52,268 | 4,956, 16,556, 5,772 | 7,344, 18,824, 7,176 |
/// | 44275119129, 1 | 52,312 | 5,104, 16,628, 5,448 | 7,200, 19,180, 7,196 |
/// | 44275119129, 2 | 52,364 | 5,364, 16,392, 5,556 | 7,168, 18,928, 7,388 |
/// | 44275119129, 3 | 52,360 | 5,232, 16,468, 5,404 | 7,396, 19,252, 7,256 |
/// | 44275119129, 4 | 52,392 | 5,184, 16,660, 5,468 | 7,212, 19,084, 7,372 |
/// | 44275119129, 5 | 52,384 | 5,000, 16,348, 5,452 | 7,212, 18,768, 7,232 |
/// | 44275119129, 6 | 52,264 | 5,292, 16,348, 5,380 | 7,280, 18,960, 7,308 |
/// | 44275119129, 7 | 52,376 | 5,216, 16,408, 5,592 | 7,272, 18,820, 7,108 |
/// | 44275119129, 8 | 52,376 | 5,112, 16,304, 5,440 | 7,316, 19,184, 7,284 |
/// | 44275119129, 9 | 52,292 | 5,076, 16,408, 5,180 | 7,468, 19,172, 7,372 |
/// | 44275119129, 10 | 52,572 | 4,816, 16,084, 5,508 | 7,044, 18,632, 6,956 |
/// | 44275119129, 11 | 52,360 | 5,220, 16,324, 5,776 | 7,416, 18,972, 7,264 |
/// | 44275119129, 12 | 52,172 | 5,480, 16,428, 5,600 | 7,424, 18,948, 7,392 |
/// | 44275119129, 13 | 52,388 | 5,108, 16,364, 5,424 | 7,140, 18,828, 7,324 |
/// | 44275119129, 14 | 52,540 | 5,084, 16,276, 5,220 | 7,208, 18,892, 7,276 |
/// | 44275119129, 15 | 52,424 | 5,292, 16,500, 5,476 | 7,300, 18,556, 7,356 |
/// | 44275128386, 1 | 52,364 | 5,344, 16,568, 5,184 | 7,424, 19,116, 7,072 |
/// | 44275128386, 2 | 52,356 | 5,388, 16,500, 5,676 | 7,480, 18,976, 7,364 |
/// | 44275128386, 3 | 52,320 | 5,272, 16,508, 5,404 | 7,332, 19,128, 7,416 |
/// | 44275128386, 4 | 52,344 | 5,316, 16,420, 5,248 | 7,160, 18,892, 7,296 |
/// | 44275128386, 5 | 52,476 | 5,044, 16,216, 5,544 | 7,124, 18,828, 7,172 |
/// | 44275128386, 6 | 52,364 | 5,080, 16,364, 5,452 | 7,124, 18,760, 7,280 |
/// | 44275128386, 7 | 52,352 | 5,168, 16,248, 5,616 | 7,268, 18,884, 7,196 |
/// | 44275128386, 8 | 52,324 | 5,200, 16,672, 5,608 | 7,264, 19,068, 7,348 |
/// | 44275128386, 9 | 52,228 | 5,460, 16,476, 5,364 | 7,304, 19,084, 7,360 |
/// | 44275128386, 10 | 52,392 | 5,212, 16,332, 5,332 | 7,252, 18,832, 7,256 |
/// | 44275128386, 11 | 52,388 | 5,064, 16,464, 5,440 | 7,060, 19,140, 6,984 |
/// | 44275128386, 12 | 52,452 | 5,160, 16,316, 5,500 | 7,012, 18,744, 7,180 |
/// | 44275128386, 13 | 52,352 | 5,344, 16,404, 5,420 | 7,260, 19,012, 7,436 |
/// | 44275128386, 14 | 52,240 | 5,252, 16,364, 5,484 | 7,272, 18,896, 7,440 |
/// | 44275128386, 15 | 52,264 | 5,208, 16,324, 5,568 | 7,292, 19,080, 7,316 |
const CEILINGS: [u64; 3] = [12 * 1024 * 1024, 31 * 1024 * 1024, 24 * 1024 * 1024];

/// How far the 2,000-document attach may raise the peak over the 300-document
/// attach, in bytes, so a high small-profile peak cannot hide large-profile
/// retention. The null cancels in this difference.
///
/// Over the same 45 jobs it read 1,847,296–2,449,408 bytes, highest in run
/// 44275119129, job 9. 1.61x is 3.76 MiB, rounded up to **4 MiB**, which it
/// already was. It leaves 1.74 MB (71%) of headroom over that reading.
const ATTACH_GROWTH: u64 = 4 * 1024 * 1024;

/// How far the 2,000-document attach may raise the whole-process peak over the
/// 300-document attach, in per mille.
///
/// **The ratios divide whole-process peaks**, as the in-process twins in
/// `norn-host`'s `tests/baselines` do: the null's code and fixed cost dilutes
/// them rather than cancelling, and the byte bars over the null are the sharper
/// instrument. A ratio of two above-null differences instead inherits the
/// null's noise in both terms; over a null left to fault-around, that ratio
/// read 1,033–1,196 against its earlier 1,250 bar (NORN-576). Each peak now
/// carries the executable's 51,081,216 resident bytes, which dilutes the
/// ratios further.
///
/// Measured on the 45 jobs [`CEILINGS`] tables: **1.031–1.042**, highest in run
/// 44275100312, job 15. The whole-process attach peaks span 58.60–59.13 MB at
/// 300 documents and 60.86–61.27 MB at 2,000.
///
/// The bar is a quarter of headroom over the highest reading, rounded up to the
/// next twentieth: 1.35, 30% over it, as it was. Over those readings it lets
/// the 2,000-document attach grow 18.1–18.8 MB (median 18.5) before refusing
/// it. [`ATTACH_GROWTH`] bounds the same growth at 4 MiB.
const ATTACH_RATIO_PER_MILLE: u64 = 1350;

/// How far the read mix may raise the whole-process peak over the attach alone,
/// at the 2,000-document profile, in per mille. Whole-process for the reason
/// [`ATTACH_RATIO_PER_MILLE`] gives; over the null, this ratio read
/// 1,593–1,872 and failed its earlier 1,800 bar on an ordinary low attach peak
/// (NORN-576).
///
/// Measured on the same 45 jobs: **1.189–1.203**, highest in run 44275128386,
/// job 11. Whole-process reads span 72.68–73.33 MB.
///
/// The bar is a quarter of headroom over the highest reading, rounded up to the
/// next twentieth: 1.55, 29% over it. It was 1.65 over peaks without the
/// executable wholly resident. Over those readings it lets the read peak grow
/// 21.1–22.1 MB (median 21.6) before refusing it. The read ceiling in
/// [`CEILINGS`] is the sharper instrument: it refuses 12.8 MB of growth at the
/// highest reading.
///
/// It does not refuse a find that hydrates 1,000 documents with their fields,
/// tags and bodies into one 5.1 MB answer. Alone, that find raised the peak
/// about as far as the whole read mix does, 1.288–1.336 over peaks without the
/// executable wholly resident (NORN-576 evidence run 44264521896), and a ratio
/// with a quarter of headroom over the read mix cannot tell the two apart.
const READ_OVER_ATTACH_PER_MILLE: u64 = 1550;

/// The null server's peak, and each subject's peak above it: attach, read and
/// plan at the 300- and then the 2,000-document profile.
struct Readings {
    null: u64,
    above_null: [[u64; 3]; 2],
}

impl Readings {
    /// A subject's whole-process peak, which the ratios divide.
    fn whole(&self, profile: usize, workload: usize) -> u64 {
        self.null + self.above_null[profile][workload]
    }
}

fn readings() -> &'static Readings {
    static READINGS: std::sync::OnceLock<Readings> = std::sync::OnceLock::new();
    READINGS.get_or_init(|| {
        let null = (0..3).map(|_| peak(None, Workload::Null)).min().unwrap();
        let peaks = ["ambiguous", "realistic"].map(|profile| {
            [Workload::Attach, Workload::Read, Workload::Plan].map(|workload| {
                peak(Some(profile), workload)
                    .checked_sub(null)
                    .expect("subject exceeds null")
            })
        });
        eprintln!("serve peaks above null {null}: {peaks:?}");
        Readings {
            null,
            above_null: peaks,
        }
    })
}

#[test]
#[ignore = "memory-lane case: runs alone in the memory job"]
fn real_serving_attach_read_and_plan_stay_under_their_peak_rss_ceilings() {
    for (profile, peaks) in ["ambiguous", "realistic"]
        .iter()
        .zip(&readings().above_null)
    {
        for ((bytes, ceiling), workload) in
            peaks.iter().zip(CEILINGS).zip(["attach", "read", "plan"])
        {
            assert!(
                *bytes > 0 && *bytes <= ceiling,
                "the {profile} {workload} peak stands {bytes} bytes above null, past {ceiling}"
            );
        }
    }
}

#[test]
#[ignore = "memory-lane case: runs alone in the memory job"]
fn peak_memory_holds_flat_from_the_ambiguity_profile_to_the_gate_profile() {
    let readings = readings();
    let (small, large) = (readings.whole(0, 0), readings.whole(1, 0));
    assert!(
        large * 1000 <= small * ATTACH_RATIO_PER_MILLE,
        "whole-process attach pair {small} -> {large}"
    );
    let [small, large] = readings.above_null.map(|peaks| peaks[0]);
    assert!(
        large <= small + ATTACH_GROWTH,
        "attach growth {small} -> {large}"
    );
}

#[test]
#[ignore = "memory-lane case: runs alone in the memory job"]
fn reading_the_gate_profile_holds_the_process_near_its_attach_peak() {
    let readings = readings();
    let (attach, read) = (readings.whole(1, 0), readings.whole(1, 1));
    assert!(
        read * 1000 <= attach * READ_OVER_ATTACH_PER_MILLE,
        "whole-process read over attach {attach} -> {read}"
    );
}
