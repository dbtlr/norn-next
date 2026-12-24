//! **The production read path, end to end**: a real vault, a real attachment,
//! and the handle that attachment mints.

use std::path::Path;

use norn_fs::reads::{ReadTally, ReadWindow};
use norn_host::{Demand, ReadRefusal, ReloadRefusal};
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Observed, wait_until};
use norn_wire::{
    AnswerAdvisory, AuthoredValue, BodyText, CollectionPage, CollectionSelector, Column,
    ComparedBy, CountParams, DescribeParams, Direction, ErrorDetail, Facet, FacetKind, FieldShape,
    FieldType, FindParams, FindReport, FindingKind, GetParams, GetReport, GroupKey, Hint,
    KindTally, NotReady, Predicate, ReasonCode, ResolutionTarget, RuleClosedSet, RuleMatch, Rung,
    RungSelection, RungSet, SchemaRule, SearchParams, Severity, Sort, SortKey, TrustState,
    Unsatisfied, UntrustedReason, ValidateParams, ValidateReport, VaultAddress, VaultName,
    WarmingPhase,
};

use crate::attach;

const PROFILE: &str = "tiny";
const DATED_SCHEMA: &[u8] = b"version: 1\nfields:\n  created:\n    type: date\n";
const HANDBOOK: &str = "---\ncreated: 2026-03-01T00:00:00Z\n---\n# Handbook\n\nintro para ^intro\n\n\
## Design Notes\n\ndesign body ^design\n\n### Deep\n\ndeep body\n\n## Last\n\nlast body\n";
const CAFE: (&str, &str) = (
    "zz-damage/zz-cafe.md",
    "# Café ☕ ##\n\nCafé ☕ ^cafe\n\n[[zz-handbook]] #brew\n",
);
const WATCHER_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);

fn a_vault(label: &str) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), PROFILE).unmeasured();
    (sandbox, vault)
}

fn a_measured_vault(label: &str) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let vault = attach::Vault::generate(&sandbox.work_dir().join("attached"), PROFILE);
    (sandbox, vault)
}

fn written() -> Vec<(&'static str, String)> {
    let documents: &[(&str, &str)] = &[
        ("zz-guide/zz-handbook.md", HANDBOOK),
        (
            "zz-twins/one/zz-twin.md",
            "---\ncreated: 2026-03-02T00:00:00Z\n---\none\n",
        ),
        (
            "zz-twins/two/zz-twin.md",
            "---\ncreated: 2026-03-03T00:00:00Z\n---\ntwo\n",
        ),
        (
            "zz-broken/zz-unclosed.md",
            "---\ncreated: 2026-03-04\nbody\n",
        ),
        (
            "zz-corpus/zz-fenced.md",
            "# Fenced\n\n```rust\nlet x = 1;\n```\n^fenced\n\n~~~\nplain\n~~~\n\n^apart\n\n\
             after ^after\n",
        ),
        (
            "zz-corpus/zz-crlf.md",
            "# CRLF Title\r\n\r\ncrlf body ^crlf\r\n\r\n```\r\ncode\r\n```\r\n^crfence\r\n\r\n\
             ## CRLF Next\r\n\r\nnext body\r\n",
        ),
        (
            "zz-corpus/zz-bare-cr.md",
            "# CR Title\r\rcr body ^cr\r\r## CR Next\r\rnext body ^crnext\r",
        ),
        (
            "zz-corpus/zz-setext.md",
            "Setext Title\n============\n\nsetext body ^setext\n\nSetext Sub\n----------\n\n\
             sub body\n",
        ),
        (
            "zz-corpus/zz-closed.md",
            "# Closed Title ##\n\nclosed body ^closed\n\n## Also Closed #####\n\nmore\n",
        ),
        (
            "zz-corpus/zz-duplicate.md",
            "## Same\n\nfirst ^first\n\n## Same\n\nsecond ^second\n\n## Same\n\nthird\n",
        ),
        (
            "zz-corpus/zz-containers.md",
            "# Outer\n\n> ## Quoted\n> quoted body ^quoted\n\n- # Listed\n  listed body ^listed\n\n\
             ## After\n\nafter body\n",
        ),
        (
            "zz-corpus/zz-multibyte.md",
            "# Café ☕ ##\n\nnaïve ☕ ^naive\n\n## ☕ Brew\n\nÅngström ✓ body ^brew\n",
        ),
        ("zz-corpus/zz-empty-body.md", "---\ntitle: empty\n---\n"),
        ("zz-corpus/zz-empty.md", ""),
    ];
    let mut written: Vec<_> = documents
        .iter()
        .map(|(path, text)| (*path, (*text).to_string()))
        .collect();
    written.push((
        "zz-corpus/zz-long-frontmatter.md",
        format!(
            "---\nsummary: \"{}\"\n---\n# Past The Frontmatter\n\nlate body ^late\n",
            "long ".repeat(1400)
        ),
    ));
    written
}

fn a_verb_vault(
    label: &str,
    extra: &[(&str, &str)],
) -> (Sandbox, attach::Vault, attach::ServingHost) {
    let (sandbox, vault) = a_vault(label);
    std::fs::write(vault.path().join(".norn/schema.yaml"), DATED_SCHEMA)
        .expect("write the dated schema");
    let extra = extra
        .iter()
        .map(|(path, text)| (*path, (*text).to_string()));
    for (path, text) in written().into_iter().chain(extra) {
        let at = vault.path().join(path);
        std::fs::create_dir_all(at.parent().expect("a document's folder"))
            .expect("create the document's folder");
        std::fs::write(at, text).expect("write the document");
    }
    let host = vault.host();
    (sandbox, vault, host)
}

fn a_count(name: &VaultName) -> CountParams {
    CountParams::new(VaultAddress::name(name.clone()))
}

fn a_count_by_created(name: &VaultName) -> CountParams {
    a_count(name).with_by([GroupKey::field("created")])
}

fn address(name: &VaultName) -> VaultAddress {
    VaultAddress::name(name.clone())
}

fn a_target(text: &str) -> ResolutionTarget {
    ResolutionTarget::new(text).expect("a target")
}

fn paths_of(page: &FindReport) -> Vec<String> {
    page.page
        .rows
        .iter()
        .map(|row| row.path.as_str().to_string())
        .collect()
}

fn assert_read_from_its_snapshot(reading: &norn_wire::AnswerReading, vault: &attach::Vault) {
    let mut store = vault.store();
    let generation = store
        .begin_request()
        .write_generation()
        .expect("the store's generation");
    assert_eq!(reading.trust, TrustState::Ready);
    assert_eq!(reading.epoch, store.epoch());
    assert_eq!(
        reading.generation,
        u64::try_from(generation).expect("a generation at or above zero"),
        "the answer names another generation than its snapshot read"
    );
}

fn committed_generation(vault: &attach::Vault) -> u64 {
    let generation = vault
        .store()
        .begin_request()
        .write_generation()
        .expect("the store's generation");
    u64::try_from(generation).expect("a generation at or above zero")
}

fn got(host: &attach::ServingHost, vault: &attach::Vault, params: &GetParams) -> GetReport {
    let answered = host.get(params).expect("an attached vault answers a get");
    assert_read_from_its_snapshot(&answered.answer.reading, vault);
    assert!(
        answered.answer.is_complete(),
        "{:?}",
        answered.answer.unsatisfied
    );
    assert_eq!(
        answered.snapshot.statements_executed(),
        1 + answered.work.statements,
        "the snapshot ran statements the get does not account for"
    );
    answered.answer.report
}

fn refused_with_the_unreadable_schema(refused: &norn_wire::ErrorEnvelope) -> bool {
    refused.code() == &ReasonCode::HostEntryUntrusted
        && matches!(
            refused.detail(),
            ErrorDetail::EntryUntrusted {
                reason: UntrustedReason::SchemaUnreadable { .. },
                ..
            }
        )
}

fn attach_over_the_unreadable_schema(vault: &attach::Vault) -> attach::ServingHost {
    let host = vault.host();
    drop(host.demand(vault.name()).expect("request attachment"));
    let reason = attach::wait_for_withdrawn_trust(&host, vault.name(), attach::READY_LIMIT);
    assert!(
        matches!(reason, UntrustedReason::SchemaUnreadable { .. }),
        "the attach withheld trust for another reason: {reason:?}"
    );
    let mut answering_since = None;
    wait_until(
        "counts to answer the cause with the watcher settled",
        attach::read_budget(attach::READY_LIMIT),
        || match host.count(&a_count(vault.name())) {
            Err(refused) if refused_with_the_unreadable_schema(&refused) => {
                let since = *answering_since.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() >= WATCHER_SETTLE {
                    Observed::Met(())
                } else {
                    Observed::pending("the counts have answered the cause for too short a time")
                }
            }
            Err(refused) if refused.code() == &ReasonCode::HostEntryNotReady => {
                answering_since = None;
                Observed::pending(format!("a count restarted a recovery: {refused:?}"))
            }
            other => panic!("a count over an unreadable schema answered {other:?}"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    host
}

fn damage_the_documents_table(database: &Path) {
    let (pages, page_size) = match norn_db::connect(database).expect("connecting to the store") {
        norn_db::Attempt::Connected(connection) => {
            connection
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .expect("fold the log into the database");
            let page_size: u64 = connection
                .query_row("PRAGMA page_size", [], |row| row.get(0))
                .expect("the page size");
            let mut statement = connection
                .prepare(
                    "SELECT pageno FROM dbstat WHERE name IN \
                     (SELECT name FROM sqlite_schema WHERE tbl_name = 'documents')",
                )
                .expect("the pages of the documents table");
            let pages: Vec<u64> = statement
                .query_map([], |row| row.get(0))
                .expect("read the pages")
                .collect::<Result<_, _>>()
                .expect("a page number");
            (pages, page_size)
        }
        norn_db::Attempt::Unreadable { detail } => panic!("the store is unreadable: {detail}"),
    };
    assert!(!pages.is_empty() && !pages.contains(&1));
    let mut bytes = std::fs::read(database).expect("read the database file");
    for page in pages {
        let at = usize::try_from((page - 1) * page_size).expect("an offset in memory");
        bytes[at] = 0x00;
    }
    std::fs::write(database, bytes).expect("write the damaged database");
}

fn assert_body(answered: &BodyText, expected: &str, path: &str) {
    assert_eq!(
        answered.byte_length(),
        expected.len() as u64,
        "{path}: the whole is another length"
    );
    if expected.len() <= norn_store::BODY_ROW_CEILING {
        assert_eq!(answered.text(), expected, "{path}");
        return;
    }
    let cut = expected.floor_char_boundary(norn_store::BODY_ROW_CEILING);
    assert_eq!(answered.text(), &expected[..cut], "{path}");
}

fn rewrite_one_row(database: &Path, update: &str, path: &str) {
    match norn_db::connect(database).expect("connecting to the store") {
        norn_db::Attempt::Connected(connection) => {
            let changed = connection
                .execute(update, [path])
                .expect("rewrite a derived row");
            assert_eq!(changed, 1, "`{update}` changed another count of rows");
        }
        norn_db::Attempt::Unreadable { detail } => panic!("the store is unreadable: {detail}"),
    }
}

fn rewrite_a_cafe_row(database: &Path, table: &str, set: &str) {
    rewrite_one_row(
        database,
        &format!(
            "UPDATE {table} SET {set} WHERE document = \
             (SELECT id FROM documents WHERE path = ?1)"
        ),
        CAFE.0,
    );
}

fn assert_untrusted_until_rebuilt<T>(
    what: &str,
    host: &attach::ServingHost,
    vault: &VaultName,
    read: impl Fn() -> Result<T, norn_wire::ErrorEnvelope>,
) {
    let Err(refused) = read() else {
        panic!("{what}: a read answered over damage");
    };
    let over_a_free_entry = ErrorDetail::entry_untrusted(
        UntrustedReason::store_damaged_rebuilding("the store is damaged"),
    );
    assert!(
        refused.detail() == &over_a_free_entry
            || refused.code() == &ReasonCode::HostReaderUnavailable,
        "{what}: {refused:?}"
    );
    wait_until(
        "the rebuild to put the entry back into service",
        attach::read_budget(attach::READY_LIMIT),
        || match read() {
            Ok(answered) => Observed::Met(answered),
            Err(refused) if refused.code() == &ReasonCode::HostReadFailed => {
                panic!("{what}: a read over a rebuilding entry failed as a read: {refused:?}")
            }
            Err(refused) => Observed::pending(format!("the read was refused with {refused:?}")),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    wait_until(
        "the rebuild to reach Ready",
        attach::read_budget(attach::READY_LIMIT),
        || match host.state(vault) {
            Ok(TrustState::Ready) => Observed::Met(()),
            reading => Observed::pending(format!("{reading:?}")),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

/// Environmental cold-open refusal keeps the source intact; metadata damage
/// met by a cold reader schedules a rebuild.
#[test]
fn cold_open_environmental_refusal_and_damage_rebuild() {
    {
        let (_sandbox, vault) = a_vault("cold-open-environment");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let store = vault.store();
        let epoch = store.epoch().to_string();
        let path = store.path().to_path_buf();
        let moved = path.with_extension("moved");
        drop(store);
        std::fs::rename(&path, &moved).unwrap();
        assert!(host.begin_read(vault.name()).is_err());
        std::fs::rename(&moved, &path).unwrap();
        let hold = host.begin_read(vault.name()).expect("environment restored");
        assert_eq!(hold.reading().store().epoch(), epoch);
        assert_eq!(
            hold.reading().published(),
            &Demand::State(TrustState::Ready)
        );
    }
    {
        let (_sandbox, vault) = a_vault("cold-open-damage");
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let mut store = vault.store();
        let old_epoch = store.epoch().to_string();
        norn_store::induced_failure::execute_out_of_band(
            &mut store,
            "DELETE FROM meta WHERE key = 'store_epoch'",
        )
        .expect("arrange damaged derived metadata");
        drop(store);
        assert!(host.begin_read(vault.name()).is_err());
        wait_until(
            "cold-open damage to rebuild",
            attach::read_budget(std::time::Duration::from_secs(3)),
            || match host.begin_read(vault.name()) {
                Ok(hold) if hold.reading().store().epoch() != old_epoch => Observed::Met(()),
                Ok(_) => Observed::Pending("the old source is still installed".to_string()),
                Err(error) => Observed::Pending(format!("{error:?}")),
            },
        )
        .expect("cold-open damage must lead to a rebuilt source");
    }
}

/// Reads answer under the attached store's reading and proven case behaviour,
/// establish snapshots with bounded per-read gate statements, and count reports
/// exact snapshot reading and statement accounting.
#[test]
fn read_reading_case_behaviour_gate_discipline_and_count_snapshot() {
    let (_sandbox, vault) = a_vault("host-reads-core");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let cold = host.read_evidence();
    let hold = host
        .begin_read(vault.name())
        .expect("a cold pool opens outside the gate");
    assert_eq!(
        hold.reading().published(),
        &Demand::State(TrustState::Ready)
    );
    let store = vault.store();
    assert_eq!(hold.reading().store().epoch(), store.epoch());
    assert!(hold.reading().store().write_generation() > 0);
    let root = std::fs::canonicalize(vault.path()).expect("the vault root");
    let proven = norn_host::stored_path_order(
        norn_fs::PathNormalizer::detect(&root)
            .expect("the root's case behaviour")
            .case_sensitivity(),
    );
    assert_eq!(hold.snapshot().path_order(), proven);
    drop(hold);
    let cold = host.read_evidence().since(cold);
    assert_eq!(cold.reader_waits, 1);
    assert_eq!(cold.mint_statements_under_the_gate, 0);

    let readers = 4;
    let before = host.read_evidence();
    for _ in 0..readers {
        drop(host.begin_read(vault.name()).expect("attached read"));
    }
    let reading = host.read_evidence().since(before);
    let per_read = norn_store::SNAPSHOT_ESTABLISHMENT_STATEMENTS;
    assert_eq!(reading.reads_served, readers);
    assert_eq!(reading.statements_under_the_gate, readers * per_read);
    assert_eq!(
        (
            reading.mint_statements_under_the_gate,
            reading.refused_establishment_statements_under_the_gate
        ),
        (0, 0)
    );
    assert_eq!(
        host.read_evidence().widest_statements_under_the_gate,
        per_read
    );
    assert_eq!(reading.reader_waits, 0);

    let answered = host
        .count(&a_count(vault.name()))
        .expect("an attached vault answers a count");
    assert_read_from_its_snapshot(&answered.answer.reading, &vault);
    assert!(answered.answer.is_complete());
    let page = answered.answer.report.page().expect("a page of tallies");
    let [tally] = page.rows.as_slice() else {
        panic!("an ungrouped count answered {} tallies", page.rows.len());
    };
    assert!(tally.count > 0);
    assert_eq!(answered.snapshot.snapshots_opened(), 1);
    assert_eq!(
        answered.snapshot.statements_executed(),
        1 + answered.work.statements
    );
}

/// Refusals for unattached/not-serving entries, unknown vault names, and
/// parked duplicate-root entries.
#[test]
fn not_serving_unknown_and_parked_vault_refusals() {
    {
        let (_sandbox, vault) = a_vault("host-reads-refusals");
        let host = vault.host();
        let ledger = VaultName::new("ledger").expect("a legal vault name");
        let unknown = host
            .count(&a_count(&ledger))
            .expect_err("unknown vault refused");
        assert_eq!(unknown.detail(), &ErrorDetail::unknown_vault(ledger));

        let count_refused = host
            .count(&a_count(vault.name()))
            .expect_err("unattached count refused");
        assert_eq!(count_refused.code(), &ReasonCode::HostEntryNotReady);
        assert!(matches!(
            count_refused.detail(),
            ErrorDetail::EntryNotReady {
                state: NotReady::Warming { .. },
                ..
            }
        ));

        let read_refusal = host.begin_read(vault.name());
        if let Err(refusal) = read_refusal {
            assert!(matches!(
                refusal,
                ReadRefusal::NotServing(Demand::State(TrustState::Warming { .. }))
            ));
        }

        let _lease = attach::attach_and_wait(&host, vault.name());
        assert!(host.begin_read(vault.name()).is_ok());
    }
    {
        let (_sandbox, vault) = a_vault("host-reads-count-parked");
        let alias = VaultName::new("alias").expect("a legal vault name");
        let host = vault.host_under([vault.name().clone(), alias]);

        let refused = wait_until(
            "the attach a count asked for to park the conflicting entry",
            attach::read_budget(attach::READY_LIMIT),
            || match host.count(&a_count(vault.name())) {
                Err(refused) if refused.code() == &ReasonCode::HostEntryNotReady => {
                    Observed::pending(format!("the count was refused with {refused:?}"))
                }
                Err(refused) => Observed::Met(refused),
                Ok(answered) => panic!("a vault registered twice answered a count: {answered:?}"),
            },
        )
        .unwrap_or_else(|failure| panic!("{failure}"));
        assert_eq!(refused.code(), &ReasonCode::HostDuplicateRoot);
        assert!(
            host.count(&a_count(vault.name()))
                .is_err_and(|again| again == refused)
        );
    }
}

/// Holds carry the schema declaration pinned by their snapshot across a reload,
/// and retained count cursors preserve their original `counted_at` source under
/// a newer reading.
#[test]
fn hold_declaration_and_retained_count_across_schema_reload() {
    let (_sandbox, vault) = a_vault("host-reads-reload");
    for at in 0..8 {
        std::fs::write(
            vault.path().join(format!("retained-{at}.md")),
            format!("---\nretained: {at}\nkind: example\n---\nbody\n"),
        )
        .unwrap();
    }
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());

    let pinned = |store: &mut norn_store::Store| {
        store
            .begin_request()
            .vault_schema_pin()
            .expect("reading the pin")
            .expect("an attachment pins the vault schema")
            .fingerprint
    };
    let before = pinned(&mut vault.store());
    {
        let hold = host.begin_read(vault.name()).expect("attached read");
        assert_eq!(hold.content_model().schema(), Some(before.as_str()));
        hold.snapshot()
            .count(&a_count(vault.name()), hold.content_model())
            .expect("count compiled against hold declaration");
    }

    let params = a_count(vault.name())
        .with_by([GroupKey::field("retained"), GroupKey::field("kind")])
        .with_limit(2);
    let first = host.count(&params).unwrap().answer;
    let first = first.report.page().expect("a page of tallies");
    let source = first.counted_at.clone();
    let cursor = first.next.clone().expect("more groups");

    std::fs::write(
        vault.path().join(".norn/schema.yaml"),
        b"version: 1\nfields:\n  created:\n    type: date\n  retained:\n    type: number\n",
    )
    .expect("rewrite the vault schema");
    wait_until(
        "the reload to activate the rewritten schema",
        attach::reload_budget(attach::READY_LIMIT),
        || match host.reload(vault.name()) {
            Ok(_) => Observed::Met(()),
            Err(ReloadRefusal::Unavailable(standing)) => Observed::pending(format!("{standing:?}")),
            Err(refused) => panic!("the reload was refused: {refused:?}"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));

    let after = pinned(&mut vault.store());
    assert_ne!(after, before);
    let hold = host.begin_read(vault.name()).expect("reloaded read");
    assert_eq!(hold.content_model().schema(), Some(after.as_str()));
    hold.snapshot()
        .count(&a_count_by_created(vault.name()), hold.content_model())
        .expect("typed group compiled against reloaded declaration");
    drop(hold);

    let page = host
        .count(&params.clone().with_after(cursor))
        .unwrap()
        .answer;
    assert_eq!(page.reading.trust, TrustState::Ready);
    assert!(page.reading.generation > source.generation);
    let page = page.report.page().expect("a page of tallies");
    assert_eq!(page.counted_at, source);
    assert!(page.moved.is_empty());
    let fresh = host.count(&params).unwrap().answer;
    let fresh = fresh.report.page().expect("a page of tallies");
    assert!(fresh.counted_at.generation > source.generation);
}

/// Counts over an unreadable schema keep answering the cause without starting
/// recoveries, and once corrected on disk a count recovers and compiles against
/// the newly pinned schema.
#[test]
fn unreadable_schema_polled_without_recovery_and_recovered_on_correction() {
    let (_sandbox, vault) = a_measured_vault("host-reads-unreadable-schema");
    let schema = vault.path().join(".norn/schema.yaml");
    std::fs::write(&schema, b"\tinvalid: yaml\n").expect("write an unreadable schema");
    let host = attach_over_the_unreadable_schema(&vault);

    #[cfg(feature = "induced-failure")]
    let recoveries_before = host.evidence().recoveries_run;
    for count in 0..3 {
        let refused = host
            .count(&a_count(vault.name()))
            .expect_err("a count over an unreadable schema answered");
        assert!(
            refused_with_the_unreadable_schema(&refused),
            "count {count} was refused without the cause: {refused:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    #[cfg(feature = "induced-failure")]
    assert_eq!(
        host.evidence().recoveries_run,
        recoveries_before,
        "the counts over an unreadable schema ran a recovery"
    );

    std::fs::write(
        &schema,
        b"version: 1\nfields:\n  created:\n    type: date\n",
    )
    .expect("correct the vault schema");
    let answered = wait_until(
        "a typed count to be served after the schema is corrected",
        attach::read_budget(attach::READY_LIMIT),
        || match host.count(&a_count_by_created(vault.name())) {
            Ok(answered) => Observed::Met(answered),
            Err(refused) if refused.code() == &ReasonCode::HostReadFailed => {
                panic!("the count was compiled against another declaration: {refused:?}")
            }
            Err(refused) => Observed::pending(format!("the count was refused with {refused:?}")),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(answered.answer.reading.trust, TrustState::Ready);
}

#[test]
fn a_count_that_meets_damage_is_untrusted_and_the_entry_rebuilds() {
    let (_sandbox, vault) = a_vault("host-reads-count-damaged");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let damaged_epoch = vault.store().epoch().to_string();

    damage_the_documents_table(&vault.database());

    let refused = wait_until(
        "a count to meet the damage over an entry nothing else holds",
        attach::read_budget(attach::READY_LIMIT),
        || match host.count(&a_count(vault.name())) {
            Err(refused) if refused.code() == &ReasonCode::HostReaderUnavailable => {
                Observed::pending(format!("the count was refused with {refused:?}"))
            }
            Err(refused) => Observed::Met(refused),
            Ok(answered) => panic!("a damaged store answered a count: {answered:?}"),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(
        refused.detail(),
        &ErrorDetail::entry_untrusted(UntrustedReason::store_damaged_rebuilding(
            "the store is damaged"
        ))
    );

    let answered = wait_until(
        "the rebuild to put the entry back into service",
        attach::read_budget(attach::READY_LIMIT),
        || match host.count(&a_count(vault.name())) {
            Ok(answered) => Observed::Met(answered),
            Err(refused) if refused.code() == &ReasonCode::HostReadFailed => {
                panic!("a count over a rebuilding entry failed as a read: {refused:?}")
            }
            Err(refused) => Observed::pending(format!("the count was refused with {refused:?}")),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    assert_eq!(answered.answer.reading.trust, TrustState::Ready);
    assert_ne!(answered.answer.reading.epoch.to_string(), damaged_epoch);
}

/// **The content hash comes from the indexed row**: asking for it opens no
/// file, costs a find no statement and reads no body for a get.
#[test]
fn the_content_hash_column_reads_no_file() {
    let (_sandbox, vault, host) = a_verb_vault("host-reads-content-hash", &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());
    let found = FindParams::new(address(vault.name())).with_limit(1000);
    let hashed = found.clone().with_columns([Column::content_hash()]);
    let gotten = GetParams::new(address(vault.name()), a_target("zz-corpus/zz-crlf"))
        .with_columns([Column::content_hash()]);

    let without = host.find(&found).expect("find answers");
    let window = ReadWindow::open();
    let with = host.find(&hashed).expect("find answers");
    let got = host.get(&gotten).expect("get answers");
    assert_eq!(
        window.finish(),
        ReadTally::default(),
        "a read through norn-fs"
    );

    assert_eq!(with.work.statements, without.work.statements);
    assert_eq!(with.work.documents_hydrated, 0);
    let bytes = std::fs::read(vault.path().join("zz-corpus/zz-crlf.md")).expect("the file");
    let expected = norn_fs::ContentHash::of(&bytes).to_hex();
    let GetReport::Record { document, .. } = got.answer.report else {
        panic!("a record");
    };
    let Some(norn_wire::Content::Known { value, .. }) = document.content_hash else {
        panic!("a known hash, got {:?}", document.content_hash);
    };
    assert_eq!(value.hex(), expected);
}

/// **The host's reader answers each named section as `note#Name` does**,
/// telling a missing name and one two headings match, from the one snapshot.
#[test]
fn named_sections_answer_as_anchored_gets_through_the_hosts_reader() {
    let (_sandbox, vault, host) = a_verb_vault(
        "host-reads-sections",
        &[(
            "zz-sections.md",
            "# Top\n\n## Now, then\none\n\n### Sub\ndeep\n\n## Day\nfirst\n\n## Day\nsecond\n",
        )],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let names = ["Now, then", "top#sub", "day", "Gone", "day-1", "Now, then"];
    let answered = host
        .get(&GetParams::new(address(vault.name()), a_target("zz-sections")).with_sections(names))
        .expect("a get of named sections");
    assert_read_from_its_snapshot(&answered.answer.reading, &vault);
    assert_eq!(
        answered.snapshot.statements_executed(),
        1 + answered.work.statements
    );
    assert_eq!(
        answered.answer.unsatisfied,
        [
            Unsatisfied::ambiguous_section("day", 2),
            Unsatisfied::missing_section("Gone"),
        ]
    );
    let GetReport::Record {
        document, sections, ..
    } = &answered.answer.report
    else {
        panic!("a record");
    };
    assert_eq!(
        document,
        &norn_wire::DocumentRow::new(document.path.clone())
    );
    for (name, section) in names.iter().zip(sections) {
        let anchored = host
            .get(&GetParams::new(
                address(vault.name()),
                a_target(&format!("zz-sections#{name}")),
            ))
            .expect("an anchored get")
            .answer
            .report;
        match (section, anchored) {
            (
                norn_wire::SectionResult::Section { heading, body, .. },
                GetReport::Section {
                    heading: own_heading,
                    body: own_body,
                    ..
                },
            ) => assert_eq!((heading, body), (&own_heading, &own_body), "{name}"),
            (norn_wire::SectionResult::Ambiguous { total: 2, .. }, GetReport::Section { .. }) => {
                assert_eq!(*name, "day");
            }
            (norn_wire::SectionResult::Missing { .. }, GetReport::Record { .. }) => {
                assert_eq!(*name, "Gone");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
    assert_eq!(sections.len(), names.len());
}

/// Core read verbs over one attached vault: find paging & cursor order guard,
/// validate findings, describe facets, get record/section/block/collection,
/// ambiguous & unknown get refusals, and unsatisfied parts across verbs.
#[test]
fn find_validate_describe_get_and_unsatisfied_parts() {
    let (_sandbox, vault, host) = a_verb_vault("host-reads-verbs-core", &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    // Find paging + cursor order refusal.
    let whole = host
        .find(&FindParams::new(address(vault.name())).with_limit(1000))
        .expect("find answers");
    assert_read_from_its_snapshot(&whole.answer.reading, &vault);
    assert!(whole.answer.is_complete());
    assert!(whole.answer.report.page.next.is_none());
    assert_eq!(
        whole.snapshot.statements_executed(),
        1 + whole.work.statements
    );

    let paged = FindParams::new(address(vault.name())).with_limit(3);
    let mut listed = Vec::new();
    let mut after = None;
    let mut first_cursor = None;
    loop {
        let request = match after.take() {
            None => paged.clone(),
            Some(cursor) => paged.clone().with_after(cursor),
        };
        let answered = host.find(&request).expect("a page answers");
        assert_read_from_its_snapshot(&answered.answer.reading, &vault);
        let page = answered.answer.report;
        assert!(page.page.moved.is_empty());
        listed.extend(paths_of(&page));
        match page.page.next {
            Some(next) => {
                first_cursor.get_or_insert_with(|| next.clone());
                after = Some(next);
            }
            None => break,
        }
    }
    assert_eq!(listed, paths_of(&whole.answer.report));
    let refused_order = host
        .find(
            &FindParams::new(address(vault.name()))
                .with_sort(Sort::new(SortKey::field("created"), Direction::Descending))
                .with_limit(3)
                .with_after(first_cursor.expect("cursor")),
        )
        .expect_err("order changed refused");
    assert_eq!(refused_order.code(), &ReasonCode::VaultCursorOrderChanged);

    // Validate findings.
    let validated = host
        .validate(
            &ValidateParams::new(address(vault.name()))
                .with_kinds([FindingKind::FrontmatterUnclosed]),
        )
        .expect("validate answers");
    assert_read_from_its_snapshot(&validated.answer.reading, &vault);
    assert!(validated.answer.is_complete());
    let ValidateReport::Findings { page, .. } = &validated.answer.report else {
        panic!("a validate answered {:?}", validated.answer.report);
    };
    assert_eq!(
        page.rows
            .iter()
            .map(|r| (r.kind, r.path.as_str()))
            .collect::<Vec<_>>(),
        [(FindingKind::FrontmatterUnclosed, "zz-broken/zz-unclosed.md")]
    );
    assert_eq!(
        validated.snapshot.statements_executed(),
        1 + validated.work.statements
    );

    // Describe facets.
    let described = host
        .describe(
            &DescribeParams::new(address(vault.name()))
                .with_facets([FacetKind::DeclaredField, FacetKind::ObservedField]),
        )
        .expect("describe answers");
    assert_read_from_its_snapshot(&described.answer.reading, &vault);
    assert!(described.answer.is_complete());
    let facets = &described.answer.report.rows;
    assert!(facets.iter().any(|f| matches!(
        f,
        Facet::DeclaredField { key, field_type: FieldType::Date, .. } if key == "created"
    )));
    assert!(
        facets
            .iter()
            .any(|f| matches!(f, Facet::ObservedField { key, .. } if key == "created"))
    );

    // Get record, section, block, collection paging.
    let getting = |text: &str| GetParams::new(address(vault.name()), a_target(text));
    let GetReport::Record { document, .. } = got(
        &host,
        &vault,
        &getting("zz-handbook").with_columns([Column::path()]),
    ) else {
        panic!("expected record");
    };
    assert_eq!(document.path.as_str(), "zz-guide/zz-handbook.md");

    let GetReport::Section {
        path,
        heading,
        body,
        ..
    } = got(&host, &vault, &getting("zz-handbook#design notes"))
    else {
        panic!("expected section");
    };
    assert_eq!(path.as_str(), "zz-guide/zz-handbook.md");
    assert_eq!(
        (
            attach::known(&heading).level,
            attach::known(&heading).text.as_str()
        ),
        (2, "Design Notes")
    );
    assert_eq!(
        attach::known(&body).text(),
        "\ndesign body ^design\n\n### Deep\n\ndeep body\n\n"
    );

    let GetReport::Block { block, body, .. } = got(&host, &vault, &getting("zz-handbook#^design"))
    else {
        panic!("expected block");
    };
    assert_eq!(attach::known(&block).id, "design");
    assert_eq!(attach::known(&body).text(), "design body ^design");

    let headings = getting("zz-handbook")
        .with_collection(CollectionSelector::Headings)
        .with_limit(2);
    let heading_texts = |report: GetReport| match report {
        GetReport::Collection {
            page: CollectionPage::Headings { page, .. },
            ..
        } => {
            let page = attach::known(&page).clone();
            (
                page.rows.into_iter().map(|r| r.text).collect::<Vec<_>>(),
                page.next,
            )
        }
        other => panic!("expected headings: {other:?}"),
    };
    let (first, next) = heading_texts(got(&host, &vault, &headings));
    assert_eq!(first, ["Handbook", "Design Notes"]);
    let (second, last) = heading_texts(got(
        &host,
        &vault,
        &headings.clone().with_after(next.expect("next page")),
    ));
    assert_eq!(second, ["Deep", "Last"]);
    assert!(last.is_none());

    // Ambiguous & unknown target refusals.
    let ambiguous = host
        .get(&GetParams::new(
            address(vault.name()),
            a_target("zz-twin#Heading"),
        ))
        .expect_err("ambiguous refused");
    assert_eq!(ambiguous.code(), &ReasonCode::VaultAmbiguousTarget);
    let ErrorDetail::AmbiguousTarget {
        target, head, hint, ..
    } = ambiguous.detail()
    else {
        panic!("unexpected detail: {ambiguous:?}");
    };
    assert_eq!(target, &a_target("zz-twin#Heading"));
    assert_eq!(head.total(), 2);
    assert_eq!(
        head.candidates()
            .iter()
            .map(|c| (c.path.as_str(), c.suffix.as_str()))
            .collect::<Vec<_>>(),
        [
            ("zz-twins/one/zz-twin.md", "one/zz-twin"),
            ("zz-twins/two/zz-twin.md", "two/zz-twin"),
        ]
    );
    assert_eq!(hint, &Hint::resolves(a_target("zz-twin")));

    let unknown = host
        .get(&GetParams::new(
            address(vault.name()),
            a_target("zz-nowhere#^gone"),
        ))
        .expect_err("unknown refused");
    assert_eq!(
        unknown.detail(),
        &ErrorDetail::unknown_target(a_target("zz-nowhere#^gone"))
    );

    // Unsatisfied parts across get, find, count, validate.
    for (target, unsatisfied) in [
        (
            "zz-handbook#nowhere",
            Unsatisfied::missing_section("nowhere"),
        ),
        ("zz-handbook#^gone", Unsatisfied::missing_block("gone")),
    ] {
        let answered = host
            .get(&GetParams::new(address(vault.name()), a_target(target)))
            .expect("missing anchor answers record");
        assert_read_from_its_snapshot(&answered.answer.reading, &vault);
        assert_eq!(answered.answer.unsatisfied, [unsatisfied]);
        assert!(matches!(answered.answer.report, GetReport::Record { .. }));
    }

    // Several targets on one hold: each place, and what each left out.
    let texts = [
        "zz-handbook#design notes",
        "zz-twin#Heading",
        "zz-handbook#^design",
        "zz-nowhere",
        "zz-handbook",
        "zz-handbook#nowhere",
    ];
    let answered = host
        .get(&GetParams::several(
            address(vault.name()),
            texts.map(a_target),
        ))
        .expect("a list answers whatever its targets name");
    assert_read_from_its_snapshot(&answered.answer.reading, &vault);
    assert_eq!(
        answered.snapshot.statements_executed(),
        1 + answered.work.statements,
        "every target is read on the one snapshot"
    );
    assert_eq!(
        answered.answer.unsatisfied,
        [
            Unsatisfied::ambiguous_target(a_target(texts[1])),
            Unsatisfied::missing_target(a_target(texts[3])),
            Unsatisfied::missing_section("nowhere").of_target(a_target(texts[5])),
        ]
    );
    let GetReport::Targets { results, .. } = &answered.answer.report else {
        panic!("expected one result per target");
    };
    let single = |at: usize| {
        let mut report =
            serde_json::to_value(got(&host, &vault, &getting(texts[at]))).expect("a report");
        let report = report.as_object_mut().expect("an object");
        report.remove("rule_sets");
        let shape = report.remove("shape").expect("a shape");
        report.insert("result".into(), shape);
        report.insert("target".into(), texts[at].into());
        serde_json::Value::Object(report.clone())
    };
    for at in [0, 2, 4] {
        assert_eq!(
            serde_json::to_value(&results[at]).expect("a result"),
            single(at)
        );
    }
    assert!(
        matches!(&results[1], norn_wire::GetResult::Ambiguous { head: told, .. }
        if told == head)
    );

    let found_missing = host
        .find(
            &FindParams::new(address(vault.name()))
                .with_predicates([Predicate::missing("zz-no-such-key")]),
        )
        .expect("unknown key answers");
    assert!(found_missing.answer.report.page.rows.is_empty());
    assert!(matches!(
        found_missing.answer.unsatisfied.as_slice(),
        [Unsatisfied::UnknownPredicateKey { key, .. }] if key == "zz-no-such-key"
    ));

    let counted_missing = host
        .count(&a_count(vault.name()).with_predicates([Predicate::missing("zz-no-such-key")]))
        .expect("unknown key answers");
    assert!(matches!(
        counted_missing.answer.unsatisfied.as_slice(),
        [Unsatisfied::UnknownPredicateKey { key, .. }] if key == "zz-no-such-key"
    ));

    let resolving = a_target("zz-handbook");
    let validated_resolves = host
        .validate(
            &ValidateParams::new(address(vault.name()))
                .with_predicates([Predicate::resolves(resolving.clone())]),
        )
        .expect("validate resolves answers");
    assert_eq!(
        validated_resolves.answer.unsatisfied,
        [Unsatisfied::resolves_not_applicable(resolving)]
    );
}

#[test]
fn a_find_ordered_over_mixed_offsets_is_advised() {
    let by_created = |name: &VaultName| {
        FindParams::new(address(name))
            .with_sort(Sort::new(SortKey::field("created"), Direction::Ascending))
            .with_limit(5)
    };
    {
        let (_sandbox, vault, host) = a_verb_vault("host-reads-find-stated", &[]);
        let _lease = attach::attach_and_wait(&host, vault.name());
        let stated = host
            .find(&by_created(vault.name()))
            .expect("a find ordered by a date answers");
        assert!(stated.answer.advisories.is_empty());
    }
    let (_sandbox, vault, host) = a_verb_vault(
        "host-reads-find-mixed",
        &[(
            "zz-dated/zz-unstated.md",
            "---\ncreated: \"2026-03-05\"\n---\nunstated\n",
        )],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());
    let mixed = host
        .find(&by_created(vault.name()))
        .expect("a find ordered by a date answers");
    assert_read_from_its_snapshot(&mixed.answer.reading, &vault);
    assert_eq!(
        mixed.answer.advisories,
        [AnswerAdvisory::mixed_offset("created", ComparedBy::Sort)]
    );
    let grouped = host
        .count(&CountParams::new(address(vault.name())).with_by([GroupKey::field("created")]))
        .expect("a count grouped by a date answers");
    assert_eq!(
        grouped.answer.advisories,
        [AnswerAdvisory::mixed_offset("created", ComparedBy::Group)]
    );
    let bounded = host
        .validate(
            &ValidateParams::new(address(vault.name()))
                .with_predicates([Predicate::after("created", "2000-01-01T00:00:00Z")]),
        )
        .expect("a validate bounded by a date answers");
    assert_eq!(
        bounded.answer.advisories,
        [AnswerAdvisory::mixed_offset(
            "created",
            ComparedBy::Predicate
        )]
    );
}

/// `describe` reports creation rules, inbox, field shapes, rules, and any-of
/// selector spellings; `validate --rule` selects a declared rule and refuses
/// an unknown rule.
#[test]
fn describe_schema_facets_and_validate_by_rule() {
    const COMBINED_SCHEMA: &str = "\
version: 1
fields:
  created: {type: date, shape: single}
creatable:
  task:
    target: \"tasks/{{var.project}}-{{seq}}.md\"
    variables: [project]
inbox:
  target: \"inbox/{{date}}-{{seq}}.md\"
rules:
  chores:
    match: {frontmatter: {type: [task, chore, task], rank: [1.50, 1, \"1\"]}}
    required:
      status:
  tasks:
    severity: error
    match: {frontmatter: {type: task}}
    required:
      status: {default: todo}
    one_of:
      status: {values: [todo, done]}
";
    let (_sandbox, vault, host) = a_verb_vault(
        "host-reads-schema-facets",
        &[
            ("zz-tasks/unset.md", "---\ntype: task\n---\n# Unset\n"),
            (
                "zz-tasks/stalled.md",
                "---\ntype: task\nstatus: stalled\n---\n# Stalled\n",
            ),
            (
                "zz-tasks/done.md",
                "---\ntype: task\nstatus: done\n---\n# Done\n",
            ),
        ],
    );
    std::fs::write(vault.path().join(".norn/schema.yaml"), COMBINED_SCHEMA)
        .expect("write combined schema");
    let _lease = attach::attach_and_wait(&host, vault.name());

    let creation = host
        .describe(
            &DescribeParams::new(address(vault.name()))
                .with_facets([FacetKind::CreationRule, FacetKind::Inbox]),
        )
        .expect("describe creation answers");
    assert_eq!(
        creation.answer.report.rows,
        vec![
            Facet::creation_rule(
                "task",
                "tasks/{{var.project}}-{{seq}}.md",
                vec!["project".to_string()],
                norn_wire::ValueMap::default(),
                None,
            ),
            Facet::inbox("inbox/{{date}}-{{seq}}.md"),
        ]
    );

    let strings = |values: &[&str]| values.iter().map(|v| (*v).to_string()).collect();
    let rules = host
        .describe(
            &DescribeParams::new(address(vault.name()))
                .with_facets([FacetKind::Rule, FacetKind::DeclaredField]),
        )
        .expect("describe rules answers");
    assert_eq!(
        rules.answer.report.rows,
        vec![
            Facet::declared_field("created", FieldType::Date, Some(FieldShape::Single)),
            Facet::rule(
                SchemaRule::new("chores", Severity::Warning)
                    .with_match(RuleMatch::new(
                        [
                            ("rank".to_string(), strings(&["1.5", "1", "1"])),
                            ("type".to_string(), strings(&["task", "chore", "task"])),
                        ],
                        None,
                    ))
                    .with_required("status", None),
            ),
            Facet::rule(
                SchemaRule::new("tasks", Severity::Error)
                    .with_match(RuleMatch::new(
                        [("type".to_string(), vec!["task".to_string()])],
                        None,
                    ))
                    .with_required("status", Some(AuthoredValue::string("todo")))
                    .with_one_of(
                        "status",
                        RuleClosedSet::new(["todo".to_string(), "done".to_string()], []),
                    ),
            ),
        ]
    );

    let validating = || ValidateParams::new(address(vault.name()));
    for params in [
        validating().with_rule("unknown_rule"),
        validating().with_rule("unknown_rule").summarized(),
    ] {
        let refused = host.validate(&params).expect_err("unknown rule refused");
        assert_eq!(refused.code(), &ReasonCode::VaultUnknownRule);
        assert_eq!(refused.detail(), &ErrorDetail::unknown_rule("unknown_rule"));
    }

    let answered = host
        .validate(&validating().with_rule("tasks"))
        .expect("declared rule answers");
    let ValidateReport::Findings {
        page, rule_sets, ..
    } = &answered.answer.report
    else {
        panic!("expected findings");
    };
    assert_eq!(
        page.rows
            .iter()
            .map(|r| (
                r.kind,
                r.path.as_str(),
                r.target.as_deref(),
                r.value.as_ref().map(|v| v.text()),
                r.severity,
            ))
            .collect::<Vec<_>>(),
        [
            (
                FindingKind::NotOneOf,
                "zz-tasks/stalled.md",
                Some("status"),
                Some("stalled"),
                Severity::Error
            ),
            (
                FindingKind::RequiredMissing,
                "zz-tasks/unset.md",
                Some("status"),
                None,
                Severity::Error
            ),
        ]
    );
    let [set] = &rule_sets[..] else {
        panic!("the page cites {rule_sets:?}");
    };
    assert_eq!(set.rules, ["tasks"]);
    assert!(page.rows.iter().all(|row| row.rule_set == Some(set.id)));

    let tallied = host
        .validate(&validating().with_rule("tasks").summarized())
        .expect("summary answers");
    let ValidateReport::Summary { by_kind, .. } = &tallied.answer.report else {
        panic!("expected summary");
    };
    assert_eq!(
        by_kind,
        &[
            KindTally::new(FindingKind::NotOneOf, Severity::Error, 1),
            KindTally::new(FindingKind::RequiredMissing, Severity::Error, 1),
        ]
    );
}

/// Dot-led paths are excluded from the vault, tags in refused frontmatter
/// blocks are still queryable unplaced, and rows judged without frontmatter
/// carry the finding explaining why.
#[test]
fn dot_led_paths_refused_block_tags_and_unread_frontmatter() {
    let (_sandbox, vault, host) = a_verb_vault(
        "host-reads-edge-documents",
        &[
            (
                "zz-dots/zz-linker.md",
                "# Linker\n\n[[zz-dot-live]] and [[zz-dot-trashed]]\n",
            ),
            ("zz-dots/zz-dot-live.md", "# Live\n"),
            (".trash/zz-dot-live.md", "# Trashed copy\n\n#zzdottedtag\n"),
            (".trash/zz-dot-trashed.md", "# Trashed\n\n#zzdottedtag\n"),
            ("zz-dots/.zz-draft.md", "# Draft\n\n#zzdottedtag\n"),
            (".github/zz-readme.md", "# Readme\n\n#zzdottedtag\n"),
            (
                "zz-refused/zz-refused.md",
                "---\nbase: &b {title: x}\n? <<\n: *b\ntags: [zzrefusedtag]\n---\nbody\n",
            ),
            (
                "zz-broken/zz-unreadable.md",
                "---\ncreated: : :\n---\nbody\n",
            ),
        ],
    );
    let _lease = attach::attach_and_wait(&host, vault.name());

    // Dot-led paths ignored.
    let answered = host
        .validate(
            &ValidateParams::new(address(vault.name()))
                .with_kinds([FindingKind::Broken, FindingKind::Ambiguous]),
        )
        .expect("validate answers");
    let ValidateReport::Findings { page, .. } = &answered.answer.report else {
        panic!("expected findings");
    };
    let linker: Vec<_> = page
        .rows
        .iter()
        .filter(|row| row.path.as_str() == "zz-dots/zz-linker.md")
        .map(|row| (row.kind, row.target.as_deref()))
        .collect();
    assert_eq!(linker, [(FindingKind::Broken, Some("zz-dot-trashed"))]);
    assert!(
        paths_of(
            &host
                .find(
                    &FindParams::new(address(vault.name()))
                        .with_predicates([Predicate::tag("zzdottedtag")]),
                )
                .expect("find answers")
                .answer
                .report
        )
        .is_empty()
    );
    for target in [".trash/zz-dot-trashed", "zz-dots/.zz-draft"] {
        let refused = host
            .get(&GetParams::new(address(vault.name()), a_target(target)))
            .expect_err("dot-led refused");
        assert_eq!(
            refused.detail(),
            &ErrorDetail::unknown_target(a_target(target))
        );
    }

    // Refused block tags found unplaced.
    let found = host
        .find(
            &FindParams::new(address(vault.name()))
                .with_predicates([Predicate::tag("zzrefusedtag")]),
        )
        .expect("tag find answers");
    assert_eq!(paths_of(&found.answer.report), ["zz-refused/zz-refused.md"]);
    let GetReport::Collection {
        page: norn_wire::CollectionPage::Tags { page, .. },
        ..
    } = got(
        &host,
        &vault,
        &GetParams::new(address(vault.name()), a_target("zz-refused/zz-refused"))
            .with_collection(CollectionSelector::Tags),
    )
    else {
        panic!("expected tags collection");
    };
    let [row] = attach::known(&page).rows.as_slice() else {
        panic!("expected one tag");
    };
    assert_eq!((row.name.as_str(), row.span), ("zzrefusedtag", None));

    // Unread frontmatter carries its finding in find projections & filters.
    let unread = [
        ("zz-broken/zz-unclosed.md", FindingKind::FrontmatterUnclosed),
        (
            "zz-broken/zz-unreadable.md",
            FindingKind::FrontmatterUnreadable,
        ),
    ];
    let at = || FindParams::new(address(vault.name()));
    let sorted = at().with_sort(Sort::new(SortKey::field("created"), Direction::Ascending));
    let found = host
        .find(&sorted.with_columns([Column::findings()]).with_limit(1000))
        .expect("find answers");
    for (path, kind) in unread {
        let row = found
            .answer
            .report
            .page
            .rows
            .iter()
            .find(|row| row.path.as_str() == path)
            .expect("unread document present");
        assert!(
            attach::known(row.findings.as_ref().expect("findings"))
                .items
                .iter()
                .any(|finding| finding.kind == kind)
        );
    }
    // Its fields are unknown, so none is missing.
    let missing = host
        .find(
            &at()
                .with_predicates([Predicate::missing("created")])
                .with_limit(1000),
        )
        .expect("find answers");
    let missing = paths_of(&missing.answer.report);
    assert!(
        unread
            .iter()
            .all(|(path, _)| !missing.iter().any(|at| at == path))
    );
    for (path, kind) in unread {
        let found = host
            .find(&at().with_predicates([Predicate::has_finding(kind)]))
            .expect("find by finding answers");
        assert!(paths_of(&found.answer.report).iter().any(|p| p == path));
    }
}

#[test]
fn a_read_issued_after_an_edit_answers_it_and_none_is_refused_meanwhile() {
    let (_sandbox, vault) = a_vault("host-reads-after-an-edit");
    let host = vault.host();
    let _lease = attach::attach_and_wait(&host, vault.name());
    let committed_before = committed_generation(&vault);

    let folder = vault.path().join("zz-burst");
    std::fs::create_dir_all(&folder).expect("create the burst's folder");
    const BURST: usize = 200;
    for index in 0..BURST {
        std::fs::write(
            folder.join(format!("zz-burst-{index:03}.md")),
            format!("# Burst {index}\n\nwritten after ready ^burst{index}\n"),
        )
        .expect("write a burst document");
    }
    let last = a_target(&format!("zz-burst-{:03}", BURST - 1));

    let deadline = std::time::Instant::now() + attach::READY_LIMIT;
    let answered = loop {
        match host.get(&GetParams::new(address(vault.name()), last.clone())) {
            Ok(answered) => break answered,
            Err(refused) => assert_eq!(
                refused.detail(),
                &ErrorDetail::unknown_target(last.clone()),
                "a read issued after an edit was refused rather than answered: {refused:?}"
            ),
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert!(matches!(
        answered.answer.reading.trust,
        TrustState::Ready
            | TrustState::Warming {
                phase: WarmingPhase::Healing,
                ..
            }
    ));
    let GetReport::Record { document, .. } = &answered.answer.report else {
        panic!("expected record");
    };
    assert_eq!(
        document.path.as_str(),
        format!("zz-burst/zz-burst-{:03}.md", BURST - 1)
    );
    let generation = answered.answer.reading.generation;
    assert!(committed_before < generation && generation <= committed_generation(&vault));
}

#[test]
fn a_gets_sections_and_blocks_are_the_text_layers_reading() {
    let (_sandbox, vault, host) = a_verb_vault("host-reads-get-text", &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    let mut paths = Vec::new();
    attach::for_each_derived_path(&mut vault.store(), |path| {
        paths.push(path.as_str().to_string());
    });
    let (mut sections, mut blocks) = (0, 0);
    for path in paths {
        let Ok(source) = std::fs::read_to_string(vault.path().join(&path)) else {
            continue;
        };
        let document = norn_text::Document::parse(&source);
        let body = document.body();
        let scan = document.scan_body();
        let getting = |anchor: &str| {
            GetParams::new(address(vault.name()), a_target(&format!("{path}#{anchor}")))
        };

        for heading in scan.headings() {
            if heading.text.is_empty() || heading.text.starts_with('^') {
                continue;
            }
            let span = norn_text::resolve_section(
                scan.headings(),
                body,
                norn_text::SectionAddress::first(&heading.text),
            )
            .expect("a heading's own text names a section");
            let GetReport::Section {
                heading: answered,
                body: text,
                ..
            } = got(&host, &vault, &getting(&heading.text))
            else {
                panic!("`{path}#{}` answered no section", heading.text);
            };
            assert_eq!(
                attach::known(&answered).text,
                scan.headings()[span.heading].text
            );
            assert_body(
                attach::known(&text),
                &body[span.body_start..span.end],
                &path,
            );
            sections += 1;
        }

        let mut seen = std::collections::BTreeSet::new();
        for definition in scan.block_ids() {
            if !seen.insert(definition.id.clone()) {
                continue;
            }
            let extent = scan.block_extent(definition.span.byte_offset);
            let GetReport::Block { body: text, .. } =
                got(&host, &vault, &getting(&format!("^{}", definition.id)))
            else {
                panic!("`{path}#^{}` answered no block", definition.id);
            };
            assert_body(attach::known(&text), &body[extent], &path);
            blocks += 1;
        }
    }
    assert!(sections > 0 && blocks > 0);
}

/// Snapshot bodies match `norn-text` byte for byte up to the ceiling, and
/// every read verb (find, count, get, validate, describe, search) runs with
/// zero `norn-fs` file reads on its thread.
#[test]
fn snapshot_bodies_and_every_read_verb_read_no_file_on_thread() {
    let (_sandbox, vault, host) = a_verb_vault("host-reads-zero-fs", &[]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    let mut bodies = std::collections::BTreeMap::new();
    attach::for_each_derived_path(&mut vault.store(), |path| {
        let source = std::fs::read_to_string(vault.path().join(path.as_str()))
            .expect("a derived document reads as text");
        let body = norn_text::Document::parse(&source).body().to_string();
        bodies.insert(path.as_str().to_string(), body);
    });
    assert!(written().iter().all(|(path, _)| bodies.contains_key(*path)));

    let window = ReadWindow::open();
    let found = host
        .find(
            &FindParams::new(address(vault.name()))
                .with_columns([Column::body()])
                .with_limit(1000),
        )
        .expect("find answers");
    let mut gotten = Vec::new();
    for path in bodies.keys() {
        gotten.push((
            path.clone(),
            got(
                &host,
                &vault,
                &GetParams::new(address(vault.name()), a_target(path))
                    .with_columns([Column::body()]),
            ),
        ));
    }
    assert_eq!(window.finish(), ReadTally::default());
    assert!(found.answer.report.page.next.is_none());
    let mut listed = paths_of(&found.answer.report);
    listed.sort();
    assert_eq!(listed, bodies.keys().cloned().collect::<Vec<_>>());
    for row in &found.answer.report.page.rows {
        let path = row.path.as_str();
        assert_body(
            attach::known(row.body.as_ref().expect("body")),
            &bodies[path],
            path,
        );
    }
    for (path, report) in &gotten {
        let GetReport::Record { document, .. } = report else {
            panic!("expected record");
        };
        assert_body(
            attach::known(document.body.as_ref().expect("body")),
            &bodies[path],
            path,
        );
    }

    let at = || address(vault.name());
    type Verb<'a> = Box<dyn Fn() -> usize + 'a>;
    let verbs: [(&str, Verb<'_>); 6] =
        [
            (
                "find",
                Box::new(|| {
                    host.find(&FindParams::new(at()).with_columns([Column::body()]))
                        .expect("find")
                        .answer
                        .report
                        .page
                        .rows
                        .len()
                }),
            ),
            (
                "count",
                Box::new(|| {
                    host.count(&a_count(vault.name()))
                        .expect("count")
                        .answer
                        .report
                        .page()
                        .expect("a page of tallies")
                        .rows
                        .len()
                }),
            ),
            (
                "get",
                Box::new(|| {
                    let g = got(
                        &host,
                        &vault,
                        &GetParams::new(at(), a_target("zz-guide/zz-handbook.md"))
                            .with_columns([Column::body()]),
                    );
                    usize::from(matches!(g, GetReport::Record { .. }))
                }),
            ),
            (
                "validate",
                Box::new(|| {
                    match host
                        .validate(&ValidateParams::new(at()))
                        .expect("validate")
                        .answer
                        .report
                    {
                        ValidateReport::Findings { page, .. } => page.rows.len(),
                        other => panic!("unexpected {other:?}"),
                    }
                }),
            ),
            (
                "describe",
                Box::new(|| {
                    host.describe(&DescribeParams::new(at()))
                        .expect("describe")
                        .answer
                        .report
                        .rows
                        .len()
                }),
            ),
            (
                "search",
                Box::new(|| {
                    host.search(&SearchParams::new(at(), "body").with_rungs(
                        RungSelection::exactly(RungSet::of([Rung::Lexical]).expect("a ladder")),
                    ))
                    .expect("search")
                    .answer
                    .report
                    .page
                    .rows
                    .len()
                }),
            ),
        ];
    for (verb, read) in &verbs {
        let window = ReadWindow::open();
        let answered = read();
        let reads = window.finish();
        assert!(answered > 0, "the {verb} answered no row");
        assert_eq!(reads, ReadTally::default(), "{verb} read through norn-fs");
    }

    // Control: a direct norn-fs read moves the window.
    let window = ReadWindow::open();
    norn_fs::read_and_hash(vault.path(), Path::new("zz-guide/zz-handbook.md"))
        .expect("reading a document");
    let reached = window.finish();
    assert!(reached.document_opens > 0 && reached.stats > 0);
}

/// Stored finding positions below zero and invalid heading/block/link/tag
/// offsets trigger store-damaged-rebuilding and recover on rebuild.
#[test]
fn stored_position_and_offset_damage_rebuilds_the_entry() {
    let (_sandbox, vault, host) = a_verb_vault("host-reads-row-damage", &[CAFE]);
    let _lease = attach::attach_and_wait(&host, vault.name());

    let validate_params =
        ValidateParams::new(address(vault.name())).with_kinds([FindingKind::FrontmatterUnclosed]);
    host.validate(&validate_params).expect("validate answers");
    rewrite_one_row(
        &vault.database(),
        "UPDATE findings SET span_line = 1, span_column = 1, span_offset = -1 WHERE path = ?1",
        "zz-broken/zz-unclosed.md",
    );
    assert_untrusted_until_rebuilt("a finding below zero", &host, vault.name(), || {
        host.validate(&validate_params)
    });

    let section = GetParams::new(address(vault.name()), a_target("zz-cafe#Café ☕"));
    let block = GetParams::new(address(vault.name()), a_target("zz-cafe#^cafe"));
    let collection =
        |of| GetParams::new(address(vault.name()), a_target("zz-cafe")).with_collection(of);
    let (links, tags) = (
        collection(CollectionSelector::Links),
        collection(CollectionSelector::Tags),
    );
    assert!(matches!(
        got(&host, &vault, &section),
        GetReport::Section { .. }
    ));
    assert!(matches!(
        got(&host, &vault, &block),
        GetReport::Block { .. }
    ));
    for params in [&links, &tags] {
        assert!(matches!(
            got(&host, &vault, params),
            GetReport::Collection { .. }
        ));
    }

    let cases = [
        ("headings", "body_offset = 6", &section, "inside the `é`"),
        ("headings", "body_offset = -1", &section, "below zero"),
        (
            "headings",
            "span_offset = -1",
            &section,
            "a heading below zero",
        ),
        (
            "headings",
            "span_offset = 15, body_offset = 0",
            &section,
            "a body starting before its heading",
        ),
        ("blocks", "span_offset = 20", &block, "inside the `é`"),
        ("blocks", "span_offset = -1", &block, "below zero"),
        ("blocks", "span_offset = 4096", &block, "past the body"),
        ("links", "span_offset = -1", &links, "a link below zero"),
        (
            "document_tags",
            "span_offset = -1",
            &tags,
            "a tag below zero",
        ),
    ];
    for (table, set, params, what) in cases {
        rewrite_a_cafe_row(&vault.database(), table, set);
        assert_untrusted_until_rebuilt(&format!("{table} {what}"), &host, vault.name(), || {
            host.get(params)
        });
    }
}
