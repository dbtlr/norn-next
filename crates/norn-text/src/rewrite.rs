//! Rewriting a document's links: for each address a batch names, every link
//! of its family whose address it is, respelled to its own target — the pure
//! text half of a link cascade. See [`Document::rewrite_links`].

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;

use crate::Value;
use crate::document::{Document, literal_text_offset, splice_all};
use crate::link::{Link, LinkFamily, RewriteSkip, addresses_the_vault, respelled, split_protocol};
use crate::tag::frontmatter_tag_name;

/// One address a link rewrite respells: in the document rewritten, every link
/// of `family` whose address is `from` is respelled `to`.
///
/// It is the document-local half of a cascade's per-document rewrite — the
/// wire's `LinkRewrite` adds the path of the document holding the links — and
/// is named for the address it keys links by, so the two never share a name
/// in a module that holds both.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AddressRewrite {
    /// The family of the links respelled.
    pub family: LinkFamily,
    /// The address a respelled link is written with, protocol prefix and all.
    pub from: String,
    /// The new address, protocol prefix and all. Markdown destinations are
    /// encoded in each occurrence's delimiters.
    pub to: String,
}

impl AddressRewrite {
    /// Every link of `family` whose address is `from`, respelled `to`.
    pub fn new(family: LinkFamily, from: impl Into<String>, to: impl Into<String>) -> Self {
        AddressRewrite {
            family,
            from: from.into(),
            to: to.into(),
        }
    }
}

/// What [`Document::rewrite_links`] produced: the whole rewritten document,
/// how many links it respelled, and each matching link it left alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewrittenLinks {
    /// The whole document, rewritten. Byte-identical to the input when nothing
    /// was rewritten.
    pub text: String,
    /// How many links now read their rewrite's encoded `to` that read its `from`.
    pub rewritten: usize,
    /// Every matching link left as written, in document order — frontmatter
    /// first, as the index numbers them — each with why.
    pub skipped: Vec<SkippedLink>,
}

/// The most whole-document reads one [`Document::rewrite_links`] spends
/// proving which of its edits read back.
///
/// A batch that reads back whole is proven by one read. One that does not is
/// searched for the edits to leave as written, and each read of that search
/// costs the whole document: one read for an edit left as written beside
/// the last, and a few plus one per doubling of the spacing for one standing
/// apart, so a batch where most edits fail would
/// otherwise read the document once per edit, quadratic in a holder's links.
/// Past this many reads the rewrite answers [`RewriteUnproven`] and writes
/// nothing: where most edits fail, and where about ten stand apart in a
/// batch of thousands, or twenty in adjacent pairs.
pub const REWRITE_PROOF_READS: usize = 128;

/// Why [`Document::rewrite_links`] rewrote nothing: proving which of the
/// batch's edits read back took more than [`REWRITE_PROOF_READS`] reads of
/// the document. A smaller batch may be proven in fewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewriteUnproven {
    /// The reads spent before the rewrite stopped.
    pub reads: usize,
}

impl std::fmt::Display for RewriteUnproven {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "proving which of the batch's link rewrites read back took more than the {REWRITE_PROOF_READS} reads of the document a rewrite may spend"
        )
    }
}

impl std::error::Error for RewriteUnproven {}

/// A link that matched a rewrite and was left exactly as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLink {
    /// The link as the input document holds it, in source coordinates where
    /// it has a place there.
    pub link: Link,
    pub reason: RewriteSkip,
}

/// One heading fragment respelling, matched against the original document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnchorRewrite {
    /// The link syntax to match.
    pub family: LinkFamily,
    /// The exact written address, including its protocol prefix.
    pub address: String,
    /// The heading fragment as written before the batch.
    pub from: String,
    /// The heading fragment to write.
    pub to: String,
}

impl AnchorRewrite {
    /// Respell the matching heading fragments while keeping their addresses.
    pub fn new(
        family: LinkFamily,
        address: impl Into<String>,
        from: impl Into<String>,
        to: impl Into<String>,
    ) -> Self {
        Self {
            family,
            address: address.into(),
            from: from.into(),
            to: to.into(),
        }
    }
}

/// One whole tag name respelling, matched under the batch's fold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRewrite {
    /// The original tag name without its marker.
    pub from: String,
    /// The exact replacement name without its marker.
    pub to: String,
}

impl TagRewrite {
    /// Respell every matching whole name, preserving its marker convention.
    pub fn new(from: impl Into<String>, to: impl Into<String>) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
        }
    }
}

/// A proven name batch and each respelling's occurrence count or scan refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewrittenText {
    /// The whole document, with only the accepted name spans changed.
    pub text: String,
    /// One count or scan refusal per input respelling, in input order.
    pub rewritten: Vec<Result<usize, RewriteSkip>>,
}

/// Refuse every input naming the same original occurrence.
fn refuse_names(
    indices: &[usize],
    written: &mut [Result<usize, RewriteSkip>],
    reason: RewriteSkip,
) {
    for &index in indices {
        written[index] = Err(reason);
    }
}

/// Select one target for an occurrence, refusing conflicting spellings together.
fn name_target<'a>(
    indices: &[usize],
    targets: &[&'a str],
    written: &mut [Result<usize, RewriteSkip>],
) -> Option<(usize, &'a str)> {
    let first = indices[0];
    if written[first].is_err() {
        return None;
    }
    let to = targets[first];
    if indices.iter().any(|&index| targets[index] != to) {
        refuse_names(indices, written, RewriteSkip::ConflictingRewrites);
        return None;
    }
    Some((first, to))
}

impl Document<'_> {
    /// Respell original heading fragments in one scan and one read-back proof.
    /// Scan refusals belong to their respelling; block references never match.
    /// Targets do not chain, and conflicting targets refuse their shared occurrence.
    ///
    /// # Errors
    /// The whole batch is refused when the shared read-back proof fails.
    pub fn rewrite_anchors(
        &self,
        rewrites: &[AnchorRewrite],
    ) -> Result<RewrittenText, RewriteSkip> {
        let mut rules: HashMap<_, Vec<usize>> = HashMap::new();
        for (index, rewrite) in rewrites.iter().enumerate() {
            let address = Address::of(&rewrite.address);
            rules
                .entry((
                    rewrite.family,
                    address.protocol,
                    address.target,
                    rewrite.from.as_str(),
                ))
                .or_default()
                .push(index);
        }
        let targets: Vec<_> = rewrites.iter().map(|rewrite| rewrite.to.as_str()).collect();
        let mut written = vec![Ok(0); rewrites.len()];
        let mut edits = Vec::new();
        for (ordinal, link) in self
            .frontmatter_wikilinks()
            .into_iter()
            .chain(self.links())
            .enumerate()
        {
            let Some(anchor) = link.anchor.as_deref() else {
                continue;
            };
            let fragment = link.heading_anchor_range();
            let from = fragment
                .as_ref()
                .map(|range| &link.raw[range.clone()])
                .unwrap_or(anchor);
            let Some(indices) = rules.get(&(
                link.family,
                link.protocol.clone(),
                link.target.clone(),
                from,
            )) else {
                continue;
            };
            let Some((rule, to)) = name_target(indices, &targets, &mut written) else {
                continue;
            };
            let refusal = if fragment.is_none() {
                Some(RewriteSkip::LinkNotRewritable)
            } else if to.contains(['\r', '\n'])
                || (link.family == LinkFamily::Markdown && to.contains('|'))
                // Before a bar the author escaped, a backslash that ends the
                // anchor would have to be doubled. That bar can stand in a
                // table, where Obsidian ends the cell at a doubled one.
                || (link.family == LinkFamily::Wikilink
                    && to.ends_with('\\')
                    && fragment
                        .as_ref()
                        .is_some_and(|range| link.raw[range.end..].starts_with('\\')))
            {
                Some(RewriteSkip::Unrepresentable)
            } else if link.span.is_none() {
                Some(RewriteSkip::Unplaced)
            } else {
                None
            };
            if let Some(reason) = refusal {
                refuse_names(indices, &mut written, reason);
                continue;
            }
            let fragment = fragment.expect("a placed heading fragment");
            let at = link.span.expect("a placed link").byte_offset;
            // A plain bar directly after the anchor takes a backslash before
            // it as its escape, so an anchor ending in one is written with a
            // second for the bar to take. No link in a table has a plain bar.
            let bytes = if link.family == LinkFamily::Wikilink
                && to.ends_with('\\')
                && link.raw[fragment.end..].starts_with('|')
            {
                format!("{to}\\")
            } else {
                to.to_string()
            };
            let token = splice_all(&link.raw, &[(fragment.clone(), &bytes)]);
            for &index in indices {
                if let Ok(count) = &mut written[index] {
                    *count += 1;
                }
            }
            edits.push((
                rule,
                Edit {
                    ordinal,
                    anchor: Some(to.to_string()),
                    unvault: false,
                    at,
                    range: at + fragment.start..at + fragment.end,
                    to: bytes,
                    token,
                    link,
                    in_frontmatter: at < self.body_start(),
                },
            ));
        }
        let mut edits: Vec<_> = edits
            .into_iter()
            .filter(|(rule, _)| written[*rule].is_ok())
            .map(|(_, edit)| edit)
            .collect();
        edits.sort_by_key(|edit| edit.range.start);
        let text = Proof::of(self)
            .read_back(&edits.iter().collect::<Vec<_>>())
            .map_err(|_| RewriteSkip::Unrepresentable)?
            .ok_or(RewriteSkip::Unrepresentable)?;
        Ok(RewrittenText {
            text,
            rewritten: written,
        })
    }

    /// Respell original whole tag names in one scan and one read-back proof.
    /// The caller supplies the derivation fold. Each occurrence keeps its marker;
    /// scan refusals belong to one respelling, and targets never chain.
    /// An entry without a literal place is respelled by rewriting the tags field
    /// in its own spelling where that field reads back, as it does for a flow-list
    /// item. A folded scalar, and an escaped block-list item followed by another
    /// entry, are refused. A block whose field split was refused holds only
    /// unplaced tags and no field to rewrite, so a batch respelling one of them
    /// is refused with [`RewriteSkip::WouldCorruptFrontmatter`].
    ///
    /// # Errors
    /// The shared proof refuses the batch if its edited facts or frontmatter differ.
    pub fn rewrite_tags(
        &self,
        rewrites: &[TagRewrite],
        fold: fn(&str) -> String,
    ) -> Result<RewrittenText, RewriteSkip> {
        let mut rules: HashMap<_, Vec<usize>> = HashMap::new();
        for (index, rewrite) in rewrites.iter().enumerate() {
            rules.entry(fold(&rewrite.from)).or_default().push(index);
        }
        let targets: Vec<_> = rewrites.iter().map(|rewrite| rewrite.to.as_str()).collect();
        let mut written = vec![Ok(0); rewrites.len()];
        let tags: Vec<_> = self
            .frontmatter_tags()
            .into_iter()
            .chain(self.tags())
            .collect();
        let mut selected = vec![None; tags.len()];
        for (ordinal, tag) in tags.iter().enumerate() {
            let key = fold(&tag.name);
            let Some(indices) = rules.get(&key) else {
                continue;
            };
            let Some((rule, to)) = name_target(indices, &targets, &mut written) else {
                continue;
            };
            if frontmatter_tag_name(to).as_deref() != Some(to) || fold(to) == key {
                refuse_names(indices, &mut written, RewriteSkip::Unrepresentable);
                continue;
            }
            selected[ordinal] = Some(rule);
            for &index in indices {
                if let Ok(count) = &mut written[index] {
                    *count += 1;
                }
            }
        }
        let mut edits = Vec::new();
        let mut frontmatter_rewrites = Vec::new();
        let mut rewrite_field = false;
        for text in self
            .field_texts()
            .into_iter()
            .filter(|text| text.field == crate::TAGS_FIELD)
        {
            let Some(name) = frontmatter_tag_name(text.text) else {
                continue;
            };
            let Some(indices) = rules.get(&fold(&name)) else {
                continue;
            };
            let Some((rule, to)) = name_target(indices, &targets, &mut written) else {
                continue;
            };
            frontmatter_rewrites.extend_from_slice(indices);
            let start = text.range.and_then(|range| {
                literal_text_offset(&self.source()[range.clone()], text.text)
                    .map(|offset| range.start + offset + usize::from(text.text.starts_with('#')))
            });
            let Some(start) = start else {
                rewrite_field = true;
                continue;
            };
            edits.push((
                rule,
                start..start + text.text.trim_start_matches('#').len(),
                to,
            ));
        }
        if rewrite_field {
            edits.clear();
        }
        for tag in self.tags() {
            let Some(indices) = rules.get(&fold(&tag.name)) else {
                continue;
            };
            let Some((rule, to)) = name_target(indices, &targets, &mut written) else {
                continue;
            };
            let start = tag.span.expect("body tags are placed").byte_offset + 1;
            edits.push((rule, start..start + tag.name.len(), to));
        }
        let mut field_edit = None;
        let mut expected_frontmatter = self.frontmatter().cloned();
        if let Some(Value::Map(map)) = &mut expected_frontmatter
            && let Some(value) = map.get(crate::TAGS_FIELD)
        {
            let rewrite = |value: &Value| match value {
                Value::String(name) => {
                    let rule = frontmatter_tag_name(name)
                        .and_then(|name| rules.get(&fold(&name)))
                        .map(|indices| indices[0])
                        .filter(|&rule| written[rule].is_ok());
                    match rule {
                        Some(rule) => Value::String(format!(
                            "{}{}",
                            if name.starts_with('#') { "#" } else { "" },
                            rewrites[rule].to
                        )),
                        None => value.clone(),
                    }
                }
                other => other.clone(),
            };
            let mut replacement = match value {
                Value::Sequence(items) => Value::Sequence(items.iter().map(rewrite).collect()),
                value => rewrite(value),
            };
            if rewrite_field {
                match self.existing_field_edit(
                    self.field(crate::TAGS_FIELD).expect("a matched tags field"),
                    &replacement,
                ) {
                    Ok(edit) => field_edit = Some(edit),
                    Err(_) => {
                        refuse_names(&frontmatter_rewrites, &mut written, RewriteSkip::Unplaced);
                        replacement = value.clone();
                    }
                }
            }
            map.insert(crate::TAGS_FIELD, replacement);
        }
        let mut edits: Vec<_> = edits
            .into_iter()
            .filter(|(rule, _, _)| written[*rule].is_ok())
            .map(|(_, range, to)| (range, to))
            .collect();
        if let Some((range, replacement)) = &field_edit {
            edits.push((range.clone(), replacement.as_str()));
        }
        edits.sort_by_key(|(range, _)| range.start);
        let text = splice_all(self.source(), &edits);
        let after = Document::parse(&text);
        if after.frontmatter() != expected_frontmatter.as_ref() {
            return Err(RewriteSkip::WouldCorruptFrontmatter);
        }
        let spans = NameSpans::of(&edits);
        let mut expected = Reading::of(self);
        for (ordinal, (name, at)) in expected.tags.iter_mut().enumerate() {
            if let Some(rule) = selected[ordinal].filter(|&rule| written[rule].is_ok()) {
                *name = rewrites[rule].to.clone();
            }
            *at = at.map(|at| spans.moved(at));
        }
        for link in &mut expected.links {
            link.at = link.at.as_ref().map(|range| spans.range(range));
        }
        for heading in &mut expected.headings {
            heading.text = spans
                .carried(&heading.text, &heading.at, self.source())
                .ok_or(RewriteSkip::Unrepresentable)?;
            heading.at = spans.range(&heading.at);
        }
        expected.code = expected
            .code
            .iter()
            .map(|range| spans.range(range))
            .collect();
        if Reading::of(&after) != expected {
            return Err(RewriteSkip::Unrepresentable);
        }
        Ok(RewrittenText {
            text,
            rewritten: written,
        })
    }

    /// Respell, for each [`AddressRewrite`] in `rewrites`, every link of its
    /// family whose address is its `from` to its `to`, and return the whole
    /// rewritten document.
    ///
    /// A move, a redirecting delete or a wikilink rewrite expands, per
    /// document holding an affected link, into *in this document, every link
    /// of this family whose address is `from` is respelled `to`* — one such
    /// rewrite per address the document holds an affected link under — and
    /// this is what composes that document's after-bytes from all of them at
    /// once, for the planner that previews them and for the applier that
    /// writes them alike, so the two cannot disagree. A single rewrite is a
    /// batch of one.
    ///
    /// # One pass over one parse
    ///
    /// Every link is matched against this document as it is, by the address
    /// it is written with here, and respelled to the `to` of the rewrite that
    /// names that address. No link is matched against bytes another rewrite in
    /// the batch wrote, so a rewrite whose `to` is another's `from` never
    /// chains: `../index.md → index.md` and `index.md → e/index.md` respell a
    /// link written `../index.md` to `index.md` and one written `index.md` to
    /// `e/index.md`, and two rewrites swapping `a` and `b` swap them.
    ///
    /// A batch names each address — a family, a protocol and a target — once.
    /// Naming one twice with the same `to` says the same thing twice and is
    /// one rewrite. Naming one twice with different `to`s contradicts itself,
    /// and no choice between the two is this crate's to make: every link under
    /// that address is left as written and skipped as
    /// [`RewriteSkip::ConflictingRewrites`], whatever else would have refused
    /// it, and the rest of the batch is rewritten as if the address were not
    /// named.
    ///
    /// # The match is the index's
    ///
    /// What a link resolves to depends on the document holding it, its family
    /// and its address, so a cascade names the links it rewrites by exactly
    /// those. `from` and `to` are addresses as written: the target, with its
    /// `protocol://` prefix when it has one — `vault://notes/x` or `notes/x`,
    /// the index's protocol and target columns recombined. Each is split by
    /// the one protocol splitter a link's own address is, and a link matches
    /// only when both its [`Link::protocol`] and its [`Link::target`] equal
    /// `from`'s. That makes `[[X]]` and `[[vault://X]]` two keys: a `vault://`
    /// link is read from the vault root and a protocol-free one is not, so in
    /// one document they can name different documents.
    ///
    /// The target is compared as this crate's one parse reads it — the text
    /// the store's `links.target` column is derived from, never decoded,
    /// unescaped or normalized on either side. Every Markdown rewrite is
    /// encoded in each occurrence's delimiters; existing percent escapes
    /// in `to` stay as written. The
    /// links matched are the ones the index holds: those
    /// [`Document::frontmatter_wikilinks`] and [`Document::links`] report. The
    /// two families' targets are different texts read by different grammars,
    /// so a rewrite names one family, and a Markdown link whose target happens
    /// to spell `from` is not touched by a wikilink rewrite. Frontmatter values
    /// are read for wikilinks only.
    ///
    /// Three kinds of link never match. An empty target matches nothing,
    /// because a target-less link — `[[#Heading]]` — addresses the document
    /// holding it and is never what a cascade renames. A link written with a
    /// protocol other than `vault` addresses something outside the vault,
    /// whatever `from` spells. And code is opaque: a link written inside a
    /// code span or block is not a link.
    ///
    /// # Rewritten, or skipped with a reason
    ///
    /// Only a link's stem bytes change, so everything else it was written
    /// with — an embed marker, a title and its `|` or `\|`, an anchor, padding,
    /// a protocol, a Markdown destination's angle brackets — survives byte for byte, and so
    /// does every byte outside the links rewritten. A rewrite never changes
    /// how a link is addressed, except that `vault://` may become `/` for
    /// its rooted repair. Any other protocol change is
    /// [`RewriteSkip::Unrepresentable`] there. A Markdown `to` holding `|`
    /// is percent-encoded because it would end a table cell. Two links of one batch whose stems nest — a wikilink
    /// written in a Markdown destination — cannot both be respelled, since
    /// either rewrites the other's bytes, so the inner one is unrepresentable
    /// and the outer one is proven like any other. A frontmatter link with no
    /// place in the source — one in a flow sequence, an escaped or folded
    /// scalar, a nested value, or a block whose fields cannot be told apart
    /// — has no bytes to write over and is [`RewriteSkip::Unplaced`],
    /// whatever its `to`. A matching link that cannot carry its `to` is left
    /// exactly as written and reported in [`RewrittenLinks::skipped`] with the
    /// [`RewriteSkip`] that says why; it is never forced. A batch that
    /// respells nothing returns the document's own bytes.
    ///
    /// The result is proven by reading it back: everything the index derives
    /// from the document reads as it did, where its bytes moved to, with only
    /// the rewritten targets changed, each to its own rewrite's encoded `to` — the
    /// same links in the same order, and the same headings, tags and code. A
    /// heading or a link title whose own
    /// text holds a rewritten wikilink reads exactly as it did with that
    /// link's old token replaced by its new one, so a target whose bytes would
    /// read as markup there — a `*` pairing with a literal one later in the
    /// heading — is caught. A text that does not hold the old token as written
    /// (or, for `[[a]](b)`, where the two links share their outer brackets,
    /// the token inside them) cannot be proven so and skips the edit. Such a
    /// text reads a Markdown link as its bracket text alone, so one holding a
    /// rewritten Markdown link reads exactly as it did. An edit that does not
    /// read back is skipped where it stands rather than returned.
    ///
    /// # Errors
    ///
    /// [`RewriteUnproven`] where finding the edits that read back takes more
    /// than [`REWRITE_PROOF_READS`] reads of the document: nothing is
    /// rewritten, and a smaller batch may be proven.
    pub fn rewrite_links(
        &self,
        rewrites: &[AddressRewrite],
    ) -> Result<RewrittenLinks, RewriteUnproven> {
        let rules = Rules::of(rewrites);
        let mut edits = Vec::new();
        let mut skipped = Skips::default();
        let frontmatter = self
            .frontmatter_wikilinks()
            .into_iter()
            .map(|link| (link, true));
        let body = self.links().into_iter().map(|link| (link, false));
        for (ordinal, (link, in_frontmatter)) in frontmatter.chain(body).enumerate() {
            let Some(rule) = rules.for_link(&link) else {
                continue;
            };
            match rule.and_then(|to| Ok((to.respell(&link)?, link.protocol != to.protocol))) {
                Ok(((at, range, token, to), unvault)) => edits.push(Edit {
                    ordinal,
                    anchor: None,
                    unvault,
                    at,
                    range,
                    to,
                    token,
                    link,
                    in_frontmatter,
                }),
                Err(reason) => skipped.push(ordinal, link, reason),
            }
        }
        let mut edits = disjoint(edits, &mut skipped);

        let text = if edits.is_empty() {
            self.spliced(edits.iter())
        } else {
            let mut proof = Proof::of(self);
            match proof.read_back(&edits.iter().collect::<Vec<_>>())? {
                Some(text) => text,
                None => {
                    edits = proof.kept_in_runs(edits, &mut skipped)?;
                    self.spliced(edits.iter())
                }
            }
        };
        Ok(RewrittenLinks {
            text,
            rewritten: edits.len(),
            skipped: skipped.in_document_order(),
        })
    }

    /// This document's source with each edit's stem written as its target.
    /// The edits are in document order and do not overlap.
    fn spliced<'e>(&self, edits: impl Iterator<Item = &'e Edit>) -> String {
        let runs: Vec<(Range<usize>, &str)> = edits
            .map(|edit| (edit.range.clone(), edit.to.as_str()))
            .collect();
        splice_all(self.source(), &runs)
    }
}

/// The read-back proof of one document's edits, and the whole-document reads
/// it has spent ([`REWRITE_PROOF_READS`]).
struct Proof<'a, 'd> {
    document: &'a Document<'d>,
    before: Reading,
    /// The bytes the document's placed Markdown links begin at, which a
    /// wikilink sharing its outer brackets with one begins at too
    /// ([`Respelling::read_as`]).
    markdown_starts: counted::Set<usize>,
    reads: usize,
}

impl<'a, 'd> Proof<'a, 'd> {
    fn of(document: &'a Document<'d>) -> Self {
        let before = Reading::of(document);
        let markdown_starts = counted::Set::new(
            before
                .links
                .iter()
                .filter(|link| link.family == LinkFamily::Markdown)
                .filter_map(|link| link.at.as_ref().map(|at| at.start))
                .collect(),
        );
        Proof {
            document,
            before,
            markdown_starts,
            reads: 0,
        }
    }

    /// This document with `edits` spliced in, where it reads as this
    /// document with exactly those edits' links respelled, and `None` where
    /// it does not; `edits` are in document order.
    ///
    /// What the index derives from a document is read back from the spliced
    /// text and compared with what this document's own [`Reading`] becomes
    /// under the edits ([`Reading::respelled`]): the links of both families,
    /// frontmatter ones included, in the same order, with only the rewritten
    /// ones' targets or anchors changed, each to its own edit's; the headings and the
    /// tags of both sources as they were, a heading or link title holding a
    /// rewritten wikilink with only that link's token changed; and the code
    /// ranges, which decide which bytes can be any of those. Each is compared
    /// where its bytes moved to, so a fact that survives one byte further on
    /// is a fact that moved, and the proof fails.
    ///
    /// This is the proof every rewrite returns under, and it is about the
    /// whole document because what a target's bytes mean depends on what
    /// surrounds them: a backtick in a wikilink stem can pair with one later
    /// in the paragraph and turn the text between into code, a backslash can
    /// escape the bracket closing the Markdown link around it, a space ends a
    /// bare destination, `<!--` opens a comment that hides every tag after
    /// it, and a quote ends the frontmatter scalar quoted with it. So each
    /// call is one read of the whole document, and the
    /// [`REWRITE_PROOF_READS`]th is the last a rewrite may spend.
    fn read_back(&mut self, edits: &[&Edit]) -> Result<Option<String>, RewriteUnproven> {
        if self.reads == REWRITE_PROOF_READS {
            return Err(RewriteUnproven { reads: self.reads });
        }
        self.reads += 1;
        #[cfg(test)]
        tests::PROOF_READS.with(|reads| reads.set(reads.get() + 1));
        // Overlapping name spans cannot be spliced together; let the caller
        // isolate their proof refusal rather than composing intersecting bytes.
        if edits
            .windows(2)
            .any(|pair| pair[0].range.end > pair[1].range.start)
        {
            return Ok(None);
        }
        let respelling = Respelling::of(edits, &self.markdown_starts);
        let text = self.document.spliced(edits.iter().copied());
        let reads_back = self
            .before
            .respelled(&respelling)
            .is_some_and(|expected| Reading::of(&Document::parse(&text)) == expected);
        Ok(reads_back.then_some(text))
    }

    /// The edits kept in runs in document order, where `edits` together do
    /// not read back: from the first edit not yet decided, the longest run
    /// found to read back alongside the edits kept before it is kept, and the
    /// edit ending it is skipped. Each run is found by trying its first edit
    /// alone, then the run one edit longer than the last run that ended in a
    /// refusal, doubling that length while it reads back, then halving the
    /// gap between the longest that did and the shortest that did not. So
    /// the reads follow the edits skipped rather than the edits in the batch:
    /// one for an edit skipped beside the last, about two plus one per
    /// doubling of the spacing for one skipped at the spacing before it, and
    /// a doubling and a halving of a run where the spacing changes.
    ///
    /// The answer is the one keeping each edit in turn when it reads back
    /// alongside the ones kept before it would give, wherever an edit that
    /// spoils a run spoils every longer one. Document order is the tie-break
    /// because it is the one a reader of the skips can predict: two edits
    /// that each read back alone may not read back together — two frontmatter
    /// links that each fit the block's byte bound, a backtick in one stem
    /// pairing with one in another — and then the first is kept and the
    /// second skipped, though the opposite choice would have read back as
    /// well.
    ///
    /// This is the path a rewrite takes only when the edits together did not
    /// read back, which is rare and is what the extra reads are spent on. An
    /// edit refused here is one whose target bytes read as something else
    /// where they were written, so a frontmatter one is skipped as corrupting
    /// its value and a body one as unrepresentable there.
    fn kept_in_runs(
        &mut self,
        edits: Vec<Edit>,
        skipped: &mut Skips,
    ) -> Result<Vec<Edit>, RewriteUnproven> {
        let mut kept: Vec<&Edit> = Vec::with_capacity(edits.len());
        let mut refused = vec![false; edits.len()];
        let mut next = 0;
        // The length a run's search tries once its first edit reads back:
        // one past the last run that ended in a refusal, so edits refused at
        // a steady spacing are each found in about a halving per doubling of
        // that spacing.
        let mut guess = 2;
        while next < edits.len() {
            let rest = &edits[next..];
            // The longest run known to read back, and the shortest known not
            // to. The first edit is tried alone, so an edit refused beside
            // the last costs one read.
            let mut good = 0;
            let mut bad = None;
            let mut run = 1;
            while bad.is_none() && good < rest.len() {
                let length = run.min(rest.len());
                if self.reads_back_with(&kept, &rest[..length])? {
                    good = length;
                    run = if length == 1 { guess } else { run * 2 };
                } else {
                    bad = Some(length);
                }
            }
            if let Some(mut bad) = bad {
                while bad - good > 1 {
                    let length = good + (bad - good) / 2;
                    if self.reads_back_with(&kept, &rest[..length])? {
                        good = length;
                    } else {
                        bad = length;
                    }
                }
                refused[next + good] = true;
                if good > 0 {
                    guess = good + 1;
                }
            }
            kept.extend(&rest[..good]);
            next += good + usize::from(bad.is_some());
        }
        let mut kept = Vec::with_capacity(edits.len());
        for (edit, refused) in edits.into_iter().zip(refused) {
            if !refused {
                kept.push(edit);
                continue;
            }
            let reason = if edit.in_frontmatter {
                RewriteSkip::WouldCorruptFrontmatter
            } else {
                RewriteSkip::Unrepresentable
            };
            skipped.push(edit.ordinal, edit.link, reason);
        }
        Ok(kept)
    }

    /// Whether `kept`, then `run`, read back together.
    fn reads_back_with(&mut self, kept: &[&Edit], run: &[Edit]) -> Result<bool, RewriteUnproven> {
        let edits: Vec<&Edit> = kept.iter().copied().chain(run).collect();
        Ok(self.read_back(&edits)?.is_some())
    }
}

/// Literal name splices and cumulative byte changes, so each derived fact's
/// new position is one binary search rather than a walk over the batch.
struct NameSpans<'a> {
    edits: &'a [(Range<usize>, &'a str)],
    written: Vec<(usize, usize)>,
}

impl<'a> NameSpans<'a> {
    /// Record the byte changes of ascending, disjoint name spans.
    fn of(edits: &'a [(Range<usize>, &'a str)]) -> Self {
        let mut written = vec![(0, 0)];
        for (range, to) in edits {
            let (grown, shrunk) = *written.last().expect("an initial prefix");
            written.push((grown + to.len(), shrunk + range.len()));
        }
        Self { edits, written }
    }

    /// Where a source byte lands after every preceding name splice.
    fn moved(&self, at: usize) -> usize {
        let ended = self.edits.partition_point(|(range, _)| range.end <= at);
        let (grown, shrunk) = self.written[ended];
        at + grown - shrunk
    }

    /// Where a fact's boundaries land after the splices.
    fn range(&self, range: &Range<usize>) -> Range<usize> {
        self.moved(range.start)..self.moved(range.end)
    }

    /// Carry each literal tag splice at its source span's position in the
    /// flattened heading text. An unlocatable name refuses the proof.
    fn carried(&self, text: &str, range: &Range<usize>, source: &str) -> Option<String> {
        let start = self
            .edits
            .partition_point(|(edit, _)| edit.end <= range.start);
        let fragment = &source[range.clone()];
        let normalized = crate::span::lf_normalized(fragment);
        let mut flattened = String::new();
        let mut places = Vec::new();
        for (event, at) in pulldown_cmark::Parser::new(&normalized).into_offset_iter() {
            match event {
                pulldown_cmark::Event::Text(text) => {
                    if &fragment[at.clone()] == text.as_ref() {
                        places.push((
                            range.start + at.start..range.start + at.end,
                            flattened.len(),
                        ));
                    }
                    flattened.push_str(&text);
                }
                pulldown_cmark::Event::Code(text) => flattened.push_str(&text),
                pulldown_cmark::Event::SoftBreak | pulldown_cmark::Event::HardBreak => {
                    flattened.push(' ')
                }
                _ => {}
            }
        }
        let leading = flattened.len()
            - flattened
                .trim_start_matches(crate::section::is_ascii_space)
                .len();
        let mut placed = Vec::new();
        for (edit, to) in &self.edits[start..] {
            if edit.start >= range.end {
                break;
            }
            let place = places
                .partition_point(|(literal, _)| literal.start <= edit.start)
                .checked_sub(1)?;
            let (literal, at) = &places[place];
            if edit.end > literal.end {
                return None;
            }
            let at = (at + edit.start - literal.start).checked_sub(leading)?;
            let written = at..at + edit.len();
            text.get(written.clone())?;
            placed.push((written, *to));
        }
        Some(splice_all(text, &placed))
    }
}

/// One link a rewrite respells: the source bytes its target or heading
/// fragment stands at, the name written over them, and the rewritten token.
///
/// An edit is the stem alone, so `[[a]](b)` — a wikilink and a Markdown link
/// sharing their outer brackets — is two edits that do not touch. A
/// frontmatter link is an edit of its own like a body one: a string's text is
/// its source bytes, so a stem in it is written where it stands, and each link
/// in one string, carrying its own rewrite's `to`, is proven and skipped on
/// its own.
struct Edit {
    /// Where the link stands among the document's links, frontmatter first,
    /// which is the order its skip is reported in.
    ordinal: usize,
    /// The heading anchor the link reads afterwards, for an edit of its
    /// heading fragment rather than its target.
    anchor: Option<String>,
    unvault: bool,
    /// The source byte the link's token begins at.
    at: usize,
    range: Range<usize>,
    to: String,
    token: String,
    link: Link,
    in_frontmatter: bool,
}

/// `edits` in document order, each whose stem lies inside one before it
/// skipped as unrepresentable.
///
/// Stems nest where one link is written inside another's: `[t]([[b]])` is a
/// Markdown link whose destination holds a wikilink. Respelling the outer
/// stem rewrites the inner link's bytes, so the two cannot both be written;
/// the outer one is kept here and stands or falls by the read-back, which
/// finds the inner link it rewrote.
fn disjoint(mut edits: Vec<Edit>, skipped: &mut Skips) -> Vec<Edit> {
    edits.sort_by_key(|edit| edit.range.start);
    let mut kept: Vec<Edit> = Vec::with_capacity(edits.len());
    for edit in edits {
        if kept
            .last()
            .is_some_and(|last| edit.range.start < last.range.end)
        {
            skipped.push(edit.ordinal, edit.link, RewriteSkip::Unrepresentable);
        } else {
            kept.push(edit);
        }
    }
    kept
}

/// The links a rewrite leaves as written, each with where it stands among the
/// document's links. A link with no place in the source has no byte offset to
/// order it by, so the skips are ordered by that position instead.
#[derive(Default)]
struct Skips(Vec<(usize, SkippedLink)>);

impl Skips {
    fn push(&mut self, ordinal: usize, link: Link, reason: RewriteSkip) {
        self.0.push((ordinal, SkippedLink { link, reason }));
    }

    fn in_document_order(mut self) -> Vec<SkippedLink> {
        self.0.sort_by_key(|(ordinal, _)| *ordinal);
        self.0.into_iter().map(|(_, skip)| skip).collect()
    }
}

/// A batch's rewrites keyed by the address each matches: its family, its
/// protocol and its target. An address named twice with two `to`s is a
/// conflict rather than either.
struct Rules(HashMap<(LinkFamily, Option<String>, String), Result<Address, RewriteSkip>>);

impl Rules {
    fn of(rewrites: &[AddressRewrite]) -> Self {
        let mut rules = HashMap::with_capacity(rewrites.len());
        for rewrite in rewrites {
            let from = Address::of(&rewrite.from);
            let to = Address::of(&rewrite.to);
            match rules.entry((rewrite.family, from.protocol, from.target)) {
                Entry::Vacant(entry) => {
                    entry.insert(Ok(to));
                }
                Entry::Occupied(mut entry) => {
                    let rule = entry.get_mut();
                    if rule.as_ref().is_ok_and(|named| *named != to) {
                        *rule = Err(RewriteSkip::ConflictingRewrites);
                    }
                }
            }
        }
        Rules(rules)
    }

    /// The address `link` is respelled to, why the batch cannot say, or
    /// `None` where no rewrite names it — never for an empty target or a link
    /// addressed outside the vault.
    fn for_link(&self, link: &Link) -> Option<Result<&Address, RewriteSkip>> {
        if link.target.is_empty() || !addresses_the_vault(link) {
            return None;
        }
        let key = (link.family, link.protocol.clone(), link.target.clone());
        self.0
            .get(&key)
            .map(|rule| rule.as_ref().map_err(|&reason| reason))
    }
}

/// A link's address as a rewrite is handed it: written whole, with any
/// `protocol://` prefix, and read by the one splitter a link's own is.
#[derive(PartialEq)]
struct Address {
    protocol: Option<String>,
    target: String,
}

impl Address {
    fn of(written: &str) -> Self {
        let (protocol, target) = split_protocol(written);
        Address { protocol, target }
    }

    /// The source byte `link`'s token begins at, the source bytes its stem
    /// stands at, and `link`'s token with this address's target written over
    /// them ([`respelled`]), or why the link cannot carry it. A link with no
    /// place in the source has no bytes to write over, whatever the target. A
    /// rewrite keeps its protocol, except for a `vault://` address rewritten
    /// to the `/` form by its repair.
    fn respell(&self, link: &Link) -> Result<(usize, Range<usize>, String, String), RewriteSkip> {
        let at = link.span.ok_or(RewriteSkip::Unplaced)?.byte_offset;
        let unvault = link.protocol.as_deref() == Some("vault")
            && self.protocol.is_none()
            && self.target.starts_with('/')
            && !self.target.starts_with("//");
        if link.protocol != self.protocol && !unvault {
            return Err(RewriteSkip::Unrepresentable);
        }
        let target = if link.family == LinkFamily::Markdown {
            let stem = link
                .stem_range
                .as_ref()
                .ok_or(RewriteSkip::LinkNotRewritable)?;
            let start = stem.start.saturating_sub(
                link.protocol
                    .as_ref()
                    .map_or(0, |protocol| protocol.len() + 3),
            );
            let angle = link.raw[..start].ends_with('<');
            crate::link::markdown_destination(&self.target, angle)
        } else {
            self.target.clone()
        };
        let token = respelled(link, &target)?;
        let mut stem = link
            .stem_range
            .clone()
            .expect("a link respelled names its stem");
        let token = if unvault {
            stem.start = stem
                .start
                .checked_sub("vault://".len())
                .ok_or(RewriteSkip::Unrepresentable)?;
            let mut token = token;
            token.replace_range(stem.start..stem.start + "vault://".len(), "");
            token
        } else {
            token
        };
        Ok((at, at + stem.start..at + stem.end, token, target))
    }
}

/// What the index derives from one document — its links of both families,
/// its headings and its tags from both sources — and the code ranges that
/// decide which bytes can be any of them, each placed by the bytes it stands
/// at in the source. A rewrite is proven by comparing two of these, one fact
/// once.
///
/// A position is a byte offset alone: a rewrite writes no line break and
/// removes none, so where a fact's line and column land follows from where
/// its byte does. Three derived facts are read through others rather than
/// compared again:
///
/// - A heading's slug is the heading texts' own function, in order.
/// - The frontmatter's value. A frontmatter link is placed only where its
///   string reads as exactly the bytes it is written with, so a rewritten
///   string that read as anything else — or a block that stopped reading, or
///   a structure that changed around the string — loses the place of the
///   link the rewrite placed there, or the link. A link with no place is
///   compared by what it reads as and where it stands among the links.
/// - Block ids. A definition is the last word on its line outside code, and
///   a stem is never the last bytes on its line, since `]]` or `)` follows
///   it, so a rewrite changes a definition only by changing what is code.
#[derive(Debug, Clone, PartialEq)]
struct Reading {
    links: Vec<LinkReading>,
    headings: Vec<HeadingReading>,
    /// Frontmatter tags first, then body ones, as the index orders them; a
    /// frontmatter tag whose entry names no bytes has no position.
    tags: Vec<(String, Option<usize>)>,
    code: Vec<Range<usize>>,
}

/// A link as the index reads it, at the bytes its token spans where it has
/// a place in the source.
#[derive(Debug, Clone, PartialEq)]
struct LinkReading {
    family: LinkFamily,
    embed: bool,
    protocol: Option<String>,
    target: String,
    title: Option<String>,
    anchor: Option<String>,
    block_ref: Option<String>,
    at: Option<Range<usize>>,
}

/// A heading as the index reads it: where its construct begins and ends.
#[derive(Debug, Clone, PartialEq)]
struct HeadingReading {
    level: u8,
    text: String,
    at: Range<usize>,
    inside_container: bool,
}

impl Reading {
    fn of(document: &Document<'_>) -> Self {
        let scan = document.scan_body();
        let body = document.body_start();
        let links = document
            .frontmatter_wikilinks()
            .into_iter()
            .map(|link| LinkReading::of(link, 0))
            .chain(
                scan.links()
                    .into_iter()
                    .map(|link| LinkReading::of(link, body)),
            )
            .collect();
        let headings = scan
            .headings()
            .iter()
            .map(|heading| HeadingReading {
                level: heading.level,
                text: heading.text.clone(),
                at: body + heading.span.byte_offset..body + heading.body_offset,
                inside_container: heading.inside_container,
            })
            .collect();
        let tags = document
            .frontmatter_tags()
            .into_iter()
            .map(|tag| (tag.name, tag.span.map(|span| span.byte_offset)))
            .chain(
                scan.tags()
                    .into_iter()
                    .map(|tag| (tag.name, tag.span.map(|span| body + span.byte_offset))),
            )
            .collect();
        let code = scan
            .code_ranges()
            .iter()
            .map(|range| body + range.start..body + range.end)
            .collect();
        Reading {
            links,
            headings,
            tags,
            code,
        }
    }

    /// What this reading becomes under `respelling`: every fact where its
    /// bytes moved to, each respelled link's target or anchor reading its own
    /// `to` as its family reads that spelling, and each heading or
    /// link title holding a respelled wikilink with that link's token
    /// respelled ([`Respelling::carried`]). `None` where such a text does not
    /// hold the wikilink as written, so what it should read as is unknown.
    fn respelled(&self, respelling: &Respelling<'_>) -> Option<Reading> {
        let moved = |at: &Range<usize>| respelling.moved(at.start)..respelling.moved(at.end);
        let links = self
            .links
            .iter()
            .map(|link| {
                // A link with no place holds no respelled stem, in its title
                // or as itself, and reads as it did.
                let Some(at) = &link.at else {
                    return Some(link.clone());
                };
                let except = Some((link.family, at.start));
                let title = match &link.title {
                    Some(title) => Some(respelling.carried(title, at, except)?),
                    None => None,
                };
                let target = respelling.target_of(link.family, at.start);
                Some(LinkReading {
                    protocol: if target.is_some_and(|(_, unvault)| unvault) {
                        None
                    } else {
                        link.protocol.clone()
                    },
                    target: target
                        .map_or(link.target.as_str(), |(target, _)| target)
                        .to_string(),
                    anchor: respelling
                        .anchor_of(link.family, at.start)
                        .map(|to| match link.family {
                            LinkFamily::Markdown => crate::link::decoded(to),
                            LinkFamily::Wikilink => to.to_string(),
                        })
                        .or_else(|| link.anchor.clone()),
                    title,
                    at: Some(moved(at)),
                    ..link.clone()
                })
            })
            .collect::<Option<_>>()?;
        let headings = self
            .headings
            .iter()
            .map(|heading| {
                Some(HeadingReading {
                    text: respelling.carried(&heading.text, &heading.at, None)?,
                    at: moved(&heading.at),
                    ..*heading
                })
            })
            .collect::<Option<_>>()?;
        Some(Reading {
            links,
            headings,
            tags: self
                .tags
                .iter()
                .map(|(name, at)| (name.clone(), at.map(|at| respelling.moved(at))))
                .collect(),
            code: self.code.iter().map(moved).collect(),
        })
    }
}

impl LinkReading {
    /// `link` as read, its token placed `base` bytes further into the source.
    fn of(link: Link, base: usize) -> Self {
        let at = link.range().map(|at| base + at.start..base + at.end);
        LinkReading {
            family: link.family,
            embed: link.embed,
            protocol: link.protocol,
            target: link.target,
            title: link.title,
            anchor: link.anchor,
            block_ref: link.block_ref,
            at,
        }
    }
}

/// The links a set of edits respells, in document order: exactly what the
/// edits replace, so where every other byte moves to follows.
///
/// A proof asks it, for each fact of the document, which link it is, where
/// its bytes moved and which respelled links its text holds, so each answer
/// is a lookup rather than a pass over the stems: by the link's name, by a
/// search of the stems in order, and by a search of them ordered by where
/// their tokens begin. Every index is read through an accessor that counts
/// each entry it reads ([`counted`]), so a pass over one counts every entry.
struct Respelling<'t> {
    stems: counted::List<RespelledStem<'t>>,
    /// Each stem's place in `stems`, by the family and token start naming its
    /// link.
    named: counted::Map<(LinkFamily, usize), usize>,
    /// The bytes the first `k` stems write and the bytes they replace, at
    /// `k`: so where a byte moves is one search away.
    written: counted::List<(usize, usize)>,
    /// The places in `stems`, ordered by the byte each token begins at and
    /// then by place.
    by_token: counted::List<usize>,
}

/// One link a respelling rewrites: its family and the byte its token begins
/// at, which name it; the source bytes its stem stands at and the target
/// written over them; and the text a heading or link title holding it reads
/// it as, before and after ([`Respelling::carried`]).
struct RespelledStem<'t> {
    family: LinkFamily,
    at: usize,
    stem: Range<usize>,
    to: &'t str,
    anchor: Option<&'t str>,
    unvault: bool,
    read_as: Option<(Cow<'t, str>, Cow<'t, str>)>,
}

impl<'t> Respelling<'t> {
    /// The links `edits` respell, each to its own edit's target, each read
    /// as a heading or title holding it reads it where `markdown_starts` are
    /// the bytes the document's Markdown links begin at. The edits are in
    /// document order and do not overlap.
    fn of(edits: &[&'t Edit], markdown_starts: &counted::Set<usize>) -> Self {
        let stems: Vec<RespelledStem<'t>> = edits
            .iter()
            .map(|&edit| RespelledStem {
                family: edit.link.family,
                at: edit.at,
                stem: edit.range.clone(),
                to: &edit.to,
                anchor: edit.anchor.as_deref(),
                unvault: edit.unvault,
                read_as: Self::read_as(&edit.link, &edit.token, markdown_starts.contains(&edit.at)),
            })
            .collect();
        let mut named = HashMap::with_capacity(stems.len());
        let mut written = Vec::with_capacity(stems.len() + 1);
        written.push((0, 0));
        for (place, stem) in stems.iter().enumerate() {
            named.insert((stem.family, stem.at), place);
            let (grown, shrunk) = written[place];
            written.push((grown + stem.to.len(), shrunk + stem.stem.len()));
        }
        let mut by_token: Vec<usize> = (0..stems.len()).collect();
        by_token.sort_by_key(|&place| (stems[place].at, place));
        Respelling {
            stems: counted::List::new(stems),
            named: counted::Map::new(named),
            written: counted::List::new(written),
            by_token: counted::List::new(by_token),
        }
    }

    /// What a heading or link title holding `link` reads it as, before and
    /// once respelled to the token `new`.
    ///
    /// Such a text is flattened: a Markdown link reads as its bracket text
    /// alone, so its destination — the only bytes a rewrite changes — never
    /// stands in it, and respelling one changes no text (`None`). A wikilink
    /// reads as its token, except where it is the bracket text of a Markdown
    /// link beginning at the same byte — `[[a]](b)`, `shares_brackets` — and
    /// the two share the outer brackets: the text holds the token inside
    /// them, `[a]`. An embed shares them the same way with an image
    /// beginning at its `!` — `![[a]](b)` — and reads as `[a]` too. The parse
    /// resolves the escape of a `\|`, so the text holds a plain bar there.
    fn read_as(
        link: &'t Link,
        new: &'t str,
        shares_brackets: bool,
    ) -> Option<(Cow<'t, str>, Cow<'t, str>)> {
        fn flattened(token: &str) -> Cow<'_, str> {
            if token.contains("\\|") {
                Cow::Owned(token.replace("\\|", "|"))
            } else {
                Cow::Borrowed(token)
            }
        }
        if link.family == LinkFamily::Markdown {
            return None;
        }
        if !shares_brackets {
            return Some((flattened(&link.raw), flattened(new)));
        }
        // The outer brackets the two share are the Markdown construct's own:
        // an embed's `!` precedes them (the image `![[a]](b)` begins at the
        // embed's `!`), so it is stripped with the bracket it opens.
        fn inside(token: &str) -> Option<&str> {
            let opened = token.strip_prefix('!').unwrap_or(token);
            opened.get(1..opened.len().checked_sub(1)?)
        }
        Some((flattened(inside(&link.raw)?), flattened(inside(new)?)))
    }

    /// The target the link of `family` whose token begins at `at` is
    /// respelled to, where this respelling rewrites it.
    fn target_of(&self, family: LinkFamily, at: usize) -> Option<(&'t str, bool)> {
        let place = *self.named.get(&(family, at))?;
        let stem = self.stems.get(place);
        stem.anchor.is_none().then_some((stem.to, stem.unvault))
    }

    /// The heading anchor this respelling writes on the named link.
    fn anchor_of(&self, family: LinkFamily, at: usize) -> Option<&'t str> {
        let place = *self.named.get(&(family, at))?;
        let stem = self.stems.get(place);
        stem.anchor
    }

    /// Where the source byte at `at` stands once every stem ending at or
    /// before it is written as its target. The stems do not overlap, so
    /// their ends ascend in document order.
    fn moved(&self, at: usize) -> usize {
        let ended = self
            .stems
            .partition_point(|respelled| respelled.stem.end <= at);
        let &(grown, shrunk) = self.written.get(ended);
        at + grown - shrunk
    }

    /// `text`, the text of a fact whose bytes span `range`, as it reads once
    /// every respelled link other than `except` beginning inside `range` is
    /// rewritten: what the text reads each such link as replaced by what it
    /// reads it as respelled ([`Respelling::read_as`]), in document order,
    /// each found after the one before. A respelled Markdown link leaves the
    /// text as it was; the read-back of the links themselves is what proves
    /// its new destination still reads as one.
    ///
    /// `None` where `text` does not hold a wikilink as it should read — the
    /// link holding markup the text flattens, say — so the proof cannot say
    /// what the text reads as and fails rather than guess. A literal copy of
    /// it earlier in the text, in a code span say, is found first, and the
    /// proof fails then too: conservative, never wrong.
    fn carried(
        &self,
        text: &str,
        range: &Range<usize>,
        except: Option<(LinkFamily, usize)>,
    ) -> Option<String> {
        let begins_before = |bound: usize| {
            self.by_token
                .partition_point(|&place| self.stems.get(place).at < bound)
        };
        let mut inside: Vec<usize> = (begins_before(range.start)..begins_before(range.end))
            .map(|order| *self.by_token.get(order))
            .filter(|&place| {
                let stem = self.stems.get(place);
                except != Some((stem.family, stem.at))
            })
            .collect();
        inside.sort_unstable();
        let mut expected = String::with_capacity(text.len());
        let mut rest = text;
        for place in inside {
            let Some((old, new)) = &self.stems.get(place).read_as else {
                continue;
            };
            let found = rest.find(old.as_ref())?;
            expected.push_str(&rest[..found]);
            expected.push_str(new);
            rest = &rest[found + old.len()..];
        }
        expected.push_str(rest);
        Some(expected)
    }
}

/// The collections a proof's lookups read, each behind accessors that count
/// every entry they read (`tests::ENTRIES_READ`) and offer no length and no
/// iteration: a pass over one of them counts every entry it visits, so the
/// proof's cost bar sees it. A copy taken out of one is not counted, and is
/// diff review's to catch.
mod counted {
    use std::collections::{HashMap, HashSet};
    use std::hash::Hash;

    /// A list read by place or by a search of its order.
    pub(super) struct List<T>(Vec<T>);

    impl<T> List<T> {
        pub(super) fn new(entries: Vec<T>) -> Self {
            List(entries)
        }

        /// The entry at `place`.
        pub(super) fn get(&self, place: usize) -> &T {
            count();
            &self.0[place]
        }

        /// How many entries lead the list holding `before`, which holds of
        /// a leading run of them and of none after it.
        pub(super) fn partition_point(&self, mut before: impl FnMut(&T) -> bool) -> usize {
            self.0.partition_point(|entry| {
                count();
                before(entry)
            })
        }
    }

    /// A map read by key.
    pub(super) struct Map<K, V>(HashMap<K, V>);

    impl<K: Eq + Hash, V> Map<K, V> {
        pub(super) fn new(entries: HashMap<K, V>) -> Self {
            Map(entries)
        }

        pub(super) fn get(&self, key: &K) -> Option<&V> {
            count();
            self.0.get(key)
        }
    }

    /// A set read by membership.
    pub(super) struct Set<T>(HashSet<T>);

    impl<T: Eq + Hash> Set<T> {
        pub(super) fn new(entries: HashSet<T>) -> Self {
            Set(entries)
        }

        pub(super) fn contains(&self, entry: &T) -> bool {
            count();
            self.0.contains(entry)
        }
    }

    fn count() {
        #[cfg(test)]
        super::tests::ENTRIES_READ.with(|reads| reads.set(reads.get() + 1));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        /// Entries of a respelling's indexes the proofs on this thread read
        /// ([`counted`]).
        pub(super) static ENTRIES_READ: Cell<usize> = const { Cell::new(0) };
        /// Whole-document reads the proofs on this thread spent
        /// ([`Proof::read_back`]).
        pub(super) static PROOF_READS: Cell<usize> = const { Cell::new(0) };
    }

    /// What `rewrites` make of `source`, the index entries its proof read,
    /// and the whole-document reads it spent.
    fn counted(
        source: &str,
        rewrites: &[AddressRewrite],
    ) -> (Result<RewrittenLinks, RewriteUnproven>, usize, usize) {
        ENTRIES_READ.with(|reads| reads.set(0));
        PROOF_READS.with(|reads| reads.set(0));
        let rewritten = Document::parse(source).rewrite_links(rewrites);
        (
            rewritten,
            ENTRIES_READ.with(Cell::get),
            PROOF_READS.with(Cell::get),
        )
    }

    fn wikilink(from: &str, to: &str) -> AddressRewrite {
        AddressRewrite::new(LinkFamily::Wikilink, from, to)
    }

    /// A hub of `entries` entries, each a heading holding a wikilink, a list
    /// item linking a document beside a tag and a code span, and a Markdown
    /// link whose text holds a wikilink; and a rewrite of every link it
    /// holds into `moved/`.
    fn hub(entries: usize) -> (String, Vec<AddressRewrite>) {
        let mut source = String::new();
        let mut rewrites = Vec::new();
        for entry in 0..entries {
            source.push_str(&format!(
                "## See [[h{entry}]]\n\n- [[d{entry}]] #tag{entry} `c{entry}`\n- [about [[t{entry}]]](x{entry}.md)\n\n"
            ));
            for stem in ["h", "d", "t"] {
                rewrites.push(wikilink(
                    &format!("{stem}{entry}"),
                    &format!("moved/{stem}{entry}"),
                ));
            }
            rewrites.push(AddressRewrite::new(
                LinkFamily::Markdown,
                format!("x{entry}.md"),
                format!("moved/x{entry}.md"),
            ));
        }
        (source, rewrites)
    }

    /// **A hub's read-back reads its respelling's indexes in time linear in
    /// its rewrites, up to a search's logarithmic factor**: every link,
    /// heading, tag and code span is placed, named and carried by a lookup,
    /// so doubling the hub's entries doubles the index entries read, give or
    /// take a search's one more step — where a pass over every stem per fact
    /// quadruples them.
    #[test]
    fn a_hubs_read_back_reads_its_stems_near_linearly_in_its_rewrites() {
        let entries_read = |entries| {
            let (source, rewrites) = hub(entries);
            let (rewritten, read, reads) = counted(&source, &rewrites);
            let rewritten = rewritten.expect("a batch reading back is proven");
            assert!(rewritten.skipped.is_empty(), "{:?}", rewritten.skipped);
            assert_eq!(rewritten.rewritten, rewrites.len());
            assert_eq!(reads, 1, "a batch reading back whole is one read");
            read
        };
        let (few, many) = (entries_read(128), entries_read(256));
        assert!(
            many * 10 <= few * 25,
            "doubling a hub's rewrites took the index entries read from {few} to {many}"
        );
    }

    /// A hub of `entries` list items, each linking a document, where the
    /// item at `spoiled` also holds a lone backtick, so a backtick written in
    /// its link's target pairs with it; and a rewrite of every link into
    /// `moved/`, the spoiled one's target holding a backtick.
    fn spoiled_hub(entries: usize, spoiled: usize) -> (String, Vec<AddressRewrite>) {
        spoiled_at(entries, &[spoiled])
    }

    /// [`spoiled_hub`] with every item of `spoiled` spoiled.
    fn spoiled_at(entries: usize, spoiled: &[usize]) -> (String, Vec<AddressRewrite>) {
        let mut source = String::new();
        let mut rewrites = Vec::new();
        for entry in 0..entries {
            if spoiled.contains(&entry) {
                source.push_str(&format!("- [[d{entry}]] and a lone ` tick\n"));
                rewrites.push(wikilink(&format!("d{entry}"), &format!("odd`/d{entry}")));
            } else {
                source.push_str(&format!("- [[d{entry}]]\n"));
                rewrites.push(wikilink(&format!("d{entry}"), &format!("moved/d{entry}")));
            }
        }
        (source, rewrites)
    }

    /// **One edit that does not read back costs a hub reads logarithmic in
    /// its rewrites**, not one per rewrite: the runs either side of it are
    /// found by doubling and halving, every other link is respelled, and the
    /// one is skipped as unrepresentable.
    #[test]
    fn one_edit_not_reading_back_costs_reads_logarithmic_in_the_hubs_rewrites() {
        for entries in [64_usize, 256] {
            let (source, rewrites) = spoiled_hub(entries, entries / 2 + 1);
            let (rewritten, _, reads) = counted(&source, &rewrites);
            let rewritten = rewritten.expect("a proof within its reads");
            assert_eq!(rewritten.rewritten, entries - 1);
            let [skipped] = rewritten.skipped.as_slice() else {
                panic!("one skip: {:?}", rewritten.skipped);
            };
            assert_eq!(skipped.link.target, format!("d{}", entries / 2 + 1));
            assert_eq!(skipped.reason, RewriteSkip::Unrepresentable);
            let bound = 4 * entries.ilog2() as usize + 1;
            assert!(
                reads <= bound,
                "{entries} rewrites with one spoiled took {reads} reads, past {bound}"
            );
        }
    }

    /// The reads `entries` rewrites spend where the items at `spoiled` are
    /// refused, the proof's answer checked: every other link respelled.
    fn reads_refusing(entries: usize, spoiled: &[usize]) -> usize {
        let (source, rewrites) = spoiled_at(entries, spoiled);
        let (rewritten, _, reads) = counted(&source, &rewrites);
        let rewritten = rewritten.expect("a proof within its reads");
        assert_eq!(rewritten.rewritten, entries - spoiled.len());
        assert_eq!(rewritten.skipped.len(), spoiled.len());
        reads
    }

    /// **An edit refused apart from the last costs a few reads plus one per
    /// doubling of the spacing, and one refused beside the last a read or
    /// two**, each bound well under [`REWRITE_PROOF_READS`]: a run's search
    /// tries its first edit alone, then one edit past the last run that
    /// ended in a refusal, so it halves toward the next refusal rather than
    /// doubling up to it first, and a refusal beside the last is found by
    /// the first read.
    #[test]
    fn a_refusal_apart_costs_a_read_per_doubling_of_the_spacing_and_one_beside_the_last_a_read_or_two()
     {
        for (entries, refusals) in [(128_usize, 6_usize), (512, 6)] {
            let spacing = entries / refusals;
            let spoiled: Vec<usize> = (0..refusals)
                .map(|refusal| refusal * spacing + spacing / 2)
                .collect();
            let reads = reads_refusing(entries, &spoiled);
            let bound = refusals * (spacing.ilog2() as usize + 3) + entries.ilog2() as usize + 2;
            assert!(
                bound < REWRITE_PROOF_READS && reads <= bound,
                "{entries} rewrites with {refusals} refused apart took {reads} reads, past {bound}"
            );
        }
        for (entries, pairs) in [(128_usize, 4_usize), (512, 4)] {
            let spacing = entries / pairs;
            let spoiled: Vec<usize> = (0..pairs)
                .flat_map(|pair| {
                    [
                        pair * spacing + spacing / 2,
                        pair * spacing + spacing / 2 + 1,
                    ]
                })
                .collect();
            let reads = reads_refusing(entries, &spoiled);
            let bound = pairs * (spacing.ilog2() as usize + 4) + entries.ilog2() as usize + 2;
            assert!(
                bound < REWRITE_PROOF_READS && reads <= bound,
                "{entries} rewrites with {pairs} adjacent pairs refused took {reads} reads, past {bound}"
            );
        }
    }

    /// One paragraph of `links` wikilinks, each rewritten to a target holding
    /// a backtick: alone, the first reads back, its backtick unpaired; every
    /// later one pairs with a backtick before it.
    fn backticked(links: usize) -> (String, Vec<AddressRewrite>) {
        let source: String = (0..links).map(|link| format!("[[d{link}]] ")).collect();
        let rewrites = (0..links)
            .map(|link| wikilink(&format!("d{link}"), &format!("odd`{link}")))
            .collect();
        (format!("{}\n", source.trim_end()), rewrites)
    }

    /// **A batch whose edits mostly do not read back is searched within
    /// [`REWRITE_PROOF_READS`] reads of the document, and past them rewrites
    /// nothing**: under the bound the first link is respelled and every
    /// other skipped, one read each; past it the rewrite answers
    /// [`RewriteUnproven`], having spent exactly the bound.
    #[test]
    fn a_batch_mostly_not_reading_back_is_searched_within_its_reads_and_past_them_rewrites_nothing()
    {
        let (source, rewrites) = backticked(REWRITE_PROOF_READS - 28);
        let (rewritten, _, reads) = counted(&source, &rewrites);
        let rewritten = rewritten.expect("a proof within its reads");
        assert_eq!(rewritten.rewritten, 1);
        assert_eq!(rewritten.skipped.len(), rewrites.len() - 1);
        assert!(
            rewritten
                .skipped
                .iter()
                .all(|skip| skip.reason == RewriteSkip::Unrepresentable)
        );
        assert!(reads <= REWRITE_PROOF_READS, "{reads}");

        let (source, rewrites) = backticked(REWRITE_PROOF_READS + 8);
        let (rewritten, _, reads) = counted(&source, &rewrites);
        assert_eq!(
            rewritten,
            Err(RewriteUnproven {
                reads: REWRITE_PROOF_READS
            })
        );
        assert_eq!(reads, REWRITE_PROOF_READS);
    }

    /// **Where an edit spoiling a run does not spoil a longer one, the runs
    /// keep what reads back, which can be more than keeping each edit in turn
    /// keeps.** A frontmatter block a byte short of its bound grows past it
    /// with the third link's longer target and shrinks back under it with
    /// the fourth's shorter one. Kept in turn, the third is skipped; the runs
    /// try two links and then four, never three, and keep all four, whose
    /// block fits. The fifth, in the body, pairs a backtick with one beside
    /// it and is skipped either way.
    #[test]
    fn where_a_longer_run_reads_back_than_a_shorter_one_the_runs_keep_the_longer() {
        let long_d = "d".repeat(100);
        let long_c = format!("c{}", "x".repeat(100));
        let rewrites = vec![
            wikilink("a", "a2"),
            wikilink("b", "b2"),
            wikilink("c", &long_c),
            wikilink(&long_d, "d"),
            wikilink("e", "odd`e"),
        ];
        let source = format!(
            "---\nfill: \"{}\"\nup: \"[[a]]\"\nb: \"[[b]]\"\nc: \"[[c]]\"\nd: \"[[{long_d}]]\"\n---\n[[e]] and a lone ` tick\n",
            "f".repeat(16_200)
        );
        let rewritten = Document::parse(&source)
            .rewrite_links(&rewrites)
            .expect("within the reads");
        assert_eq!(rewritten.rewritten, 4);
        let skipped: Vec<(&str, RewriteSkip)> = rewritten
            .skipped
            .iter()
            .map(|skip| (skip.link.target.as_str(), skip.reason))
            .collect();
        assert_eq!(skipped, [("e", RewriteSkip::Unrepresentable)]);
        assert_ne!(rewritten.text, kept_one_at_a_time(&source, &rewrites));
    }

    /// `source` rewritten by `rewrites` keeping each edit in turn where it
    /// reads back alongside the ones kept before it: the rule the runs answer
    /// for, read one edit at a time.
    fn kept_one_at_a_time(source: &str, rewrites: &[AddressRewrite]) -> String {
        let document = Document::parse(source);
        let rules = Rules::of(rewrites);
        let mut skipped = Skips::default();
        let mut edits = Vec::new();
        let frontmatter = document
            .frontmatter_wikilinks()
            .into_iter()
            .map(|link| (link, true));
        let body = document.links().into_iter().map(|link| (link, false));
        for (ordinal, (link, in_frontmatter)) in frontmatter.chain(body).enumerate() {
            let Some(Ok(to)) = rules.for_link(&link) else {
                continue;
            };
            if let Ok((at, range, token, target)) = to.respell(&link) {
                edits.push(Edit {
                    ordinal,
                    anchor: None,
                    unvault: false,
                    at,
                    range,
                    to: target,
                    token,
                    link,
                    in_frontmatter,
                });
            }
        }
        let edits = disjoint(edits, &mut skipped);
        let mut proof = Proof::of(&document);
        let mut kept: Vec<&Edit> = Vec::new();
        for edit in &edits {
            kept.push(edit);
            if proof.read_back(&kept).expect("within the reads").is_none() {
                kept.pop();
            }
        }
        document.spliced(kept.into_iter())
    }

    /// **The runs keep what keeping each edit in turn keeps** wherever an
    /// edit spoiling a run spoils every longer one, as here: backticks pairing across
    /// links, a lone backtick a single target pairs with, and frontmatter
    /// links whose targets would end their quoted scalars.
    #[test]
    fn the_runs_keep_what_keeping_each_edit_in_turn_keeps() {
        let cases: Vec<(String, Vec<AddressRewrite>)> = vec![
            backticked(9),
            spoiled_hub(40, 0),
            spoiled_hub(40, 17),
            spoiled_hub(40, 39),
            (
                "---\nup: \"[[a]]\"\nside: \"[[b]]\"\nnext: '[[c]]'\n---\n[[a]] `x [[b]] and [[c]]\n"
                    .to_string(),
                vec![
                    wikilink("a", "q\"a"),
                    wikilink("b", "b`b"),
                    wikilink("c", "c'c"),
                ],
            ),
            (
                "[[a]] [[b]] [[c]] [[d]] ` [[e]] [[f]]\n".to_string(),
                vec![
                    wikilink("a", "a`"),
                    wikilink("b", "b"),
                    wikilink("c", "`c"),
                    wikilink("d", "d`d"),
                    wikilink("e", "e"),
                    wikilink("f", "f`"),
                ],
            ),
        ];
        for (source, rewrites) in cases {
            let rewritten = Document::parse(&source)
                .rewrite_links(&rewrites)
                .expect("within the reads");
            assert!(!rewritten.skipped.is_empty(), "{source}");
            assert_eq!(
                rewritten.text,
                kept_one_at_a_time(&source, &rewrites),
                "{source}"
            );
        }
    }
}
