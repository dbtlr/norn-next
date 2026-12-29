//! Report one page of findings or a summary by kind and severity.
//!
//! The host checks the complete selection for errors on the same snapshot.
//! Exit 4 reports a matching error. An unsatisfied part takes precedence with
//! exit 3. Both outcomes preserve the report.
use super::dispatch::Client;
use super::find::Marks;
use super::grammar::{FIELD_FLAG_HELP, Filters, Findings, PageRequest, Paging};
use super::reads::{
    self, FILTER_HELP, SELECT_HELP, candidates_text, continuation, hint_text, listed, notes,
    span_text,
};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, Entries, HELP_COMMAND, HelpCommandFacts, Severity as Mark, TableConfig,
    literal, record_set, severity_tally, table, tally,
};
use norn_wire::{
    FindingRow, KindTally, RuleSet, Severity, ValidateParams, ValidateReport, ValueHead,
    VaultAddress, VaultAnswer, Verb,
};
use serde_json::json;

type Answer = VaultAnswer<ValidateReport>;

#[derive(Inputs)]
pub(super) struct Validate {
    #[inputs(flatten)]
    vault: VaultOption,
    #[inputs(flatten)]
    findings: Findings,
    /// Answer one count per kind and severity instead of the findings.
    #[option]
    summary: bool,
    #[inputs(flatten)]
    filters: Filters,
    #[inputs(flatten)]
    paging: Paging,
}

impl Validate {
    /// Check every input locally, before any connection, and return the
    /// params for whichever vault the selection names.
    fn query(&self) -> Result<impl FnOnce(VaultAddress) -> ValidateParams + use<>, Error> {
        let kinds = self.findings.kinds()?;
        let fields = self.findings.fields()?;
        let targets = self.findings.targets()?;
        let severity = self.findings.severity()?;
        let rule = self.findings.rule()?;
        if self.summary && self.paging.is_set() {
            return Err(usage(
                "A summary answers every count at once. Remove --limit and --cursor, \
                or remove --summary.",
            ));
        }
        let predicates = self.filters.predicates()?;
        let PageRequest { limit, after } = self.paging.page()?;
        let summary = self.summary;
        Ok(move |vault| {
            let mut params = ValidateParams::new(vault)
                .with_predicates(predicates)
                .with_kinds(kinds)
                .with_fields(fields)
                .with_targets(targets);
            if let Some(severity) = severity {
                params = params.with_severity(severity);
            }
            if let Some(rule) = rule {
                params = params.with_rule(rule);
            }
            if summary {
                params = params.summarized();
            }
            if let Some(limit) = limit {
                params = params.with_limit(limit);
            }
            if let Some(after) = after {
                params = params.with_after(after);
            }
            params
        })
    }
}

pub(super) fn command(client: Client) -> Command<Validate, ValueResult<Answer>> {
    let help = HelpCommandFacts::new()
        .details(format!(
            "{SELECT_HELP} {FILTER_HELP} {FIELD_FLAG_HELP} \
            Use --kind, --field, --target, --severity and --rule to narrow \
            the findings. Exit 4 means at least one matching error exists on any page. \
            Exit 3 means the host could not honor part of the request, even if it also \
            found errors. Both exits preserve the report. Use --cursor for the next \
            page or --summary for totals by kind and severity."
        ))
        .examples([
            CommandExample::new("validate --vault notes"),
            CommandExample::new("validate --vault notes --summary"),
            CommandExample::new("validate --vault notes --severity error --path 'projects/**'"),
            CommandExample::new("validate --vault notes --kind link/broken --format jsonl"),
            CommandExample::new("validate --vault notes --field owner"),
            CommandExample::new("validate --vault notes --target 'projects/old plan'"),
        ]);
    Command::new("validate")
        .description("Report the findings in a vault and check for matching errors.")
        .extend([HELP_COMMAND.value(help)])
        .inputs::<Validate>()
        .result(
            norn_console::page_views(human, |meta| {
                meta.get_mut("report")?
                    .get_mut("page")?
                    .as_object_mut()?
                    .remove("rows")
            })
            .view(norn_console::TABLE, loomcli_core::View::new(grid)),
        )
        .action(move |ctx: Context<Validate, ValueResult<Answer>>| {
            let client = client.clone();
            async move {
                let query = ctx.inputs.query()?;
                reads::judged(
                    &client,
                    &ctx,
                    &ctx.inputs.vault,
                    Verb::Validate,
                    query,
                    exit,
                    |answer| answer,
                )
                .await
            }
        })
}

/// Set the exit status for a fully honored request, including errors outside this page.
fn exit(report: &ValidateReport) -> u8 {
    if report.has_errors() { 4 } else { 0 }
}

/// Report the verdict for all pages together.
fn verdict(has_errors: bool) -> &'static str {
    if has_errors {
        "Verdict: at least one matching error was found.\n"
    } else {
        "Verdict: no matching errors.\n"
    }
}

fn human(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let text = match &answer.report {
        ValidateReport::Findings {
            page, rule_sets, ..
        } => finding_records(&page.rows, rule_sets, ctx)?,
        ValidateReport::Summary { by_kind, .. } => summary_text(by_kind, ctx),
        _ => String::new(),
    };
    Ok(text + &closing(answer))
}

/// Findings as a record set, each with every part it holds.
pub(crate) fn finding_records(
    rows: &[FindingRow],
    rule_sets: &[RuleSet],
    ctx: &ViewContext,
) -> Result<String, Error> {
    let marks = Marks::new(ctx);
    let rows: Vec<Entries> = rows
        .iter()
        .map(|row| finding_entries(row, rule_sets, &marks))
        .collect();
    record_set("kind", &rows, ctx)
}

fn finding_entries(row: &FindingRow, rule_sets: &[RuleSet], marks: &Marks) -> Entries {
    let quoted = |text: &String| literal(&json!(text).to_string());
    let names = |names: &[String], total| listed(names.iter().map(quoted).collect(), total, ", ");
    let severity = format!("{} {}", marks.severity(row.severity), row.severity);
    // The answer lists its rule sets in the order of their identities.
    let rules = row.rule_set.and_then(|id| {
        let at = rule_sets.binary_search_by_key(&id, |set| set.id).ok()?;
        Some(&rule_sets[at].rules)
    });
    let judged = row.target_type.as_ref();
    [
        ("severity", Some(severity)),
        ("kind", Some(row.kind.as_str().to_owned())),
        ("path", Some(literal(row.path.as_str()))),
        ("target", row.target.as_ref().map(quoted)),
        ("span", row.span.as_ref().map(span_text)),
        ("message", Some(literal(&row.message))),
        ("hint", row.hint.as_ref().map(hint_text)),
        ("value", row.value.as_ref().map(value_text)),
        (
            "candidates",
            (row.head.total() > 0).then(|| candidates_text(&row.head)),
        ),
        ("link", judged.map(|judged| quoted(&judged.link))),
        (
            "allowed",
            judged.map(|judged| names(judged.allowed.types(), judged.allowed.total())),
        ),
        ("rules", rules.map(|rules| names(rules, rules.len() as u64))),
    ]
    .into_iter()
    .filter_map(|(label, value)| Some((label.to_owned(), value?)))
    .collect()
}

/// The value a finding judged. A cut one gives its hash too, which alone
/// tells it from another value with the same start.
fn value_text(value: &ValueHead) -> String {
    let text = literal(&json!(value.text()).to_string());
    if !value.is_truncated() {
        return text;
    }
    format!(
        "{text}\n({} of {} bytes shown, {})",
        value.text().len(),
        value.byte_length(),
        value.hash()
    )
}

/// How many findings stand at each severity, then the kinds of each.
fn summary_text(by_kind: &[KindTally], ctx: &ViewContext) -> String {
    let classes: Vec<(Mark, u64, &str, String)> = [
        (Severity::Warning, Mark::Warning, "warning", "warnings"),
        (Severity::Error, Mark::Error, "error", "errors"),
    ]
    .into_iter()
    .filter_map(|(severity, mark, one, many)| {
        let kinds: Vec<(String, u64)> = by_kind
            .iter()
            .filter(|row| row.severity == severity)
            .map(|row| (row.kind.as_str().to_owned(), row.count))
            .collect();
        let count = kinds.iter().map(|(_, count)| count).sum();
        let noun = if count == 1 { one } else { many };
        let rows = tally(&format!("{many} by kind"), &kinds, ctx);
        (count > 0).then_some((mark, count, noun, rows))
    })
    .collect();
    if classes.is_empty() {
        return severity_tally(&[(Mark::Pass, 0, "findings")], ctx);
    }
    let counts: Vec<(Mark, u64, &str)> = classes
        .iter()
        .map(|(mark, count, noun, _)| (*mark, *count, *noun))
        .collect();
    classes
        .iter()
        .fold(severity_tally(&counts, ctx), |text, (.., rows)| {
            text + "\n" + rows
        })
}

fn grid(answer: &Answer, ctx: &ViewContext) -> Result<String, Error> {
    let mut text = match &answer.report {
        ValidateReport::Findings { page, .. } if page.rows.is_empty() => {
            "No findings on this page.\n".to_owned()
        }
        ValidateReport::Findings { page, .. } => {
            let columns = vec![
                Column::new("severity")
                    .header("Severity")
                    .format(|_, row: &FindingRow, _| row.severity.as_str().to_owned()),
                Column::new("kind")
                    .header("Kind")
                    .format(|_, row: &FindingRow, _| row.kind.as_str().to_owned()),
                Column::new("path")
                    .header("Path")
                    .format(|_, row: &FindingRow, _| literal(row.path.as_str())),
                Column::new("target")
                    .header("Target")
                    .format(|_, row: &FindingRow, _| {
                        row.target
                            .as_deref()
                            .map_or_else(String::new, |target| literal(&json!(target).to_string()))
                    }),
                Column::new("message")
                    .header("Message")
                    .format(|_, row: &FindingRow, _| literal(&row.message)),
            ];
            table(TableConfig::new().columns(columns)).render(&page.rows, ctx)?
        }
        ValidateReport::Summary { by_kind, .. } if by_kind.is_empty() => {
            "No findings matched.\n".to_owned()
        }
        ValidateReport::Summary { by_kind, .. } => {
            let columns = vec![
                Column::new("kind")
                    .header("Kind")
                    .format(|_, row: &KindTally, _| row.kind.as_str().to_owned()),
                Column::new("severity")
                    .header("Severity")
                    .format(|_, row: &KindTally, _| row.severity.as_str().to_owned()),
                Column::new("count").header("Findings"),
            ];
            table(TableConfig::new().columns(columns)).render(by_kind, ctx)?
        }
        _ => String::new(),
    };
    text.push_str(&closing(answer));
    Ok(text)
}

/// What follows the findings of either human view.
fn closing(answer: &Answer) -> String {
    let mut text = verdict(answer.report.has_errors()).to_owned();
    text.push_str(&notes(answer));
    if let ValidateReport::Findings { page, .. } = &answer.report {
        text.push_str(&continuation(page.next.as_ref(), &page.moved));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::tests::{message, no_filters};
    use norn_wire::VaultName;
    use norn_wire::{FindingKind, FindingSelector, Predicate};

    fn validate() -> Validate {
        Validate {
            vault: VaultOption::default(),
            findings: Findings::default(),
            summary: false,
            filters: no_filters(),
            paging: Paging {
                limit: None,
                cursor: None,
            },
        }
    }

    #[test]
    fn validate_builds_one_typed_request_from_the_shared_grammar() {
        let name = VaultName::new("notes").unwrap();
        let asked = Validate {
            findings: Findings {
                kind: vec![
                    "link/broken".into(),
                    "link/missing-anchor".into(),
                    "link/missing-block".into(),
                ],
                field: vec!["owner".into(), "status".into()],
                target: vec!["[[gone#Part]]".into()],
                severity: Some("error".into()),
                rule: Some("tasks".into()),
            },
            filters: Filters {
                path: vec!["projects/**".into()],
                ..no_filters()
            },
            paging: Paging {
                limit: Some("5".into()),
                cursor: None,
            },
            ..validate()
        };
        assert_eq!(
            asked.query().unwrap()(VaultAddress::name(name.clone())),
            ValidateParams::new(VaultAddress::name(name.clone()))
                .with_predicates([Predicate::path("projects/**")])
                .with_kinds([
                    FindingKind::Broken.into(),
                    FindingSelector::MissingAnchor,
                    FindingKind::MissingBlock.into(),
                ])
                .with_fields(["owner", "status"])
                .with_targets(["[[gone#Part]]"])
                .with_severity(Severity::Error)
                .with_rule("tasks")
                .with_limit(5)
        );
        let summary = Validate {
            summary: true,
            ..validate()
        };
        assert_eq!(
            summary.query().unwrap()(VaultAddress::name(name.clone())),
            ValidateParams::new(VaultAddress::name(name)).summarized()
        );
    }

    #[test]
    fn malformed_selections_are_refused_before_dispatch() {
        for (bad, expected) in [
            (
                Validate {
                    findings: Findings {
                        kind: vec!["nope".into()],
                        ..Findings::default()
                    },
                    ..validate()
                },
                "Unknown finding kind \"nope\"",
            ),
            (
                Validate {
                    findings: Findings {
                        severity: Some("fatal".into()),
                        ..Findings::default()
                    },
                    ..validate()
                },
                "Unknown severity \"fatal\"",
            ),
            (
                Validate {
                    findings: Findings {
                        rule: Some(String::new()),
                        ..Findings::default()
                    },
                    ..validate()
                },
                "Name a schema rule",
            ),
            (
                Validate {
                    findings: Findings {
                        field: vec!["owner".into(), String::new()],
                        ..Findings::default()
                    },
                    ..validate()
                },
                "Name a frontmatter field after --field",
            ),
            (
                Validate {
                    findings: Findings {
                        target: vec![String::new()],
                        ..Findings::default()
                    },
                    ..validate()
                },
                "Name a link target after --target",
            ),
            (
                Validate {
                    summary: true,
                    paging: Paging {
                        limit: Some("2".into()),
                        cursor: None,
                    },
                    ..validate()
                },
                "Remove --limit and --cursor",
            ),
        ] {
            let Err(error) = bad.query() else {
                panic!("{expected} was accepted");
            };
            let text = message(error);
            assert!(text.contains(expected), "{text}");
        }
    }

    #[tokio::test]
    async fn field_equality_spellings_build_the_same_validate_request() {
        crate::grammar::tests::check_field_equality(
            &["validate"],
            |inputs: Validate, vault, predicate| {
                let query = inputs.query().unwrap();
                assert_eq!(
                    query(vault.clone()),
                    ValidateParams::new(vault).with_predicates([predicate])
                );
            },
        )
        .await;
    }

    use crate::reads::testing::{answer, piped};
    use serde_json::Value;

    fn findings(rows: Value, rule_sets: Value) -> Answer {
        answer(
            json!({"shape": "findings", "rule_sets": rule_sets, "has_errors": false,
            "page": {"rows": rows, "next": null, "moved": []}}),
        )
    }

    #[test]
    fn a_finding_is_a_record_of_every_part_it_holds() {
        let hash = format!("sha256:{}", "0".repeat(64));
        let broken = json!({"id": 1, "kind": "link/broken", "severity": "warning",
            "path": "projects/plan.md", "target": "missing-note",
            "span": {"line": 19, "column": 45, "byte_offset": 300},
            "head": {"candidates": [], "total": 0}, "hint": null,
            "message": "the link names no document", "generation": 1,
            "rule_set": null, "value": null});
        let wrong = json!({"id": 2, "kind": "field/wrong-target-type", "severity": "error",
            "path": "tasks/a.md", "target": "project", "span": null,
            "head": {"candidates": [{"path": "notes/b.md", "suffix": "b"}], "total": 1},
            "hint": {"hint": "resolves", "target": "b"},
            "message": "the note has another type", "generation": 1, "rule_set": 7,
            "value": {"text": "meeting", "byte_length": 7, "hash": hash},
            "target_type": {"link": "b", "allowed": {"types": ["project", "area"], "total": 3}}});
        let sets = json!([{"id": 7, "rules": ["open-tasks", "tasks"]}]);
        assert_eq!(
            piped(human, &findings(json!([broken, wrong]), sets)),
            "severity  ⚠ warning\n\
             kind      link/broken\n\
             path      projects/plan.md\n\
             target    \"missing-note\"\n\
             span      19:45\n\
             message   the link names no document\n\n\
             severity    ✘ error\n\
             kind        field/wrong-target-type\n\
             path        tasks/a.md\n\
             target      \"project\"\n\
             message     the note has another type\n\
             hint        find --resolves 'b'\n\
             value       \"meeting\"\n\
             candidates  notes/b.md (suffix b)\n\
             link        \"b\"\n\
             allowed     \"project\", \"area\" (2 of 3 shown)\n\
             rules       \"open-tasks\", \"tasks\"\n\n\
             2 records\n\
             Verdict: no matching errors.\n"
        );
    }

    /// A cut value is told apart from another with the same start by its hash.
    #[test]
    fn a_cut_value_states_its_size_and_its_hash() {
        let hash = format!("sha256:{}", "0".repeat(64));
        let row = json!({"id": 1, "kind": "field/too-long", "severity": "error",
            "path": "a.md", "target": "title", "span": null,
            "head": {"candidates": [], "total": 0}, "hint": null, "message": "too long",
            "generation": 1, "rule_set": null,
            "value": {"text": "x".repeat(256), "byte_length": 900, "hash": hash}});
        let text = piped(human, &findings(json!([row]), json!([])));
        assert!(
            text.contains(&format!("(256 of 900 bytes shown, {hash})")),
            "{text}"
        );
    }

    #[test]
    fn an_empty_page_of_findings_counts_no_record() {
        let none = findings(json!([]), json!([]));
        assert_eq!(
            piped(human, &none),
            "0 records\nVerdict: no matching errors.\n"
        );
        assert_eq!(
            piped(grid, &none),
            "No findings on this page.\nVerdict: no matching errors.\n"
        );
    }

    #[test]
    fn a_summary_is_a_severity_tally_then_the_kinds_of_each_severity() {
        let summary = |by_kind: Value, has_errors: bool| -> Answer {
            answer(json!({"shape": "summary", "by_kind": by_kind, "has_errors": has_errors}))
        };
        let mixed = json!([
            {"kind": "field/required-missing", "severity": "error", "count": 2},
            {"kind": "field/required-missing", "severity": "warning", "count": 1},
            {"kind": "field/wrong-target-type", "severity": "error", "count": 10},
        ]);
        assert_eq!(
            piped(human, &summary(mixed, true)),
            "\x20 ⚠   1 warning\n\
             \x20 ✘  12 errors\n\n\
             \x20 warnings by kind\n\
             \x20   field/required-missing  ··········  1\n\n\
             \x20 errors by kind\n\
             \x20   field/required-missing   ··········   2\n\
             \x20   field/wrong-target-type  ··········  10\n\
             Verdict: at least one matching error was found.\n"
        );
        assert_eq!(
            piped(human, &summary(json!([]), false)),
            "\x20 ✔  0 findings\nVerdict: no matching errors.\n"
        );
    }
}
