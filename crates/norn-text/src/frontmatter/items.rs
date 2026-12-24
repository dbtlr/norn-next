//! Editing a list by the items it changes.
//!
//! **An item that stands still keeps its bytes. A comment belongs to one item
//! and stays only if that item does, or is replaced in place. Otherwise the
//! set refuses.** What this module answers is the splices that write only the
//! other items, or `None` where the list cannot be written that way: its items
//! cannot be located, or the bytes a splice gives up hold a comment. The
//! caller then rewrites the entry whole, which refuses where the entry carries
//! a comment.
//!
//! **A wrong location cannot reach a file.** A replaced item's bytes re-read
//! as the item they are taken for, every range given up is checked for a
//! comment by the reader itself ([`carries_comment`]), and the caller re-reads
//! the document the splices make.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use crate::frontmatter::fields::{Field, ValueStyle, classify_value, is_null_token, reparse};
use crate::frontmatter::list::{
    BlockItem, carries_comment, key_line_value_point, located_block_items, reads_as_item,
};
use crate::frontmatter::render::{
    Scalar, ScalarContext, ScalarStyle, render_block_item, render_flow_items, render_scalar_in_span,
};
use crate::span::{
    YAML_BREAKS, split_yaml_lines_inclusive, trailing_yaml_break, trim_yaml_line_break,
};
use crate::value::Value;

/// One splice: the bytes replaced, and what replaces them.
pub(crate) type Edit = (Range<usize>, String);

/// The splices turning the list `field` holds in `content` from `held` to
/// `items`, in document order, or `None` where the list is not written by
/// its items. `block` is the frontmatter's YAML in `content`, and
/// `terminator` ends a line this writes where no line of the list says how.
///
/// - An item replaced in place by a scalar gives up its value's bytes alone,
///   so a comment beside it stays, and keeps its quoting as a floor. One whose
///   value has no single span of bytes gives up its lines.
/// - An item added to a block list lands on lines of its own below the item
///   before it and that item's comments; one added to a flow list lands
///   between its neighbours.
/// - An item taken away or moved gives up its bytes and the comments that
///   belong to it. In a block list those are the comments on its own lines, on
///   the lines above it, and on the lines directly below it indented past its
///   `-`; a line above it that is indented so belongs to the item before.
/// - A flow run not replaced in place gives up the gaps on both sides too:
///   nothing there says which item a comment is about.
pub(crate) fn item_edits(
    content: &str,
    block: Range<usize>,
    field: &Field,
    held: &[Value],
    items: &[Value],
    terminator: &str,
) -> Option<Vec<Edit>> {
    let runs = changed_runs(held, items);
    let mut splices = Splices {
        content,
        edits: Vec::new(),
        given_up: Vec::new(),
    };
    if let Some(open) = flow_list_start(content, field) {
        let list = flow_list(content, open, field.line_range.end)?;
        if list.items.len() != held.len() {
            return None;
        }
        for run in &runs {
            splices.flow_run(&list, run, held, items)?;
        }
    } else {
        let located = located_block_items(content, field)?;
        if located.len() != held.len() {
            return None;
        }
        let key_line = split_yaml_lines_inclusive(&content[field.line_range.clone()]).next()?;
        let list = BlockList {
            items: located,
            start: field.line_range.start + key_line.len(),
            end: field.line_range.end,
            terminator,
        };
        if items.is_empty() {
            let point = key_line_value_point(content, field.line_range.start)?;
            splices.edits.push((point, " []".to_string()));
        }
        for run in &runs {
            splices.block_run(&list, run, held, items)?;
        }
    }
    (!carries_comment(content, block, &splices.given_up)).then_some(splices.edits)
}

/// A run of items the two lists do not share: the old items it covers, and
/// the new ones standing in their place. The items on either side are shared.
struct Run {
    old: Range<usize>,
    new: Range<usize>,
    /// Whether each new item replaces the old one at its place: there are as
    /// many of both, and none of them moved here or away.
    in_place: bool,
}

/// The runs in which `items` differs from `held`, in order.
///
/// **An item that stands still is shared**: in lists of one length the equal
/// values at one place, in lists of two lengths the common start and the
/// common end. Each stretch between those shares a run of items it holds in one
/// order, the longest where no value repeats ([`shared_in_order`]). A value left
/// unshared in both lists moved.
fn changed_runs(held: &[Value], items: &[Value]) -> Vec<Run> {
    let (old_end, new_end) = (held.len(), items.len());
    let same = |&(old, new): &(usize, usize)| held[old] == items[new];
    let still: Vec<(usize, usize)> = if old_end == new_end {
        (0..old_end).map(|at| (at, at)).filter(same).collect()
    } else {
        let shorter = old_end.min(new_end);
        let start = (0..shorter).take_while(|&at| same(&(at, at))).count();
        let end = (1..=shorter - start)
            .take_while(|back| same(&(old_end - back, new_end - back)))
            .count();
        (0..start)
            .map(|at| (at, at))
            .chain((1..=end).rev().map(|back| (old_end - back, new_end - back)))
            .collect()
    };
    // Every shared pair, then the two ends.
    let mut shared = Vec::new();
    let (mut old, mut new) = (0, 0);
    for (old_still, new_still) in still.into_iter().chain([(old_end, new_end)]) {
        let between = shared_in_order(&held[old..old_still], &items[new..new_still]);
        shared.extend(between.into_iter().map(|(at, to)| (old + at, new + to)));
        shared.push((old_still, new_still));
        (old, new) = (old_still + 1, new_still + 1);
    }
    let mut runs = Vec::new();
    let (mut old, mut new) = (0, 0);
    for (held_at, item_at) in shared {
        if old < held_at || new < item_at {
            runs.push(Run {
                old: old..held_at,
                new: new..item_at,
                in_place: false,
            });
        }
        (old, new) = (held_at + 1, item_at + 1);
    }
    let given_up: HashSet<String> = runs
        .iter()
        .flat_map(|run| &held[run.old.clone()])
        .map(lookup_key)
        .collect();
    let moved: HashSet<String> = runs
        .iter()
        .flat_map(|run| &items[run.new.clone()])
        .map(lookup_key)
        .filter(|key| given_up.contains(key))
        .collect();
    for run in &mut runs {
        let mut values = held[run.old.clone()].iter().chain(&items[run.new.clone()]);
        run.in_place = run.old.len() == run.new.len()
            && !values.any(|value| moved.contains(&lookup_key(value)));
    }
    runs
}

/// A text two equal values share, to look an item up by: the match it finds is
/// compared as a value before it is used.
fn lookup_key(value: &Value) -> String {
    format!("{value:?}")
}

/// The places, in each list, of a run of items both hold in the same order. A
/// value held several times is paired first to first, so a longer run can exist
/// where one repeats; where none does, this is the longest.
///
/// Each new item has at most one old place, so the longest run of those pairs is
/// the longest increasing subsequence of those places, found by keeping, for
/// each length, the subsequence ending earliest in the old list.
fn shared_in_order(held: &[Value], items: &[Value]) -> Vec<(usize, usize)> {
    let mut places: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, value) in held.iter().enumerate().rev() {
        places.entry(lookup_key(value)).or_default().push(at);
    }
    let matched: Vec<(usize, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(at, value)| {
            let place = places.get_mut(&lookup_key(value))?.pop()?;
            (held[place] == *value).then_some((place, at))
        })
        .collect();
    // `ends[length]` is the match ending the best run of `length + 1`, and
    // `before` links each match to the one before it in its run.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::with_capacity(matched.len());
    for (index, (place, _)) in matched.iter().enumerate() {
        let length = ends.partition_point(|&end| matched[end].0 < *place);
        before.push(length.checked_sub(1).map(|shorter| ends[shorter]));
        if length == ends.len() {
            ends.push(index);
        } else {
            ends[length] = index;
        }
    }
    let mut shared: Vec<(usize, usize)> =
        std::iter::successors(ends.last().copied(), |&index| before[index])
            .map(|index| matched[index])
            .collect();
    shared.reverse();
    shared
}

/// A block list as it is written.
struct BlockList<'t> {
    items: Vec<BlockItem>,
    /// Just past the key line.
    start: usize,
    /// The end of the entry.
    end: usize,
    terminator: &'t str,
}

/// A flow list as it is written.
struct FlowList {
    items: Vec<Range<usize>>,
    /// Just past the `[`.
    start: usize,
    /// The `]`.
    end: usize,
}

/// The splices made so far, and the ranges they give up that a comment could
/// stand in.
struct Splices<'c> {
    content: &'c str,
    edits: Vec<Edit>,
    given_up: Vec<Range<usize>>,
}

impl Splices<'_> {
    fn block_run(
        &mut self,
        list: &BlockList<'_>,
        run: &Run,
        held: &[Value],
        items: &[Value],
    ) -> Option<()> {
        let (old, new) = (&list.items[run.old.clone()], &items[run.new.clone()]);
        if run.in_place {
            for ((item, held), value) in old.iter().zip(&held[run.old.clone()]).zip(new) {
                self.replace_block_item(list, item, held, value)?;
            }
            return Some(());
        }
        let above = run.old.start.checked_sub(1).map(|at| &list.items[at]);
        let like = above.or(list.items.first())?;
        let start = above.map_or(list.start, |item| {
            self.past_deeper_comments(list, like, item.lines.end)
        });
        let mut lines = String::new();
        for value in new {
            lines.push_str(&self.block_item(list, like, value)?);
        }
        if old.is_empty() {
            // With no item above, a comment below the key indented past the
            // `-` would continue the item added.
            let deeper = self.past_deeper_comments(list, like, start);
            self.given_up.push(start..deeper);
            self.edits.push((start..start, lines));
            return Some(());
        }
        let mut gap = start;
        for (item, held) in old.iter().zip(&held[run.old.clone()]) {
            self.given_up.push(gap..item.lines.start);
            self.give_up_item(item, held)?;
            gap = self.past_deeper_comments(list, item, item.lines.end);
            self.given_up.push(item.lines.end..gap);
            self.edits
                .push((item.lines.clone(), std::mem::take(&mut lines)));
        }
        Some(())
    }

    /// Just past the comment lines from `at` indented past the `-` of `like`,
    /// which continue the item above `at`, blank lines between them included.
    fn past_deeper_comments(&self, list: &BlockList<'_>, like: &BlockItem, at: usize) -> usize {
        let (mut line_end, mut past) = (at, at);
        for line in split_yaml_lines_inclusive(&self.content[at..list.end]) {
            line_end += line.len();
            let text = trim_yaml_line_break(line);
            let body = text.trim_start_matches([' ', '\t']);
            if body.starts_with('#') && text.len() - body.len() > like.indent.len() {
                past = line_end;
            } else if !body.is_empty() {
                break;
            }
        }
        past
    }

    /// `value` as an item of `list`, at the indent and with the terminator of
    /// the item `like`.
    fn block_item(&self, list: &BlockList<'_>, like: &BlockItem, value: &Value) -> Option<String> {
        let terminator =
            trailing_yaml_break(&self.content[like.lines.clone()]).unwrap_or(list.terminator);
        render_block_item(value, &self.content[like.indent.clone()], terminator).ok()
    }

    fn replace_block_item(
        &mut self,
        list: &BlockList<'_>,
        item: &BlockItem,
        held: &Value,
        value: &Value,
    ) -> Option<()> {
        if let Some(scalar) = Scalar::of(value)
            && let Some((range, empty)) = block_item_value(self.content, item, held)
        {
            let mut written = self.scalar_over(range.clone(), held, scalar, ScalarContext::Item)?;
            if empty {
                // The span opens just past the `-`, so the separating space
                // is part of what is written.
                written.insert(0, ' ');
            }
            self.edits.push((range, written));
            return Some(());
        }
        self.give_up_item(item, held)?;
        self.edits
            .push((item.lines.clone(), self.block_item(list, item, value)?));
        Some(())
    }

    /// Give up the lines of `item`, which hold `held`: all of them but a value
    /// that can hold no comment.
    fn give_up_item(&mut self, item: &BlockItem, held: &Value) -> Option<()> {
        if !reads_as_item(self.content, item, held) {
            return None;
        }
        match block_item_value(self.content, item, held) {
            Some((value, _)) if one_token(&self.content[value.clone()], held) => self
                .given_up
                .extend([item.lines.start..value.start, value.end..item.lines.end]),
            _ => self.given_up.push(item.lines.clone()),
        }
        Some(())
    }

    fn flow_run(
        &mut self,
        list: &FlowList,
        run: &Run,
        held: &[Value],
        items: &[Value],
    ) -> Option<()> {
        let old = &list.items[run.old.clone()];
        // A collection is written in block style, which no flow list holds.
        let new = Scalar::all(&items[run.new.clone()])?;
        if run.in_place {
            for ((item, held), scalar) in old.iter().zip(&held[run.old.clone()]).zip(new) {
                if !reads_as_flow_item(&self.content[item.clone()], held) {
                    return None;
                }
                let written = self.scalar_over(item.clone(), held, scalar, ScalarContext::Flow)?;
                self.edits.push((item.clone(), written));
            }
            return Some(());
        }
        let above = run.old.start.checked_sub(1).map(|at| &list.items[at]);
        let below = list.items.get(run.old.end);
        let mut start = above.map_or(list.start, |item| item.end);
        for (item, held) in old.iter().zip(&held[run.old.clone()]) {
            self.given_up.push(start..item.start);
            let written = &self.content[item.clone()];
            if !(one_token(written, held) && reads_as_flow_item(written, held)) {
                self.given_up.push(item.clone());
            }
            start = item.end;
        }
        self.given_up
            .push(start..below.map_or(list.end, |item| item.start));
        let written = render_flow_items(&new).ok()?;
        self.edits.push(match (old.first(), old.last()) {
            (Some(first), Some(last)) if !new.is_empty() => (first.start..last.end, written),
            (Some(first), Some(last)) => match (above, below) {
                (Some(above), _) => (above.end..last.end, written),
                (None, Some(below)) => (first.start..below.start, written),
                (None, None) => (first.start..list.end, written),
            },
            _ => match (above, below) {
                (Some(above), _) => (above.end..above.end, format!(", {written}")),
                (None, Some(below)) => (below.start..below.start, format!("{written}, ")),
                (None, None) => (list.start..list.end, written),
            },
        });
        Some(())
    }

    /// `scalar` written over the bytes at `range`, which hold the item `held`,
    /// at the quoting they carry or above it.
    fn scalar_over(
        &mut self,
        range: Range<usize>,
        held: &Value,
        scalar: Scalar<'_>,
        context: ScalarContext,
    ) -> Option<String> {
        let written = &self.content[range.clone()];
        let style = match written.as_bytes().first() {
            Some(b'\'') => ScalarStyle::SingleQuoted,
            Some(b'"') => ScalarStyle::DoubleQuoted,
            _ => ScalarStyle::Plain,
        };
        if !one_token(written, held) {
            self.given_up.push(range);
        }
        render_scalar_in_span(scalar, style, context).ok()
    }
}

/// Whether `written`, which reads as `held`, is one scalar with no comment
/// among its bytes: a quoted scalar is all content, and a plain one a comment
/// could stand in spans lines. A collection can hold one between its tokens.
fn one_token(written: &str, held: &Value) -> bool {
    Scalar::of(held).is_some()
        && (written.starts_with(['\'', '"']) || !written.contains(YAML_BREAKS))
}

/// Whether `written`, alone in a flow list, is the one item `held`.
fn reads_as_flow_item(written: &str, held: &Value) -> bool {
    matches!(reparse(&format!("[{written}]")),
        Some(Value::Sequence(read)) if read.len() == 1 && &read[0] == held)
}

/// The bytes of the value `held` on the `-` line of `item`, proven to read as
/// it, and whether they are the empty span of an item written with no value.
/// `None` where no single span on that line, or opening on it, is the value.
fn block_item_value(content: &str, item: &BlockItem, held: &Value) -> Option<(Range<usize>, bool)> {
    let line = split_yaml_lines_inclusive(&content[item.lines.clone()]).next()?;
    let line = trim_yaml_line_break(line);
    let after_dash = item.indent.len() + 1;
    let rest = &line[after_dash..];
    let opens = rest.trim_start();
    let (range, style) = if opens.starts_with(['[', '{']) {
        let start = item.lines.start + line.len() - opens.len();
        let end = flow_node_end(content, start, item.lines.end)?;
        (start..end, ValueStyle::Plain)
    } else {
        let (range, style, _) = classify_value(item.lines.start, after_dash, rest);
        (range?, style)
    };
    let written = &content[range.clone()];
    let proven = match held {
        Value::Null => style == ValueStyle::EmptyValue || is_null_token(written),
        held => reparse(written).as_ref() == Some(held),
    };
    proven.then_some((range, style == ValueStyle::EmptyValue))
}

/// Where the flow list `field` holds opens: on its key line, or as the first
/// thing written below it. `None` where it holds no flow list.
fn flow_list_start(content: &str, field: &Field) -> Option<usize> {
    let mut start = field.line_range.start;
    let mut lines = split_yaml_lines_inclusive(&content[field.line_range.clone()]);
    let key_line = lines.next()?;
    if field.style == ValueStyle::FlowSequence {
        let (_, after_colon) = crate::frontmatter::list::key_line(content, start)?;
        let rest = &key_line[after_colon..];
        let open = start + after_colon + (rest.len() - rest.trim_start().len());
        return content[open..].starts_with('[').then_some(open);
    }
    start += key_line.len();
    for line in lines {
        let body = line.trim_start();
        if !body.is_empty() && !body.starts_with('#') {
            return body
                .starts_with('[')
                .then_some(start + line.len() - body.len());
        }
        start += line.len();
    }
    None
}

/// The end of the flow collection opening at `open`, no further than `end`.
fn flow_node_end(content: &str, open: usize, end: usize) -> Option<usize> {
    flow_list(content, open, end).map(|list| list.end + 1)
}

/// The items of the flow collection opening at `open`, no further than `end`:
/// each one's bytes, without the space, comments and comma around it.
///
/// A proposal, read by where a quote, a comment and a bracket can open: a
/// spelling it misreads names bytes that do not re-read as their item, or a
/// list of another length, and the caller answers for both.
fn flow_list(content: &str, open: usize, end: usize) -> Option<FlowList> {
    let mut items = Vec::new();
    let mut item: Option<Range<usize>> = None;
    let mut depth = 1;
    // Whether the byte before is inside a plain scalar, where a quote is
    // content and a `#` opens a comment only after a space.
    let mut plain = false;
    let white = |c: char| c == ' ' || c == '\t' || YAML_BREAKS.contains(&c);
    let mut at = open + 1;
    while let Some(c) = content[at..end].chars().next() {
        let mut next = at + c.len_utf8();
        match c {
            c if white(c) => {
                at = next;
                continue;
            }
            '#' if !plain || content[..at].ends_with(white) => {
                at += content[at..end].find(YAML_BREAKS).unwrap_or(end - at);
                plain = false;
                continue;
            }
            ',' if depth == 1 => {
                items.push(item.take()?);
                plain = false;
                at = next;
                continue;
            }
            ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    items.extend(item);
                    return Some(FlowList {
                        items,
                        start: open + 1,
                        end: at,
                    });
                }
                plain = false;
            }
            '[' | '{' => {
                depth += 1;
                plain = false;
            }
            ',' => plain = false,
            '\'' | '"' if !plain => next = quoted_end(content.as_bytes(), at, end)?,
            ':' if content[next..].starts_with(white) => plain = false,
            _ => plain = true,
        }
        item = Some(item.map_or(at, |item| item.start)..next);
        at = next;
    }
    None
}

/// Just past the quote closing the quoted scalar opening at `open`.
fn quoted_end(bytes: &[u8], open: usize, end: usize) -> Option<usize> {
    let quote = bytes[open];
    let mut at = open + 1;
    while at < end {
        if quote == b'"' && bytes[at] == b'\\' {
            at += 2;
        } else if bytes[at] != quote {
            at += 1;
        } else if quote == b'\'' && bytes.get(at + 1) == Some(&quote) {
            at += 2;
        } else {
            return Some(at + 1);
        }
    }
    None
}
