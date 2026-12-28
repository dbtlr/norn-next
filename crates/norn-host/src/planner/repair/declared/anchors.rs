//! Closest-heading suggestions, composed after the batch's routes settle.

use super::names::{self, NameFix};
use super::{Composed, Reckoned, Respellable, respells, skip};
use crate::planner::repair::Reading;
use norn_store::similarity;
use norn_wire::{AuthorCondition, Confidence, ContentHash, FindingKind, OperationKind, SkipReason};

/// The fixed score wording of a closest-heading suggestion.
fn score_note(heading: &str, score: similarity::Score) -> String {
    format!(
        "closest heading `{heading}` scores {score} by trigram Jaccard, cutoff {}",
        similarity::CUTOFF
    )
}

/// Compose anchor fixes last, using the selected link's original spelling
/// and the target's heading projection; no target body is loaded. One a
/// respelled link of `respellable` would break a rule with is skipped
/// ([`respells::vetoed`]).
pub(super) fn fixes<R: Reading>(
    reckoned: &Reckoned<'_>,
    composed: &mut Composed,
    vault: &R,
    tagged: &std::collections::BTreeSet<norn_wire::DocumentPath>,
    respellable: Option<&Respellable>,
) -> Result<(), R::Error> {
    let document = &reckoned.document;
    if !reckoned.rows.iter().any(|row| {
        row.kind == FindingKind::MissingHeading && super::has_fix(row, document.repairing)
    }) {
        return Ok(());
    }
    // A holder whose bytes no longer decode holds no link to rewrite, so its
    // missing-heading rows keep their plain skip.
    let Ok(source) = crate::derivation::document_source(&reckoned.start.bytes) else {
        return Ok(());
    };
    let original = norn_text::Document::parse(source);
    let mut links = std::collections::HashMap::new();
    for link in original
        .frontmatter_wikilinks()
        .into_iter()
        .chain(original.links())
    {
        let address = match &link.protocol {
            Some(protocol) => format!("{protocol}://{}", link.target),
            None => link.target.clone(),
        };
        if let Some(anchor) = &link.anchor {
            let key = (
                format!("{address}#{anchor}"),
                link.span.map(|span| span.byte_offset as u64),
            );
            links.entry(key).or_insert(link);
        }
    }
    let mut groups = Vec::new();
    let mut by_link = std::collections::HashMap::new();
    for (at, row) in reckoned.rows.iter().enumerate().filter(|(_, row)| {
        row.kind == FindingKind::MissingHeading && super::has_fix(row, document.repairing)
    }) {
        let Some(link) = row.target.as_ref().and_then(|target| {
            links.get(&(
                target.clone(),
                row.span.as_ref().map(|span| span.byte_offset),
            ))
        }) else {
            continue;
        };
        let Some(anchor) = link.anchor.as_deref() else {
            continue;
        };
        let from = link
            .heading_anchor_range()
            .map(|range| &link.raw[range])
            .unwrap_or(anchor);
        let address = match &link.protocol {
            Some(protocol) => format!("{protocol}://{}", link.target),
            None => link.target.clone(),
        };
        let group = *by_link
            .entry((link.family, address.clone(), from))
            .or_insert_with(|| {
                groups.push((link, address, from, Vec::new()));
                groups.len() - 1
            });
        groups[group].3.push((at, row));
    }
    // One operation rewrites every link of the note written so. An escaped bar can
    // give one of them a heading that the others do not reach, so what each
    // spelling is also read as is gathered once for all groups.
    let mut also_read = std::collections::HashMap::<_, Vec<String>>::new();
    for link in links.values() {
        let mut work = document.repairing.work.get();
        work.links += 1;
        document.repairing.work.set(work);
        let written = link.heading_anchor_range().map(|range| &link.raw[range]);
        let Some(written) = written.or(link.anchor.as_deref()) else {
            continue;
        };
        if let Some(marked) = link.anchor_readings().and_then(|readings| readings.marked) {
            let read = also_read.entry(spelling(link, written)).or_default();
            if !read.contains(&marked) {
                read.push(marked);
            }
        }
    }
    let mut headings = std::collections::HashMap::new();
    let mut fixes = Vec::new();
    for (link, address, from, rows) in groups {
        let (_, row) = rows[0];
        let target = &row.head.candidates()[0].path;
        if tagged.contains(target) {
            continue;
        }
        if !headings.contains_key(target) {
            let held = vault.headings(target)?.map(|held| {
                let mut work = document.repairing.work.get();
                work.headings += held.headings.len() as u64;
                document.repairing.work.set(work);
                let trigrams: Vec<_> = held
                    .headings
                    .iter()
                    .map(|heading| similarity::trigrams(&heading.text))
                    .collect();
                let mut readings = std::collections::HashMap::new();
                for (at, heading) in held.headings.iter().enumerate() {
                    let reading = norn_text::heading_reading(&heading.text);
                    readings.entry(reading).or_insert(at);
                }
                (held, trigrams, readings)
            });
            headings.insert(target.clone(), held);
        }
        let Some((held, trigrams, readings)) = &headings[target] else {
            continue;
        };
        let Some(content_hash) = held.content_hash.as_deref() else {
            for (at, row) in &rows {
                composed.decided[*at] = Some(skip(row, SkipReason::UnreadableTarget));
            }
            continue;
        };
        let reached = also_read
            .get(&spelling(link, from))
            .into_iter()
            .flatten()
            .filter_map(|marked| readings.get(marked))
            .min()
            .map(|&at| &held.headings[at]);
        if let Some(heading) = reached {
            if document.admits(Confidence::Suggested) {
                for (at, row) in &rows {
                    composed.decided[*at] =
                        Some(skip(row, SkipReason::LinkNotRewritable).with_note(format!(
                            "another link in the note is written alike and reaches `{}`",
                            heading.text
                        )));
                }
            }
            continue;
        }
        let query = similarity::trigrams(link.anchor.as_deref().expect("a grouped heading anchor"));
        let mut best = similarity::CUTOFF;
        let mut winners = Vec::new();
        for (heading, trigrams) in held.headings.iter().zip(trigrams) {
            let written = match link.family {
                norn_text::LinkFamily::Wikilink => &heading.text,
                norn_text::LinkFamily::Markdown => &heading.slug,
            };
            if written.is_empty() || written.starts_with('^') {
                continue;
            }
            let score = similarity::jaccard(&query, trigrams);
            if score > best {
                best = score;
                winners.clear();
            }
            if score == best {
                winners.push(heading);
            }
        }
        let Some((heading, rest)) = winners.split_first() else {
            continue;
        };
        let members: Vec<_> = winners.iter().map(|heading| heading.text.clone()).collect();
        let candidates = super::closed_set::derived_candidates(&members);
        if !rest.is_empty() {
            if document.admits(Confidence::Suggested) {
                let note = winners
                    .iter()
                    .take(norn_wire::CANDIDATE_HEAD)
                    .map(|heading| score_note(&heading.text, best))
                    .collect::<Vec<_>>()
                    .join("; ");
                for (at, row) in &rows {
                    composed.decided[*at] = Some(
                        skip(row, SkipReason::Tie)
                            .with_candidates(candidates.clone())
                            .with_note(note.clone()),
                    );
                }
            }
            continue;
        }
        let to = match link.family {
            norn_text::LinkFamily::Wikilink => &heading.text,
            norn_text::LinkFamily::Markdown => &heading.slug,
        };
        let operation = OperationKind::rewrite_anchor(
            composed.state.at.clone(),
            match link.family {
                norn_text::LinkFamily::Wikilink => norn_wire::LinkFamily::Wikilink,
                norn_text::LinkFamily::Markdown => norn_wire::LinkFamily::Markdown,
            },
            address.clone(),
            from,
            to,
        );
        let condition = AuthorCondition::content_hash(
            target.clone(),
            ContentHash::new(format!("sha256:{content_hash}")).expect("an indexed document hash"),
        );
        fixes.push(NameFix {
            operation,
            rows: rows.iter().map(|(at, _)| *at).collect(),
            conditions: vec![condition],
            candidates,
            note: score_note(&heading.text, best),
        });
    }
    names::compose(reckoned, document, composed, fixes, &|state| {
        respells::vetoed(reckoned, document, state, respellable)
    });
    Ok(())
}

/// What makes two links of a note be rewritten together: all of their address, and
/// their anchor as `written`.
fn spelling<'a>(
    link: &'a norn_text::Link,
    written: &'a str,
) -> (norn_text::LinkFamily, Option<&'a str>, &'a str, &'a str) {
    (link.family, link.protocol.as_deref(), &link.target, written)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // Harness scaffolding: a tree and its derived snapshot.
mod tests {
    use crate::clock::OneReading;
    use crate::derivation::Declared;
    use crate::planner::control::SchemaPlace;
    use crate::planner::links::testing::TreeStore;
    use crate::planner::repair::testing::assert_identified;
    use crate::planner::repair::{Over, Planned, Repairing, plan};
    use crate::planner::view::TreeView;
    use norn_wire::{
        AuthorCondition, Candidate, CandidateHead, Confidence, DocumentPath, FindingKind,
        FindingRow, LinkFamily, OperationKind, Severity, SkipReason, SkippedCandidates,
    };

    /// Plan the holder's missing-heading rows over its indexed target.
    fn planned(source: &str, target: &str, threshold: Confidence, own: bool) -> Planned {
        planned_under(source, target, threshold, own, "version: 1\n")
    }

    /// Plan missing headings under the declaration that judges their holder.
    fn planned_under(
        source: &str,
        target: &str,
        threshold: Confidence,
        own: bool,
        schema: &str,
    ) -> Planned {
        planned_with_its_work(source, target, threshold, own, schema).0
    }

    /// [`planned_under`], with the logical work it spent.
    fn planned_with_its_work(
        source: &str,
        target: &str,
        threshold: Confidence,
        own: bool,
        schema: &str,
    ) -> (Planned, crate::evidence::RepairSuggestionsCost) {
        let scratch = norn_testkit::scratch::Scratch::new("repair-closest-heading");
        std::fs::write(scratch.join("holder.md"), source).unwrap();
        if !own {
            std::fs::write(scratch.join("target.md"), target).unwrap();
        }
        let parsed = norn_text::Document::parse(source);
        let headings: Vec<_> = norn_text::Document::parse(target)
            .headings()
            .iter()
            .map(|heading| norn_text::heading_reading(&heading.text))
            .collect();
        let reaches = |link: &norn_text::Link| {
            link.anchor_readings().is_some_and(|readings| {
                headings.contains(&readings.text)
                    || readings
                        .marked
                        .is_some_and(|marked| headings.contains(&marked))
            })
        };
        let rows: Vec<_> = parsed
            .frontmatter_wikilinks()
            .into_iter()
            .chain(parsed.links())
            .filter(|link| !reaches(link))
            .enumerate()
            .map(|(ordinal, link)| {
                let span = link.span.unwrap();
                let address = if own { "" } else { "target" };
                FindingRow::new(
                    ordinal as u64 + 1,
                    FindingKind::MissingHeading,
                    Severity::Warning,
                    DocumentPath::new("holder.md").unwrap(),
                    Some(format!("{address}#{}", link.anchor.as_ref().unwrap())),
                    Some(norn_wire::Span::new(
                        span.line as u64,
                        span.column as u64,
                        span.byte_offset as u64,
                    )),
                    CandidateHead::new(
                        [Candidate::new(
                            DocumentPath::new(if own { "holder.md" } else { "target.md" }).unwrap(),
                            if own { "holder" } else { "target" },
                        )],
                        1,
                    )
                    .unwrap(),
                    None,
                    "a missing heading",
                    1,
                )
            })
            .collect();
        let declared = Declared::pinned(
            norn_config::schema::VaultSchema::parse(schema.as_bytes()).unwrap(),
            "a".repeat(64),
        );
        let clock = || panic!("a heading suggestion reads no clock");
        let one = OneReading::of(&clock);
        let repairing = Repairing {
            work: std::cell::Cell::new(crate::evidence::RepairSuggestionsCost::default()),
            declared: &declared,
            case: norn_wire::CaseFold::Exact,
            clock: &one,
            rule_sets: &[],
            threshold,
        };
        let view =
            TreeView::open(scratch.root(), &Default::default(), &SchemaPlace::default()).unwrap();
        let store = TreeStore::over(scratch.root());
        let index = store.index();
        let planned = plan(
            &rows,
            &std::collections::BTreeMap::new(),
            &repairing,
            &Over {
                view: &view,
                index: &index,
            },
        )
        .unwrap();
        assert_identified(&rows, &planned.skipped);
        (planned, repairing.work.get())
    }

    /// **A link that reaches its heading is never rewritten with one that does
    /// not.** An escaped bar lets `[[target#Drive C:\|a]]` reach `Drive C:\`,
    /// and one operation selects both by what is written.
    #[test]
    fn a_fix_that_would_rewrite_a_healthy_link_is_skipped() {
        let source = "[[target#Drive C:\\|a]]\n\n[[target#Drive C:]]\n";
        let target = "## Drive C:\\\n\n## Drive C: 2\n";
        let planned = planned(source, target, Confidence::Suggested, false);
        assert!(planned.operations.is_empty(), "{:?}", planned.operations);
        assert_eq!(planned.skipped.len(), 1);
        assert_eq!(planned.skipped[0].reason, SkipReason::LinkNotRewritable);
        assert!(
            planned.skipped[0]
                .note
                .as_deref()
                .unwrap()
                .contains(r"`Drive C:\`"),
            "{:?}",
            planned.skipped[0].note
        );
    }

    /// **Each link of a note is looked at once**, however many broken anchors it
    /// holds and however they are written.
    #[test]
    fn many_broken_anchors_look_at_each_link_once() {
        for alike in [false, true] {
            for count in [10, 80] {
                let source: String = (0..count)
                    .map(|at| format!("[[target#Hedaing {}\\|a]]\n\n", if alike { 0 } else { at }))
                    .collect();
                let (planned, work) = planned_with_its_work(
                    &source,
                    "## Heading\n",
                    Confidence::Suggested,
                    false,
                    "version: 1\n",
                );
                assert!(planned.skipped.len() + planned.operations.len() > 0);
                assert_eq!((work.links, work.headings), (count, 1));
            }
        }
    }

    /// Two spellings of one heading share a fix, and a skipped fix still names
    /// each finding's own link.
    #[test]
    fn a_fix_two_links_share_is_skipped_under_each_links_own_text() {
        let planned = planned(
            "[a](tar&#103;et#biograp%2568)\n\n[b](target#biograp%68)\n",
            "# Biography\n",
            Confidence::Suggested,
            false,
        );
        let skipped: Vec<_> = planned
            .skipped
            .iter()
            .map(|skip| (skip.finding, skip.reason, skip.link.as_deref()))
            .collect();
        assert_eq!(
            skipped,
            [
                (1, SkipReason::LinkNotRewritable, Some("target#biograp%68")),
                (2, SkipReason::LinkNotRewritable, Some("target#biograph")),
            ]
        );
    }

    /// Required fields introduced by an anchor edit take precedence over other refusals.
    #[test]
    fn an_anchor_fix_bringing_in_required_fields_skips_with_the_missing_field() {
        let planned = planned_under(
            "---\nsee: '[[target#Important Headinh]]'\n---\n",
            "# Important Heading\n",
            Confidence::Suggested,
            false,
            "version: 1\nrules:\n  linked:\n    match: {frontmatter: {see: '[[target#Important Heading]]'}}\n    required: {status: null}\n",
        );
        assert!(planned.operations.is_empty());
        assert_eq!(
            planned.skipped[0].reason,
            SkipReason::BringsInRequiredFields
        );
        assert_eq!(
            planned.skipped[0]
                .required_fields
                .as_ref()
                .unwrap()
                .fields()[0]
                .field,
            "status"
        );
    }

    /// The closest heading is written across syntaxes, whole-file spans, and self-links,
    /// carrying its score note and condition both when applied and when below threshold.
    #[test]
    fn a_closest_heading_is_written_cited_and_gated_by_threshold() {
        const SCORE_NOTE: &str =
            "closest heading `Important Heading` scores 0.80 by trigram Jaccard, cutoff 0.50";
        const MARKDOWN_SCORE_NOTE: &str =
            "closest heading `Important Heading` scores 0.57 by trigram Jaccard, cutoff 0.50";
        for (source, family, to, own, note) in [
            (
                "[[target#Important Headinh|Shown]]\n",
                LinkFamily::Wikilink,
                "Important Heading",
                false,
                SCORE_NOTE,
            ),
            (
                "[Shown](target#important-headinh)\n",
                LinkFamily::Markdown,
                "important-heading",
                false,
                MARKDOWN_SCORE_NOTE,
            ),
            (
                "# Important Heading\n[[#Important Headinh]]\n",
                LinkFamily::Wikilink,
                "Important Heading",
                true,
                SCORE_NOTE,
            ),
            (
                "---\ntitle: t\n---\n[[target#Important Headinh]]\n",
                LinkFamily::Wikilink,
                "Important Heading",
                false,
                SCORE_NOTE,
            ),
        ] {
            let planned = planned(source, "# Important Heading\n", Confidence::Suggested, own);
            assert!(planned.skipped.is_empty(), "{:?}", planned.skipped);
            assert!(
                matches!(&planned.operations[0].kind, OperationKind::RewriteAnchor { syntax, to: written, address, .. } if *syntax == family && written == to && address == if own { "" } else { "target" })
            );
            assert_eq!(
                planned.citations[0].findings[0].confidence,
                Confidence::Suggested
            );
            assert_eq!(planned.citations[0].findings[0].notes, [note]);
            assert_eq!(planned.operations[0].conditions.len(), 1);
            assert!(
                matches!(&planned.operations[0].conditions[0], AuthorCondition::ContentHash { path, .. } if path.as_str() == if own { "holder.md" } else { "target.md" })
            );
        }

        let below = planned(
            "[[target#Important Headinh]]\n",
            "# Important Heading\n",
            Confidence::DEFAULT_THRESHOLD,
            false,
        );
        assert!(below.operations.is_empty());
        assert_eq!(below.skipped[0].reason, SkipReason::BelowThreshold);
        let proposed = below.skipped[0].proposed.as_ref().unwrap();
        assert!(matches!(proposed.kind, OperationKind::RewriteAnchor { .. }));
        assert_eq!(proposed.conditions.len(), 1);
        assert_eq!(below.skipped[0].note.as_deref(), Some(SCORE_NOTE));
    }

    /// One anchor rewrite cites every identical broken link it respells.
    #[test]
    fn identical_missing_heading_links_share_one_operation_citing_both_findings() {
        let source = "[[target#Important Headinh]]\n[[target#Important Headinh]]\n";
        let fixed = planned(
            source,
            "# Important Heading\n",
            Confidence::Suggested,
            false,
        );
        assert_eq!(fixed.operations.len(), 1);
        assert!(fixed.skipped.is_empty());
        assert_eq!(fixed.citations.len(), 1);
        assert_eq!(
            Some(&fixed.citations[0].operation),
            fixed.operations[0].id.as_ref()
        );
        assert_eq!(
            fixed.citations[0]
                .findings
                .iter()
                .map(|finding| finding.finding)
                .collect::<Vec<_>>(),
            [1, 2],
        );
        let below = planned(
            source,
            "# Important Heading\n",
            Confidence::DEFAULT_THRESHOLD,
            false,
        );
        assert!(below.operations.is_empty());
        assert_eq!(below.skipped.len(), 2);
        assert!(
            below
                .skipped
                .iter()
                .all(|skip| skip.reason == SkipReason::BelowThreshold)
        );
        assert_eq!(below.skipped[0].proposed, below.skipped[1].proposed);
        assert_eq!(below.skipped[0].note, below.skipped[1].note);
    }

    /// Duplicate heading texts tie and empty-slug headings propose nothing.
    #[test]
    fn equally_close_headings_tie_and_empty_slug_headings_are_not_proposed() {
        let tied = planned(
            "[[target#Important Headinh]]\n",
            "# Important Heading\n# Important Heading\n",
            Confidence::Suggested,
            false,
        );
        assert!(tied.operations.is_empty());
        assert_eq!(tied.skipped[0].reason, SkipReason::Tie);
        assert_eq!(
            tied.skipped[0].note.as_deref(),
            Some(
                "closest heading `Important Heading` scores 0.80 by trigram Jaccard, cutoff 0.50; closest heading `Important Heading` scores 0.80 by trigram Jaccard, cutoff 0.50"
            ),
        );
        let Some(SkippedCandidates::Values { head, .. }) = &tied.skipped[0].candidates else {
            panic!("heading candidates");
        };
        assert_eq!(head.total(), 2);

        for threshold in [Confidence::Suggested, Confidence::DEFAULT_THRESHOLD] {
            let empty = planned("[x](target#!!!!)\n", "# !!!\n", threshold, false);
            assert!(
                !empty
                    .operations
                    .iter()
                    .any(|operation| matches!(operation.kind, OperationKind::RewriteAnchor { .. }))
            );
            assert!(empty.skipped.iter().all(|skip| skip.proposed.is_none()));
        }
    }
}
