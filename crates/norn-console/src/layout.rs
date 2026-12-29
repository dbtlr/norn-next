//! The parts a `records` rendering is composed from, as `docs/cli-output.md`
//! defines them.
//!
//! Loom's views print the record block, the count line and the section
//! header, and they are used here as Loom prints them. The tally rows, the
//! severity tally and the change lines are parts Loom has no view for, so
//! they are built here to the standard's text.

use loomcli_core::{Alignment, Error, Glyph, RowView, ViewContext, pad};
use loomcli_plugins::heading::{HeadingConfig, HeadingLevel, heading};
use loomcli_plugins::records::{Field as RecordField, RecordsConfig, records};
use serde_json::Value;

/// One row of a record set: its `(label, value)` pairs in order. Values are
/// text the caller has already made literal. Loom escapes a label's markup
/// itself, so a label that holds data has only its control characters quoted
/// by the caller.
pub type Entries = Vec<(String, String)>;

/// The values of a row, in the order of its labels.
type Row = Vec<String>;

/// Loom's records view over rows whose values are already rendered text. A
/// field with a `format` is its author's to style, so the identifier's value
/// takes here the `highlight` Loom gives a default one. Loom styles every
/// other default value `primary`, which the theme leaves as the terminal's
/// own foreground: those values go unframed, because a frame that changes no
/// byte still costs Loom's last pass over a page of a thousand records. Two
/// labels can be equal, so each field reads its own value by position.
fn view(identifier: &str, labels: &[&str]) -> RowView<Row> {
    let fields = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let names = *label == identifier;
            RecordField::new(label).format(move |_: &Value, row: &Row, context: &ViewContext| {
                let text = &row[index];
                match names {
                    true => context.style.highlight().apply(text),
                    false => text.clone(),
                }
            })
        })
        .collect();
    records(RecordsConfig::new(identifier).field_list(fields))
}

/// The row Loom reads `entries` from. Off a terminal Loom writes a value as
/// one unit, so a line an author broke would start at column 0 and read as a
/// line of its own: indent it as a terminal does, to the label column and
/// Loom's two-space gap.
fn row(entries: &[(&str, &str)], context: &ViewContext) -> Row {
    let indent = match context.columns {
        Some(_) => None,
        None => entries
            .iter()
            .map(|(label, _)| context.width(label))
            .max()
            .map(|width| format!("\n{}", " ".repeat(width + 2))),
    };
    entries
        .iter()
        .map(|(_, value)| match &indent {
            Some(indent) => indented(value, indent),
            None => (*value).to_owned(),
        })
        .collect()
}

/// `value` with each line after its first started by `indent`, which begins
/// with the line break. An empty line stays empty, as it does at a terminal.
fn indented(value: &str, indent: &str) -> String {
    let mut lines = value.split('\n');
    let mut text = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        text.push_str(if line.is_empty() { "\n" } else { indent });
        text.push_str(line);
    }
    text
}

fn borrowed(entries: &[(String, String)]) -> Vec<(&str, &str)> {
    entries
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect()
}

/// One object as a Loom record block: each `(label, value)` pair a line,
/// labels dim and aligned, the value under `identifier` highlighted. A value
/// may hold line breaks, and each line after its first starts under the
/// value.
pub fn record(
    identifier: &str,
    entries: &[(&str, String)],
    context: &ViewContext,
) -> Result<String, Error> {
    let entries: Vec<(&str, &str)> = entries
        .iter()
        .map(|(label, value)| (*label, value.as_str()))
        .collect();
    let labels: Vec<&str> = entries.iter().map(|(label, _)| *label).collect();
    block(&view(identifier, &labels), &entries, 0, context)
}

fn block(
    view: &RowView<Row>,
    entries: &[(&str, &str)],
    index: usize,
    context: &ViewContext,
) -> Result<String, Error> {
    let mut text = view.render_row(&row(entries, context), index, context)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    Ok(text)
}

/// A set of rows as Loom's records view prints one: a record block for each
/// row, a blank line between two, and Loom's count line last. Rows that carry
/// the same labels share one view, so their value columns align.
pub fn record_set(
    identifier: &str,
    rows: &[Entries],
    context: &ViewContext,
) -> Result<String, Error> {
    let mut text = String::new();
    let mut shared: Option<(Vec<&str>, RowView<Row>)> = None;
    for (index, entries) in rows.iter().enumerate() {
        let entries = borrowed(entries);
        let labels: Vec<&str> = entries.iter().map(|(label, _)| *label).collect();
        if shared.as_ref().is_none_or(|(known, _)| *known != labels) {
            shared = Some((labels.clone(), view(identifier, &labels)));
        }
        let (_, view) = shared.as_ref().expect("a view was just set");
        text.push_str(&block(view, &entries, index, context)?);
    }
    text.push_str(&view(identifier, &[]).render_tail(rows.len(), context)?);
    Ok(text)
}

/// A section header: the text that names the part under it, as Loom's
/// second-level heading prints it.
pub fn section(text: &str, context: &ViewContext) -> Result<String, Error> {
    heading::<str>(HeadingConfig::new().level(HeadingLevel::Two)).render(text, context)
}

/// The leader between a tally's label and its count.
const LEADER: &str = "··········";

/// The widest label or target a column moves out for. A longer one prints
/// whole and pushes out the rest of its own line alone, so one long path
/// does not push every line's count or detail off the screen.
const ALIGNED: usize = 48;

/// Tally rows: `header` at two spaces, then one row for each `(label, count)`
/// at four: the label padded to the widest, a leader, and the count aligned
/// right. Labels are text the caller has already made literal.
pub fn tally(header: &str, rows: &[(String, u64)], context: &ViewContext) -> String {
    let dim = context.style.dim();
    let mut text = format!("  {}\n", dim.bold().apply(header));
    let label_width = bounded_width(rows.iter().map(|(label, _)| label.as_str()), context);
    let counts: Vec<String> = rows.iter().map(|(_, count)| count.to_string()).collect();
    let count_width = widest(counts.iter().map(String::as_str), context);
    for ((label, _), count) in rows.iter().zip(&counts) {
        text.push_str(&format!(
            "    {}  {}  {}\n",
            dim.apply(&padded(label, label_width, Alignment::Left)),
            dim.apply(LEADER),
            context
                .style
                .highlight()
                .apply(&padded(count, count_width, Alignment::Right)),
        ));
    }
    text
}

/// What a severity tally's line, or a finding's severity, says of its class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Pass,
    Warning,
    Error,
}

/// The glyph of a severity, in its colour. A word or a count always stands
/// beside it, so a destination that draws neither colour nor glyph loses
/// nothing.
pub fn severity_mark(severity: Severity, context: &ViewContext) -> String {
    let style = &context.style;
    match severity {
        Severity::Pass => style.success().apply(&Glyph::Tick.marked()),
        Severity::Warning => style.warning().apply(&Glyph::Warning.marked()),
        Severity::Error => style.error().apply(&Glyph::Cross.marked()),
    }
}

/// A severity tally: one line for each `(severity, count, noun)`, the counts
/// aligned right. The caller gives the lines in the order pass, warning,
/// error and leaves out a class that has no member.
pub fn severity_tally(rows: &[(Severity, u64, &str)], context: &ViewContext) -> String {
    let counts: Vec<String> = rows.iter().map(|(_, count, _)| count.to_string()).collect();
    let count_width = widest(counts.iter().map(String::as_str), context);
    rows.iter()
        .zip(&counts)
        .map(|((severity, _, noun), count)| {
            format!(
                "  {}  {} {noun}\n",
                severity_mark(*severity, context),
                padded(count, count_width, Alignment::Right),
            )
        })
        .collect()
}

/// What a change line says became, or would become, of its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    Added,
    Changed,
    Removed,
    /// A line that describes no change, such as an unchanged file.
    None,
}

/// What follows a change line's target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    None,
    /// Where the target goes, after an arrow.
    To(String),
    /// Anything else the change holds.
    Text(String),
}

/// One line of a plan, a preview or a write's outcome. `action`, `target` and
/// the detail are text the caller has already made literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub marker: Marker,
    pub action: String,
    pub target: String,
    pub detail: Detail,
}

impl Change {
    pub fn new(marker: Marker, action: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            marker,
            action: action.into(),
            target: target.into(),
            detail: Detail::None,
        }
    }

    pub fn to(mut self, destination: impl Into<String>) -> Self {
        self.detail = Detail::To(destination.into());
        self
    }

    pub fn text(mut self, detail: impl Into<String>) -> Self {
        self.detail = Detail::Text(detail.into());
        self
    }
}

/// Change lines: for each change two spaces, its marker, its action padded
/// to the widest, its target padded to the widest, and its detail. An arrow
/// stands before a destination, in the column a space holds before any other
/// detail. At a terminal a line wider than it moves its detail to the next
/// line, at four spaces.
pub fn change_lines(changes: &[Change], context: &ViewContext) -> String {
    let style = &context.style;
    let action_width = widest(changes.iter().map(|change| change.action.as_str()), context);
    let detailed = changes
        .iter()
        .filter(|change| change.detail != Detail::None);
    let target_width = bounded_width(detailed.map(|change| change.target.as_str()), context);
    let arrow = style.dim().apply(&Glyph::ArrowRight.marked());
    let mut text = String::new();
    for change in changes {
        let marker = match change.marker {
            Marker::Added => style.success().apply("+"),
            Marker::Changed => style.warning().apply("~"),
            Marker::Removed => style.error().apply("-"),
            Marker::None => " ".to_owned(),
        };
        let (sign, detail) = match &change.detail {
            Detail::None => {
                let head = format!("  {marker} {}", change.action);
                let line = match change.target.is_empty() {
                    true => head,
                    false => format!(
                        "  {marker} {}  {}",
                        padded(&change.action, action_width, Alignment::Left),
                        change.target
                    ),
                };
                text.push_str(&line);
                text.push('\n');
                continue;
            }
            Detail::To(destination) => (arrow.as_str(), destination),
            Detail::Text(detail) => (" ", detail),
        };
        let head = format!(
            "  {marker} {}  {}",
            padded(&change.action, action_width, Alignment::Left),
            padded(&change.target, target_width, Alignment::Left),
        );
        let line = format!("{head}   {sign}  {detail}");
        let fits = context
            .columns
            .is_none_or(|columns| context.width(&line) <= usize::from(columns));
        if fits {
            text.push_str(&line);
        } else {
            let head = format!(
                "  {marker} {}  {}",
                padded(&change.action, action_width, Alignment::Left),
                change.target
            );
            let sign = match &change.detail {
                Detail::To(_) => format!("{arrow}  "),
                _ => String::new(),
            };
            text.push_str(&format!("{head}\n    {sign}{detail}"));
        }
        text.push('\n');
    }
    text
}

/// The count line that closes a preview's change lines, after a blank line.
pub fn change_count(count: usize, context: &ViewContext) -> String {
    let noun = if count == 1 { "change" } else { "changes" };
    format!(
        "\n{}\n",
        context.style.dim().apply(&format!("{count} {noun}"))
    )
}

fn widest<'a>(texts: impl Iterator<Item = &'a str>, context: &ViewContext) -> usize {
    texts.map(|text| context.width(text)).max().unwrap_or(0)
}

/// The widest of `texts` that is no wider than [`ALIGNED`].
fn bounded_width<'a>(texts: impl Iterator<Item = &'a str>, context: &ViewContext) -> usize {
    let widths = texts.map(|text| context.width(text));
    widths.filter(|width| *width <= ALIGNED).max().unwrap_or(0)
}

/// A padding frame around `text`. No measured width reaches the size `pad`
/// refuses, and the text unpadded stands in all the same.
fn padded(text: &str, width: usize, align: Alignment) -> String {
    pad(text, width, align).unwrap_or_else(|_| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use loomcli_testing::{ViewValues, view_context};

    fn piped() -> ViewContext {
        view_context(ViewValues::new())
    }

    fn entries(pairs: &[(&str, &str)]) -> Entries {
        pairs
            .iter()
            .map(|(label, value)| ((*label).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_record_set_separates_records_with_a_blank_line_and_ends_with_loom_s_count() {
        let context = piped();
        let rows = [
            entries(&[("path", "projects/plan.md"), ("status", "\"active\"")]),
            entries(&[("path", "tasks/write-docs.md"), ("status", "\"backlog\"")]),
        ];
        let text = record_set("path", &rows, &context).unwrap();
        assert_eq!(
            context.plain(&text),
            "path    projects/plan.md\nstatus  \"active\"\n\n\
             path    tasks/write-docs.md\nstatus  \"backlog\"\n\n\
             2 records\n"
        );
        let one = record_set("path", &rows[..1], &context).unwrap();
        assert!(context.plain(&one).ends_with("\n\n1 record\n"), "{one}");
        let none = record_set("path", &[], &context).unwrap();
        assert_eq!(context.plain(&none), "0 records\n");
    }

    #[test]
    fn rows_of_different_shapes_each_align_alone() {
        let context = piped();
        let rows = [
            entries(&[("facet", "declared_field"), ("field_type", "date")]),
            entries(&[("facet", "rule"), ("name", "meeting")]),
        ];
        let text = record_set("facet", &rows, &context).unwrap();
        assert_eq!(
            context.plain(&text),
            "facet       declared_field\nfield_type  date\n\n\
             facet  rule\nname   meeting\n\n\
             2 records\n"
        );
    }

    #[test]
    fn the_identifier_is_highlighted_and_every_other_value_keeps_the_foreground() {
        let context = view_context(ViewValues::new().columns(80).color());
        let text = record(
            "path",
            &[("path", "a.md".to_owned()), ("status", "draft".to_owned())],
            &context,
        )
        .unwrap();
        assert!(
            text.contains(&context.style.highlight().apply("a.md")),
            "{text}"
        );
        assert!(text.ends_with("  draft\n"), "{text}");
        let label = padded("path", 6, Alignment::Left);
        assert!(text.contains(&context.style.dim().apply(&label)), "{text}");
        assert_eq!(context.plain(&text), "path    a.md\nstatus  draft\n");
    }

    #[test]
    fn a_value_of_several_lines_continues_under_the_value_on_and_off_a_terminal() {
        let expected = "record   r1\ntargets  edit a.md\n         move b.md\n";
        for context in [piped(), view_context(ViewValues::new().columns(80))] {
            let text = record(
                "record",
                &[
                    ("record", "r1".to_owned()),
                    ("targets", "edit a.md\nmove b.md".to_owned()),
                ],
                &context,
            )
            .unwrap();
            assert_eq!(context.plain(&text), expected);
        }
    }

    #[test]
    fn an_empty_line_inside_a_value_stays_empty_off_a_terminal() {
        let context = piped();
        let text = record(
            "id",
            &[("id", "r1".to_owned()), ("text", "one\n\ntwo".to_owned())],
            &context,
        )
        .unwrap();
        assert_eq!(context.plain(&text), "id    r1\ntext  one\n\n      two\n");
    }

    #[test]
    fn a_label_s_markup_is_escaped_once() {
        let context = piped();
        let text = record("a[b]", &[("a[b]", "v".to_owned())], &context).unwrap();
        assert_eq!(context.plain(&text), "a[b]  v\n");
    }

    /// Two keys can quote to one label, and each line still holds its own
    /// value.
    #[test]
    fn equal_labels_each_keep_their_own_value() {
        let context = piped();
        let pairs = [("k", "one"), ("k", "two")];
        let owned = pairs.map(|(label, value)| (label, value.to_owned()));
        let text = context.plain(&record("", &owned, &context).unwrap());
        assert_eq!(text, "k  one\nk  two\n");
        let text = context.plain(&record_set("", &[entries(&pairs)], &context).unwrap());
        assert_eq!(text, "k  one\nk  two\n\n1 record\n");
    }

    #[test]
    fn a_section_header_is_loom_s_second_level_heading() {
        let context = piped();
        assert_eq!(
            context.plain(&section("Fields:", &context).unwrap()),
            "Fields:\n"
        );
    }

    #[test]
    fn tally_rows_pad_labels_and_align_counts_right_of_a_leader() {
        let context = piped();
        let text = tally(
            "by status",
            &[
                ("(missing)".to_owned(), 3),
                ("\"draft\"".to_owned(), 12),
                ("\"active\"".to_owned(), 1),
            ],
            &context,
        );
        assert_eq!(
            context.plain(&text),
            "  by status\n\
             \x20   (missing)  ··········   3\n\
             \x20   \"draft\"    ··········  12\n\
             \x20   \"active\"   ··········   1\n"
        );
    }

    #[test]
    fn a_tally_s_count_is_the_highlight_and_the_rest_is_dim() {
        let context = view_context(ViewValues::new().columns(80).color());
        let text = tally("by status", &[("draft".to_owned(), 2)], &context);
        let count = padded("2", 1, Alignment::Right);
        assert!(
            text.contains(&context.style.highlight().apply(&count)),
            "{text}"
        );
        let header = context.style.dim().bold().apply("by status");
        assert!(text.contains(&header), "{text}");
        assert!(text.contains(&context.style.dim().apply(LEADER)), "{text}");
    }

    #[test]
    fn one_long_tally_label_pushes_out_its_own_row_only() {
        let context = piped();
        let long = "x".repeat(60);
        let text = tally(
            "by tag",
            &[("a".to_owned(), 1), (long.clone(), 2)],
            &context,
        );
        assert_eq!(
            context.plain(&text),
            format!("  by tag\n    a  ··········  1\n    {long}  ··········  2\n")
        );
    }

    #[test]
    fn a_severity_tally_marks_each_class_and_aligns_the_counts() {
        let context = piped();
        let text = severity_tally(
            &[
                (Severity::Pass, 698, "documents pass"),
                (Severity::Warning, 71, "warnings"),
                (Severity::Error, 3, "errors"),
            ],
            &context,
        );
        let tick = context.plain(&Glyph::Tick.marked());
        let warning = context.plain(&Glyph::Warning.marked());
        let cross = context.plain(&Glyph::Cross.marked());
        assert_eq!(
            context.plain(&text),
            format!(
                "  {tick}  698 documents pass\n  {warning}   71 warnings\n  {cross}    3 errors\n"
            )
        );
    }

    #[test]
    fn change_lines_align_actions_targets_and_details_with_an_arrow_before_a_destination() {
        let context = piped();
        let arrow = context.plain(&Glyph::ArrowRight.marked());
        let text = change_lines(
            &[
                Change::new(Marker::Changed, "move document", "projects/plan.md")
                    .to("projects/release-plan.md"),
                Change::new(Marker::Changed, "rewrite wikilink", "notes/welcome.md")
                    .text("\"plan\" > \"release-plan\""),
                Change::new(Marker::Added, "create folder", "work"),
                Change::new(Marker::Removed, "delete document", "projects/roadmap.md"),
                Change::new(Marker::None, "unchanged", "tasks/a.md"),
            ],
            &context,
        );
        assert_eq!(
            context.plain(&text),
            format!(
                "  ~ move document     projects/plan.md   {arrow}  projects/release-plan.md\n\
                 \x20 ~ rewrite wikilink  notes/welcome.md      \"plan\" > \"release-plan\"\n\
                 \x20 + create folder     work\n\
                 \x20 - delete document   projects/roadmap.md\n\
                 \x20   unchanged         tasks/a.md\n"
            )
        );
    }

    #[test]
    fn a_change_line_wider_than_the_terminal_moves_its_detail_to_the_next_line() {
        let context = view_context(ViewValues::new().columns(60));
        let arrow = context.plain(&Glyph::ArrowRight.marked());
        let text = change_lines(
            &[
                Change::new(Marker::Changed, "set field", "a.md").text("status: \"done\""),
                Change::new(Marker::Changed, "move document", "projects/plan.md")
                    .to("projects/release-plan.md"),
                Change::new(Marker::Added, "create document", "b.md")
                    .text("a text that is far too long for this line"),
            ],
            &context,
        );
        assert_eq!(
            context.plain(&text),
            format!(
                "  ~ set field        a.md                  status: \"done\"\n\
                 \x20 ~ move document    projects/plan.md\n\
                 \x20   {arrow}  projects/release-plan.md\n\
                 \x20 + create document  b.md\n\
                 \x20   a text that is far too long for this line\n"
            )
        );
    }

    #[test]
    fn one_long_target_does_not_move_every_detail_out() {
        let context = piped();
        let long = "a/".repeat(30) + "note.md";
        let text = change_lines(
            &[
                Change::new(Marker::Changed, "set field", "a.md").text("x: 1"),
                Change::new(Marker::Changed, "set field", long.clone()).text("x: 2"),
            ],
            &context,
        );
        assert_eq!(
            context.plain(&text),
            format!("  ~ set field  a.md      x: 1\n  ~ set field  {long}      x: 2\n")
        );
    }

    #[test]
    fn a_preview_counts_its_changes() {
        let context = piped();
        assert_eq!(context.plain(&change_count(1, &context)), "\n1 change\n");
        assert_eq!(context.plain(&change_count(4, &context)), "\n4 changes\n");
    }

    #[test]
    fn every_marker_and_severity_reads_without_colour() {
        // No colour reaches a pipe, so the glyph and the word carry it alone.
        let context = piped();
        let marks: Vec<String> = [Severity::Pass, Severity::Warning, Severity::Error]
            .iter()
            .map(|severity| context.plain(&severity_mark(*severity, &context)))
            .collect();
        assert_eq!(
            marks.iter().collect::<std::collections::HashSet<_>>().len(),
            3
        );
        let lines = change_lines(
            &[
                Change::new(Marker::Added, "a", "t"),
                Change::new(Marker::Changed, "a", "t"),
                Change::new(Marker::Removed, "a", "t"),
                Change::new(Marker::None, "a", "t"),
            ],
            &context,
        );
        assert_eq!(
            context.plain(&lines),
            "  + a  t\n  ~ a  t\n  - a  t\n    a  t\n"
        );
    }
}
