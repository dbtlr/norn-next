//! **`search` through the host, end to end**: a real vault, a real attachment,
//! the semantic engine the host composes over it, and the ladder a request
//! selects resolved against what the host holds when it answers.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use norn_host::{
    Answered, DemandLease, ProductionEntryOps, RRF_K, SearchCost, SemanticEngines, SemanticStatus,
};
use norn_store::LexicalQuery;
use norn_testkit::process::Sandbox;
use norn_testkit::wait::{Budget, Observed, wait_until};
use norn_wire::{
    AnswerAdvisory, Cursor, CursorKey, CursorOrderChanged, ErrorDetail, ErrorEnvelope, Freshness,
    FusionMethod, HitExplanation, LadderDeclaration, ModelIdentity, Moved, PagedRows, Predicate,
    ReasonCode, Rung, RungReport, RungSelection, RungSet, RungSkipReason, ScoringMethod,
    SearchParams, SearchReport, TrustState, VaultAddress,
};

use crate::attach;

const DOCUMENTS: &[(&str, &str)] = &[
    ("docs/alpha.md", "alpha alpha alpha\n"),
    ("docs/mixed.md", "alpha bravo\n"),
    ("docs/bravo.md", "bravo bravo\n"),
    ("docs/charlie.md", "charlie alpha charlie charlie\n"),
    ("docs/lone.md", "lone words here\n"),
    ("keep/kept.md", "kept alpha words\n"),
    ("keep/other.md", "bravo kept\n"),
];

fn a_vault(label: &str, config: Option<&str>) -> (Sandbox, attach::Vault) {
    a_vault_holding(label, DOCUMENTS, config)
}

fn a_vault_holding<P: AsRef<str>, B: AsRef<str>>(
    label: &str,
    documents: &[(P, B)],
    config: Option<&str>,
) -> (Sandbox, attach::Vault) {
    let sandbox = Sandbox::new(Path::new(env!("CARGO_TARGET_TMPDIR")), label).expect("a sandbox");
    let root = sandbox.work_dir().join("attached");
    let vault = root.join("vault");
    for (path, body) in documents {
        let (path, body) = (path.as_ref(), body.as_ref());
        let at = vault.join(path);
        std::fs::create_dir_all(at.parent().expect("a parent")).expect("a document directory");
        std::fs::write(at, body).expect("a document");
    }
    std::fs::create_dir_all(vault.join(".norn")).expect("the control directory");
    std::fs::write(vault.join(".norn/schema.yaml"), attach::SCHEMA).expect("the vault schema");
    if let Some(config) = config {
        std::fs::write(vault.join(".norn/config.toml"), config).expect("the vault config");
    }
    (sandbox, attach::Vault::adopt(&root).unmeasured())
}

struct Serving {
    host: attach::ServingHost,
    engines: Arc<SemanticEngines>,
    _lease: DemandLease<ProductionEntryOps>,
}

fn serve(vault: &attach::Vault) -> Serving {
    let (host, engines) = vault.host_with_semantic();
    let lease = attach::attach_and_wait(&host, vault.name());
    let serving = Serving {
        host,
        engines,
        _lease: lease,
    };
    settled_engine(&serving, vault);
    serving
}

fn settled_engine(serving: &Serving, vault: &attach::Vault) {
    let params =
        norn_wire::StatusParams::new().with_vault(VaultAddress::name(vault.name().clone()));
    wait_until(
        "the engine to leave preparing and catch up",
        attach::read_budget(attach::READY_LIMIT),
        || match serving.host.vault_status(&params) {
            Ok(norn_wire::StatusReport::Vault { status, .. }) => match status.engine {
                norn_wire::EngineStatus::Preparing {} => {
                    Observed::pending("the engine is preparing".to_string())
                }
                norn_wire::EngineStatus::On {
                    freshness: Some(Freshness::Trailing { generations: 0, .. }),
                    ..
                }
                | norn_wire::EngineStatus::Off {}
                | norn_wire::EngineStatus::SelfDisabled { .. } => Observed::Met(()),
                other => Observed::pending(format!("the engine reports {other:?}")),
            },
            other => Observed::pending(format!("the status answered {other:?}")),
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
}

fn searching(vault: &attach::Vault, query: &str) -> SearchParams {
    SearchParams::new(VaultAddress::name(vault.name().clone()), query)
}

fn exactly(rungs: impl IntoIterator<Item = Rung>) -> RungSelection {
    RungSelection::exactly(RungSet::of(rungs).expect("a ladder"))
}

fn answered(serving: &Serving, params: &SearchParams) -> Answered<SearchReport, SearchCost> {
    serving
        .host
        .search(params)
        .unwrap_or_else(|refusal| panic!("a search of {params:?}: {refusal:?}"))
}

fn refused(serving: &Serving, params: &SearchParams) -> ErrorEnvelope {
    serving.host.search(params).expect_err("a refused search")
}

fn paths(answer: &Answered<SearchReport, SearchCost>) -> Vec<String> {
    answer
        .answer
        .report
        .page
        .rows
        .iter()
        .map(|hit| hit.path.as_str().to_string())
        .collect()
}

fn skipped(answer: &Answered<SearchReport, SearchCost>) -> Vec<&AnswerAdvisory> {
    answer
        .answer
        .advisories
        .iter()
        .filter(|advisory| matches!(advisory, AnswerAdvisory::RungSkipped { .. }))
        .collect()
}

fn drained(serving: &Serving, params: &SearchParams, limit: u32) -> Vec<(String, f64)> {
    let mut hits = Vec::new();
    let mut request = params.clone().with_limit(limit);
    loop {
        let page = answered(serving, &request);
        assert!(page.answer.report.page.moved.is_empty());
        hits.extend(
            page.answer
                .report
                .page
                .rows
                .iter()
                .map(|hit| (hit.path.as_str().to_string(), hit.score.get())),
        );
        match page.answer.report.page.next.clone() {
            Some(next) => request = request.with_after(next),
            None => break,
        }
    }
    hits
}

fn sidecar_state(serving: &Serving, vault: &attach::Vault) -> norn_semantic::SidecarRevision {
    match serving.engines.status(vault.name()) {
        SemanticStatus::On { sidecar, .. } => sidecar,
        other => panic!("the engine is not on: {other:?}"),
    }
}

fn on_the_sidecar<T>(
    vault: &attach::Vault,
    statements: impl FnOnce(&norn_db::rusqlite::Connection) -> Result<T, norn_db::rusqlite::Error>,
) -> T {
    match norn_db::connect(&vault.sidecar()).expect("connecting to the sidecar") {
        norn_db::Attempt::Connected(connection) => {
            statements(&connection).expect("the statements on the sidecar")
        }
        norn_db::Attempt::Unreadable { detail } => panic!("the sidecar is unreadable: {detail}"),
    }
}

fn depth_reached(answer: &Answered<SearchReport, SearchCost>) -> Vec<Rung> {
    answer
        .answer
        .advisories
        .iter()
        .filter_map(|advisory| match advisory {
            AnswerAdvisory::RungDepthReached { rung, .. } => Some(*rung),
            _ => None,
        })
        .collect()
}

fn a_vault_of_alphas(label: &str, documents: usize) -> (Sandbox, attach::Vault) {
    let documents: Vec<(String, String)> = (0..documents)
        .map(|at| (format!("d/{at:05}.md"), format!("alpha w{at}\n")))
        .collect();
    a_vault_holding(label, &documents, Some("[engine.semantic]\n"))
}

fn scored(answer: &Answered<SearchReport, SearchCost>) -> Vec<(String, f64)> {
    answer
        .answer
        .report
        .page
        .rows
        .iter()
        .map(|hit| (hit.path.as_str().to_string(), hit.score.get()))
        .collect()
}

fn every_document() -> Predicate {
    Predicate::path("**")
}

fn documents_held(serving: &Serving, vault: &attach::Vault) -> Result<u64, String> {
    let counted = serving
        .host
        .count(&norn_wire::CountParams::new(VaultAddress::name(
            vault.name().clone(),
        )))
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok(counted
        .answer
        .report
        .page()
        .ok_or("the count answered no page")?
        .rows
        .iter()
        .map(|tally| tally.count)
        .sum())
}

fn hold_the_sidecar(vault: &attach::Vault) {
    on_the_sidecar(vault, |sidecar| {
        sidecar.execute_batch(
            "CREATE TRIGGER held_delete BEFORE DELETE ON document_vectors
             BEGIN SELECT RAISE(ABORT, 'the retraction is held'); END;
             CREATE TRIGGER held_insert BEFORE INSERT ON document_vectors
             BEGIN SELECT RAISE(ABORT, 'the write is held'); END;
             CREATE TRIGGER held_update BEFORE UPDATE ON document_vectors
             BEGIN SELECT RAISE(ABORT, 'the write is held'); END;",
        )
    });
}

fn wait_undrained(
    serving: &Serving,
    vault: &attach::Vault,
    what: &str,
    landed: impl Fn() -> (bool, String),
) {
    wait_until(what, attach::read_budget(attach::READY_LIMIT), || {
        let (stands, read) = landed();
        let state = serving.host.state(vault.name());
        let drain_failed = matches!(
            serving.engines.status(vault.name()),
            SemanticStatus::On {
                last_drain_error: Some(_),
                ..
            }
        );
        if stands && matches!(state, Ok(TrustState::Ready)) && drain_failed {
            Observed::Met(())
        } else {
            Observed::pending(format!(
                "{read}, the entry is {state:?}, the drain failed: {drain_failed}"
            ))
        }
    })
    .unwrap_or_else(|failure| panic!("{failure}"));
}

fn delete_undrained(serving: &Serving, vault: &attach::Vault, deleted: &[String], remaining: u64) {
    for path in deleted {
        std::fs::remove_file(vault.path().join(path)).expect("a document removed");
    }
    wait_undrained(
        serving,
        vault,
        "the deletions to land in the store and the entry to serve",
        || {
            let held = documents_held(serving, vault);
            (held == Ok(remaining), format!("the store holds {held:?}"))
        },
    );
}

fn edit_undrained(serving: &Serving, vault: &attach::Vault, edited: &[String]) {
    for path in edited {
        std::fs::write(vault.path().join(path), "alpha edited\n").expect("a document edited");
    }
    let lexical = searching(vault, "edited")
        .with_rungs(exactly([Rung::Lexical]))
        .with_limit(norn_wire::RUNG_DEPTH);
    wait_undrained(
        serving,
        vault,
        "the edits to land in the store and the entry to serve",
        || match serving.host.search(&lexical) {
            Ok(answer) => {
                let found = paths(&answer).len();
                (
                    found == edited.len(),
                    format!("the store finds {found} edits"),
                )
            }
            Err(refusal) => (false, format!("the lexical rung refused: {refusal:?}")),
        },
    );
}

fn short_of_depth(answer: &Answered<SearchReport, SearchCost>) -> Vec<(Rung, u32)> {
    answer
        .answer
        .advisories
        .iter()
        .filter_map(|advisory| match advisory {
            AnswerAdvisory::RungShortOfDepth {
                rung, delivered, ..
            } => Some((*rung, *delivered)),
            _ => None,
        })
        .collect()
}

/// Where a cursor stands, without the query it records.
fn position(next: &Option<Cursor>) -> Option<(&CursorKey, &norn_wire::Snapshot)> {
    next.as_ref()
        .map(|cursor| (cursor.key(), cursor.snapshot()))
}

fn vector_at_depth(vault: &attach::Vault) -> (SearchParams, SearchParams) {
    let unfiltered = searching(vault, "alpha")
        .with_rungs(exactly([Rung::Vector]))
        .with_limit(norn_wire::RUNG_DEPTH);
    let filtered = unfiltered.clone().with_predicates([every_document()]);
    (unfiltered, filtered)
}

/// Lexical floor without engine config, host without composed semantic engine,
/// and unattached/not-ready refusal before any rung runs.
#[test]
fn lexical_floor_uncomposed_host_and_not_ready_refusal() {
    {
        let (_sandbox, vault) = a_vault("search-lexical", None);
        let serving = serve(&vault);

        let bare = answered(&serving, &searching(&vault, "alpha").with_limit(2));
        assert_eq!(bare.answer.report.ladder, LadderDeclaration::lexical());
        assert!(skipped(&bare).is_empty(), "{:?}", bare.answer.advisories);
        assert_eq!(bare.work.vector, None);
        assert_eq!(bare.work.candidate_pages, 0);

        let mut store = vault.store();
        let declared = attach::read::the_pinned_declaration(&mut store);
        let reader = Arc::new(store.open_reader().reader.expect("a reader"));
        let snapshot = reader
            .try_take()
            .expect("a handle nothing reads")
            .establish()
            .expect("a snapshot");
        let page = snapshot
            .search(&LexicalQuery::new("alpha").with_limit(2), &declared)
            .expect("the store's page");
        assert_eq!(bare.answer.report.page.rows, page.hits);
        // The host's cursor records the query as well; the position is the store's.
        assert_eq!(
            position(&bare.answer.report.page.next),
            position(&page.next)
        );
        drop(snapshot);

        let not_enabled = refused(
            &serving,
            &searching(&vault, "alpha").with_rungs(exactly([Rung::Vector])),
        );
        assert_eq!(
            not_enabled.detail(),
            &ErrorDetail::engine_not_enabled(
                Rung::Vector,
                "enable the engine section in .norn/config.toml and run vault reload"
            )
        );
        let rerank = refused(
            &serving,
            &searching(&vault, "alpha").with_rungs(exactly([Rung::Lexical, Rung::Rerank])),
        );
        assert_eq!(rerank.code(), &ReasonCode::EngineNotEnabled);
        assert!(matches!(
            rerank.detail(),
            ErrorDetail::EngineNotEnabled {
                rung: Rung::Rerank,
                ..
            }
        ));
        let without_lexical = refused(
            &serving,
            &searching(&vault, "alpha")
                .with_rungs(RungSelection::enabled_without([Rung::Lexical]).expect("a selection")),
        );
        assert_eq!(without_lexical.code(), &ReasonCode::EngineNotEnabled);
    }

    let (_sandbox, vault) = a_vault("search-not-composed", Some("[engine.semantic]\n"));
    {
        let host = vault.host();
        let _lease = attach::attach_and_wait(&host, vault.name());
        let bare = host
            .search(&searching(&vault, "alpha"))
            .expect("the lexical floor answers");
        assert_eq!(bare.answer.report.ladder, LadderDeclaration::lexical());
        assert!(skipped(&bare).is_empty(), "{:?}", bare.answer.advisories);
        assert_eq!(bare.work.candidate_pages, 0);

        let refusal = host
            .search(&searching(&vault, "alpha").with_rungs(exactly([Rung::Vector])))
            .expect_err("a refused search");
        assert_eq!(
            refusal.detail(),
            &ErrorDetail::engine_not_enabled(
                Rung::Vector,
                "serve the vault from a host that composes the semantic engine"
            )
        );
    }

    let host = vault.host();
    let refused_unattached = host
        .search(&searching(&vault, "alpha").with_rungs(exactly([Rung::Vector])))
        .expect_err("an unattached vault answered a search");
    assert_eq!(refused_unattached.code(), &ReasonCode::HostEntryNotReady);
}

#[test]
fn a_self_disabled_engine_is_skipped_or_refuses() {
    let (_malformed_sandbox, malformed) = a_vault(
        "search-self-disabled-section",
        Some("[engine.semantic]\nenabled = \"yes\"\n"),
    );
    let (_unopened_sandbox, unopened) =
        a_vault("search-self-disabled-sidecar", Some("[engine.semantic]\n"));
    std::fs::create_dir_all(unopened.sidecar()).expect("a directory at the sidecar's path");

    for (vault, names) in [(&malformed, "boolean"), (&unopened, "sidecar did not open")] {
        let serving = serve(vault);
        let SemanticStatus::SelfDisabled { detail } = serving.engines.status(vault.name()) else {
            panic!(
                "the engine is not self-disabled: {:?}",
                serving.engines.status(vault.name())
            );
        };
        assert!(detail.contains(names), "{detail}");

        let bare = answered(&serving, &searching(vault, "alpha"));
        assert_eq!(bare.answer.report.ladder, LadderDeclaration::lexical());
        assert_eq!(
            skipped(&bare),
            [&AnswerAdvisory::rung_skipped(
                Rung::Vector,
                RungSkipReason::unavailable(detail.clone())
            )]
        );
        assert_eq!(
            bare.work.candidate_pages, 0,
            "a stood-down engine paid for candidates"
        );

        for selection in [
            exactly([Rung::Vector]),
            RungSelection::enabled_without([Rung::Lexical]).expect("a selection"),
        ] {
            let refusal = refused(&serving, &searching(vault, "alpha").with_rungs(selection));
            assert_eq!(
                refusal.detail(),
                &ErrorDetail::engine_unavailable(Rung::Vector, detail.clone())
            );
        }
    }
}

/// Hybrid RRF fusion, predicate narrowing, score floor on each ladder's own
/// scale, and fused cursor paging + ladder checks + sidecar movement.
#[test]
fn hybrid_rrf_narrowing_floor_and_continuation() {
    let (_sandbox, vault) = a_vault("search-hybrid", Some("[engine.semantic]\n"));
    let serving = serve(&vault);

    let lexical = paths(&answered(
        &serving,
        &searching(&vault, "alpha").with_rungs(exactly([Rung::Lexical])),
    ));
    let vector_answer = answered(
        &serving,
        &searching(&vault, "alpha").with_rungs(exactly([Rung::Vector])),
    );
    let vector = paths(&vector_answer);
    assert_eq!(vector.len(), DOCUMENTS.len());
    assert!(!lexical.is_empty() && lexical.len() < vector.len());

    let mut expected: BTreeMap<String, f64> = BTreeMap::new();
    for ranking in [&lexical, &vector] {
        for (at, path) in ranking.iter().enumerate() {
            *expected.entry(path.clone()).or_insert(0.0) +=
                1.0 / (f64::from(RRF_K) + at as f64 + 1.0);
        }
    }
    let mut expected: Vec<(String, f64)> = expected.into_iter().collect();
    expected.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let hybrid = searching(&vault, "alpha");
    let hybrid_answer = answered(&serving, &hybrid);
    assert_eq!(scored(&hybrid_answer), expected);
    let model = norn_embed::Embedder::model(&norn_embed::StubEmbedder::new()).clone();
    assert_eq!(
        hybrid_answer.answer.report.ladder,
        LadderDeclaration::new(
            vec![
                RungReport::lexical(),
                RungReport::vector(
                    ModelIdentity::new(model.id(), model.version()),
                    Freshness::trailing(0)
                ),
            ],
            false
        )
        .expect("a ladder")
    );
    assert!(skipped(&hybrid_answer).is_empty());
    let vector_work = hybrid_answer.work.vector.expect("the vector rung ran");
    assert!(vector_work.peak_held <= u64::from(norn_wire::RUNG_DEPTH));
    assert_eq!(vector_answer.answer.report.ladder.rungs().len(), 1);

    // Predicate narrowing.
    let vector_req = searching(&vault, "alpha").with_rungs(exactly([Rung::Vector]));
    assert_eq!(
        paths(&vector_answer).first().map(String::as_str),
        Some("docs/alpha.md")
    );
    let narrowed = answered(
        &serving,
        &vector_req
            .clone()
            .with_predicates([Predicate::path("keep/**")]),
    );
    assert_eq!(paths(&narrowed), ["keep/kept.md", "keep/other.md"]);
    let narrow_work = narrowed.work.vector.expect("the vector rung ran");
    assert_eq!(narrow_work.rows_scored, 2);
    assert!(narrow_work.peak_held <= u64::from(norn_wire::RUNG_DEPTH));
    assert_eq!(narrow_work.rows_read, 2);

    // Score floor applies to the active ladder's scale.
    for (selection, at) in [(RungSelection::enabled(), 2), (exactly([Rung::Vector]), 1)] {
        let request = searching(&vault, "alpha").with_rungs(selection.clone());
        let whole = scored(&answered(&serving, &request));
        let floor = whole[at].1;
        let mut floored = request.clone();
        floored.min_score = Some(norn_wire::Score::new(floor).expect("a score"));
        let kept = scored(&answered(&serving, &floored));
        let floor_expected: Vec<(String, f64)> = whole
            .iter()
            .filter(|(_, score)| *score >= floor)
            .cloned()
            .collect();
        assert_eq!(kept, floor_expected, "{selection:?}");
        assert!(kept.len() > at && kept.len() < whole.len());
    }

    // Continuation paging, ladder guard, and sidecar movement.
    assert_eq!(drained(&serving, &hybrid, 2), expected);
    let first = answered(&serving, &hybrid.clone().with_limit(2));
    let cursor = first.answer.report.page.next.clone().expect("a next page");
    let fused = RungSet::of([Rung::Lexical, Rung::Vector]).expect("a ladder");
    let CursorKey::Hit { ladder, .. } = cursor.key() else {
        panic!("a search minted a cursor that is no hit's: {cursor:?}");
    };
    assert_eq!(ladder, &fused);
    assert!(cursor.snapshot().sidecar_revision.is_some());

    for rungs in [[Rung::Lexical], [Rung::Vector]] {
        let other = RungSet::of(rungs).expect("a ladder");
        let refusal = refused(
            &serving,
            &hybrid
                .clone()
                .with_rungs(RungSelection::exactly(other.clone()))
                .with_after(cursor.clone()),
        );
        assert_eq!(
            refusal.detail(),
            &ErrorDetail::cursor_order_changed(
                CursorOrderChanged::minted_raw(None).in_ladders(fused.clone(), other)
            )
        );
    }

    // The fused ladder's cursor continues its own query alone.
    let mut other_query = hybrid.clone().with_after(cursor.clone());
    other_query.query = "late".to_string();
    assert_eq!(
        refused(&serving, &other_query).detail(),
        &ErrorDetail::cursor_not_taken(PagedRows::Hit, PagedRows::Hit)
    );

    let before = sidecar_state(&serving, &vault);
    std::fs::write(vault.path().join("docs/late.md"), "alpha arrives late\n")
        .expect("a document landing");
    wait_until(
        "the engine to drain the document that landed, and the entry to serve",
        Budget::new(attach::READY_LIMIT, attach::STATE_PROBE),
        || {
            let now = sidecar_state(&serving, &vault);
            let state = serving.host.state(vault.name());
            if now != before && matches!(state, Ok(TrustState::Ready)) {
                Observed::Met(())
            } else {
                Observed::pending(format!(
                    "the sidecar stands at {now:?}, the entry at {state:?}"
                ))
            }
        },
    )
    .unwrap_or_else(|failure| panic!("{failure}"));
    let continued = answered(&serving, &hybrid.clone().with_limit(2).with_after(cursor));
    assert!(
        continued
            .answer
            .report
            .page
            .moved
            .contains(&Moved::SidecarRevision),
        "{:?}",
        continued.answer.report.page.moved
    );
}

/// Sidecar-to-snapshot reconciliation drops ghosts and keeps lexical-only hits;
/// corrupting the sidecar subsequently refuses `engine/failed` while lexical stands.
#[test]
fn sidecar_reconciliation_and_engine_failure_refusal() {
    let (_sandbox, vault) = a_vault("search-reconciled-and-failed", Some("[engine.semantic]\n"));
    let serving = serve(&vault);
    assert!(matches!(
        serving.engines.status(vault.name()),
        SemanticStatus::On { .. }
    ));

    on_the_sidecar(&vault, |sidecar| {
        sidecar.execute_batch(
            "INSERT INTO document_vectors
               SELECT 'docs/ghost.md', model_id, model_version, input_hash, dimensions, embedding
               FROM document_vectors WHERE path = 'docs/alpha.md';
             DELETE FROM document_vectors WHERE path = 'docs/mixed.md';",
        )
    });

    let vector_request = searching(&vault, "alpha").with_rungs(exactly([Rung::Vector]));
    let vector_answer = answered(&serving, &vector_request);
    let vector = paths(&vector_answer);
    assert!(!vector.iter().any(|path| path == "docs/ghost.md"));
    assert!(!vector.iter().any(|path| path == "docs/mixed.md"));
    let work = vector_answer.work.vector.expect("the vector rung ran");
    assert_eq!(work.rows_read, DOCUMENTS.len() as u64);
    assert_eq!(work.rows_scored, DOCUMENTS.len() as u64);
    assert_eq!(vector_answer.work.candidate_pages, 0);
    assert_eq!(vector_answer.work.paths_checked, DOCUMENTS.len() as u64);

    let filtered = answered(
        &serving,
        &vector_request.clone().with_predicates([every_document()]),
    );
    assert_eq!(scored(&filtered), scored(&vector_answer));
    let work = filtered.work.vector.expect("the vector rung ran");
    assert_eq!(work.rows_scored, DOCUMENTS.len() as u64 - 1);

    let lexical = paths(&answered(
        &serving,
        &searching(&vault, "alpha").with_rungs(exactly([Rung::Lexical])),
    ));
    let mixed_rank = lexical
        .iter()
        .position(|path| path == "docs/mixed.md")
        .expect("the lexical rung ranks the document the sidecar lost")
        + 1;
    let mut expected: BTreeMap<String, f64> = BTreeMap::new();
    for ranking in [&lexical, &vector] {
        for (at, path) in ranking.iter().enumerate() {
            *expected.entry(path.clone()).or_insert(0.0) +=
                1.0 / (f64::from(RRF_K) + at as f64 + 1.0);
        }
    }
    let mut expected: Vec<(String, f64)> = expected.into_iter().collect();
    expected.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let fused = scored(&answered(&serving, &searching(&vault, "alpha")));
    assert_eq!(fused, expected);
    assert_eq!(
        scored(&answered(
            &serving,
            &searching(&vault, "alpha").with_predicates([every_document()])
        )),
        expected
    );
    assert!(fused.contains(&(
        "docs/mixed.md".to_string(),
        1.0 / (f64::from(RRF_K) + mixed_rank as f64)
    )));

    // Corrupt embeddings: vector and enabled ladders refuse engine/failed; lexical stands.
    on_the_sidecar(&vault, |sidecar| {
        sidecar.execute_batch("UPDATE document_vectors SET embedding = x'00'")
    });
    for selection in [exactly([Rung::Vector]), RungSelection::enabled()] {
        let refusal = refused(&serving, &searching(&vault, "alpha").with_rungs(selection));
        assert_eq!(refusal.code(), &ReasonCode::EngineFailed, "{refusal:?}");
    }
    let lexical_after = answered(
        &serving,
        &searching(&vault, "alpha").with_rungs(exactly([Rung::Lexical])),
    );
    assert!(!paths(&lexical_after).is_empty());
}

#[test]
fn a_narrowed_vector_rung_holds_its_depth_of_what_it_admits() {
    let depth = norn_wire::RUNG_DEPTH as usize;
    let kept = depth + 16;
    let dropped = 16;
    let documents: Vec<(String, String)> = (0..kept)
        .map(|at| (format!("keep/{at:05}.md"), format!("alpha w{at}\n")))
        .chain((0..dropped).map(|at| (format!("drop/{at:05}.md"), format!("alpha w{at}\n"))))
        .collect();
    let (_sandbox, vault) = a_vault_holding(
        "search-narrowed-depth",
        &documents,
        Some("[engine.semantic]\n"),
    );
    let serving = serve(&vault);

    let narrowed = answered(
        &serving,
        &searching(&vault, "alpha")
            .with_rungs(exactly([Rung::Vector]))
            .with_limit(norn_wire::RUNG_DEPTH)
            .with_predicates([Predicate::path("keep/**")]),
    );
    let delivered = paths(&narrowed);
    assert_eq!(delivered.len(), depth);
    assert!(delivered.iter().all(|path| path.starts_with("keep/")));
    assert_eq!(narrowed.work.candidates, kept as u64);
    let work = narrowed.work.vector.expect("the vector rung ran");
    assert_eq!(work.rows_scored, kept as u64);
    assert_eq!(work.peak_held, depth as u64);
    assert_eq!(work.rows_read, (kept + dropped) as u64);
}

/// Depth advisory boundary (`RUNG_DEPTH` vs `RUNG_DEPTH + 1`), unfiltered vs
/// filtered equivalence past depth, and non-finite embeddings refused even when
/// pushed out of the scan heap.
#[test]
fn depth_advisories_unfiltered_equivalence_and_non_finite_scores() {
    let depth = norn_wire::RUNG_DEPTH as usize;
    for (documents, fused_advised, vector_advised) in [
        (depth, vec![], vec![]),
        (
            depth + 1,
            vec![Rung::Lexical, Rung::Vector],
            vec![Rung::Vector],
        ),
    ] {
        let (_sandbox, vault) = a_vault_of_alphas(&format!("search-depth-{documents}"), documents);
        let serving = serve(&vault);
        let fused = answered(&serving, &searching(&vault, "alpha").with_limit(1));
        let vector = answered(
            &serving,
            &searching(&vault, "alpha")
                .with_rungs(exactly([Rung::Vector]))
                .with_limit(1),
        );
        assert_eq!(depth_reached(&fused), fused_advised);
        assert_eq!(depth_reached(&vector), vector_advised);
        for answer in [&fused, &vector] {
            let work = answer.work.vector.expect("the vector rung ran");
            assert_eq!(work.rows_scored, documents as u64);
            assert_eq!(work.peak_held, depth as u64);
        }
    }

    let depth_u64 = u64::from(norn_wire::RUNG_DEPTH);
    let documents = depth + 16;
    let (_sandbox, vault) = a_vault_of_alphas("search-unfiltered-and-non-finite", documents);
    let serving = serve(&vault);
    for selection in [RungSelection::enabled(), exactly([Rung::Vector])] {
        let request = searching(&vault, "alpha")
            .with_rungs(selection.clone())
            .with_limit(50);
        let unfiltered = answered(&serving, &request);
        assert_eq!(unfiltered.work.candidate_pages, 0, "{selection:?}");
        assert_eq!(unfiltered.work.candidates, 0, "{selection:?}");
        assert_eq!(unfiltered.work.margin, 0, "{selection:?}");
        let work = unfiltered.work.vector.expect("the vector rung ran");
        assert_eq!(work.rows_read, documents as u64);
        assert!(work.peak_held <= depth_u64 + unfiltered.work.margin);

        let filtered = answered(
            &serving,
            &request.clone().with_predicates([every_document()]),
        );
        assert!(filtered.work.candidate_pages > 0);
        assert_eq!(filtered.work.candidates, documents as u64);
        // The two are different queries, so their cursors differ only in which.
        let (all, narrowed) = (&unfiltered.answer.report, &filtered.answer.report);
        assert_eq!(all.page.rows, narrowed.page.rows);
        assert_eq!(all.page.moved, narrowed.page.moved);
        assert_eq!(position(&all.page.next), position(&narrowed.page.next));
        assert_eq!(all.ladder, narrowed.ladder);
        assert_eq!(all.rule_sets, narrowed.rule_sets);
        assert_eq!(unfiltered.answer.advisories, filtered.answer.advisories);
        assert_eq!(unfiltered.answer.unsatisfied, filtered.answer.unsatisfied);
    }

    // Non-finite embeddings (+NaN, -NaN, +inf, -inf) must refuse engine/failed.
    let dimensions: i64 = on_the_sidecar(&vault, |sidecar| {
        sidecar.query_row(
            "SELECT dimensions FROM document_vectors WHERE path = 'd/00000.md'",
            [],
            |row| row.get(0),
        )
    });
    for word in ["0000c07f", "0000c0ff", "0000807f", "000080ff"] {
        let embedding = word.repeat(usize::try_from(dimensions).expect("a dimension count"));
        on_the_sidecar(&vault, |sidecar| {
            sidecar.execute_batch(&format!(
                "UPDATE document_vectors SET embedding = x'{embedding}' WHERE path = 'd/00000.md'"
            ))
        });
        for selection in [exactly([Rung::Vector]), RungSelection::enabled()] {
            let request = searching(&vault, "alpha").with_rungs(selection.clone());
            for request in [request.clone(), request.with_predicates([every_document()])] {
                let refusal = refused(&serving, &request);
                assert_eq!(refusal.code(), &ReasonCode::EngineFailed);
            }
        }
    }
}

#[test]
fn an_undrained_mass_delete_costs_the_vector_rung_its_margin_until_the_cap() {
    let depth = norn_wire::RUNG_DEPTH as usize;
    let cap = norn_host::VECTOR_MARGIN_CAP as usize;
    let within = depth / 2 + 88;
    let beyond = cap + 16;
    let documents = beyond + depth + 40;
    let (_sandbox, vault) = a_vault_of_alphas("search-mass-delete", documents);
    let serving = serve(&vault);
    let vector = searching(&vault, "alpha")
        .with_rungs(exactly([Rung::Vector]))
        .with_limit(norn_wire::RUNG_DEPTH);
    let ranked = paths(&answered(&serving, &vector));
    assert_eq!(ranked.len(), depth);
    hold_the_sidecar(&vault);

    let first: Vec<String> = ranked[..within].to_vec();
    delete_undrained(&serving, &vault, &first, (documents - within) as u64);
    let answer = answered(&serving, &vector);
    let delivered = paths(&answer);
    assert_eq!(delivered.len(), depth);
    assert!(!delivered.iter().any(|path| first.contains(path)));
    assert_eq!(answer.work.margin, within as u64);
    let work = answer.work.vector.expect("the vector rung ran");
    assert!(work.peak_held <= (depth + within) as u64, "{work:?}");
    assert!(short_of_depth(&answer).is_empty());

    let second: Vec<String> = delivered[..beyond - within].to_vec();
    delete_undrained(&serving, &vault, &second, (documents - beyond) as u64);
    let answer = answered(&serving, &vector);
    let delivered = paths(&answer);
    let expected = depth + cap - beyond;
    assert_eq!(delivered.len(), expected);
    assert!(
        !delivered
            .iter()
            .any(|path| first.contains(path) || second.contains(path))
    );
    assert_eq!(answer.work.margin, cap as u64);
    let work = answer.work.vector.expect("the vector rung ran");
    assert_eq!(work.peak_held, (depth + cap) as u64);
    assert_eq!(short_of_depth(&answer), [(Rung::Vector, expected as u32)]);
    let hybrid = answered(&serving, &searching(&vault, "alpha").with_limit(1));
    assert_eq!(short_of_depth(&hybrid), [(Rung::Vector, expected as u32)]);
}

/// Margin wider than missing rows still delivers exactly depth; margin covering
/// the whole scan delivers all survivors unadvised.
#[test]
fn margin_covering_edits_and_deletes_matches_filtered_path() {
    let depth = norn_wire::RUNG_DEPTH as usize;
    let lag = 100;
    {
        let documents = depth + lag + 40;
        let (_sandbox, vault) = a_vault_of_alphas("search-margin-no-ghosts", documents);
        let serving = serve(&vault);
        let (unfiltered, filtered) = vector_at_depth(&vault);
        let ranked = paths(&answered(&serving, &unfiltered));
        hold_the_sidecar(&vault);
        edit_undrained(&serving, &vault, &ranked[..lag]);

        let answer = answered(&serving, &unfiltered);
        assert_eq!(answer.work.margin, lag as u64);
        let work = answer.work.vector.expect("the vector rung ran");
        assert_eq!(work.peak_held, (depth + lag) as u64, "{work:?}");
        assert_eq!(paths(&answer).len(), depth);
        assert_eq!(answer.answer.report.page.next, None);
        assert_eq!(depth_reached(&answer), [Rung::Vector]);

        let expected = answered(&serving, &filtered);
        assert_eq!(answer.answer.report, expected.answer.report);
        assert_eq!(answer.answer.advisories, expected.answer.advisories);
    }
    {
        let deaths = 100;
        let documents = depth + 16;
        let (_sandbox, vault) = a_vault_of_alphas("search-margin-covered", documents);
        let serving = serve(&vault);
        let (unfiltered, filtered) = vector_at_depth(&vault);
        let ranked = paths(&answered(&serving, &unfiltered));
        hold_the_sidecar(&vault);
        delete_undrained(
            &serving,
            &vault,
            &ranked[..deaths],
            (documents - deaths) as u64,
        );

        let answer = answered(&serving, &unfiltered);
        assert_eq!(answer.work.margin, deaths as u64);
        let work = answer.work.vector.expect("the vector rung ran");
        assert_eq!(work.rows_scored, documents as u64);
        assert_eq!(paths(&answer).len(), documents - deaths);
        assert_eq!(answer.answer.report.page.next, None);
        assert!(answer.answer.advisories.is_empty());

        let expected = answered(&serving, &filtered);
        assert_eq!(answer.answer.report, expected.answer.report);
        assert_eq!(answer.answer.advisories, expected.answer.advisories);
    }
}

/// A hit's explanation where the request asked for one: what `request`
/// answered, with every hit's explanation taken off, beside the explanations.
fn without_explanations(
    answer: &Answered<SearchReport, SearchCost>,
) -> (SearchReport, Vec<HitExplanation>) {
    let mut report = answer.answer.report.clone();
    let explanations = report
        .page
        .rows
        .iter_mut()
        .map(|hit| hit.explanation.take().expect("an explained hit"))
        .collect();
    (report, explanations)
}

/// **An explanation describes the one ranking the search ran, and changes
/// nothing about it** (NORN-595): asked for, every returned hit carries how
/// its score was reached — the one rung's method and native score, or each
/// contributing rung's one-based rank and reciprocal-rank share summing to
/// the fused score, a rung that did not rank the hit absent — while the
/// hits, their scores and order, the cursor, the ladder, what the answer is
/// advised of and the work the search did stay those of the same request
/// unexplained. Not asked for, no hit carries one.
#[test]
fn an_explanation_describes_the_one_ranking_without_changing_it() {
    let (_sandbox, vault) = a_vault("search-explained", Some("[engine.semantic]\n"));
    let serving = serve(&vault);
    let ranking = |rung: Rung| {
        paths(&answered(
            &serving,
            &searching(&vault, "alpha")
                .with_rungs(exactly([rung]))
                .with_limit(norn_wire::RUNG_DEPTH),
        ))
    };
    let (lexical, vector) = (ranking(Rung::Lexical), ranking(Rung::Vector));
    assert!(lexical.len() < vector.len(), "a hit only one rung ranks");

    for selection in [
        exactly([Rung::Lexical]),
        exactly([Rung::Vector]),
        RungSelection::enabled(),
    ] {
        let plain = searching(&vault, "alpha")
            .with_rungs(selection.clone())
            .with_limit(3);
        let unexplained = answered(&serving, &plain);
        assert!(
            unexplained
                .answer
                .report
                .page
                .rows
                .iter()
                .all(|hit| hit.explanation.is_none()),
            "{selection:?}"
        );
        assert_eq!(unexplained.work.explained, 0);

        let explained = answered(&serving, &plain.clone().with_explain());
        let (report, explanations) = without_explanations(&explained);
        assert_eq!(report, unexplained.answer.report, "{selection:?}");
        assert_eq!(explained.answer.unsatisfied, unexplained.answer.unsatisfied);
        assert_eq!(explained.answer.advisories, unexplained.answer.advisories);
        assert_eq!(explained.work.explained, report.page.rows.len() as u64);
        // Each explanation is bounded by the ladder's two retrieval rungs.
        for explanation in &explanations {
            let bytes = serde_json::to_string(explanation).expect("JSON").len();
            assert!(bytes <= 256, "{bytes} bytes: {explanation:?}");
        }
        assert_eq!(
            SearchCost {
                explained: 0,
                ..explained.work.clone()
            },
            unexplained.work,
            "{selection:?}: explaining searched again"
        );

        for (hit, explanation) in report.page.rows.iter().zip(&explanations) {
            let path = hit.path.as_str();
            match explanation {
                HitExplanation::Single {
                    rung,
                    method,
                    score,
                    ..
                } => {
                    let expected = if selection == exactly([Rung::Lexical]) {
                        (Rung::Lexical, ScoringMethod::Bm25)
                    } else {
                        (Rung::Vector, ScoringMethod::DotProduct)
                    };
                    assert_eq!((*rung, *method), expected, "{path}");
                    assert_eq!(*score, hit.score, "{path}");
                }
                HitExplanation::Fused {
                    method,
                    k,
                    contributions,
                    score,
                    ..
                } => {
                    assert_eq!(selection, RungSelection::enabled());
                    assert_eq!((*method, *k), (FusionMethod::ReciprocalRank, RRF_K));
                    assert_eq!(*score, hit.score, "{path}");
                    let expected: Vec<(Rung, u32)> =
                        [(Rung::Lexical, &lexical), (Rung::Vector, &vector)]
                            .into_iter()
                            .filter_map(|(rung, ranked)| {
                                let at = ranked.iter().position(|ranked| ranked == path)?;
                                Some((rung, at as u32 + 1))
                            })
                            .collect();
                    assert_eq!(
                        contributions
                            .iter()
                            .map(|part| (part.rung, part.rank))
                            .collect::<Vec<_>>(),
                        expected,
                        "{path}"
                    );
                    let mut sum = 0.0;
                    for part in contributions {
                        assert_eq!(
                            part.contribution.get(),
                            1.0 / (f64::from(RRF_K) + f64::from(part.rank))
                        );
                        sum += part.contribution.get();
                    }
                    assert_eq!(sum, hit.score.get(), "{path}: the parts do not sum");
                }
                other => panic!("an explanation of no known ranking: {other:?}"),
            }
        }
        if selection == RungSelection::enabled() {
            assert!(
                explanations
                    .iter()
                    .all(|explanation| matches!(explanation, HitExplanation::Fused { .. }))
            );
        }

        // Every page of an explained drain is the unexplained drain's page.
        let mut request = plain.clone().with_explain();
        let mut unexplained_request = plain.clone();
        loop {
            let explained = answered(&serving, &request);
            let unexplained = answered(&serving, &unexplained_request);
            let (report, _) = without_explanations(&explained);
            assert_eq!(report, unexplained.answer.report, "{selection:?}");
            match report.page.next {
                Some(next) => {
                    request = request.with_after(next.clone());
                    unexplained_request = unexplained_request.with_after(next);
                }
                None => break,
            }
        }
    }

    // A hybrid hit only the vector rung ranked names that rung's part alone.
    let whole = answered(
        &serving,
        &searching(&vault, "alpha")
            .with_limit(norn_wire::RUNG_DEPTH)
            .with_explain(),
    );
    let (report, explanations) = without_explanations(&whole);
    let vector_only = report
        .page
        .rows
        .iter()
        .zip(&explanations)
        .find(|(hit, _)| !lexical.contains(&hit.path.as_str().to_string()))
        .expect("a hit the lexical rung did not rank");
    let HitExplanation::Fused { contributions, .. } = vector_only.1 else {
        panic!("a hybrid hit explained as {:?}", vector_only.1);
    };
    assert_eq!(
        contributions
            .iter()
            .map(|part| part.rung)
            .collect::<Vec<_>>(),
        [Rung::Vector]
    );
}
