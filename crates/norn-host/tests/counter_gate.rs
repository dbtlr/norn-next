//! The counter gate: what a request costs over a vault a real host attached,
//! counted rather than timed. It runs on every pull request and again in full
//! regression.
//!
//! Counters measure stable work. Unlike a clock they say the same
//! thing on a loaded machine, and unlike a store-level unit test they say it
//! about the path a request really takes: a `norn-fixtures` tree on disk, a
//! production attachment that walked it, and the derived store that attachment
//! left behind.
//!
//! Seven bars, all counts:
//!
//! - **Zero on warm.** A request that only reads derives nothing, over the
//!   ~2k-document `realistic` profile — the scale the gates assert against. It
//!   is asserted twice over, because an attachment that is gone and one that is
//!   still serving are different subjects: once over the rows an attachment left
//!   behind, and once with the entry still attached under a held demand, across
//!   two passes so a cost paid on first touch is separated from the steady state.
//!   **The derivation counters answer for derivation, not for reading.** They
//!   count rows written and facts discarded, and none counts rows read, so a
//!   reader whose row count grew with the tree still reads zero on them: what
//!   this bar holds is that a warm read derives nothing. A read's own cost is
//!   held where it is counted. The store's pillars suite holds the pillar
//!   reads': a work bar drains the heal page, the four pillar enumerations and
//!   the two change feeds a row at a time through `Request::read_steps` and
//!   states each cost as a line in the rows drained, and plan bars over the ten
//!   keyed point reads assert an equality seek on the key each was given —
//!   through a named index for eight of them, and through a primary key for the
//!   field rows and the pinned-schema read. The store's read suites hold each
//!   read statement's plan, and the two bars below hold each read shape's
//!   work.
//! - **A read through a live hold reads no vault document.** A find run on a
//!   production hold's snapshot, under a live attachment, reads nothing through
//!   `norn-fs` on its own thread and moves nothing in the host's account of what
//!   its jobs derived and read off the vault, and each page runs a pinned number
//!   of statements. So does every other read shape, each asked through the host
//!   verb a client's request reaches and each read in a window of its own: the
//!   acceptance contract's count-by-field, suffix / stem resolve, links-to,
//!   findings-for-path and full-text match, and a get's page of a document's
//!   links and a describe beside them. Each zero is measured rather than
//!   structural: a document read and a walk of the root on the same thread move
//!   the first, and a document written and then removed under the same
//!   attachment moves the second. The window is the calling thread's, where a
//!   read verb runs its read; a read on a thread the verb spawned is outside it.
//! - **Size independence.** One bounded write costs the same at 300 documents
//!   and at 2000, and so does one unfiltered find paged newest first, and so
//!   does every other read shape above, each in the bounded form its verb's
//!   contract makes flat and each reading above zero on its statements and on
//!   its rows or its steps. A read shape's cost is its builder's work and the
//!   steps SQLite took over every statement run on its snapshot: statement
//!   counters, not a clock, and they do not see work a virtual table does
//!   inside a statement, so a full-text match's posting-list walk is not
//!   among them. A ceiling passes anything under it; a pair fails the moment
//!   the two scales stop moving together. Every read pair has a control that
//!   grows with the vault, run at the same two attachments, and each control
//!   must read more at the larger scale on the counts it names. The similar-stems
//!   pair reads planted stems whose trigrams no generated stem carries, beside
//!   a generated stem control whose rarity rows grow with the vault. Suggestion
//!   candidate counters — closed-set members, declared tags and heading rows —
//!   follow M, D and H, not the vault. A plan's
//!   links are held the same way: judging the links a hub's delete reaches,
//!   and generating the cascade a hub's move plans, each cost the hub's
//!   in-links at both scales. A hub's write and the judgment of its delete
//!   are held again beside namesakes of the hub that the vault's
//!   ambiguity-ignore set keeps out of its class, a subtree that grows with
//!   the vault, so a head read stepping past them would count differently.
//! - **Reads contend on one entry and run only their establishment under its
//!   gate.** Under the `overlapping reads on one entry` workload, eight reads
//!   start while a ninth holds the entry's one connection, and the hold is let
//!   go only once the host's reader-wait reading names all eight as waiting.
//!   Each read served runs exactly its snapshot's establishment under the
//!   entry gate, the deferred `BEGIN` and the one statement that establishes
//!   the snapshot, as the gate holder reads SQLite's own count of what it
//!   began on the holding thread on both sides of its hold rather than as the
//!   establishment reports it, and the gate's own take count reads no retake
//!   between those two readings, so the hold they bound is one hold; the
//!   reader-wait reading is eight; and each contended acquisition took exactly
//!   one round of the entry gate after its first, no one of them more than the
//!   ceiling authored in this crate's baselines. The control runs the same
//!   reads one after another and must fail on contention alone.
//!
//! - **An apply writes through its touched set.** A `set` by path, a hub's
//!   move, two deletes, a `set --where` and a mass delete are applied through
//!   the host's verbs at both per-PR scales, each read off the host's account
//!   of the apply job: it reads each file it touches the authored number of
//!   times for what it does to that file and no other file, commits one
//!   changeset whose work is its touched set's, opens at most one snapshot
//!   and steps no table or index end to end on it, and costs the same in every
//!   count at 300 documents as at 2000. A mass delete's re-decision is held to
//!   the Layer 3 limit per key the store's own bar holds.
//!
//! - **Rule judgment reads one document.** Judging a document against the
//!   vault schema's field declarations and rules runs in the host and reads
//!   no database, so no statement counter sees it; the judge tallies it as
//!   logical counts the host's account folds per job. The same document
//!   written under a live attachment of 300 documents and of 2000 costs the
//!   same in every one of them, and in what its job derived, opened and
//!   landed. Each declared parameter of that work — the rule count, the keys
//!   a selector names, the constraints and closed-set members the selecting
//!   rules state, and the characters of the globs a path is matched against
//!   and the weight of a placement walk — is varied alone over one document,
//!   and moves the counts it reaches in proportion and no other.
//!
//! - **An early read scans no vault table under the indexes its step
//!   built.** A from-zero build is held at each step it publishes, every read
//!   shape that step admits is asked, and every statement those reads began is
//!   planned with only the indexes the store held then.
//!
//! **Every reading is recorded, zero included.** A gate that passes says only
//! that nothing moved; which counters were asked and what each read is the
//! evidence behind it, and the write's non-zero reading beside them is what says
//! the instrument moves at all.
//!
//! **Every case here is `#[ignore]`d into the `counter-lane` lane**, and
//! dedicated Linux and macOS counter steps adopt them wholesale. Attaching thousands of
//! documents beside every other test would put a vault walk in "build and
//! test", which is a suite that stays free of measurement.
//!
//! Each generated tree sits in a testkit sandbox, which is a unix-only harness,
//! and the counter steps run on Linux and macOS.
//!
//! **The read-through-a-hold bars read the host's account**, which a build
//! reads only behind `induced-failure`, so the lane step names the feature. A
//! build without it compiles every case but the early-read census, whose
//! construction probe exists only behind it, and refuses the two that read
//! the account when they run, rather than passing them having read nothing.
#![cfg(unix)]
#![allow(clippy::disallowed_methods)] // Harness scaffolding: this suite's own generated tree.

mod attach;
mod baselines;

use std::path::Path;

use std::time::Duration;

use attach::read::{FIND_LIMIT, bounded_find, pages, the_pinned_declaration};
use norn_fs::reads::{ReadTally, ReadWindow};
use norn_host::Demand;
use norn_store::{
    Change, ContentModel, DocumentFacts, DocumentPath, ExplainedStatement, FrontmatterValue,
    IncrementProvenance, MAX_PAGE, SnapshotCounters, Store, StoredDocument, StoredPathOrder,
};
use norn_testkit::counters::CounterSnapshot;
use norn_testkit::process::Sandbox;
use norn_testkit::scale::{ScaleObservation, SizeIndependencePair};
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    CollectionPage, CollectionSelector, Column, CountParams, DescribeParams, FacetKind, FindParams,
    GetParams, GetReport, GroupKey, Predicate, ResolutionTarget, RungSelection, RungSet,
    SearchParams, TrustState, ValidateParams, ValidateReport, VaultAddress, VaultName,
};

/// The document the size-independence pair writes at both scales.
///
/// Named where no generated tree places one: the pair compares what one write
/// costs, and a path a profile already derived would cost the discard of its
/// fact rows at one scale and not the other.
const PROBE_PATH: &str = "counter-gate/probe.md";

/// **The zero-on-warm bar with the host still serving**, and again on a second
/// pass over the same store; and **a find through the live hold reads no vault
/// document**.
///
/// The case above reads what an attachment left behind: its host is gone by the
/// time a counter is read, so what it says is that the rows on disk answer
/// without deriving. This one says the other half — the entry is still
/// attached, its demand lease is still held, and its watcher is still
/// subscribed while the request runs. A read path that derived under a live
/// attachment, or that warmed something on first touch and paid for it, would
/// move a counter here and nowhere above.
///
/// Two passes over the store, and both are judged. A first pass over a store
/// nothing has read yet is where a lazily-built index or a cache filled on
/// demand would be paid for; the second is the steady state the claim is
/// about, and the pair is what separates them.
///
/// **The find runs through the hold, and reads nothing through `norn-fs`.**
/// `norn-fs` is the only file reader the host uses, and what it reads is
/// counted on the thread that asked, so two readings answer for the find. A
/// read window stands on this thread across the whole workload — both pages
/// and both passes — and reads no document opened, no stat and no directory
/// entry: that is the find itself reading nothing through `norn-fs`. The
/// host's account of its jobs reads what a read through a hold could cost the
/// vault on another thread — a job the host ran meanwhile — and reads zero
/// documents derived, files opened for their content, and changesets landed
/// and what they upserted, deleted and tombstoned. A raw `std::fs` read is
/// outside both readings: this is a claim about the reader the host has.
///
/// **The find's cost is pinned as well as its zero.** Each page runs the
/// statements [`STATEMENTS_PER_PAGE`] pins for it and hydrates a whole page, so a find
/// that ran a statement per row it hydrated fails here at any scale.
///
/// Each zero is measured rather than structural, and its control moves every
/// count it asserts. On this thread, the same window around one document read
/// through `norn-fs` moves the opens and the stats, and a walk of the
/// registration root through the walker the host attaches with moves the
/// directory entries. In the host's account, a document
/// written into the vault under the same attachment moves the documents
/// derived, the files opened, the changesets and the upserts; removing it
/// again moves the deletes and the tombstones.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn warm_requests_under_a_live_attachment_finish_at_zero() {
    the_hosts_account_is_readable();
    let profile = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), "counter-gate-live")
        .expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);

    // Host and lease are held for the whole case: demand is what keeps the idle
    // reaper away from the entry, so an entry that is still attached when the
    // last read finishes is one that was demanded throughout.
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let mut store = vault.store();
    assert_the_attachment_derived_the_profile(&mut store, &profile);
    let subject = a_derived_document(&mut store);
    let declared = the_pinned_declaration(&mut store);

    let before = vault_work(&host);
    let window = ReadWindow::open();
    let hold = host
        .begin_read(vault.name())
        .expect("a live attachment answers a read");
    assert_eq!(
        hold.reading().published(),
        &Demand::State(TrustState::Ready),
        "the read ran under a demand the entry does not publish"
    );
    assert_eq!(
        hold.reading().store().epoch(),
        store.epoch(),
        "the read answered from a database this attachment did not derive"
    );

    // The find a client asks: a predicate, an order and a bound, then the
    // page its cursor continues, each row carrying its fields and its tags.
    let tasks = bounded_find(vault.name())
        .with_predicates([Predicate::equal_to("type", "task")])
        .with_columns([Column::fields(), Column::tags()]);
    let read = pages(hold.snapshot(), &tasks, &declared, 2);

    // The passes over the store run beside the hold rather than through it: a
    // request is opened from `&mut Store`, and that is where a derivation
    // counter is. They confirm the property over the strictly more
    // derivation-capable subject.
    let first = a_warm_pass(&mut store, &subject);
    let second = a_warm_pass(&mut store, &subject);
    drop(hold);
    let read_on_this_thread = thread_reads(window.finish());
    let read_off_the_vault = before
        .delta(&vault_work(&host))
        .expect("two readings of one account");

    record_the_counters("a warm request under a live attachment, first pass", &first);
    record_the_counters(
        "a warm request under a live attachment, second pass",
        &second,
    );
    record_the_counters(
        "a find through a live hold, read through norn-fs on its thread",
        &read_on_this_thread,
    );
    record_the_counters(
        "a find through a live hold, the host's account",
        &read_off_the_vault,
    );
    record_the_counters("a find through a live hold, its work", &read.readings());

    // The entry is still the one the reads ran against, rather than one the
    // host tore down part-way: a bar over a detached entry is the case above
    // wearing this one's name.
    assert_eq!(
        host.state(vault.name()),
        Ok(TrustState::Ready),
        "the reads above were meant to run against a live attachment, and the entry is not ready"
    );
    first.assert_all_zero("the first warm request under a live attachment");
    second.assert_all_zero("the second warm request under a live attachment");

    // A zero is only a statement about a find that read something, and what
    // it read is the shape's own cost.
    assert_eq!(
        read.pages.len(),
        2,
        "the find was meant to read a first page and the one its cursor continues"
    );
    for (at, page) in read.pages.iter().enumerate() {
        assert!(
            page.unsatisfied.is_empty(),
            "page {at} of the find could not apply {:?}",
            page.unsatisfied
        );
        assert_eq!(
            (page.work.statements, page.work.documents_hydrated),
            (STATEMENTS_PER_PAGE[at], u64::from(FIND_LIMIT)),
            "page {at} of the find was meant to run {} statements and hydrate \
             a page of {FIND_LIMIT} rows, since `realistic` holds more tasks than two pages: {:?}",
            STATEMENTS_PER_PAGE[at],
            page.work
        );
    }
    for row in read.pages.iter().flat_map(|page| &page.rows) {
        let fields = attach::known(row.fields.as_ref().expect("the find projected the fields"));
        let _ = attach::known(row.tags.as_ref().expect("the find projected the tags"));
        assert!(
            fields.contains_key("type") && row.tags.is_some(),
            "{} came back without the columns the find projected",
            row.path.as_str()
        );
    }
    read_on_this_thread.assert_all_zero("a find through a live hold, on its own thread");
    read_off_the_vault.assert_all_zero("a find through a live hold, in the host's account");

    the_thread_tally_moves(&vault, subject.path.as_str());
    the_hosts_account_moves(&host, &vault);
}

/// **The other half of the thread's zero.** A read window on this thread
/// around one read of `document` and one walk of the registration root, both
/// through `norn-fs`, moves every count a thread's zero asserts.
fn the_thread_tally_moves(vault: &attach::Vault, document: &str) {
    let window = ReadWindow::open();
    norn_fs::read_and_hash(vault.path(), Path::new(document))
        .expect("reading a document the attachment derived");
    for fact in norn_fs::walk(vault.path(), &[]).expect("walking the registration root") {
        fact.expect("a walk of the registration root");
    }
    let reached = thread_reads(window.finish());
    record_the_counters(
        "one document read and one walk of the root through norn-fs",
        &reached,
    );
    for count in ["document_opens", "stats", "walk_dirents"] {
        assert!(
            reached.get(count) > 0,
            "a document read and a walk through norn-fs on this thread did not move `{count}`: \
             {reached:?}"
        );
    }
}

/// **The other half of the account's zero.** A document written into the
/// vault under a live attachment is derived by the host, and removing it is
/// deleted and tombstoned by the host; each moves its counts in the host's
/// account.
fn the_hosts_account_moves(host: &attach::ServingHost, vault: &attach::Vault) {
    let written = vault.path().join("counter-gate-derived.md");
    let derived = the_host_spends(
        host,
        || {
            std::fs::write(&written, "---\ntitle: derived\n---\n\na body\n")
                .expect("writing a document into the vault");
        },
        "derive the document written under its attachment",
        &[
            "documents_derived",
            "document_opens",
            "changesets_applied",
            "documents_upserted",
        ],
    );
    record_the_counters("a document written under a live attachment", &derived);

    let deleted = the_host_spends(
        host,
        || std::fs::remove_file(&written).expect("removing the written document"),
        "delete the document removed under its attachment",
        &[
            "changesets_applied",
            "documents_deleted",
            "tombstones_recorded",
        ],
    );
    record_the_counters("a document removed under a live attachment", &deleted);
}

/// How many statements each page of the live-hold find runs: the first page,
/// then the page its cursor continues.
///
/// Each statement runs a fixed number of times per page and none per row
/// (the pinned schema's fingerprint the find is judged under is read by the
/// statement that establishes the snapshot, NORN-653): whether a document
/// carries `type`, and whether one carries `created`, one existence seek each;
/// whether the `type` filter keeps no more documents than the page reads, a
/// count of its seek that stops one past them; then, since it keeps more, a
/// walk of the page in rounds (NORN-393) — each the row a window of the walk
/// ends at among the `created` marker rows in descending order, and the page
/// of those rows the `type` filter narrows, up to it — with, where a round
/// leaves the page short, the vault's greatest document row id, read once,
/// and the filter's count again at the walk's budget; the document rows the
/// page found, by row id; and the head of each found document's tags. On
/// `realistic` the first page's first window, 208 rows, holds fewer tasks
/// than the page reads, so it takes a second round — the span, a count and a
/// window and walk — and runs eleven; the continuation fills from its first
/// window and runs seven. The cursor the second page continues is judged
/// against the order it was minted in and becomes the page statement's bound,
/// with no statement of its own. A statement run per hydrated row would put
/// either at more than a page's rows.
const STATEMENTS_PER_PAGE: [u64; 2] = [11, 7];

/// What the host's account moved from just before `act` until every one of
/// `counts` has moved, waiting for the job the host runs on its own in answer
/// to `act`.
///
/// The baseline is read before `act` runs. The host folds a job's counts into
/// its account when the job ends, so a baseline read after the act can already
/// hold the job, and the wait would then never see its counts move.
///
/// The wait is for the whole set rather than for any one of it: the host folds
/// a job's counts into its account one at a time, so a reading taken part-way
/// through that fold shows some of a job's counts and not yet the rest. A
/// count that never moves exhausts the wait, and the failure names it.
fn the_host_spends(
    host: &attach::ServingHost,
    act: impl FnOnce(),
    what: &str,
    counts: &[&str],
) -> CounterSnapshot {
    let before = vault_work(host);
    act();
    wait_until(
        &format!("the host to {what}"),
        attach::state_budget(DERIVATION_LIMIT),
        || {
            let spent = before
                .delta(&vault_work(host))
                .expect("two readings of one account");
            let unmoved: Vec<&str> = counts
                .iter()
                .copied()
                .filter(|count| spent.get(count) == 0)
                .collect();
            if unmoved.is_empty() {
                Observed::Met(spent)
            } else {
                Observed::pending(format!(
                    "{unmoved:?} have not moved, and the host's account reads {spent:?}"
                ))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// What one thread read through `norn-fs` while a window stood over it, by
/// name.
fn thread_reads(tally: ReadTally) -> CounterSnapshot {
    [
        ("document_opens", tally.document_opens),
        ("stats", tally.stats),
        ("walk_dirents", tally.walk_dirents),
        ("write_dirents", tally.write_dirents),
    ]
    .into_iter()
    .collect()
}

/// How long the host may take to derive a document written under its
/// attachment. A runaway bound: the watcher polls far more often than this.
const DERIVATION_LIMIT: Duration = Duration::from_secs(60);

/// What of the host's account a read that reached the vault through the host
/// would move: the documents its jobs derived from the vault, the files they
/// opened for their content, and what the changesets they landed upserted,
/// deleted and tombstoned.
///
/// Watcher polls, stats and directory entries are left out: a live attachment
/// polls its watcher whatever anybody reads, and a poll reads no document.
/// Findings discarded are left out too: no control here moves them, and a
/// zero no control moves is not a measurement.
///
/// Each value is a running total over the host's life, so what a stretch of
/// work moved is the delta between two readings.
#[cfg(feature = "induced-failure")]
fn vault_work(host: &attach::ServingHost) -> CounterSnapshot {
    let account = host.evidence();
    [
        ("documents_derived", account.documents_derived),
        ("document_opens", account.document_opens),
        ("changesets_applied", account.changesets_applied),
        ("documents_upserted", account.documents_upserted),
        ("documents_deleted", account.documents_deleted),
        ("tombstones_recorded", account.tombstones_recorded),
    ]
    .into_iter()
    .collect()
}

/// A build without `induced-failure` carries no reader of the host's account.
#[cfg(not(feature = "induced-failure"))]
fn vault_work(_: &attach::ServingHost) -> CounterSnapshot {
    unreachable!("a case that reads the host's account refuses to run without `induced-failure`")
}

/// A build with `induced-failure` reads the host's account.
#[cfg(feature = "induced-failure")]
fn the_hosts_account_is_readable() {}

/// Refuse to run a case that reads the host's account in a build that cannot
/// read it, before the case generates anything, rather than pass it having
/// read nothing.
#[cfg(not(feature = "induced-failure"))]
fn the_hosts_account_is_readable() {
    panic!(
        "this case reads the host's account of what its jobs derived and read off the vault, \
         which a build reads only behind `induced-failure`: run the lane with \
         `LANE_FEATURES=induced-failure`"
    )
}

/// One warm read-only pass over `store`, and what it derived.
///
/// Every reader the store offers is exercised against content that is really
/// there — the path and the stem come off a row the attach wrote — so the
/// reading is of readers that found something rather than of lookups that
/// missed. A reader that returned nothing would count nothing whatever the read
/// path did.
fn a_warm_pass(store: &mut Store, subject: &StoredDocument) -> CounterSnapshot {
    let stem = subject.path.stem().to_string();
    let mut warm = store.begin_request();
    let probe = warm
        .class_probe(&stem)
        .expect("a class stem off a derived path");
    let class = warm
        .target_class(&stem, &norn_store::AmbiguityIgnore::none())
        .expect("a suffix target off a derived path");
    assert!(
        warm.stored_document(&subject.path)
            .expect("reading a document")
            .is_some(),
        "the attachment derived {} and a warm read did not find it",
        subject.path.as_str()
    );
    let _ = warm.stored_facts(&subject.path).expect("reading facts");
    let _ = warm
        .stored_tombstone(&subject.path)
        .expect("reading a tombstone");
    let _ = warm
        .stored_findings(&subject.path)
        .expect("reading findings");
    let _ = warm.findings_in_class(&probe).expect("reading a class");
    let _ = warm.suffix_candidates(&class).expect("reading candidates");
    let _ = warm
        .emitted_plan(ExplainedStatement::SuffixCandidates(&class))
        .expect("a query plan");
    assert!(
        warm.vault_schema_pin().expect("reading the pin").is_some(),
        "an attachment pins the vault schema, and this store carries no pin"
    );
    let _ = warm.pillars().expect("a pillar report");

    warm.finish().readings().collect()
}

/// Record a counter reading where a person will find it.
///
/// **A gate that passes says only that nothing moved.** Which counters were
/// asked and what each of them read is the evidence behind that, and a zero
/// nobody can see is indistinguishable from an instrument that was never
/// wired — so every counter in the vocabulary is written out by name, at the
/// value this request finished on.
fn record_the_counters(heading: &str, snapshot: &CounterSnapshot) {
    let readings: Vec<(&str, String)> = snapshot
        .names()
        .map(|name| (name, snapshot.get(name).to_string()))
        .collect();
    norn_testkit::readings::record(heading, &readings);
}

/// **The size-independence bar.** The vault around a bounded write is not part
/// of what the write costs.
///
/// Both profiles are attached the same way, and the same single-document
/// changeset is applied to each derived store. `ambiguous` holds 300 documents
/// and `realistic` 2000, so a write whose cost were the store's contents would
/// count differently across the pair.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_bounded_write_costs_the_same_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_probe_write("counter-gate-pair-ambiguous", &small);
    let large_counters = one_probe_write("counter-gate-pair-realistic", &large);

    SizeIndependencePair::new(
        "upserting one document",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// The vault schema the rule-judgment bars attach under: a list-shaped field,
/// a rule its probe's frontmatter selects, a rule its path selects whose
/// allowed paths share none with the first's, and a selectorless rule. Its
/// keys are ones no generated profile writes, so a generated document
/// breaches nothing but the selectorless rule's forbidden `scratch`, which
/// none holds.
const RULE_SCHEMA: &str = "version: 1
fields:
  probe_status: { type: text, shape: list }
rules:
  probed:
    severity: error
    match: { frontmatter: { probe_kind: probe } }
    required: { probe_owner: }
    one_of: { probe_status: { values: [todo, done] } }
    max_length: { probe_title: 8 }
    allowed_paths: { paths: ['probes/**'] }
  gated:
    match: { path: 'counter-gate/**' }
    allowed_paths: { paths: ['gated/**'] }
  every:
    forbidden: { scratch: }
";

/// The document the rule-judgment pair writes at both scales: selected by
/// all three rules of [`RULE_SCHEMA`], it breaches each of their
/// constraints — a required field missing, a forbidden one present, two list
/// elements outside the closed set, a value past its limit — and stands
/// where its two placement rules allow no path in common.
const RULE_PROBE: &str = "---
probe_kind: probe
probe_status: [todo, bogus, stalled]
probe_title: a title past eight
scratch: x
---
# A rule probe
";

/// **Rule judgment reads no other document.** The same document written
/// under a live attachment of `ambiguous` (300 documents) and of `realistic`
/// (2000), each attached under [`RULE_SCHEMA`], costs the same at both: the
/// documents its job derives, the files it opens, the changeset it lands and
/// every logical count of the judgment — rules evaluated and selected,
/// selector terms, constraint entries combined, declaration bytes read,
/// constraints judged, glob characters matched, the placement walk and its
/// weight, and the findings minted.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn rule_judgment_of_one_document_costs_the_same_at_both_scales() {
    the_hosts_account_is_readable();
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_judged_write("counter-gate-rules-ambiguous", &small);
    let large_counters = one_judged_write("counter-gate-rules-realistic", &large);
    for counters in [&small_counters, &large_counters] {
        for (count, expected) in [
            ("documents_derived", 1),
            ("rule_rules_selected", 3),
            ("rule_findings", 6),
            ("rule_placement_walks", 1),
        ] {
            assert_eq!(
                counters.get(count),
                expected,
                "the probe's judgment counted `{count}` as {}: {counters:?}",
                counters.get(count)
            );
        }
    }

    SizeIndependencePair::new(
        "judging one document against the schema rules",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// Attach `profile` under [`RULE_SCHEMA`], then count what the host spends
/// deriving [`RULE_PROBE`] written under the live attachment.
fn one_judged_write(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    std::fs::write(vault.path().join(".norn/schema.yaml"), RULE_SCHEMA)
        .expect("write the rule schema");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    assert_the_attachment_derived_the_profile(&mut vault.store(), profile);

    let written = vault.path().join("counter-gate/rule-probe.md");
    std::fs::create_dir_all(written.parent().expect("the probe's folder"))
        .expect("creating the probe's folder");
    let spent = the_host_judges(
        &host,
        || std::fs::write(&written, RULE_PROBE).expect("writing the rule probe"),
        "derive and judge the rule probe",
    );
    record_the_counters(
        &format!("one document judged over `{}`", profile.name),
        &spent,
    );
    spent
}

/// What the host's account moved, its rule work included, from just before
/// `act` until the job deriving what `act` wrote has folded its rule work in.
fn the_host_judges(host: &attach::ServingHost, act: impl FnOnce(), what: &str) -> CounterSnapshot {
    let before = judged_work(host);
    act();
    wait_until(
        &format!("the host to {what}"),
        attach::state_budget(DERIVATION_LIMIT),
        || {
            let spent = before
                .delta(&judged_work(host))
                .expect("two readings of one account");
            if spent.get("documents_derived") > 0 && spent.get("rule_rules_evaluated") > 0 {
                Observed::Met(spent)
            } else {
                Observed::pending(format!("the host's account reads {spent:?}"))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"))
}

/// [`vault_work`], beside every logical count of the rule work the host's
/// jobs judged, each named `rule_` and the judge's own name.
#[cfg(feature = "induced-failure")]
fn judged_work(host: &attach::ServingHost) -> CounterSnapshot {
    let mut snapshot = vault_work(host);
    for (count, value) in host.evidence().rule_work.counts() {
        snapshot.set(format!("rule_{count}"), value);
    }
    snapshot
}

/// A build without `induced-failure` carries no reader of the host's account.
#[cfg(not(feature = "induced-failure"))]
fn judged_work(_: &attach::ServingHost) -> CounterSnapshot {
    unreachable!("a case that reads the host's account refuses to run without `induced-failure`")
}

/// How many documents the carried-move bar moves in one folder move.
const CARRIED_MOVED: u64 = 3;

/// **A carried move's re-judgment reads no other document, and follows the
/// documents it moves.** Under [`RULE_SCHEMA`], whose `gated` rule reads
/// where a document stands, a folder move carrying [`CARRIED_MOVED`] planted
/// documents byte for byte is judged again at each destination from the
/// store's projection: two judgments per moved document — where it stands
/// and where it lands — beside the one the commit's derivation makes of each
/// landed document, each evaluating the schema's three rules. The apply
/// costs the same rule work, documents derived and every other logical rule
/// count at `ambiguous` (300 documents) as at `realistic` (2000).
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_carried_moves_rejudgment_follows_the_documents_it_moves_at_both_scales() {
    the_hosts_account_is_readable();
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_carried_move("counter-gate-carried-ambiguous", &small);
    let large_counters = one_carried_move("counter-gate-carried-realistic", &large);
    for counters in [&small_counters, &large_counters] {
        for (count, expected) in [
            ("documents_derived", CARRIED_MOVED),
            ("rule_rules_evaluated", 3 * 3 * CARRIED_MOVED),
        ] {
            assert_eq!(
                counters.get(count),
                expected,
                "the carried move counted `{count}` as {}: {counters:?}",
                counters.get(count)
            );
        }
    }

    SizeIndependencePair::new(
        "judging a carried folder move again where its documents land",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// Attach `profile` under [`RULE_SCHEMA`] with [`CARRIED_MOVED`] documents
/// planted under `counter-gate/carried/`, then count what the host spends
/// applying the folder's move to `counter-gate/landed/`: each document is
/// misplaced by `gated` where it stands and where it lands alike, so the
/// move introduces nothing and applies.
fn one_carried_move(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    std::fs::write(vault.path().join(".norn/schema.yaml"), RULE_SCHEMA)
        .expect("write the rule schema");
    let folder = vault.path().join("counter-gate/carried");
    std::fs::create_dir_all(&folder).expect("creating the carried folder");
    for at in 0..CARRIED_MOVED {
        std::fs::write(
            folder.join(format!("moved-{at}.md")),
            format!("# Moved {at}\n"),
        )
        .expect("planting a carried document");
    }
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let before = judged_work(&host);
    host.move_path(norn_wire::MoveParams::new(
        VaultAddress::name(vault.name().clone()),
        norn_wire::ApplyMode::Apply,
        norn_wire::MoveSubject::folder(
            norn_wire::FolderPath::new("counter-gate/carried").expect("a folder path"),
            norn_wire::FolderPath::new("counter-gate/landed").expect("a folder path"),
        ),
    ))
    .expect("the move is admitted")
    .wait()
    .expect("the carried move applies");
    let spent = wait_until(
        "the host to fold the carried move's rule work in",
        attach::state_budget(DERIVATION_LIMIT),
        || {
            let spent = before
                .delta(&judged_work(&host))
                .expect("two readings of one account");
            if spent.get("documents_derived") >= CARRIED_MOVED {
                Observed::Met(spent)
            } else {
                Observed::pending(format!("the host's account reads {spent:?}"))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    record_the_counters(
        &format!("a carried folder move judged again over `{}`", profile.name),
        &spent,
    );
    spent
}

/// Attach `profile`, then count what upserting one document into its derived
/// store costs.
fn one_probe_write(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let (_sandbox, vault) = attached(label, profile.name);

    let mut store = vault.store();
    assert_the_attachment_derived_the_profile(&mut store, profile);
    assert_the_probes_stem_is_the_probes_alone(&mut store);
    let mut request = store.begin_request();
    // The probe holds no link and its stem is its own, so the link health the
    // write re-decides reads no ambiguity-ignore glob: the pinned schema's
    // fingerprint is the whole of the declaration it is judged under.
    let declared = request
        .vault_schema_pin()
        .expect("reading the pinned schema")
        .map_or_else(norn_store::ContentModel::none, |pin| {
            norn_store::ContentModel::under(pin.fingerprint)
        });
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(DocumentFacts::new(
                DocumentPath::new(PROBE_PATH).expect("a document path"),
                "counter-gate-probe",
                "a body\n",
                7,
            ))],
            &[],
            &declared,
        )
        .expect("applying a document upsert");
    let reading = request.finish();
    assert!(
        !reading.is_all_zero(),
        "a write that counted nothing is an instrument that never reached the store"
    );
    let snapshot: CounterSnapshot = reading.readings().collect();
    // **The other half of a zero.** The warm bars above read every counter at
    // zero over the same store type and the same instrument; what says that is
    // a read path deriving nothing rather than a counter set nothing ever
    // moves is a derivation, recorded beside them.
    record_the_counters(
        &format!("one document upserted over `{}`", profile.name),
        &snapshot,
    );
    snapshot
}

/// The stem the write-work bar's hub write targets. No generated document
/// shares it, asserted below rather than assumed: a fixture whose word list
/// ever drew it would put the hub in a populated class at one scale and not
/// the other, invalidating the comparison.
const HUB_STEM: &str = "hub-gate-hub";

/// The document the write-work bar's hub write derives.
fn hub_path() -> String {
    format!("hub-gate/{HUB_STEM}.md")
}

/// How many documents already hold a bare-stem link to the hub, fixed at both
/// per-PR scales: the claim under test is that a hub's write costs its own
/// in-links, never the vault around it.
const HUB_IN_LINKS: usize = 20;

/// Plant [`HUB_IN_LINKS`] documents linking the hub by its bare stem into
/// `vault`'s tree, before anything attaches it — so the attach heal derives
/// them as broken links, the way any other document a vault already held
/// would be.
fn plant_hub_in_links(vault: &attach::Vault) {
    for at in 0..HUB_IN_LINKS {
        let path = vault.path().join(format!("hub-gate/in-links/{at:04}.md"));
        std::fs::create_dir_all(path.parent().expect("a planted document's folder"))
            .expect("creating a planted document's folder");
        std::fs::write(&path, format!("See [[{HUB_STEM}]].\n"))
            .expect("writing a planted hub in-link");
    }
}

/// The folder the ignored-subtree bars plant the hub's ignored namesakes
/// under. Its name sorts ahead of `hub-gate` as a suffix key's second
/// segment, so every member stands ahead of the hub in the resolution
/// ladder's order: where a head read stepped past the members its class
/// keeps out, it would step past all of them before it reached the hub.
const IGNORED_HUB_FOLDER: &str = "hub-gate-archive/";

/// The ambiguity-ignore glob the ignored-subtree bars declare.
const IGNORED_HUB_PLACE: &str = "hub-gate-archive/**";

/// How many namesakes of the hub the ignored-subtree bars plant beside
/// `profile`: a quarter of its documents, so the subtree grows with the vault
/// — 75 at `ambiguous`, 500 at `realistic` — and a cost that followed it would
/// count differently across the pair.
fn ignored_hub_members(profile: &norn_fixtures::Profile) -> usize {
    profile.docs / 4
}

/// Declare [`IGNORED_HUB_PLACE`] in `vault`'s schema and plant `count`
/// documents at the hub's stem under it, before anything attaches the vault.
/// The glob keeps every one of them out of the class the bare stem opens, so
/// the in-links name the hub alone once it is written, and nothing while it
/// is not.
fn plant_ignored_hub_members(vault: &attach::Vault, count: usize) {
    std::fs::write(
        vault.path().join(".norn/schema.yaml"),
        format!("version: 1\npaths:\n  ambiguity_ignore: [\"{IGNORED_HUB_PLACE}\"]\n"),
    )
    .expect("declaring the ignored subtree");
    for at in 0..count {
        let path = vault
            .path()
            .join(format!("{IGNORED_HUB_FOLDER}{at:04}/{HUB_STEM}.md"));
        std::fs::create_dir_all(path.parent().expect("a planted document's folder"))
            .expect("creating a planted document's folder");
        std::fs::write(&path, "an archived hub\n").expect("writing an ignored namesake");
    }
}

/// The declaration the store pins over a hub vault, as a write or a judgment
/// is judged under it: the pinned fingerprint, and [`IGNORED_HUB_PLACE`]
/// where the vault declares it.
fn hub_declaration(store: &mut Store, ignoring: bool) -> ContentModel {
    let declared = the_pinned_declaration(store);
    if ignoring {
        declared.declare_ambiguity_ignore(
            norn_wire::Pattern::parse(IGNORED_HUB_PLACE).expect("the ignored subtree's glob"),
        )
    } else {
        declared
    }
}

/// **The hub's stem is the planted neighborhood's alone.** No document the
/// attachment derived beside the planted in-links shares it, but for the
/// ignored members [`plant_ignored_hub_members`] plants under
/// [`IGNORED_HUB_PLACE`].
fn assert_the_hub_stem_is_the_neighborhoods_alone(store: &mut Store) {
    let hub = DocumentPath::new(&hub_path()).expect("a document path");
    let mut sharing = Vec::new();
    attach::for_each_derived_path(store, |path| {
        if path.stem() == hub.stem() && !path.as_str().starts_with(IGNORED_HUB_FOLDER) {
            sharing.push(path.as_str().to_string());
        }
    });
    assert!(
        sharing.is_empty(),
        "the write-work bar's hub targets stem `{}`, and the attachment already derived \
         documents at it: {sharing:?}",
        hub.stem()
    );
}

/// **The write-work bar over a hub's in-links.** Writing the
/// document a fixed number of other documents already link by its bare stem
/// re-decides exactly their links, at both per-PR scales alike: a hub's write
/// costs its own in-links, never the vault around it.
///
/// [`HUB_IN_LINKS`] documents linking `[[hub-gate-hub]]` are planted beside
/// each profile's generated tree and derived by the same attach heal that
/// derives the rest of it — each holding a broken link until the hub itself
/// is written. That write is then counted directly through the store, the
/// same seam [`one_probe_write`] counts through: it re-decides exactly the
/// planted in-links, resolves the one key their class names once, reads the
/// hub as the one candidate that key names once, discards every one of the
/// broken findings the in-links held, and files none in their place, at
/// `ambiguous` (300 documents) exactly as at `realistic` (2000).
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_hub_writes_link_health_work_follows_its_in_links_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_hub_write("counter-gate-hub-ambiguous", &small, 0);
    let large_counters = one_hub_write("counter-gate-hub-realistic", &large, 0);

    assert_the_hub_write_redecided_its_in_links(&small, &small_counters, &large, &large_counters);
    SizeIndependencePair::new(
        "writing a hub with a fixed number of in-links",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// **The hub's write re-decided exactly its in-links** at both scales: each
/// planted in-link once, under the one key their class names, read once,
/// with the hub its one candidate, every broken finding they held discarded
/// and none filed in their place.
fn assert_the_hub_write_redecided_its_in_links(
    small: &norn_fixtures::Profile,
    small_counters: &CounterSnapshot,
    large: &norn_fixtures::Profile,
    large_counters: &CounterSnapshot,
) {
    for (profile, counters) in [(small, small_counters), (large, large_counters)] {
        for (name, expected) in [
            ("links_redecided", HUB_IN_LINKS as u64),
            ("link_health_keys_resolved", 1),
            ("link_health_candidates_read", 1),
            ("findings_discarded", HUB_IN_LINKS as u64),
            ("findings_written", 0),
        ] {
            assert_eq!(
                counters.get(name),
                expected,
                "writing the hub over `{}` did not read `{name}` as its {HUB_IN_LINKS} planted \
                 in-links name",
                profile.name
            );
        }
        assert!(
            counters.get("read_steps") > 0,
            "writing the hub over `{}` took no read step, so the bar reads no head",
            profile.name
        );
    }
}

/// Attach `profile` with [`HUB_IN_LINKS`] planted beside it, and `ignored`
/// namesakes of the hub under [`IGNORED_HUB_PLACE`] where `ignored` is not
/// zero, write the hub they all name directly through the store, and hand
/// back what the write derived and the read steps it took.
fn one_hub_write(label: &str, profile: &norn_fixtures::Profile, ignored: usize) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    plant_hub_in_links(&vault);
    if ignored > 0 {
        plant_ignored_hub_members(&vault, ignored);
    }
    {
        let host = vault.host();
        attach::attach_and_wait(&host, vault.name());
    }

    let mut store = vault.store();
    let derived = attach::derived_documents(&mut store);
    assert_eq!(
        derived,
        profile.docs + HUB_IN_LINKS + ignored,
        "`{}` emits {} documents and {HUB_IN_LINKS} in-links and {ignored} ignored namesakes \
         were planted beside them, and the attachment derived {derived}",
        profile.name,
        profile.docs
    );
    assert_the_hub_stem_is_the_neighborhoods_alone(&mut store);

    let declared = hub_declaration(&mut store, ignored > 0);
    let mut request = store.begin_request();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(DocumentFacts::new(
                DocumentPath::new(&hub_path()).expect("a document path"),
                HUB_STEM,
                "the hub\n",
                8,
            ))],
            &[],
            &declared,
        )
        .expect("writing the hub");
    let read_steps = request.read_steps();
    let reading = request.finish();
    assert!(
        !reading.is_all_zero(),
        "writing the hub counted nothing, so the bar over it holds no reading"
    );
    let snapshot: CounterSnapshot = reading
        .readings()
        .chain([("read_steps", read_steps)])
        .collect();
    record_the_counters(
        &format!(
            "writing a hub with {HUB_IN_LINKS} in-links and {ignored} ignored namesakes over `{}`",
            profile.name
        ),
        &snapshot,
    );
    snapshot
}

/// The rule the target type bar declares: a planted holder's `part_of` reaches
/// a machine.
const HELD_TO_A_TYPE: &str = "version: 1\nrules:\n  part:\n    match: { path: \"hub-gate/in-links/**\" }\n    target_type: { part_of: machine }\n";

/// **The target type bar over a hub's in-links.** Changing the `type` of the
/// document [`HUB_IN_LINKS`] others link in a constrained field judges exactly
/// those links, and files a finding on each, at both per-PR scales alike; a
/// body edit of the same document, and the write of a document no link
/// reaches, judge none. As many links to it that no rule constrains stand in
/// the holders' bodies and are never read.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_hubs_type_change_follows_its_constrained_in_links_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");
    let at_small = hub_retypes("counter-gate-type-ambiguous", &small);
    let at_large = hub_retypes("counter-gate-type-realistic", &large);
    let links = HUB_IN_LINKS as u64;
    for ((what, small_counters), (_, large_counters)) in at_small.into_iter().zip(at_large) {
        let reached = if what == "a type change" { links } else { 0 };
        for (profile, counters) in [(&small, &small_counters), (&large, &large_counters)] {
            for (name, expected) in [
                ("links_redecided", reached),
                ("target_types_judged", reached),
                ("findings_written", reached),
                ("link_health_keys_resolved", reached.min(1)),
            ] {
                assert_eq!(
                    counters.get(name),
                    expected,
                    "{what} over `{}` read `{name}`: {counters:?}",
                    profile.name
                );
            }
        }
        SizeIndependencePair::new(
            what,
            ScaleObservation::new(&small, small_counters),
            ScaleObservation::new(&large, large_counters),
        )
        .assert_size_independent();
    }
}

/// Attach `profile` with [`HUB_IN_LINKS`] holders of a constrained link to the
/// hub planted beside it, and hand back what each write of the bar counts.
fn hub_retypes(
    label: &str,
    profile: &norn_fixtures::Profile,
) -> Vec<(&'static str, CounterSnapshot)> {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    let plant = |at: String, bytes: String| {
        let path = vault.path().join(at);
        std::fs::create_dir_all(path.parent().expect("a planted document's folder"))
            .expect("creating a planted document's folder");
        std::fs::write(&path, bytes).expect("writing a planted document");
    };
    plant(".norn/schema.yaml".into(), HELD_TO_A_TYPE.into());
    plant(hub_path(), "---\ntype: machine\n---\nthe hub\n".into());
    for at in 0..HUB_IN_LINKS {
        plant(
            format!("hub-gate/in-links/{at:04}.md"),
            format!("---\npart_of: \"[[{HUB_STEM}]]\"\n---\nSee [[{HUB_STEM}]].\n"),
        );
    }
    {
        let host = vault.host();
        attach::attach_and_wait(&host, vault.name());
    }
    let mut store = vault.store();
    let declared = the_pinned_declaration(&mut store);
    let mut write = |what: &'static str, at: String, kind: &str, body: &str| {
        let facts = DocumentFacts::new(
            DocumentPath::new(&at).expect("a document path"),
            format!("{what} {kind}"),
            body,
            body.len() as u64,
        )
        .with_frontmatter(
            Some(FrontmatterValue::Map(vec![(
                "type".to_string(),
                FrontmatterValue::String(kind.to_string()),
            )])),
            &declared,
        );
        let mut request = store.begin_request();
        request
            .apply_increment(
                IncrementProvenance::Derived,
                [Change::Upsert(facts)],
                &[],
                &declared,
            )
            .expect("a write of the bar");
        let read_steps = request.read_steps();
        let snapshot: CounterSnapshot = request
            .finish()
            .readings()
            .chain([("read_steps", read_steps)])
            .collect();
        record_the_counters(&format!("{what} over `{}`", profile.name), &snapshot);
        (what, snapshot)
    };
    vec![
        write("a body edit", hub_path(), "machine", "the hub, edited\n"),
        write("a type change", hub_path(), "chapter", "the hub, edited\n"),
        write(
            "an unrelated write",
            "hub-gate/alone.md".into(),
            "chapter",
            "alone\n",
        ),
    ]
}

/// **The resolution change set's bar over a hub's in-links (NORN-297).**
/// Deleting the document [`HUB_IN_LINKS`] others link by its bare stem,
/// leaving their links broken, records exactly those links, and judging them costs the same at both
/// per-PR scales: a plan's change set costs the links it reaches and the
/// candidates they resolve against, never the vault around them. Its twin
/// below holds the same bar beside an ignored subtree that grows with the
/// vault.
///
/// The hub and its planted in-links are derived by the attach heal beside
/// each profile's generated tree. A preview of the delete through the host,
/// saying the links may be left broken, records one entry per in-link. The
/// judgment the preview's planning and an apply's check each run — the
/// store's resolution door, on a snapshot of the attached store, with the
/// hub overlaid as removed — is then counted directly: it judges the twenty
/// in-links, resolves the one key they share once, reads the hub as the one
/// row that key's head holds, runs the same three statements by name, and
/// steps no table or index end to end, at `ambiguous` (300 documents)
/// exactly as at `realistic` (2000).
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_hub_deletes_resolution_change_set_follows_its_in_links_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_hub_delete("counter-gate-hub-delete-ambiguous", &small, 0);
    let large_counters = one_hub_delete("counter-gate-hub-delete-realistic", &large, 0);

    assert_the_hub_delete_judged_its_in_links(&small, &small_counters, &large, &large_counters);
    SizeIndependencePair::new(
        "judging the links a hub's delete reaches",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// **The hub's delete judged exactly its in-links** at both scales: an entry
/// for each, one key resolved once, the hub its one head row, and no table or
/// index stepped end to end.
fn assert_the_hub_delete_judged_its_in_links(
    small: &norn_fixtures::Profile,
    small_counters: &CounterSnapshot,
    large: &norn_fixtures::Profile,
    large_counters: &CounterSnapshot,
) {
    for (profile, counters) in [(small, small_counters), (large, large_counters)] {
        for (name, expected) in [
            ("entries_recorded", HUB_IN_LINKS as u64),
            ("links_evaluated", HUB_IN_LINKS as u64),
            ("keys_resolved", 1),
            ("head_rows", 1),
            ("full_scan_steps", 0),
        ] {
            assert_eq!(
                counters.get(name),
                expected,
                "deleting the hub over `{}` did not read `{name}` as its {HUB_IN_LINKS} planted \
                 in-links name",
                profile.name
            );
        }
    }
}

/// Attach `profile` with the hub and [`HUB_IN_LINKS`] in-links planted beside
/// it, and `ignored` namesakes of the hub under [`IGNORED_HUB_PLACE`] where
/// `ignored` is not zero, preview the hub's delete through the host, and
/// count the store's judgment of the links it reaches.
fn one_hub_delete(
    label: &str,
    profile: &norn_fixtures::Profile,
    ignored: usize,
) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    plant_hub_in_links(&vault);
    if ignored > 0 {
        plant_ignored_hub_members(&vault, ignored);
    }
    std::fs::write(vault.path().join(hub_path()), "the hub\n").expect("writing the hub");
    let hub = norn_wire::DocumentPath::new(hub_path()).expect("a document path");
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let previewed = host
            .apply(norn_wire::ApplyParams::new(
                norn_wire::ApplyMode::Preview,
                norn_wire::PlanDocument::operations(norn_wire::AuthoredPlan::new(
                    VaultAddress::name(vault.name().clone()),
                    vec![norn_wire::Operation::new(
                        norn_wire::OperationKind::delete_document_breaking_links(hub.clone()),
                    )],
                )),
            ))
            .expect("a preview is answered")
            .wait()
            .expect("the hub's delete previews");
        let norn_wire::ApplyReport::Previewed { plan, .. } = previewed.report else {
            panic!("a preview answered {:?}", previewed.report);
        };
        let entries = plan
            .conditions
            .iter()
            .filter(|condition| {
                matches!(condition, norn_wire::PlanCondition::LinkResolution { .. })
            })
            .count();
        assert_eq!(
            entries, HUB_IN_LINKS,
            "the hub's delete over `{}` recorded {entries} entries",
            profile.name
        );
    }

    let mut store = vault.store();
    assert_eq!(
        attach::derived_documents(&mut store),
        profile.docs + HUB_IN_LINKS + 1 + ignored,
        "`{}` derived other than its documents, the hub, its in-links and {ignored} ignored \
         namesakes",
        profile.name
    );
    let declared = hub_declaration(&mut store, ignored > 0);
    let snapshot = std::sync::Arc::new(store.open_reader().reader.expect("a reader"))
        .try_take()
        .expect("a handle nothing is reading holds its connection")
        .establish()
        .expect("a snapshot");
    let overlay = norn_store::PathOverlay::new().with(
        DocumentPath::new(&hub_path()).expect("a document path"),
        true,
        false,
    );
    let before = snapshot.counters();
    let mut entries = 0u64;
    let work = snapshot
        .resolution_changes(&overlay, &[], &declared, |change| {
            if change.before != change.after {
                entries += 1;
            }
        })
        .expect("judging the hub's in-links");
    let after = snapshot.counters();
    assert_eq!(
        work.ran,
        [
            norn_store::ResolutionStatement::Occupied,
            norn_store::ResolutionStatement::KeyLinks,
            norn_store::ResolutionStatement::Heads,
        ],
        "deleting the hub over `{}` ran other than one occupancy read, one page of the hub \
         key's links and one head read",
        profile.name
    );
    let counters: CounterSnapshot = [
        ("entries_recorded", entries),
        ("links_evaluated", work.links_evaluated),
        ("keys_resolved", work.keys_resolved),
        ("head_rows", work.head_rows),
        (
            "statements_executed",
            after.statements_executed() - before.statements_executed(),
        ),
        ("vm_steps", after.vm_steps() - before.vm_steps()),
        (
            "full_scan_steps",
            after.full_scan_steps() - before.full_scan_steps(),
        ),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect();
    record_the_counters(
        &format!(
            "judging the links a hub's delete reaches, {HUB_IN_LINKS} in-links and {ignored} \
             ignored namesakes over `{}`",
            profile.name
        ),
        &counters,
    );
    counters
}

/// The stem the move-cascade bar moves the hub to, in a folder of its own,
/// so every planted in-link stops naming it and needs a rewrite. No generated
/// document shares it, asserted rather than assumed.
const MOVED_HUB_STEM: &str = "hub-gate-moved-hub";

/// Where the move-cascade bar moves the hub.
fn moved_hub_path() -> String {
    format!("hub-gate-moved/{MOVED_HUB_STEM}.md")
}

/// **The move cascade's bar over a hub's in-links (NORN-297).** Moving the
/// document [`HUB_IN_LINKS`] others link by its bare stem to a new stem in a
/// new folder plans one rewrite per in-link, and generating that cascade
/// costs the same at both per-PR scales: a move's cascade costs the links it
/// reaches, the spellings it probes and the documents it rewrites, never the
/// vault around them. Each profile declares an ignored subtree and holds
/// ignored namesakes of the hub there. The cascade's backlink pass and target
/// naming seek the admitted members without reading those namesakes.
///
/// A preview of the move through the host plans a cascade of one rewrite
/// per in-link and records one written entry per rewritten link, and the
/// calling thread, where a preview plans and judges its plan, reads the same
/// documents through `norn-fs` at both scales: two counted opens per planned
/// file, the hub and its twenty holders each opened once while planning and
/// once while the applier judges the plan. The kernel's staging look, which
/// the preview runs as an apply's staging would, reads each target that
/// already stands once more, counted apart as a target read: the twenty
/// holders it replaces and the hub's old name it removes, and not the new
/// name, which holds no file to read.
/// What the preview's judgments on the store's resolution door cost is
/// read off the host's read account, as the preview really ran them — the
/// cascade's backlink pass and spelling probe, the planning's change set and
/// the applier's computation of it again: the same judgments, links
/// evaluated, keys resolved, head rows, statements and steps, and no table or
/// index stepped end to end, at `ambiguous` (300 documents) exactly as at
/// `realistic` (2000).
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_hub_moves_cascade_follows_its_in_links_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_hub_move("counter-gate-hub-move-ambiguous", &small);
    let large_counters = one_hub_move("counter-gate-hub-move-realistic", &large);

    for (profile, counters) in [(&small, &small_counters), (&large, &large_counters)] {
        for (name, expected) in [
            ("rewrites_planned", HUB_IN_LINKS as u64),
            ("entries_written", HUB_IN_LINKS as u64),
            ("document_opens", 2 * (HUB_IN_LINKS as u64 + 1)),
            ("target_reads", HUB_IN_LINKS as u64 + 1),
            ("judgments", 4),
            ("full_scan_steps", 0),
        ] {
            assert_eq!(
                counters.get(name),
                expected,
                "moving the hub over `{}` did not read `{name}` as its {HUB_IN_LINKS} planted \
                 in-links name: {counters:?}",
                profile.name
            );
        }
    }

    SizeIndependencePair::new(
        "generating the cascade a hub's move plans",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// Attach `profile` with the hub and [`HUB_IN_LINKS`] in-links planted beside
/// it, preview the hub's move through the host in a read window on this
/// thread, and read what the preview's link judgments cost off the host's
/// read account.
fn one_hub_move(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    plant_ignored_hub_members(&vault, ignored_hub_members(profile));
    plant_hub_in_links(&vault);
    std::fs::write(vault.path().join(hub_path()), "the hub\n").expect("writing the hub");
    let hub = norn_wire::DocumentPath::new(hub_path()).expect("a document path");
    let moved = norn_wire::DocumentPath::new(moved_hub_path()).expect("a document path");
    let (rewrites, entries, read, judged) = {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let account = host.read_evidence();
        let window = ReadWindow::open();
        let previewed = host
            .move_path(norn_wire::MoveParams::new(
                VaultAddress::name(vault.name().clone()),
                norn_wire::ApplyMode::Preview,
                norn_wire::MoveSubject::document(hub.clone(), moved.clone()),
            ))
            .expect("a preview is answered")
            .wait()
            .expect("the hub's move previews");
        let read = window.finish();
        let judged = host.read_evidence().since(account).preview_link_judgments;
        let norn_wire::ApplyReport::Previewed { plan, .. } = previewed.report else {
            panic!("a preview answered {:?}", previewed.report);
        };
        let rewrites = plan.operations[0].cascade.len() as u64;
        let entries = plan
            .conditions
            .iter()
            .filter(|condition| {
                matches!(
                    condition,
                    norn_wire::PlanCondition::LinkResolution { link, after, .. }
                        if link.address == MOVED_HUB_STEM
                            && *after == norn_wire::Resolves::one(moved.clone())
                )
            })
            .count() as u64;
        (rewrites, entries, read, judged)
    };

    let mut store = vault.store();
    let mut sharing = Vec::new();
    attach::for_each_derived_path(&mut store, |path| {
        if path.stem() == MOVED_HUB_STEM {
            sharing.push(path.as_str().to_string());
        }
    });
    assert!(
        sharing.is_empty(),
        "the move-cascade bar moves the hub to stem `{MOVED_HUB_STEM}`, and the attachment \
         already derived documents at it: {sharing:?}"
    );
    let counters: CounterSnapshot = [
        ("rewrites_planned", rewrites),
        ("entries_written", entries),
        ("document_opens", read.document_opens),
        ("target_reads", read.target_reads),
        ("stats", read.stats),
        ("walk_dirents", read.walk_dirents),
        ("judgments", judged.judgments),
        ("links_evaluated", judged.links_evaluated),
        ("keys_resolved", judged.keys_resolved),
        ("head_rows", judged.head_rows),
        ("statements_executed", judged.statements_executed),
        ("vm_steps", judged.vm_steps),
        ("full_scan_steps", judged.full_scan_steps),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect();
    record_the_counters(
        &format!(
            "generating the cascade a hub's move plans, {HUB_IN_LINKS} in-links over `{}`",
            profile.name
        ),
        &counters,
    );
    counters
}

/// `judged`'s counts added to `counters`, each named for the preview
/// `prefix` names, or by its own name alone where `prefix` is empty.
fn judged_as(counters: &mut Vec<(String, u64)>, prefix: &str, judged: norn_host::LinkJudgmentCost) {
    for (name, value) in [
        ("judgments", judged.judgments),
        ("links_evaluated", judged.links_evaluated),
        ("keys_resolved", judged.keys_resolved),
        ("head_rows", judged.head_rows),
        ("statements_executed", judged.statements_executed),
        ("vm_steps", judged.vm_steps),
        ("full_scan_steps", judged.full_scan_steps),
    ] {
        counters.push((
            if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}_{name}")
            },
            value,
        ));
    }
}

/// How many link-resolution entries `plan` records.
fn link_entries(plan: &norn_wire::ResolvedPlan) -> u64 {
    plan.conditions
        .iter()
        .filter(|condition| matches!(condition, norn_wire::PlanCondition::LinkResolution { .. }))
        .count() as u64
}

/// The stem of the document the wikilink-rewrite bar retargets the hub's
/// in-links to. No generated document shares it, asserted rather than
/// assumed.
const RETARGET_STEM: &str = "hub-gate-retarget";

/// **A wikilink rewrite's cascade over a hub's in-links (NORN-297).** The
/// Layer 3 mass-delete cost limit binds a vault-wide rewrite as it binds a
/// move and a delete: retargeting every wikilink naming the hub costs the
/// links naming it, never the vault around them. A preview of the rewrite
/// through [`norn_host::Host::rewrite_wikilink`] plans one rewrite per
/// in-link, records one written entry per rewritten link and advises
/// nothing, and what its judgments on the store's resolution door cost is
/// read off the host's read account as the preview really ran them — ten
/// judgments: naming `old` and `new`, the cascade's pass over the links
/// naming the hub and its spelling probe, then the planning's change set and
/// the applier's computation of it again, each naming both ends again: the
/// same judgments, links evaluated, keys resolved, head rows, statements and
/// steps, and no table or index stepped end to end, at `ambiguous` (300
/// documents) exactly as at `realistic` (2000). Each profile declares an
/// ignored subtree and holds ignored namesakes of the hub there. Naming both
/// ends and reading the cascade's backlinks seek the admitted members without
/// reading those namesakes.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_hubs_wikilink_rewrite_follows_its_in_links_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = hub_rewrite("counter-gate-hub-rewrite-ambiguous", &small);
    let large_counters = hub_rewrite("counter-gate-hub-rewrite-realistic", &large);

    for (profile, counters) in [(&small, &small_counters), (&large, &large_counters)] {
        for (name, expected) in [
            ("rewrites", HUB_IN_LINKS as u64),
            ("entries", HUB_IN_LINKS as u64),
            ("advised", 0),
            ("judgments", 10),
            ("full_scan_steps", 0),
        ] {
            assert_eq!(
                counters.get(name),
                expected,
                "the hub's wikilink rewrite over `{}` did not read `{name}` as its \
                 {HUB_IN_LINKS} planted in-links name: {counters:?}",
                profile.name
            );
        }
    }

    SizeIndependencePair::new(
        "retargeting the wikilinks naming a hub",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// Attach `profile` with the hub, [`HUB_IN_LINKS`] in-links and the
/// document they are retargeted to planted beside it, preview the rewrite
/// through the host, and read what the preview's link judgments cost off the
/// host's read account.
fn hub_rewrite(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    plant_ignored_hub_members(&vault, ignored_hub_members(profile));
    plant_hub_in_links(&vault);
    std::fs::write(vault.path().join(hub_path()), "the hub\n").expect("writing the hub");
    let retarget_path = format!("hub-gate/{RETARGET_STEM}.md");
    std::fs::write(vault.path().join(&retarget_path), "the retarget\n")
        .expect("writing the retarget");
    let target = |text: &str| norn_wire::ResolutionTarget::new(text).expect("a target");
    let mut counters: Vec<(String, u64)> = Vec::new();
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let account = host.read_evidence();
        let previewed = host
            .rewrite_wikilink(norn_wire::RewriteWikilinkParams::new(
                VaultAddress::name(vault.name().clone()),
                norn_wire::ApplyMode::Preview,
                target(HUB_STEM),
                target(RETARGET_STEM),
            ))
            .expect("a preview is answered")
            .wait()
            .expect("the hub's wikilink rewrite previews");
        let judged = host.read_evidence().since(account).preview_link_judgments;
        let norn_wire::ApplyReport::Previewed { plan, forecast, .. } = previewed.report else {
            panic!("a preview answered {:?}", previewed.report);
        };
        judged_as(&mut counters, "", judged);
        counters.push((
            "rewrites".to_string(),
            plan.operations
                .iter()
                .map(|operation| operation.cascade.len() as u64)
                .sum(),
        ));
        counters.push(("entries".to_string(), link_entries(&plan)));
        counters.push(("advised".to_string(), forecast.links.len() as u64));
    }

    // The hub and the retarget each stand alone among the admitted members
    // of their stem, so each name resolves to its planted document.
    let mut store = vault.store();
    for at in [hub_path(), retarget_path] {
        let stem = DocumentPath::new(&at)
            .expect("a document path")
            .stem()
            .to_string();
        let mut sharing = Vec::new();
        attach::for_each_derived_path(&mut store, |path| {
            if path.stem() == stem
                && path.as_str() != at
                && !path.as_str().starts_with(IGNORED_HUB_FOLDER)
            {
                sharing.push(path.as_str().to_string());
            }
        });
        assert!(
            sharing.is_empty(),
            "the rewrite bar's `{at}` has stem `{stem}`, and the attachment derived other \
             documents at it: {sharing:?}"
        );
    }
    let counters: CounterSnapshot = counters.into_iter().collect();
    record_the_counters(
        &format!(
            "retargeting the wikilinks naming a hub, {HUB_IN_LINKS} in-links over `{}`",
            profile.name
        ),
        &counters,
    );
    counters
}

/// The documents a `set --where` writes at both scales: as many at 300
/// documents as at 2000, so what its selector and its writes cost is the
/// matches' own.
const WHERE_MATCHES: usize = 10;

/// The frontmatter key the `set --where` pair's documents carry, and no
/// generated document does, asserted rather than assumed.
const WHERE_KEY: &str = "apply_gate_where";

/// The stem every `set --where` document opens with, so the classes its
/// changeset names are the planted documents' alone: a generated document
/// at one of them would put a match in a populated class at one scale and
/// not the other. Asserted rather than assumed.
const WHERE_STEM: &str = "apply-gate-where";

/// The folder the `set --where` documents stand in. It sorts, as their
/// stems do, among the generated vault's own names at both scales rather than
/// past all of them at one: a seek for a key past every key an index holds
/// ends at the index's end in fewer steps than one that lands on a row it
/// then passes over, so a name sorting last at one scale and not at the other
/// would read a step apart per key for no difference in work. Asserted rather
/// than assumed, at both scales
/// ([`the_planted_keys_sort_among_the_generated`]).
const WHERE_FOLDER: &str = "apply-gate";

/// **A `set --where` costs its matches, never the vault around them.** The
/// same [`WHERE_MATCHES`] documents carry [`WHERE_KEY`] beside each per-PR
/// profile, with one more in their folder carrying another value of it, and
/// a `set` whose `where` names the value they share is applied through the
/// host. Its selector is matched on the apply job's one snapshot, through
/// the find builder: what the snapshot ran — the selector's statements and
/// the steps they took, beside the applier's judgment of the plan's links on
/// the same snapshot — is the same at `ambiguous` (300 documents) as at
/// `realistic` (2000), and none of it stepped a table or an index end to end.
/// The apply writes through exactly the matches: the reads it took are a
/// replaced target's budgets per match
/// ([`baselines::APPLY_DOCUMENT_READS_PER_REPLACED_TARGET`],
/// [`baselines::APPLY_TARGET_READS_PER_REPLACED_TARGET`]) and a shadow read
/// each, of the matches' files alone — planning's reads of the documents the
/// selector matched among them — in one changeset upserting the matches
/// alone.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_where_apply_costs_the_same_at_both_scales() {
    the_hosts_account_is_readable();
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_set_where("counter-gate-set-where-ambiguous", &small);
    let large_counters = one_set_where("counter-gate-set-where-realistic", &large);

    for (profile, counters) in [(&small, &small_counters), (&large, &large_counters)] {
        for (name, expected) in [
            ("replaced", WHERE_MATCHES as u64),
            ("snapshots_opened", 1),
            ("links_redecided", 0),
        ] {
            assert_eq!(
                counters.get(name),
                expected,
                "the set --where over `{}` did not read `{name}` as its {WHERE_MATCHES} matches \
                 name: {counters:?}",
                profile.name
            );
        }
        // The statement that establishes the snapshot is one of its
        // statements, so a selector that ran is a second.
        assert!(
            counters.get("statements") > 1 && counters.get("vm_steps") > 0,
            "the set --where over `{}` ran nothing on its snapshot past the statement that \
             establishes it, so the bar reads no selector: {counters:?}",
            profile.name
        );
    }

    SizeIndependencePair::new(
        "applying a set --where matching the same documents",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// Attach `profile` with [`WHERE_MATCHES`] documents carrying [`WHERE_KEY`]
/// planted beside it, apply the `set --where` naming them through the host,
/// hold it to the write-through bar, and hand back what it spent.
fn one_set_where(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    let folder = vault.path().join(WHERE_FOLDER);
    std::fs::create_dir_all(&folder).expect("creating the matches' folder");
    for at in 0..WHERE_MATCHES {
        std::fs::write(
            folder.join(format!("{WHERE_STEM}-{at:02}.md")),
            format!("---\n{WHERE_KEY}: flip\n---\n# Match {at}\n"),
        )
        .expect("writing a match");
    }
    std::fs::write(
        folder.join(format!("{WHERE_STEM}-kept.md")),
        format!("---\n{WHERE_KEY}: keep\n---\n# Kept\n"),
    )
    .expect("writing the document the predicate passes over");
    let spent = {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        one_apply(profile, "a set --where", &host, vault.path(), || {
            host.set(norn_wire::SetParams::new(
                VaultAddress::name(vault.name().clone()),
                norn_wire::ApplyMode::Apply,
                norn_wire::WriteTarget::matching([Predicate::equal_to(WHERE_KEY, "flip")]),
                vec![norn_wire::FieldChange::set(
                    WHERE_KEY,
                    norn_wire::AuthoredValue::string("flipped"),
                )],
            ))
        })
    };

    // The matches are the planted ones alone: the store holds the key, and
    // the stems, on exactly the planted documents — the matches, now
    // flipped, and the one kept.
    let mut store = vault.store();
    let mut carrying = Vec::new();
    attach::for_each_derived_document(&mut store, |document| {
        let keyed = document
            .frontmatter
            .as_ref()
            .is_some_and(|projection| projection.contains(&format!("\"{WHERE_KEY}\"")));
        if keyed || document.path.stem().starts_with(WHERE_STEM) {
            carrying.push(document.path.as_str().to_string());
        }
    });
    assert_eq!(
        carrying.len(),
        WHERE_MATCHES + 1,
        "the set --where's key and stems are the planted documents' alone, and the attachment \
         derived them at {carrying:?}"
    );
    let planted: Vec<String> = (0..WHERE_MATCHES)
        .map(|at| format!("{WHERE_FOLDER}/{WHERE_STEM}-{at:02}.md"))
        .chain([format!("{WHERE_FOLDER}/{WHERE_STEM}-kept.md")])
        .collect();
    the_planted_keys_sort_among_the_generated(
        &mut store,
        profile,
        "the set --where's planted matches",
        &planted,
    );
    record_the_counters(
        &format!(
            "applying a set --where matching {WHERE_MATCHES} documents over `{}`",
            profile.name
        ),
        &spent,
    );
    spent
}

/// How many documents the mass-delete bar removes in one plan: enough that
/// a cost per key the Layer 3 limit does not admit is far past it, and the
/// store-level bar's order of magnitude.
const MASS_DELETES: usize = 200;

/// The stem every document the mass-delete bar removes opens with, and the
/// folder they stand in. No generated document shares one, and some generated
/// stem and path sort after every one of them at both scales
/// ([`the_planted_keys_sort_among_the_generated`]), both asserted rather than
/// assumed.
const MASS_DELETE_STEM: &str = "mass-gate";

/// **The Layer 3 mass-delete cost limit binds `delete`.** [`MASS_DELETES`]
/// documents no link names are planted beside each per-PR profile, each at a
/// stem of its own, with one more beside them in their folder so the plan
/// empties no folder. One plan carrying, for each, the operation
/// [`norn_host::Host::delete`] compiles its request to is applied through the
/// host: it removes every one of them in one changeset, re-decides no link,
/// and that changeset's re-decision of the class and the path each removal
/// names steps the store at most [`norn_testkit::work::STEPS_PER_EMPTY_KEY`]
/// per key — the limit the store's own mass-delete bar holds a bare
/// changeset to — at `ambiguous` (300 documents) as at `realistic` (2000),
/// in the same counts at both. Its reads are a removed target's budgets
/// ([`baselines::APPLY_DOCUMENT_READS_PER_REMOVED_TARGET`],
/// [`baselines::APPLY_TARGET_READS_PER_REMOVED_TARGET`]) per document it
/// removes and none of any other file.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_mass_delete_through_the_host_costs_a_constant_per_key_at_both_scales() {
    the_hosts_account_is_readable();
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let small_counters = one_mass_delete("counter-gate-mass-delete-ambiguous", &small);
    let large_counters = one_mass_delete("counter-gate-mass-delete-realistic", &large);

    // Each removal names a class, its stem, and a path, its own.
    let keys = 2 * MASS_DELETES as u64;
    let ceiling = norn_testkit::work::STEPS_PER_EMPTY_KEY * keys;
    for (profile, counters) in [(&small, &small_counters), (&large, &large_counters)] {
        for (name, expected) in [
            ("removed", MASS_DELETES as u64),
            ("links_redecided", 0),
            ("findings_written", 0),
        ] {
            assert_eq!(
                counters.get(name),
                expected,
                "the mass delete over `{}` did not read `{name}` as its {MASS_DELETES} unlinked \
                 documents name: {counters:?}",
                profile.name
            );
        }
        let steps = counters.get("changeset_read_steps");
        assert!(
            steps > 0 && baselines::fits(steps, ceiling),
            "the mass delete's changeset over `{}` took {steps} steps re-deciding the {keys} \
             classes and paths its {MASS_DELETES} removals name, past the Layer 3 limit of {} \
             per key ({ceiling}), or none at all",
            profile.name,
            norn_testkit::work::STEPS_PER_EMPTY_KEY
        );
    }

    SizeIndependencePair::new(
        "deleting documents no link names in one plan",
        ScaleObservation::new(&small, small_counters),
        ScaleObservation::new(&large, large_counters),
    )
    .assert_size_independent();
}

/// Attach `profile` with [`MASS_DELETES`] unlinked documents planted beside
/// it, apply their deletes in one plan through the host, hold it to the
/// write-through bar, and hand back what it spent.
fn one_mass_delete(label: &str, profile: &norn_fixtures::Profile) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    let folder = format!("{MASS_DELETE_STEM}/");
    std::fs::create_dir_all(vault.path().join(&folder)).expect("creating the doomed folder");
    let doomed: Vec<String> = (0..MASS_DELETES)
        .map(|at| format!("{folder}{MASS_DELETE_STEM}-{at:04}.md"))
        .collect();
    for (at, path) in doomed.iter().enumerate() {
        std::fs::write(vault.path().join(path), format!("doomed {at}\n"))
            .expect("writing a doomed document");
    }
    std::fs::write(vault.path().join(format!("{folder}kept.md")), "kept\n")
        .expect("writing the document that keeps the folder");
    let address = VaultAddress::name(vault.name().clone());
    let spent = {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let operations: Vec<norn_wire::Operation> = doomed
            .iter()
            .flat_map(|path| {
                norn_wire::DeleteParams::new(
                    address.clone(),
                    norn_wire::ApplyMode::Apply,
                    norn_wire::DocumentPath::new(path).expect("a document path"),
                )
                .plan()
                .operations
            })
            .collect();
        one_apply(profile, "a mass delete", &host, vault.path(), || {
            host.apply(norn_wire::ApplyParams::new(
                norn_wire::ApplyMode::Apply,
                norn_wire::PlanDocument::operations(norn_wire::AuthoredPlan::new(
                    address.clone(),
                    operations,
                )),
            ))
        })
    };

    let mut store = vault.store();
    let mut sharing = Vec::new();
    attach::for_each_derived_path(&mut store, |path| {
        if path.stem().starts_with(MASS_DELETE_STEM) {
            sharing.push(path.as_str().to_string());
        }
    });
    assert!(
        sharing.is_empty(),
        "the mass delete removed every document at its stems, and the attachment derived \
         others at them: {sharing:?}"
    );
    let planted: Vec<String> = doomed
        .iter()
        .cloned()
        .chain([format!("{folder}kept.md")])
        .collect();
    the_planted_keys_sort_among_the_generated(
        &mut store,
        profile,
        "the mass delete's planted documents",
        &planted,
    );
    record_the_counters(
        &format!(
            "deleting {MASS_DELETES} documents no link names in one plan over `{}`",
            profile.name
        ),
        &spent,
    );
    spent
}

/// **A planted neighborhood's keys sort among the generated vault's, at the
/// scale `store` holds — asserted rather than assumed.** A seek for a key past
/// every key an index holds ends at the index's end in fewer steps than one
/// that lands on a row it then passes over, so a planted stem or path sorting
/// past every generated one at one scale and not at the other would read a
/// step apart per key for no difference in work, and a size-independence
/// equality over the pair would fail on the fixture's vocabulary rather than
/// on what the write did. That equality stands on this condition: **some
/// generated stem, and some generated path, sorts after every `planted` one**,
/// in the order a sensitive key keeps and in the ASCII-folded order a folded
/// key keeps. A vocabulary change that breaks it fails here, by name.
fn the_planted_keys_sort_among_the_generated(
    store: &mut Store,
    profile: &norn_fixtures::Profile,
    what: &str,
    planted: &[String],
) {
    type Order = fn(&str) -> String;
    let orders: [(&str, Order); 2] = [
        ("sensitive", |key| key.to_owned()),
        ("folded", |key| key.to_ascii_lowercase()),
    ];
    let planted: Vec<DocumentPath> = planted
        .iter()
        .map(|path| DocumentPath::new(path).expect("a planted document path"))
        .collect();
    let mut generated = Vec::new();
    attach::for_each_derived_path(store, |path| {
        if !planted.contains(path) {
            generated.push(path.clone());
        }
    });
    for (order, key) in orders {
        for (part, of) in [
            ("stem", DocumentPath::stem as fn(&DocumentPath) -> &str),
            ("path", DocumentPath::as_str),
        ] {
            let last = |paths: &[DocumentPath]| paths.iter().map(|path| key(of(path))).max();
            let last_planted = last(&planted).expect("a planted neighborhood");
            let last_generated = last(&generated).unwrap_or_default();
            assert!(
                last_generated > last_planted,
                "{what}: over `{}`, no generated {part} sorts after the planted `{last_planted}` \
                 in the {order} order (the last generated is `{last_generated}`), so the planted \
                 keys sort past the vault's own and a seek for them reads a different number of \
                 steps at each scale; plant them under names that sort among the generated ones",
                profile.name
            );
        }
    }
}

/// What an applied plan does to one file it touches.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg(feature = "induced-failure")]
enum Fate {
    /// Standing before and after, its content replaced.
    Replaced,
    /// Absent before and standing after.
    Created,
    /// Standing before and absent after.
    Removed,
    /// Standing before and absent after, a move having carried its bytes
    /// unchanged to another target: the write kernel stages that target as
    /// a copy of this file, which reads it once more.
    CopiedAway,
}

#[cfg(feature = "induced-failure")]
impl Fate {
    /// The document reads the authored budgets allow a file of this fate.
    fn document_reads(self) -> u64 {
        match self {
            Fate::Replaced => baselines::APPLY_DOCUMENT_READS_PER_REPLACED_TARGET,
            Fate::Created => baselines::APPLY_DOCUMENT_READS_PER_CREATED_TARGET,
            Fate::Removed => baselines::APPLY_DOCUMENT_READS_PER_REMOVED_TARGET,
            Fate::CopiedAway => baselines::APPLY_DOCUMENT_READS_PER_COPIED_AWAY_TARGET,
        }
    }

    /// The write kernel's target reads the authored budgets allow a file of
    /// this fate.
    fn target_reads(self) -> u64 {
        match self {
            Fate::Replaced => baselines::APPLY_TARGET_READS_PER_REPLACED_TARGET,
            Fate::Created => baselines::APPLY_TARGET_READS_PER_CREATED_TARGET,
            Fate::Removed => baselines::APPLY_TARGET_READS_PER_REMOVED_TARGET,
            Fate::CopiedAway => baselines::APPLY_TARGET_READS_PER_COPIED_AWAY_TARGET,
        }
    }

    /// Whether the file is written, through a shadow of its own.
    fn written(self) -> bool {
        matches!(self, Fate::Replaced | Fate::Created)
    }
}

/// The files an applied plan touches, by their vault-relative paths, each
/// with what the plan does to it. Read only where the host's account is,
/// behind `induced-failure`.
#[derive(Clone, Debug, Default)]
#[cfg(feature = "induced-failure")]
struct Touched {
    fates: std::collections::BTreeMap<std::path::PathBuf, Fate>,
}

#[cfg(feature = "induced-failure")]
impl Touched {
    /// What `plan`'s transitions do, file by file. A removed file the
    /// applier copies another target from is copied away, by the applier's
    /// own rule ([`norn_host::copied_sources`]) — the lane's names differ by
    /// more than case, so they are read under a sensitive root. A replaced
    /// file copied from — a chain's middle — has no budget authored, so a
    /// plan holding one fails here until one is.
    fn of(plan: &norn_wire::ResolvedPlan) -> Touched {
        let copied_sources = norn_host::copied_sources(plan, norn_fs::CaseSensitivity::Sensitive);
        let copied_away: std::collections::BTreeSet<&str> = copied_sources
            .iter()
            .map(norn_wire::DocumentPath::as_str)
            .collect();
        let mut touched = Touched::default();
        for transition in &plan.transitions {
            let present = |state: &norn_wire::FileState| {
                matches!(state, norn_wire::FileState::Present { .. })
            };
            let fate = match (present(&transition.before), present(&transition.after)) {
                (true, true) if copied_away.contains(transition.path.as_str()) => panic!(
                    "`{}` is replaced and copied from, a fate no budget is authored for",
                    transition.path.as_str()
                ),
                (true, true) => Fate::Replaced,
                (false, true) => Fate::Created,
                (true, false) if copied_away.contains(transition.path.as_str()) => Fate::CopiedAway,
                (true, false) => Fate::Removed,
                (false, false) => panic!(
                    "a transition at `{}` names no file before or after it",
                    transition.path.as_str()
                ),
            };
            let earlier = touched.fates.insert(transition.path.as_str().into(), fate);
            assert!(
                earlier.is_none(),
                "the plan carries two transitions at `{}`",
                transition.path.as_str()
            );
        }
        touched
    }

    /// How many files the plan does `fate` to.
    fn count(&self, fate: Fate) -> u64 {
        self.fates.values().filter(|&&each| each == fate).count() as u64
    }

    /// How many files the plan removes, copied away or not.
    fn removed(&self) -> u64 {
        self.count(Fate::Removed) + self.count(Fate::CopiedAway)
    }

    /// The files written, each through a shadow of its own.
    fn written(&self) -> u64 {
        self.fates.values().filter(|fate| fate.written()).count() as u64
    }

    /// The document reads the authored budgets allow this plan's files.
    fn document_reads(&self) -> u64 {
        self.fates.values().map(|fate| fate.document_reads()).sum()
    }

    /// The write kernel's target reads the authored budgets allow this
    /// plan's files.
    fn target_reads(&self) -> u64 {
        self.fates.values().map(|fate| fate.target_reads()).sum()
    }

    /// The plan's files counted by fate, for a message.
    fn summary(&self) -> String {
        format!(
            "{} replaced, {} created, {} removed and {} copied away",
            self.count(Fate::Replaced),
            self.count(Fate::Created),
            self.count(Fate::Removed),
            self.count(Fate::CopiedAway)
        )
    }
}

/// Apply what `act` asks through the host serving the vault at `root`, read
/// what the apply job spent off the host's account around it, hold it to the
/// write-through bar, and hand back every count it spent with the transitions
/// its plan carried.
///
/// **The account is the apply job's own.** The job runs on a worker thread
/// under the attribution window every job opens, so what it read through
/// `norn-fs` and what its changeset did are folded into the account when it
/// ends, before its answer is published; the snapshot it read the store on is
/// counted where its planning and applying are done with it. Nothing else
/// runs between the two readings but the watcher's echo of the applier's own
/// writes, which the own-write ledger suppresses on the watcher's thread
/// without a job: every apply here makes and empties no folder, so the echo
/// names no path a job would read.
///
/// **What the account cannot see.** The read tally is per thread, so it holds
/// the reads the job's own thread took and nothing the job moved onto another
/// — a limit every counter-lane read bar shares since Layer 3. And the
/// watcher's echo check (`norn-fs`'s `matches_expected`) opens and hashes
/// each written file once more on the watcher's thread, outside every job's
/// account: that read is excluded from the budgets, not counted in them.
///
/// **The bar**, at every apply:
///
/// - each read protocol's count is exactly its authored budget summed over
///   the plan's transitions — the document reads
///   ([`baselines::APPLY_DOCUMENT_READS_PER_REPLACED_TARGET`] and its
///   siblings), the write kernel's target reads
///   ([`baselines::APPLY_TARGET_READS_PER_REPLACED_TARGET`] and its
///   siblings) and the shadow reads
///   ([`baselines::APPLY_SHADOW_READS_PER_WRITTEN_TARGET`]) — floor and
///   ceiling, field by field, so no read moves from one protocol to another;
/// - **every read names a file the plan touches**: under a recording of the
///   files each counted read read, every document and target read is of a
///   path one of the plan's transitions names — a `where` target's planning
///   reads of its matches among them — each touched path is read exactly its
///   fate's budget by each protocol, and each staged shadow is read once,
///   under a name of its own;
/// - one changeset, deriving and upserting exactly the written targets and
///   killing and tombstoning exactly the removed ones;
/// - at most one read handle minted, with no table or index stepped end to
///   end on the snapshot it holds. One snapshot on each handle minted holds
///   by the type — a minted handle is one established snapshot — so the
///   equality of the two counts says the account was read off the snapshots
///   the job minted, not that a second snapshot was refused.
#[cfg(feature = "induced-failure")]
fn one_apply(
    profile: &norn_fixtures::Profile,
    what: &str,
    host: &attach::ServingHost,
    root: &Path,
    act: impl FnOnce() -> Result<norn_host::PendingApply, norn_wire::ErrorEnvelope>,
) -> CounterSnapshot {
    let _recording = norn_fs::reads::record_files();
    let mark = host.files_read().len();
    let before = host.evidence();
    let answered = act()
        .expect("an apply is admitted")
        .wait()
        .unwrap_or_else(|refused| {
            panic!("{what} over `{}` was refused: {refused:?}", profile.name)
        });
    let spent = host.evidence().since(before);
    let files = host.files_read().split_off(mark);
    let norn_wire::ApplyReport::Applied {
        plan, changeset, ..
    } = answered.report
    else {
        panic!("{what} answered {:?}", answered.report);
    };
    assert_eq!(
        changeset,
        norn_wire::ChangesetOutcome::Committed,
        "{what} over `{}` left its changeset to a heal",
        profile.name
    );
    let touched = Touched::of(&plan);
    for (name, reading, budget) in [
        (
            "document_opens",
            spent.document_opens,
            touched.document_reads(),
        ),
        ("target_reads", spent.target_reads, touched.target_reads()),
        (
            "shadow_reads",
            spent.shadow_reads,
            touched.written() * baselines::APPLY_SHADOW_READS_PER_WRITTEN_TARGET,
        ),
    ] {
        assert!(
            baselines::fits(reading, budget) && baselines::fits(budget, reading),
            "{what} over `{}` read `{name}` {reading} times, and the authored budgets over its \
             {} files allow exactly {budget}",
            profile.name,
            touched.summary()
        );
    }
    the_reads_name_the_touched_files(profile, what, root, &touched, &spent, &files);
    for (name, reading, expected) in [
        ("changesets_applied", spent.changesets_applied, 1),
        (
            "documents_derived",
            spent.documents_derived,
            touched.written(),
        ),
        (
            "documents_upserted",
            spent.documents_upserted,
            touched.written(),
        ),
        (
            "documents_deleted",
            spent.documents_deleted,
            touched.removed(),
        ),
        (
            "tombstones_recorded",
            spent.tombstones_recorded,
            touched.removed(),
        ),
        ("apply_full_scan_steps", spent.apply_full_scan_steps, 0),
    ] {
        assert_eq!(
            reading,
            expected,
            "{what} over `{}` read `{name}` as {reading}, and its {} files name {expected}",
            profile.name,
            touched.summary()
        );
    }
    assert!(
        spent.apply_mints <= 1
            && spent.apply_snapshots_opened == spent.apply_mints
            && (spent.apply_mints == 0) == (spent.apply_mint_statements == 0),
        "{what} over `{}` minted {} read handles running {} statements and opened {} snapshots \
         on them: an apply opens at most one, on the one handle it mints",
        profile.name,
        spent.apply_mints,
        spent.apply_mint_statements,
        spent.apply_snapshots_opened
    );
    [
        ("replaced", touched.count(Fate::Replaced)),
        ("created", touched.count(Fate::Created)),
        ("removed", touched.removed()),
        ("document_opens", spent.document_opens),
        ("target_reads", spent.target_reads),
        ("shadow_reads", spent.shadow_reads),
        ("stats", spent.stats),
        ("walk_dirents", spent.walk_dirents),
        ("documents_derived", spent.documents_derived),
        ("changesets_applied", spent.changesets_applied),
        ("documents_upserted", spent.documents_upserted),
        ("documents_deleted", spent.documents_deleted),
        ("tombstones_recorded", spent.tombstones_recorded),
        ("findings_discarded", spent.findings_discarded),
        ("findings_written", spent.findings_written),
        ("links_redecided", spent.links_redecided),
        ("link_health_keys_resolved", spent.link_health_keys_resolved),
        (
            "link_health_candidates_read",
            spent.link_health_candidates_read,
        ),
        ("target_types_judged", spent.target_types_judged),
        ("changeset_read_steps", spent.changeset_read_steps),
        ("mints", spent.apply_mints),
        ("mint_statements", spent.apply_mint_statements),
        ("snapshots_opened", spent.apply_snapshots_opened),
        ("statements", spent.apply_statements),
        ("vm_steps", spent.apply_vm_steps),
        ("full_scan_steps", spent.apply_full_scan_steps),
    ]
    .into_iter()
    .collect()
}

/// **Which file each read was of.** `files` is the recording of the apply
/// job's counted reads, one per read: it must name exactly as many reads as
/// the account counted, every document and target read must be of a file
/// below `root` that the plan touches, each touched file must be read
/// exactly its fate's budget by each protocol, and each staged shadow must be
/// read once, under a name of its own: an absolute path whose file name is a
/// shadow name, outside `root` or in the shadow home's fallback below it, so
/// a shadow read counted against a document fails. A read of a file the
/// plan does not touch fails here even where it leaves every count at its
/// budget. The recording is in the order the reads ran, so each file the
/// plan writes must be read as a document exactly once after the kernel's
/// last read of it — the commit's read-back, which carries the written state
/// to the store without the applier holding its bytes — and a step that
/// reused bytes it had read before while the commit read twice fails here
/// with every count at its budget.
#[cfg(feature = "induced-failure")]
fn the_reads_name_the_touched_files(
    profile: &norn_fixtures::Profile,
    what: &str,
    root: &Path,
    touched: &Touched,
    spent: &norn_host::EvidenceReading,
    files: &[norn_fs::reads::FileRead],
) {
    use norn_fs::reads::ReadAct;

    assert_eq!(
        files.len() as u64,
        spent.document_opens + spent.target_reads + spent.shadow_reads,
        "{what} over `{}` counted {} document, {} target and {} shadow reads, and the recording \
         names {} files: every counted read names the file it read",
        profile.name,
        spent.document_opens,
        spent.target_reads,
        spent.shadow_reads,
        files.len()
    );
    let mut per_file: std::collections::BTreeMap<(&Path, ReadAct), u64> =
        std::collections::BTreeMap::new();
    let mut untouched = Vec::new();
    let mut shadows = std::collections::BTreeSet::new();
    let mut not_shadows = Vec::new();
    let shadow_fallback = root.join(norn_fs::shadow::FALLBACK);
    for read in files {
        if read.act == ReadAct::Shadow {
            let named_a_shadow = read
                .path
                .file_name()
                .is_some_and(norn_fs::shadow::is_shadow_name);
            let outside_the_documents =
                !read.path.starts_with(root) || read.path.starts_with(&shadow_fallback);
            if read.path.is_absolute() && named_a_shadow && outside_the_documents {
                shadows.insert(read.path.as_path());
            } else {
                not_shadows.push(read.path.display().to_string());
            }
            continue;
        }
        match read.path.strip_prefix(root) {
            Ok(relative) if touched.fates.contains_key(relative) => {
                *per_file.entry((relative, read.act)).or_default() += 1;
            }
            _ => untouched.push(format!("{:?} {}", read.act, read.path.display())),
        }
    }
    assert!(
        untouched.is_empty(),
        "{what} over `{}` read files its plan does not touch {} times, its {} files under `{}` \
         being the only ones it may read; the first: {:?}",
        profile.name,
        untouched.len(),
        touched.summary(),
        root.display(),
        &untouched[..untouched.len().min(5)]
    );
    assert!(
        not_shadows.is_empty(),
        "{what} over `{}` counted {} shadow reads of files that are not staged shadows, a \
         shadow being a file under a shadow name in a shadow home outside the vault's \
         documents; the first: {:?}",
        profile.name,
        not_shadows.len(),
        &not_shadows[..not_shadows.len().min(5)]
    );
    let mut off_budget = Vec::new();
    for (path, fate) in &touched.fates {
        for (act, budget) in [
            (ReadAct::Document, fate.document_reads()),
            (ReadAct::Target, fate.target_reads()),
        ] {
            let read = per_file.get(&(path.as_path(), act)).copied().unwrap_or(0);
            if read != budget {
                off_budget.push(format!(
                    "{} ({fate:?}): {read} {act:?} reads, budget {budget}",
                    path.display()
                ));
            }
        }
    }
    assert!(
        off_budget.is_empty(),
        "{what} over `{}` read {} touched files other than their fates' budgets; the first: \
         {:?}",
        profile.name,
        off_budget.len(),
        &off_budget[..off_budget.len().min(5)]
    );
    assert_eq!(
        shadows.len() as u64,
        spent.shadow_reads,
        "{what} over `{}` read {} staged shadows under {} names: each shadow is read once",
        profile.name,
        spent.shadow_reads,
        shadows.len()
    );
    let mut not_read_back_once = Vec::new();
    for (path, fate) in &touched.fates {
        if !fate.written() {
            continue;
        }
        let of_this = |read: &&norn_fs::reads::FileRead| {
            read.act != ReadAct::Shadow && read.path.strip_prefix(root).ok() == Some(path.as_path())
        };
        let after_the_kernel = files
            .iter()
            .rposition(|read| of_this(&read) && read.act == ReadAct::Target)
            .map_or(0, |last| last + 1);
        let read_back = files[after_the_kernel..]
            .iter()
            .filter(of_this)
            .filter(|read| read.act == ReadAct::Document)
            .count();
        if read_back != 1 {
            not_read_back_once.push(format!(
                "{} ({fate:?}): {read_back} document reads after the kernel's last",
                path.display()
            ));
        }
    }
    assert!(
        not_read_back_once.is_empty(),
        "{what} over `{}` did not read {} written files back exactly once after the kernel \
         published them; the first: {:?}",
        profile.name,
        not_read_back_once.len(),
        &not_read_back_once[..not_read_back_once.len().min(5)]
    );
}

/// A build without `induced-failure` carries no reader of the host's account.
#[cfg(not(feature = "induced-failure"))]
fn one_apply(
    _: &norn_fixtures::Profile,
    _: &str,
    _: &attach::ServingHost,
    _: &Path,
    _: impl FnOnce() -> Result<norn_host::PendingApply, norn_wire::ErrorEnvelope>,
) -> CounterSnapshot {
    unreachable!("a case that reads the host's account refuses to run without `induced-failure`")
}

/// **Every read shape through a live hold reads no vault document, and costs
/// the same at both scales.** Exercise count-by-field, suffix and stem
/// resolution, links-to, findings-for-path, full-text match, get and describe
/// through the host. Both `ambiguous` (300 documents) and `realistic` (2000)
/// have the same planted neighborhood beside the generated tree ([`plant`]).
/// [`warm_requests_under_a_live_attachment_finish_at_zero`] covers the
/// paged find through a live attachment.
///
/// Each shape is held in the form its verb's contract makes flat, and bounded
/// by construction:
///
/// - **count-by-field**, a count grouped by `type` and narrowed by a path part
///   to the planted neighborhood. The part drives the tallies once the page
///   asks it within the ceiling, so the work is the documents it admits. An
///   unnarrowed ungrouped count is not held: it is the b-tree's own count of
///   `documents` and steps no row, so its readings stand still while the
///   pages it counts grow.
/// - **suffix / stem resolve**, a get of the whole record of a document named
///   by its bare stem, one segment of suffix: the class seek, the one document
///   and its collections' heads.
/// - **links page**, a get's page of the links one document carries, each
///   resolved at the read to the documents it names, and each naming a class
///   of one.
/// - **links-to**, a find narrowed by a `links_to` part: a single target's
///   three backlinks, paged at [`FIND_LIMIT`].
/// - **findings-for-path**, a validate summary narrowed by a path part to the
///   planted neighborhood. A page bounds itself; a summary tallies every
///   finding it admits, so the narrowing part is what bounds it.
/// - **full-text match**, a search on the lexical rung alone, for a word four
///   planted documents carry and nothing else does. A search costs the
///   documents its query matches, so the query is what bounds it.
/// - **describe**, a page of two observed fields. A page's work follows the
///   distinct keys it pages, so the page bound is what bounds it.
///
/// **The zeros are per shape.** Each shape runs inside its own read window on
/// this thread and its own two readings of the host's account, and reads no
/// document opened, no stat and no directory entry, and moves no document
/// derived, file opened or changeset landed. The zeros are measured: at each
/// scale, once the shapes have run, a document read and a walk through
/// `norn-fs` move the thread's counts, and a document written and removed
/// under the attachment moves the account's. The window is the calling
/// thread's, which is where a read verb runs its read; a file a verb read on
/// a thread of its own would be in neither reading.
///
/// **The work is read where the verb reports it**: the builder's own work
/// counts, and the snapshot's. The snapshot counts every statement run on it,
/// and the virtual-machine and full-scan steps SQLite took over each of them
/// whichever part of the read it answered. Statement counters do not see work
/// a virtual table does inside a statement, so a full-text match's
/// posting-list walk is not among them; a search's page cost is read off the
/// matches the module hands back instead. Each shape runs a pinned number of
/// statements, reads above zero on its statements, on its rows or its steps,
/// and on the snapshot's statements and steps, at both scales; and every
/// count is compared name by name across the pair.
///
/// **Each shape has a control that grows with the vault**, read at the same
/// two attachments, and each must read more at the larger scale on the counts
/// its shape names, the snapshot's steps among them. The
/// planted crowd is what grows: a tenth of the profile's documents, each
/// sharing one stem, carrying a key of its own and a word of its own and
/// linking one hub, beside as many documents whose frontmatter never closes.
/// So an unnarrowed grouped count walks every document; a get of the crowd's
/// stem is refused as ambiguous and counts the class it names; a links page
/// holding a link to that stem counts the same class; the hub's backlinks are
/// the crowd; an unnarrowed summary tallies the crowd's findings; a search for
/// the crowd's word matches the crowd; and a describe page at the most a page
/// may hold reads the crowd's keys.
///
/// Every failure names its shape and its scale, and every failure is
/// reported at once.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn every_read_shape_costs_the_same_at_both_scales_and_reads_no_vault_document() {
    the_hosts_account_is_readable();
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let mut failures = Vec::new();
    let at_small = read_every_shape("counter-gate-shapes-ambiguous", &small, &mut failures);
    let at_large = read_every_shape("counter-gate-shapes-realistic", &large, &mut failures);
    let documents = (at_small.documents, at_large.documents);

    let mut controls = Vec::new();
    for (shape, (small_reading, large_reading)) in READ_SHAPES
        .iter()
        .zip(at_small.shapes.iter().zip(&at_large.shapes))
    {
        for (profile, reading) in [(&small, small_reading), (&large, large_reading)] {
            record_the_counters(
                &format!(
                    "`{}` through a live hold over `{}`",
                    shape.name, profile.name
                ),
                &reading.bounded,
            );
            for count in shape.working.iter().chain(SNAPSHOT_WORKING) {
                if reading.bounded.get(count) == 0 {
                    failures.push(format!(
                        "`{}` over `{}` read nothing on `{count}`, so its zeros say nothing: {:?}",
                        shape.name, profile.name, reading.bounded
                    ));
                }
            }
            let ran = reading.bounded.get("statements_executed");
            if ran != shape.statements {
                failures.push(format!(
                    "`{}` over `{}` ran {ran} statements on its snapshot, and its shape runs {}",
                    shape.name, profile.name, shape.statements
                ));
            }
        }
        failures.extend(
            SizeIndependencePair::new(
                shape.name,
                ScaleObservation::new(&small, small_reading.bounded.clone()),
                ScaleObservation::new(&large, large_reading.bounded.clone()),
            )
            .violations(),
        );

        let operation = format!("{}, its control", shape.name);
        let control = SizeIndependencePair::new(
            &operation,
            ScaleObservation::new(&small, small_reading.control.clone()),
            ScaleObservation::new(&large, large_reading.control.clone()),
        )
        .violations();
        for grows in shape.grows {
            let grown = (
                small_reading.control.get(grows),
                large_reading.control.get(grows),
            );
            if grown.1 <= grown.0 {
                failures.push(format!(
                    "`{}`'s control did not grow with the vault on `{grows}`, reading {} over \
                     {} documents and {} over {}",
                    shape.name, grown.0, documents.0, grown.1, documents.1
                ));
            }
        }
        controls.push((shape.name, control.join("; ")));
    }
    norn_testkit::readings::record("the read shapes' controls", &controls);
    assert!(
        failures.is_empty(),
        "the read shapes failed the lane:\n{}",
        failures.join("\n")
    );
}

/// The statements a narrowed repair's preview runs on its one read hold's
/// snapshot, at every scale: the four its batch read accounts for, and the
/// statement that establishes the snapshot, which also reads the pinned
/// schema's fingerprint the batch is judged under (NORN-653). The preview of
/// the plan it resolved is judged on the same hold, so it establishes none of
/// its own.
const REPAIR_STATEMENTS: u64 = 5;

/// The read holds a narrowed repair's preview takes, at every scale: one,
/// which its planning and the applier's judgment of its plan share. A read on
/// a hold of its own would cost the same at both scales and hide from the
/// pair, so the count is pinned exactly.
const REPAIR_HOLDS: u64 = 1;

/// **A repair narrowed to a path evaluates the documents that path admits and
/// no others, and costs the same at both scales (NORN-373).** This drives
/// `Host::repair` itself in a preview over `counter-gate/fixed/**`, in a read
/// window, and reads what the repair cost off the host's read account: the
/// batch read the repair ran on its hold's snapshot, the link judgments its
/// plan ran, and the snapshots it established. A read added anywhere inside
/// the handler is counted there, so it cannot hide behind the batch read.
///
/// The narrowed selection admits the two findings the planted neighborhood
/// holds, the pointer's ambiguous link and the unclosed document, at
/// `ambiguous` (300 documents) and at `realistic` (2000), where the vaults
/// differ only in documents outside the path. The ambiguous finding names the
/// crowd's candidates by the head it is filed with, so the repair reads no
/// class. **The control** is the same repair unnarrowed: it counts every finding the
/// crowd's broken documents stand under, so it must read more at the larger
/// scale on the batch's steps and the snapshot's.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_narrowed_repair_costs_the_same_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let at_small = read_a_repair("counter-gate-repair-ambiguous", &small);
    let at_large = read_a_repair("counter-gate-repair-realistic", &large);

    let mut failures = Vec::new();
    for (profile, reading) in [(&small, &at_small), (&large, &at_large)] {
        record_the_counters(
            &format!("a narrowed repair over `{}`", profile.name),
            &reading.narrowed,
        );
        for count in [
            "validate_statements",
            "validate_rows_read",
            "validate_vm_steps",
        ]
        .iter()
        .chain(SNAPSHOT_WORKING)
        {
            if reading.narrowed.get(count) == 0 {
                failures.push(format!(
                    "a narrowed repair over `{}` read nothing on `{count}`, so its pair says \
                     nothing: {:?}",
                    profile.name, reading.narrowed
                ));
            }
        }
        let ran = reading.narrowed.get("statements_executed");
        if ran != REPAIR_STATEMENTS {
            failures.push(format!(
                "a narrowed repair over `{}` ran {ran} statements on its repair hold's \
                 snapshot, and its shape runs {REPAIR_STATEMENTS}",
                profile.name
            ));
        }
        for count in ["planning_holds", "reads_served"] {
            let held = reading.narrowed.get(count);
            if held != REPAIR_HOLDS {
                failures.push(format!(
                    "a narrowed repair over `{}` counted {held} on `{count}`, and its shape \
                     takes {REPAIR_HOLDS} holds",
                    profile.name
                ));
            }
        }
    }
    failures.extend(
        SizeIndependencePair::new(
            "a repair narrowed to a path",
            ScaleObservation::new(&small, at_small.narrowed.clone()),
            ScaleObservation::new(&large, at_large.narrowed.clone()),
        )
        .violations(),
    );
    for grows in ["validate_vm_steps", "vm_steps"] {
        let grown = (at_small.control.get(grows), at_large.control.get(grows));
        if grown.1 <= grown.0 {
            failures.push(format!(
                "the unnarrowed repair did not grow with the vault on `{grows}`, reading {} \
                 over {} documents and {} over {}",
                grown.0, at_small.documents, grown.1, at_large.documents
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "the narrowed repair failed the lane:\n{}",
        failures.join("\n")
    );
}

/// What a repair cost at one scale: the narrowed form, the control, and how
/// many documents the vault held.
struct RepairReading {
    documents: usize,
    narrowed: CounterSnapshot,
    control: CounterSnapshot,
}

/// Attach `profile` with the planted documents beside it and preview the
/// repair through the host, narrowed and not.
fn read_a_repair(label: &str, profile: &norn_fixtures::Profile) -> RepairReading {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    let planted = plant(&vault, profile);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    RepairReading {
        documents: profile.docs + planted,
        narrowed: repair_cost(
            &host,
            &vault,
            [Predicate::path(format!("{PLANTED}/fixed/**"))],
            2,
        ),
        control: repair_cost(&host, &vault, [], 0),
    }
}

/// What the preview of a repair of the documents `predicates` admit cost the
/// host, read off its read account in a read window on this thread: the first
/// batch must hold `rows` findings and, narrowed, count none remaining.
fn repair_cost(
    host: &attach::ServingHost,
    vault: &attach::Vault,
    predicates: impl IntoIterator<Item = Predicate>,
    rows: usize,
) -> CounterSnapshot {
    let params = norn_wire::RepairParams::new(
        VaultAddress::name(vault.name().clone()),
        norn_wire::ApplyMode::Preview,
    )
    .with_predicates(predicates);
    let (counters, provenance) = repair_reading(host, params);
    if rows > 0 {
        assert_eq!(
            provenance.skipped.len(),
            rows,
            "the narrowed batch's findings"
        );
        assert_eq!(
            provenance.remaining,
            Some(0),
            "the narrowed batch counts none left"
        );
    }
    counters
}

/// What the preview of `params` cost the host, read off its read account in a
/// read window on this thread, and the provenance its plan carries.
fn repair_reading(
    host: &attach::ServingHost,
    params: norn_wire::RepairParams,
) -> (CounterSnapshot, norn_wire::Provenance) {
    let account = host.read_evidence();
    let window = ReadWindow::open();
    let previewed = host
        .repair(params)
        .expect("a repair is answered")
        .wait()
        .expect("the repair previews");
    let read = window.finish();
    let spent = host.read_evidence().since(account);
    let norn_wire::ApplyReport::Previewed { plan, .. } = previewed.report else {
        panic!("a preview answered {:?}", previewed.report);
    };
    let operations = plan.operations.len() as u64;
    let rewrites = plan
        .operations
        .iter()
        .map(|operation| operation.cascade.len() as u64)
        .sum();
    let provenance = plan
        .provenance
        .expect("a repair plan carries its provenance");
    let batch = spent.repair_batches;
    let held = spent.planning_holds;
    let judged = spent.preview_link_judgments;
    let counters = [
        (
            "suggestion_members",
            spent.repair_suggestions.closed_set_members,
        ),
        (
            "suggestion_compositions",
            spent.repair_suggestions.compositions,
        ),
        ("suggestion_tags", spent.repair_suggestions.declared_tags),
        ("suggestion_headings", spent.repair_suggestions.headings),
        ("suggestion_links", spent.repair_suggestions.links),
        ("repair_batches", batch.batches),
        ("validate_statements", batch.validate_statements),
        ("validate_rows_read", batch.validate_rows_read),
        ("validate_full_scan_steps", batch.validate_full_scan_steps),
        ("validate_sorts", batch.validate_sorts),
        ("validate_vm_steps", batch.validate_vm_steps),
        ("statements_executed", held.statements_executed),
        ("vm_steps", held.vm_steps),
        ("full_scan_steps", held.full_scan_steps),
        ("planning_holds", held.holds),
        ("judgments", judged.judgments),
        ("judgment_statements", judged.statements_executed),
        ("judgment_vm_steps", judged.vm_steps),
        ("judgment_full_scan_steps", judged.full_scan_steps),
        ("links_evaluated", judged.links_evaluated),
        ("keys_resolved", judged.keys_resolved),
        ("head_rows", judged.head_rows),
        ("operations", operations),
        ("rewrites_planned", rewrites),
        ("reads_served", spent.reads_served),
        ("document_opens", read.document_opens),
        ("target_reads", read.target_reads),
        ("stats", read.stats),
        ("walk_dirents", read.walk_dirents),
    ]
    .into_iter()
    .collect();
    (counters, provenance)
}

/// The rule every document the repair-batch bars plant cites.
const GATE_RULE: &str = "gate";

/// The folder the repair-batch bars plant their gate documents in.
const GATE_FOLDER: &str = "zz-repair-gate";

/// What one gate document holds: how many closed-set breaches with no fix it
/// states, each skipped, and how long each offending value is (the bytes its
/// skip's decision data carries, up to a value head's 256). Beside them every
/// gate document holds one breach a declared synonym fixes, so a batch plans a
/// fix as well as its skips: its findings, F_d, are `fields + 1`.
#[derive(Clone, Copy, Debug)]
struct Gate {
    fields: usize,
    value_bytes: usize,
}

impl Gate {
    /// The schema: one rule, citing every breach of its closed sets, and
    /// mapping the synonym `okay` onto `ok` in the one it fixes.
    fn schema(self) -> String {
        let closed: String = (0..self.fields)
            .map(|at| format!("      f{at}: {{values: [ok]}}\n"))
            .collect();
        format!(
            "version: 1\nrules:\n  {GATE_RULE}:\n    severity: error\n    match: {{frontmatter: \
             {{type: gate}}}}\n    one_of:\n      fix: {{values: [ok], synonyms: {{okay: ok}}}}\n\
             {closed}"
        )
    }

    /// The findings one gate document holds, F_d: its skipped breaches and
    /// the one a synonym fixes.
    fn findings(self) -> usize {
        self.fields + 1
    }

    /// Planted document `at` of `kind`: the synonym in the field the gate
    /// rule fixes, and every other breach a value of its own, padded to the
    /// configured length, beside a tag and a field a document part can name,
    /// so the documents a part matches grow with the vault as the gate
    /// documents do. Of kind `gate` it is a gate document; of another kind the
    /// gate rule does not select it, and it holds no finding.
    fn planted(self, at: usize, kind: &str) -> String {
        let breaches: String = (0..self.fields)
            .map(|field| {
                let value = format!("v{at:05}-{field:02}-");
                format!("f{field}: {value:x<width$}\n", width = self.value_bytes)
            })
            .collect();
        format!(
            "---\ntype: {kind}\ntags: [zz-gate-tag]\nzz_region: east\nfix: okay\n{breaches}---\n\
             # Gate {at}\n"
        )
    }
}

/// How many gate documents stand beside `profile`'s tree: a tenth of its
/// documents, so the findings a rule selects grow with the vault.
fn gates(profile: &norn_fixtures::Profile) -> usize {
    profile.docs / 10
}

/// A live host over `profile`'s tree with [`gates`] gate documents planted
/// beside it, under the gate rule's schema.
struct Gated {
    // Dropped first: the lease, then the host it was taken through.
    _lease: norn_host::DemandLease<norn_host::ProductionEntryOps>,
    host: attach::ServingHost,
    vault: attach::Vault,
    _sandbox: Sandbox,
}

impl Gated {
    fn attach(label: &str, profile: &norn_fixtures::Profile, gate: Gate) -> Self {
        Self::planting(label, profile, gate, gates(profile), gates(profile))
    }

    /// A live host over `profile`'s tree with `planted` documents planted
    /// beside it in the gate folder, the first `gates` of them gate documents
    /// and the rest the same documents of a kind no rule selects: so the
    /// selected set varies with `gates` while the vault holds as many
    /// documents.
    fn planting(
        label: &str,
        profile: &norn_fixtures::Profile,
        gate: Gate,
        planted: usize,
        gates: usize,
    ) -> Self {
        assert!(gates <= planted, "the gate documents are among the planted");
        let sandbox =
            Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
        let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
        std::fs::write(vault.path().join(".norn/schema.yaml"), gate.schema())
            .expect("the gate schema");
        let folder = vault.path().join(GATE_FOLDER);
        std::fs::create_dir_all(&folder).expect("the gate folder");
        for at in 0..planted {
            let kind = if at < gates { "gate" } else { "filler" };
            std::fs::write(folder.join(format!("g{at:05}.md")), gate.planted(at, kind))
                .expect("a planted document");
        }
        let host = vault.host();
        let lease = attach::attach_and_wait(&host, vault.name());
        Gated {
            _lease: lease,
            host,
            vault,
            _sandbox: sandbox,
        }
    }

    fn params(&self) -> norn_wire::RepairParams {
        norn_wire::RepairParams::new(
            VaultAddress::name(self.vault.name().clone()),
            norn_wire::ApplyMode::Preview,
        )
    }

    /// Whether the vault's root folds ASCII case: the gate folder is found
    /// under its upper-case spelling.
    fn folds_case(&self) -> bool {
        self.vault
            .path()
            .join(GATE_FOLDER.to_ascii_uppercase())
            .exists()
    }

    fn repair(&self, params: norn_wire::RepairParams) -> (CounterSnapshot, norn_wire::Provenance) {
        repair_reading(&self.host, params)
    }
}

/// One configuration of the continuation bar: what a gate document holds,
/// the limit that sizes the batch, and how many documents the batch covers.
#[derive(Clone, Copy, Debug)]
struct Continuation {
    name: &'static str,
    gate: Gate,
    limit: u32,
    documents: usize,
}

/// The configurations the continuation bar repeats every selection at, each
/// planning six skipped findings and a fix in each document it covers: the
/// base, three documents of three findings, two skipped at 100 value bytes;
/// **F_d raised**, one document of seven findings, six skipped at the same 100
/// bytes, so the boundary document's findings more than double and the
/// skipped findings' block holds its size; and **annotation bytes raised**,
/// three documents of three findings, two skipped at 250 bytes, so the block's
/// size grows and F_d holds. The limit is `2 * F_d + 1` where the batch is
/// three documents, and one where it is one: a batch is never cut inside a
/// document.
const CONTINUATIONS: [Continuation; 3] = [
    Continuation {
        name: "base",
        gate: Gate {
            fields: 2,
            value_bytes: 100,
        },
        limit: 7,
        documents: 3,
    },
    Continuation {
        name: "F_d raised",
        gate: Gate {
            fields: 6,
            value_bytes: 100,
        },
        limit: 1,
        documents: 1,
    },
    Continuation {
        name: "annotation bytes raised",
        gate: Gate {
            fields: 2,
            value_bytes: 250,
        },
        limit: 7,
        documents: 3,
    },
];

/// How many skipped findings every configuration of [`CONTINUATIONS`] plans
/// in a batch.
const CONTINUATION_SKIPPED: usize = 6;

/// One rule narrowing of the continuation bar: what it selects, and whether
/// the gate documents it admits rest on the root's fold. Every narrowing
/// admits every gate document, so they grow with the vault.
struct RuleNarrowing {
    name: &'static str,
    params: norn_wire::RepairParams,
    /// A path part spelled otherwise than the gate folder: it admits the
    /// documents where the root folds ASCII case, and none where it tells
    /// spellings apart.
    by_the_roots_fold: bool,
}

/// The gate rule's findings selected with each other part of a selection in
/// turn: a kind, a severity, a path part spelled as the gate folder is and
/// one spelled in upper case, and a document part that is a field equality
/// and one that is a tag. The upper-case part's seek steps through the gate
/// folder's folded range from the cursor on either root.
fn rule_narrowings(gated: &Gated) -> Vec<RuleNarrowing> {
    let by_rule = || gated.params().with_rule(GATE_RULE);
    let narrowing = |name, params| RuleNarrowing {
        name,
        params,
        by_the_roots_fold: false,
    };
    vec![
        narrowing(
            "kind",
            by_rule().with_kinds([norn_wire::FindingKind::NotOneOf]),
        ),
        narrowing(
            "severity",
            by_rule().with_severity(norn_wire::Severity::Error),
        ),
        narrowing(
            "path part",
            by_rule().with_predicates([Predicate::path(format!("{GATE_FOLDER}/**"))]),
        ),
        RuleNarrowing {
            by_the_roots_fold: true,
            ..narrowing(
                "path part in upper case",
                by_rule().with_predicates([Predicate::path(format!(
                    "{}/**",
                    GATE_FOLDER.to_ascii_uppercase()
                ))]),
            )
        },
        narrowing(
            "field equality",
            by_rule().with_predicates([Predicate::equal_to("zz_region", "east")]),
        ),
        narrowing(
            "tag",
            by_rule().with_predicates([Predicate::tag("zz-gate-tag")]),
        ),
    ]
}

/// How many admitted gate documents stand after the cursor a continuation is
/// measured from: the batch's three or one, and the rest the batch's probe
/// reads past it, the same at every scale.
const LEFT_AFTER_THE_CURSOR: usize = 5;

/// The cursor that leaves [`LEFT_AFTER_THE_CURSOR`] of the `admitted` gate
/// documents `params` selects, each holding `per_document` findings: reached
/// by first batches and continuations sized to end exactly at a document,
/// each at most [`MAX_PAGE`] findings. So every admitted document but the
/// last few stands before it, and that prefix grows with the vault wherever
/// the admitted documents do.
fn cursor_leaving_the_last(
    gated: &Gated,
    params: &norn_wire::RepairParams,
    admitted: usize,
    per_document: usize,
) -> norn_wire::Cursor {
    let mut to_pass = admitted - LEFT_AFTER_THE_CURSOR;
    let mut after: Option<norn_wire::Cursor> = None;
    while to_pass > 0 {
        let documents = to_pass.min(MAX_PAGE / per_document);
        let mut hop = params
            .clone()
            .with_limit(u32::try_from(documents * per_document).expect("a hop fits a limit"));
        if let Some(cursor) = after.take() {
            hop = hop.with_after(cursor);
        }
        let (_, passed) = gated.repair(hop);
        assert_eq!(
            passed.skipped.len()
                + passed
                    .citations
                    .iter()
                    .map(|citation| citation.findings.len())
                    .sum::<usize>(),
            documents * per_document,
            "a hop toward the cursor plans whole documents"
        );
        after = Some(*passed.cursor.expect("a hop leaves the documents after it"));
        to_pass -= documents;
    }
    after.expect("the cursor passes at least one document")
}

/// What a continuation of one narrowing cost, how many findings it planned,
/// and the bytes of the skipped findings' decision data its provenance
/// carries.
struct ContinuationReading {
    narrowing: &'static str,
    counters: CounterSnapshot,
    planned: usize,
    annotation_bytes: usize,
}

/// Attach `profile` under `configuration` and read the continuation of every
/// rule narrowing, each after a real cursor that leaves only the last
/// [`LEFT_AFTER_THE_CURSOR`] documents it admits.
fn read_the_continuations(
    label: &str,
    profile: &norn_fixtures::Profile,
    configuration: Continuation,
) -> Vec<ContinuationReading> {
    let gated = Gated::attach(label, profile, configuration.gate);
    // A repair cursor names a path, and the query it comes from. One that records
    // no query continues any, so every narrowing, admitting every gate document,
    // continues from the one cursor.
    let minted = cursor_leaving_the_last(
        &gated,
        &gated
            .params()
            .with_rule(GATE_RULE)
            .with_predicates([Predicate::path(format!("{GATE_FOLDER}/**"))]),
        gates(profile),
        configuration.gate.findings(),
    );
    let cursor = norn_wire::Cursor::new(minted.snapshot().clone(), minted.key().clone());
    rule_narrowings(&gated)
        .into_iter()
        .map(|narrowing| {
            let cursor = cursor.clone();
            let name = narrowing.name;
            let params = narrowing.params.with_limit(configuration.limit);
            let (counters, continued) = gated.repair(params.with_after(cursor));
            let fixed: usize = continued
                .citations
                .iter()
                .map(|citation| citation.findings.len())
                .sum();
            let planned = continued.skipped.len() + fixed;
            assert_eq!(continued.remaining, None, "a continuation counts none");
            if narrowing.by_the_roots_fold && !gated.folds_case() {
                // A root that tells spellings apart: the part admits nothing.
                assert_eq!(planned, 0, "`{name}` admits nothing where spellings differ");
                assert!(continued.cursor.is_none(), "`{name}` admits nothing");
            } else {
                assert_eq!(
                    (continued.skipped.len(), fixed, counters.get("operations")),
                    (
                        CONTINUATION_SKIPPED,
                        configuration.documents,
                        configuration.documents as u64
                    ),
                    "the continuation of `{name}` skips its documents' breaches and fixes each \
                     document's synonym"
                );
                assert!(
                    continued.cursor.is_some(),
                    "the continuation of `{name}` leaves documents after it"
                );
            }
            ContinuationReading {
                narrowing: name,
                counters,
                planned,
                annotation_bytes: serde_json::to_string(&continued.skipped)
                    .expect("the skipped findings serialize")
                    .len(),
            }
        })
        .collect()
}

/// **A repair's continuation costs the batch, not the vault (NORN-376).**
/// `Host::repair` in a preview with `after` set to a real cursor, over
/// `ambiguous` (300 documents) and `realistic` (2000), each with a tenth of
/// its documents planted as gate documents, runs the same statements, rows,
/// VM steps, document opens and holds at both sizes: the batch is six skipped
/// findings and a synonym's fix in each of the same three or one documents
/// either way, so the fix is planned, composed and judged inside the measured
/// continuation; no link is in its neighbourhood (no judgment is run), and
/// the same
/// [`LEFT_AFTER_THE_CURSOR`] admitted documents stand after the cursor.
///
/// **The cursor is deep**: every gate document but the last five stands
/// before it, 25 over `ambiguous` and 195 over `realistic`, so a continuation
/// that re-read the selection from its first document, or stepped through
/// what precedes its cursor, costs the larger vault more. **Every narrowing
/// admits every gate document**, a document part's included — each gate
/// document carries the tag and the field it names — so the documents a part
/// matches grow with the vault, and a continuation that paid for them, as
/// one driven by the documents a part matched did before NORN-390, fails.
/// The pair is held for the gate rule combined with each of a kind, a
/// severity, a path part in either case, a field equality and a tag, at the
/// three [`CONTINUATIONS`]: the base, F_d raised with the annotation bytes
/// held, and the annotation bytes raised with F_d held. The bytes are the
/// serialized skipped findings, which the bar reads off the plan so a
/// configuration that did not vary what it names fails.
///
/// The harness runs the host's one path-order root, as its sibling bars do;
/// `a_continuation_costs_the_batch_not_the_vault_at_a_deep_cursor` and
/// `a_continuation_a_document_part_drives_costs_its_batch_not_the_matched_set`
/// in the store suite hold the same narrowings over both.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_repair_continuation_costs_the_same_at_both_scales_for_every_rule_narrowing() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");

    let mut failures = Vec::new();
    let mut bytes = Vec::new();
    for configuration in CONTINUATIONS {
        let at_small = read_the_continuations(
            &format!(
                "counter-gate-continued-{}-ambiguous",
                configuration.name.replace(' ', "-")
            ),
            &small,
            configuration,
        );
        let at_large = read_the_continuations(
            &format!(
                "counter-gate-continued-{}-realistic",
                configuration.name.replace(' ', "-")
            ),
            &large,
            configuration,
        );
        for (at_small, at_large) in at_small.into_iter().zip(at_large) {
            let heading = format!(
                "a repair continuation by rule and {}, {}",
                at_small.narrowing, configuration.name
            );
            record_the_counters(&heading, &at_large.counters);
            failures.extend(
                SizeIndependencePair::new(
                    &heading,
                    ScaleObservation::new(&small, at_small.counters),
                    ScaleObservation::new(&large, at_large.counters),
                )
                .violations(),
            );
            if at_small.planned != at_large.planned {
                failures.push(format!(
                    "{heading}: planned {} findings at the small size and {} at the large",
                    at_small.planned, at_large.planned
                ));
            }
            // The same documents at both sizes, so the block differs only by
            // the digits of the finding identities.
            if at_small
                .annotation_bytes
                .abs_diff(at_large.annotation_bytes)
                > at_small.annotation_bytes / 50
            {
                failures.push(format!(
                    "{heading}: the annotation held {} bytes at the small size and {} at the large",
                    at_small.annotation_bytes, at_large.annotation_bytes
                ));
            }
            bytes.push((configuration.name, at_small.annotation_bytes));
        }
    }
    let of = |name: &str| {
        bytes
            .iter()
            .find(|(at, _)| *at == name)
            .expect("a configuration")
            .1
    };
    let base = of("base");
    if of("F_d raised").abs_diff(base) > base / 20 {
        failures.push(format!(
            "raising F_d moved the annotation from {base} bytes to {}, and it is to hold",
            of("F_d raised")
        ));
    }
    // Each skipped finding carries its whole value, beside what it is about,
    // which the raise leaves as it was.
    let [held, _, raised] = CONTINUATIONS.map(|configuration| configuration.gate.value_bytes);
    let grown = CONTINUATION_SKIPPED * (raised - held);
    if of("annotation bytes raised") < base + grown {
        failures.push(format!(
            "raising the annotation bytes moved it from {base} bytes to {}, and it is to grow \
             by {grown}",
            of("annotation bytes raised")
        ));
    }
    assert!(
        failures.is_empty(),
        "the repair continuation failed the lane:\n{}",
        failures.join("\n")
    );
}

/// One rule routing the route bar's subject into `aaa-route/placed/`.
const ROUTE_SCHEMA: &str = "version: 1\nrules:\n  routed:\n    match: {frontmatter: {type: aaa-routed}}\n    allowed_paths: {paths: ['aaa-route/placed/**'], route: 'aaa-route/placed/'}\n";

/// The same bar with a route reading two fields of its subject and naming the
/// file.
const FIELD_ROUTE_SCHEMA: &str = "version: 1\nrules:\n  routed:\n    match: {frontmatter: {type: aaa-routed}}\n    allowed_paths: {paths: ['aaa-route/placed/**'], route: 'aaa-route/placed/{{frontmatter.area}}/{{frontmatter.name | slug}}.md'}\n";

/// Where the route bar's misplaced document stands, and how its in-links
/// spell it.
const ROUTED_AT: &str = "aaa-route/loose/aaa-route-subject";

/// Attach `profile` with one misplaced document and `links` holders each
/// linking it by path, and preview the repair of the document's misplacement
/// through the host.
fn one_route(label: &str, profile: &norn_fixtures::Profile, links: usize) -> CounterSnapshot {
    one_route_by(ROUTE_SCHEMA, label, profile, links)
}

/// [`one_route`] under `schema`.
fn one_route_by(
    schema: &str,
    label: &str,
    profile: &norn_fixtures::Profile,
    links: usize,
) -> CounterSnapshot {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    std::fs::write(vault.path().join(".norn/schema.yaml"), schema).expect("the schema");
    let write = |path: String, text: String| {
        let at = vault.path().join(path);
        std::fs::create_dir_all(at.parent().expect("a planted document's folder"))
            .expect("creating a planted document's folder");
        std::fs::write(at, text).expect("writing a planted document");
    };
    write(
        format!("{ROUTED_AT}.md"),
        "---\ntype: aaa-routed\narea: rail\nname: Placed Subject\n---\n# Subject\n".to_string(),
    );
    for at in 0..links {
        write(
            format!("aaa-route/holders/h{at:04}.md"),
            format!("See [[{ROUTED_AT}]].\n"),
        );
    }
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let params = norn_wire::RepairParams::new(
        VaultAddress::name(vault.name().clone()),
        norn_wire::ApplyMode::Preview,
    )
    .with_kinds([norn_wire::FindingKind::Misplaced])
    .with_predicates([Predicate::path("aaa-route/**")]);
    let (counters, provenance) = repair_reading(&host, params);
    assert_eq!(
        provenance.citations.len(),
        1,
        "the subject's misplacement is the one finding the repair fixes: {provenance:?}"
    );
    counters
}

/// How many holders link the routed document in the route bar: `ROUTE_LINKS`
/// is L, and the bar also reads half and twice that.
const ROUTE_LINKS: usize = 10;

/// **A route's cascade is priced by the links it touches, through
/// `Host::repair` (NORN-376).** A repair whose batch routes one misplaced
/// document with L in-links previews a move and a rewrite for each of them.
///
/// **Held across the vault:** with L = 10, every counter the repair's read
/// account and read window count is the same over `ambiguous` (300
/// documents) and `realistic` (2000): the batch read's statements, rows and
/// steps; the five link judgments' `judgments`, `links_evaluated`,
/// `keys_resolved`, `head_rows`, statements, VM steps and full scans; the
/// planning hold's statements and steps; the documents opened and the
/// targets read. Planted paths sort ahead of the generated tree, so at both
/// sizes another document's links are derived after the holders'. Where the
/// holders sort last instead, as under `zz-route/`, each judgment's one
/// `KeyLinks` statement takes one VM step fewer over a tree that derives no
/// link after them: its `LEFT JOIN link_keys` probe of `link_keys_link` at the
/// last holder's link, the greatest link id, runs off the end of the index
/// instead of reading the next link's first key and stopping there. That is
/// one step per statement whatever the vault and the links: at L = 10 and at
/// L = 20, `realistic` and `soak` (6000 documents), whose
/// `über-notiz-1311.md` sorts after `zz-route/`, read five judgment steps more
/// than `small` (120 documents) and `ambiguous`; one row added to
/// `link_keys_link` past the holder's link in the `ambiguous` store takes the
/// statement one step further. `aaa-route/` reads the same judgment steps at
/// all three of `small`, `ambiguous` and `realistic`.
///
/// **Linear in L, not the vault:** over `realistic`, at L / 2, L and 2L, every
/// counter's growth from L to 2L is twice its growth from L / 2 to L. The
/// links add `links_evaluated` (6 each: the holder's link spells three
/// segments, so the suffix floor leaves the destination's whole path as its
/// one candidate), `rewrites_planned` (1), `document_opens`
/// (2: once to plan the holder and once to judge the plan), `target_reads` (1),
/// `stats`, the judgment and hold VM steps (250 each in the judgments), and
/// leave `judgments`, `keys_resolved`, `head_rows`, the statements run and
/// every batch counter where they were.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_routes_cascade_costs_the_links_it_touches_and_not_the_vault_through_a_repair() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");
    let links = ROUTE_LINKS as u64;

    let at_small = one_route("counter-gate-route-ambiguous", &small, ROUTE_LINKS);
    let halved = one_route("counter-gate-route-half", &large, ROUTE_LINKS / 2);
    let at_large = one_route("counter-gate-route-realistic", &large, ROUTE_LINKS);
    let doubled = one_route("counter-gate-route-double", &large, ROUTE_LINKS * 2);

    let mut failures = Vec::new();
    for (profile, counters, links) in [
        (&small, &at_small, links),
        (&large, &at_large, links),
        (&large, &doubled, 2 * links),
    ] {
        record_the_counters(
            &format!(
                "a repair routing a document of {links} in-links over `{}`",
                profile.name
            ),
            counters,
        );
        for (name, expected) in [
            ("operations", 1),
            ("rewrites_planned", links),
            ("document_opens", 2 * links + 2),
            ("target_reads", links + 1),
            ("links_evaluated", 6 * links),
            ("judgments", 5),
            ("judgment_full_scan_steps", 0),
            ("full_scan_steps", 0),
        ] {
            if counters.get(name) != expected {
                failures.push(format!(
                    "routing a document of {links} in-links over `{}` read {} on `{name}`, and \
                     its links name {expected}: {counters:?}",
                    profile.name,
                    counters.get(name)
                ));
            }
        }
    }
    failures.extend(
        SizeIndependencePair::new(
            "a repair routing a document of ten in-links",
            ScaleObservation::new(&small, at_small),
            ScaleObservation::new(&large, at_large.clone()),
        )
        .violations(),
    );
    let mut grown = Vec::new();
    for name in at_large.names() {
        let (up, before) = (
            doubled.get(name).abs_diff(at_large.get(name)),
            at_large.get(name).abs_diff(halved.get(name)),
        );
        if up != 2 * before {
            failures.push(format!(
                "`{name}` read {} at {} links, {} at {} and {} at {}, and is not linear in the links",
                halved.get(name),
                ROUTE_LINKS / 2,
                at_large.get(name),
                ROUTE_LINKS,
                doubled.get(name),
                ROUTE_LINKS * 2
            ));
        }
        if up > 0 {
            grown.push(name);
        }
    }
    for name in [
        "links_evaluated",
        "rewrites_planned",
        "document_opens",
        "target_reads",
        "judgment_vm_steps",
    ] {
        if !grown.contains(&name) {
            failures.push(format!("`{name}` did not grow with the links"));
        }
    }
    for name in [
        "judgments",
        "keys_resolved",
        "head_rows",
        "judgment_statements",
        "validate_vm_steps",
        "validate_statements",
    ] {
        if grown.contains(&name) {
            failures.push(format!(
                "`{name}` grew with the links, and is to stay where it was"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "the route's cascade failed the lane:\n{}",
        failures.join("\n")
    );
}

/// **A route by fields that renames its document costs the links it touches,
/// and not the vault**: over `ambiguous` (300 documents) and `realistic` (2000)
/// every counter is the same, and the links rewritten and documents opened are
/// those a folder route of the same document reads.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_route_by_fields_costs_what_a_folder_route_does_at_every_vault_size() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");
    let by_fields = |label, profile| one_route_by(FIELD_ROUTE_SCHEMA, label, profile, ROUTE_LINKS);
    let at_small = by_fields("counter-gate-field-route-ambiguous", &small);
    let at_large = by_fields("counter-gate-field-route-realistic", &large);
    let links = ROUTE_LINKS as u64;
    let mut failures = Vec::new();
    for (name, expected) in [
        ("operations", 1),
        ("rewrites_planned", links),
        ("document_opens", 2 * links + 2),
        ("target_reads", links + 1),
        ("judgments", 5),
        ("judgment_full_scan_steps", 0),
        ("full_scan_steps", 0),
    ] {
        if at_large.get(name) != expected {
            failures.push(format!(
                "`{name}` read {}, not {expected}",
                at_large.get(name)
            ));
        }
    }
    record_the_counters("a repair routing a document by its fields", &at_large);
    failures.extend(
        SizeIndependencePair::new(
            "a repair routing a document by its fields",
            ScaleObservation::new(&small, at_small),
            ScaleObservation::new(&large, at_large),
        )
        .violations(),
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The directory the planted documents sit in, beside the generated tree.
///
/// Every planted stem opens `cg-`, which no stem the generator draws does, so
/// no generated link names a planted document and no planted class holds a
/// generated one.
const PLANTED: &str = "counter-gate";

/// The word the neighborhood's search reads: carried by the lodestar and its
/// three linkers, and by no other document.
const NEIGHBORHOOD_WORD: &str = "counterquill";

/// The word every crowd document carries, and no other document does.
const CROWD_WORD: &str = "countercrowd";

/// The planted neighborhood, the same at every scale: a lodestar with two
/// links and three backlinks, a hub the crowd links to, a pointer holding a
/// link to the crowd's stem, and one document whose frontmatter never closes.
/// Every path is under `counter-gate/fixed/`.
const NEIGHBORHOOD: &[(&str, &str)] = &[
    (
        "cg-lodestar.md",
        "---\ntitle: Lodestar\ntype: note\ncreated: 2026-01-01T00:00:00Z\ntags: [gate]\n---\n\n\
         # Lodestar\n\nThe counterquill lodestar. ^anchor\n\n## Bearings\n\n\
         See [[cg-linker-one]] and [[cg-linker-two]].\n",
    ),
    (
        "cg-linker-one.md",
        "---\ntitle: Linker One\ntype: note\ncreated: 2026-01-02T00:00:00Z\n---\n\n\
         One counterquill points at [[cg-lodestar]].\n",
    ),
    (
        "cg-linker-two.md",
        "---\ntitle: Linker Two\ntype: task\ncreated: 2026-01-03T00:00:00Z\n---\n\n\
         Two counterquill points at [[cg-lodestar]].\n",
    ),
    (
        "cg-linker-three.md",
        "---\ntitle: Linker Three\ntype: task\ncreated: 2026-01-04T00:00:00Z\n---\n\n\
         Three counterquill points at [[cg-lodestar]].\n",
    ),
    (
        "cg-hub.md",
        "---\ntitle: Hub\ntype: note\ncreated: 2026-01-05T00:00:00Z\n---\n\n\
         The crowd links here.\n",
    ),
    (
        "cg-pointer.md",
        "---\ntitle: Pointer\ntype: note\ncreated: 2026-01-06T00:00:00Z\n---\n\n\
         A link naming the crowd's stem: [[cg-twin]].\n",
    ),
    (
        "cg-unclosed.md",
        "---\ncreated: 2026-01-07T00:00:00Z\nthe frontmatter never closes\n",
    ),
];

/// How many crowd documents stand beside `profile`'s tree, and as many whose
/// frontmatter never closes: a tenth of its documents, so the crowd grows
/// with the vault.
fn crowd(profile: &norn_fixtures::Profile) -> usize {
    profile.docs / 10
}

/// Write the planted documents into `vault`'s tree before anything attaches
/// it, and hand back how many were written.
///
/// **The neighborhood is what each shape reads, and it is the same at every
/// scale**, so a shape whose work follows what it reads counts the same over
/// both trees. **The crowd is what each control reads, and it grows with the
/// vault**: each crowd document stands in a directory of its own under one
/// stem, `cg-twin`, so the class that stem names is the crowd; each carries a
/// key of its own, the crowd's word, and a link to `cg-hub`. Beside it stand
/// as many documents whose frontmatter never closes, each a finding.
fn plant(vault: &attach::Vault, profile: &norn_fixtures::Profile) -> usize {
    let mut written = 0;
    let mut write = |path: String, text: &str| {
        let at = vault.path().join(path);
        std::fs::create_dir_all(at.parent().expect("a planted document's folder"))
            .expect("creating a planted document's folder");
        std::fs::write(at, text).expect("writing a planted document");
        written += 1;
    };
    for (path, text) in NEIGHBORHOOD {
        write(format!("{PLANTED}/fixed/{path}"), text);
    }
    for at in 0..crowd(profile) {
        write(
            format!("{PLANTED}/crowd/{at:04}/cg-twin.md"),
            &format!(
                "---\ntype: crowd\ncreated: 2026-02-01T00:00:00Z\nzz-cg-{at:04}: x\n---\n\n\
                 {CROWD_WORD} reaches [[cg-hub]].\n"
            ),
        );
        write(
            format!("{PLANTED}/broken/cg-broken-{at:04}.md"),
            "---\ncreated: 2026-02-01T00:00:00Z\nthe frontmatter never closes\n",
        );
    }
    written
}

/// What a read shape reads through: the live host, the vault it serves, and
/// the declaration the vault's store pins.
struct Reader<'a> {
    host: &'a attach::ServingHost,
    name: VaultName,
    declared: ContentModel,
}

impl Reader<'_> {
    fn vault(&self) -> VaultAddress {
        VaultAddress::name(self.name.clone())
    }

    fn target(text: &str) -> ResolutionTarget {
        ResolutionTarget::new(text).expect("a planted target")
    }
}

/// One read shape the lane holds, and the control that shows its pair can
/// fail.
struct ReadShape {
    /// The shape: the acceptance contract's name for it where the contract
    /// names it, and the verb's where it does not.
    name: &'static str,
    /// The bounded form: the verb as a client asks it, and what it read.
    bounded: fn(&Reader<'_>) -> CounterSnapshot,
    /// The counts of the bounded form's work that must read above zero.
    working: &'static [&'static str],
    /// The statements the bounded form runs on its snapshot, the
    /// establishing statement included, at every scale.
    statements: u64,
    /// The control: the same verb over what the crowd grows.
    control: fn(&Reader<'_>) -> CounterSnapshot,
    /// The counts the control must grow across the pair: each reads more at
    /// the larger scale.
    grows: &'static [&'static str],
}

/// The shapes [`every_read_shape_costs_the_same_at_both_scales_and_reads_no_vault_document`]
/// holds, beside the find its siblings hold.
const READ_SHAPES: &[ReadShape] = &[
    ReadShape {
        name: "count-by-field",
        bounded: |reader| count(reader, [Predicate::path(format!("{PLANTED}/fixed/**"))]),
        working: &["count_statements", "count_tallies_read", "count_vm_steps"],
        statements: 5,
        control: |reader| count(reader, []),
        grows: &["count_full_scan_steps", "vm_steps"],
    },
    ReadShape {
        name: "count summary",
        bounded: |reader| count_summary(reader, [Predicate::path(format!("{PLANTED}/fixed/**"))]),
        working: &["count_statements", "count_tallies_read", "count_vm_steps"],
        statements: 6,
        control: |reader| count_summary(reader, []),
        grows: &["count_full_scan_steps", "vm_steps"],
    },
    ReadShape {
        name: "suffix / stem resolve",
        bounded: get_the_lodestar,
        working: &["get_statements", "get_vm_steps"],
        statements: 10,
        control: get_the_crowds_stem,
        grows: &["get_vm_steps", "vm_steps"],
    },
    ReadShape {
        name: "links page",
        bounded: |reader| links_page(reader, "cg-lodestar", 2),
        working: &["get_statements", "get_vm_steps"],
        statements: 5,
        control: |reader| links_page(reader, "cg-pointer", 1),
        grows: &["get_vm_steps", "vm_steps"],
    },
    ReadShape {
        name: "links-to",
        bounded: |reader| backlinks(reader, "cg-lodestar", Some(3)),
        working: &[
            "find_statements",
            "find_documents_hydrated",
            "find_page_vm_steps",
        ],
        // A links-to part keeps its documents in no page's order, so the page
        // asks whether the part keeps few enough to drive from (NORN-390); its
        // three backlinks are no more than the page reads, so that first count
        // answers and the page reads no span of the vault (NORN-393).
        statements: 5,
        control: |reader| backlinks(reader, "cg-hub", None),
        grows: &["find_page_vm_steps", "vm_steps"],
    },
    ReadShape {
        name: "findings-for-path",
        bounded: |reader| {
            validate_summary(reader, [Predicate::path(format!("{PLANTED}/fixed/**"))])
        },
        working: &[
            "validate_statements",
            "validate_rows_read",
            "validate_vm_steps",
        ],
        // Establish the snapshot, which reads the schema pin too, tally the
        // findings and check for an error on the first request for this
        // selection.
        statements: 3,
        control: |reader| validate_summary(reader, []),
        grows: &["validate_vm_steps", "vm_steps"],
    },
    ReadShape {
        name: "full-text match",
        bounded: |reader| lexical_search(reader, NEIGHBORHOOD_WORD, Some(4)),
        working: &[
            "search_statements",
            "search_documents_hydrated",
            "search_page_vm_steps",
        ],
        statements: 3,
        control: |reader| lexical_search(reader, CROWD_WORD, None),
        grows: &["search_page_vm_steps", "vm_steps"],
    },
    ReadShape {
        name: "describe",
        bounded: |reader| observed_fields(reader, 2),
        working: &[
            "describe_statements",
            "describe_facets_read",
            "describe_vm_steps",
        ],
        statements: 2,
        control: |reader| {
            observed_fields(
                reader,
                u32::try_from(MAX_PAGE).expect("a page bound fits a wire limit"),
            )
        },
        grows: &["describe_facets_read", "vm_steps"],
    },
];

/// The snapshot's counts every shape's bounded form must read above zero,
/// beside the counts of its builder's work its shape names: the statements
/// it ran and the steps SQLite took stepping them.
const SNAPSHOT_WORKING: &[&str] = &["statements_executed", "vm_steps"];

/// What a shape's answer cost: the builder's work, then the snapshot's.
fn cost(
    work: impl Iterator<Item = (&'static str, u64)>,
    snapshot: &SnapshotCounters,
) -> CounterSnapshot {
    work.chain(snapshot.readings()).collect()
}

/// A count of the documents `predicates` admits, grouped by `type`.
fn count(reader: &Reader<'_>, predicates: impl IntoIterator<Item = Predicate>) -> CounterSnapshot {
    let answered = reader
        .host
        .count(
            &CountParams::new(reader.vault())
                .with_by([GroupKey::field("type")])
                .with_predicates(predicates),
        )
        .unwrap_or_else(|refusal| panic!("a count was refused: {refusal:?}"));
    let page = answered.answer.report.page().expect("a page of tallies");
    assert!(
        answered.answer.is_complete() && !page.rows.is_empty(),
        "a count answered no tally, or could not apply its parts: {:?}",
        answered.answer
    );
    cost(answered.work.readings(), &answered.snapshot)
}

/// A summary of the documents `predicates` admits by `type` and by tag.
fn count_summary(
    reader: &Reader<'_>,
    predicates: impl IntoIterator<Item = Predicate>,
) -> CounterSnapshot {
    let answered = reader
        .host
        .count(
            &CountParams::new(reader.vault())
                .with_by([GroupKey::field("type"), GroupKey::tag()])
                .with_predicates(predicates)
                .summarized(),
        )
        .unwrap_or_else(|refusal| panic!("a count summary was refused: {refusal:?}"));
    let summary = answered.answer.report.summary().expect("a summary");
    assert!(
        answered.answer.is_complete() && summary.total > 0 && !summary.keys[0].groups.is_empty(),
        "a count summary counted nothing, or could not apply its parts: {:?}",
        answered.answer
    );
    cost(answered.work.readings(), &answered.snapshot)
}

/// The whole record of the lodestar, named by its bare stem.
fn get_the_lodestar(reader: &Reader<'_>) -> CounterSnapshot {
    let answered = reader
        .host
        .get(&GetParams::new(
            reader.vault(),
            Reader::target("cg-lodestar"),
        ))
        .unwrap_or_else(|refusal| panic!("a get of the lodestar was refused: {refusal:?}"));
    let GetReport::Record { document, .. } = &answered.answer.report else {
        panic!("a get with no anchor answered {:?}", answered.answer.report);
    };
    assert_eq!(
        document.path.as_str(),
        format!("{PLANTED}/fixed/cg-lodestar.md"),
        "the lodestar's stem resolved to another document"
    );
    cost(answered.work.readings(), &answered.snapshot)
}

/// What a get of the crowd's stem ran before it was refused as ambiguous,
/// read off the statements its plans ran on a live hold's snapshot: a refusal
/// answers no work of its own.
fn get_the_crowds_stem(reader: &Reader<'_>) -> CounterSnapshot {
    let hold = reader
        .host
        .begin_read(&reader.name)
        .expect("a live attachment answers a read");
    let plans = hold
        .snapshot()
        .get_plans(
            &GetParams::new(reader.vault(), Reader::target("cg-twin")),
            &reader.declared,
            &NoText,
        )
        .unwrap_or_else(|refusal| panic!("a get of the crowd's stem was refused: {refusal:?}"));
    let mut work = CounterSnapshot::new();
    for plan in &plans {
        for (name, value) in plan.work.readings() {
            work.set(name, work.get(name) + value);
        }
    }
    for (name, value) in hold.snapshot().counters().readings() {
        work.set(name, value);
    }
    work
}

/// A get's text layer that is never asked: a get of a whole record cuts no
/// section and no block.
struct NoText;

impl norn_store::DocumentText for NoText {
    fn section(
        &self,
        _: &[norn_store::HeadingFact],
        _: &str,
        _: usize,
        _: &str,
    ) -> Option<norn_store::SectionAt> {
        unreachable!("a get of a whole record cuts no section")
    }

    fn sections(
        &self,
        _: &[norn_store::HeadingFact],
        _: &str,
        _: usize,
        _: &[String],
    ) -> Vec<norn_store::NamedSection> {
        unreachable!("a get of a whole record cuts no section")
    }

    fn blocks(&self, _: &str, _: usize, _: &[u64]) -> Vec<std::ops::Range<usize>> {
        unreachable!("a get of a whole record cuts no block")
    }
}

/// A get's page of the links the document `stem` names carries, which must
/// hold `links` of them.
fn links_page(reader: &Reader<'_>, stem: &str, links: usize) -> CounterSnapshot {
    let answered = reader
        .host
        .get(
            &GetParams::new(reader.vault(), Reader::target(stem))
                .with_collection(CollectionSelector::Links)
                .with_limit(FIND_LIMIT),
        )
        .unwrap_or_else(|refusal| panic!("a links page of `{stem}` was refused: {refusal:?}"));
    let GetReport::Collection {
        page: CollectionPage::Links { page, .. },
        ..
    } = &answered.answer.report
    else {
        panic!("a links page answered {:?}", answered.answer.report);
    };
    assert_eq!(
        attach::known(page).rows.len(),
        links,
        "`{stem}` carries other links: {page:?}"
    );
    cost(answered.work.readings(), &answered.snapshot)
}

/// A page of the documents linking to `stem`, each carrying its fields, which
/// must hold `backlinks` of them where it names a number.
fn backlinks(reader: &Reader<'_>, stem: &str, backlinks: Option<usize>) -> CounterSnapshot {
    let answered = reader
        .host
        .find(
            &FindParams::new(reader.vault())
                .with_predicates([Predicate::links_to(Reader::target(stem))])
                .with_columns([Column::fields()])
                .with_limit(FIND_LIMIT),
        )
        .unwrap_or_else(|refusal| panic!("the backlinks of `{stem}` were refused: {refusal:?}"));
    assert!(
        answered.answer.is_complete(),
        "the backlinks of `{stem}` could not apply {:?}",
        answered.answer.unsatisfied
    );
    if let Some(backlinks) = backlinks {
        assert_eq!(
            answered.answer.report.page.rows.len(),
            backlinks,
            "`{stem}` has other backlinks"
        );
    }
    cost(answered.work.readings(), &answered.snapshot)
}

/// A summary of the findings standing over the documents `predicates`
/// admits.
fn validate_summary(
    reader: &Reader<'_>,
    predicates: impl IntoIterator<Item = Predicate>,
) -> CounterSnapshot {
    let answered = reader
        .host
        .validate(
            &ValidateParams::new(reader.vault())
                .with_predicates(predicates)
                .summarized(),
        )
        .unwrap_or_else(|refusal| panic!("a validate was refused: {refusal:?}"));
    let ValidateReport::Summary { by_kind, .. } = &answered.answer.report else {
        panic!("a summary answered {:?}", answered.answer.report);
    };
    assert!(
        by_kind.iter().any(|tally| tally.count > 0),
        "a summary over the planted findings tallied none"
    );
    assert_eq!(
        answered.answer.report.has_errors(),
        by_kind
            .iter()
            .any(|row| row.severity == norn_wire::Severity::Error),
        "the error verdict must agree with the summary on the same snapshot"
    );
    cost(answered.work.readings(), &answered.snapshot)
}

/// A page of the lexical rung's hits for `word`, each carrying its document's
/// fields, which must hold `hits` of them where it names a number.
fn lexical_search(reader: &Reader<'_>, word: &str, hits: Option<usize>) -> CounterSnapshot {
    let answered = reader
        .host
        .search(
            &SearchParams::new(reader.vault(), word)
                .with_rungs(RungSelection::exactly(RungSet::lexical()))
                .with_columns([Column::fields()])
                .with_limit(FIND_LIMIT),
        )
        .unwrap_or_else(|refusal| panic!("a search for `{word}` was refused: {refusal:?}"));
    if let Some(hits) = hits {
        assert_eq!(
            answered.answer.report.page.rows.len(),
            hits,
            "`{word}` matched other documents"
        );
    }
    let searched = &answered.work;
    let lexical = searched
        .lexical
        .expect("a lexical search ran the lexical rung");
    assert!(
        searched.vector.is_none(),
        "a lexical search ran the vector rung"
    );
    // The search's own counts are the vector rung's and its restriction's,
    // which a lexical search runs none of: they are in the pair so that a
    // lexical path that starts spending them is read.
    let own = [
        ("search_candidate_pages", searched.candidate_pages),
        ("search_candidates", searched.candidates),
        ("search_margin", searched.margin),
        ("search_paths_checked", searched.paths_checked),
    ];
    cost(lexical.readings().chain(own), &answered.snapshot)
}

/// A page of `limit` observed fields.
fn observed_fields(reader: &Reader<'_>, limit: u32) -> CounterSnapshot {
    let answered = reader
        .host
        .describe(
            &DescribeParams::new(reader.vault())
                .with_facets([FacetKind::ObservedField])
                .with_limit(limit),
        )
        .unwrap_or_else(|refusal| panic!("a describe was refused: {refusal:?}"));
    assert!(
        !answered.answer.report.rows.is_empty(),
        "a describe answered no observed field"
    );
    cost(answered.work.readings(), &answered.snapshot)
}

/// One shape's readings at one scale: its bounded form's and its control's.
struct ShapeReading {
    bounded: CounterSnapshot,
    control: CounterSnapshot,
}

/// Every shape's readings at one scale, and how many documents the
/// attachment derived there.
struct ScaleReading {
    documents: usize,
    shapes: Vec<ShapeReading>,
}

/// Attach `profile` with the planted documents beside it under a live host,
/// and read every [`READ_SHAPES`] shape through it.
///
/// Each bounded form runs inside a read window of its own and two readings
/// of the host's account of its own, and a count either moves is a failure
/// naming the shape and the scale. The two instruments' controls run after
/// the shapes, under the same attachment.
fn read_every_shape(
    label: &str,
    profile: &norn_fixtures::Profile,
    failures: &mut Vec<String>,
) -> ScaleReading {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    let planted = plant(&vault, profile);
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let mut store = vault.store();
    let derived = attach::derived_documents(&mut store);
    assert_eq!(
        derived,
        profile.docs + planted,
        "`{}` emits {} documents and {planted} were planted beside them, and the attachment \
         derived {derived}",
        profile.name,
        profile.docs
    );
    let reader = Reader {
        host: &host,
        name: vault.name().clone(),
        declared: the_pinned_declaration(&mut store),
    };

    let mut readings = Vec::new();
    for shape in READ_SHAPES {
        let before = vault_work(&host);
        let window = ReadWindow::open();
        let bounded = (shape.bounded)(&reader);
        let on_this_thread = thread_reads(window.finish());
        let off_the_vault = before
            .delta(&vault_work(&host))
            .expect("two readings of one account");
        for (what, moved) in [
            ("read through norn-fs on its own thread", &on_this_thread),
            ("moved the host's account", &off_the_vault),
        ] {
            record_the_counters(
                &format!("`{}` over `{}`, what it {what}", shape.name, profile.name),
                moved,
            );
            let nonzero = moved.nonzero();
            if !nonzero.is_empty() {
                failures.push(format!(
                    "`{}` over `{}` {what}: {nonzero:?}",
                    shape.name, profile.name
                ));
            }
        }
        let control = (shape.control)(&reader);
        readings.push(ShapeReading { bounded, control });
    }

    assert_eq!(
        host.state(vault.name()),
        Ok(TrustState::Ready),
        "the shapes were meant to read a live attachment, and the entry is not ready"
    );
    the_thread_tally_moves(&vault, &format!("{PLANTED}/fixed/cg-lodestar.md"));
    the_hosts_account_moves(&host, &vault);
    ScaleReading {
        documents: derived,
        shapes: readings,
    }
}

/// Generate `profile`'s tree in a sandbox of its own, attach it, and hand back
/// the pair.
///
/// The sandbox comes back with the vault because it is what removes the tree:
/// the derived store the bars read sits inside it, and dropping it takes both.
///
/// The host is attached and dropped inside this call, so what the bars read is
/// what an attachment left behind rather than a host still working. The demand
/// that made it ready goes with it — the host is what an attachment belongs to,
/// and this one is gone before a bar reads anything.
fn attached(label: &str, profile: &str) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile);
    {
        let host = vault.host();
        attach::attach_and_wait(&host, vault.name());
    }
    (sandbox, vault)
}

/// **A bar is only a statement about an attachment that happened.** The store
/// holds one derived document per document the profile emits.
///
/// The count comes off the profile rather than a number written here, so a
/// profile that grows moves the expectation with it; what this forbids is an
/// attach that converged over a fraction of the tree and left bars reading a
/// vault nobody walked.
fn assert_the_attachment_derived_the_profile(store: &mut Store, profile: &norn_fixtures::Profile) {
    let derived = attach::derived_documents(store);
    assert_eq!(
        derived, profile.docs,
        "`{}` emits {} documents and the attachment derived {derived}",
        profile.name, profile.docs
    );
}

/// **The probe's stem is the probe's alone.** No document the attachment
/// derived carries it.
///
/// What a bounded write costs includes the findings maintenance it implies, and
/// that is keyed by ambiguity class — the document stem. A generated document
/// sharing the probe's stem would put the probe in a populated class at one
/// scale and an empty one at the other, and the pair would read a violation
/// that is the word list's rather than the store's. Asserting it here is what
/// makes a future word-list edit fail saying so.
fn assert_the_probes_stem_is_the_probes_alone(store: &mut Store) {
    let probe = DocumentPath::new(PROBE_PATH).expect("a document path");
    let mut sharing = Vec::new();
    attach::for_each_derived_path(store, |path| {
        if path.stem() == probe.stem() {
            sharing.push(path.as_str().to_string());
        }
    });
    assert!(
        sharing.is_empty(),
        "the probe writes `{PROBE_PATH}`, whose stem `{}` decides the ambiguity class the write \
         maintains, and the attachment derived documents sharing it: {sharing:?}",
        probe.stem()
    );
}

/// One document the attachment derived, which is what the warm readers are
/// asked about.
fn a_derived_document(store: &mut Store) -> StoredDocument {
    let request = store.begin_request();
    let page = request
        .stored_documents_after_ordered(None, 1, StoredPathOrder::Sensitive)
        .expect("reading a page of derived documents");
    page.into_iter()
        .next()
        .expect("an attachment over a generated tree derives documents")
}

/// How many reads overlap on one entry in the read-concurrency workload, beside
/// the one read whose hold they overlap.
const OVERLAPPING_READS: u64 = 8;

/// Whether the read-concurrency workload overlaps its reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Overlap {
    /// One read holds the entry's connection while the others start, and lets
    /// it go only once every one of them is waiting for it.
    Held,
    /// The same reads, one after another: each ends before the next begins.
    Removed,
}

/// What one run of the read-concurrency workload read off the host's read
/// account, and what the reads' own snapshots reported.
#[derive(Clone, Copy, Debug)]
struct ConcurrencyReadings {
    /// The host's read account over the workload's window.
    window: norn_host::ReadsSince,
    /// The most statements any one acquisition ran under the gate, over the
    /// host's life. The host is the workload's own, so its life is the window.
    widest_statements_under_the_gate: u64,
    /// The most rounds of the entry gate any one acquisition took after its
    /// first, over the host's life.
    widest_gate_rounds_after_the_first: u64,
    /// What the establishments reported about themselves: the statements each
    /// served read's snapshot had run when its hold was handed over, summed.
    /// A snapshot counts its query work, so this is the establishing
    /// statement alone, one per read.
    established_statements: u64,
    /// Every statement SQLite began for the served reads, on the thread each
    /// read ran on, from before its acquisition to after its hold was dropped:
    /// its establishment, the count it ran on its snapshot, and the
    /// `ROLLBACK` that ended the snapshot.
    connection_statements: u64,
}

/// **The read-concurrency workload**, `overlapping reads on one entry`: one
/// read takes the entry's hold, [`OVERLAPPING_READS`] more start on threads of
/// their own, and each served read runs one count on its snapshot before it
/// ends.
///
/// Under [`Overlap::Held`] the first hold is let go only once the host's own
/// contention reading names every overlapping read as waiting. The reading
/// moves where an acquisition finds the connection taken and gives the gate
/// back, and the wait it then begins returns only with the connection, so a
/// reading of [`OVERLAPPING_READS`] with the hold still held is every one of
/// them contended, observed rather than slept for. The wait for it is bounded,
/// and a read that never contends exhausts it naming the reading it stopped at.
///
/// The count each read runs after its hold is handed over is outside the gate,
/// and so is the `ROLLBACK` that ends its snapshot, so for every read SQLite
/// runs more statements than the gate held: the reading of what ran under the
/// gate is told apart from what the connection ran, off the same count.
fn overlapping_reads(
    host: &attach::ServingHost,
    name: &VaultName,
    overlap: Overlap,
) -> ConcurrencyReadings {
    // This workload configures two connections. Warm both, then occupy the
    // spare outside the measured window so only actual capacity waits count.
    let warm = (0..2)
        .map(|_| host.begin_read(name).expect("warm reader capacity"))
        .collect::<Vec<_>>();
    drop(warm);
    let _occupied = match overlap {
        Overlap::Held => Some(host.begin_read(name).expect("occupy the spare slot")),
        Overlap::Removed => None,
    };
    let before = host.read_evidence();
    let run = norn_store::SnapshotReader::statements_run_on_this_thread;
    // Take a read's hold on the calling thread, reading SQLite's count of
    // that thread first.
    let acquire = |refused: &str| {
        let started = run();
        (started, host.begin_read(name).expect(refused))
    };
    // What a served read's snapshot reported when its hold was handed over,
    // and every statement SQLite began for the read on its thread once the
    // read's own statement ran and its hold was dropped. The hold is read on
    // the thread that acquired it.
    let read_once = |(started, hold): (u64, norn_host::ReadHold<norn_host::ProductionEntryOps>)| {
        let established = hold.snapshot().counters().statements_executed();
        hold.snapshot()
            .count(
                &CountParams::new(VaultAddress::name(name.clone())),
                hold.content_model(),
            )
            .expect("a count over the hold's own declaration");
        drop(hold);
        (established, run() - started)
    };
    let answered: Vec<(u64, u64)> = match overlap {
        Overlap::Removed => (0..=OVERLAPPING_READS)
            .map(|_| read_once(acquire("an attached vault answers a read")))
            .collect(),
        Overlap::Held => {
            let first = acquire("an attached vault answers a read");
            std::thread::scope(|scope| {
                let overlapping: Vec<_> = (0..OVERLAPPING_READS)
                    .map(|_| {
                        scope.spawn(|| {
                            read_once(acquire(
                                "a read waiting for the entry's connection was refused",
                            ))
                        })
                    })
                    .collect();
                wait_until(
                    "every overlapping read to be waiting for the entry's connection",
                    attach::state_budget(READS_CONTEND_LIMIT),
                    || match host.read_evidence().since(before).reader_waits {
                        waits if waits >= OVERLAPPING_READS => Observed::Met(()),
                        waits => Observed::pending(format!(
                            "{waits} of {OVERLAPPING_READS} reads are waiting"
                        )),
                    },
                )
                .unwrap_or_else(|failure| panic!("{failure}"));
                let mut answered = vec![read_once(first)];
                answered.extend(
                    overlapping
                        .into_iter()
                        .map(|read| read.join().expect("an overlapping read finished")),
                );
                answered
            })
        }
    };
    let life = host.read_evidence();
    ConcurrencyReadings {
        window: life.since(before),
        widest_statements_under_the_gate: life.widest_statements_under_the_gate,
        widest_gate_rounds_after_the_first: life.widest_gate_rounds_after_the_first,
        established_statements: answered.iter().map(|(established, _)| established).sum(),
        connection_statements: answered.iter().map(|(_, ran)| ran).sum(),
    }
}

/// How long the overlapping reads may take to reach the wait for the entry's
/// connection. A runaway bound: each one takes the gate once and finds the
/// connection taken.
const READS_CONTEND_LIMIT: Duration = Duration::from_secs(60);

/// What the read-concurrency bar finds wrong with one run of the workload, one
/// line per failed term; empty where the bar holds.
///
/// - **Each read served runs its establishment under the gate and nothing
///   else.** The host's reading of what SQLite ran under the gate is
///   [`norn_store::SNAPSHOT_ESTABLISHMENT_STATEMENTS`] per read served, the
///   deferred `BEGIN` and the establishing statement, nothing was minted and
///   no establishment refused, and no one acquisition ran other than that.
///   The reading is the gate holder's, so it is checked apart from what the
///   establishments reported about themselves, which is the establishing
///   statement alone, one each, and from what SQLite ran for the reads, which
///   is more.
/// - **Under one continuous hold.** The entry gate's own take count reads no
///   retake inside any establishing hold, so the two readings the statement
///   term is read between bound one hold of the gate.
/// - **Contention, measured.** Every overlapping read is in the reader-wait
///   reading: exactly [`OVERLAPPING_READS`], and so nonzero.
/// - **Each contended acquisition took exactly one round after its first.**
///   No one acquisition took more than the authored ceiling,
///   [`baselines::READ_GATE_ROUNDS_AFTER_THE_FIRST_PER_ACQUISITION`], and the
///   window's rounds after the first equal its waits, so a contended
///   acquisition that answered under the demand it read before it waited
///   fails as surely as one that took two rounds after its first.
fn the_read_concurrency_bar_fails(readings: &ConcurrencyReadings) -> Vec<String> {
    let window = readings.window;
    let served = OVERLAPPING_READS + 1;
    let per_read = norn_store::SNAPSHOT_ESTABLISHMENT_STATEMENTS;
    let mut failed = Vec::new();
    if window.reads_served != served {
        failed.push(format!(
            "the host served {} reads of the {served} the workload asked for",
            window.reads_served
        ));
    }
    if window.statements_under_the_gate != window.reads_served * per_read
        || (
            window.mint_statements_under_the_gate,
            window.refused_establishment_statements_under_the_gate,
        ) != (0, 0)
        || readings.widest_statements_under_the_gate != per_read
    {
        failed.push(format!(
            "the gate holder read {} statements under the gate for {} reads served (minted {}, \
             refused {}, widest acquisition {}), where each read runs exactly its \
             establishment's {per_read}",
            window.statements_under_the_gate,
            window.reads_served,
            window.mint_statements_under_the_gate,
            window.refused_establishment_statements_under_the_gate,
            readings.widest_statements_under_the_gate
        ));
    }
    if window.gate_retakes_within_establishing_holds != 0 {
        failed.push(format!(
            "the entry gate was taken {} times inside establishing holds, where each is one \
             continuous hold",
            window.gate_retakes_within_establishing_holds
        ));
    }
    if readings.established_statements != window.reads_served {
        failed.push(format!(
            "the establishments reported {} statements for {} reads served",
            readings.established_statements, window.reads_served
        ));
    }
    if readings.connection_statements <= window.statements_under_the_gate {
        failed.push(format!(
            "the connections ran {} statements for the reads, no more than the {} under the \
             gate, so the reading under the gate is not told apart from the connection's",
            readings.connection_statements, window.statements_under_the_gate
        ));
    }
    if window.reader_waits != OVERLAPPING_READS {
        failed.push(format!(
            "the reader-wait reading is {} where {OVERLAPPING_READS} reads contended for the \
             entry's connection",
            window.reader_waits
        ));
    }
    let ceiling = baselines::READ_GATE_ROUNDS_AFTER_THE_FIRST_PER_ACQUISITION;
    if !baselines::fits(readings.widest_gate_rounds_after_the_first, ceiling)
        || window.gate_rounds_after_the_first != window.reader_waits
    {
        failed.push(format!(
            "{} contended acquisitions took {} rounds of the gate after their first, one of \
             them {}, where each takes exactly one and none more than the ceiling of {ceiling}",
            window.reader_waits,
            window.gate_rounds_after_the_first,
            readings.widest_gate_rounds_after_the_first
        ));
    }
    failed
}

/// Record one run of the read-concurrency workload where a person will find
/// it.
fn record_the_concurrency_readings(heading: &str, readings: &ConcurrencyReadings) {
    let window = readings.window;
    let rows: Vec<(&str, String)> = [
        ("reads_served", window.reads_served),
        (
            "statements_under_the_gate",
            window.statements_under_the_gate,
        ),
        (
            "mint_statements_under_the_gate",
            window.mint_statements_under_the_gate,
        ),
        (
            "refused_establishment_statements_under_the_gate",
            window.refused_establishment_statements_under_the_gate,
        ),
        (
            "widest_statements_under_the_gate",
            readings.widest_statements_under_the_gate,
        ),
        ("established_statements", readings.established_statements),
        ("connection_statements", readings.connection_statements),
        (
            "gate_retakes_within_establishing_holds",
            window.gate_retakes_within_establishing_holds,
        ),
        ("reader_waits", window.reader_waits),
        (
            "gate_rounds_after_the_first",
            window.gate_rounds_after_the_first,
        ),
        (
            "widest_gate_rounds_after_the_first",
            readings.widest_gate_rounds_after_the_first,
        ),
    ]
    .into_iter()
    .map(|(name, value)| (name, value.to_string()))
    .collect();
    norn_testkit::readings::record(heading, &rows);
}

/// **The read-concurrency bar**, under the `overlapping reads on one entry`
/// workload over a production attachment: [`OVERLAPPING_READS`] reads start
/// while another holds the entry's one connection, every one of them is
/// observed waiting before that hold is let go, and then each is served.
///
/// Each read runs exactly its snapshot's establishment under the entry gate,
/// the deferred `BEGIN` and the one statement that establishes the snapshot,
/// and the count is the gate holder's: the host reads SQLite's count of what
/// it began on the holding thread on both sides of the hold, so a statement
/// SQLite runs on the connection under the gate is counted however it was
/// composed, and an establishing statement moved before or after the hold is
/// not, while the establishment's own report still reads one. The gate's own
/// take count is read at the same two points, so an establishment run while
/// the hold let the gate go and took it back reads a retake. Reader contention
/// is the reader-wait reading, and it names every overlapping read. Each
/// contended acquisition took exactly one round of the entry gate after its
/// first, none more than
/// [`baselines::READ_GATE_ROUNDS_AFTER_THE_FIRST_PER_ACQUISITION`].
///
/// **The control removes the overlap.** The same reads run one after another
/// on the same entry, and the bar must then fail on contention and on nothing
/// else: a contention reading that stood without overlapping reads would
/// attest nothing about sharing the connection, and a control that failed on
/// another term would say nothing about this one.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn overlapping_reads_on_one_entry_each_run_only_their_establishment_under_the_gate() {
    let sandbox = Sandbox::new(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        "counter-gate-read-concurrency",
    )
    .expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), "tiny");

    let overlapped = {
        let mut policy = norn_host::ProductionPolicy::new(128, 128).unwrap();
        policy.read_budget = norn_store::ReadBudgetPolicy::new(2, Duration::from_secs(5)).unwrap();
        let host = vault.host_with_policy(policy);
        let _lease = attach::attach_and_wait(&host, vault.name());
        overlapping_reads(&host, vault.name(), Overlap::Held)
    };
    record_the_concurrency_readings("overlapping reads on one entry", &overlapped);
    let failed = the_read_concurrency_bar_fails(&overlapped);
    assert!(
        failed.is_empty(),
        "the read-concurrency bar failed under overlapping reads: {failed:#?}"
    );

    let sequential = {
        let mut policy = norn_host::ProductionPolicy::new(128, 128).unwrap();
        policy.read_budget = norn_store::ReadBudgetPolicy::new(2, Duration::from_secs(5)).unwrap();
        let host = vault.host_with_policy(policy);
        let _lease = attach::attach_and_wait(&host, vault.name());
        overlapping_reads(&host, vault.name(), Overlap::Removed)
    };
    record_the_concurrency_readings("the same reads with the overlap removed", &sequential);
    let failed = the_read_concurrency_bar_fails(&sequential);
    assert!(
        failed.len() == 1 && failed[0].contains("reader-wait"),
        "with the overlap removed the bar must fail on contention alone, and it found: \
         {failed:#?}"
    );
}

/// A similarity prefix reads only the same planted stems at both profile sizes.
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_similar_stems_read_costs_the_same_at_both_scales() {
    let small = norn_fixtures::Profile::by_name("ambiguous").expect("the ambiguity profile");
    let large = norn_fixtures::Profile::by_name("realistic").expect("the gate profile");
    let (small_reading, small_control) = planted_stem_read(&small);
    let (large_reading, large_control) = planted_stem_read(&large);
    SizeIndependencePair::new(
        "retrieving the planted similar stems",
        ScaleObservation::new(&small, small_reading),
        ScaleObservation::new(&large, large_reading),
    )
    .assert_size_independent();
    assert!(
        large_control > small_control,
        "the similar-stems control did not grow with the vault on `rarity_rows_read`, \
         reading {small_control} over {} generated documents and {large_control} over {}",
        small.docs,
        large.docs,
    );
}

/// Plant stems whose entire trigram vocabulary is absent from generated names,
/// then read the same near-match query and generated stem control on each
/// attachment's snapshot.
fn planted_stem_read(profile: &norn_fixtures::Profile) -> (CounterSnapshot, u64) {
    use norn_store::similarity::{POSTINGS_CAP, required_shared, trigrams};
    const STEMS: [&str; 3] = ["龘靐齉麤", "龘靐齉麟", "龘靐齉鸞"];
    const QUERY: &str = "龘靐齉龍";
    let sandbox = Sandbox::new(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &format!("stem-pair-{}", profile.name),
    )
    .expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), profile.name);
    for stem in STEMS {
        std::fs::write(vault.path().join(format!("{stem}.md")), "# Planted\n")
            .expect("planting a document");
    }
    {
        let host = vault.host();
        attach::attach_and_wait(&host, vault.name());
    }
    let mut store = vault.store();
    assert_eq!(
        attach::derived_documents(&mut store),
        profile.docs + STEMS.len()
    );
    let planted: std::collections::BTreeSet<_> = STEMS.into_iter().flat_map(trigrams).collect();
    let mut cursor = None;
    loop {
        let page = store
            .begin_request()
            .indexed_trigrams_after(cursor.as_ref(), MAX_PAGE)
            .expect("a trigram page");
        let Some(last) = page.last() else { break };
        cursor = Some(last.clone());
        for (path, trigram) in page {
            if !STEMS.contains(&path.stem()) {
                assert!(
                    !planted.contains(&trigram),
                    "a generated stem carries planted trigram {trigram:?}"
                );
            }
        }
    }
    let reader = std::sync::Arc::new(store.open_reader().reader.expect("a reader"));
    let snapshot = reader
        .try_take()
        .expect("a free reader")
        .establish()
        .expect("a snapshot");
    let answer = snapshot.similar_stems(QUERY).expect("stem candidates");
    let norn_store::StemMatches::Candidates(candidates) = answer.matches else {
        panic!("rare planted stems")
    };
    assert_eq!(candidates.len(), STEMS.len());
    let t = answer.query_trigrams;
    assert!(answer.work.rarity_rows_read > 0 && answer.work.postings_rows_read > 0);
    assert!(answer.work.rarity_rows_read <= (t * (POSTINGS_CAP + 1)) as u64);
    assert!(answer.work.postings_rows_read <= ((t - required_shared(t) + 1) * POSTINGS_CAP) as u64);
    let reading: CounterSnapshot = answer
        .work
        .readings()
        .chain([("candidate_count", candidates.len() as u64)])
        .collect();
    record_the_counters(&format!("similar stems over `{}`", profile.name), &reading);
    // The generator's unique stems combine a DOC_WORDS word with a four-digit suffix.
    let control = snapshot
        .similar_stems("sprout-0160")
        .expect("a generated stem control");
    record_the_counters(
        &format!("similar stems control over `{}`", profile.name),
        &control.work.readings().collect(),
    );
    (reading, control.work.rarity_rows_read)
}

/// Whether this process is the child that runs `case` alone; where it is
/// not, run that child, hold it to having run the one case and passed, and
/// answer `false`. Statement recording is process-wide, so one exact child
/// keeps unrelated counter cases out of a recorded window even when the
/// parent runs them in parallel.
#[allow(dead_code)]
fn alone_in_a_child(case: &str, child: &str) -> bool {
    if std::env::var_os(child).is_some() {
        return true;
    }
    let sandbox = Sandbox::new(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &format!("{}-child", case.replace('_', "-")),
    )
    .expect("a child sandbox");
    let mut run =
        norn_testkit::process::Run::new(&sandbox, std::env::current_exe().expect("this binary"))
            .args(["--exact", case, "--include-ignored", "--nocapture"])
            .env(child, "1")
            .deadline(Duration::from_secs(240));
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        run = run.env("GITHUB_STEP_SUMMARY", summary);
    }
    let ran = run.wait().expect("run the case alone");
    assert!(
        ran.stdout_text().contains("running 1 test\n"),
        "{}",
        ran.stdout_text()
    );
    assert_eq!(
        ran.status,
        norn_testkit::process::RunStatus::Exited(0),
        "{}\n{}",
        ran.stdout_text(),
        ran.stderr_text()
    );
    eprint!("{}", ran.stdout_text());
    eprint!("{}", ran.stderr_text());
    false
}

/// **An early read scans no vault-sized table under the indexes its step
/// built.** A from-zero build creates each deferred secondary index as the
/// step after which its first reader is admitted ends, before that step
/// publishes; this holds the reads it then admits to that. A real host builds
/// a vault from zero and is held at each step it publishes, where the build
/// writes nothing: a pulled-ahead Get at the names step, field and path
/// Finds at content, structure Finds and every Get shape at structure,
/// `HasFinding` and validate at relations, and search and a text-matching
/// Find once full text commits. Every statement each one began is recorded,
/// with the indexes the store held at that moment, and planned on the finished
/// store with every index the step had not yet built dropped; no plan reads a
/// relation end to end but the full-text index's configuration.
///
/// The record is process-wide, so the case runs alone in a child.
#[cfg(feature = "induced-failure")]
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn every_admitted_early_statement_seeks_under_the_indexes_its_step_built() {
    if alone_in_a_child(
        "every_admitted_early_statement_seeks_under_the_indexes_its_step_built",
        "NORN_EARLY_CENSUS_CHILD",
    ) {
        early_census::run();
    }
}

#[cfg(feature = "induced-failure")]
mod early_census {
    use std::collections::{BTreeSet, VecDeque};
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex, mpsc};
    use std::time::Duration;

    use norn_host::{LoadingBoundary, LoadingProbe, ProductionPolicy};
    use norn_store::{Step, Store, induced_failure};
    use norn_testkit::explain::{PlanRow, QueryPlan};
    use norn_testkit::process::Sandbox;
    use norn_testkit::wait::{Budget, Observed, wait_until};
    use norn_wire::{
        CollectionSelector, Column, Direction, FindParams, FindingKind, GetParams, Predicate,
        ResolutionTarget, SearchParams, Sort, SortKey, TrustState, ValidateParams, VaultAddress,
    };

    use super::attach;

    const BUDGET: Budget = Budget::new(Duration::from_secs(60), Duration::from_millis(100));

    /// The documents the census reads, planted beside the generated tree:
    /// fields, headings, a block, tags and links, one of them broken.
    const PLANTED: [(&str, &str); 2] = [
        (
            "census/subject.md",
            "---\nstatus: draft\nrank: 3\ntags: [censusfront]\n---\n# Subject\n\
             Census text #censustag [[census/other]] [[census-nowhere]]\n\
             ## Part\nA block ^censusblock\n",
        ),
        (
            "census/other.md",
            "---\nstatus: done\n---\n# Other\nBack to [[census/subject#Part]]\n",
        ),
    ];

    #[derive(Default)]
    struct State {
        next: VecDeque<LoadingBoundary>,
        current: Option<LoadingBoundary>,
        released: bool,
        stop: bool,
    }

    /// Holds whichever thread reaches each boundary of its queue, in turn,
    /// until released.
    #[derive(Default)]
    struct Hold {
        state: Mutex<State>,
        moved: Condvar,
    }

    impl Hold {
        fn new(points: impl IntoIterator<Item = LoadingBoundary>) -> Arc<Self> {
            let hold = Self::default();
            hold.state.lock().unwrap().next = points.into_iter().collect();
            Arc::new(hold)
        }
        fn wait(&self, point: LoadingBoundary) {
            wait_until("a held boundary", BUDGET, || {
                match self.state.lock().unwrap().current {
                    Some(current) if current == point => Observed::Met(()),
                    current => Observed::pending(format!("{point:?}, at {current:?}")),
                }
            })
            .unwrap();
        }
        fn release(&self) {
            self.state.lock().unwrap().released = true;
            self.moved.notify_all();
        }
        fn finish(&self) {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).stop = true;
            self.moved.notify_all();
        }
        fn at(&self, boundary: LoadingBoundary) {
            let mut state = self.state.lock().unwrap();
            if state.stop || state.next.front() != Some(&boundary) {
                return;
            }
            state.next.pop_front();
            state.current = Some(boundary);
            state.released = false;
            self.moved.notify_all();
            let (mut state, _) = self
                .moved
                .wait_timeout_while(state, Duration::from_secs(120), |s| !s.released && !s.stop)
                .unwrap();
            state.current = None;
        }
    }

    /// The build's boundaries to one hold, the reads' to another.
    struct Probe {
        build: Arc<Hold>,
        reads: Arc<Hold>,
    }

    impl LoadingProbe for Probe {
        fn at(&self, boundary: LoadingBoundary) {
            match boundary {
                LoadingBoundary::QueryEstablished | LoadingBoundary::QueryBuilt => {
                    self.reads.at(boundary)
                }
                _ => self.build.at(boundary),
            }
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            self.build.finish();
            self.reads.finish();
        }
    }

    /// What one admission step's reads began, and the indexes the store held
    /// as they ran.
    struct Window {
        step: Step,
        statements: Vec<String>,
        indexes: BTreeSet<String>,
    }

    fn target(text: &str) -> ResolutionTarget {
        ResolutionTarget::new(text).unwrap()
    }

    pub(super) fn run() {
        induced_failure::record_statements_begun();
        let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), "early-census")
            .expect("a sandbox");
        let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), "tiny");
        for (path, text) in PLANTED {
            let at = vault.path().join(path);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
        norn_fs::watch::settle_prior_changes(&sandbox.work_dir(), BUDGET.work()).unwrap();
        let address = VaultAddress::name(vault.name().clone());
        let get = |text: &str| GetParams::new(address.clone(), target(text));
        let find = || FindParams::new(address.clone()).with_limit(5);
        let build = Hold::new([
            LoadingBoundary::StepComplete(Step::Names),
            LoadingBoundary::TargetReady,
            LoadingBoundary::StepComplete(Step::Content),
            LoadingBoundary::StepComplete(Step::Structure),
            LoadingBoundary::Published(Step::Relations),
            LoadingBoundary::Published(Step::FullTextComplete),
        ]);
        let reads = Hold::new([LoadingBoundary::QueryEstablished]);
        let probe = Arc::new(Probe {
            build: Arc::clone(&build),
            reads: Arc::clone(&reads),
        });
        let host = vault.host_composed(ProductionPolicy::new(128, 128).unwrap(), |ops| {
            ops.with_loading_probe(probe.clone())
        });
        let database = vault.database();
        let indexes = || -> BTreeSet<String> {
            let database = norn_db::open_read_only(&database).adopted.unwrap();
            let mut statement = database
                .connection()
                .prepare(
                    "SELECT name FROM sqlite_schema WHERE type = 'index' \
                     AND name NOT LIKE 'sqlite_%'",
                )
                .unwrap();
            statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let mut windows = Vec::new();
        let mut window = |step, run: &mut dyn FnMut()| {
            induced_failure::statements_begun();
            run();
            let statements = induced_failure::statements_begun();
            windows.push(Window {
                step,
                statements,
                indexes: indexes(),
            });
        };
        let served = |early: bool| {
            assert!(early, "a census read was refused or answered canonically");
        };
        std::thread::scope(|scope| {
            let _demand = host.demand(vault.name()).unwrap();
            build.wait(LoadingBoundary::StepComplete(Step::Names));
            // A Get waiting at the names step is pulled ahead at the next drain.
            let (send, answer) = mpsc::sync_channel(1);
            let host = &*host;
            let pulled = get("census/subject");
            scope.spawn(move || {
                let _ = send.send(host.get(&pulled));
            });
            wait_until("the Get joins the pull-ahead queue", BUDGET, || match host
                .read_evidence()
                .pull_ahead_requests
            {
                0 => Observed::pending("not queued"),
                _ => Observed::Met(()),
            })
            .unwrap();
            build.release();
            build.wait(LoadingBoundary::TargetReady);
            reads.wait(LoadingBoundary::QueryEstablished);
            window(Step::Names, &mut || {
                reads.release();
                let early = answer.recv_timeout(BUDGET.work()).unwrap().unwrap();
                served(matches!(
                    early.answer.reading.trust,
                    TrustState::Warming { .. }
                ));
            });
            build.release();

            build.wait(LoadingBoundary::StepComplete(Step::Content));
            let content = [
                find().with_predicates([Predicate::equal_to("status", "draft")]),
                find().with_predicates([Predicate::not_equal_to("status", "draft")]),
                find().with_predicates([Predicate::in_any(
                    "status",
                    ["draft".to_string(), "done".to_string()],
                )]),
                find().with_predicates([Predicate::has("rank")]),
                find().with_predicates([Predicate::missing("rank")]),
                find().with_predicates([Predicate::before("rank", "5")]),
                find().with_predicates([Predicate::after("rank", "1")]),
                find().with_predicates([Predicate::path("census/**")]),
                find()
                    .with_predicates([Predicate::has("status")])
                    .with_columns([Column::path(), Column::field("status"), Column::fields()])
                    .with_sort(Sort::new(SortKey::field("rank"), Direction::Descending)),
                find().with_sort(Sort::new(SortKey::path(), Direction::Ascending)),
            ];
            window(Step::Content, &mut || {
                for params in &content {
                    let early = host.find(params).unwrap();
                    served(matches!(
                        early.answer.reading.trust,
                        TrustState::Warming { .. }
                    ));
                }
            });
            build.release();

            build.wait(LoadingBoundary::StepComplete(Step::Structure));
            let structure = [
                find().with_predicates([Predicate::tag("censustag")]),
                find().with_predicates([Predicate::links_to(target("census/other"))]),
                find().with_predicates([Predicate::resolves(target("subject"))]),
                find()
                    .with_predicates([Predicate::path("census/**")])
                    .with_columns([
                        Column::path(),
                        Column::body(),
                        Column::links(),
                        Column::headings(),
                        Column::blocks(),
                        Column::tags(),
                        Column::findings(),
                    ]),
            ];
            let gets = [
                get("census/subject"),
                get("subject"),
                get("census/subject").with_columns([Column::path(), Column::field("status")]),
                get("census/subject#Part"),
                get("census/subject#^censusblock"),
                get("census/subject").with_collection(CollectionSelector::Links),
                get("census/subject").with_collection(CollectionSelector::Headings),
                get("census/subject").with_collection(CollectionSelector::Blocks),
                get("census/subject").with_collection(CollectionSelector::Tags),
                get("census/subject").with_collection(CollectionSelector::Findings),
                get("census-nowhere"),
            ];
            window(Step::Structure, &mut || {
                for params in &structure {
                    let early = host.find(params).unwrap();
                    served(matches!(
                        early.answer.reading.trust,
                        TrustState::Warming { .. }
                    ));
                }
                for params in &gets {
                    match host.get(params) {
                        Ok(early) => served(matches!(
                            early.answer.reading.trust,
                            TrustState::Warming { .. }
                        )),
                        // An unknown target is an answer the build's rows derived.
                        Err(refusal) => assert_eq!(
                            refusal.code(),
                            &norn_wire::ReasonCode::VaultUnknownTarget,
                            "{refusal:?}"
                        ),
                    }
                }
            });
            build.release();

            build.wait(LoadingBoundary::Published(Step::Relations));
            let validates = [
                ValidateParams::new(address.clone()).with_limit(5),
                ValidateParams::new(address.clone())
                    .with_kinds([FindingKind::Broken])
                    .with_limit(5),
                ValidateParams::new(address.clone())
                    .with_predicates([Predicate::path("census/**")])
                    .with_limit(5),
                ValidateParams::new(address.clone()).summarized(),
            ];
            window(Step::Relations, &mut || {
                let early = host
                    .find(&find().with_predicates([Predicate::has_finding(FindingKind::Broken)]))
                    .unwrap();
                served(matches!(
                    early.answer.reading.trust,
                    TrustState::Warming { .. }
                ));
                let early = host.get(&get("census/subject")).unwrap();
                served(matches!(
                    early.answer.reading.trust,
                    TrustState::Warming { .. }
                ));
                for params in &validates {
                    let early = host.validate(params).unwrap();
                    served(matches!(
                        early.answer.reading.trust,
                        TrustState::Warming { .. }
                    ));
                }
            });
            build.release();

            build.wait(LoadingBoundary::Published(Step::FullTextComplete));
            let searches = [
                SearchParams::new(address.clone(), "census").with_limit(5),
                SearchParams::new(address.clone(), "census")
                    .with_predicates([Predicate::equal_to("status", "draft")])
                    .with_columns([Column::path(), Column::fields()])
                    .with_limit(5),
            ];
            window(Step::FullTextComplete, &mut || {
                for params in &searches {
                    let early = host.search(params).unwrap();
                    served(matches!(
                        early.answer.reading.trust,
                        TrustState::Warming { .. }
                    ));
                }
                let early = host
                    .find(&find().with_predicates([Predicate::matches("census")]))
                    .unwrap();
                served(matches!(
                    early.answer.reading.trust,
                    TrustState::Warming { .. }
                ));
            });
            build.release();
        });
        attach::wait_for_ready(&host, vault.name(), attach::READY_LIMIT);
        induced_failure::stop_recording_statements();
        drop(host);
        drop(probe);

        let mut store = vault.store();
        let finished = indexes();
        let mut built: Option<&BTreeSet<String>> = None;
        let mut unbarred = Vec::new();
        for window in &windows {
            assert!(window.indexes.is_subset(&finished), "{:?}", window.step);
            if let Some(earlier) = built {
                assert!(earlier.is_subset(&window.indexes), "{:?}", window.step);
            }
            built = Some(&window.indexes);
            let plans = plans_without(
                &mut store,
                &statements(window),
                &(&finished - &window.indexes),
            );
            eprintln!(
                "{:?}: {} statements planned without {:?}",
                window.step,
                plans.len(),
                &finished - &window.indexes
            );
            unbarred.extend(
                census(&plans)
                    .into_iter()
                    .map(|found| format!("at {:?}: {found}", window.step)),
            );
        }
        // Each step's reads were held before the next step built its indexes.
        let (names, content) = (&windows[0], &windows[1]);
        assert!(
            !names.indexes.contains("document_fields_typed")
                && !content.indexes.contains("link_keys_key"),
            "a step's reads ran after a later step built its indexes"
        );
        assert!(
            unbarred.is_empty(),
            "{} early statement(s) read a vault table end to end:\n\n{}",
            unbarred.len(),
            unbarred.join("\n\n")
        );
        // The bar sees an index a step has not built: content's reads planned
        // under the names step's indexes scan.
        let early = plans_without(
            &mut store,
            &statements(content),
            &(&finished - &names.indexes),
        );
        assert!(
            !census(&early).is_empty(),
            "content's reads planned without its indexes, and the census found every one searched"
        );
    }

    /// The statements a window's reads began, as the census plans them.
    fn statements(window: &Window) -> BTreeSet<String> {
        let statements: BTreeSet<String> = window
            .statements
            .iter()
            .filter_map(|sql| judged(sql))
            .collect();
        assert!(
            !statements.is_empty(),
            "{:?} recorded no statement",
            window.step
        );
        statements
    }

    /// Every plan in `plans` with a step that reads a vault table end to end,
    /// spelled with its statement and its plan: a scan of a table but the
    /// full-text configuration, or an automatic index built over a table,
    /// which reads it whole to build. An automatic index over a materialized
    /// subquery indexes rows the statement already bounded, and a scan of one
    /// is judged by its own steps.
    fn census(plans: &[QueryPlan]) -> Vec<String> {
        plans
            .iter()
            .filter_map(|plan| {
                let subqueries: BTreeSet<&str> = plan
                    .rows()
                    .iter()
                    .filter_map(|row| {
                        row.detail
                            .strip_prefix("MATERIALIZE ")
                            .or_else(|| row.detail.strip_prefix("CO-ROUTINE "))
                    })
                    .map(str::trim)
                    .collect();
                let unbounded: Vec<String> = plan
                    .unbounded_steps()
                    .into_iter()
                    .filter(|row| !admitted_scan(plan, row))
                    .chain(plan.rows().iter().filter(|row| {
                        row.uses_automatic_index()
                            && !row
                                .searches()
                                .is_some_and(|name| subqueries.contains(plan.table_of(name)))
                    }))
                    .map(PlanRow::to_string)
                    .collect();
                (!unbounded.is_empty()).then(|| {
                    let rows: Vec<String> = plan.rows().iter().map(PlanRow::to_string).collect();
                    format!(
                        "{}\nunbounded: {}\nplan: {}",
                        plan.sql(),
                        unbounded.join("; "),
                        rows.join("; ")
                    )
                })
            })
            .collect()
    }

    /// The statement the census plans for one the trace recorded: a nested
    /// statement as it is, without its marker; none for a transaction's
    /// control, which plans nothing.
    fn judged(recorded: &str) -> Option<String> {
        let sql = recorded.strip_prefix("-- ").unwrap_or(recorded);
        let verb = sql.split_whitespace().next()?.to_ascii_uppercase();
        (!matches!(verb.as_str(), "BEGIN" | "COMMIT" | "ROLLBACK" | "END")).then(|| sql.to_string())
    }

    /// The full-text index's configuration, which FTS5 reads whole by its own
    /// statement: one version row, whatever the vault holds.
    fn admitted_scan(plan: &QueryPlan, scan: &PlanRow) -> bool {
        plan.sql() == "SELECT k, v FROM 'main'.'documents_fts_config'"
            && scan.detail == "SCAN main.documents_fts_config"
    }

    /// The plan of each of `statements` on `store` with `absent` dropped, in
    /// a transaction rolled back after, so the store keeps every index.
    fn plans_without(
        store: &mut Store,
        statements: &BTreeSet<String>,
        absent: &BTreeSet<String>,
    ) -> Vec<QueryPlan> {
        induced_failure::execute_out_of_band(store, "BEGIN").unwrap();
        for index in absent {
            induced_failure::execute_out_of_band(store, &format!("DROP INDEX \"{index}\""))
                .unwrap();
        }
        let plans = statements
            .iter()
            .map(|sql| {
                let explained = induced_failure::explain_out_of_band(store, sql)
                    .unwrap_or_else(|error| panic!("explaining {sql}: {error:?}"));
                QueryPlan::new(
                    sql,
                    explained
                        .steps
                        .into_iter()
                        .map(|step| PlanRow::new(step.id, step.parent, step.detail))
                        .collect(),
                )
            })
            .collect();
        induced_failure::execute_out_of_band(store, "ROLLBACK").unwrap();
        plans
    }
}

#[cfg(feature = "induced-failure")]
#[test]
#[ignore = "counter-lane case: runs in the dedicated counter steps of pull requests and full regression"]
fn a_requeued_edit_costs_the_same_at_both_scales() {
    if !alone_in_a_child(
        "a_requeued_edit_costs_the_same_at_both_scales",
        "NORN_REQUEUE_COST_CHILD",
    ) {
        return;
    }
    use std::sync::{Arc, Mutex};
    struct Edit {
        path: std::path::PathBuf,
        boundary: norn_host::LoadingBoundary,
        edited: std::sync::atomic::AtomicBool,
        account: Mutex<Option<Arc<norn_host::JobEvidence>>>,
        statements: Mutex<usize>,
        read_steps: Mutex<(u64, u64)>,
    }
    impl norn_host::LoadingProbe for Edit {
        fn at(&self, boundary: norn_host::LoadingBoundary) {
            match boundary {
                point
                    if point == self.boundary
                        && !self.edited.swap(true, std::sync::atomic::Ordering::SeqCst) =>
                {
                    let account = self.account.lock().unwrap().clone().unwrap();
                    let before = account.read().build_facts_recorded;
                    std::fs::write(&self.path, "# Changed\n").unwrap();
                    wait_until(
                        "requeue report",
                        attach::state_budget(Duration::from_secs(120)),
                        || {
                            if account.read().build_facts_recorded > before {
                                Observed::Met(())
                            } else {
                                Observed::pending("report not accepted")
                            }
                        },
                    )
                    .unwrap();
                }
                norn_host::LoadingBoundary::RequeueStarted => {
                    norn_store::induced_failure::statements_begun();
                    let spent = self.account.lock().unwrap().as_ref().unwrap().read();
                    self.read_steps.lock().unwrap().0 = spent.requeue_read_steps;
                }
                norn_host::LoadingBoundary::Requeued => {
                    *self.statements.lock().unwrap() +=
                        norn_store::induced_failure::statements_begun().len();
                    let spent = self.account.lock().unwrap().as_ref().unwrap().read();
                    let mut work = self.read_steps.lock().unwrap();
                    work.1 += spent.requeue_read_steps - work.0;
                }
                _ => {}
            }
        }
    }
    let measure = |documents, boundary| {
        let scratch = norn_testkit::scratch::Scratch::new("requeue-scale");
        let root = scratch.join("vault");
        std::fs::create_dir_all(root.join(".norn")).unwrap();
        std::fs::write(root.join(".norn/schema.yaml"), "version: 1\n").unwrap();
        for n in 0..documents {
            std::fs::write(
                root.join(format!("doc{n:05}.md")),
                if n == 1 {
                    "[[doc00000#Original]]\n"
                } else {
                    "# Original\n[[missing]]\n"
                },
            )
            .unwrap();
        }
        norn_fs::watch::settle_prior_changes(scratch.root(), Duration::from_secs(10)).unwrap();
        let probe = Arc::new(Edit {
            path: root.join("doc00000.md"),
            boundary,
            edited: std::sync::atomic::AtomicBool::new(false),
            account: Mutex::new(None),
            statements: Mutex::new(0),
            read_steps: Mutex::new((0, 0)),
        });
        let ops = norn_host::ProductionEntryOps::new(
            norn_config::ConfigDirs::new(scratch.join("config"), scratch.join("data")).unwrap(),
            norn_host::ProductionPolicy::new(128, 128).unwrap(),
        )
        .with_loading_probe(probe.clone());
        let account = ops.account();
        *probe.account.lock().unwrap() = Some(account.clone());
        norn_store::induced_failure::record_statements_begun();
        let name = VaultName::new("notes").unwrap();
        let host = norn_host::Host::new(
            norn_host::RegistryRead::from_entries([norn_host::Registration::new(
                name.clone(),
                norn_config::registry::VaultRoot::new(&root).unwrap(),
            )]),
            ops,
            norn_host::LifecyclePolicy {
                idle_after: Duration::from_secs(3600),
                worker_slots: 1,
                watch_poll_interval: Duration::from_millis(25),
                read_settle_bound: norn_host::READ_SETTLE_BOUND,
                background_threads: norn_host::BACKGROUND_THREADS,
                background_turn_budget: norn_host::BACKGROUND_TURN_BUDGET,
            },
        )
        .unwrap();
        let _demand = host.demand(&name).unwrap();
        wait_until(
            "ready after requeue",
            attach::state_budget(Duration::from_secs(120)),
            || {
                if matches!(host.state(&name).unwrap(), TrustState::Ready) {
                    Observed::Met(())
                } else {
                    Observed::pending("building")
                }
            },
        )
        .unwrap();
        let spent = account.read();
        norn_store::induced_failure::stop_recording_statements();
        assert_eq!(spent.requeued_documents, 1);
        if boundary == norn_host::LoadingBoundary::LinkHealthChunk {
            assert_eq!(spent.requeue_links_rejudged, 1);
        }
        assert_eq!(spent.documents_read_by_build, documents + 1);
        assert_eq!(spent.document_opens, documents + 2);
        let statements = *probe.statements.lock().unwrap();
        assert!(spent.requeue_read_steps > 0);
        assert!(statements > 0);
        let read_steps = probe.read_steps.lock().unwrap().1;
        (
            spent.requeued_documents,
            spent.requeue_commits,
            statements,
            read_steps,
        )
    };
    for boundary in [
        norn_host::LoadingBoundary::StepComplete(norn_store::Step::Content),
        norn_host::LoadingBoundary::LinkHealthChunk,
    ] {
        let small = measure(2_000, boundary);
        let large = measure(10_000, boundary);
        eprintln!(
            "requeue {boundary:?}: 2k={small:?}, 10k={large:?} (documents, commits, statements, read steps)"
        );
        assert_eq!(small, large);
        assert!(
            small.3 > 128,
            "a requeue must include increment reads, not only queue paging: {small:?}"
        );
    }
}
