//! The document-local kinds: each an edit of one document's bytes where it
//! stands, a pure function of those bytes through `norn-text`.
//!
//! **Where the edit itself lives.** `norn-text` owns every splice — a field
//! set, removed, renamed, pushed to or popped from, a body or a section replaced, text
//! appended or inserted at a heading — and proves each by reading the result
//! back, refusing rather than returning bytes that do not read as intended.
//! This module only names which splice a kind is, converts the author's
//! [`AuthoredValue`] into the value model one to one ([`text_value`]), and
//! states the planner's own refusal: an append or insert of empty content,
//! which a splice would otherwise perform as a silent no-op. Every refusal is
//! an operation that does not resolve, in words, never a fault in the plan's
//! shape. An edit whose result is the bytes it was given — a field set to the
//! value it holds, a body or a section replaced by itself — is no refusal: it
//! composes to its document unchanged, which lands found.
//!
//! **What the planner refuses before any splice.** A frontmatter kind whose
//! target is still a `where` list, which planning expands into path targets
//! before anything composes ([`super::expand`]), and an append or insert with
//! empty content, which would land as a change of nothing. A value is never
//! refused for its shape: a map, a list of maps or a list of lists is set,
//! pushed or popped as a scalar is, and `norn-text` writes it in block style
//! and proves it by reading it back.
//!
//! **An expected value is judged here too**, on a document's bytes
//! ([`expectation_unmet`]), so the field an author observed and the field an
//! operation writes are read by one rule.

use std::sync::Arc;

use norn_text::{
    AddressRewrite, Document, EditError, Mapping, RewriteUnproven, SectionError, SkippedLink, Value,
};
use norn_wire::{
    AuthoredValue, DocumentPath, ExpectedField, LinkFamily, LinkRewrite, OperationKind, WriteTarget,
};

use super::compose::Unresolved;
use crate::derivation::document_source;

/// The document path a document-local kind names, or why it names none yet;
/// `None` for a kind that is not document-local.
pub(crate) fn local_target(kind: &OperationKind) -> Option<Result<&DocumentPath, Unresolved>> {
    let target = match kind {
        OperationKind::SetFrontmatter { target, .. }
        | OperationKind::RemoveFrontmatter { target, .. }
        | OperationKind::RenameFrontmatter { target, .. }
        | OperationKind::PushFrontmatter { target, .. }
        | OperationKind::PopFrontmatter { target, .. } => target,
        OperationKind::ReplaceBody { path, .. }
        | OperationKind::ReplaceSection { path, .. }
        | OperationKind::AppendToSection { path, .. }
        | OperationKind::DeleteSection { path, .. }
        | OperationKind::InsertBeforeHeading { path, .. }
        | OperationKind::InsertAfterHeading { path, .. } => return Some(Ok(path)),
        // A `rewrite_link` edits one document, but where the plan leaves it,
        // with every cascade rewrite naming that document, in one batch
        // through `norn-text`'s link rewriter ([`rewritten`]): composition
        // places it there itself, so it is not read here as a document-local
        // edit.
        //
        // A creation by rule is expanded into a `create_document` before
        // composition (`super::rule`), as a folder move is expanded
        // (`super::expand`), and neither is document-local. A control-file
        // write writes no document (`super::control`).
        OperationKind::CreateDocument { .. }
        | OperationKind::WriteControlFile { .. }
        | OperationKind::CreateByRule { .. }
        | OperationKind::StrReplace { .. }
        | OperationKind::MoveDocument { .. }
        | OperationKind::DeleteDocument { .. }
        | OperationKind::MoveFolder { .. }
        | OperationKind::RewriteLink { .. }
        | OperationKind::RewriteAnchor { .. }
        | OperationKind::RewriteTag { .. }
        | OperationKind::RewriteWikilink { .. } => return None,
    };
    Some(match target {
        WriteTarget::Path(path) => Ok(path),
        WriteTarget::Where(predicates) if predicates.is_empty() => Err(
            "a `where` target names at least one predicate, since a conjunction of none matches every document"
                .to_string(),
        ),
        // Planning expands every `where` target before composition
        // (`super::expand`), so only a plan resolved without expansion — a
        // refresh re-resolving a resolved plan's operations, which the
        // applier refuses first if one carries a `where` — could meet one.
        WriteTarget::Where(_) => Err(
            "a `where` target is not yet expanded into the documents it matches".to_string(),
        ),
    })
}

/// Why `kind` cannot act on any document, whatever it holds: content that
/// would change nothing. `None` where it can.
pub(crate) fn refused_whatever_the_document(kind: &OperationKind) -> Option<Unresolved> {
    match kind {
        OperationKind::AppendToSection { content, .. }
        | OperationKind::InsertBeforeHeading { content, .. }
        | OperationKind::InsertAfterHeading { content, .. }
            if content.is_empty() =>
        {
            Some(format!(
                "a `{}` operation with empty content changes nothing",
                kind.name()
            ))
        }
        _ => None,
    }
}

/// How a write of a list over a list is spelled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ListWrites {
    /// The items it changes, every other byte of the list kept.
    Items,
    /// The whole list, respelled without its comments: what a plan resolved
    /// by a build that wrote lists so records. Only the applier's
    /// recomposition asks for it, held to that plan's own after-states.
    Whole,
}

impl ListWrites {
    /// `document`, writing its lists so.
    fn over(self, document: Document<'_>) -> Document<'_> {
        match self {
            ListWrites::Items => document,
            ListWrites::Whole => document.writing_lists_whole(),
        }
    }
}

/// Whether `kind` can write a list, and so compose to other bytes under
/// another [`ListWrites`].
pub(crate) fn writes_a_list(kind: &OperationKind) -> bool {
    matches!(
        kind,
        OperationKind::SetFrontmatter {
            value: AuthoredValue::List(_),
            ..
        } | OperationKind::PushFrontmatter { .. }
            | OperationKind::PopFrontmatter { .. }
            | OperationKind::RewriteTag { .. }
    )
}

/// `bytes`, the document the operation names as it stands so far, edited as
/// the document-local `kind` edits it; or why it cannot be.
pub(crate) fn edited(kind: &OperationKind, bytes: &[u8]) -> Result<Arc<[u8]>, Unresolved> {
    edited_writing(kind, bytes, ListWrites::Items)
}

/// [`edited`], its lists written as `lists` says.
pub(crate) fn edited_writing(
    kind: &OperationKind,
    bytes: &[u8],
    lists: ListWrites,
) -> Result<Arc<[u8]>, Unresolved> {
    let Ok(text) = document_source(bytes) else {
        return Err(
            "the document is not UTF-8 text, so its frontmatter and sections cannot be edited"
                .to_string(),
        );
    };
    let document = lists.over(Document::parse(text));
    let result = match kind {
        OperationKind::SetFrontmatter { field, value, .. } => {
            document.set_field(field, &text_value(value))
        }
        OperationKind::RemoveFrontmatter { field, .. } => document.remove_field(field),
        OperationKind::RenameFrontmatter { field, to, .. } => document.rename_field(field, to),
        OperationKind::PushFrontmatter { field, value, .. } => {
            document.push_to_list(field, &text_value(value))
        }
        OperationKind::PopFrontmatter { field, value, .. } => {
            document.pop_from_list(field, &text_value(value))
        }
        OperationKind::ReplaceBody { content, .. } => document.replace_body(content),
        OperationKind::ReplaceSection {
            heading, content, ..
        } => document.replace_section(heading.as_str(), content),
        OperationKind::AppendToSection {
            heading, content, ..
        } => document.append_to_section(heading.as_str(), content),
        OperationKind::DeleteSection { heading, .. } => document.delete_section(heading.as_str()),
        OperationKind::InsertBeforeHeading {
            heading, content, ..
        } => document.insert_before_heading(heading.as_str(), content),
        OperationKind::InsertAfterHeading {
            heading, content, ..
        } => document.insert_after_heading(heading.as_str(), content),
        // Never edited here; a creation by rule is expanded into a
        // `create_document` before anything composes (`super::rule`).
        OperationKind::CreateDocument { .. }
        | OperationKind::CreateByRule { .. }
        | OperationKind::StrReplace { .. }
        | OperationKind::MoveDocument { .. }
        | OperationKind::DeleteDocument { .. }
        | OperationKind::MoveFolder { .. }
        | OperationKind::RewriteLink { .. }
        | OperationKind::RewriteAnchor { .. }
        | OperationKind::RewriteTag { .. }
        | OperationKind::RewriteWikilink { .. }
        | OperationKind::WriteControlFile { .. } => {
            unreachable!("only a document-local kind is edited here")
        }
    };
    result
        .map(|edited| Arc::from(edited.into_bytes()))
        .map_err(|error| refusal(&error))
}

/// Why one name operation cannot compose or its batch cannot prove its text.
#[derive(Clone)]
pub(crate) enum NameRefusal {
    /// No original occurrence matched the operation.
    NoMatch,
    /// The holder's bytes are not a readable document.
    Unreadable,
    /// The requested link syntax has no anchor editor.
    UnsupportedSyntax,
    /// The text layer cannot carry or prove the requested spelling.
    Text(norn_text::RewriteSkip),
}

impl NameRefusal {
    /// Word this refusal for the operation it leaves unresolved.
    pub(crate) fn detail(&self, kind: &OperationKind) -> String {
        match self {
            Self::NoMatch => format!(
                "no occurrence matches `{}`, so the rewrite changes nothing",
                kind.name()
            ),
            Self::Unreadable => {
                "the document is not UTF-8 text, so its names cannot be rewritten".to_string()
            }
            Self::UnsupportedSyntax => {
                "no link of this syntax can match an anchor rewrite".to_string()
            }
            Self::Text(reason) => format!(
                "the `{}` edit cannot read back: {}",
                kind.name(),
                rewrite_skip(*reason)
            ),
        }
    }
}

/// The holder's composed bytes and one outcome per name operation.
pub(crate) type NameComposition = (Arc<[u8]>, Vec<Result<(), NameRefusal>>);

/// Compose one holder's homogeneous name batch with one parse and proof.
/// Input-aligned scan refusals remain individual; a shared proof refusal
/// leaves the whole set to the caller's halving search. A tags list is
/// written as `lists` says.
pub(crate) fn rewritten_names(
    kinds: &[&OperationKind],
    bytes: &[u8],
    lists: ListWrites,
) -> Result<NameComposition, NameRefusal> {
    let text = document_source(bytes).map_err(|_| NameRefusal::Unreadable)?;
    let document = lists.over(Document::parse(text));
    let result = match kinds[0] {
        OperationKind::RewriteAnchor { .. } => {
            let rewrites = kinds
                .iter()
                .map(|kind| {
                    let OperationKind::RewriteAnchor {
                        syntax,
                        address,
                        from,
                        to,
                        ..
                    } = kind
                    else {
                        unreachable!("one name kind per batch");
                    };
                    let family = match syntax {
                        LinkFamily::Wikilink => norn_text::LinkFamily::Wikilink,
                        LinkFamily::Markdown => norn_text::LinkFamily::Markdown,
                        _ => return Err(NameRefusal::UnsupportedSyntax),
                    };
                    Ok(norn_text::AnchorRewrite::new(family, address, from, to))
                })
                .collect::<Result<Vec<_>, _>>()?;
            document.rewrite_anchors(&rewrites)
        }
        OperationKind::RewriteTag { .. } => {
            let rewrites: Vec<_> = kinds
                .iter()
                .map(|kind| {
                    let OperationKind::RewriteTag { from, to, .. } = kind else {
                        unreachable!("one name kind per batch");
                    };
                    norn_text::TagRewrite::new(from, to)
                })
                .collect();
            document.rewrite_tags(&rewrites, norn_wire::fold_tag)
        }
        _ => unreachable!("only name rewrites compose here"),
    }
    .map_err(NameRefusal::Text)?;
    let outcomes = result
        .rewritten
        .into_iter()
        .map(|count| match count {
            Ok(0) => Err(NameRefusal::NoMatch),
            Ok(_) => Ok(()),
            Err(reason) => Err(NameRefusal::Text(reason)),
        })
        .collect();
    Ok((Arc::from(result.text.into_bytes()), outcomes))
}

/// Compose a nonempty set over its starting state, never chaining its members.
/// A shared refusal searches halves over that same state for individual refusals;
/// the survivors compose again as one batch. If no member is refused individually,
/// every member takes the set's refusal. Scan refusals remain input-aligned.
pub(crate) fn compose_set<S, F: Clone, E: Clone>(
    state: &mut S,
    fixes: &[F],
    attempt: &mut impl FnMut(&S, &[F]) -> Result<(S, Vec<Result<(), E>>), E>,
) -> Vec<Result<(), E>> {
    match attempt(state, fixes) {
        Ok((next, outcomes)) => {
            *state = next;
            outcomes
        }
        Err(reason) => {
            let mut outcomes = individual_refusals(state, fixes, reason.clone(), attempt);
            if outcomes.iter().all(Result::is_ok) {
                return fixes.iter().map(|_| Err(reason.clone())).collect();
            }
            let survivors: Vec<_> = fixes
                .iter()
                .zip(&outcomes)
                .filter_map(|(fix, outcome)| outcome.is_ok().then_some(fix.clone()))
                .collect();
            if !survivors.is_empty() {
                for (outcome, retried) in outcomes
                    .iter_mut()
                    .filter(|outcome| outcome.is_ok())
                    .zip(compose_set(state, &survivors, attempt))
                {
                    *outcome = retried;
                }
            }
            outcomes
        }
    }
}

/// Search a refused set without carrying any trial's bytes into another trial.
fn individual_refusals<S, F, E>(
    state: &S,
    fixes: &[F],
    reason: E,
    attempt: &mut impl FnMut(&S, &[F]) -> Result<(S, Vec<Result<(), E>>), E>,
) -> Vec<Result<(), E>> {
    if fixes.len() == 1 {
        return vec![Err(reason)];
    }
    let (left, right) = fixes.split_at(fixes.len() / 2);
    [left, right]
        .into_iter()
        .flat_map(|half| match attempt(state, half) {
            Ok((_, outcomes)) => outcomes,
            Err(reason) => individual_refusals(state, half, reason, attempt),
        })
        .collect()
}

/// Word the text layer's refusal without exposing its enum spelling.
pub(crate) fn rewrite_skip(reason: norn_text::RewriteSkip) -> &'static str {
    match reason {
        norn_text::RewriteSkip::Unrepresentable => {
            "the requested spelling cannot be represented without changing how the document reads"
        }
        norn_text::RewriteSkip::WouldCorruptFrontmatter => {
            "the requested spelling would change the surrounding frontmatter"
        }
        norn_text::RewriteSkip::LinkNotRewritable => {
            "the occurrence's source bytes cannot be rewritten"
        }
        norn_text::RewriteSkip::Unplaced => "the occurrence has no literal source span",
        norn_text::RewriteSkip::ConflictingRewrites => {
            "the occurrence has conflicting requested spellings"
        }
    }
}

/// `bytes` with every one of `rewrites` composed at once — each link of a
/// rewrite's syntax whose address is its `from` respelled its `to` — through
/// `norn-text`'s link rewriter, and each matching link the rewriter left as
/// written, with why: everything a plan's link cascades and authored link
/// rewrites write in one document.
///
/// **One batch over one parse.** Every link is matched against `bytes` as
/// they are, so a rewrite whose `to` is another's `from` never respells a
/// link the first one wrote: `[[a]]` respelled `b` while `[[b]]` is respelled
/// `z` reads `[[b]] [[z]]`, whichever operation's cascade carries which. A
/// holder's rewrites are composed by this one call however many operations'
/// cascades name the holder ([`super::compose::compose`]), so the order the
/// operations compose in says nothing about what the holder reads.
///
/// **A rewrite fails here only past its proof's reads.** Where finding the
/// rewrites of the batch that read back takes more reads of the holder than
/// the text layer spends ([`norn_text::REWRITE_PROOF_READS`]), nothing is
/// rewritten and the batch answers [`RewriteUnproven`]. Otherwise a rewrite
/// matching no link composes its document unchanged — composition refuses
/// an authored one that matches none before it gets here
/// ([`super::compose::compose`]): the applier recomposes a cascade over the
/// stand-in for a holder already holding its change, where nothing matches,
/// and a link a foreign edit took away since planning is the change set's to
/// notice, not composition's. Bytes that do not decode as a vault document
/// ([`document_source`]) hold no link the index derives, so they are returned
/// as they are, and a rewrite of a syntax the text layer reads no link of
/// matches nothing.
///
/// **One parse.** The links `bytes` hold are read off the same parse the
/// batch respells ([`crate::derivation::parsed_links`]) and handed back
/// beside the result, so a caller reading them as well — the batch's links
/// kept at an address it writes (`super::compose`) — parses the holder once.
/// Every Markdown rewrite is encoded in each occurrence's delimiters.
pub(crate) fn rewritten<'r>(
    bytes: &Arc<[u8]>,
    rewrites: impl IntoIterator<Item = &'r LinkRewrite>,
) -> Result<Rewritten, RewriteUnproven> {
    let batch: Vec<AddressRewrite> = rewrites
        .into_iter()
        .filter_map(|rewrite| {
            let family = match rewrite.syntax {
                LinkFamily::Wikilink => norn_text::LinkFamily::Wikilink,
                LinkFamily::Markdown => norn_text::LinkFamily::Markdown,
                _ => return None,
            };
            Some(AddressRewrite::new(family, &rewrite.from, &rewrite.to))
        })
        .collect();
    let unchanged = |links| Rewritten {
        bytes: bytes.clone(),
        skipped: Vec::new(),
        links,
    };
    let Ok(text) = document_source(bytes) else {
        return Ok(unchanged(Vec::new()));
    };
    let document = crate::derivation::parsed(text);
    let links = crate::derivation::parsed_links(&document);
    if batch.is_empty() {
        return Ok(unchanged(links));
    }
    let rewritten = document.rewrite_links(&batch)?;
    Ok(Rewritten {
        bytes: if rewritten.rewritten == 0 {
            bytes.clone()
        } else {
            Arc::from(rewritten.text.into_bytes())
        },
        skipped: rewritten.skipped,
        links,
    })
}

/// What a holder's batch of rewrites came to ([`rewritten`]).
pub(crate) struct Rewritten {
    /// The holder's bytes with every link the batch respells respelled.
    pub(crate) bytes: Arc<[u8]>,
    /// Each link a rewrite matched and the text layer left as written.
    pub(crate) skipped: Vec<SkippedLink>,
    /// Every link the holder held before the batch, read off the parse the
    /// batch respelled.
    pub(crate) links: Vec<norn_store::LinkFact>,
}

/// An edit refusal in the words an unresolved operation carries.
///
/// A section refusal is restated: the wire addresses a section by its heading
/// alone, so the resolver's advice to address an occurrence is not the
/// caller's to take.
fn refusal(error: &EditError) -> Unresolved {
    match error {
        EditError::Section(SectionError::HeadingNotFound { heading }) => {
            format!("no heading in the document reads as {heading:?}")
        }
        EditError::Section(SectionError::HeadingAmbiguous { heading, count }) => format!(
            "{count} headings in the document read as {heading:?}, so it names no one section"
        ),
        other => other.to_string(),
    }
}

/// `value` in `norn-text`'s value model: one shape for one shape, the map
/// keeping its order.
pub(crate) fn text_value(value: &AuthoredValue) -> Value {
    match value {
        AuthoredValue::Null => Value::Null,
        AuthoredValue::Bool(value) => Value::Bool(*value),
        AuthoredValue::Integer(value) => Value::Int(*value),
        AuthoredValue::Float(value) => Value::Float(value.get()),
        AuthoredValue::String(value) => Value::String(value.clone()),
        AuthoredValue::List(items) => Value::Sequence(items.iter().map(text_value).collect()),
        AuthoredValue::Map(map) => {
            let mut mapping = Mapping::new();
            for (key, value) in map.entries() {
                mapping.insert(key.clone(), text_value(value));
            }
            Value::Map(mapping)
        }
    }
}

/// Why the document at `path`, holding `bytes`, does not hold `expect` under
/// `field`, or `None` where it does.
///
/// **`bytes` are the document as it stood before the plan**, never as the
/// operations ahead of the guarded one leave it, so the reason states that
/// rule: a field the plan's own earlier operation writes is judged at what
/// it held before.
///
/// **Absent means the document does not carry the field**: a document with
/// no frontmatter block, or an empty one, carries none. **Present means the
/// field reads as exactly the value**, under `norn-text`'s equality on its
/// value model: one shape for one shape — a string is never the number or the
/// boolean it spells, an integer never the float of its value, null never
/// absence — floats compared by their total order, so `-0.0` is not `0.0`,
/// a list holding equal elements in the same order, and a map holding equal
/// entries in the same order — a nested value judged by the same rule at
/// every depth. A block that cannot be read, or holds no mapping, holds no
/// field to observe.
pub(crate) fn expectation_unmet(
    path: &DocumentPath,
    bytes: &[u8],
    field: &str,
    expect: &ExpectedField,
) -> Option<Unresolved> {
    let Ok(text) = document_source(bytes) else {
        return Some(format!(
            "`{path}` is not UTF-8 text, so its field `{field}` cannot be observed"
        ));
    };
    let document = Document::parse(text);
    if document.frontmatter_refusal().is_some() {
        return Some(format!(
            "the frontmatter block of `{path}` cannot be read, so its field `{field}` cannot be observed"
        ));
    }
    let held = match document.frontmatter() {
        None | Some(Value::Null) => None,
        Some(Value::Map(map)) => map.get(field),
        Some(other) => {
            return Some(format!(
                "the frontmatter block of `{path}` holds a {}, and only a mapping has fields",
                other.kind()
            ));
        }
    };
    let holds = match (expect, held) {
        (ExpectedField::Absent {}, held) => held.is_none(),
        (ExpectedField::Present { value }, Some(held)) => *held == text_value(value),
        (ExpectedField::Present { .. }, None) => false,
    };
    (!holds).then(|| {
        format!(
            "the field `{field}` of `{path}` does not hold what its author expected, judged against the document as it stood before the plan"
        )
    })
}
