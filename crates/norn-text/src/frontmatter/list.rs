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
use crate::span::{split_yaml_lines_inclusive, trim_yaml_line_break};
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
/// ([`carries_comment`] over the entry past its name).
///
/// A `#` in the name is part of it, since no comment stands before the `:`. It
/// gets no mark, which could make the name too long to be read as a key.
pub(crate) fn entry_carries_comment(content: &str, block: Range<usize>, field: &Field) -> bool {
    let entry = &field.line_range;
    let name = key_line(content, entry.start).map_or(0, |(_, after_colon)| after_colon);
    let past_the_name = entry.start + name..entry.end;
    carries_comment(content, block, std::slice::from_ref(&past_the_name))
}

/// Whether any of `ranges`, in order and apart, carries a comment. `block` is
/// the range of the frontmatter's YAML in `content`, and holds every one.
///
/// **A `#` is content exactly when text written after it reaches the value.**
/// A mark of its own is written after every `#` in the ranges, and the block
/// is read again: the reader keeps the marks in content and drops the ones in
/// comments. So no lexer of this crate's decides anything, and a quote that
/// opens nothing, a `#` with no space before it or an exotic line break cannot
/// hide a comment.
///
/// **It cannot miss a comment.** Every comment opens with a `#`, and a mark
/// written into one ends no line, so it stays inside the comment and never
/// reaches the value.
///
/// **Its errors all refuse.** A `#` whose mark is not seen for another reason,
/// such as one in a tag, and a block that does not read once marked, are taken
/// for a comment. A refused rewrite costs less than a dropped comment.
pub(crate) fn carries_comment(content: &str, block: Range<usize>, ranges: &[Range<usize>]) -> bool {
    let hashes: Vec<usize> = ranges
        .iter()
        .flat_map(|range| {
            let found = content[range.clone()].match_indices('#');
            found.map(|(at, hash)| range.start + at + hash.len())
        })
        .collect();
    if hashes.is_empty() {
        return false;
    }
    // A private-use character on both sides of the mark's number. Neither the
    // block nor what it reads as holds it: an escape can spell any character, and
    // its text would pass for a mark.
    let yaml = &content[block.clone()];
    let Some(value) = reparse_admitted(yaml) else {
        return true;
    };
    let Some(fence) =
        ('\u{E000}'..='\u{F8FF}').find(|&c| !yaml.contains(c) && !holds_text_with(&value, c))
    else {
        return true;
    };
    let mut marked = String::with_capacity(block.len() + 12 * hashes.len());
    let mut from = block.start;
    for (number, &at) in hashes.iter().enumerate() {
        marked.push_str(&content[from..at]);
        marked.push_str(&format!("{fence}{number}{fence}"));
        from = at;
    }
    marked.push_str(&content[from..block.end]);
    let mut seen = vec![false; hashes.len()];
    if let Some(value) = reparse_admitted(&marked) {
        note_marks(&value, fence, &mut seen);
    }
    seen.contains(&false)
}

/// Whether a text in `value` holds `wanted`, its keys included.
fn holds_text_with(value: &Value, wanted: char) -> bool {
    match value {
        Value::String(text) => text.contains(wanted),
        Value::Sequence(items) => items.iter().any(|item| holds_text_with(item, wanted)),
        Value::Map(map) => map
            .iter()
            .any(|(key, value)| key.contains(wanted) || holds_text_with(value, wanted)),
        _ => false,
    }
}

/// Note in `seen` the number of every mark `value` holds, its keys included.
fn note_marks(value: &Value, fence: char, seen: &mut [bool]) {
    let mut note = |text: &str| {
        for number in text.split(fence).skip(1).step_by(2) {
            if let Some(seen) = number.parse().ok().and_then(|at: usize| seen.get_mut(at)) {
                *seen = true;
            }
        }
    };
    match value {
        Value::String(text) => note(text),
        Value::Sequence(items) => items.iter().for_each(|item| note_marks(item, fence, seen)),
        Value::Map(map) => {
            map.keys().for_each(note);
            map.iter()
                .for_each(|(_, value)| note_marks(value, fence, seen));
        }
        _ => {}
    }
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

    use super::entry_carries_comment;

    /// Whether `field`'s entry in `source` carries a comment.
    fn carries(source: &str, field: &str) -> bool {
        let document = Document::parse(source);
        let block = document.frontmatter_range().expect("a block");
        let located = document.field(field).expect("a located field");
        entry_carries_comment(source, block, located)
    }

    /// **A `#` is content exactly when text written after it reaches the
    /// value.** A quote inside a plain or a block scalar opens nothing, so a
    /// comment after it is still found, and so is one among the blank lines a
    /// keep-chomping scalar owns, one with no space before it and one a Unicode
    /// line break ends. A `#` inside a quoted scalar, on a block scalar's
    /// content line, inside a word, in a key or before a trailing comma is
    /// content, and so is one that an alias repeats.
    #[test]
    fn a_comment_is_a_hash_that_no_text_after_reaches_the_value() {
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
            ("---\nk: [a, C#,\n  ]\n---\n", "k", false),
            ("---\nk: [&t a, *t, C#, # keep\n  ]\n---\n", "k", true),
            ("---\nk: [&t 'a #b', *t]\nn: *t\n---\n", "k", false),
            ("---\nk: [{a#b: 1}, {'c #d': 2}]\n---\n", "k", false),
            ("---\nk: ['\u{E000}0\u{E000}', a] # keep\n---\n", "k", true),
            // The same, spelled by an escape, in an item, a key and beside the field.
            ("---\nk: [\"\\uE0000\\uE000\", a] # keep\n---\n", "k", true),
            ("---\nk: [\"\\U0000E0000\\uE000\", a#b]\n---\n", "k", false),
            (
                "---\nk: [{\"\\uE0000\\uE000\": 1}] # keep\n---\n",
                "k",
                true,
            ),
            (
                "---\nk: [a] # keep\nn: \"\\uE0000\\uE000\"\n---\n",
                "k",
                true,
            ),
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

    /// **A field's own name is never judged**, so one that a mark would make too
    /// long for YAML to read as a key carries no comment for that. A comment in
    /// its entry is still found.
    #[test]
    fn a_hash_in_a_name_of_the_greatest_length_is_no_comment() {
        for length in [1_000, 1_021, 1_023] {
            for quote in ["", "'", "\""] {
                let field = format!("{}#k", "k".repeat(length - 2 - 2 * quote.len()));
                for (value, carries_one) in [
                    (" [a, b]\n", false),
                    (" [a, 'b #c', d#e]\n", false),
                    ("\n  - a\n  - b\n", false),
                    (" [a, b] # keep\n", true),
                    (" # keep\n  - a\n", true),
                    ("\n  - a\n  # keep\n  - b\n", true),
                ] {
                    let source = format!("---\n{quote}{field}{quote}:{value}---\n");
                    assert_eq!(
                        carries(&source, &field),
                        carries_one,
                        "{length} {quote} {value:?}"
                    );
                }
            }
        }
    }

    /// **How many `#`s an entry holds decides nothing.** A comment among many
    /// is found, and none is seen where there is none.
    #[test]
    fn an_entry_with_many_hashes_carries_a_comment_only_where_one_stands() {
        let items: String = (0..500)
            .map(|index| format!("  - 'x #{index}'\n"))
            .collect();
        assert!(!carries(&format!("---\nk:\n{items}---\n"), "k"));
        assert!(carries(&format!("---\nk:\n{items}  # keep\n---\n"), "k"));
    }
}
