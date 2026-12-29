//! What every read command shares after its grammar: one selection, one
//! verified connection, one typed request, and the human notes an answer
//! carries beside its rows.
//!
//! A read selected by `--vault NAME` sends exactly one request on a Ready
//! host. One selected by working directory resolves it first on the same
//! connection. A read answers one page: continuing is the caller's next
//! invocation with `--cursor`, never a drain here.

use loomcli_core::{Context, Error, ValueResult, escape_control_characters};
use norn_console::{literal, literal_text};
use norn_wire::{
    AnswerAdvisory, CandidateHead, ComparedBy, Cursor, ErrorDetail, FieldValue, GroupEntry, Hint,
    Moved, RUNG_DEPTH, ResolutionTarget, RungSkipReason, Span, TransitionDirection, Unsatisfied,
    VaultAddress, VaultAnswer, Verb,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::Globals;
use super::dispatch::{Client, Effect, shell_word};
use super::select::{Selection, VaultOption};

pub(crate) const FILTER_HELP: &str = "Repeat any filter to require every one. --eq \
    FIELD:VALUE matches literal text. --where KEY=VALUE also reads a bracketed list as \
    any listed value (double-quote items to keep spaces or commas, or the whole value \
    to match literal brackets). For a full-text term starting with a hyphen, \
    keep the double quotes in the query, as in --matches='\"-draft\"'.";

pub(crate) const SELECT_HELP: &str = "Select a registered vault with --vault NAME, or \
    run inside one; -C DIR resolves DIR instead. The host starts if none answers, \
    unless --config or --port names its endpoint. See norn --help for global options.";

/// Select the vault, connect, send `verb` with the params `query` builds for
/// it, write the answer as `show` wraps it, and record the exit: 0, or 3 with
/// unsatisfied parts. `query` has already checked every input, so a bad
/// request never connects.
pub(crate) async fn answer<I, P, T, O>(
    client: &Client,
    ctx: &Context<I, ValueResult<O>>,
    vault: &VaultOption,
    verb: Verb,
    query: impl FnOnce(VaultAddress) -> P,
    show: impl FnOnce(VaultAnswer<T>) -> O,
) -> Result<(), Error>
where
    P: Serialize,
    T: DeserializeOwned,
    O: Serialize + Send + Sync + 'static,
{
    judged(client, ctx, vault, verb, query, |_| 0, show).await
}

/// [`answer`], with `judge` deciding a complete answer's exit from its
/// report: a validate's 4 where errors stand. An unsatisfied part takes
/// precedence with 3 whatever `judge` says, and the report is written
/// either way.
pub(crate) async fn judged<I, P, T, O>(
    client: &Client,
    ctx: &Context<I, ValueResult<O>>,
    vault: &VaultOption,
    verb: Verb,
    query: impl FnOnce(VaultAddress) -> P,
    judge: impl FnOnce(&T) -> u8,
    show: impl FnOnce(VaultAnswer<T>) -> O,
) -> Result<(), Error>
where
    P: Serialize,
    T: DeserializeOwned,
    O: Serialize + Send + Sync + 'static,
{
    let globals = ctx.globals::<Globals>()?;
    let selection = Selection::of(ctx, vault, &globals)?;
    let mut link = client.connect(ctx, &globals).await?;
    let address = selection.resolve(&mut link).await?.into_address();
    let answer: VaultAnswer<T> = link
        .call_with_next_step(
            verb,
            &query(address.clone()),
            Some(&address),
            Effect::of(verb),
            |error| match error.detail() {
                ErrorDetail::AmbiguousTarget { head, .. } => Some(target_hint(head)),
                _ => None,
            },
        )
        .await?;
    let code = if answer.is_complete() {
        judge(&answer.report)
    } else {
        3
    };
    ctx.out.results(show(answer)).await?;
    client.finish(ctx, code).await
}

pub(crate) fn target_hint(head: &CandidateHead) -> String {
    let paths = head
        .candidates()
        .iter()
        .map(|candidate| json!(candidate.path).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if head.is_truncated() {
        format!(
            "Use a full path such as {paths}. Run find --resolves with the target to list all matches."
        )
    } else {
        format!("Use one of these paths: {paths}.")
    }
}

/// An answer with the labels its human view heads columns with, taken from
/// the request. It serializes as the answer alone, so the machine views
/// write exactly the host's report.
#[derive(Serialize)]
#[serde(transparent, bound(serialize = "T: Serialize"))]
pub(crate) struct Shown<T> {
    #[serde(skip)]
    pub(crate) labels: Vec<String>,
    pub(crate) answer: VaultAnswer<T>,
}

/// The unsatisfied parts and advisories of an answer, one labeled line each.
pub(crate) fn notes<T>(answer: &VaultAnswer<T>) -> String {
    let mut text = String::new();
    for part in &answer.unsatisfied {
        let reason = match part {
            Unsatisfied::UnknownProjectionKey {
                key, did_you_mean, ..
            }
            | Unsatisfied::UnknownSortKey {
                key, did_you_mean, ..
            }
            | Unsatisfied::UnknownGroupKey {
                key, did_you_mean, ..
            }
            | Unsatisfied::UnknownPredicateKey {
                key, did_you_mean, ..
            } => {
                let hint = if did_you_mean.is_empty() {
                    "Check its spelling.".to_owned()
                } else {
                    let names = did_you_mean
                        .iter()
                        .map(|name| json!(name).to_string())
                        .collect::<Vec<_>>()
                        .join(" or ");
                    format!("Did you mean {names}?")
                };
                format!("Unknown field {}. {hint}", json!(key))
            }
            Unsatisfied::BareDirectory { path, .. } => format!(
                "{} is a directory. Append /** to match documents inside it.",
                json!(path)
            ),
            Unsatisfied::MalformedGlob { glob, problem, .. } => format!(
                "Invalid path pattern {} ({problem}). Check the glob after --path.",
                json!(glob)
            ),
            Unsatisfied::ImpossiblePath { path, .. } => format!(
                "{} cannot name a document. Use a path relative to the vault.",
                json!(path)
            ),
            Unsatisfied::MalformedQuery { query, problem, .. } => format!(
                "Invalid full-text query {} ({problem}). Enclose literal phrases in double quotes.",
                json!(query)
            ),
            Unsatisfied::QueryNamesNoWord { query, .. } => format!(
                "The query {} contains no searchable word. Include a word or number.",
                json!(query)
            ),
            Unsatisfied::MissingSection {
                section, target, ..
            } => format!(
                "No heading matches {}{}. Use get with --collection headings to list headings.",
                json!(section),
                asked_as(target.as_ref())
            ),
            Unsatisfied::AmbiguousSection {
                section,
                total,
                target,
                ..
            } => format!(
                "{total} headings match {}{}. note#Heading reads the first. To name a later \
                one, use its slug from --collection headings --format json.",
                json!(section),
                asked_as(target.as_ref())
            ),
            Unsatisfied::MissingBlock { id, target, .. } => format!(
                "No block matches {}{}. Use get with --collection blocks to list block IDs.",
                json!(id),
                asked_as(target.as_ref())
            ),
            Unsatisfied::MissingTarget { target, .. } => format!(
                "No document matches {}. Check the name or use a full vault path.",
                json!(target)
            ),
            Unsatisfied::AmbiguousTarget { target, .. } => format!(
                "{} names more than one document. Use one of the paths its result lists.",
                json!(target)
            ),
            Unsatisfied::ResolvesNotApplicable { target, .. } => format!(
                "Only find resolves targets. Use find --resolves with {}.",
                json!(target)
            ),
            Unsatisfied::LinksToAmbiguous {
                target, candidates, ..
            } => format!(
                "The link target {} names {} documents. {}",
                json!(target),
                candidates.total(),
                target_hint(candidates)
            ),
            Unsatisfied::LinksToUnknown { target, .. } => format!(
                "No document matches {}. Check the name or use a full vault path with --links-to.",
                json!(target)
            ),
            _ => "The host could not honor part of the request. Use --format json for details."
                .to_owned(),
        };
        text.push_str(&format!("Unsatisfied: {}\n", literal(&reason)));
    }
    for advisory in &answer.advisories {
        text.push_str(&format!("Warning: {}\n", literal(&advisory_text(advisory))));
    }
    text
}

/// Which of several targets a missing part was asked for by, where the request
/// named several.
fn asked_as(target: Option<&ResolutionTarget>) -> String {
    target.map_or_else(String::new, |target| {
        format!(" for the target {}", json!(target))
    })
}

fn advisory_text(advisory: &AnswerAdvisory) -> String {
    match advisory {
        AnswerAdvisory::MixedOffset {
            key, compared_by, ..
        } => {
            let action = match compared_by {
                ComparedBy::Sort => "Sorting",
                ComparedBy::Group => "Grouping",
                ComparedBy::Predicate => "Filtering",
                _ => return json!(advisory).to_string(),
            };
            format!(
                "{action} by {} compared dates with and without offsets and treated missing \
                 offsets as UTC. Specify offsets consistently to avoid that assumption.",
                json!(key)
            )
        }
        AnswerAdvisory::RungSkipped {
            rung,
            reason: RungSkipReason::Unavailable { detail, .. },
            ..
        } => format!(
            "Search skipped the {} rung because its engine was unavailable ({}). \
             Check the engine configuration and host log before searching again.",
            json!(rung),
            detail.trim_end_matches('.')
        ),
        AnswerAdvisory::RungDepthReached { rung, .. } => format!(
            "Search ranked only the first {RUNG_DEPTH} candidates from the {} rung. \
             Narrow the query to bring more relevant matches within that limit.",
            json!(rung)
        ),
        AnswerAdvisory::RungShortOfDepth {
            rung, delivered, ..
        } => format!(
            "The {} rung supplied only {delivered} of {RUNG_DEPTH} candidates because some \
             matches were absent from this vault snapshot. Retry the search.",
            json!(rung)
        ),
        AnswerAdvisory::VersionTransition {
            previous,
            current,
            direction,
            ..
        } => format!(
            "This vault was last opened by norn {}; norn {} is {}. The answer comes from an \
             attachment that has not yet stood ready under this build.",
            literal(previous),
            literal(current),
            direction_phrase(*direction)
        ),
        other => json!(other).to_string(),
    }
}

/// How a build relates to the one that last opened a vault, ending a
/// sentence about the newer build.
pub(crate) fn direction_phrase(direction: TransitionDirection) -> &'static str {
    match direction {
        TransitionDirection::Upgrade => "an upgrade of it",
        TransitionDirection::Downgrade => "a downgrade of it",
        TransitionDirection::SameVersion => "the same version",
        TransitionDirection::Unknown => "a build that cannot be ordered against it",
    }
}

/// A page's movement and continuation, labeled.
pub(crate) fn continuation(next: Option<&Cursor>, moved: &[Moved]) -> String {
    let mut text = String::new();
    if !moved.is_empty() {
        let what = moved
            .iter()
            .map(|movement| json!(movement).as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
            .join(", ");
        text.push_str(&format!(
            "Warning: The source changed between pages ({}).\n",
            literal(&what)
        ));
    }
    if let Some(cursor) = next {
        let word = json!(cursor);
        text.push_str(&format!(
            "More rows. Continue with --cursor {}\n",
            literal(&shell_word(word.as_str().unwrap_or_default()))
        ));
    }
    text
}

/// A field value as data: a quoted string, `null`, a list or map of values,
/// or `(absent)` for a field the document does not carry.
pub(crate) fn field_text(value: &FieldValue) -> String {
    literal(&field_data(value))
}

fn field_data(value: &FieldValue) -> String {
    match value {
        FieldValue::Scalar { raw, .. } => json!(raw).to_string(),
        FieldValue::Sequence { items, .. } => format!(
            "[{}]",
            items.iter().map(field_data).collect::<Vec<_>>().join(", ")
        ),
        FieldValue::Map { entries, .. } => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, value)| format!("{}: {}", json!(key), field_data(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        FieldValue::Null {} => "null".to_owned(),
        FieldValue::Absent {} => "(absent)".to_owned(),
        _ => "(unreadable)".to_owned(),
    }
}

/// A record's label for a key that a vault or a caller wrote. Loom escapes a
/// label's markup itself, so this quotes its control characters alone.
pub(crate) fn label_text(key: &str) -> String {
    escape_control_characters(key)
}

/// The items of a bounded head, joined by `separator`: `(none)` where there
/// are none, and `(2 of 5 shown)` last where the head was cut.
pub(crate) fn listed(items: Vec<String>, total: u64, separator: &str) -> String {
    let shown = items.len() as u64;
    if total == 0 {
        return "(none)".to_owned();
    }
    let mut text = items.join(separator);
    if shown < total {
        if shown > 0 {
            text.push(if separator == "\n" { '\n' } else { ' ' });
        }
        text.push_str(&format!("({shown} of {total} shown)"));
    }
    text
}

/// The documents a target could name, one a line, each with the shortest
/// suffix that names it alone.
pub(crate) fn candidates_text(head: &CandidateHead) -> String {
    let candidates = head.candidates().iter().map(|candidate| {
        format!(
            "{} (suffix {})",
            literal(candidate.path.as_str()),
            literal(&candidate.suffix)
        )
    });
    listed(candidates.collect(), head.total(), "\n")
}

/// What to ask to see the whole of a cut answer, as the command that asks it.
pub(crate) fn hint_text(hint: &Hint) -> String {
    literal(&match hint {
        Hint::Resolves { target, .. } => {
            format!("find --resolves {}", shell_word(&target.to_string()))
        }
        other => json!(other).to_string(),
    })
}

pub(crate) fn span_text(span: &Span) -> String {
    format!("{}:{}", span.line, span.column)
}

/// A text of several lines as a record's value. The line breaks that end it
/// would leave blank lines inside the record, so they are left out.
pub(crate) fn lines_text(text: &str) -> String {
    literal_text(text.trim_end_matches(['\n', '\r']))
}

/// A group's member: the quoted value, or an unquoted name for a group of
/// documents with no value to group by, which no quoted text can spell.
pub(crate) fn group_text(entry: &GroupEntry) -> String {
    match entry {
        GroupEntry::Value { value, .. } => literal(&json!(value).to_string()),
        GroupEntry::Missing {} => "(missing)".to_owned(),
        GroupEntry::NoUsableValue {} => "(no usable value)".to_owned(),
        _ => "(unknown)".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_wire::{AnswerReading, Rung, TrustState};

    #[test]
    fn answer_advisories_explain_the_assumption_or_limit_and_the_next_step() {
        for (advisory, parts) in [
            (
                AnswerAdvisory::mixed_offset("due", ComparedBy::Sort),
                ["Sorting", "\"due\"", "UTC", "Specify"],
            ),
            (
                AnswerAdvisory::mixed_offset("due", ComparedBy::Group),
                ["Grouping", "\"due\"", "UTC", "Specify"],
            ),
            (
                AnswerAdvisory::mixed_offset("due", ComparedBy::Predicate),
                ["Filtering", "\"due\"", "UTC", "Specify"],
            ),
            (
                AnswerAdvisory::rung_skipped(
                    Rung::Vector,
                    RungSkipReason::unavailable("model missing"),
                ),
                ["skipped", "\"vector\" rung", "model missing", "Check"],
            ),
            (
                AnswerAdvisory::rung_depth_reached(Rung::Lexical),
                ["\"lexical\" rung", "1024", "candidates", "Narrow"],
            ),
            (
                AnswerAdvisory::rung_short_of_depth(Rung::Vector, 27),
                [
                    "\"vector\" rung",
                    "27 of 1024",
                    "absent from this vault snapshot",
                    "Retry the search.",
                ],
            ),
            (
                AnswerAdvisory::version_transition(
                    "0.1.0+abc",
                    "0.2.0+def",
                    TransitionDirection::Upgrade,
                ),
                [
                    "Warning: This vault",
                    "last opened by norn 0.1.0+abc",
                    "norn 0.2.0+def is an upgrade",
                    "stood ready",
                ],
            ),
            (
                AnswerAdvisory::version_transition(
                    "0.2.0+abc",
                    "0.1.0+def",
                    TransitionDirection::Downgrade,
                ),
                [
                    "Warning: This vault",
                    "last opened by norn 0.2.0+abc",
                    "norn 0.1.0+def is a downgrade",
                    "stood ready",
                ],
            ),
            (
                AnswerAdvisory::version_transition(
                    "0.1.0+abc",
                    "0.1.0+def",
                    TransitionDirection::SameVersion,
                ),
                [
                    "Warning: This vault",
                    "last opened by norn 0.1.0+abc",
                    "is the same version",
                    "stood ready",
                ],
            ),
            (
                AnswerAdvisory::version_transition(
                    "unknown",
                    "0.1.0+def",
                    TransitionDirection::Unknown,
                ),
                [
                    "Warning: This vault",
                    "last opened by norn unknown",
                    "cannot be ordered",
                    "stood ready",
                ],
            ),
        ] {
            let answer = VaultAnswer::new(
                AnswerReading::new(TrustState::Ready, "epoch", 1),
                vec![],
                (),
            )
            .with_advisories(vec![advisory]);
            let text = notes(&answer);
            assert!(
                text.starts_with("Warning: ") && !text.contains('{'),
                "{text}"
            );
            for part in parts {
                assert!(text.contains(part), "{part}: {text}");
            }
        }
    }
}

/// Answers and contexts for the read views' unit tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use loomcli_core::ViewContext;
    use loomcli_testing::{ViewValues, view_context};
    use serde_json::Value;

    /// The complete answer the host would send with `report`.
    pub(crate) fn answer<T: DeserializeOwned>(report: Value) -> VaultAnswer<T> {
        partial(report, json!([]))
    }

    /// [`answer`], with `unsatisfied` parts.
    pub(crate) fn partial<T: DeserializeOwned>(
        report: Value,
        unsatisfied: Value,
    ) -> VaultAnswer<T> {
        serde_json::from_value(json!({
            "reading": {"trust": {"state": "ready"}, "epoch": "e", "generation": 1},
            "unsatisfied": unsatisfied, "advisories": [], "report": report,
        }))
        .expect("a wire answer")
    }

    /// What `view` prints of `value` in a pipe.
    pub(crate) fn piped<T>(
        view: impl Fn(&T, &ViewContext) -> Result<String, Error>,
        value: &T,
    ) -> String {
        let context = view_context(ViewValues::new());
        context.plain(&view(value, &context).expect("the view renders"))
    }
}
