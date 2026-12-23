//! The document reader a get is handed: `norn-text`'s one section resolver
//! and its one block reading, over the rows the store holds of one document.
//!
//! **A get reads no vault bytes.** The body and the headings this reader is
//! handed are the snapshot's own rows of the document — the body the store
//! derived, and the headings read out of the document at derivation — so a
//! section or a block is cut from the text the snapshot holds, at the instant
//! the snapshot was established, whatever the file on disk holds by then. The
//! store hands the reader each byte offset as a position in that body, the
//! stored whole-file position less where the body begins. The reader converts
//! the stored headings back to the `norn-text` headings they were derived
//! from, and answers what `norn_text::resolve_section` and
//! `BodyScan::block_extent` answer over that body.

use std::ops::Range;

use norn_store::{DocumentText, HeadingFact, NamedSection, SectionAt};
use norn_text::{
    BodyScan, Duplicates, Heading, SectionAddress, SectionError, SectionSpan, SourceSpan,
};

/// `norn-text`'s reading of a document's text, as a get reads it.
pub(crate) struct TextLayer;

impl DocumentText for TextLayer {
    /// At most five linear passes over `headings`: one converting each stored heading
    /// to the `norn-text` heading it was derived from, and the at most four
    /// `norn_text::resolve_section` makes over those.
    fn section(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        anchor: &str,
    ) -> Option<SectionAt> {
        let headings = text_headings(headings, body_offset);
        let span =
            norn_text::resolve_section(&headings, body, SectionAddress::first(anchor)).ok()?;
        Some(section_at(span))
    }

    /// One pass over `headings` converting each, then the at most four
    /// `norn_text::resolve_section` makes over those for each name.
    fn sections(
        &self,
        headings: &[HeadingFact],
        body: &str,
        body_offset: usize,
        names: &[String],
    ) -> Vec<NamedSection> {
        let headings = text_headings(headings, body_offset);
        names
            .iter()
            .map(|name| {
                let address = SectionAddress {
                    heading: name,
                    duplicates: Duplicates::Refuse,
                };
                match norn_text::resolve_section(&headings, body, address) {
                    Ok(span) => NamedSection::One(section_at(span)),
                    Err(SectionError::HeadingAmbiguous { count, .. }) => {
                        NamedSection::Ambiguous { total: count }
                    }
                    Err(
                        SectionError::HeadingNotFound { .. }
                        | SectionError::OccurrenceOutOfRange { .. },
                    ) => NamedSection::Missing,
                }
            })
            .collect()
    }

    fn blocks(&self, body: &str, body_offset: usize, markers: &[u64]) -> Vec<Range<usize>> {
        let scan = BodyScan::new(body);
        markers
            .iter()
            .map(|marker| scan.block_extent(in_body(*marker, body_offset)))
            .collect()
    }
}

/// The heading a resolved span opened and the bytes below it that it owns.
fn section_at(span: SectionSpan) -> SectionAt {
    SectionAt {
        heading: span.heading,
        body: span.body_start..span.end,
    }
}

/// The `norn-text` headings the stored headings were derived from.
fn text_headings(headings: &[HeadingFact], body_offset: usize) -> Vec<Heading> {
    headings
        .iter()
        .map(|heading| text_heading(heading, body_offset))
        .collect()
}

/// The `norn-text` heading a stored heading was derived from, its offsets
/// into the body that begins at `body_offset` in the document. The line and
/// the column stay the stored ones, positions in the whole file, which the
/// resolver does not read.
fn text_heading(heading: &HeadingFact, body_offset: usize) -> Heading {
    Heading {
        level: heading.level,
        text: heading.text.clone(),
        slug: heading.slug.clone(),
        span: SourceSpan {
            line: offset(heading.span.line),
            column: offset(heading.span.column),
            byte_offset: in_body(heading.span.byte_offset, body_offset),
        },
        body_offset: in_body(heading.body_offset, body_offset),
        inside_container: heading.inside_container,
    }
}

/// A stored whole-file byte offset as a position in the body that begins at
/// `body_offset`. The store hands this reader only byte offsets that are
/// positions in that body, so the subtraction never underflows.
fn in_body(stored: u64, body_offset: usize) -> usize {
    offset(stored).saturating_sub(body_offset)
}

/// A stored position as a `usize`. A line or a column past the address space
/// saturates, and the resolver reads neither to cut a body.
fn offset(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}
