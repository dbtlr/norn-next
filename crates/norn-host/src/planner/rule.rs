//! Creation by rule: each `create_by_rule` turned, at planning, into the one
//! `create_document` its rule makes, with a concrete path and composed
//! content.
//!
//! **Expanded before anything is ordered, as a folder move is.** A
//! `create_by_rule` names no path until its rule fills one, so planning
//! expands it one for one, at its place in the plan, into an ordinary
//! `create_document` that keeps the operation's identifier, requirements,
//! conditions and footnote. What follows — ordering, composition, vacancy,
//! the applier's schema check and its exclusive create — plans and judges
//! that create as it would any. A resolved plan carries only the concrete
//! create, so every template value is fixed at planning, and a resolved plan
//! sent back writes exactly the path and the bytes it was previewed with,
//! however the clock or the vault has moved since.
//!
//! **Re-planning never renumbers.** A resolved plan the applier refuses
//! answers a fresh plan of its operations, and those are the concrete
//! creates, never the rule, so the fresh plan cannot allocate again: a
//! caller that wants a new number re-sends its operations, which plan anew.
//! A resolved plan re-sent writes the path it was previewed with, which may
//! be a number freed after the preview — the resolved plan takes precedence
//! over what allocating now would give. Two writers landing identical bytes
//! at one name land one document: the second finds its create already
//! landed and is reported found, not wrote.
//!
//! **The rules are the schema the plan is judged under**: the entry's pinned
//! schema, the one its plan ground carries and the applier's schema check
//! judges a composed result by ([`Rules`]). A rule name the schema does not
//! declare, and a creation naming no rule where the schema declares no inbox,
//! do not resolve.
//!
//! **One clock reading per plan.** The clock is read the first time a
//! creation of the plan needs it — a creation by rule whose target, filled
//! defaults or filled body read it, and any creation where a rule default
//! reading a clock token is proposed for a field or compared with a filled
//! value, even one that then turns out to conflict — and never for a plan
//! whose creations need none, so a creation reading no clock token never
//! depends on the clock; every template and every default of the plan fills
//! from that one reading. A clock outside the
//! years `{{date}}` can write leaves every creation of the plan that needs
//! it unresolved, saying so.
//!
//! **One locale per plan.** A format is written in the schema's `locale`,
//! else the host's, read the first time a format is filled and never for a
//! plan that fills none. A resolved plan carries the filled text, so a locale
//! changed since the preview changes nothing it lands.
//!
//! **What a caller supplies is judged against the rule.** Every variable the
//! rule declares must be supplied, and none it does not declare may be: a
//! variable the rule would not read is left unresolved rather than dropped.
//! The inbox declares none. A value that would break the target's path — one
//! a [`FillError`](norn_config::schema::FillError) names — leaves the
//! operation unresolved naming the token and the value, or the path it
//! filled to.
//!
//! **The path first, then the text.** The target is filled, its number
//! allocated, and only then is the rule's text filled, `{{title}}` reading
//! the file name of that finished path.
//!
//! **The document's text** ([`composed`]): the rule's frontmatter defaults,
//! each string scalar filled as a template and every type and order kept,
//! then the caller's fields laid over them — a field the defaults hold keeps
//! its place and takes the caller's value, and a new one follows in the
//! caller's order. A caller's value is typed and written as it is, never
//! filled as a template, converted one to one as a `set`'s value is. The body
//! is the caller's where it sends one, else the rule's body template filled,
//! else empty. The inbox has neither frontmatter defaults nor a body
//! template, so a capture is the caller's fields and body before the rule
//! defaults.
//!
//! **Then the rule defaults** ([`defaulted`]): the schema rules matching the
//! document fill each required field its caller and its creation rule left
//! out, to a fixpoint ([`VaultSchema::fill_rule_defaults`]), each set into
//! the composed document as a `set` writes a field. A key either sends is
//! theirs, null included: **omit a key to take its default; send null to ask
//! for no value**, which the write gate judges — a required field held null
//! refuses as missing — and no line the caller sent is rewritten. A document created at a
//! path takes the same chain, its own frontmatter its caller's values. A
//! disagreement leaves the creation unresolved as
//! [`UnresolvedReason::DefaultsConflict`], naming each field and every
//! candidate with its rules, and a default read from a capture bound several
//! ways as [`UnresolvedReason::AmbiguousCapture`]. The document is written
//! through `norn-text`'s one renderer, its frontmatter block with LF line
//! endings and its body exactly as sent — a body's own breaks, CRLF
//! included, and an unterminated last line are kept, so a CRLF body sits
//! under an LF block as sent. One holding no field is
//! its body alone, with no empty frontmatter block, unless the reader would
//! take the body's first line as opening a block (`norn-text`'s own fence
//! rule, a byte-order mark and any line break included): that body is set
//! under an empty block, so it reads back as no field and the body as sent,
//! never as fields the caller did not send. A document the
//! renderer refuses — a block past the bound the reader admits among them —
//! leaves the operation unresolved naming the refusal.
//!
//! **`{{seq}}` is the highest number already used, plus one** ([`Numbering`]),
//! counted per slot: the folder and the file name around the number a
//! target fills to, every other token filled. The numbers already used are
//! read from the names the folder lists — the same files the planner reads
//! a create's vacancy from, never the index — and from every name the plan
//! itself puts a document at: a create's path, a move's destination, and the
//! number an earlier creation of the same plan took, so two creations on one
//! slot take consecutive numbers in plan order. A name the plan removes is
//! still listed, so a number is never used twice, and a gap is never filled.
//! A name counts where it is the slot's text with one or more ASCII digits
//! between, compared under the root's case rule through the one
//! normalization point, so `task-007.md` counts as 7 and, on a root that
//! folds case, `TASK-8.md` counts for `task-`. A number past what the
//! allocator can count leaves the operation unresolved naming the file
//! rather than numbering below it. A folder that does not stand yet numbers
//! from 1. A folder the host cannot list or descend leaves the operation
//! unresolved naming that folder, since the numbers it holds are unknown;
//! the plan's other operations still resolve. A directory at a matching
//! name counts as a file does: it occupies the name. The folder is listed once per slot for a plan, and its
//! listing is folded into a running highest number as it streams, never
//! collected. Allocation is a reading, not a reservation: a name another
//! writer takes before the plan lands is a taken name the applier refuses,
//! as any create's is, and the caller plans again.
//!
//! **Known limits.** On a root that folds case, a rule whose target folder is
//! spelled in another case than the vault lists it never creates: its names
//! are counted, but the create is put at the target's spelling, which the
//! planner does not respell, and is left unresolved naming the spelling the
//! vault lists. A name in another Unicode normalization than the target's is
//! not counted — the one normalization point folds ASCII case only — so a
//! number it holds may be allocated again.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::ops::ControlFlow;
use std::path::Path;

use norn_config::schema::{
    CaseFold, CreationRule, RuleDefaultsRefusal, RuleWork, SeqSlot, Target, TemplateValues,
    VaultSchema,
};
use norn_fs::NormalizedPath;
use norn_text::{LineEnding, Mapping, opens_frontmatter, render_document};
use norn_wire::{
    ConflictingDefault, DefaultCandidate, DocumentPath, FilledDocument, FilledDocuments, Operation,
    OperationKind, UnresolvedReason, ValueMap, Variables, WriteTarget,
};

use crate::clock::OneReading;

use super::edit::{edited, text_value};
use super::view::VaultView;

/// What a plan's creations by rule are made by: the creation rules and the
/// inbox of the schema the plan is judged under, and the clock the plan
/// reads once.
pub(crate) struct Rules<'a> {
    /// The schema the entry's store pins.
    pub(crate) schema: &'a VaultSchema,
    /// The plan's one clock reading, taken the first time anything asks.
    pub(crate) clock: &'a OneReading<'a>,
}

/// What a review shows of each document a plan creates: what a template or a
/// default filled in it, which the created text alone does not tell from what the
/// caller sent.
pub(crate) type Filled = FilledDocuments;

/// Expand every `create_by_rule` of `operations` in place into the
/// `create_document` its rule makes, or leave it out of the plan in
/// `left_out`, naming why. Answers what was filled.
pub(crate) fn expand<V: VaultView>(
    operations: &mut [Operation],
    left_out: &mut BTreeMap<usize, UnresolvedReason>,
    rules: &Rules<'_>,
    view: &V,
) -> Result<Filled, V::Error> {
    let mut all_filled = Filled::default();
    let mut numbering = None;
    let case = crate::stored_path_order(view.normalizer().case_sensitivity()).glob_case();
    let defaults = states_rule_defaults(rules.schema);
    for position in 0..operations.len() {
        match &operations[position].kind {
            OperationKind::CreateByRule {
                rule,
                variables,
                fields,
                body,
            } => {
                let numbering = numbering.get_or_insert_with(|| Numbering::of(operations));
                let asked = Asked {
                    rule: rule.as_deref(),
                    variables,
                    fields,
                    body: body.as_deref(),
                };
                match made(&asked, rules, case, numbering, view)? {
                    Ok(Made {
                        path,
                        content,
                        filled,
                    }) => {
                        numbering.arrivals.push(path.as_str().to_string());
                        all_filled.add(path.clone(), content.clone(), filled);
                        operations[position].kind = OperationKind::create_document(path, content);
                    }
                    Err(reason) => {
                        left_out.insert(position, reason);
                    }
                }
            }
            OperationKind::CreateDocument { path, content } if defaults => {
                match defaulted(path, content, rules, case) {
                    Ok(Some((content, fields))) => {
                        let path = path.clone();
                        let filled = FilledDocument { fields, body: None };
                        all_filled.add(path.clone(), content.clone(), filled);
                        operations[position].kind = OperationKind::create_document(path, content);
                    }
                    Ok(None) => {}
                    Err(reason) => {
                        left_out.insert(position, reason);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(all_filled)
}

/// Whether some schema rule states a default, which a document created at a
/// path may take.
fn states_rule_defaults(schema: &VaultSchema) -> bool {
    schema
        .rules()
        .any(|rule| rule.required().any(|(_, default)| default.is_some()))
}

/// The text `content` — a document a caller creates at `path` — takes, and
/// the fields it gains, once
/// the rule defaults fill each required field its own frontmatter leaves out
/// ([`VaultSchema::fill_rule_defaults`]), `clock` read only where a default
/// reading it is proposed for a field or compared with a filled value;
/// `None` where none fills or `path` is validation-exempt; or why it takes none. A key
/// the frontmatter holds null stands. What the fixpoint paid is tallied on
/// the logical rule counters, refused or not.
///
/// **The caller's frontmatter is its values, and every byte it sent stays.**
/// Each filled field is set into the document through the one composition a
/// `set` writes a field by ([`edited`]): at the end of the block it carries,
/// or in a new block where it carries none, its body and the block's own
/// spelling kept, and a composition that would drop a comment refused as a
/// `set` refuses it. A document whose fields cannot be read — bytes no
/// document decodes from, a block nothing reads, a block whose top level is
/// no map — fills nothing, and the write gate judges what was sent.
fn defaulted(
    path: &DocumentPath,
    content: &str,
    rules: &Rules<'_>,
    case: CaseFold,
) -> Result<Option<(String, ValueMap)>, UnresolvedReason> {
    let schema = rules.schema;
    // A document at a validation-exempt path is not judged by the rules, so
    // it takes none of their defaults either: a template is written as sent.
    if schema.exempts(path.as_str(), case) {
        return Ok(None);
    }
    let Some(fields) = crate::derivation::written_fields(content.as_bytes()) else {
        return Ok(None);
    };
    let mut work = RuleWork::default();
    let filled = schema.fill_rule_defaults(
        &fields,
        path.as_str(),
        &mut || rules.clock.get(),
        &mut || schema.effective_locale(|| rules.clock.locale()),
        case,
        &mut work,
    );
    crate::evidence::count_rule_work(work);
    let filled = filled.map_err(refused_defaults)?;
    if filled.is_empty() {
        return Ok(None);
    }
    let mut bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(content.as_bytes());
    for (field, value) in &filled {
        let target = WriteTarget::path(path.clone());
        let set = OperationKind::set_frontmatter(target, field.clone(), value.clone());
        bytes = edited(&set, &bytes).map_err(|detail| {
            UnresolvedReason::no_longer_resolves(format!(
                "a rule default cannot be set into the document: {detail}"
            ))
        })?;
    }
    Ok(Some((
        String::from_utf8(bytes.to_vec()).expect("a composed document is UTF-8 text"),
        ValueMap::new(filled).expect("each field is filled once"),
    )))
}

/// The unresolved reason a defaults refusal is answered as.
fn refused_defaults(refusal: RuleDefaultsRefusal) -> UnresolvedReason {
    match refusal {
        RuleDefaultsRefusal::Conflict { fields } => UnresolvedReason::defaults_conflict(
            fields
                .iter()
                .map(|conflict| {
                    ConflictingDefault::new(
                        conflict.field(),
                        conflict
                            .candidates()
                            .iter()
                            .map(|candidate| {
                                DefaultCandidate::new(
                                    candidate.value().clone(),
                                    candidate.rules().iter().cloned(),
                                )
                            })
                            .collect(),
                    )
                })
                .collect(),
        ),
        RuleDefaultsRefusal::AmbiguousCapture {
            rule,
            field,
            bindings,
        } => {
            let [first, second] = *bindings;
            let named = |captures: norn_wire::Captures| {
                captures
                    .iter()
                    .map(|(name, segment)| (name.to_string(), segment.to_string()))
                    .collect()
            };
            UnresolvedReason::ambiguous_capture(rule, field, [named(first), named(second)])
        }
        RuleDefaultsRefusal::NoClockReading(_) => {
            UnresolvedReason::no_longer_resolves(crate::clock::cannot_fill("the rule defaults"))
        }
    }
}

/// What a plan's numbers are allocated past, gathered the first time one of
/// its operations creates by rule, and never for a plan that does not.
struct Numbering {
    /// Every name the plan puts a document at, each a number a slot may
    /// already hold; each creation by rule adds the one it takes.
    arrivals: Vec<String>,
    /// The highest number each slot's folder lists, or why none can be
    /// counted, by the slot's folder, prefix and suffix: a folder is listed
    /// once for a plan, however many of its creations number in that slot.
    listed: BTreeMap<(String, String, String), Result<u64, String>>,
}

impl Numbering {
    /// The numbering of a plan of `operations`, its slots not yet listed.
    fn of(operations: &[Operation]) -> Self {
        let arrivals = operations
            .iter()
            .filter_map(|operation| match &operation.kind {
                OperationKind::CreateDocument { path, .. } => Some(path.as_str().to_string()),
                OperationKind::MoveDocument { to, .. } => Some(to.as_str().to_string()),
                _ => None,
            })
            .collect();
        Numbering {
            arrivals,
            listed: BTreeMap::new(),
        }
    }

    /// The number the next document in `slot` takes: one past the highest
    /// any name in the slot's folder, or any of the plan's arrivals, already
    /// holds there; or why there is none, in words.
    fn allocated<V: VaultView>(
        &mut self,
        slot: &SeqSlot,
        view: &V,
    ) -> Result<Result<u64, String>, V::Error> {
        let key = (
            slot.folder().to_string(),
            slot.prefix().to_string(),
            slot.suffix().to_string(),
        );
        let listed = match self.listed.get(&key) {
            Some(listed) => listed.clone(),
            None => {
                let listed = listed_highest(slot, view)?;
                self.listed.insert(key, listed.clone());
                listed
            }
        };
        let mut highest = match listed {
            Ok(highest) => highest,
            Err(detail) => return Ok(Err(detail)),
        };
        for path in &self.arrivals {
            match numbered(slot, path, view) {
                None => {}
                Some(Some(seq)) => highest = highest.max(seq),
                Some(None) => return Ok(Err(past_the_largest(path))),
            }
        }
        Ok(highest.checked_add(1).ok_or_else(|| {
            format!(
                "a document is already numbered {highest} in `{}`, the largest number a document can take",
                slot.path(highest)
            )
        }))
    }
}

/// The highest number any name `slot`'s folder lists holds there — 0 where
/// none does, or the folder does not stand — or why it cannot be counted,
/// in words.
///
/// **The listing is folded as it streams**, never collected, so counting a
/// folder holds one name however wide it is. A name that is not UTF-8 is no
/// slot's text. A directory at a matching name counts like a file: it
/// occupies the name, so the number it spells is used — up to a name past
/// the largest number, which leaves the creation unresolved naming it.
fn listed_highest<V: VaultView>(slot: &SeqSlot, view: &V) -> Result<Result<u64, String>, V::Error> {
    let mut highest = 0;
    let mut past = None;
    let mut visit = |name: &OsStr| {
        let Some(name) = name.to_str() else {
            return ControlFlow::Continue(());
        };
        let path = at_folder(slot.folder(), name);
        match numbered(slot, &path, view) {
            None => ControlFlow::Continue(()),
            Some(Some(seq)) => {
                highest = highest.max(seq);
                ControlFlow::Continue(())
            }
            Some(None) => {
                past = Some(past_the_largest(&path));
                ControlFlow::Break(())
            }
        }
    };
    if slot.folder().is_empty() {
        view.visit_root_names(&mut visit)?;
    } else if let Ok(folder) = view.normalizer().normalize(Path::new(slot.folder())) {
        // A slot's folder is a filled target's, which schema read and the
        // fill hold to a path inside the vault, so it always normalizes.
        match view.visit_folder_names(&folder, &mut visit) {
            Ok(_) => {}
            Err(error) => match V::unlistable_folder(&error) {
                Some(unlistable) => return Ok(Err(unlistable_slot(unlistable))),
                None => return Err(error),
            },
        }
    }
    Ok(past.map_or(Ok(highest), Err))
}

/// Why a slot whose folder lies at or beneath `folder`, which the host
/// cannot list, cannot be counted, in words.
fn unlistable_slot(folder: &NormalizedPath) -> String {
    format!(
        "the folder `{}` cannot be listed, so the numbers already used there are unknown",
        folder.as_path().display()
    )
}

/// Why `path` cannot be counted, in words.
fn past_the_largest(path: &str) -> String {
    format!("`{path}` is numbered past the largest number a document can take")
}

/// What one `create_by_rule` asks for.
struct Asked<'a> {
    rule: Option<&'a str>,
    variables: &'a Variables,
    fields: &'a ValueMap,
    body: Option<&'a str>,
}

/// A document a creation by rule makes, and what a review shows of it.
struct Made {
    path: DocumentPath,
    content: String,
    filled: FilledDocument,
}

/// The path and text of the document `asked` makes under `rules`, numbered by `numbering` past what `view` lists, the rule defaults
/// filled beneath the caller's values and its creation rule's
/// ([`defaulted`]), its rules' path globs comparing letters as `case` says;
/// or why it makes none.
fn made<V: VaultView>(
    asked: &Asked<'_>,
    rules: &Rules<'_>,
    case: CaseFold,
    numbering: &mut Numbering,
    view: &V,
) -> Result<Result<Made, UnresolvedReason>, V::Error> {
    let mut made = match composed_by_rule(asked, rules, numbering, view)? {
        Ok(made) => made,
        Err(detail) => return Ok(Err(UnresolvedReason::no_longer_resolves(detail))),
    };
    Ok(
        defaulted(&made.path, &made.content, rules, case).map(|defaulted| {
            if let Some((content, fields)) = defaulted {
                made.content = content;
                let templated = std::mem::take(&mut made.filled.fields).into_entries();
                made.filled.fields =
                    ValueMap::new(templated.into_iter().chain(fields.into_entries()))
                        .expect("a default fills only a field the document lacks");
            }
            made
        }),
    )
}

/// The path and text of the document `asked` makes under `schema` before
/// any rule default fills it — the caller's values over its creation rule's
/// defaults — numbered by `numbering` past what `view` lists; or why it makes
/// none, in words.
///
/// **The clock and the locale are read only for what is filled**: the target,
/// each frontmatter default no caller's field replaces, and the body where
/// the caller sends none.
fn composed_by_rule<V: VaultView>(
    asked: &Asked<'_>,
    rules: &Rules<'_>,
    numbering: &mut Numbering,
    view: &V,
) -> Result<Result<Made, String>, V::Error> {
    let schema = rules.schema;
    let (target, rule, named) = match asked.rule {
        Some(name) => match schema.creation_rule(name) {
            Some(rule) => (
                rule.target(),
                Some(rule),
                format!("the creation rule `{name}`"),
            ),
            None => {
                return Ok(Err(format!(
                    "the vault's schema declares no creation rule `{name}`"
                )));
            }
        },
        None => match schema.inbox() {
            Some(inbox) => (inbox.target(), None, "the inbox".to_string()),
            None => {
                return Ok(Err(
                    "no inbox is declared in the vault's schema, so a document created by no \
                     rule has nowhere to land"
                        .to_string(),
                ));
            }
        },
    };
    let declared = rule.map_or(&[][..], CreationRule::variables);
    let supplied = asked.variables.entries();
    if let Some((name, _)) = supplied.iter().find(|(name, _)| !declared.contains(name)) {
        return Ok(Err(format!("{named} declares no variable `{name}`")));
    }
    if let Some(name) = declared
        .iter()
        .find(|name| !supplied.iter().any(|(supplied, _)| supplied == *name))
    {
        return Ok(Err(format!(
            "{named} declares the variable `{name}`, and no value is supplied for it"
        )));
    }
    let replaced = |key: &str| asked.fields.entries().iter().any(|(held, _)| held == key);
    let body = rule
        .and_then(CreationRule::body)
        .filter(|_| asked.body.is_none());
    let mut templates = vec![target.template()];
    if let Some(rule) = rule {
        templates.extend(rule.frontmatter_default_templates(&replaced));
    }
    templates.extend(body);
    let at = if templates.iter().any(|template| template.reads_clock()) {
        let Ok(at) = rules.clock.get() else {
            return Ok(Err(crate::clock::cannot_fill(&named)));
        };
        Some(at)
    } else {
        None
    };
    let mut values = TemplateValues::reading(supplied.iter().cloned().collect(), at);
    if templates.iter().any(|template| template.needs_locale()) {
        values = values.with_locale(schema.effective_locale(|| rules.clock.locale()));
    }
    let cannot = |detail: String| format!("{named} cannot make a document: {detail}");
    let values = match target.seq_slot(&values) {
        Err(error) => return Ok(Err(cannot(error.to_string()))),
        Ok(None) => values,
        Ok(Some(slot)) => match numbering.allocated(&slot, view)? {
            Ok(seq) => values.with_seq(seq),
            Err(detail) => return Ok(Err(format!("{named} cannot number a document: {detail}"))),
        },
    };
    let path = match filled_path(target, &values) {
        Ok(path) => path,
        Err(detail) => return Ok(Err(cannot(detail))),
    };
    let values = values.titled_by(&path);
    Ok(composed(rule, asked, &values)
        .map(|(content, filled)| Made {
            path,
            content,
            filled,
        })
        .map_err(cannot))
}

/// The document path `target` fills to under `values`, or why it fills to
/// none, in words.
fn filled_path(target: &Target, values: &TemplateValues) -> Result<DocumentPath, String> {
    target.fill(values).map_err(|error| error.to_string())
}

/// The text of the document `rule` — the inbox where it is `None` — makes for
/// `asked`, filled under `values`, with its fields and the body the rule filled;
/// or why it makes none, in words.
fn composed(
    rule: Option<&CreationRule>,
    asked: &Asked<'_>,
    values: &TemplateValues,
) -> Result<(String, FilledDocument), String> {
    let sent = |key: &str| asked.fields.entries().iter().any(|(held, _)| held == key);
    let mut filled = FilledDocument::default();
    let mut fields = Vec::new();
    if let Some(rule) = rule {
        let defaults = rule
            .fill_frontmatter_defaults(values, &sent)
            .map_err(|error| error.to_string())?;
        fields = defaults.into_entries();
    }
    // A caller's field the defaults hold takes its value where the default
    // stands; one they do not hold follows them.
    for (key, value) in asked.fields.entries() {
        match fields.iter_mut().find(|(held, _)| held == key) {
            Some((_, held)) => *held = value.clone(),
            None => fields.push((key.clone(), value.clone())),
        }
    }
    let mut frontmatter = Mapping::new();
    for (key, value) in &fields {
        frontmatter.insert(key.clone(), text_value(value));
    }
    filled.fields = ValueMap::new(fields).expect("each field is held once");
    let body = match (asked.body, rule.and_then(CreationRule::body)) {
        (Some(body), _) => body.to_string(),
        (None, Some(template)) => {
            let body = template.fill(values).map_err(|error| error.to_string())?;
            filled.body = Some(body.clone());
            body
        }
        (None, None) => String::new(),
    };
    // A body laid down alone that the reader would take as opening a block
    // would read back as fields nobody sent, or as a block it refuses; under
    // an empty block it is body, as sent.
    if frontmatter.is_empty() && !opens_frontmatter(&body) {
        return Ok((body, filled));
    }
    render_document(&frontmatter, &body, LineEnding::Lf)
        .map(|content| (content, filled))
        .map_err(|error| format!("its document cannot be written: {error}"))
}

/// `name` in `folder`, as a vault-relative spelling.
fn at_folder(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// The number `path` holds in `slot`: `None` where it is not the slot's text
/// with ASCII digits between, `Some(None)` where its digits are past what a
/// `u64` counts.
///
/// **Compared under the root's case rule, through the one normalization
/// point**: the digits are cut out where the slot's text puts them, and the
/// path counts where it names the same file as the slot spelled with those
/// digits. The rule folds ASCII case only, which keeps every byte where it
/// stands, so the cut is the one the root reads. Were a match ever missed,
/// the number it held would be allocated again and meet that file at
/// planning as an occupied name, never overwriting it.
fn numbered<V: VaultView>(slot: &SeqSlot, path: &str, view: &V) -> Option<Option<u64>> {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    let end = name.len().checked_sub(slot.suffix().len())?;
    let digits = name.get(slot.prefix().len()..end)?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let normalizer = view.normalizer();
    let spelled = at_folder(
        slot.folder(),
        &format!("{}{digits}{}", slot.prefix(), slot.suffix()),
    );
    let same = normalizer.normalize(Path::new(path)).ok()?
        == normalizer.normalize(Path::new(&spelled)).ok()?;
    same.then(|| digits.parse().ok())
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::LazyLock;

    use norn_config::schema::{LocalTimestamp, NotALocalTimestamp, VaultSchema};

    use super::Rules;
    use crate::clock::OneReading;

    /// A schema declaring nothing.
    static NO_SCHEMA: LazyLock<VaultSchema> = LazyLock::new(VaultSchema::default);

    /// A clock no case planning without a creation by rule reads.
    fn unread() -> Result<LocalTimestamp, NotALocalTimestamp> {
        panic!("a plan creating nothing by rule read the clock")
    }

    /// The rules of a vault declaring none, for a case that creates nothing
    /// by rule: its clock fails the case if read.
    pub(crate) fn no_rules() -> Rules<'static> {
        // A reading no case takes from: leaked, as a case's rules outlive it.
        let reading: &'static OneReading<'static> = Box::leak(Box::new(OneReading::of(&unread)));
        Rules {
            schema: &NO_SCHEMA,
            clock: reading,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use norn_config::schema::{LocalTimestamp, Locale, NotALocalTimestamp};
    use norn_wire::{
        AuthoredPlan, AuthoredValue, DocumentPath, OperationKind, Predicate, RootIdentity,
        ValueMap, Variables, VaultAddress, VaultName,
    };

    use super::super::expand::{Matched, Matcher, resolve_expanding};
    use super::super::links::testing::EmptyStore;
    use super::super::resolve::Resolution;
    use super::super::view::memory::MemoryVault;
    use super::*;

    /// A schema declaring a numbered rule, a rule numbering nothing, and the
    /// inbox.
    const SCHEMA: &[u8] = b"version: 1
creatable:
  task:
    target: \"tasks/{{var.project}}-{{seq}}.md\"
    variables: [project, title]
    frontmatter_defaults:
      status: todo
      created: \"{{now}}\"
      rank: 3
    body: \"# {{var.title}}\\n\"
  daily:
    target: \"daily/{{date}}.md\"
inbox:
  target: \"inbox/{{date}}-{{seq}}.md\"
";

    fn schema(bytes: &[u8]) -> VaultSchema {
        VaultSchema::parse(bytes).expect("a schema declaring creation rules")
    }

    /// The one reading every case's clock gives: 1 October 2026, 09:30:15,
    /// two hours east of UTC.
    fn reading() -> LocalTimestamp {
        LocalTimestamp::new(2026, 10, 1, 9, 30, 15, 120).expect("a reading")
    }

    /// A matcher no case here asks: no operation carries a `where` target.
    struct NoWhere;

    impl Matcher for NoWhere {
        type Error = std::convert::Infallible;

        fn matching(&self, _: &[Predicate]) -> Result<Matched, Self::Error> {
            panic!("a plan with no `where` target was matched")
        }
    }

    /// `operations` planned over `vault` under `schema`, the clock giving
    /// `at` and counting how often it is read in `reads`.
    fn planned_reading<V: VaultView>(
        vault: &V,
        schema: &VaultSchema,
        operations: Vec<Operation>,
        at: Result<LocalTimestamp, NotALocalTimestamp>,
        reads: &Cell<usize>,
    ) -> Resolution
    where
        V::Error: std::fmt::Debug,
    {
        let clock = || {
            reads.set(reads.get() + 1);
            at
        };
        planned_with(vault, schema, operations, &OneReading::of(&clock))
    }

    /// `operations` planned over `vault` under `schema`, from `reading`.
    fn planned_with<V: VaultView>(
        vault: &V,
        schema: &VaultSchema,
        operations: Vec<Operation>,
        reading: &OneReading<'_>,
    ) -> Resolution
    where
        V::Error: std::fmt::Debug,
    {
        let rules = Rules {
            schema,
            clock: reading,
        };
        let links = (EmptyStore::new(), std::marker::PhantomData);
        let name = VaultName::new("notes").expect("a vault name");
        match resolve_expanding(
            AuthoredPlan::new(VaultAddress::name(name), operations),
            RootIdentity::from_device_and_inode(1, 2),
            vault,
            &NoWhere,
            &links,
            &rules,
        ) {
            Ok(resolution) => resolution,
            Err(failure) => panic!("the plan is planned: {failure:?}"),
        }
    }

    fn planned(vault: &MemoryVault, operations: Vec<Operation>) -> Resolution {
        planned_reading(
            vault,
            &schema(SCHEMA),
            operations,
            Ok(reading()),
            &Cell::new(0),
        )
    }

    fn variables(entries: &[(&str, &str)]) -> Variables {
        Variables::new(
            entries
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string())),
        )
        .expect("each variable once")
    }

    fn fields(entries: Vec<(&str, AuthoredValue)>) -> ValueMap {
        ValueMap::new(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_string(), value)),
        )
        .expect("each field once")
    }

    fn by_rule(
        rule: Option<&str>,
        supplied: &[(&str, &str)],
        fields: ValueMap,
        body: Option<&str>,
    ) -> Operation {
        Operation::new(OperationKind::create_by_rule(
            rule.map(str::to_string),
            variables(supplied),
            fields,
            body.map(str::to_string),
        ))
    }

    /// A task for the project `NORN` titled `Ship it`, sending nothing else.
    fn task() -> Operation {
        by_rule(
            Some("task"),
            &[("project", "NORN"), ("title", "Ship it")],
            ValueMap::default(),
            None,
        )
    }

    fn create(at: &str, content: &str) -> OperationKind {
        OperationKind::create_document(DocumentPath::new(at).expect("a document path"), content)
    }

    /// The operations a resolution carries, by kind.
    fn kinds(resolution: &Resolution) -> Vec<OperationKind> {
        assert!(
            resolution.unresolved.is_empty(),
            "every operation resolves: {:?}",
            resolution.unresolved
        );
        resolution
            .plan
            .operations
            .iter()
            .map(|operation| operation.kind.clone())
            .collect()
    }

    /// **A creation by rule expands into the one `create_document` its rule
    /// makes**: at the target filled from the caller's variables, numbered,
    /// holding the rule's defaults filled from the one clock reading with the
    /// caller's fields laid over them — an overriding field keeping the
    /// default's place, a new one following — and the rule's body filled.
    #[test]
    fn a_creation_by_rule_expands_into_the_document_its_rule_makes() {
        let operation = by_rule(
            Some("task"),
            &[("project", "NORN"), ("title", "Ship it")],
            fields(vec![
                ("status", AuthoredValue::string("doing")),
                ("owner", AuthoredValue::string("drew")),
            ]),
            None,
        );
        let resolution = planned(&MemoryVault::default(), vec![operation]);

        assert_eq!(
            kinds(&resolution),
            vec![create(
                "tasks/NORN-1.md",
                "---\nstatus: doing\ncreated: 2026-10-01T09:30:15+02:00\nrank: 3\nowner: drew\n---\n# Ship it\n"
            )]
        );
    }

    /// The path the one creation of `resolution` lands at.
    fn landed_at(resolution: &Resolution) -> String {
        match &kinds(resolution)[..] {
            [OperationKind::CreateDocument { path, .. }] => path.as_str().to_string(),
            other => panic!("one create is planned: {other:?}"),
        }
    }

    /// **`{{seq}}` numbers one past the highest matching slot name**, handling
    /// gaps, leading zeros, missing folders, byte-order vs numeric-order names,
    /// non-matching sibling/nested files, adjacent digit affixes, and root slots.
    #[test]
    fn seq_numbers_past_highest_matching_slot_name_across_padding_gaps_and_root() {
        for (files, expected) in [
            (
                &[("tasks/NORN-1.md", "1\n"), ("tasks/NORN-3.md", "3\n")][..],
                "tasks/NORN-4.md",
            ),
            (&[("tasks/NORN-007.md", "7\n")][..], "tasks/NORN-8.md"),
            (&[("other/NORN-5.md", "5\n")][..], "tasks/NORN-1.md"),
            (
                &[("tasks/NORN-9.md", "9\n"), ("tasks/NORN-10.md", "10\n")][..],
                "tasks/NORN-11.md",
            ),
            (
                &[
                    ("tasks/NORN-2.md", "2\n"),
                    ("tasks/OPS-9.md", "9\n"),
                    ("tasks/NORN-x.md", "x\n"),
                    ("tasks/NORN-.md", "-\n"),
                    ("tasks/NORN-9.md.bak", "bak\n"),
                    ("tasks/NORN-9x.md", "9x\n"),
                    ("tasks/deep/NORN-9.md", "deep\n"),
                    ("tasks/XNORN-9.md", "x9\n"),
                ][..],
                "tasks/NORN-3.md",
            ),
        ] {
            let vault = MemoryVault::with(files);
            assert_eq!(landed_at(&planned(&vault, vec![task()])), expected);
        }

        // Digits adjacent to `{{seq}}` are stripped strictly by prefix and suffix.
        let digits_around = schema(b"version: 1\ninbox:\n  target: \"tasks/T7{{seq}}9.md\"\n");
        let digit_vault = MemoryVault::with(&[
            ("tasks/T700079.md", "7\n"),
            ("tasks/T799x9.md", "not a number\n"),
            ("tasks/t7999.md", "another case\n"),
            ("tasks/deep/T7999.md", "another folder\n"),
        ]);
        let resolution = planned_reading(
            &digit_vault,
            &digits_around,
            vec![by_rule(None, &[], ValueMap::default(), Some("body\n"))],
            Ok(reading()),
            &Cell::new(0),
        );
        assert_eq!(landed_at(&resolution), "tasks/T789.md");

        // A slot at the vault root counts only root-level names.
        let at_root = schema(b"version: 1\ninbox:\n  target: \"{{date}}-{{seq}}.md\"\n");
        let root_vault =
            MemoryVault::with(&[("2026-10-01-2.md", "2\n"), ("deep/2026-10-01-7.md", "7\n")]);
        let root_res = planned_reading(
            &root_vault,
            &at_root,
            vec![by_rule(None, &[], ValueMap::default(), Some("Call Sam.\n"))],
            Ok(reading()),
            &Cell::new(0),
        );
        assert_eq!(
            kinds(&root_res),
            vec![create("2026-10-01-3.md", "Call Sam.\n")]
        );
    }

    /// **Multiple creations on one slot take consecutive numbers and list the
    /// slot's folder once per plan.**
    #[test]
    fn multiple_creations_on_one_slot_take_consecutive_numbers_and_list_once() {
        let vault = MemoryVault::with(&[("tasks/NORN-1.md", "1\n")]);
        let resolution = planned(&vault, vec![task(), task(), task()]);
        let paths: Vec<String> = kinds(&resolution)
            .iter()
            .map(|kind| match kind {
                OperationKind::CreateDocument { path, .. } => path.as_str().to_string(),
                other => panic!("a create: {other:?}"),
            })
            .collect();
        assert_eq!(
            paths,
            ["tasks/NORN-2.md", "tasks/NORN-3.md", "tasks/NORN-4.md"]
        );
        assert_eq!(*vault.listings.borrow(), [("tasks".to_string(), 1)].into());
    }

    /// **`{{seq}}` never reuses numbers freed by deletes/moves, respects creates
    /// and moves into the slot anywhere in the plan, and ignores other folders.**
    #[test]
    fn seq_respects_plan_deletes_moves_and_creates_in_the_same_folder_only() {
        // Numbers freed by delete or move-away stay reserved.
        let freed_vault =
            MemoryVault::with(&[("tasks/NORN-5.md", "5\n"), ("tasks/NORN-6.md", "6\n")]);
        let freed = planned(
            &freed_vault,
            vec![
                Operation::new(OperationKind::delete_document(
                    DocumentPath::new("tasks/NORN-6.md").expect("a path"),
                )),
                Operation::new(OperationKind::move_document(
                    DocumentPath::new("tasks/NORN-5.md").expect("a path"),
                    DocumentPath::new("done/NORN-5.md").expect("a path"),
                )),
                task(),
            ],
        );
        assert_eq!(
            kinds(&freed)[2],
            create(
                "tasks/NORN-7.md",
                "---\nstatus: todo\ncreated: 2026-10-01T09:30:15+02:00\nrank: 3\n---\n# Ship it\n"
            )
        );

        // Creates and moves into the slot (even later in the plan) reserve their numbers.
        let filled_vault = MemoryVault::with(&[("done/x.md", "x\n")]);
        let filled = planned(
            &filled_vault,
            vec![
                task(),
                Operation::new(create("tasks/NORN-4.md", "4\n")),
                Operation::new(OperationKind::move_document(
                    DocumentPath::new("done/x.md").expect("a path"),
                    DocumentPath::new("tasks/NORN-6.md").expect("a path"),
                )),
            ],
        );
        assert!(matches!(
            &kinds(&filled)[0],
            OperationKind::CreateDocument { path, .. } if path.as_str() == "tasks/NORN-7.md"
        ));

        // Earlier create in an empty folder reserves its number.
        let earlier = planned(
            &MemoryVault::default(),
            vec![Operation::new(create("tasks/NORN-4.md", "4\n")), task()],
        );
        assert!(matches!(
            &kinds(&earlier)[1],
            OperationKind::CreateDocument { path, .. } if path.as_str() == "tasks/NORN-5.md"
        ));

        // Moves into another folder do not reserve a number in this slot.
        let other_folder = planned(
            &MemoryVault::with(&[("tasks/x.md", "x\n")]),
            vec![
                Operation::new(OperationKind::move_document(
                    DocumentPath::new("tasks/x.md").expect("a path"),
                    DocumentPath::new("done/NORN-9.md").expect("a path"),
                )),
                task(),
            ],
        );
        assert!(matches!(
            &kinds(&other_folder)[1],
            OperationKind::CreateDocument { path, .. } if path.as_str() == "tasks/NORN-1.md"
        ));
    }

    /// **Sequence counting follows the root's case sensitivity, and mismatched
    /// folder casing on a folding root leaves the create unresolved.**
    #[test]
    fn seq_follows_root_case_sensitivity_and_refuses_mismatched_folder_case() {
        let files = [("tasks/norn-8.md", "8\n")];
        assert_eq!(
            landed_at(&planned(
                &MemoryVault::with(&files).folding_case(),
                vec![task()]
            )),
            "tasks/NORN-9.md"
        );
        assert_eq!(
            landed_at(&planned(&MemoryVault::with(&files), vec![task()])),
            "tasks/NORN-1.md"
        );

        let cased = schema(b"version: 1\ninbox:\n  target: \"Tasks/{{seq}}.md\"\n");
        let vault = MemoryVault::with(&[("tasks/1.md", "1\n")]).folding_case();
        let resolution = planned_reading(
            &vault,
            &cased,
            vec![by_rule(None, &[], ValueMap::default(), Some("x\n"))],
            Ok(reading()),
            &Cell::new(0),
        );
        let detail = left_in_words(&resolution);
        assert!(
            detail.contains("`Tasks/2.md` is spelled `tasks/2.md` in the vault"),
            "{detail}"
        );
    }

    /// The one operation of `resolution` left unresolved, and its words.
    fn left_in_words(resolution: &Resolution) -> String {
        match &resolution.unresolved[..] {
            [unresolved] => match &unresolved.reason {
                UnresolvedReason::NoLongerResolves { detail, .. } => detail.clone(),
                other => panic!("no longer resolves: {other:?}"),
            },
            other => panic!("one operation is unresolved: {other:?}"),
        }
    }

    /// **A number past what the allocator counts is not numbered below**:
    /// the creation is left unresolved naming the file, and so is one whose
    /// next number would pass the largest.
    #[test]
    fn a_number_past_the_largest_is_unresolved_naming_the_file() {
        for held in [
            "tasks/NORN-99999999999999999999999.md",
            "tasks/NORN-18446744073709551615.md",
        ] {
            let resolution = planned(&MemoryVault::with(&[(held, "huge\n")]), vec![task()]);
            let detail = left_in_words(&resolution);
            assert!(detail.contains(held), "{held}: {detail}");
            assert!(resolution.plan.transitions.is_empty(), "{held}");
        }
    }

    /// **A slot whose folder the host cannot list leaves only its creation
    /// unresolved, naming the folder**, since the numbers it already holds
    /// are unknown; the plan's other operation still resolves, and nothing
    /// refuses the plan. Skipped where this account lists a mode-000 folder.
    #[test]
    #[allow(clippy::disallowed_methods)] // Harness scaffolding: the tree a case reads.
    fn a_slot_folder_the_host_cannot_list_leaves_only_its_creation_unresolved() {
        use super::super::control::SchemaPlace;
        use super::super::view::TreeView;
        use super::super::view::denied::Unlistable;

        let scratch = norn_testkit::scratch::Scratch::new("planner-rule-unlistable");
        std::fs::create_dir_all(scratch.join("tasks")).expect("a folder");
        std::fs::write(scratch.join("tasks/NORN-4.md"), "4\n").expect("a document");
        let view = TreeView::open(scratch.root(), &Default::default(), &SchemaPlace::default())
            .expect("a vault");
        let Some(_denied) = Unlistable::deny(&scratch.join("tasks")) else {
            return;
        };

        let resolution = planned_reading(
            &view,
            &schema(SCHEMA),
            vec![task(), Operation::new(create("notes/free.md", "free\n"))],
            Ok(reading()),
            &Cell::new(0),
        );

        let detail = left_in_words(&resolution);
        assert!(detail.contains("`tasks`"), "{detail}");
        assert!(detail.contains("cannot be listed"), "{detail}");
        assert_eq!(resolution.unresolved[0].operation, task());
        assert_eq!(
            resolution
                .plan
                .operations
                .iter()
                .map(|operation| operation.kind.clone())
                .collect::<Vec<_>>(),
            vec![create("notes/free.md", "free\n")]
        );
    }

    /// The words `operation` is left unresolved with, planned alone over an
    /// empty vault under `SCHEMA`; nothing is written.
    fn refused_alone(operation: Operation) -> String {
        let resolution = planned(&MemoryVault::default(), vec![operation.clone()]);
        assert!(resolution.plan.transitions.is_empty());
        assert_eq!(resolution.unresolved[0].operation, operation);
        left_in_words(&resolution)
    }

    /// **Unknown rules, missing inbox, missing/undeclared variables, and unsafe
    /// path-breaking values leave the creation unresolved with descriptive words.**
    #[test]
    fn unknown_rules_missing_inbox_and_variable_errors_are_unresolved() {
        let cases: [(Operation, &[&str]); 5] = [
            (
                by_rule(Some("meeting"), &[], ValueMap::default(), None),
                &["no creation rule `meeting`"],
            ),
            (
                by_rule(
                    Some("task"),
                    &[("project", "NORN")],
                    ValueMap::default(),
                    Some("Body.\n"),
                ),
                &["`title`", "no value is supplied"],
            ),
            (
                by_rule(
                    Some("task"),
                    &[("project", "NORN"), ("title", "T"), ("owner", "drew")],
                    ValueMap::default(),
                    None,
                ),
                &["declares no variable `owner`"],
            ),
            (
                by_rule(None, &[("owner", "drew")], ValueMap::default(), None),
                &["the inbox declares no variable `owner`"],
            ),
            (
                by_rule(
                    Some("task"),
                    &[("project", "../up"), ("title", "T")],
                    ValueMap::default(),
                    None,
                ),
                &["{{var.project}}", "../up"],
            ),
        ];
        for (op, expected) in cases {
            let detail = refused_alone(op);
            for needle in expected {
                assert!(detail.contains(needle), "{needle} not in {detail}");
            }
        }

        let no_inbox = schema(b"version: 1\n");
        let resolution = planned_reading(
            &MemoryVault::default(),
            &no_inbox,
            vec![by_rule(None, &[], ValueMap::default(), Some("Call Sam.\n"))],
            Ok(reading()),
            &Cell::new(0),
        );
        let detail = left_in_words(&resolution);
        assert!(detail.contains("no inbox is declared"), "{detail}");
    }

    /// A schema whose rules fill whole path segments from their variables, so
    /// what their targets say about a place is decided only once filled.
    const SEGMENT_SCHEMA: &[u8] = b"version: 1
creatable:
  note:
    target: \"notes/{{var.name}}.md\"
    variables: [name]
  filed:
    target: \"{{var.dir}}/{{var.file}}/x.md\"
    variables: [dir, file]
";

    /// `operation` planned alone over an empty vault under
    /// [`SEGMENT_SCHEMA`], which writes nothing: the operation left
    /// unresolved, and its words.
    fn refused_by_segments(operation: Operation) -> (Operation, String) {
        let resolution = planned_reading(
            &MemoryVault::default(),
            &schema(SEGMENT_SCHEMA),
            vec![operation],
            Ok(reading()),
            &Cell::new(0),
        );
        assert!(resolution.plan.transitions.is_empty());
        (
            resolution.unresolved[0].operation.clone(),
            left_in_words(&resolution),
        )
    }

    /// **Filled paths refused by the document-path grammar, paths beneath
    /// control files, and oversized frontmatter compositions are unresolved.**
    #[test]
    fn illegal_control_file_and_oversized_filled_targets_are_unresolved() {
        let filled = "notes/a\u{7}b.md";
        assert_eq!(
            norn_wire::PathProblem::of_document(filled),
            Some(norn_wire::PathProblem::ControlCharacter)
        );
        let op = by_rule(
            Some("note"),
            &[("name", "a\u{7}b")],
            ValueMap::default(),
            None,
        );
        let (left, detail) = refused_by_segments(op.clone());
        assert_eq!(left, op);
        assert!(detail.contains(&format!("{filled:?}")), "{detail}");
        assert!(
            detail.contains(norn_wire::PathProblem::ControlCharacter.message()),
            "{detail}"
        );

        for (file, role) in [("schema.yaml", "schema"), ("config.toml", "config")] {
            let filled = format!(".norn/{file}/x.md");
            let (left, detail) = refused_by_segments(by_rule(
                Some("filed"),
                &[("dir", ".norn"), ("file", file)],
                ValueMap::default(),
                None,
            ));
            assert_eq!(left.kind, create(&filled, ""));
            let (_, by_hand) = refused_by_segments(Operation::new(create(&filled, "")));
            assert_eq!(detail, by_hand);
            assert!(
                detail.contains(&format!(
                    "`.norn/{file}/x.md` lies beneath the vault {role}'s path"
                )),
                "{detail}"
            );
        }

        let huge = "x".repeat(norn_text::FRONTMATTER_MAX_BYTES);
        let oversized = refused_alone(by_rule(
            Some("task"),
            &[("project", "NORN"), ("title", "T")],
            fields(vec![("notes", AuthoredValue::string(huge))]),
            None,
        ));
        assert!(oversized.contains("cannot be written"), "{oversized}");
        assert!(
            oversized.contains(&norn_text::FRONTMATTER_MAX_BYTES.to_string()),
            "{oversized}"
        );
    }

    /// **A creation reads the clock and the locale only for what it fills**: a
    /// target, default or body reading neither takes neither, and a default or
    /// body the caller replaces does not count. A plan writing formats reads
    /// each once.
    #[test]
    fn clock_and_locale_are_read_only_for_what_a_creation_fills() {
        let schema = schema(
            b"version: 1
creatable:
  plain:
    target: \"plain/{{seq}}.md\"
    variables: [title]
    body: \"{{var.title}}\\n\"
  stamped:
    target: \"stamped/{{seq}}.md\"
    frontmatter_defaults: { day: \"{{date:dddd}}\" }
    body: \"{{time:LT}}\\n\"
  dated:
    target: \"dated/{{seq}}.md\"
    frontmatter_defaults: { day: \"{{date}}\" }
",
        );
        let planned = |operations: Vec<Operation>, at: Result<_, _>| {
            let (clock_reads, locale_reads) = (Cell::new(0), Cell::new(0));
            let clock = || {
                clock_reads.set(clock_reads.get() + 1);
                at
            };
            let locale = || {
                locale_reads.set(locale_reads.get() + 1);
                Locale::of_host("de_DE")
            };
            let reading = OneReading::new(&clock, &locale);
            let resolution = planned_with(&MemoryVault::default(), &schema, operations, &reading);
            (resolution, clock_reads.get(), locale_reads.get())
        };
        let made = |rule: &str, variables: &[(&str, &str)], sent: ValueMap, body: Option<&str>| {
            by_rule(Some(rule), variables, sent, body)
        };

        // Nothing reads either, so an unreadable clock makes no difference.
        let plain = made("plain", &[("title", "T")], ValueMap::default(), None);
        let (resolution, clock, locale) = planned(vec![plain], Err(NotALocalTimestamp));
        assert_eq!(the_create(&resolution), ("plain/1.md".into(), "T\n".into()));
        assert_eq!((clock, locale), (0, 0));

        // The caller replaces every template that reads them.
        let replaced = made(
            "stamped",
            &[],
            fields(vec![("day", AuthoredValue::string("mine"))]),
            Some("B\n"),
        );
        let (resolution, clock, locale) = planned(vec![replaced], Err(NotALocalTimestamp));
        assert_eq!(
            the_create(&resolution),
            ("stamped/1.md".into(), "---\nday: mine\n---\nB\n".into())
        );
        assert_eq!((clock, locale), (0, 0));

        // An unformatted token reads the clock and no locale.
        let dated = made("dated", &[], ValueMap::default(), None);
        let (_, clock, locale) = planned(vec![dated], Ok(reading()));
        assert_eq!((clock, locale), (1, 0));

        // Formats read each once, however many creations write them.
        let stamped = || made("stamped", &[], ValueMap::default(), None);
        let (resolution, clock, locale) = planned(vec![stamped(), stamped()], Ok(reading()));
        assert_eq!((clock, locale), (1, 1));
        for kind in kinds(&resolution) {
            let OperationKind::CreateDocument { content, .. } = kind else {
                panic!("a create: {kind:?}");
            };
            assert_eq!(content, "---\nday: Donnerstag\n---\n09:30\n");
        }
    }

    /// **The clock is read once per plan only when a template or proposed rule
    /// default needs it, and an unreadable clock leaves only clock-dependent
    /// creations unresolved.**
    #[test]
    fn clock_is_read_once_only_when_needed_and_failures_leave_creations_unresolved() {
        let reads = Cell::new(0);
        let resolution = planned_reading(
            &MemoryVault::default(),
            &schema(SCHEMA),
            vec![
                task(),
                task(),
                by_rule(None, &[], ValueMap::default(), None),
            ],
            Ok(reading()),
            &reads,
        );
        assert_eq!(kinds(&resolution).len(), 3);
        assert_eq!(reads.get(), 1);

        let reads = Cell::new(0);
        planned_reading(
            &MemoryVault::default(),
            &schema(SCHEMA),
            vec![Operation::new(create("a.md", "a\n"))],
            Ok(reading()),
            &reads,
        );
        assert_eq!(reads.get(), 0);

        let broken_clock = planned_reading(
            &MemoryVault::default(),
            &schema(SCHEMA),
            vec![task(), Operation::new(create("a.md", "a\n")), task()],
            Err(NotALocalTimestamp),
            &Cell::new(0),
        );
        assert_eq!(
            broken_clock.plan.operations,
            vec![Operation::new(create("a.md", "a\n"))]
        );
        assert_eq!(broken_clock.unresolved.len(), 2);
        for left in &broken_clock.unresolved {
            let UnresolvedReason::NoLongerResolves { detail, .. } = &left.reason else {
                panic!("left out for {:?}", left.reason);
            };
            assert!(detail.contains("clock"), "{detail}");
        }

        // Layered defaults across bare creates and rule creates share one reading.
        let reads = Cell::new(0);
        let layered_res = planned_reading(
            &MemoryVault::default(),
            &schema(LAYERED),
            vec![
                Operation::new(create("a.md", "---\nkind: task\n---\n")),
                Operation::new(create("b.md", "---\nkind: task\n---\n")),
                task_with(vec![]),
            ],
            Ok(reading()),
            &reads,
        );
        assert_eq!(reads.get(), 1);
        for kind in kinds(&layered_res) {
            let OperationKind::CreateDocument { content, .. } = kind else {
                panic!("a create: {kind:?}");
            };
            assert!(
                content.contains("created: 2026-10-01T09:30:15+02:00\n"),
                "{content}"
            );
        }

        // Bare creates proposing no clock default never read the clock (even when broken).
        let stamped = schema(
            b"version: 1
rules:
  every: { required: { kind: { default: note } } }
  logs: { match: { frontmatter: { kind: log } }, required: { created: { default: '{{now}}' } } }
",
        );
        for (sent, written) in [
            ("---\nkind: mine\n---\nB\n", "---\nkind: mine\n---\nB\n"),
            ("B\n", "---\nkind: note\n---\nB\n"),
        ] {
            let reads = Cell::new(0);
            let res = planned_reading(
                &MemoryVault::default(),
                &stamped,
                vec![Operation::new(create("x.md", sent))],
                Err(NotALocalTimestamp),
                &reads,
            );
            assert_eq!(the_create(&res).1, written, "{sent:?}");
            assert_eq!(reads.get(), 0, "{sent:?}");
        }
        let reads = Cell::new(0);
        let log_res = planned_reading(
            &MemoryVault::default(),
            &stamped,
            vec![Operation::new(create("x.md", "---\nkind: log\n---\nB\n"))],
            Err(NotALocalTimestamp),
            &reads,
        );
        let [left] = log_res.unresolved.as_slice() else {
            panic!("one operation left: {:?}", log_res.unresolved);
        };
        assert!(
            format!("{:?}", left.reason).contains("clock"),
            "{:?}",
            left.reason
        );
        assert_eq!(reads.get(), 1);
    }

    /// The one create of `resolution`: its path and content.
    fn the_create(resolution: &Resolution) -> (String, String) {
        match &kinds(resolution)[..] {
            [OperationKind::CreateDocument { path, content }] => {
                (path.as_str().to_string(), content.clone())
            }
            other => panic!("one create is planned: {other:?}"),
        }
    }

    /// **Captures and caller bodies preserve exact bytes, treat caller values
    /// literally, and escape bodies or body templates opening a frontmatter fence.**
    #[test]
    fn capture_and_caller_bodies_preserve_exact_bytes_and_escape_opening_fences() {
        let vault = MemoryVault::with(&[("inbox/2026-10-01-1.md", "earlier\n")]);
        let capture = planned(
            &vault,
            vec![
                by_rule(
                    None,
                    &[],
                    fields(vec![("source", AuthoredValue::string("phone"))]),
                    Some("Call Sam.\n"),
                ),
                by_rule(None, &[], ValueMap::default(), Some("Buy milk.\n")),
            ],
        );
        assert_eq!(
            kinds(&capture),
            vec![
                create(
                    "inbox/2026-10-01-2.md",
                    "---\nsource: phone\n---\nCall Sam.\n"
                ),
                create("inbox/2026-10-01-3.md", "Buy milk.\n"),
            ]
        );

        let oversized = format!(
            "---\nnotes: {}\n---\nBody.\n",
            "x".repeat(norn_text::FRONTMATTER_MAX_BYTES)
        );
        for body in [
            "---\nstatus: forged\n---\nreal\n",
            "---\r\nstatus: forged\r\n---\r\nreal\r\n",
            "\u{feff}---\nstatus: forged\n---\nreal\n",
            "---\nnever closed\n",
            &oversized,
        ] {
            let (_, content) = the_create(&planned(
                &MemoryVault::default(),
                vec![by_rule(None, &[], ValueMap::default(), Some(body))],
            ));
            assert_eq!(content, format!("---\n---\n{body}"));
            let read = norn_text::Document::parse(&content);
            assert_eq!(
                read.frontmatter(),
                Some(&norn_text::Value::Null),
                "{body:?}"
            );
            assert!(read.diagnostics().is_empty(), "{:?}", read.diagnostics());
            assert_eq!(read.body(), body);
        }
        for body in ["--- not a fence\n", "Call Sam.\n---\n", ""] {
            let (_, content) = the_create(&planned(
                &MemoryVault::default(),
                vec![by_rule(None, &[], ValueMap::default(), Some(body))],
            ));
            assert_eq!(content, body);
        }

        let fenced = schema(
            b"version: 1\ncreatable:\n  note:\n    target: \"notes/{{seq}}.md\"\n    body: \"---\\nstatus: forged\\n---\\n\"\n",
        );
        let fenced_res = planned_reading(
            &MemoryVault::default(),
            &fenced,
            vec![by_rule(Some("note"), &[], ValueMap::default(), None)],
            Ok(reading()),
            &Cell::new(0),
        );
        assert_eq!(
            kinds(&fenced_res),
            vec![create("notes/1.md", "---\n---\n---\nstatus: forged\n---\n")]
        );

        for body in ["Call Sam.", "Line one.\r\nLine two.\r\n"] {
            let (_, content) = the_create(&planned(
                &MemoryVault::default(),
                vec![by_rule(
                    None,
                    &[],
                    fields(vec![("source", AuthoredValue::string("phone"))]),
                    Some(body),
                )],
            ));
            assert_eq!(content, format!("---\nsource: phone\n---\n{body}"));
        }

        let literal = planned(
            &MemoryVault::default(),
            vec![by_rule(
                Some("task"),
                &[("project", "NORN"), ("title", "T")],
                fields(vec![("note", AuthoredValue::string("{{now}}"))]),
                Some("Mine.\n"),
            )],
        );
        assert_eq!(
            kinds(&literal),
            vec![create(
                "tasks/NORN-1.md",
                "---\nstatus: todo\ncreated: 2026-10-01T09:30:15+02:00\nrank: 3\nnote: '{{now}}'\n---\nMine.\n"
            )]
        );
    }

    /// **Expanded creates keep author conditions, identifiers, and requirements.**
    #[test]
    fn expanded_creates_preserve_conditions_identifiers_and_requirements() {
        let guarded = || {
            task().with_conditions(vec![norn_wire::AuthorCondition::expected_value(
                DocumentPath::new("guard.md").expect("a path"),
                "status",
                norn_wire::ExpectedField::present(AuthoredValue::string("unlocked")),
            )])
        };
        let holding = MemoryVault::with(&[("guard.md", "---\nstatus: unlocked\n---\n")]);
        let ok = planned(&holding, vec![guarded()]);
        assert!(ok.unresolved.is_empty(), "{:?}", ok.unresolved);
        assert_eq!(ok.plan.operations[0].conditions, guarded().conditions);

        let failing = MemoryVault::with(&[("guard.md", "---\nstatus: locked\n---\n")]);
        let fail = planned(&failing, vec![guarded()]);
        assert!(fail.plan.transitions.is_empty());
        assert_eq!(
            fail.unresolved[0].operation.conditions,
            guarded().conditions
        );

        let made = norn_wire::OperationId::new("make-task").expect("an identifier");
        let first = norn_wire::OperationId::new("first").expect("an identifier");
        let creating = Operation::new(create("a.md", "a\n")).with_id(first.clone());
        let by_task = task()
            .with_id(made.clone())
            .with_requires(vec![first.clone()]);
        let editing = Operation::new(OperationKind::str_replace(
            DocumentPath::new("tasks/NORN-1.md").expect("a path"),
            "Ship it",
            "Shipped",
        ))
        .with_requires(vec![made.clone()]);
        let resolution = planned(&MemoryVault::default(), vec![editing, by_task, creating]);
        assert!(
            resolution.unresolved.is_empty(),
            "{:?}",
            resolution.unresolved
        );
        assert_eq!(resolution.plan.operations.len(), 3);
        assert_eq!(resolution.plan.operations[1].id.as_ref(), Some(&made));
        assert_eq!(resolution.plan.operations[1].requires, vec![first]);
        assert_eq!(
            resolution.plan.transitions,
            vec![
                norn_wire::Transition::new(
                    DocumentPath::new("a.md").expect("a path"),
                    norn_wire::FileState::absent(),
                    norn_wire::FileState::present(super::super::compose::content_hash(b"a\n")),
                ),
                norn_wire::Transition::new(
                    DocumentPath::new("tasks/NORN-1.md").expect("a path"),
                    norn_wire::FileState::absent(),
                    norn_wire::FileState::present(super::super::compose::content_hash(
                        b"---\nstatus: todo\ncreated: 2026-10-01T09:30:15+02:00\nrank: 3\n---\n# Shipped\n"
                    )),
                ),
            ]
        );
    }

    /// A schema whose creation rule, inbox and schema rules each state a
    /// layer of a created document's values.
    const LAYERED: &[u8] = b"version: 1
creatable:
  task:
    target: \"tasks/{{seq}}.md\"
    frontmatter_defaults:
      kind: task
      priority: low
inbox:
  target: \"inbox/{{seq}}.md\"
rules:
  tasks: { match: { frontmatter: { kind: task } }, required: { priority: { default: high }, owner: { default: nobody }, created: { default: '{{now}}' } } }
  every: { required: { kind: { default: note } } }
  notes: { match: { frontmatter: { kind: note } }, required: { area: { default: general } } }
";

    /// The one create `operations` plan to under [`LAYERED`]: its path and
    /// content.
    fn layered(operations: Vec<Operation>) -> (String, String) {
        the_create(&planned_reading(
            &MemoryVault::default(),
            &schema(LAYERED),
            operations,
            Ok(reading()),
            &Cell::new(0),
        ))
    }

    fn task_with(entries: Vec<(&str, AuthoredValue)>) -> Operation {
        by_rule(Some("task"), &[], fields(entries), None)
    }

    fn capture_with(entries: Vec<(&str, AuthoredValue)>) -> Operation {
        by_rule(None, &[], fields(entries), Some("Body.\n"))
    }

    /// **Layered defaults follow caller > creation default > rule default,
    /// iterate to fixpoint, and fill into the empty block above a fenced capture.**
    #[test]
    fn layered_defaults_apply_in_precedence_order_and_iterate_to_fixpoint() {
        let (_, override_content) = layered(vec![task_with(vec![(
            "priority",
            AuthoredValue::string("urgent"),
        )])]);
        assert!(
            override_content.contains("priority: urgent\n"),
            "{override_content}"
        );
        assert!(
            !override_content.contains("priority: low"),
            "{override_content}"
        );

        let (task_path, task_content) = layered(vec![task_with(vec![])]);
        assert_eq!(task_path, "tasks/1.md");
        assert_eq!(
            task_content,
            "---\nkind: task\npriority: low\ncreated: 2026-10-01T09:30:15+02:00\nowner: nobody\n---\n"
        );

        let (cap_path, cap_content) = layered(vec![capture_with(vec![
            ("kind", AuthoredValue::string("task")),
            ("owner", AuthoredValue::string("me")),
        ])]);
        assert_eq!(cap_path, "inbox/1.md");
        assert_eq!(
            cap_content,
            "---\nkind: task\nowner: me\ncreated: 2026-10-01T09:30:15+02:00\npriority: high\n---\nBody.\n"
        );

        let (_, fixpoint) = layered(vec![capture_with(vec![])]);
        assert_eq!(fixpoint, "---\nkind: note\narea: general\n---\nBody.\n");

        let (_, fenced_cap) = layered(vec![by_rule(
            None,
            &[],
            fields(vec![]),
            Some("---\nkind: task\n---\nBody\n"),
        )]);
        assert_eq!(
            fenced_cap,
            "---\nkind: note\narea: general\n---\n---\nkind: task\n---\nBody\n"
        );
    }

    /// **Bare path creates append rule defaults beneath existing frontmatter,
    /// skip unreadable blocks, and refuse uneditable blocks only when a default fills.**
    #[test]
    fn bare_path_creates_append_rule_defaults_and_handle_unreadable_or_uneditable_blocks() {
        let (_, fronted) = layered(vec![Operation::new(create(
            "notes/x.md",
            "---\nkind: task   # mine\nowner:   me\n---\nBody,\r\nkept.",
        ))]);
        assert_eq!(
            fronted,
            "---\nkind: task   # mine\nowner:   me\ncreated: 2026-10-01T09:30:15+02:00\npriority: high\n---\nBody,\r\nkept."
        );
        let (_, bare) = layered(vec![Operation::new(create("notes/y.md", "Body.\n"))]);
        assert_eq!(bare, "---\nkind: note\narea: general\n---\nBody.\n");

        let unreadable = "---\nkind: [unclosed\n---\nBody.\n";
        assert_eq!(
            layered(vec![Operation::new(create("notes/u.md", unreadable))]).1,
            unreadable
        );

        let flow_missing = planned_reading(
            &MemoryVault::default(),
            &schema(LAYERED),
            vec![Operation::new(create(
                "notes/f.md",
                "---\n{kind: note}\n---\nBody.\n",
            ))],
            Ok(reading()),
            &Cell::new(0),
        );
        let [left] = flow_missing.unresolved.as_slice() else {
            panic!("one operation left: {:?}", flow_missing.unresolved);
        };
        let UnresolvedReason::NoLongerResolves { detail, .. } = &left.reason else {
            panic!("a create that no longer resolves: {:?}", left.reason);
        };
        assert!(
            detail.starts_with("a rule default cannot be set into the document"),
            "{detail}"
        );

        let flow_complete = "---\n{kind: note, area: home}\n---\nBody.\n";
        assert_eq!(
            layered(vec![Operation::new(create("notes/c.md", flow_complete))]).1,
            flow_complete
        );
    }

    /// **A creation's defaults fixpoint reaches the logical rule counters.**
    #[test]
    fn a_creations_defaults_fixpoint_reaches_the_logical_rule_counters() {
        let evidence = std::sync::Arc::new(crate::evidence::JobEvidence::default());
        {
            let _job = evidence.attributing();
            layered(vec![capture_with(vec![])]);
        }
        let work = evidence.read().rule_work;
        assert_eq!(
            (
                work.defaults_rounds,
                work.defaults_filled,
                work.rules_evaluated
            ),
            (3, 2, 12),
            "{work:?}"
        );
    }

    /// A schema whose vault-wide rule defaults `kind: task` and
    /// `status: todo` while a rule on `kind: task` defaults `status: done`,
    /// and whose two `area` rules default `area` apart in one round.
    const CONFLICTED: &[u8] = b"version: 1
creatable:
  task:
    target: \"tasks/{{seq}}.md\"
inbox:
  target: \"inbox/{{seq}}.md\"
rules:
  wide: { required: { kind: { default: task }, status: { default: todo } } }
  tasks: { match: { frontmatter: { kind: task } }, required: { status: { default: done } } }
  west: { match: { frontmatter: { side: both } }, required: { area: { default: west } } }
  east: { match: { frontmatter: { side: both } }, required: { area: { default: east } } }
";

    /// The one reason `operation` is left unresolved for under [`CONFLICTED`].
    fn conflicted(operation: Operation) -> UnresolvedReason {
        let resolution = planned_reading(
            &MemoryVault::default(),
            &schema(CONFLICTED),
            vec![operation],
            Ok(reading()),
            &Cell::new(0),
        );
        assert!(
            resolution.plan.operations.is_empty(),
            "{:?}",
            resolution.plan
        );
        let [left] = resolution.unresolved.as_slice() else {
            panic!("one operation left: {:?}", resolution.unresolved);
        };
        left.reason.clone()
    }

    fn conflict(field: &str, candidates: &[(&str, &[&str])]) -> UnresolvedReason {
        UnresolvedReason::defaults_conflict(vec![norn_wire::ConflictingDefault::new(
            field,
            candidates
                .iter()
                .map(|(value, rules)| {
                    norn_wire::DefaultCandidate::new(
                        AuthoredValue::string(*value),
                        rules.iter().map(|rule| (*rule).to_string()),
                    )
                })
                .collect(),
        )])
    }

    /// **Defaults disagreeing in the same round or a later fixpoint round refuse
    /// naming the field and every candidate with its proposing rules.**
    #[test]
    fn conflicting_defaults_in_same_or_later_round_refuse_naming_candidates() {
        let late = conflict("status", &[("todo", &["wide"]), ("done", &["tasks"])]);
        assert_eq!(
            conflicted(by_rule(Some("task"), &[], fields(vec![]), None)),
            late
        );
        assert_eq!(conflicted(capture_with(vec![])), late);
        assert_eq!(
            conflicted(Operation::new(create("notes/x.md", "Body.\n"))),
            late
        );

        let same_round = vec![
            ("kind", AuthoredValue::string("note")),
            ("status", AuthoredValue::string("open")),
            ("side", AuthoredValue::string("both")),
        ];
        assert_eq!(
            conflicted(capture_with(same_round)),
            conflict("area", &[("east", &["east"]), ("west", &["west"])])
        );
    }

    /// **A default read from a capture its rule's `match.path` binds several
    /// ways refuses**, naming the rule, the field and two of the bindings.
    #[test]
    fn a_default_read_from_a_capture_bound_several_ways_refuses() {
        let resolution = planned_reading(
            &MemoryVault::default(),
            &schema(
                b"version: 1
rules:
  areas: { match: { path: '**/<area>/**' }, required: { area: { default: '{{path.area}}' } } }
",
            ),
            vec![Operation::new(create("a/b/c.md", "Body.\n"))],
            Ok(reading()),
            &Cell::new(0),
        );
        let [left] = resolution.unresolved.as_slice() else {
            panic!("one operation left: {:?}", resolution.unresolved);
        };
        let UnresolvedReason::AmbiguousCapture {
            rule,
            field,
            bindings,
            ..
        } = &left.reason
        else {
            panic!("an ambiguous capture: {:?}", left.reason);
        };
        assert_eq!((rule.as_str(), field.as_str()), ("areas", "area"));
        let area = |segment: &str| BTreeMap::from([("area".to_string(), segment.to_string())]);
        assert_eq!(bindings, &[area("a"), area("b")]);
    }
}
