//! Report one page of findings or a summary by kind and severity.
//!
//! The host checks the complete selection for errors on the same snapshot.
//! Exit 4 reports a matching error. An unsatisfied part takes precedence with
//! exit 3. Both outcomes preserve the report.
use super::dispatch::Client;
use super::grammar::{FIELD_FLAG_HELP, Filters, Findings, PageRequest, Paging};
use super::reads::{self, FILTER_HELP, SELECT_HELP, continuation, notes};
use super::select::VaultOption;
use super::usage;
use loomcli_core::{Command, Context, Error, Inputs, ValueResult, ViewContext};
use norn_console::{
    Column, CommandExample, HELP_COMMAND, HelpCommandFacts, TableConfig, literal, table,
};
use norn_wire::{
    FindingRow, KindTally, ValidateParams, ValidateReport, VaultAddress, VaultAnswer, Verb,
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
            .view(norn_console::TABLE, loomcli_core::View::new(human)),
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
    text.push_str(verdict(answer.report.has_errors()));
    text.push_str(&notes(answer));
    if let ValidateReport::Findings { page, .. } = &answer.report {
        text.push_str(&continuation(page.next.as_ref(), &page.moved));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grammar::tests::{message, no_filters};
    use norn_wire::VaultName;
    use norn_wire::{FindingKind, FindingSelector, Predicate, Severity};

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
}
