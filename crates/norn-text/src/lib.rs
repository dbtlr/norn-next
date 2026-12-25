#![forbid(unsafe_code)]
//! The syntax of a vault document, and never its semantics.
//!
//! This crate answers *what does this document say* — where its frontmatter
//! block is, what its fields are worth, where its headings and sections start,
//! which link and `#tag` tokens it carries — and it never answers *what does
//! that mean* or *is it right*. It knows nothing about vaults, schemas, caches
//! or configuration, links nothing else in the workspace, and reaches no
//! filesystem: pure functions over strings, in and out.
//!
//! It is also the workspace's one document grammar. A second reading of
//! document text anywhere else is a defect, because two readings of the same
//! bytes drift and the drift is invisible until it corrupts something.
//!
//! # The fidelity boundary
//!
//! **Bytes outside the edited construct do not move.** That is the invariant
//! this crate exists to hold, and it is exact rather than aspirational:
//!
//! - Comments survive an edit — a standalone comment is the document's, not
//!   the field's it happens to sit above, so removing that field leaves it
//!   standing.
//! - Blank structure survives. The blank lines separating fields, and the ones
//!   separating a heading from its body, are separators rather than content,
//!   and an edit addressed at what they separate leaves them alone.
//! - The line terminator survives. A CRLF document stays CRLF, including in
//!   the lines an edit synthesizes.
//! - Key order survives. Fields are never reordered, and a new one is appended
//!   rather than sorted in.
//! - Untouched values keep their quoting and their block style, byte for byte.
//!
//! **The edited construct itself renders minimally.** It is emitted at the
//! least-quoted style its origin permits, and escalates only as far as the
//! context-aware round-trip requires — see [`RenderError`] — except that a
//! string the YAML 1.2 core schema reads as a number is always quoted. An
//! explicit quote style is a floor and is never weakened.
//!
//! **Where the construct ends is where the boundary is.** A scalar set
//! replaces the value's bytes, so a comment sharing that line survives. A push
//! or a pop on a block list whose items each re-read alone splices or deletes
//! only the lines of the items it adds or removes, so a comment on any other
//! line survives. A list set over a list edits the items it changes the same
//! way, in a block or a flow list, and a comment beside an item it replaces by
//! a scalar survives too. A rename replaces the key's bytes alone. Every other
//! set replaces the field's whole entry, and a comment written *inside* that
//! entry, **including one trailing it on the same line**, sits in the bytes the
//! replacement writes over; so the edit refuses rather than drop it. One
//! caller can ask otherwise: a document writing its lists whole
//! ([`Document::writing_lists_whole`]) gives the bytes an earlier plan
//! recorded, comments replaced with the list. Every `#` in the bytes given up
//! is judged, whatever precedes it: it is a comment exactly when truncating
//! its text, up to the next line break the reader recognises, leaves the block
//! reading as the same value. So no comment the reader sees escapes the check, and a `#`
//! inside a quoted scalar, on a block scalar's content line or in a URL's
//! fragment is content and refuses nothing; a bare `#` is judged by writing
//! past it instead, so `C#` is content too. Bytes holding more `#`s than are
//! worth re-reading the block for are taken to carry a comment. A comment
//! on its own line between two entries belongs to neither and always survives.
//!
//! **What cannot be proven is refused.** Every emitted scalar is re-parsed in
//! the lexical context it will live in and compared against the value it came
//! from, and every edit re-reads the document it produced before returning it.
//! An edit that cannot be shown to have done what was asked returns an error
//! and no bytes. Refusing costs an edit; a wrong span costs a document.
//!
//! # The value model
//!
//! A frontmatter value is one of seven shapes — null, bool, int, float,
//! string, sequence, string-keyed map — and the parse boundary strips
//! everything outside them once, loudly, as diagnostics. See [`Value`] for
//! what is stripped and why.
//!
//! The *model* is dialect-free: no shape in it is a YAML shape, and no
//! serialization framework appears in any signature here, so the parser behind
//! the seam is replaceable without touching a caller. The *style* vocabulary
//! is not, and does not pretend to be — [`ValueStyle`] and [`ScalarContext`]
//! are YAML's own, because preserving how a value was written is a question
//! about the dialect the document is in, and the round-trip contract this
//! crate holds is YAML's by charter. What that dialect resolves is stated
//! rather than inherited: scalar reads follow the YAML 1.2 core schema, so
//! `publish: no` is the string `no`, and [`Value`] names the rest.
//!
//! # Links, tags and what addresses what
//!
//! Two written forms produce a [`Link`], and one fact shape carries both:
//! `[[…]]` and the inline Markdown link `[title](target)`, whose image form
//! `![alt](target)` is the same family with [`Link::embed`] set, as `![[…]]`
//! is the wikilink's. Whether a written protocol decides what the stem
//! addresses, the fact says through [`Link::resolution`].
//!
//! **Dispatch is protocol-first, form-second.** A recognized `protocol://`
//! prefix shadows the family, because the family says which grammar the author
//! wrote and the protocol says what the address is; a protocol-free target is
//! read by its form, alike in both families: `./` and `../` from
//! the containing document's folder, `/` from the vault root, and anything
//! else as a path suffix. A wikilink
//! `#anchor` is written as heading *text* and a Markdown `#fragment` as a
//! heading *slug* ([`Heading::slug`]), and the one section resolver reads
//! either by all its readings ([`anchor_readings`]). A Markdown fragment is
//! percent-decoded once where the link is parsed, because that family encodes
//! it; everything else is recorded raw on the link, and none of it is matched
//! there.
//!
//! A `protocol://` prefix is recognized, and only recognized: `[[x]]` and
//! `[[vault://x]]` are distinct facts, nothing supplies a default protocol,
//! and no protocol means anything to this crate. What recognizing one does
//! change is what may be rewritten — a rename does not reach inside somebody
//! else's URL.
//!
//! The two grammars are read independently, so **link ranges may overlap and
//! nest across the families**: `[[a]](b)` satisfies both at once and produces
//! two facts sharing bytes. Deciding which one an author meant is semantics,
//! and [`BodyScan::links`] instead contracts a total order so the same link is
//! the same row twice.
//!
//! [`Tag`] is its own fact kind rather than a link — one grammar, read from
//! body tokens and from the frontmatter `tags` field.
//!
//! Frontmatter string values are scanned for exactly one thing: `[[…]]`
//! tokens. A `[title](target)` string in a property is inert text and a
//! `#tag` inside some other value is text in a string.
//! [`Document::frontmatter_wikilinks`] is that surface, reporting every token
//! any string the value holds carries, placed where the source names its
//! bytes and with no span where it cannot, and [`Document::frontmatter_tags`]
//! is the tag half, which reads a block whose field split was refused from
//! its parsed `tags` entry, every tag with no span.
//!
//! # Code is opaque
//!
//! Fenced code blocks, indented code blocks and inline code spans are a
//! different document. No heading, link, tag or block id may be recognized
//! inside one. See [`BodyScan`], which is also the single CommonMark pass
//! every body-level answer comes from, and which documents the forms that are
//! recognized and deliberately produce no fact.
//!
//! # Where to start
//!
//! - [`Document`] — read a document, then edit a field, a list field, a
//!   section or the body, or rewrite its links from their addresses to new
//!   ones in one pass ([`Document::rewrite_links`]).
//! - [`BodyScan`] — headings, sections, links, tags and block ids, in one
//!   pass.
//! - [`render_document`] — write a whole document from scratch.
//! - [`opens_frontmatter`] — whether text at a document's head would be read
//!   as opening a frontmatter block.

mod body;
mod diagnostic;
mod document;
mod frontmatter;
mod heading;
mod line_ending;
mod link;
mod rewrite;
mod section;
mod span;
mod tag;
mod value;

pub use body::BodyScan;
pub use diagnostic::{Diagnostic, DiagnosticCode};
pub use document::{
    Document, EditError, FieldLink, FieldText, SourceScan, TAGS_FIELD, frontmatter_reads_back,
};
pub use frontmatter::{
    BlockRefusal, FRONTMATTER_MAX_BYTES, Field, RenderError, ScalarContext, SplitRefusal,
    ValueStyle, opens_frontmatter, render_document,
};
pub use heading::{Heading, slugify};
pub use line_ending::LineEnding;
pub use link::{
    BlockId, Link, LinkFamily, Resolution, RewriteSkip, decoded as decode_markdown_fragment,
    markdown_destination, parse_wikilinks_in_text, wikilink_target_is_representable,
};
pub use rewrite::{
    AddressRewrite, AnchorRewrite, REWRITE_PROOF_READS, RewriteUnproven, RewrittenLinks,
    RewrittenText, SkippedLink, TagRewrite,
};
pub use section::{
    AnchorReadings, Duplicates, SectionAddress, SectionError, SectionSpan, anchor_readings,
    heading_reading, resolve_section,
};
pub use span::SourceSpan;
pub use tag::Tag;
pub use value::{Mapping, Value};
