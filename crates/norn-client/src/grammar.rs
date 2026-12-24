//! Shared option sets for read commands and document selection, and their
//! translation to wire types.
//!
//! Each option set checks its words before any connection and builds the wire
//! value directly; nothing here keeps a parallel model of a request. A command
//! declares the sets it supports with `#[inputs(flatten)]` and calls the
//! matching method in its local `query`:
//!
//! | Set | Options | Wire value |
//! | --- | --- | --- |
//! | [`Filters`] | `--eq`, `--not-eq`, `--where`, `--has`, `--missing`, `--before`, `--after`, `--on`, `--starts-with`, `--ends-with`, `--contains`, `--matches`, `--path`, `--tag`, `--tag-exact`, `--links-to`, `--resolves`, `--has-finding` | `Vec<Predicate>` (a conjunction) |
//! | [`Projection`] | `--col`, `--all-cols` | `Vec<Column>` |
//! | [`Order`] | `--sort`, `--desc` | `Option<Sort>` |
//! | [`Paging`] | `--limit`, `--cursor` | [`PageRequest`] |
//!
//! [`group_keys`] reads `--by` words the same way for `count`.
//!
//! **Built-in words and field names.** `--col`, `--sort` and `--by` take a
//! built-in name spelled as the wire spells it (`body`, `path`, `tag`) or else
//! a frontmatter field. `field:NAME` always names the field, so a field called
//! `body` or `tag` stays reachable.
//!
//! **Values stay text.** Every field value crosses as the text written; the
//! host, against the vault's schema, decides how it compares. A day is the
//! exception: `--on` reads it here, so a malformed one stops before any
//! connection, while `today` crosses as the word for the host to read. No schema is
//! fetched to check a field name: the host reports an unknown one as an
//! unsatisfied part.

use std::ffi::OsString;

use loomcli_core::{Error, Inputs, OptionClaim, Plugin};
use norn_wire::{
    Column, Cursor, Direction, FindingFamily, FindingSelector, GroupKey, OnDay, Predicate,
    ResolutionTarget, Severity, Sort, SortKey,
};
use serde_json::Value;

use super::usage;

pub(crate) const FIELD_FLAG_HELP: &str = "Use --FIELD VALUE for literal equality. \
    Both --type note and --type=note mean --eq type:note. Command and global options \
    take precedence. Use --eq tag:work for a field named tag, --eq on:VALUE \
    for one named on, and --eq contains:VALUE for one named contains. An unknown field \
    makes the request unsatisfied (exit 3).";

/// Only the four reads accept free field names. Loom offers an undeclared
/// long option here after routing and checks the value before applying the
/// replacement. Keep the native word intact for the same decoding as `--eq`.
pub(crate) fn field_flags() -> Plugin {
    Plugin::new("norn/field-flags").on_unknown_option(|option| {
        let [command] = option.path else {
            return Ok(None);
        };
        if !matches!(command.as_str(), "find" | "count" | "search" | "validate") {
            return Ok(None);
        }
        // A colon in the name would silently change the key at the first
        // FIELD:VALUE split. Such keys can still be written with `--where`.
        let field = &option.spelling[2..];
        if field == "fields" || field.contains(':') || field.contains(char::is_control) {
            return Ok(None);
        }
        let mut word = OsString::from(format!("--eq={field}:"));
        if let Some(value) = option.value {
            word.push(value);
        }
        Ok(Some(OptionClaim::string().remap([word])))
    })
}

/// The conjunction a request filters by. Repeat any option to add a part.
#[derive(Inputs)]
#[inputs(option_set)]
pub(crate) struct Filters {
    /// Match a literal FIELD:VALUE.
    #[option]
    pub(crate) eq: Vec<String>,
    /// Exclude documents whose FIELD holds VALUE, as FIELD:VALUE.
    #[option(name = "not-eq")]
    pub(crate) not_eq: Vec<String>,
    /// Match KEY=VALUE or any value in a bracketed list.
    #[option(name = "where")]
    pub(crate) clauses: Vec<String>,
    /// Require that FIELD holds a value other than null.
    #[option]
    pub(crate) has: Vec<String>,
    /// Require that FIELD is absent or null.
    #[option]
    pub(crate) missing: Vec<String>,
    /// Require a FIELD:VALUE value that sorts before VALUE.
    #[option]
    pub(crate) before: Vec<String>,
    /// Require a FIELD:VALUE value that sorts after VALUE.
    #[option]
    pub(crate) after: Vec<String>,
    /// Require a date in FIELD written on a day, as FIELD:YYYY-MM-DD or
    /// FIELD:today.
    #[option]
    pub(crate) on: Vec<String>,
    /// Require a FIELD value or list item that starts with VALUE, as
    /// FIELD:VALUE. Case counts, and no character is a wildcard.
    #[option(name = "starts-with")]
    pub(crate) starts_with: Vec<String>,
    /// Require a FIELD value or list item that ends with VALUE, as FIELD:VALUE.
    #[option(name = "ends-with")]
    pub(crate) ends_with: Vec<String>,
    /// Require a FIELD value or list item that contains VALUE, as FIELD:VALUE.
    /// Use --matches to search body text.
    #[option]
    pub(crate) contains: Vec<String>,
    /// Require a full-text match for QUERY. Quote a hyphenated term as
    /// --matches='"-draft"'.
    #[option]
    pub(crate) matches: Vec<String>,
    /// Require a path matching GLOB.
    #[option]
    pub(crate) path: Vec<String>,
    /// Require the tag NAME or a tag nested under it, such as NAME/part.
    /// Omit the #.
    #[option]
    pub(crate) tag: Vec<String>,
    /// Require the tag NAME itself, not a tag nested under it.
    #[option(name = "tag-exact")]
    pub(crate) tag_exact: Vec<String>,
    /// Require a link resolving to the one document TARGET names.
    #[option(name = "links-to")]
    pub(crate) links_to: Vec<String>,
    /// Require the document TARGET resolves to. Only find and set answer it;
    /// count, validate and search report it as unsatisfied, and repair
    /// refuses it.
    #[option]
    pub(crate) resolves: Vec<String>,
    /// Require a finding of KIND, such as link/broken, or of a family, such as
    /// 'link/*'.
    #[option(name = "has-finding")]
    pub(crate) has_finding: Vec<String>,
}

impl Filters {
    /// The conjunction, in option order: every `--eq`, then every `--not-eq`,
    /// and so on down the declaration. A conjunction does not depend on order.
    pub(crate) fn predicates(&self) -> Result<Vec<Predicate>, Error> {
        let mut parts = Vec::new();
        for pair in &self.eq {
            let (key, value) = field_pair(pair, "--eq")?;
            parts.push(Predicate::equal_to(key, value));
        }
        for pair in &self.not_eq {
            let (key, value) = field_pair(pair, "--not-eq")?;
            parts.push(Predicate::not_equal_to(key, value));
        }
        for clause in &self.clauses {
            parts.push(parse_where(clause)?);
        }
        for key in &self.has {
            parts.push(Predicate::has(field_name(key, "--has")?));
        }
        for key in &self.missing {
            parts.push(Predicate::missing(field_name(key, "--missing")?));
        }
        for pair in &self.before {
            let (key, value) = field_pair(pair, "--before")?;
            parts.push(Predicate::before(key, value));
        }
        for pair in &self.after {
            let (key, value) = field_pair(pair, "--after")?;
            parts.push(Predicate::after(key, value));
        }
        for pair in &self.on {
            let (key, day) = pair
                .split_once(':')
                .filter(|(key, _)| !key.is_empty())
                .ok_or_else(|| usage("Use --on FIELD:YYYY-MM-DD or --on FIELD:today."))?;
            let day: OnDay = day
                .parse()
                .map_err(|problem| usage(format!("{problem}.")))?;
            parts.push(Predicate::on(key, day));
        }
        for pair in &self.starts_with {
            let (key, value) = partial_pair(pair, "--starts-with")?;
            parts.push(Predicate::starts_with(key, value));
        }
        for pair in &self.ends_with {
            let (key, value) = partial_pair(pair, "--ends-with")?;
            parts.push(Predicate::ends_with(key, value));
        }
        for pair in &self.contains {
            let (key, value) = partial_pair(pair, "--contains")?;
            parts.push(Predicate::contains(key, value));
        }
        for query in &self.matches {
            parts.push(Predicate::matches(nonempty(query, "--matches QUERY")?));
        }
        for glob in &self.path {
            parts.push(Predicate::path(nonempty(glob, "--path GLOB")?));
        }
        for name in &self.tag {
            parts.push(Predicate::tag(tag_name(name, "--tag NAME")?));
        }
        for name in &self.tag_exact {
            parts.push(Predicate::tag_exact(tag_name(name, "--tag-exact NAME")?));
        }
        for target in &self.links_to {
            parts.push(Predicate::links_to(resolution_target(
                target,
                "--links-to",
            )?));
        }
        for target in &self.resolves {
            parts.push(Predicate::resolves(resolution_target(
                target,
                "--resolves",
            )?));
        }
        for kind in &self.has_finding {
            parts.push(Predicate::has_finding(finding_selector(kind)?));
        }
        Ok(parts)
    }
}

/// `FIELD:VALUE`, split at the first colon. The value may be empty and keeps
/// every other character, colons and leading hyphens included.
fn field_pair<'a>(pair: &'a str, option: &str) -> Result<(&'a str, &'a str), Error> {
    pair.split_once(':')
        .filter(|(key, _)| !key.is_empty())
        .ok_or_else(|| usage(format!("Use {option} FIELD:VALUE.")))
}

/// [`field_pair`] for a partial match, whose value may not be empty: every
/// value starts with, ends with and contains the empty text, so an unset shell
/// variable would select every note holding the field.
fn partial_pair<'a>(pair: &'a str, option: &str) -> Result<(&'a str, &'a str), Error> {
    let (key, value) = field_pair(pair, option)?;
    if value.is_empty() {
        return Err(usage(format!(
            "Supply text to match: {option} FIELD:VALUE. Use --has FIELD for any value."
        )));
    }
    Ok((key, value))
}

fn field_name<'a>(key: &'a str, option: &str) -> Result<&'a str, Error> {
    nonempty(key, &format!("{option} FIELD"))
}

/// A tag's name, written with or without its `#`.
fn tag_name<'a>(name: &'a str, shape: &str) -> Result<&'a str, Error> {
    nonempty(name.strip_prefix('#').unwrap_or(name), shape)
}

fn nonempty<'a>(word: &'a str, shape: &str) -> Result<&'a str, Error> {
    if word.is_empty() {
        return Err(usage(format!("Supply a value: {shape}.")));
    }
    Ok(word)
}

pub(crate) fn assignment<'a>(pair: &'a str, option: &str) -> Result<(&'a str, &'a str), Error> {
    pair.split_once('=')
        .filter(|(key, _)| !key.is_empty())
        .ok_or_else(|| usage(format!("Use {option} FIELD=VALUE.")))
}

/// A target as a link writes one: `note`, `folder/note`, `note#Heading` or
/// `note#^block`.
pub(crate) fn resolution_target(text: &str, option: &str) -> Result<ResolutionTarget, Error> {
    ResolutionTarget::new(text).map_err(|e| {
        usage(format!(
            "{} Use {option} with a document name or path, optionally followed by #Heading or #^block.",
            norn_console::literal(&e.to_string()).trim_end_matches('.').to_owned() + "."
        ))
    })
}

pub(crate) fn finding_selector(kind: &str) -> Result<FindingSelector, Error> {
    FindingSelector::try_from(kind).map_err(|_| {
        let families = FindingFamily::ALL.map(|family| family.as_str()).join(", ");
        usage(format!(
            "Unknown finding kind {}. Use a kind such as link/broken or \
             document/undeclared-tag, link/missing-anchor, or a whole family: {families}.",
            serde_json::json!(kind)
        ))
    })
}

fn parse_where(clause: &str) -> Result<Predicate, Error> {
    let (key, value) = clause
        .split_once('=')
        .filter(|(key, _)| !key.trim().is_empty())
        .ok_or_else(|| usage("Use --where KEY=VALUE."))?;
    let syntax = value.trim();
    if is_wikilink(syntax) {
        return Ok(Predicate::equal_to(key, syntax));
    }
    if let Some(list) = syntax.strip_prefix('[') {
        let list = list.strip_suffix(']').ok_or_else(invalid_list)?;
        return Ok(Predicate::in_any(key, list_items(list)?));
    }
    let literal = if syntax.starts_with('"') {
        serde_json::from_str::<String>(syntax)
            .map_err(|_| usage("Use a complete double-quoted string for --where."))?
    } else {
        value.to_owned()
    };
    Ok(Predicate::equal_to(key, literal))
}

/// Whether a `--where` value is one wikilink, `[[…]]`, which is the value
/// itself: a list holds no list, so the spelling is free to mean the link. A
/// quoted word just inside the brackets is a list nested in a list, not a link.
fn is_wikilink(syntax: &str) -> bool {
    syntax
        .strip_prefix("[[")
        .and_then(|rest| rest.strip_suffix("]]"))
        .is_some_and(|inner| {
            !inner.is_empty() && !inner.contains(['[', ']']) && !inner.trim_start().starts_with('"')
        })
}

fn list_items(mut list: &str) -> Result<Vec<String>, Error> {
    let mut values = Vec::new();
    loop {
        list = list.trim_start();
        let (value, rest) = if list.starts_with('"') {
            // Read one string token so the next comma outside its quotes is the separator.
            let mut tokens = serde_json::Deserializer::from_str(list).into_iter::<String>();
            let value = tokens
                .next()
                .and_then(Result::ok)
                .ok_or_else(invalid_list)?;
            (value, &list[tokens.byte_offset()..])
        } else {
            let (bare, rest) = list.split_at(list.find(',').unwrap_or(list.len()));
            let bare = bare.trim_end();
            if bare.is_empty() || bare.contains(['[', ']', '"']) {
                return Err(invalid_list());
            }
            (bare.to_owned(), rest)
        };
        values.push(value);
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Ok(values);
        }
        list = rest.strip_prefix(',').ok_or_else(invalid_list)?;
    }
}

fn invalid_list() -> Error {
    usage("Use a nonempty, flat, comma-separated list for --where.")
}

/// A built-in name, or the frontmatter field a word names.
enum Word<'a> {
    BuiltIn(&'a str),
    Field(&'a str),
}

/// `field:NAME` names the field NAME; a word in `built_ins` names itself; any
/// other word is a field.
fn word<'a>(text: &'a str, built_ins: &[&str], option: &str) -> Result<Word<'a>, Error> {
    if let Some(name) = text.strip_prefix("field:") {
        return Ok(Word::Field(nonempty(
            name,
            &format!("{option} field:NAME"),
        )?));
    }
    let text = nonempty(text, &format!("{option} NAME"))?;
    Ok(if built_ins.contains(&text) {
        Word::BuiltIn(text)
    } else {
        Word::Field(text)
    })
}

/// The columns a row carries.
#[derive(Inputs)]
#[inputs(option_set)]
pub(crate) struct Projection {
    /// Add a column: path, fields, body, links, headings, blocks, tags,
    /// findings, content_hash, or a frontmatter field (field:NAME for a field
    /// with one of those names). Repeat to add columns.
    #[option]
    pub(crate) col: Vec<String>,
    /// Project every column.
    #[option(name = "all-cols")]
    pub(crate) all_cols: bool,
}

pub(crate) const COLUMNS: [&str; 9] = [
    "path",
    "fields",
    "body",
    "links",
    "headings",
    "blocks",
    "tags",
    "findings",
    "content_hash",
];

impl Projection {
    /// The columns in the order written. Empty leaves the default to the verb.
    pub(crate) fn columns(&self) -> Result<Vec<Column>, Error> {
        if self.all_cols {
            if !self.col.is_empty() {
                return Err(usage("Use --col or --all-cols, not both."));
            }
            return Ok(vec![
                Column::fields(),
                Column::body(),
                Column::links(),
                Column::headings(),
                Column::blocks(),
                Column::tags(),
                Column::findings(),
                Column::content_hash(),
            ]);
        }
        self.col
            .iter()
            .map(|text| {
                Ok(match word(text, &COLUMNS, "--col")? {
                    Word::Field(key) => Column::field(key),
                    Word::BuiltIn("path") => Column::path(),
                    Word::BuiltIn("fields") => Column::fields(),
                    Word::BuiltIn("body") => Column::body(),
                    Word::BuiltIn("links") => Column::links(),
                    Word::BuiltIn("headings") => Column::headings(),
                    Word::BuiltIn("blocks") => Column::blocks(),
                    Word::BuiltIn("tags") => Column::tags(),
                    Word::BuiltIn("findings") => Column::findings(),
                    Word::BuiltIn(_) => Column::content_hash(),
                })
            })
            .collect()
    }
}

/// The order rows come back in.
#[derive(Inputs)]
#[inputs(option_set)]
pub(crate) struct Order {
    /// Sort by path or a frontmatter field (field:path for a field named path).
    #[option]
    pub(crate) sort: Option<String>,
    /// Sort descending. Without --sort, sorts by path descending.
    #[option]
    pub(crate) desc: bool,
}

impl Order {
    /// `None` leaves the verb's default order, path ascending.
    pub(crate) fn sort(&self) -> Result<Option<Sort>, Error> {
        let direction = if self.desc {
            Direction::Descending
        } else {
            Direction::Ascending
        };
        let key = match self.sort.as_deref() {
            None if !self.desc => return Ok(None),
            None => SortKey::path(),
            Some(text) => match word(text, &["path"], "--sort")? {
                Word::BuiltIn(_) => SortKey::path(),
                Word::Field(key) => SortKey::field(key),
            },
        };
        Ok(Some(Sort::new(key, direction)))
    }
}

/// `--by` words as group keys, in the order written: `tag` groups by tag,
/// any other word (or `field:NAME`) by that field.
pub(crate) fn group_keys(by: &[String]) -> Result<Vec<GroupKey>, Error> {
    by.iter()
        .map(|text| {
            Ok(match word(text, &["tag"], "--by")? {
                Word::BuiltIn(_) => GroupKey::tag(),
                Word::Field(key) => GroupKey::field(key),
            })
        })
        .collect()
}

/// Finding selection shared by validate and repair.
#[derive(Default, Inputs)]
#[inputs(option_set)]
pub(crate) struct Findings {
    /// Select findings of this kind, such as link/broken. Repeat for several
    /// kinds. link/missing-anchor selects missing headings and missing blocks.
    /// A quoted family such as 'link/*' selects every kind in it, including
    /// kinds later versions add. Families: directory, document, field, link.
    #[option]
    pub(crate) kind: Vec<String>,
    /// Select findings about the frontmatter field NAME, such as a missing or
    /// disallowed value. Repeat for several fields. Use --missing NAME to
    /// select documents instead.
    #[option]
    pub(crate) field: Vec<String>,
    /// Select findings about a link written to TEXT, even one that resolves
    /// to nothing. note also matches note#Heading, while note#Heading matches
    /// only that. Brackets are optional. Write a heading as findings show it:
    /// note#My Part, not note#My%20Part. Repeat for several targets.
    #[option]
    pub(crate) target: Vec<String>,
    /// Select findings at exactly this severity, error or warning. Omit it for
    /// both. warning leaves errors out, so check for them separately.
    #[option]
    pub(crate) severity: Option<String>,
    /// Select only findings citing this schema rule.
    #[option]
    pub(crate) rule: Option<String>,
}

impl Findings {
    pub(crate) fn kinds(&self) -> Result<Vec<FindingSelector>, Error> {
        self.kind
            .iter()
            .map(|kind| finding_selector(kind))
            .collect()
    }

    /// The fields, sent as written: the host knows which ones the vault has.
    pub(crate) fn fields(&self) -> Result<Vec<String>, Error> {
        if self.field.iter().any(String::is_empty) {
            return Err(usage("Name a frontmatter field after --field."));
        }
        Ok(self.field.clone())
    }

    /// The link targets, sent as written: the host reads the link syntax.
    pub(crate) fn targets(&self) -> Result<Vec<String>, Error> {
        if self.target.iter().any(String::is_empty) {
            return Err(usage(
                "Name a link target after --target, as a finding shows it.",
            ));
        }
        Ok(self.target.clone())
    }

    pub(crate) fn severity(&self) -> Result<Option<Severity>, Error> {
        self.severity
            .as_deref()
            .map(|word| {
                Severity::try_from(word).map_err(|_| {
                    usage(format!(
                        "Unknown severity {}. Use error or warning.",
                        serde_json::json!(word)
                    ))
                })
            })
            .transpose()
    }

    pub(crate) fn rule(&self) -> Result<Option<String>, Error> {
        if self.rule.as_deref() == Some("") {
            return Err(usage("Name a schema rule after --rule."));
        }
        Ok(self.rule.clone())
    }
}

/// One page's bounds.
#[derive(Inputs)]
#[inputs(option_set)]
pub(crate) struct Paging {
    /// Set the page or batch size.
    #[option]
    pub(crate) limit: Option<String>,
    /// Continue from the cursor the previous page printed.
    #[option]
    pub(crate) cursor: Option<String>,
}

/// One page's bounds as the wire carries them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PageRequest {
    pub(crate) limit: Option<u32>,
    pub(crate) after: Option<Cursor>,
}

impl Paging {
    /// The bounds, each checked locally. A cursor is the opaque string a page
    /// returned, passed back unchanged.
    pub(crate) fn page(&self) -> Result<PageRequest, Error> {
        let limit = self
            .limit
            .as_ref()
            .map(|limit| {
                limit
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| usage("Supply a positive integer for --limit."))
            })
            .transpose()?;
        let after = self
            .cursor
            .as_ref()
            .map(|cursor| {
                // Count previously printed its cursor as a JSON string. Accept
                // that spelling too, so saved continuations still work.
                if cursor.trim_start().starts_with('"') {
                    serde_json::from_str(cursor)
                } else {
                    serde_json::from_value(Value::String(cursor.clone()))
                }
                .map_err(|_| usage("Use the cursor the previous page printed, unchanged."))
            })
            .transpose()?;
        Ok(PageRequest { limit, after })
    }

    /// Whether either bound was supplied.
    pub(crate) fn is_set(&self) -> bool {
        self.limit.is_some() || self.cursor.is_some()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use norn_wire::FindingKind;

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    pub(crate) fn no_filters() -> Filters {
        Filters {
            eq: vec![],
            not_eq: vec![],
            clauses: vec![],
            has: vec![],
            missing: vec![],
            before: vec![],
            after: vec![],
            on: vec![],
            starts_with: vec![],
            ends_with: vec![],
            contains: vec![],
            matches: vec![],
            path: vec![],
            tag: vec![],
            tag_exact: vec![],
            links_to: vec![],
            resolves: vec![],
            has_finding: vec![],
        }
    }

    /// A local failure's message, as the diagnostic shows it.
    pub(crate) fn message(error: Error) -> String {
        use loomcli_core::FailureFacts as _;
        error
            .failure()
            .map(|failure| failure.message().to_owned())
            .unwrap_or_default()
    }

    /// Run the command's actual Inputs through Loom and check the typed query
    /// before any host could answer two different predicates with the same rows.
    pub(crate) async fn check_field_equality<I: Inputs>(
        command: &[&str],
        check: fn(I, norn_wire::VaultAddress, Predicate),
    ) {
        use loomcli_core::{Application, Command, Context};
        use norn_wire::{VaultAddress, VaultName};

        let app = Application::new("norn").plugins([field_flags()]).command(
            Command::new(command[0])
                .inputs::<I>()
                .action(move |ctx: Context<I>| async move {
                    let vault = VaultAddress::name(VaultName::new("notes").unwrap());
                    check(ctx.inputs, vault, Predicate::equal_to("type", "note"));
                    Ok(())
                }),
        );
        for filter in [
            &["--eq", "type:note"][..],
            &["--where", "type=note"],
            &["--type", "note"],
            &["--type=note"],
        ] {
            let argv = command.iter().chain(filter).map(OsString::from).collect();
            let exit = app.run(norn_console::options_with_argv(argv)).await;
            assert_eq!(exit.get(), 0, "{command:?} {filter:?}");
        }
    }

    #[tokio::test]
    async fn field_flags_feed_the_same_ordered_literal_predicates_as_explicit_equality() {
        use loomcli_core::{Application, Command, Context};

        let app = Application::new("norn")
            .plugins([field_flags()])
            .globals::<crate::Globals>()
            .command(Command::new("find").inputs::<Filters>().action(
                |ctx: Context<Filters>| async move {
                    assert_eq!(ctx.globals::<crate::Globals>()?.port, Some(4100));
                    assert_eq!(
                        ctx.inputs.predicates()?,
                        [
                            Predicate::equal_to("type", "note"),
                            Predicate::equal_to("tag", "literal"),
                            Predicate::equal_to("type", "[draft,review]"),
                            Predicate::equal_to("port", "001"),
                            Predicate::equal_to("fields", "true"),
                            Predicate::equal_to("Project-ID", " -a:b=c "),
                            Predicate::equal_to("status", "-draft"),
                            Predicate::equal_to("empty", ""),
                            Predicate::tag("work"),
                        ]
                    );
                    Ok(())
                },
            ));
        let argv = [
            "find",
            "--type",
            "note",
            "--tag",
            "work",
            "--eq",
            "tag:literal",
            "--type=[draft,review]",
            "--port",
            "4100",
            "--eq",
            "port:001",
            "--eq",
            "fields:true",
            "--Project-ID",
            " -a:b=c ",
            "--status=-draft",
            "--empty=",
        ];
        let options =
            norn_console::options_with_argv(argv.into_iter().map(OsString::from).collect());
        assert_eq!(app.run(options).await.get(), 0);
    }

    #[test]
    fn where_values_produce_text_predicates_and_preserve_quoted_items() {
        let options = Filters {
            eq: words(&["label:[draft]"]),
            clauses: words(&[
                "tags=[a,b]",
                "status=[draft]",
                r#"status="[draft]""#,
                r#"title=["Smith, J.","Jones, A."]"#,
                r#"code=[ 001 , true , "  spaced, text  ", "", "[literal]" ]"#,
                r#"title=["She said \"hi\"","C:\\Docs"]"#,
                "label= x=y ",
            ]),
            ..no_filters()
        };
        assert_eq!(
            options.predicates().unwrap(),
            [
                Predicate::equal_to("label", "[draft]"),
                Predicate::in_any("tags", ["a", "b"].map(str::to_owned)),
                Predicate::in_any("status", ["draft".to_owned()]),
                Predicate::equal_to("status", "[draft]"),
                Predicate::in_any("title", ["Smith, J.", "Jones, A."].map(str::to_owned)),
                Predicate::in_any(
                    "code",
                    ["001", "true", "  spaced, text  ", "", "[literal]"].map(str::to_owned),
                ),
                Predicate::in_any("title", [r#"She said "hi""#, r"C:\Docs"].map(str::to_owned)),
                Predicate::equal_to("label", " x=y "),
            ]
        );
    }

    #[test]
    fn a_where_value_that_is_one_wikilink_is_the_link_rather_than_a_list() {
        let filters = Filters {
            clauses: words(&[
                "project=[[beta]]",
                "project= [[beta#h|x]] ",
                r#"related=["[[a]]","[[b]]"]"#,
                "related=[a,b]",
            ]),
            ..no_filters()
        };
        assert_eq!(
            filters.predicates().unwrap(),
            [
                Predicate::equal_to("project", "[[beta]]"),
                Predicate::equal_to("project", "[[beta#h|x]]"),
                Predicate::in_any("related", ["[[a]]", "[[b]]"].map(str::to_owned)),
                Predicate::in_any("related", ["a", "b"].map(str::to_owned)),
            ]
        );
        for wrong in [
            "[[]]",
            "[[a],[b]]",
            "[[[a]]]",
            "[[a]],[[b]]",
            r#"[["a","b"]]"#,
        ] {
            let filters = Filters {
                clauses: vec![format!("related={wrong}")],
                ..no_filters()
            };
            assert!(filters.predicates().is_err(), "{wrong}");
        }
    }

    #[test]
    fn every_filter_option_builds_its_wire_part_and_repeats_conjoin() {
        let options = Filters {
            eq: words(&["status:draft", "status:-dash", "url:http://x:1", "empty:"]),
            not_eq: words(&["type:note"]),
            clauses: words(&["topic=[a]"]),
            has: words(&["due"]),
            missing: words(&["owner"]),
            before: words(&["due:2026-01-01"]),
            after: words(&["due:2025-01-01"]),
            on: words(&["due:2026-12-21", "start:today", "on:2028-02-29"]),
            starts_with: words(&["tags:release:", "starts-with:-x"]),
            ends_with: words(&["title: draft "]),
            contains: words(&["title:50%_[a]", "tags:a", "tags:b"]),
            matches: words(&["-negated words", "plain"]),
            path: words(&["archive/**"]),
            tag: words(&["#Work", "draft"]),
            tag_exact: words(&["#Work", "area/"]),
            links_to: words(&["beta"]),
            resolves: words(&["notes/alpha#Intro"]),
            has_finding: words(&["link/broken", "link/missing-anchor"]),
        };
        let target = |text| ResolutionTarget::new(text).unwrap();
        assert_eq!(
            options.predicates().unwrap(),
            [
                Predicate::equal_to("status", "draft"),
                Predicate::equal_to("status", "-dash"),
                Predicate::equal_to("url", "http://x:1"),
                Predicate::equal_to("empty", ""),
                Predicate::not_equal_to("type", "note"),
                Predicate::in_any("topic", ["a".to_owned()]),
                Predicate::has("due"),
                Predicate::missing("owner"),
                Predicate::before("due", "2026-01-01"),
                Predicate::after("due", "2025-01-01"),
                Predicate::on("due", "2026-12-21".parse::<OnDay>().unwrap()),
                Predicate::on("start", OnDay::Today),
                Predicate::on("on", "2028-02-29".parse::<OnDay>().unwrap()),
                Predicate::starts_with("tags", "release:"),
                Predicate::starts_with("starts-with", "-x"),
                Predicate::ends_with("title", " draft "),
                Predicate::contains("title", "50%_[a]"),
                Predicate::contains("tags", "a"),
                Predicate::contains("tags", "b"),
                Predicate::matches("-negated words"),
                Predicate::matches("plain"),
                Predicate::path("archive/**"),
                Predicate::tag("Work"),
                Predicate::tag("draft"),
                Predicate::tag_exact("Work"),
                Predicate::tag_exact("area/"),
                Predicate::links_to(target("beta")),
                Predicate::resolves(target("notes/alpha#Intro")),
                Predicate::has_finding(FindingKind::Broken),
                Predicate::has_finding(FindingSelector::MissingAnchor),
            ]
        );
    }

    #[test]
    fn malformed_filters_name_the_option_before_dispatch() {
        let on = |word: &str| Filters {
            on: words(&[word]),
            ..no_filters()
        };
        let starts_with = |word: &str| Filters {
            starts_with: words(&[word]),
            ..no_filters()
        };
        let ends_with = |word: &str| Filters {
            ends_with: words(&[word]),
            ..no_filters()
        };
        let contains = |word: &str| Filters {
            contains: words(&[word]),
            ..no_filters()
        };
        let cases: [(Filters, &str); 21] = [
            (starts_with("title"), "--starts-with FIELD:VALUE"),
            (
                Filters {
                    tag: words(&["#"]),
                    ..no_filters()
                },
                "--tag NAME",
            ),
            (
                Filters {
                    tag_exact: words(&[""]),
                    ..no_filters()
                },
                "--tag-exact NAME",
            ),
            (ends_with(":x"), "--ends-with FIELD:VALUE"),
            (
                starts_with("title:"),
                "text to match: --starts-with FIELD:VALUE",
            ),
            (
                ends_with("title:"),
                "text to match: --ends-with FIELD:VALUE",
            ),
            (contains("title:"), "text to match: --contains FIELD:VALUE"),
            (on("due"), "--on FIELD:YYYY-MM-DD"),
            (on(":today"), "--on FIELD:today"),
            (on("due:"), "write a real date as YYYY-MM-DD"),
            (on("due:2026-02-30"), "\"2026-02-30\" is not a calendar day"),
            (on("due:2026-12-21T00:00:00Z"), "or the word today"),
            (on("due:tomorrow"), "or the word today"),
            (
                Filters {
                    eq: words(&["bad"]),
                    ..no_filters()
                },
                "--eq FIELD:VALUE",
            ),
            (
                Filters {
                    eq: words(&[":x"]),
                    ..no_filters()
                },
                "--eq FIELD:VALUE",
            ),
            (
                Filters {
                    not_eq: words(&["bad"]),
                    ..no_filters()
                },
                "--not-eq",
            ),
            (
                Filters {
                    before: words(&["due"]),
                    ..no_filters()
                },
                "--before",
            ),
            (
                Filters {
                    has: words(&[""]),
                    ..no_filters()
                },
                "--has",
            ),
            (
                Filters {
                    matches: words(&[""]),
                    ..no_filters()
                },
                "--matches",
            ),
            (
                Filters {
                    links_to: words(&[""]),
                    ..no_filters()
                },
                "--links-to",
            ),
            (
                Filters {
                    has_finding: words(&["nope"]),
                    ..no_filters()
                },
                "finding kind",
            ),
        ];
        for (options, expected) in cases {
            let text = message(options.predicates().unwrap_err());
            assert!(text.contains(expected), "{expected}: {text}");
        }
    }

    #[test]
    fn columns_name_built_ins_fields_and_escaped_fields() {
        let projection = Projection {
            col: words(&[
                "status",
                "body",
                "field:body",
                "links",
                "path",
                "fields",
                "content_hash",
                "field:content_hash",
            ]),
            all_cols: false,
        };
        assert_eq!(
            projection.columns().unwrap(),
            [
                Column::field("status"),
                Column::body(),
                Column::field("body"),
                Column::links(),
                Column::path(),
                Column::fields(),
                Column::content_hash(),
                Column::field("content_hash"),
            ]
        );
        let all = Projection {
            col: vec![],
            all_cols: true,
        };
        assert_eq!(all.columns().unwrap().len(), 8);
        assert!(all.columns().unwrap().contains(&Column::content_hash()));
        assert!(!all.columns().unwrap().contains(&Column::path()));
        let both = Projection {
            col: words(&["status"]),
            all_cols: true,
        };
        assert!(message(both.columns().unwrap_err()).contains("--all-cols"));
        let empty = Projection {
            col: words(&["field:"]),
            all_cols: false,
        };
        assert!(message(empty.columns().unwrap_err()).contains("--col"));
    }

    #[test]
    fn group_keys_keep_order_and_read_tag_as_the_tag_grouping() {
        assert_eq!(
            group_keys(&words(&["status", "tag", "field:tag"])).unwrap(),
            [
                GroupKey::field("status"),
                GroupKey::tag(),
                GroupKey::field("tag")
            ]
        );
        assert!(group_keys(&words(&[""])).is_err());
    }

    #[test]
    fn order_defaults_to_the_verb_and_reads_path_and_fields() {
        let order = |sort: Option<&str>, desc| Order {
            sort: sort.map(str::to_owned),
            desc,
        };
        assert_eq!(order(None, false).sort().unwrap(), None);
        assert_eq!(
            order(None, true).sort().unwrap(),
            Some(Sort::new(SortKey::path(), Direction::Descending))
        );
        assert_eq!(
            order(Some("due"), false).sort().unwrap(),
            Some(Sort::new(SortKey::field("due"), Direction::Ascending))
        );
        assert_eq!(
            order(Some("field:path"), true).sort().unwrap(),
            Some(Sort::new(SortKey::field("path"), Direction::Descending))
        );
        assert_eq!(
            order(Some("path"), false).sort().unwrap(),
            Some(Sort::new(SortKey::path(), Direction::Ascending))
        );
    }

    #[test]
    fn paging_reads_a_positive_limit_and_the_opaque_cursor_unchanged() {
        let paging = |limit: Option<&str>, cursor: Option<&str>| Paging {
            limit: limit.map(str::to_owned),
            cursor: cursor.map(str::to_owned),
        };
        assert_eq!(paging(None, None).page().unwrap(), PageRequest::default());
        assert_eq!(paging(Some("5"), None).page().unwrap().limit, Some(5));
        for bad in ["0", "-1", "x", ""] {
            assert!(paging(Some(bad), None).page().is_err(), "{bad}");
        }
        let text = message(paging(None, Some("not-a-cursor")).page().unwrap_err());
        assert!(text.contains("cursor"), "{text}");
        // Quoting a malformed cursor still fails locally.
        assert!(paging(None, Some("\"abc\"")).page().is_err());
    }
}
