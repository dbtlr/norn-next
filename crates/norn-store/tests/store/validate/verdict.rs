//! The error verdict: whether an error-severity finding stands anywhere in
//! the set a validate selects, answered beside every page and summary from
//! its own snapshot's existence check or a retained result for that reading.
//!
//! The fixtures are the validate suite's. Its two errors stand at
//! `broken.md` and `notes/d.md`, in the first two kinds a page reads, and
//! every other finding is a warning.

use super::{
    ROOTS, RULE_SEVERITY_INDEX, SEVERITY_INDEX, SUMMARY_RANGE_SEEK, SUMMARY_SEEK, Validating,
    citing, declared, document, judge_narrow, judged, plans_of, record_findings, rewritten, ruling,
    undeclared, validating, work_leaving, write_documents,
};
use super::{RULE_SUMMARY_RANGE_SEEK, RULE_SUMMARY_SEEK};
use crate::find::{failure_of, map, rows_of, string};
use norn_store::{
    ContentModel, DiscardScope, DocumentPath, ReadStatement, Snapshot, StoredPathOrder,
    ValidatePlan, ValidateStatement, Validated, Validation,
};
use norn_testkit::explain::{Access, QueryPlan};
use norn_wire::{FindingKind, Predicate, ResolutionTarget, Severity, Unsatisfied, ValidateParams};

/// Every page a drain of `params` at `limit` answers, first to last.
fn drained_pages(
    validating_store: &Validating,
    params: &ValidateParams,
    limit: u32,
) -> Vec<Validated> {
    let mut pages = Vec::new();
    let mut params = params.clone().with_limit(limit);
    loop {
        let page = validating_store.validate(&params);
        let Validation::Findings { next, .. } = &page.answer else {
            panic!("a page of {params:?} answered a summary");
        };
        let next = next.clone();
        pages.push(page);
        match next {
            Some(cursor) => params = params.with_after(cursor),
            None => return pages,
        }
    }
}

/// How many verdict statements a validate of `params` ran.
fn verdicts_run(validating_store: &Validating, params: &ValidateParams) -> usize {
    count_verdicts(&validating_store.plans(params))
}

fn count_verdicts(plans: &[ValidatePlan]) -> usize {
    plans
        .iter()
        .filter(|plan| plan.statement == ReadStatement::Validate(ValidateStatement::Verdict))
        .count()
}

/// **Every page and the summary of one selection answer the same verdict**:
/// whether an error stands anywhere the selection reaches, whatever page the
/// rows show and whatever its bound, from one existence statement each, and
/// never from an error the selection leaves out.
#[test]
fn every_page_and_the_summary_answer_the_selections_error_verdict() {
    let mut validating_store = Validating::new("validate-verdict");
    // An error the page reads last, after warnings of an earlier kind and an
    // earlier path in its own kind.
    let mut late = undeclared("z.md", "late");
    late.severity = Severity::Error;
    validating_store.stand(&late);
    let warning_kinds = [FindingKind::PathNamesNoDocument, FindingKind::UndeclaredTag];

    for (params, expected) in [
        // Errors on the first page, read on from later warning-only pages.
        (validating(), true),
        // An error on the last page only, behind earlier warning-only pages.
        (validating().with_kinds(warning_kinds), true),
        // The errors stand outside the selection: another kind, another
        // path, another document's fields, or the other severity.
        (
            validating().with_kinds([FindingKind::PathNamesNoDocument]),
            false,
        ),
        (
            validating().with_predicates([Predicate::path("a.md")]),
            false,
        ),
        (
            validating().with_predicates([Predicate::equal_to("status", "open")]),
            false,
        ),
        (
            validating().with_predicates([Predicate::path("notes/**")]),
            true,
        ),
        (validating().with_severity(Severity::Error), true),
        (validating().with_severity(Severity::Warning), false),
        (
            validating()
                .with_kinds(warning_kinds)
                .with_severity(Severity::Warning),
            false,
        ),
        // Nothing selected at all.
        (
            validating().with_predicates([Predicate::equal_to("status", "none")]),
            false,
        ),
    ] {
        for limit in [1, 2, 3, 100] {
            let pages = drained_pages(&validating_store, &params, limit);
            for page in &pages {
                assert_eq!(page.has_errors, expected, "{params:?} at {limit}: {page:?}");
            }
            // The rows alone would not say so: some pages hold no error.
            if expected && limit == 1 {
                assert!(pages.len() > 1, "{params:?}");
            }
        }
        let summary = validating_store.validate(&params.clone().summarized());
        assert_eq!(summary.has_errors, expected, "the summary of {params:?}");
        let Validation::Summary { by_kind } = &summary.answer else {
            panic!("a summary answered a page");
        };
        assert_eq!(
            by_kind
                .iter()
                .any(|tally| tally.severity == Severity::Error),
            expected,
            "the summary's tallies and its verdict disagree for {params:?}"
        );
        for asked in [
            params.clone(),
            params.clone().with_limit(1),
            params.clone().summarized(),
        ] {
            // A selection its compilation proves empty asks nothing, and
            // neither does one of warnings alone.
            let ran = verdicts_run(&validating_store, &asked);
            assert!(ran == 1 || (!expected && ran == 0), "{ran} for {asked:?}");
        }
    }

    // A warning-only page: the selection's rows are warnings and so is the
    // verdict's reach.
    let warnings =
        validating_store.validate(&validating().with_kinds([FindingKind::PathNamesNoDocument]));
    let Validation::Findings { rows, .. } = &warnings.answer else {
        panic!("a page answered a summary");
    };
    assert!(!rows.is_empty() && rows.iter().all(|row| row.severity == Severity::Warning));
    assert!(!warnings.has_errors);
}

/// **An unsatisfied part and the verdict are two facts**: a part the
/// validate cannot apply is reported whether or not errors stand, and a
/// part that admits nothing reports no error.
#[test]
fn unsatisfied_parts_are_reported_beside_the_verdict() {
    let validating_store = Validating::new("validate-verdict-unsatisfied");
    let resolves = validating().with_predicates([Predicate::resolves(
        ResolutionTarget::new("a").expect("a target"),
    )]);
    for params in [resolves.clone(), resolves.summarized()] {
        let both = validating_store.validate(&params);
        assert!(both.has_errors, "{params:?}");
        assert!(matches!(
            both.unsatisfied.as_slice(),
            [Unsatisfied::ResolvesNotApplicable { .. }]
        ));
    }
    let unknown = validating().with_predicates([Predicate::equal_to("stauts", "open")]);
    for params in [unknown.clone(), unknown.summarized()] {
        let alone = validating_store.validate(&params);
        assert!(!alone.has_errors, "{params:?}");
        assert_eq!(alone.unsatisfied.len(), 1, "{params:?}");
    }
}

/// **A rule's selection judges the findings citing it**: an error citing the
/// rule is found, and one citing another rule is not.
#[test]
fn a_rules_selection_answers_the_verdict_of_the_findings_citing_it() {
    let validating_store = ruling("validate-verdict-rule");
    for (params, expected) in [
        (citing("tasks"), true),
        (citing("open"), true),
        (citing("idle"), false),
        (
            citing("tasks").with_predicates([Predicate::path("notes/**")]),
            false,
        ),
    ] {
        for asked in [params.clone().with_limit(1), params.clone().summarized()] {
            assert_eq!(
                validating_store.validate(&asked).has_errors,
                expected,
                "{asked:?}"
            );
            assert_eq!(verdicts_run(&validating_store, &asked), 1, "{asked:?}");
        }
    }
}

// ---- the plan bar ----

/// Judge a verdict: one covering seek of `index` at each `(kind, error)`
/// cell under `constraint`, nothing read end to end and nothing sorted. A
/// keeping document part adds a bounded error prefix and an indexed
/// document drive that seeks each exact path once across finding kinds.
fn judge_verdict(
    verdict: &QueryPlan,
    table: &str,
    alias: &str,
    index: &str,
    constraint: &str,
    with_document_drive: bool,
) {
    verdict.assert_no_full_scan();
    verdict.assert_no_temp_btree();
    let rows = rows_of(verdict, alias);
    rows.assert_searches_through(table, Access::Index(index));
    rows.assert_search_constraint(table, constraint);
    if with_document_drive {
        // The first two seeks read the prefix and check for another candidate.
        // The fallback seeks the exact path once for all requested kinds.
        assert_eq!(rows.rows().len(), 2, "{:?}", rows.rows());
        let paths = rows_of(verdict, "vf");
        paths.assert_searches_through("findings", Access::Index("findings_path"));
        paths.assert_search_constraint("findings", "(path=? AND vault_schema_fingerprint=?)");
        assert_eq!(paths.rows().len(), 1);
        if table == "finding_rules" {
            let membership = rows_of(verdict, "vr");
            membership.assert_searches_through("finding_rules", Access::PrimaryKey);
            membership.assert_search_constraint("finding_rules", "(finding=? AND rule=?)");
        }
    }
    assert!(
        rows.rows()
            .iter()
            .all(|row| row.detail.contains("COVERING INDEX")),
        "a verdict read a finding's row: {:?}\nemitted SQL: {}",
        verdict.rows(),
        verdict.sql()
    );
    let documents = rows_of(verdict, "dv");
    if with_document_drive {
        assert_eq!(documents.rows().len(), 2, "{:?}", documents.rows());
        documents.assert_searches_through("documents", Access::Index("documents_path"));
        documents.assert_searches_through("documents", Access::RowId);
    }
    for row in documents.rows() {
        assert!(
            row.detail.contains("documents_path") || row.detail.contains("PRIMARY KEY"),
            "a verdict reached a document other than at an error's path: {:?}\nemitted SQL: {}",
            verdict.rows(),
            verdict.sql()
        );
    }
}

/// The one verdict plan a validate of `params` ran.
fn verdict_plan(validating_store: &Validating, params: &ValidateParams) -> QueryPlan {
    let plans = plans_of(&validating_store.plans(params), ValidateStatement::Verdict);
    assert_eq!(plans.len(), 1, "{params:?}");
    plans.into_iter().next().expect("one verdict")
}

/// [`verdict_plan_bar_on_either_root`]: the verdict over the findings and
/// over a rule's rows, unnarrowed, by a path part and by document parts, on
/// a page, a continuation and a summary alike.
fn the_verdict_seeks_the_error_cells_and_stops_at_one(
    validating_store: &Validating,
    ruled_store: &Validating,
) {
    for (params, constraint, driven) in [
        (validating(), SUMMARY_SEEK, false),
        (validating().with_limit(1), SUMMARY_SEEK, false),
        (validating().summarized(), SUMMARY_SEEK, false),
        (
            validating().with_severity(Severity::Error),
            SUMMARY_SEEK,
            false,
        ),
        (
            validating().with_kinds([FindingKind::UndeclaredTag]),
            SUMMARY_SEEK,
            false,
        ),
        (
            validating().with_predicates([Predicate::path("NOTES/**")]),
            SUMMARY_RANGE_SEEK,
            false,
        ),
        (
            validating().with_predicates([Predicate::tag("draft")]),
            SUMMARY_SEEK,
            true,
        ),
        (
            validating().with_predicates([Predicate::matches("body")]),
            SUMMARY_SEEK,
            true,
        ),
        (
            validating()
                .with_predicates([
                    Predicate::equal_to("status", "open"),
                    Predicate::path("*.md"),
                ])
                .summarized(),
            SUMMARY_RANGE_SEEK,
            true,
        ),
    ] {
        let verdict = verdict_plan(validating_store, &params);
        judge_verdict(
            &verdict,
            "findings",
            "f",
            SEVERITY_INDEX,
            constraint,
            driven,
        );
    }
    for (params, constraint, driven) in [
        (citing("tasks"), RULE_SUMMARY_SEEK, false),
        (citing("tasks").summarized(), RULE_SUMMARY_SEEK, false),
        (
            citing("tasks").with_predicates([Predicate::path("notes/**")]),
            RULE_SUMMARY_RANGE_SEEK,
            false,
        ),
        (
            citing("tasks").with_predicates([Predicate::equal_to("status", "open")]),
            RULE_SUMMARY_SEEK,
            true,
        ),
    ] {
        let verdict = verdict_plan(ruled_store, &params);
        judge_verdict(
            &verdict,
            "finding_rules",
            "fr",
            RULE_SEVERITY_INDEX,
            constraint,
            driven,
        );
    }
}

/// **The verdict is one covering seek per error cell on either root**, with
/// rewritten-plan and index-drop negative controls.
#[test]
fn verdict_plan_bar_on_either_root() {
    for order in ROOTS {
        let mut validating_store = Validating::under("validate-verdict-plan", order);
        let ruled_store = Validating::with_rules_under("validate-verdict-rule-plan", 0, order);
        the_verdict_seeks_the_error_cells_and_stops_at_one(&validating_store, &ruled_store);

        let tagged = validating().with_predicates([Predicate::tag("draft")]);
        let seeking = verdict_plan(&validating_store, &tagged);
        // Control: the cells read end to end.
        let scanned = rewritten(&seeking, |detail| {
            detail.replace(
                &format!("SEARCH f USING COVERING INDEX {SEVERITY_INDEX} {SUMMARY_SEEK}"),
                "SCAN f",
            )
        });
        failure_of("a verdict that scans the findings", || {
            judge_verdict(
                &scanned,
                "findings",
                "f",
                SEVERITY_INDEX,
                SUMMARY_SEEK,
                true,
            )
        });
        // Control: a document drive that reads all documents end to end.
        let driven = rewritten(&seeking, |detail| {
            if detail.starts_with("SEARCH dv ") {
                "SCAN dv".to_string()
            } else {
                detail.to_string()
            }
        });
        failure_of("a verdict that scans documents", || {
            judge_verdict(&driven, "findings", "f", SEVERITY_INDEX, SUMMARY_SEEK, true)
        });
        let uncorrelated = rewritten(&seeking, |detail| {
            detail.replace(
                "(path=? AND vault_schema_fingerprint=?)",
                "(vault_schema_fingerprint=?)",
            )
        });
        failure_of("a document-driven verdict without a path seek", || {
            judge_verdict(
                &uncorrelated,
                "findings",
                "f",
                SEVERITY_INDEX,
                SUMMARY_SEEK,
                true,
            )
        });
        // Control: the index the cells are sought through, dropped.
        validating_store.drop_index(SEVERITY_INDEX);
        let unindexed = verdict_plan(&validating_store, &validating());
        failure_of(&format!("{SEVERITY_INDEX} dropped under {order:?}"), || {
            judge_verdict(
                &unindexed,
                "findings",
                "f",
                SEVERITY_INDEX,
                SUMMARY_SEEK,
                false,
            )
        });
    }
}

// ---- the work bar ----

/// Selected warnings share a field value and search term. Each excluded
/// document is missing that field and holds one error.
fn warnings_among_errors(
    label: &str,
    warnings: usize,
    errors: usize,
    order: StoredPathOrder,
) -> Validating {
    let mut validating_store = Validating::under(label, order);
    let model = declared();
    let matching: Vec<_> = (0..warnings)
        .map(|index| {
            document(
                &format!("selected/{index:04}.md"),
                "selected",
                "evergreen\n",
            )
            .with_frontmatter(Some(map(vec![("status", string("filed"))])), &model)
        })
        .collect();
    let other: Vec<_> = (0..errors)
        .map(|index| {
            document(
                &format!("excluded/{index:04}.md"),
                "excluded",
                "another word\n",
            )
        })
        .collect();
    let mut request = validating_store.store.begin_request();
    write_documents(&mut request, &matching);
    write_documents(&mut request, &other);
    record_findings(
        &mut request,
        matching
            .iter()
            .map(|doc| undeclared(doc.path.as_str(), "bulk"))
            .chain(other.iter().map(|doc| {
                judged(
                    FindingKind::RequiredMissing,
                    Severity::Error,
                    doc.path.as_str(),
                    Some("status"),
                    &["tasks"],
                    None,
                )
            })),
    );
    validating_store
}

/// Out-of-selection errors must not add work to a selective verdict. The
/// matching documents have warnings and are reachable from either index.
#[test]
fn selective_verdicts_do_not_walk_excluded_errors() {
    for order in ROOTS {
        let small = warnings_among_errors("validate-verdict-excluded-small", 3, 100, order);
        let large = warnings_among_errors("validate-verdict-excluded-large", 3, 1000, order);
        let mut readings = Vec::new();
        for part in [
            Predicate::equal_to("status", "filed"),
            Predicate::matches("evergreen"),
        ] {
            let params = validating().with_predicates([part]);
            for asked in [params.clone().with_limit(1), params.summarized()] {
                let small = small.validate(&asked);
                let large = large.validate(&asked);
                assert!(small.work.rows_read > 0, "{asked:?}");
                assert!(!small.has_errors && !large.has_errors, "{asked:?}");
                assert_eq!(large.work.full_scan_steps, 0, "{asked:?}");
                readings.push((asked, small.work, large.work));
            }
        }
        assert!(
            readings.iter().all(|(_, small, large)| small == large),
            "a selective verdict grew with excluded errors: {readings:#?}"
        );
    }
}

/// A broad drain may pay for the complete verdict once, then each page pays
/// only for its own rows even when both warnings and excluded errors grow.
#[test]
fn a_broad_filtered_drain_pays_for_the_verdict_once() {
    for order in ROOTS {
        let drain = |scale: usize| {
            let mut validating_store =
                warnings_among_errors("validate-verdict-drain", 40 * scale, 80 * scale, order);
            validating_store.store.finish_construction().unwrap();
            let params = validating().with_predicates([Predicate::equal_to("status", "filed")]);
            let pages = drained_pages(&validating_store, &params, 5);
            assert_eq!(pages.len(), 8 * scale);
            assert!(pages.iter().all(|page| !page.has_errors));
            let Validation::Findings {
                next: Some(next), ..
            } = &pages[0].answer
            else {
                panic!("the drain has a continuation");
            };
            let interior = pages[1..pages.len() - 1]
                .iter()
                .map(|page| page.work)
                .collect::<Vec<_>>();
            let continued = params.with_limit(5).with_after(next.clone());
            let verdicts = verdicts_run(&validating_store, &continued);
            (pages[0].work.vm_steps, interior, verdicts)
        };
        let (small_first, small, small_verdicts) = drain(1);
        let (large_first, large, large_verdicts) = drain(5);
        assert!(
            small.iter().chain(&large).all(|work| *work == small[0]),
            "{order:?}: first pages {small_first}, {large_first}; first continuations {:?}, {:?}",
            small[0],
            large[0]
        );
        assert_eq!((small_verdicts, large_verdicts), (0, 0));
    }
}

#[test]
fn a_path_only_drain_checks_excluded_errors_once() {
    for order in ROOTS {
        let mut store = warnings_among_errors("validate-path-drain", 40, 100, order);
        store.store.finish_construction().unwrap();
        // No literal prefix limits the error seek. Only the warnings match.
        let params = validating().with_predicates([Predicate::path("*lected/*.md")]);
        let first = store.validate(&params.clone().with_limit(5));
        assert!(!first.has_errors);
        let Validation::Findings {
            next: Some(cursor), ..
        } = first.answer
        else {
            panic!("the selected warnings span several pages");
        };
        let continued = params.with_limit(5).with_after(cursor);
        assert_eq!(verdicts_run(&store, &continued), 0);
        let other = continued.with_predicates([Predicate::path("*cluded/*.md")]);
        assert!(store.validate(&other).has_errors);
    }
}

#[test]
fn a_continuation_checks_its_selection_and_current_facts() {
    let mut store = warnings_among_errors("validate-verdict-moves", 5, 80, ROOTS[0]);
    store.store.finish_construction().unwrap();
    let filed = validating().with_predicates([Predicate::equal_to("status", "filed")]);
    let first = store.validate(&filed.clone().with_limit(1));
    assert!(!first.has_errors);
    let Validation::Findings {
        next: Some(cursor), ..
    } = first.answer
    else {
        panic!("the filtered page has a continuation");
    };
    let continued = filed.clone().with_limit(2).with_after(cursor);
    assert_eq!(verdicts_run(&store, &continued), 0);

    let excluded = continued
        .clone()
        .with_predicates([Predicate::matches("another")]);
    assert!(store.validate(&excluded).has_errors);
    assert!(!store.validate(&continued).has_errors);

    // The added error sorts before the cursor, while the continuation still
    // returns warning rows. Its verdict must see the write anyway.
    let path = DocumentPath::new("selected/0000.md").unwrap();
    record_findings(
        &mut store.store.begin_request(),
        [judged(
            FindingKind::RequiredMissing,
            Severity::Error,
            path.as_str(),
            Some("category"),
            &["tasks"],
            None,
        )],
    );
    assert!(store.validate(&continued).has_errors);
    assert!(
        store
            .validate(&continued.clone().with_rule("tasks"))
            .has_errors
    );
    assert!(
        !store
            .validate(&continued.clone().with_rule("idle"))
            .has_errors
    );
    assert!(
        !store
            .validate(&continued.clone().with_kinds([FindingKind::UndeclaredTag]))
            .has_errors
    );
    assert!(store.validate(&filed.clone().summarized()).has_errors);

    store
        .store
        .begin_request()
        .discard_findings_about(&path, DiscardScope::Kinds(&[FindingKind::RequiredMissing]))
        .unwrap();
    assert!(
        !store.validate(&continued).has_errors,
        "the only selected error was discarded"
    );

    let excluded = validating().with_predicates([Predicate::matches("another")]);
    assert!(store.validate(&excluded).has_errors);
    store
        .store
        .begin_request()
        .pin_vault_schema(b"replacement", "replacement")
        .unwrap();
    assert!(
        !store
            .snapshot()
            .validate(&excluded, &ContentModel::under("replacement"))
            .unwrap()
            .has_errors,
        "the replacement pin discarded the errors"
    );
}

#[test]
fn a_snapshot_established_during_construction_neither_seeds_nor_uses_reuse() {
    let mut store = warnings_among_errors("validate-verdict-early", 5, 30, ROOTS[0]);
    let params = validating().with_predicates([Predicate::matches("evergreen")]);
    let early = store.snapshot();
    let count = |snapshot: &Snapshot| {
        count_verdicts(&snapshot.validate_plans(&params, &declared()).unwrap())
    };
    assert_eq!(count(&early), 1);
    assert_eq!(count(&early), 1);
    store.store.finish_construction().unwrap();
    let reader = std::sync::Arc::new(store.store.open_reader().reader.unwrap());
    let finished = reader.try_take().unwrap().establish().unwrap();
    assert_eq!(
        early.reading().write_generation(),
        finished.reading().write_generation()
    );
    assert_eq!(count(&finished), 1);
    assert_eq!(count(&finished), 0);
    assert_eq!(count(&early), 1);
}

/// **A verdict can finish in its error cells while the matched set grows**:
/// over two vault sizes whose added documents each hold a warning
/// and match a document part, a continuation and its verdict cost the same,
/// a verdict proving no error stands included, and so does a page or a
/// summary a path part keeps away from the added findings.
#[test]
fn a_verdict_costs_the_same_while_the_documents_a_part_matches_grow() {
    for order in ROOTS {
        let small = Validating::with_bulk_under("validate-verdict-work-small", 25, order);
        let large = Validating::with_bulk_under("validate-verdict-work-large", 250, order);
        for (parts, expected) in [
            (vec![Predicate::equal_to("status", "filed")], false),
            // `notes/d.md` holds no status, so its error stands in the selection.
            (vec![Predicate::not_equal_to("status", "open")], true),
            (vec![Predicate::path("bulk/**")], false),
            (vec![], true),
        ] {
            let params = validating().with_predicates(parts);
            assert_eq!(large.validate(&params).has_errors, expected, "{params:?}");
            let (small_work, large_work) = (
                work_leaving(&small, &params, 2, 10),
                work_leaving(&large, &params, 2, 10),
            );
            assert_eq!(
                small_work, large_work,
                "a continuation's work grew: {params:?}"
            );
            assert_eq!(large_work.full_scan_steps, 0, "{params:?}");
        }
        for params in [
            validating()
                .with_predicates([Predicate::path("notes/**")])
                .with_limit(1),
            validating()
                .with_predicates([Predicate::path("notes/**")])
                .summarized(),
        ] {
            assert!(large.validate(&params).has_errors, "{params:?}");
            judge_narrow(&small, &large, &params);
        }
    }
}
