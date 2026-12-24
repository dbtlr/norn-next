//! The bytes of a list field: where a block list's items are, where its key
//! line takes a value, and whether an entry carries a comment.
//!
//! A push, a pop or a set splices single items rather than rewriting the field,
//! so every byte it does not change — comments, the other items' quoting and
//! layout, the key's spelling — stays. What this module names is only the
//! bytes; the document's re-read after the splice is what proves them.

use std::ops::Range;

use crate::frontmatter::fields::{
    Field, ValueStyle, classify_value, parse_top_level_key, reparse, reparse_admitted,
};
use crate::span::{YAML_BREAKS, split_yaml_lines_inclusive, trim_yaml_line_break};
use crate::value::Value;

/// One item of a block list: the lines it is written on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockItem {
    /// The item's lines, from its `-` line through its last line of content,
    /// terminators included. A comment or blank line inside that run is the
    /// item's; one after it is not.
    pub(crate) lines: Range<usize>,
    /// The bytes before the item's `-`.
    pub(crate) indent: Range<usize>,
}

/// The items of the block-list `field` in `content`, one per parsed item, or
/// `None` where the entry is not a list whose items can be spliced as runs of
/// whole lines.
///
/// Below the key line, every line of the entry must be blank, a comment, a
/// `- item` line at the indent the first item sets, or a line indented past
/// it, which continues the item above; an item may span any number of lines,
/// a map or a nested list written over several included. Each item's lines,
/// re-read alone, must be a list holding exactly the parsed item at its
/// position, and there must be exactly as many items as parsed ones. A line
/// that fits none of these, or a run that does not re-read as its item —
/// one naming an anchor written outside it, a block scalar whose kept blank
/// lines trail it — answers `None`, and the caller does not splice.
pub(crate) fn block_item_lines(
    content: &str,
    field: &Field,
    items: &[Value],
) -> Option<Vec<BlockItem>> {
    let found = located_block_items(content, field)?;
    let proven = found.len() == items.len()
        && found
            .iter()
            .zip(items)
            .all(|(item, value)| reads_as_item(content, item, value));
    proven.then_some(found)
}

/// Whether the lines of `item`, re-read alone, are a list holding exactly
/// `value`.
pub(crate) fn reads_as_item(content: &str, item: &BlockItem, value: &Value) -> bool {
    matches!(reparse(&content[item.lines.clone()]),
        Some(Value::Sequence(read)) if read.len() == 1 && &read[0] == value)
}

/// The items [`block_item_lines`] proposes, by the shape of their lines alone:
/// none is re-read, so a caller proves the ones it edits.
pub(crate) fn located_block_items(content: &str, field: &Field) -> Option<Vec<BlockItem>> {
    if field.style != ValueStyle::BlockSequence {
        return None;
    }
    let mut lines = split_yaml_lines_inclusive(&content[field.line_range.clone()]);
    let mut line_start = field.line_range.start + lines.next()?.len();
    let mut item_indent = None;
    let mut found: Vec<BlockItem> = Vec::new();
    for line in lines {
        let start = line_start;
        line_start += line.len();
        let text = trim_yaml_line_break(line);
        let body = text.trim_start_matches([' ', '\t']);
        if body.is_empty() || body.starts_with('#') {
            continue;
        }
        let indent = text.len() - body.len();
        if item_indent.is_some_and(|column| indent > column) {
            found.last_mut()?.lines.end = line_start;
            continue;
        }
        if item_indent.is_some_and(|column| indent != column) || !opens_item(body) {
            return None;
        }
        item_indent = Some(indent);
        found.push(BlockItem {
            lines: start..line_start,
            indent: start..start + indent,
        });
    }
    Some(found)
}

/// Whether `body` — a line from its first non-blank byte — opens a block-list
/// item: a `-` followed by a space, a tab or the end of the line.
fn opens_item(body: &str) -> bool {
    body.strip_prefix('-')
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// Where the key line starting at `line_start` takes a value when it holds
/// none: the insertion point a stubbed key's value is spliced into, past any
/// trailing space and before any comment. `None` where the line is not a
/// top-level key line or already holds a value.
pub(crate) fn key_line_value_point(content: &str, line_start: usize) -> Option<Range<usize>> {
    let (line, after_colon) = key_line(content, line_start)?;
    match classify_value(line_start, after_colon, &line[after_colon..]) {
        (range, ValueStyle::EmptyValue, _) => range,
        _ => None,
    }
}

/// Whether the entry of `field` carries a comment anywhere: on its key line,
/// inside a multi-line value, or between a block list's items
/// ([`carries_comment`] over the whole entry).
pub(crate) fn entry_carries_comment(content: &str, block: Range<usize>, field: &Field) -> bool {
    carries_comment(content, block, std::slice::from_ref(&field.line_range))
}

/// Whether any of `ranges`, in order and apart, carries a comment. `block` is
/// the range of the frontmatter's YAML in `content`, and holds every one.
///
/// **A `#` is a comment exactly when truncating the text after it leaves the
/// block reading as the same value.** Every `#` in the ranges' bytes is a
/// candidate, whatever stands before it; the block is re-read with the text
/// between that `#` and the next line break deleted — the `#` and the break
/// stay — and compared with the block as written. A bare `#`, with no text
/// before the break, is probed the other way: a character is written after
/// it, so `C#` reads as `C#x` and is content, while a comment written longer
/// still reads as nothing.
///
/// **It cannot miss a comment.** Every comment the reader sees opens with a
/// `#` and runs to a line break, so every comment is a candidate. A line
/// break here is exactly what the reader ends a comment at: libyaml's
/// `IS_BREAKZ` — `\n`, `\r`, NEL (U+0085), LS (U+2028), PS (U+2029), or the
/// end of the input; its reader refuses NUL, the other end it knows, before
/// any scan. Truncating a comment's text leaves a comment, at the same place
/// and ending at the same break, so the block reads unchanged and the
/// candidate is found; a comment written longer likewise. No lexer of this
/// crate's decides anything, so a quote that opens nothing, a `#` with no
/// space before it or an exotic break cannot hide a comment from it.
///
/// **Its errors all refuse.** Truncating content — a `#` inside a quoted or a
/// plain scalar, on a block scalar's content line, in a URL's fragment —
/// loses text, and lengthening it gains some, so the value changes or the
/// block stops parsing and the candidate is content. Where a case cannot be
/// judged that way the answer is yes, and the whole-entry rewrite refuses
/// rather than risk dropping a comment silently:
///
/// - a `#` whose text the reader would discard anyway, such as spaces a
///   quoted scalar folds away at a line break;
/// - more candidates than [`MAX_JUDGED_CANDIDATES`], content `#`s counted
///   too, which bounds what the answer costs to that many re-reads of a block
///   itself bounded by [`FRONTMATTER_MAX_BYTES`](crate::FRONTMATTER_MAX_BYTES);
/// - a block that does not re-read as written at all.
///
/// Every candidate is probed at once first, and a block that still reads
/// the same holds a comment; only otherwise is each judged alone, stopping at
/// the first comment. Ranges with no `#` cost no re-read. A probed block is
/// re-read past the size gate, because a bare `#`'s probe grows it, and the
/// bound that admitted the block says nothing about what its bytes mean.
pub(crate) fn carries_comment(content: &str, block: Range<usize>, ranges: &[Range<usize>]) -> bool {
    let yaml = &content[block.clone()];
    let candidates: Vec<Range<usize>> = ranges
        .iter()
        .flat_map(|range| {
            comment_candidates(yaml, range.start - block.start..range.end - block.start)
        })
        .collect();
    if candidates.is_empty() {
        return false;
    }
    if candidates.len() > MAX_JUDGED_CANDIDATES {
        return true;
    }
    let Some(written) = reparse_admitted(yaml) else {
        return true;
    };
    // Each candidate's probe edit: its text truncated, or, for a bare `#`,
    // `BARE_PROBE` written after it.
    let reads_as_written = |probes: &[Range<usize>]| {
        let mut probed = String::with_capacity(yaml.len() + probes.len());
        let mut kept_from = 0;
        for probe in probes {
            // A later `#` on a line an earlier one truncates is inside that
            // cut, a bare one at its very end included.
            if probe.start <= kept_from {
                continue;
            }
            probed.push_str(&yaml[kept_from..probe.start]);
            if probe.is_empty() {
                probed.push(BARE_PROBE);
            }
            kept_from = probe.end;
        }
        probed.push_str(&yaml[kept_from..]);
        reparse_admitted(&probed).as_ref() == Some(&written)
    };
    reads_as_written(&candidates)
        || candidates
            .iter()
            .any(|candidate| reads_as_written(std::slice::from_ref(candidate)))
}

/// The most comment candidates [`carries_comment`] judges one by one.
/// Bytes holding more are taken to carry a comment, because each judgment
/// is a re-read of the whole block: past this many the cost would grow with
/// the block rather than stay bounded, and a refused rewrite costs less than
/// a dropped comment.
pub(crate) const MAX_JUDGED_CANDIDATES: usize = 32;

/// What a bare `#` is probed with: written after it, it adds text to a
/// comment, which still reads as nothing, or to content, which then reads as
/// something else. Any character but a line break would do.
const BARE_PROBE: char = 'x';

/// The text each comment candidate in `yaml[entry]` would truncate: for
/// every `#`, the rest of its line up to the next [`YAML_BREAKS`] or
/// the end of the block. A bare `#` names an empty range, at the break.
fn comment_candidates(yaml: &str, entry: Range<usize>) -> impl Iterator<Item = Range<usize>> {
    yaml[entry.clone()]
        .match_indices('#')
        .map(move |(offset, _)| {
            let text = entry.start + offset + 1;
            let end = yaml[text..]
                .find(YAML_BREAKS)
                .map_or(yaml.len(), |length| text + length);
            text..end
        })
}

/// The key line starting at `line_start`, without its terminator, and the
/// offset in it just past the key's `:`.
pub(crate) fn key_line(content: &str, line_start: usize) -> Option<(&str, usize)> {
    let line = trim_yaml_line_break(split_yaml_lines_inclusive(&content[line_start..]).next()?);
    let (_, after_colon, _) = parse_top_level_key(line)?;
    Some((line, after_colon))
}

#[cfg(test)]
mod tests {
    use crate::Document;

    use super::{MAX_JUDGED_CANDIDATES, entry_carries_comment};

    /// Whether `field`'s entry in `source` carries a comment.
    fn carries(source: &str, field: &str) -> bool {
        let document = Document::parse(source);
        let block = document.frontmatter_range().expect("a block");
        let located = document.field(field).expect("a located field");
        entry_carries_comment(source, block, located)
    }

    /// **A `#` is a comment exactly when truncating the text after it leaves
    /// the block reading as the same value.** A quote inside a plain or a
    /// block scalar opens nothing, so a comment after it is still found, and
    /// so is one among the blank lines a keep-chomping scalar owns, one with
    /// no space before it and one a Unicode line break ends; a `#` inside a
    /// quoted scalar, on a block scalar's content line, inside a word or in a
    /// URL's fragment is content. A bare `#` is judged by writing past it:
    /// `C#` is content, a lone `#` a comment.
    #[test]
    fn a_comment_is_a_hash_whose_truncation_changes_no_value() {
        for (source, field, carries_one) in [
            ("---\nk: [a, b]\n---\n", "k", false),
            ("---\nk: [a] # keep\n---\n", "k", true),
            ("---\nk: [a,\n  # inside\n  b]\n---\n", "k", true),
            ("---\nk: ['a #b', \"c # d\"]\n---\n", "k", false),
            ("---\nk: [it's, b] # keep\n---\n", "k", true),
            ("---\nk: [a#b]\n---\n", "k", false),
            ("---\nk:\n  - a # c1\n  - b\n---\n", "k", true),
            ("---\nk:\n  - 'x '' # y'\n---\n", "k", false),
            ("---\nk: a#b\nn: 1\n---\n", "k", false),
            ("---\nk: |\n  a\n  # content\nn: 1\n---\n", "k", false),
            ("---\nk: |+\n    a\n  # comment\nn: 1\n---\n", "k", true),
            ("---\nk: v\r\n  # crlf\r\nn: 1\r\n---\r\n", "k", true),
            ("---\nk: |+\n    a\n  # c\n\nn: 1\n---\n", "k", true),
            (
                "---\nk:\n  m: |+\n    a\n  # c\n\n  o: 1\nn: 1\n---\n",
                "k",
                true,
            ),
            ("---\nk: |+\n    a\n\n  # c\n\nn: 1\n---\n", "k", true),
            ("---\nk: v #\nn: 1\n---\n", "k", true),
            ("---\nk: C#\nn: 1\n---\n", "k", false),
            ("---\nk:\n  a: 1\n  #\n  b: 2\n---\n", "k", true),
            ("---\nk: [a]#c\nn: 1\n---\n", "k", true),
            ("---\nk: 'a'#c\nn: 1\n---\n", "k", true),
            ("---\nk:\n  a: 1 # c\u{2028}  b: 2\nn: 1\n---\n", "k", true),
            (
                "---\nk: https://example.com/page#section\n---\n",
                "k",
                false,
            ),
            (
                "---\nname: Lovelace, 'Ada # don't rename\nn: 1\n---\n",
                "name",
                true,
            ),
            ("---\nk: a - 'b # c'\nn: 1\n---\n", "k", true),
            ("---\nk: a ? 'b # c'\nn: 1\n---\n", "k", true),
            ("---\nk: a\n  'b # c'\nn: 1\n---\n", "k", true),
            ("---\nk: [x, a - 'b] # c'\n---\n", "k", true),
            (
                "---\nmeta:\n  k: |\n    \"hello\n  # keep this \"\n  n: 1\nafter: x\n---\n",
                "meta",
                true,
            ),
            (
                "---\nmeta:\n  k: hello - 'world # keep '\n  n: 1\n---\n",
                "meta",
                true,
            ),
            (
                "---\nrows:\n  - &x\n    k: |\n      \"hello\n    # keep this \"\n    n: 1\n  - *x\n---\n",
                "rows",
                true,
            ),
        ] {
            assert_eq!(carries(source, field), carries_one, "for {source:?}");
        }
    }

    /// **Past the cap on re-reads, an entry is taken to carry a comment.**
    /// Judging more candidates one by one would cost a re-read each, so an
    /// entry holding more than the cap refuses its rewrite even where none of
    /// them is a comment: a refusal the author can act on, never a comment
    /// lost.
    #[test]
    fn an_entry_with_more_candidates_than_the_cap_carries_a_comment() {
        let content: String = (0..=MAX_JUDGED_CANDIDATES)
            .map(|index| format!("\n  x #{index}"))
            .collect();
        let source = format!("---\nk: '{content}'\nn: 1\n---\n");
        assert!(carries(&source, "k"));
        let within: String = (0..MAX_JUDGED_CANDIDATES)
            .map(|index| format!("\n  x #{index}"))
            .collect();
        assert!(!carries(&format!("---\nk: '{within}'\nn: 1\n---\n"), "k"));
    }
}
