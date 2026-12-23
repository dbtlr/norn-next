//! What a read verb answers with.
//!
//! **A read has three exits, and they are three shapes.** A [`VaultAnswer`]
//! with no unsatisfied parts is the whole answer the request asked for. A
//! `VaultAnswer` carrying unsatisfied parts is an answer to the part of the
//! request that could be honoured, saying plainly which parts were not. An
//! [`ErrorEnvelope`](crate::ErrorEnvelope) is no answer at all. A read verb's
//! result type is therefore `Result<VaultAnswer<R>, ErrorEnvelope>`, and the
//! middle exit lives inside the success rather than beside it.
//!
//! **An unsatisfied part is not a refusal.** A sort key the vault has never
//! held, a glob nothing can match, a section no document carries — each of
//! them makes one part of the request unanswerable while the rest stays
//! answerable, and a request that named one gets the rows it earned plus the
//! reason the rest were not applied. Refusing the whole request would make a
//! typo in one flag indistinguishable from a vault that cannot be read.
//!
//! **An advisory is not an unsatisfied part.** An [`AnswerAdvisory`] says what
//! a part that *was* applied had to assume, or where it stopped, to answer:
//! the part decided the answer, and the answer is complete, but something it
//! decided with is worth a consumer's knowing — a comparison that read what
//! the vault's text leaves open, a rung the enabled set holds that no engine
//! stood for, a rung whose candidates reached its depth. It sits beside the
//! unsatisfied parts rather than among them, so an answer carrying one is
//! still [`VaultAnswer::is_complete`], and on the answer rather than inside a
//! verb's report, so every verb says one kind of advisory one way.
//!
//! **A rung that stopped at its depth is advised, not unsatisfied.** The
//! request asked for no depth: the depth is the rung's own, the rung ran, and
//! the ladder ranked every candidate the rung handed it. Nothing the request
//! named went unapplied, so there is no part to report; what the consumer
//! learns is that the rung had more to hand than its depth let it.
//!
//! **A suggestion is advice, never a decision.** `did_you_mean` is drawn from
//! the vault's field universe by the handler that met the unknown key. How
//! near a candidate has to be, and how many are offered, are that handler's,
//! so a client renders the list and never re-derives it.

use std::fmt;

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::ReasonCode;
use crate::finding_row::CandidateHead;
use crate::predicate::quoted_list;
use crate::reading::{AnswerReading, Rung};
use crate::target::ResolutionTarget;
use crate::transition::TransitionDirection;

/// One part of a request that could not be applied to the answer.
///
/// On the wire a part is an object tagged `part`:
/// `{"part":"unknown_sort_key","key":"due","did_you_mean":["date"]}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "part", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Unsatisfied {
    /// The order named a key the vault's field universe does not hold, so the
    /// rows are in the verb's default order.
    #[non_exhaustive]
    UnknownSortKey {
        /// The key the request named.
        key: String,
        /// Keys from the vault's field universe that are near it.
        did_you_mean: Vec<String>,
    },
    /// The projection named a key the vault's field universe does not hold, so
    /// the rows carry nothing under it.
    #[non_exhaustive]
    UnknownProjectionKey {
        /// The key the request named.
        key: String,
        /// Keys from the vault's field universe that are near it.
        did_you_mean: Vec<String>,
    },
    /// A predicate named a key the vault's field universe does not hold, so
    /// no document satisfies that part and the answer matches no document:
    /// a find or validate page holds no row, and an ungrouped count tallies
    /// zero.
    #[non_exhaustive]
    UnknownPredicateKey {
        /// The key the request named.
        key: String,
        /// Keys from the vault's field universe that are near it.
        did_you_mean: Vec<String>,
    },
    /// A count grouped by a field key the vault's field universe does not
    /// hold, so every document's member for that key is `missing`.
    #[non_exhaustive]
    UnknownGroupKey {
        /// The key the request named.
        key: String,
        /// Keys from the vault's field universe that are near it.
        did_you_mean: Vec<String>,
    },
    /// A path part named a directory rather than a pattern. The grammar
    /// matches globs, so a bare directory matches the directory alone.
    #[non_exhaustive]
    BareDirectory {
        /// The path the request named.
        path: String,
    },
    /// A path part named a glob that does not parse.
    #[non_exhaustive]
    MalformedGlob {
        /// The glob the request named.
        glob: String,
        /// What about it does not parse, in words.
        problem: String,
    },
    /// A match part named a full-text query the engine cannot parse, so no
    /// document satisfies that part.
    #[non_exhaustive]
    MalformedQuery {
        /// The query the request named.
        query: String,
        /// What about it does not parse, in the engine's words.
        problem: String,
    },
    /// A path part named a path no document in this vault can have.
    #[non_exhaustive]
    ImpossiblePath {
        /// The path the request named.
        path: String,
    },
    /// The request asked for a section the document does not carry.
    #[non_exhaustive]
    MissingSection {
        /// The section the request named.
        section: String,
        /// The target that named it, where the request listed `targets`.
        /// Absent where the request names one document.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ResolutionTarget>,
    },
    /// The request asked for a section by name, and several headings of the
    /// document match it.
    #[non_exhaustive]
    AmbiguousSection {
        /// The section the request named.
        section: String,
        /// How many headings match it.
        total: u64,
        /// The target that named the document, where the request listed
        /// `targets`. Absent where the request names one document.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ResolutionTarget>,
    },
    /// The request asked for a block the document does not define.
    #[non_exhaustive]
    MissingBlock {
        /// The block identifier the request named, without its `^`.
        id: String,
        /// The target that named it, where the request listed `targets`.
        /// Absent where the request names one document.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<ResolutionTarget>,
    },
    /// One of the request's `targets` resolves to no document. Its place in
    /// the report says so too.
    #[non_exhaustive]
    MissingTarget {
        /// The target the request named.
        target: ResolutionTarget,
    },
    /// One of the request's `targets` resolves to more than one document. Its
    /// place in the report carries the candidates.
    #[non_exhaustive]
    AmbiguousTarget {
        /// The target the request named.
        target: ResolutionTarget,
    },
    /// The request carried a resolution part on a verb that answers no
    /// resolution. It is meaningful on `find` alone; `count`, `validate` and
    /// `search` report it here.
    #[non_exhaustive]
    ResolvesNotApplicable {
        /// The target the request asked to resolve.
        target: ResolutionTarget,
    },
    /// A query held no word, as the full-text index's tokenizer reads words,
    /// so no document is a hit: a search's own query, or a `matches` part's
    /// query on a find, a count or a validate.
    #[non_exhaustive]
    QueryNamesNoWord {
        /// The query the request named.
        query: String,
    },
    /// A links-to part named a target that resolves to more than one
    /// document, so it names no one document a link could reach and no
    /// document satisfies that part.
    #[non_exhaustive]
    LinksToAmbiguous {
        /// The target the request named.
        target: ResolutionTarget,
        /// The first of the documents it resolves to, in the resolution
        /// ladder's order, with how many there were.
        candidates: CandidateHead,
    },
    /// A links-to part named a target that resolves to no document, so no
    /// document satisfies that part.
    #[non_exhaustive]
    LinksToUnknown {
        /// The target the request named.
        target: ResolutionTarget,
    },
}

impl Unsatisfied {
    /// The order named `key`, which the field universe does not hold.
    pub fn unknown_sort_key(key: impl Into<String>, did_you_mean: Vec<String>) -> Self {
        Unsatisfied::UnknownSortKey {
            key: key.into(),
            did_you_mean,
        }
    }

    /// The projection named `key`, which the field universe does not hold.
    pub fn unknown_projection_key(key: impl Into<String>, did_you_mean: Vec<String>) -> Self {
        Unsatisfied::UnknownProjectionKey {
            key: key.into(),
            did_you_mean,
        }
    }

    /// A predicate named `key`, which the field universe does not hold.
    pub fn unknown_predicate_key(key: impl Into<String>, did_you_mean: Vec<String>) -> Self {
        Unsatisfied::UnknownPredicateKey {
            key: key.into(),
            did_you_mean,
        }
    }

    /// A count grouped by `key`, which the field universe does not hold.
    pub fn unknown_group_key(key: impl Into<String>, did_you_mean: Vec<String>) -> Self {
        Unsatisfied::UnknownGroupKey {
            key: key.into(),
            did_you_mean,
        }
    }

    /// A path part named the directory `path` rather than a pattern.
    pub fn bare_directory(path: impl Into<String>) -> Self {
        Unsatisfied::BareDirectory { path: path.into() }
    }

    /// A path part named `glob`, which does not parse, for `problem`.
    pub fn malformed_glob(glob: impl Into<String>, problem: impl Into<String>) -> Self {
        Unsatisfied::MalformedGlob {
            glob: glob.into(),
            problem: problem.into(),
        }
    }

    /// A match part named `query`, which the full-text engine cannot parse,
    /// for `problem`.
    pub fn malformed_query(query: impl Into<String>, problem: impl Into<String>) -> Self {
        Unsatisfied::MalformedQuery {
            query: query.into(),
            problem: problem.into(),
        }
    }

    /// A path part named `path`, which no document here can have.
    pub fn impossible_path(path: impl Into<String>) -> Self {
        Unsatisfied::ImpossiblePath { path: path.into() }
    }

    /// The document carries no `section`.
    pub fn missing_section(section: impl Into<String>) -> Self {
        Unsatisfied::MissingSection {
            section: section.into(),
            target: None,
        }
    }

    /// `total` headings of the document match `section`.
    pub fn ambiguous_section(section: impl Into<String>, total: u64) -> Self {
        Unsatisfied::AmbiguousSection {
            section: section.into(),
            total,
            target: None,
        }
    }

    /// The document defines no block `id`.
    pub fn missing_block(id: impl Into<String>) -> Self {
        Unsatisfied::MissingBlock {
            id: id.into(),
            target: None,
        }
    }

    /// `target`, one of the request's `targets`, resolves to no document.
    pub const fn missing_target(target: ResolutionTarget) -> Self {
        Unsatisfied::MissingTarget { target }
    }

    /// `target`, one of the request's `targets`, resolves to several
    /// documents.
    pub const fn ambiguous_target(target: ResolutionTarget) -> Self {
        Unsatisfied::AmbiguousTarget { target }
    }

    /// The same missing section or block, said of `of`, one of the request's
    /// `targets`. Any other part names what it is about already and is left
    /// as it is.
    #[must_use]
    pub fn of_target(mut self, of: ResolutionTarget) -> Self {
        if let Unsatisfied::MissingSection { target, .. }
        | Unsatisfied::AmbiguousSection { target, .. }
        | Unsatisfied::MissingBlock { target, .. } = &mut self
        {
            *target = Some(of);
        }
        self
    }

    /// This verb answers no resolution of `target`.
    pub const fn resolves_not_applicable(target: ResolutionTarget) -> Self {
        Unsatisfied::ResolvesNotApplicable { target }
    }

    /// A search, or a `matches` part, named `query`, which holds no word.
    pub fn query_names_no_word(query: impl Into<String>) -> Self {
        Unsatisfied::QueryNamesNoWord {
            query: query.into(),
        }
    }

    /// A links-to part named `target`, which resolves to the documents
    /// `candidates` heads.
    pub const fn links_to_ambiguous(target: ResolutionTarget, candidates: CandidateHead) -> Self {
        Unsatisfied::LinksToAmbiguous { target, candidates }
    }

    /// A links-to part named `target`, which resolves to no document.
    pub const fn links_to_unknown(target: ResolutionTarget) -> Self {
        Unsatisfied::LinksToUnknown { target }
    }
}

/// Something a part of the request that was applied had to assume, or where
/// it stopped, to answer.
///
/// On the wire an advisory is an object tagged `advisory`:
/// `{"advisory":"mixed_offset","key":"due","compared_by":"sort"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "advisory", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AnswerAdvisory {
    /// A comparison that decided the answer compared a date stating an offset
    /// from UTC against one stating none, and read the one stating none at
    /// offset zero. It speaks for every value the key holds in the vault the
    /// answer was read from, not only for the rows the answer carries: an
    /// order places each row among those values, a grouping decides which of
    /// them are one group, and a predicate compares its own value against
    /// each of them to decide which documents it keeps. So it can stand
    /// beside rows that all write one spelling. `find`, `count`, `validate`
    /// and `search` each raise it where their order, grouping or conjunction
    /// made such a comparison.
    #[non_exhaustive]
    MixedOffset {
        /// The date key whose values were compared.
        key: String,
        /// Where the request compared them.
        compared_by: ComparedBy,
    },
    /// A search selected the vault's enabled set, a rung that set holds had
    /// no engine standing for it, and the answer ran the rest of the set
    /// without it. A rung is left out and advised only while a retrieval rung
    /// remains to answer from: where leaving it out would leave none, the
    /// search is refused with the reason's code naming that rung, never
    /// answered empty. A search naming that rung exactly is refused for the
    /// same reason.
    #[non_exhaustive]
    RungSkipped {
        /// The rung left out.
        rung: Rung,
        /// Why it was left out.
        reason: RungSkipReason,
    },
    /// A rung handed the ranking `RUNG_DEPTH` candidates and found more
    /// beyond them — or, on the vector rung, scored rows past those it held,
    /// whose documents were never checked against the snapshot — so the
    /// ladder ranked the candidates within that depth and none beyond it. It
    /// is raised only then: a rung that delivered its depth with nothing
    /// scored beyond it is not advised. The depth is one number for every
    /// rung, `RUNG_DEPTH` in the vocabulary, so the advisory names the rung
    /// alone.
    #[non_exhaustive]
    RungDepthReached {
        /// The rung whose candidates reached its depth.
        rung: Rung,
    },
    /// A rung handed the ranking `delivered` candidates, fewer than
    /// `RUNG_DEPTH`, though it scored rows beyond those it held: it held as
    /// many rows as its bound allows, some of them named documents the
    /// answer's snapshot does not hold and were dropped, and the rows it
    /// scored past its bound were not held, so whether their documents stand
    /// was never checked. So the ladder ranked the `delivered` candidates and
    /// none beyond them. The vector rung raises it where its derived state
    /// trails the snapshot by more rows than its bound absorbs; a later
    /// answer, once the engine has drained, delivers the depth again.
    ///
    /// A client tells a rung's three outcomes apart by these two advisories:
    /// `rung_depth_reached` — the rung delivered `RUNG_DEPTH` candidates and
    /// more stood beyond them; `rung_short_of_depth` — it delivered fewer,
    /// because its margin could not cover the rows its derived state holds
    /// that the snapshot lacks; neither — it delivered every candidate it
    /// found.
    #[non_exhaustive]
    RungShortOfDepth {
        /// The rung whose candidates fell short of its depth.
        rung: Rung,
        /// How many candidates it delivered: fewer than `RUNG_DEPTH`.
        delivered: u32,
    },
    /// The attachment this answer was read from was activated by another
    /// build. Each answer read from it carries this until the attachment
    /// first stands Ready, so a reader sees that the version changed under the
    /// vault while it was still being brought up.
    #[non_exhaustive]
    VersionTransition {
        /// The build identity that last activated the attachment.
        previous: String,
        /// The build identity serving the answer.
        current: String,
        /// The direction from `previous` to `current`.
        direction: TransitionDirection,
    },
}

impl AnswerAdvisory {
    /// A comparison of `key`'s dates, made by `compared_by`, read an unstated
    /// offset as zero against a stated one.
    pub fn mixed_offset(key: impl Into<String>, compared_by: ComparedBy) -> Self {
        AnswerAdvisory::MixedOffset {
            key: key.into(),
            compared_by,
        }
    }

    /// The enabled set's `rung` was left out, for `reason`.
    pub const fn rung_skipped(rung: Rung, reason: RungSkipReason) -> Self {
        AnswerAdvisory::RungSkipped { rung, reason }
    }

    /// `rung` delivered its depth, with more beyond it.
    pub const fn rung_depth_reached(rung: Rung) -> Self {
        AnswerAdvisory::RungDepthReached { rung }
    }

    /// `rung` delivered `delivered` candidates, short of its depth, having
    /// scored rows past those it held.
    pub const fn rung_short_of_depth(rung: Rung, delivered: u32) -> Self {
        AnswerAdvisory::RungShortOfDepth { rung, delivered }
    }

    /// The attachment was activated by `previous` and is served by `current`,
    /// a change in `direction`.
    pub fn version_transition(
        previous: impl Into<String>,
        current: impl Into<String>,
        direction: TransitionDirection,
    ) -> Self {
        AnswerAdvisory::VersionTransition {
            previous: previous.into(),
            current: current.into(),
            direction,
        }
    }
}

/// Why a rung the enabled set holds was left out of an answer: the refusal a
/// search naming that rung exactly meets instead.
///
/// On the wire an object tagged `code` with that refusal's code, as an error
/// detail is: `{"code":"engine/unavailable","detail":"the engine slot is empty"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "code")]
#[non_exhaustive]
pub enum RungSkipReason {
    /// The rung is enabled and no engine stands for it here and now.
    #[serde(rename = "engine/unavailable")]
    #[non_exhaustive]
    Unavailable {
        /// Why no engine stands for it, in words, for a person reading a
        /// message or a log. Clients never match on it.
        detail: String,
    },
}

impl RungSkipReason {
    /// No engine stands for the rung, described by `detail`.
    pub fn unavailable(detail: impl Into<String>) -> Self {
        RungSkipReason::Unavailable {
            detail: detail.into(),
        }
    }

    /// The code a search naming the rung exactly is refused with, which is
    /// the code this reason is spelled as.
    pub const fn code(&self) -> ReasonCode {
        match self {
            RungSkipReason::Unavailable { .. } => ReasonCode::EngineUnavailable,
        }
    }
}

/// Where a request compared a key's values.
///
/// On the wire the flat string itself: `"sort"`, `"group"`, `"predicate"`.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ComparedBy {
    /// The order the rows are sorted in.
    Sort,
    /// A count's grouping, which makes one group of the values that compare
    /// equal and orders the groups. It is its own place rather than a sort
    /// because it decides which values are one tally, not only their order.
    Group,
    /// A predicate comparing the key's values against a value the request
    /// names: an equality, an inequality, a membership, or a before or after
    /// bound.
    Predicate,
}

/// What a read verb answers with: the reading it was taken under, the parts of
/// the request that were not applied, what the parts that were applied are
/// advised of, and the verb's own report.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(bound(serialize = "R: Serialize", deserialize = "R: DeserializeOwned"))]
#[non_exhaustive]
pub struct VaultAnswer<R> {
    /// What the answer was answered under.
    pub reading: AnswerReading,
    /// The parts of the request that could not be applied. Empty when the
    /// whole request was.
    pub unsatisfied: Vec<Unsatisfied>,
    /// What the parts that were applied are advised of: what one had to
    /// assume, such as a comparison of dates across offset spellings, and
    /// where one stopped or what it left out, such as a rung skipped from the
    /// enabled set or a rung whose candidates reached its depth. Each was
    /// applied and the answer is complete. Empty when there is nothing to
    /// advise.
    pub advisories: Vec<AnswerAdvisory>,
    /// The verb's own report.
    pub report: R,
}

impl<R> VaultAnswer<R> {
    /// The answer `report`, taken under `reading`, with `unsatisfied` parts of
    /// the request not applied and no advisory.
    pub fn new(reading: AnswerReading, unsatisfied: Vec<Unsatisfied>, report: R) -> Self {
        VaultAnswer {
            reading,
            unsatisfied,
            advisories: Vec::new(),
            report,
        }
    }

    /// The same answer, carrying `advisories`.
    #[must_use]
    pub fn with_advisories(mut self, advisories: Vec<AnswerAdvisory>) -> Self {
        self.advisories = advisories;
        self
    }

    /// Whether every part of the request was applied. An advisory does not
    /// make an answer incomplete.
    pub fn is_complete(&self) -> bool {
        self.unsatisfied.is_empty()
    }
}

/// An unsatisfied part in the wire's own names, for a person reading why a
/// request matched nothing: its `part` and its fields, each value quoted,
/// `{part: unknown_predicate_key, key: "due", did_you_mean: ["date"]}`. The
/// wire carries it as JSON; this is the same part in words, never a Rust
/// type's. An ambiguous target names how many documents it could name.
impl fmt::Display for Unsatisfied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keyed = |f: &mut fmt::Formatter<'_>, part: &str, key: &str, near: &[String]| {
            write!(f, "{{part: {part}, key: {key:?}, did_you_mean: ")?;
            quoted_list(f, near)?;
            f.write_str("}")
        };
        let of_target = |f: &mut fmt::Formatter<'_>, target: Option<&ResolutionTarget>| {
            if let Some(target) = target {
                write!(f, ", target: {:?}", target.to_string())?;
            }
            f.write_str("}")
        };
        match self {
            Unsatisfied::UnknownSortKey { key, did_you_mean } => {
                keyed(f, "unknown_sort_key", key, did_you_mean)
            }
            Unsatisfied::UnknownProjectionKey { key, did_you_mean } => {
                keyed(f, "unknown_projection_key", key, did_you_mean)
            }
            Unsatisfied::UnknownPredicateKey { key, did_you_mean } => {
                keyed(f, "unknown_predicate_key", key, did_you_mean)
            }
            Unsatisfied::UnknownGroupKey { key, did_you_mean } => {
                keyed(f, "unknown_group_key", key, did_you_mean)
            }
            Unsatisfied::BareDirectory { path } => {
                write!(f, "{{part: bare_directory, path: {path:?}}}")
            }
            Unsatisfied::MalformedGlob { glob, problem } => {
                write!(
                    f,
                    "{{part: malformed_glob, glob: {glob:?}, problem: {problem:?}}}"
                )
            }
            Unsatisfied::MalformedQuery { query, problem } => write!(
                f,
                "{{part: malformed_query, query: {query:?}, problem: {problem:?}}}"
            ),
            Unsatisfied::ImpossiblePath { path } => {
                write!(f, "{{part: impossible_path, path: {path:?}}}")
            }
            Unsatisfied::MissingSection { section, target } => {
                write!(f, "{{part: missing_section, section: {section:?}")?;
                of_target(f, target.as_ref())
            }
            Unsatisfied::AmbiguousSection {
                section,
                total,
                target,
            } => {
                write!(
                    f,
                    "{{part: ambiguous_section, section: {section:?}, total: {total}"
                )?;
                of_target(f, target.as_ref())
            }
            Unsatisfied::MissingBlock { id, target } => {
                write!(f, "{{part: missing_block, id: {id:?}")?;
                of_target(f, target.as_ref())
            }
            Unsatisfied::MissingTarget { target } => write!(
                f,
                "{{part: missing_target, target: {:?}}}",
                target.to_string()
            ),
            Unsatisfied::AmbiguousTarget { target } => write!(
                f,
                "{{part: ambiguous_target, target: {:?}}}",
                target.to_string()
            ),
            Unsatisfied::ResolvesNotApplicable { target } => write!(
                f,
                "{{part: resolves_not_applicable, target: {:?}}}",
                target.to_string()
            ),
            Unsatisfied::QueryNamesNoWord { query } => {
                write!(f, "{{part: query_names_no_word, query: {query:?}}}")
            }
            Unsatisfied::LinksToAmbiguous { target, candidates } => write!(
                f,
                "{{part: links_to_ambiguous, target: {:?}, candidates: {}}}",
                target.to_string(),
                candidates.total()
            ),
            Unsatisfied::LinksToUnknown { target } => write!(
                f,
                "{{part: links_to_unknown, target: {:?}}}",
                target.to_string()
            ),
        }
    }
}

#[cfg(test)]
mod spelling_tests {
    use super::*;

    /// **An unsatisfied part reads in the wire's own names**: its `part` and
    /// its fields, each value quoted, and no Rust type name among them.
    #[test]
    fn an_unsatisfied_part_reads_in_the_wires_own_names() {
        let target = ResolutionTarget::new("Plan").expect("a legal target");
        let near = || vec!["wave".to_string(), "wake".to_string()];
        let spelled = [
            (
                Unsatisfied::unknown_sort_key("wav", near()),
                r#"{part: unknown_sort_key, key: "wav", did_you_mean: ["wave", "wake"]}"#,
            ),
            (
                Unsatisfied::unknown_projection_key("wav", Vec::new()),
                r#"{part: unknown_projection_key, key: "wav", did_you_mean: []}"#,
            ),
            (
                Unsatisfied::unknown_predicate_key("wav", near()),
                r#"{part: unknown_predicate_key, key: "wav", did_you_mean: ["wave", "wake"]}"#,
            ),
            (
                Unsatisfied::unknown_group_key("wav", Vec::new()),
                r#"{part: unknown_group_key, key: "wav", did_you_mean: []}"#,
            ),
            (
                Unsatisfied::bare_directory("notes"),
                r#"{part: bare_directory, path: "notes"}"#,
            ),
            (
                Unsatisfied::malformed_glob("[", "unclosed"),
                r#"{part: malformed_glob, glob: "[", problem: "unclosed"}"#,
            ),
            (
                Unsatisfied::malformed_query("\"", "unclosed"),
                r#"{part: malformed_query, query: "\"", problem: "unclosed"}"#,
            ),
            (
                Unsatisfied::impossible_path("/x"),
                r#"{part: impossible_path, path: "/x"}"#,
            ),
            (
                Unsatisfied::missing_section("Plan"),
                r#"{part: missing_section, section: "Plan"}"#,
            ),
            (
                Unsatisfied::ambiguous_section("Plan", 2).of_target(target.clone()),
                r#"{part: ambiguous_section, section: "Plan", total: 2, target: "Plan"}"#,
            ),
            (
                Unsatisfied::missing_block("b1"),
                r#"{part: missing_block, id: "b1"}"#,
            ),
            (
                Unsatisfied::missing_section("Plan").of_target(target.clone()),
                r#"{part: missing_section, section: "Plan", target: "Plan"}"#,
            ),
            (
                Unsatisfied::missing_target(target.clone()),
                r#"{part: missing_target, target: "Plan"}"#,
            ),
            (
                Unsatisfied::ambiguous_target(target.clone()),
                r#"{part: ambiguous_target, target: "Plan"}"#,
            ),
            (
                Unsatisfied::resolves_not_applicable(target.clone()),
                r#"{part: resolves_not_applicable, target: "Plan"}"#,
            ),
            (
                Unsatisfied::query_names_no_word("--"),
                r#"{part: query_names_no_word, query: "--"}"#,
            ),
            (
                Unsatisfied::links_to_ambiguous(
                    target.clone(),
                    CandidateHead::new([], 3).expect("a head"),
                ),
                r#"{part: links_to_ambiguous, target: "Plan", candidates: 3}"#,
            ),
            (
                Unsatisfied::links_to_unknown(target),
                r#"{part: links_to_unknown, target: "Plan"}"#,
            ),
        ];
        for (part, expected) in spelled {
            assert_eq!(part.to_string(), expected);
        }
    }
}
