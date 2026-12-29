//! `search`: one page of the documents the vault's ladder ranks for a
//! plain-text query, narrowed by the shared filters and projected as `find`
//! projects its rows.
//!
//! **Bare means hybrid.** A bare search, and `--mode hybrid`, asks for the
//! vault's enabled rungs whole; `--mode lexical` and `--mode semantic` name
//! the lexical floor or the vector rung exactly; `--no-lexical` and
//! `--no-vector` trim the enabled set. The wire has no spelling for a preset
//! trimmed by a subtraction, so that mix exits 2 here, before any connection,
//! even where the two would agree. A valid selection the vault cannot answer,
//! such as `--mode semantic` with no engine, is the host's typed refusal.
//!
//! **An explanation is asked for.** `--explain` sets the request's `explain`
//! flag, and the host explains each returned hit from the ranking that
//! ordered it; without it the request and its answer are byte for byte what
//! they would be without the option. The client reconstructs nothing.
use super::dispatch::Client;
use super::find::{Marks, cell, header, label, labelled, projected};
use super::grammar::{FIELD_FLAG_HELP, Filters, PageRequest, Paging, Projection};
use super::reads::{self, FILTER_HELP, SELECT_HELP, Shown, continuation, notes};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use loomcli_validators::one_of;
use norn_console::{
    Column as View, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, TableConfig, literal,
    record_set, table,
};
use norn_wire::{
    Column, Freshness, Hit, HitExplanation, LadderDeclaration, Rung, RungReport, RungSelection,
    RungSet, Score, SearchParams, SearchReport, VaultAddress, VaultAnswer, Verb,
};
use serde_json::json;

#[derive(Inputs)]
pub(super) struct Search {
    #[inputs(flatten)]
    vault: VaultOption,
    /// The plain-text query, as one argument: quote several words. Put a
    /// query that starts with a hyphen after --.
    #[argument]
    query: String,
    /// Rank with one preset: lexical (full text), semantic (vectors) or
    /// hybrid (every enabled rung, the default).
    #[option(validate = one_of(["lexical", "semantic", "hybrid"]))]
    mode: Option<String>,
    /// Leave the lexical rung out of the vault's enabled rungs.
    #[option(name = "no-lexical")]
    no_lexical: bool,
    /// Leave the vector rung out of the vault's enabled rungs.
    #[option(name = "no-vector")]
    no_vector: bool,
    /// Answer only hits scored at or above SCORE, on the scale of the rungs
    /// that rank them. Attach a negative score as --min-score=-2.
    #[option(name = "min-score")]
    min_score: Option<String>,
    /// Show how each returned hit's score was reached.
    #[option]
    explain: bool,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    projection: Projection,
    #[inputs(flatten)]
    paging: Paging,
}

impl Search {
    /// Check every input locally, before any connection, and return the
    /// params for whichever vault the selection names.
    fn query(
        &self,
    ) -> Result<
        (
            impl FnOnce(VaultAddress) -> SearchParams + use<>,
            Vec<Column>,
        ),
        Error,
    > {
        let rungs = self.rungs()?;
        let min_score = self
            .min_score
            .as_deref()
            .map(|text| {
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .and_then(|score| Score::new(score).ok())
                    .ok_or_else(|| usage("Supply a finite number for --min-score, such as 0.5."))
            })
            .transpose()?;
        let predicates = self.filters.predicates()?;
        let columns = self.projection.columns()?;
        let PageRequest { limit, after } = self.paging.page()?;
        let (text, explain, shown) = (self.query.clone(), self.explain, columns.clone());
        let query = move |vault| {
            let mut params = SearchParams::new(vault, text)
                .with_predicates(predicates)
                .with_rungs(rungs)
                .with_columns(columns);
            if let Some(min_score) = min_score {
                params = params.with_min_score(min_score);
            }
            if let Some(limit) = limit {
                params = params.with_limit(limit);
            }
            if let Some(after) = after {
                params = params.with_after(after);
            }
            if explain {
                params = params.with_explain();
            }
            params
        };
        Ok((query, shown))
    }

    /// The wire's rung selection. Bare and `hybrid` are the vault's enabled
    /// set; `lexical` and `semantic` name one rung exactly; each `--no-RUNG`
    /// trims the enabled set. A preset beside a subtraction has no wire
    /// spelling, so it is refused here even where the two would agree.
    fn rungs(&self) -> Result<RungSelection, Error> {
        let without: Vec<Rung> = [
            (self.no_lexical, Rung::Lexical),
            (self.no_vector, Rung::Vector),
        ]
        .into_iter()
        .filter_map(|(left_out, rung)| left_out.then_some(rung))
        .collect();
        match self.mode.as_deref() {
            Some(_) if !without.is_empty() => Err(usage(
                "Use --mode or --no-lexical/--no-vector, not both. Remove --mode to trim the \
                vault's enabled rungs, or remove the --no- option to use the preset.",
            )),
            Some("lexical") => Ok(exactly(Rung::Lexical)),
            Some("semantic") => Ok(exactly(Rung::Vector)),
            _ => RungSelection::enabled_without(without).map_err(|_| {
                usage("A search needs lexical or vector. Remove --no-lexical or --no-vector.")
            }),
        }
    }
}

fn exactly(rung: Rung) -> RungSelection {
    RungSelection::exactly(RungSet::of([rung]).expect("a retrieval rung is a ladder"))
}

pub(super) fn command(client: Client) -> Command<Search, ValueResult<Shown<SearchReport>>> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} A bare search ranks with every rung the vault enables. --mode \
            lexical ranks by full text, --mode semantic by vectors, and --mode hybrid by \
            every enabled rung. --no-lexical and --no-vector leave a rung out of the \
            enabled rungs; combining either with --mode exits 2. {FILTER_HELP} {FIELD_FLAG_HELP} \
            --col adds a column \
            to each hit. --explain shows how each returned hit's score was reached, \
            without changing any score, order or cursor. One invocation returns one \
            page. Use --cursor for the next."
        ))
        .examples([
            CommandExample::new("search --vault notes 'release plan'"),
            CommandExample::new("search --vault notes plan --mode lexical --explain"),
            CommandExample::new("search --vault notes plan --no-vector --tag work --col status"),
            CommandExample::new("search --vault notes -- -draft"),
        ]);
    Command::new("search")
        .description("Search documents by relevance to a query.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Search>()
        .result(
            norn_console::page_views(human, |meta| {
                meta["report"]["page"].as_object_mut()?.remove("rows")
            })
            .view(norn_console::TABLE, loomcli_core::View::new(grid)),
        )
        .action(
            move |ctx: Context<Search, ValueResult<Shown<SearchReport>>>| {
                let client = client.clone();
                async move {
                    let (query, columns) = ctx.inputs.query()?;
                    let labels = columns.iter().filter_map(label).collect();
                    reads::answer(
                        &client,
                        &ctx,
                        &ctx.inputs.vault,
                        Verb::Search,
                        query,
                        |answer| Shown { labels, answer },
                    )
                    .await
                }
            },
        )
}

fn human(shown: &Shown<SearchReport>, ctx: &ViewContext) -> Result<String, Error> {
    let columns = labelled(&shown.labels, &["score", "explanation"]);
    let marks = Marks::new(ctx);
    let rows: Vec<Entries> = shown
        .answer
        .report
        .page
        .rows
        .iter()
        .map(|hit| {
            let mut entries = vec![
                ("path".to_owned(), literal(hit.path.as_str())),
                ("score".to_owned(), hit.score.to_string()),
            ];
            if let Some(reached) = &hit.explanation {
                entries.push(("explanation".to_owned(), explanation(reached)));
            }
            if let Some(row) = &hit.document {
                entries.extend(projected(row, &columns, &marks));
            }
            entries
        })
        .collect();
    Ok(record_set("path", &rows, ctx)? + &closing(&shown.answer))
}

fn grid(shown: &Shown<SearchReport>, ctx: &ViewContext) -> Result<String, Error> {
    let answer = &shown.answer;
    let page = &answer.report.page;
    let explained = page.rows.iter().any(|hit| hit.explanation.is_some());
    let mut text = if page.rows.is_empty() {
        "No documents on this page.\n".to_owned()
    } else {
        let mut columns = vec![
            View::new("path")
                .header("Path")
                .format(|_, hit: &Hit, _| literal(hit.path.as_str())),
            View::new("score")
                .header("Score")
                .format(|_, hit: &Hit, _| hit.score.to_string()),
        ];
        for label in &shown.labels {
            let label = label.clone();
            columns.push(View::new("path").header(header(&label)).format(
                move |_, hit: &Hit, _| {
                    hit.document
                        .as_ref()
                        .map_or_else(String::new, |row| cell(row, &label))
                },
            ));
        }
        if explained {
            columns.push(
                View::new("path")
                    .header("Explanation")
                    .format(|_, hit: &Hit, _| {
                        hit.explanation
                            .as_ref()
                            .map_or_else(String::new, explanation)
                    }),
            );
        }
        table(TableConfig::new().columns(columns)).render(&page.rows, ctx)?
    };
    text.push_str(&closing(answer));
    Ok(text)
}

/// What follows the hits of either human view: how they were ranked, then
/// what the answer carries beside them.
fn closing(answer: &VaultAnswer<SearchReport>) -> String {
    let report = &answer.report;
    let page = &report.page;
    let mut text = ladder(&report.ladder);
    if let Some(k) = page.rows.iter().find_map(|hit| match &hit.explanation {
        Some(HitExplanation::Fused { k, .. }) => Some(*k),
        _ => None,
    }) {
        text.push_str(&format!(
            "Each rung that ranked a hit adds 1 / ({k} + rank) to its score.\n"
        ));
    }
    text.push_str(&notes(answer));
    text.push_str(&continuation(page.next.as_ref(), &page.moved));
    text
}

/// A wire word, as the wire spells it.
fn word<T: serde::Serialize>(value: &T) -> String {
    json!(value).as_str().unwrap_or("unknown").to_owned()
}

/// How one hit's score was reached, as data: `lexical bm25 2.5`, or each
/// contributing rung with its rank and share.
fn explanation(explanation: &HitExplanation) -> String {
    match explanation {
        HitExplanation::Single {
            rung,
            method,
            score,
            ..
        } => format!("{} {} {score}", word(rung), word(method)),
        HitExplanation::Fused { contributions, .. } => contributions
            .iter()
            .map(|part| {
                format!(
                    "{} rank {} adds {}",
                    word(&part.rung),
                    part.rank,
                    part.contribution
                )
            })
            .collect::<Vec<_>>()
            .join(", "),
        _ => "(an explanation this client cannot show)".to_owned(),
    }
}

/// The ladder that ranked the page, one labeled line.
fn ladder(ladder: &LadderDeclaration) -> String {
    let rungs: Vec<String> = ladder
        .rungs()
        .iter()
        .map(|report| match report {
            RungReport::Lexical { .. } => "lexical".to_owned(),
            RungReport::Vector {
                model, freshness, ..
            } => {
                let lag = match freshness {
                    Freshness::Trailing { generations: 0, .. } => "current".to_owned(),
                    Freshness::Trailing { generations, .. } => {
                        format!("{generations} generations behind")
                    }
                    _ => "rescanning".to_owned(),
                };
                format!(
                    "vector ({} {}, {lag})",
                    literal(&model.id),
                    literal(&model.version)
                )
            }
            other => word(&other.rung()),
        })
        .collect();
    let repeatable = if ladder.repeatable() {
        ""
    } else {
        " The order can change as the engine catches up."
    };
    format!("Ranked by {}.{repeatable}\n", rungs.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::tests::{message, no_filters};
    use norn_wire::Column;
    use norn_wire::Predicate;
    use norn_wire::VaultName;

    fn search(query: &str) -> Search {
        Search {
            vault: VaultOption::default(),
            query: query.to_owned(),
            mode: None,
            no_lexical: false,
            no_vector: false,
            min_score: None,
            explain: false,
            filters: no_filters(),
            projection: Projection {
                col: vec![],
                all_cols: false,
            },
            paging: Paging {
                limit: None,
                cursor: None,
            },
        }
    }

    fn sent(search: &Search) -> SearchParams {
        let (query, _) = search
            .query()
            .unwrap_or_else(|error| panic!("{}", message(error)));
        query(VaultAddress::name(VaultName::new("notes").unwrap()))
    }

    fn selected(search: &Search) -> RungSelection {
        sent(search).rungs
    }

    /// **Bare means hybrid**: the vault's enabled set whole. A preset names
    /// an exact set, `hybrid` the enabled set, and a subtraction trims the
    /// enabled set alone.
    #[test]
    fn presets_and_subtractions_select_the_wire_rungs() {
        assert_eq!(selected(&search("alpha")), RungSelection::enabled());
        for (mode, expected) in [
            ("hybrid", RungSelection::enabled()),
            ("lexical", exactly(Rung::Lexical)),
            ("semantic", exactly(Rung::Vector)),
        ] {
            let preset = Search {
                mode: Some(mode.to_owned()),
                ..search("alpha")
            };
            assert_eq!(selected(&preset), expected, "{mode}");
        }
        let no_vector = Search {
            no_vector: true,
            ..search("alpha")
        };
        assert_eq!(
            selected(&no_vector),
            RungSelection::enabled_without([Rung::Vector]).unwrap()
        );
        let no_lexical = Search {
            no_lexical: true,
            ..search("alpha")
        };
        assert_eq!(
            selected(&no_lexical),
            RungSelection::enabled_without([Rung::Lexical]).unwrap()
        );
    }

    /// **A preset with a subtraction is refused before any connection**, even
    /// where the two would agree, with guidance to drop one or the other; and
    /// a subtraction leaving no retrieval rung is refused the same way.
    #[test]
    fn a_preset_with_a_subtraction_or_an_empty_subtraction_is_a_usage_error() {
        for mode in ["hybrid", "lexical", "semantic"] {
            for (no_lexical, no_vector) in [(true, false), (false, true), (true, true)] {
                let mixed = Search {
                    mode: Some(mode.to_owned()),
                    no_lexical,
                    no_vector,
                    ..search("alpha")
                };
                let refusal = message(mixed.query().err().expect("a refusal"));
                assert!(
                    refusal.contains("--mode") && refusal.contains("Remove"),
                    "{mode}: {refusal}"
                );
            }
        }
        let nothing = Search {
            no_lexical: true,
            no_vector: true,
            ..search("alpha")
        };
        let refusal = message(nothing.query().err().expect("a refusal"));
        assert!(refusal.contains("lexical or vector"), "{refusal}");
    }

    /// One typed request from the shared grammar: the query exactly as
    /// written, a leading hyphen and surrounding spaces kept, the filters,
    /// projection, floor, page and explanation flag it names, and no
    /// explanation unless asked.
    #[test]
    fn search_builds_one_typed_request_from_the_shared_grammar() {
        let plain = sent(&search(" -draft  notes "));
        assert_eq!(
            plain,
            SearchParams::new(
                VaultAddress::name(VaultName::new("notes").unwrap()),
                " -draft  notes "
            )
        );
        assert!(!plain.explain);

        let full = Search {
            min_score: Some("-1.5".into()),
            explain: true,
            filters: Filters {
                eq: vec!["status:draft".into()],
                tag: vec!["work".into()],
                ..no_filters()
            },
            projection: Projection {
                col: vec!["status".into()],
                all_cols: false,
            },
            paging: Paging {
                limit: Some("5".into()),
                cursor: None,
            },
            ..search("alpha")
        };
        assert_eq!(
            sent(&full),
            SearchParams::new(
                VaultAddress::name(VaultName::new("notes").unwrap()),
                "alpha"
            )
            .with_predicates([
                Predicate::equal_to("status", "draft"),
                Predicate::tag("work")
            ])
            .with_columns([Column::field("status")])
            .with_min_score(Score::new(-1.5).unwrap())
            .with_limit(5)
            .with_explain()
        );

        for bad in ["", "abc", "NaN", "inf", "1e999"] {
            let floored = Search {
                min_score: Some(bad.into()),
                ..search("alpha")
            };
            let refusal = message(floored.query().err().expect("a refusal"));
            assert!(refusal.contains("--min-score"), "{bad}: {refusal}");
        }
    }

    #[tokio::test]
    async fn field_equality_spellings_build_the_same_search_request() {
        crate::grammar::tests::check_field_equality(
            &["search", "release"],
            |inputs: Search, vault, predicate| {
                let (query, _) = inputs.query().unwrap();
                assert_eq!(
                    query(vault.clone()),
                    SearchParams::new(vault, "release").with_predicates([predicate])
                );
            },
        )
        .await;
    }

    use crate::reads::testing::{answer, piped};
    use serde_json::Value;

    fn shown(labels: &[&str], rows: Value) -> Shown<SearchReport> {
        Shown {
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            answer: answer(json!({
                "ladder": {"rungs": [{"rung": "lexical"}], "repeatable": true},
                "page": {"rows": rows, "next": null, "moved": []},
                "rule_sets": [],
            })),
        }
    }

    #[test]
    fn a_hit_is_a_record_with_its_score_its_explanation_then_its_columns() {
        let fields = json!({"state": "known", "value": {
            "score": {"kind": "scalar", "raw": "9"},
            "status": {"kind": "scalar", "raw": "draft"}}});
        let hit = json!({"path": "a.md", "score": 0.5,
            "document": {"path": "a.md", "fields": fields},
            "explanation": {"ranking": "fused", "method": "reciprocal_rank", "k": 60,
                "contributions": [{"rung": "lexical", "rank": 1, "contribution": 0.25},
                    {"rung": "vector", "rank": 2, "contribution": 0.25}],
                "score": 0.5}});
        let labels = ["field:score", "field:explanation", "field:status"];
        assert_eq!(
            piped(human, &shown(&labels, json!([hit]))),
            "path               a.md\n\
             score              0.5\n\
             explanation        lexical rank 1 adds 0.25, vector rank 2 adds 0.25\n\
             field:score        \"9\"\n\
             field:explanation  (absent)\n\
             status             \"draft\"\n\n\
             1 record\n\
             Ranked by lexical.\n\
             Each rung that ranked a hit adds 1 / (60 + rank) to its score.\n"
        );
    }

    #[test]
    fn a_search_that_finds_nothing_counts_no_record_and_names_its_ranking() {
        let none = shown(&[], json!([]));
        assert_eq!(piped(human, &none), "0 records\nRanked by lexical.\n");
        assert_eq!(
            piped(grid, &none),
            "No documents on this page.\nRanked by lexical.\n"
        );
    }
}
