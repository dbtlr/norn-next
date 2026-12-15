//! End-to-end verification of the expanded profiling spans and performance
//! counters across warm reads, warm writes, schema reloads, and store
//! verification.
//!
//! Kept in its own integration test binary so the process-wide profiling
//! session runs in an isolated process without concurrent test threads opening
//! spans in the same recording.
#![cfg(all(unix, feature = "induced-failure"))]
#![allow(clippy::disallowed_methods)]

mod attach;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use norn_testkit::process::Sandbox;
use norn_wire::{
    ApplyMode, AuthoredValue, CountParams, DocumentPath, FieldChange, FindParams, GetParams,
    GroupKey, MoveParams, MoveSubject, NewParams, ReloadParams, ResolutionTarget, Rung,
    RungSelection, RungSet, SearchParams, SetParams, ValidateParams, VaultAddress, WriteTarget,
};

const LABELS: &[&str] = &[
    "read.establish",
    "read.prepare",
    "read.execute",
    "read.find.plan",
    "read.find.page",
    "read.find.hydrate",
    "read.get.resolve",
    "read.get.hydrate",
    "read.search.lexical",
    "read.count.source",
    "read.count.retained",
    "read.validate",
    "write.plan.expand",
    "write.plan.compose",
    "write.plan.cascade",
    "write.plan.links",
    "write.apply.observe",
    "write.apply.recompose",
    "write.apply.links",
    "write.apply.schema_judge",
    "write.apply.stage",
    "write.apply.publish",
    "write.apply.commit",
    "write.reload.pin",
    "write.reload.derive",
    "verify.read_only",
    "verify.integrity_check",
    "verify.foreign_keys",
    "verify.sub_fingerprints",
    "verify.vacuum_into",
    "verify.fts_check",
];

#[test]
fn warm_reads_writes_reload_and_verification_record_profiling_spans_and_perf_counters() {
    let sandbox =
        Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), "profiling-spans").expect("sandbox");
    let root = sandbox.work_dir().join("attached");
    std::fs::create_dir_all(root.join("vault/.norn")).expect("vault dirs");
    std::fs::write(
        root.join("vault/alpha.md"),
        "---\nstatus: draft\nowner: team\n---\n# Alpha\n\nsignalword [[beta]]\n",
    )
    .expect("alpha");
    std::fs::write(
        root.join("vault/beta.md"),
        "---\nstatus: active\nowner: team\n---\n# Beta\n\nreference body\n",
    )
    .expect("beta");
    std::fs::write(
        root.join("vault/.norn/schema.yaml"),
        "version: 1\nfields:\n  status:\n    type: text\n",
    )
    .expect("initial schema");

    let vault = attach::Vault::adopt(&root);
    let host = vault.host();
    let _demand = host.demand(vault.name()).expect("demand");
    attach::wait_for_ready(&host, vault.name(), Duration::from_secs(10));

    let address = VaultAddress::name(vault.name().clone());
    let perf_before = norn_host::Host::evidence(&host).perf;

    let recording =
        norn_store::profiling::start_filtering(LABELS).expect("start profiling recording");

    // Warm reads: get, find, search, single-key count, multi-key count, validate.
    host.get(&GetParams::new(
        address.clone(),
        ResolutionTarget::new("alpha.md").expect("target"),
    ))
    .expect("get");
    host.find(&FindParams::new(address.clone())).expect("find");
    host.search(
        &SearchParams::new(address.clone(), "signalword").with_rungs(RungSelection::exactly(
            RungSet::of([Rung::Lexical]).expect("lexical"),
        )),
    )
    .expect("search");
    host.count(&CountParams::new(address.clone()).with_by([GroupKey::field("status")]))
        .expect("single-key count");
    host.count(
        &CountParams::new(address.clone())
            .with_by([GroupKey::field("status"), GroupKey::field("owner")]),
    )
    .expect("multi-key count");
    host.validate(&ValidateParams::new(address.clone()))
        .expect("validate");

    // Warm writes: set, new, move (exercises cascade + links + stage + publish + commit).
    host.set(SetParams::new(
        address.clone(),
        ApplyMode::Apply,
        WriteTarget::path(DocumentPath::new("alpha.md").expect("alpha")),
        vec![FieldChange::set("status", AuthoredValue::string("done"))],
    ))
    .expect("admit set")
    .wait()
    .expect("apply set");

    host.new_document(NewParams::new(
        address.clone(),
        ApplyMode::Apply,
        DocumentPath::new("gamma.md").expect("gamma"),
        "---\nstatus: draft\n---\n# Gamma\n",
    ))
    .expect("admit new")
    .wait()
    .expect("apply new");

    host.move_path(MoveParams::new(
        address.clone(),
        ApplyMode::Apply,
        MoveSubject::document(
            DocumentPath::new("beta.md").expect("beta"),
            DocumentPath::new("beta-moved.md").expect("beta-moved"),
        ),
    ))
    .expect("admit move")
    .wait()
    .expect("apply move");

    // Schema-changing reload.
    std::fs::write(
        root.join("vault/.norn/schema.yaml"),
        "version: 1\nfields:\n  status:\n    type: text\n  owner:\n    type: text\n",
    )
    .expect("updated schema");
    host.vault_reload(&ReloadParams::new(address))
        .expect("vault reload")
        .expect("reload succeeded");

    let perf_before_verify = norn_host::Host::evidence(&host).perf;

    // Store verification over the live database.
    let store = vault.store();
    let verification = store.verification_source().verify(|_| {});
    assert!(
        matches!(verification, norn_store::Verification::Sound),
        "expected Sound verification, got {verification:?}"
    );
    drop(store);

    let report = recording.finish();
    let perf_after = norn_host::Host::evidence(&host).perf;

    assert_eq!(report.unknown_labels, 0);
    assert_eq!(report.unfinished_spans, 0);

    let calls: BTreeMap<&str, u64> = report
        .entries
        .iter()
        .map(|entry| (entry.label, entry.calls))
        .collect();
    for &label in LABELS {
        assert!(
            calls.get(label).copied().unwrap_or(0) > 0,
            "expected span `{label}` to fire at least once; observed: {calls:?}"
        );
    }

    assert!(
        perf_after.read_budget_warm_reuses > perf_before.read_budget_warm_reuses,
        "expected warm connection reuses to advance: before={perf_before:?}, after={perf_after:?}"
    );
    assert_eq!(
        perf_before_verify.statements_prepared_uncached, perf_before.statements_prepared_uncached,
        "expected cached snapshot reads and writes to incur zero uncached prepares: before={perf_before:?}, before_verify={perf_before_verify:?}"
    );
    assert!(
        perf_after.statements_prepared_uncached > perf_before_verify.statements_prepared_uncached,
        "expected one-shot verification queries to advance uncached prepares: before_verify={perf_before_verify:?}, after={perf_after:?}"
    );
    assert!(
        perf_after.statements_prepared_cached > perf_before.statements_prepared_cached,
        "expected cached read and write prepares to advance: before={perf_before:?}, after={perf_after:?}"
    );
}
