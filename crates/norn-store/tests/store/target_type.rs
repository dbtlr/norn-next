//! Target types: a frontmatter link the rules hold to a type, judged against
//! the note it names, inside the changeset that moves either end.
//!
//! The documents here are read from Markdown through the text layer, as the
//! host reads them, and each is held to what a small set of rules says, as the
//! host's rule judgment concludes it. A store built from zero over the same
//! documents is what every incremental path is held equal to.

use std::collections::{BTreeMap, BTreeSet};

use norn_store::{
    AnchorReadings, BlockFact, Change, ContentModel, DerivationCounters, DocumentFacts,
    FrontmatterValue, HeadingFact, IncrementProvenance, KeySummaries, LinkAnchor, LinkFact,
    LinkFamily, LinkSelection, Provenance, ReloadJudgment, SchemaReloadPlan, Span, Store,
    StoredPathOrder, TargetTypes, Validation, frontmatter_of_projection,
};
use norn_testkit::equivalence::{DerivedRows, StoreProjection};
use norn_testkit::work::STEPS_PER_EMPTY_KEY;
use norn_wire::{
    FindingKind, FindingRow, Pattern, SchemaRule, Severity, ValidateParams, VaultAddress, VaultName,
};

use crate::common::{Scratch, path};

use StoredPathOrder::{AsciiCaseInsensitive as Folding, Sensitive};

// ---- fixtures ----

/// One rule of a case's schema: whose documents it selects, by their `type`
/// or every one, and what it holds one field's links to.
#[derive(Clone, Copy, Debug)]
struct Rule {
    name: &'static str,
    selects: Option<&'static str>,
    field: &'static str,
    allowed: &'static [&'static str],
    severity: Severity,
}

/// A schema a store pins: its rules, and the places it exempts.
#[derive(Clone, Copy, Debug)]
struct Schema {
    fingerprint: &'static str,
    rules: &'static [Rule],
    exempt: &'static [&'static str],
}

const TASKS: Rule = Rule {
    name: "tasks",
    selects: Some("task"),
    field: "project",
    allowed: &["project"],
    severity: Severity::Error,
};

const PARENTS: Rule = Rule {
    name: "parents",
    selects: None,
    field: "parent",
    allowed: &["initiative", "phase"],
    severity: Severity::Warning,
};

/// What most cases pin: two rules on two fields, and an exempt folder.
const HOLDING: Schema = Schema {
    fingerprint: "holding",
    rules: &[TASKS, PARENTS],
    exempt: &["exempt/**"],
};

/// The same places with no target type.
const UNHOLDING: Schema = Schema {
    fingerprint: "unholding",
    rules: &[],
    exempt: &["exempt/**"],
};

/// `HOLDING` with a second rule on `project`, sharing one name of three.
const NARROWED: Schema = Schema {
    fingerprint: "narrowed",
    rules: &[
        TASKS,
        PARENTS,
        Rule {
            name: "areas",
            selects: None,
            field: "project",
            allowed: &["area", "goal"],
            severity: Severity::Warning,
        },
    ],
    exempt: &["exempt/**"],
};

/// `HOLDING` with other severities, another selector and another exemption.
const MOVED: Schema = Schema {
    fingerprint: "moved",
    rules: &[
        Rule {
            severity: Severity::Warning,
            selects: Some("chore"),
            ..TASKS
        },
        Rule {
            severity: Severity::Error,
            ..PARENTS
        },
    ],
    exempt: &["notes/**"],
};

impl Schema {
    fn model(&self) -> ContentModel {
        let ruled = self.rules.iter().fold(
            ContentModel::under(self.fingerprint)
                .declare_ambiguity_ignore(Pattern::parse("archive/**").expect("a glob")),
            |model, rule| model.declare_rule(SchemaRule::new(rule.name, rule.severity)),
        );
        self.exempt.iter().fold(ruled, |model, glob| {
            model.declare_validation_exempt(Pattern::parse(glob).expect("an exempt glob"))
        })
    }

    /// What the document at `at` holding `frontmatter` is held to: each
    /// field's names allowed by every rule selecting the document, the rules,
    /// and the highest of their severities; nothing for an exempt document.
    fn holds(
        &self,
        at: &str,
        frontmatter: Option<&FrontmatterValue>,
        order: StoredPathOrder,
    ) -> BTreeMap<String, TargetTypes> {
        let mut held: BTreeMap<String, TargetTypes> = BTreeMap::new();
        if self.model().exempts(at, order) {
            return held;
        }
        let kind = match frontmatter {
            Some(FrontmatterValue::Map(entries)) => {
                entries.iter().find_map(|(key, value)| match value {
                    FrontmatterValue::String(text) if key == "type" => Some(text.as_str()),
                    _ => None,
                })
            }
            _ => None,
        };
        for rule in self.rules {
            if rule.selects.is_some() && rule.selects != kind {
                continue;
            }
            let allowed: BTreeSet<String> =
                rule.allowed.iter().map(|name| name.to_string()).collect();
            let entry = held
                .entry(rule.field.to_string())
                .or_insert_with(|| TargetTypes {
                    allowed: allowed.clone(),
                    rules: BTreeSet::new(),
                    severity: Severity::Warning,
                });
            entry.allowed.retain(|name| allowed.contains(name));
            entry.rules.insert(rule.name.to_string());
            if rule.severity == Severity::Error {
                entry.severity = Severity::Error;
            }
        }
        held
    }
}

fn projected(value: &norn_text::Value) -> FrontmatterValue {
    match value {
        norn_text::Value::Null => FrontmatterValue::Null,
        norn_text::Value::Bool(flag) => FrontmatterValue::Bool(*flag),
        norn_text::Value::Int(number) => FrontmatterValue::Int(*number),
        norn_text::Value::Float(number) => FrontmatterValue::Float(*number),
        norn_text::Value::String(text) => FrontmatterValue::String(text.clone()),
        norn_text::Value::Sequence(items) => {
            FrontmatterValue::Sequence(items.iter().map(projected).collect())
        }
        norn_text::Value::Map(entries) => FrontmatterValue::Map(
            entries
                .iter()
                .map(|(key, value)| (key.to_owned(), projected(value)))
                .collect(),
        ),
    }
}

fn span(value: norn_text::SourceSpan) -> Span {
    Span {
        line: value.line as u64,
        column: value.column as u64,
        byte_offset: value.byte_offset as u64,
    }
}

fn link(field: Option<&str>, link: norn_text::Link) -> LinkFact {
    LinkFact {
        field: field.map(str::to_string),
        family: match link.family {
            norn_text::LinkFamily::Wikilink => LinkFamily::Wikilink,
            norn_text::LinkFamily::Markdown => LinkFamily::Markdown,
        },
        embed: link.embed,
        protocol: link.protocol,
        target: link.target,
        title: link.title,
        anchor: match (link.anchor, link.block_ref) {
            (Some(written), _) => {
                norn_text::anchor_readings(&written).map(|readings| LinkAnchor::Heading {
                    written,
                    readings: AnchorReadings {
                        text: readings.text,
                        marked: readings.marked,
                    },
                })
            }
            (None, Some(id)) => (!id.is_empty()).then_some(LinkAnchor::Block { id }),
            (None, None) => None,
        },
        span: link.span.map(span),
    }
}

/// The document `source` spells at `at`, held to what `schema` says of it.
fn read(at: &str, source: &str, schema: &Schema, order: StoredPathOrder) -> DocumentFacts {
    let document = norn_text::Document::parse(source);
    let scan = document.source_scan();
    let mut facts = DocumentFacts::new(
        path(at),
        format!("hash-{at}-{source}"),
        document.body(),
        source.len() as u64,
    )
    .with_frontmatter(document.frontmatter().map(projected), &schema.model());
    facts.body_offset = document.body_start() as u64;
    facts.body_facts_derived = true;
    facts.frontmatter_diagnostic_count = document
        .diagnostics()
        .iter()
        .filter(|diagnostic| diagnostic.code.frontmatter_scoped())
        .count() as u32;
    facts.links = document
        .frontmatter_field_wikilinks()
        .into_iter()
        .map(|held| link(Some(held.field), held.link))
        .chain(scan.links().into_iter().map(|held| link(None, held)))
        .collect();
    facts.headings = scan
        .headings()
        .iter()
        .map(|heading| HeadingFact {
            level: heading.level,
            text: heading.text.clone(),
            reading: norn_text::heading_reading(&heading.text),
            slug: heading.slug.clone(),
            span: span(heading.span),
            body_offset: heading.body_offset as u64,
            inside_container: heading.inside_container,
        })
        .collect();
    facts.blocks = scan
        .block_ids()
        .into_iter()
        .map(|block| BlockFact {
            block_id: block.id,
            span: None,
        })
        .collect();
    facts.target_types = schema.holds(at, facts.frontmatter(), order);
    facts
}

/// What a case holds at a path: a note's source, a note nothing could read,
/// or a file that is no note.
#[derive(Clone, Debug, PartialEq)]
enum Held {
    Note(String),
    Unreadable,
    File,
}

fn note(source: &str) -> Option<Held> {
    Some(Held::Note(source.to_string()))
}

/// A store under a schema, and what it holds, written one changeset at a time.
struct Vault {
    // Held for the vault's life: dropping a scratch removes its directory.
    _scratch: Scratch,
    store: Store,
    order: StoredPathOrder,
    schema: Schema,
    held: BTreeMap<String, Held>,
    label: String,
}

fn pinned(scratch: &Scratch, order: StoredPathOrder, schema: &Schema) -> Store {
    let mut store = scratch.open_under(order);
    store
        .begin_request()
        .pin_vault_schema(schema.fingerprint.as_bytes(), schema.fingerprint)
        .expect("pinning a schema");
    store
}

/// The entry that takes `at` from `was` to `now`.
fn change(
    at: &str,
    was: Option<&Held>,
    now: Option<&Held>,
    schema: &Schema,
    order: StoredPathOrder,
) -> Option<Change> {
    match (was, now) {
        (_, Some(Held::Note(source))) => Some(Change::Upsert(read(at, source, schema, order))),
        (_, Some(Held::Unreadable)) => Some(Change::Unreadable { path: path(at) }),
        (_, Some(Held::File)) => Some(Change::FileBirth { path: path(at) }),
        (Some(Held::File), None) => Some(Change::FileDeath { path: path(at) }),
        (Some(_), None) => Some(Change::Death {
            path: path(at),
            provenance: Provenance::WatcherRemoval,
        }),
        (None, None) => None,
    }
}

impl Vault {
    fn new(label: &str, order: StoredPathOrder, schema: Schema) -> Self {
        let scratch = Scratch::new(label);
        let mut store = pinned(&scratch, order, &schema);
        store
            .finish_construction()
            .expect("finishing an empty store's construction");
        Vault {
            _scratch: scratch,
            store,
            order,
            schema,
            held: BTreeMap::new(),
            label: label.to_string(),
        }
    }

    fn holding(label: &str, schema: Schema, notes: &[(&str, &str)]) -> Self {
        let mut vault = Vault::new(label, Sensitive, schema);
        vault.write(notes);
        vault
    }

    /// Take each path to what stands beside it, in one changeset.
    fn take(&mut self, changes: &[(&str, Option<Held>)]) -> DerivationCounters {
        self.take_measured(changes).0
    }

    /// [`Vault::take`], beside the steps the changeset's reads took.
    fn take_measured(&mut self, changes: &[(&str, Option<Held>)]) -> (DerivationCounters, u64) {
        let mut entries = Vec::new();
        for (at, now) in changes {
            let was = match now {
                Some(now) => self.held.insert(at.to_string(), now.clone()),
                None => self.held.remove(*at),
            };
            entries.extend(change(
                at,
                was.as_ref(),
                now.as_ref(),
                &self.schema,
                self.order,
            ));
        }
        let mut request = self.store.begin_request();
        request
            .apply_increment(
                IncrementProvenance::Derived,
                entries,
                &[],
                &self.schema.model(),
            )
            .unwrap_or_else(|refusal| panic!("{}: a changeset: {refusal}", self.label));
        let steps = request.read_steps();
        (request.finish(), steps)
    }

    fn write(&mut self, notes: &[(&str, &str)]) -> DerivationCounters {
        let changes: Vec<_> = notes
            .iter()
            .map(|(at, source)| (*at, note(source)))
            .collect();
        self.take(&changes)
    }

    /// Reload the store to `schema` in the database, as the host does.
    fn reload(&mut self, schema: Schema) -> DerivationCounters {
        let (old, new) = (self.schema.model(), schema.model());
        let pin = self
            .store
            .begin_request()
            .pin_vault_schema_for_reload(&SchemaReloadPlan {
                bytes: schema.fingerprint.as_bytes(),
                fingerprint: schema.fingerprint,
                old_model: Some(&old),
                new_model: &new,
            })
            .expect("pinning for the reload");
        let order = self.order;
        let mut request = self.store.begin_request();
        request
            .apply_schema_reload::<norn_store::StoreError>(
                &new,
                &pin,
                !schema.rules.is_empty(),
                false,
                |document| {
                    let frontmatter = document
                        .frontmatter
                        .as_deref()
                        .map(frontmatter_of_projection)
                        .transpose()?;
                    Ok(ReloadJudgment {
                        findings: Vec::new(),
                        target_types: schema.holds(
                            document.path.as_str(),
                            frontmatter.as_ref(),
                            order,
                        ),
                    })
                },
                |_| {},
            )
            .expect("the reload");
        self.schema = schema;
        request.finish()
    }

    /// Hold the store equal to one built from zero over what it holds, under
    /// the testkit's comparator, field by field.
    fn assert_rebuilds(&mut self, subject: &str) {
        let scratch = Scratch::new(&format!("{}-rebuilt", self.label));
        let mut rebuilt = pinned(&scratch, self.order, &self.schema);
        rebuilt
            .begin_request()
            .apply_increment(
                IncrementProvenance::Derived,
                self.held
                    .iter()
                    .filter_map(|(at, now)| change(at, None, Some(now), &self.schema, self.order))
                    .collect::<Vec<_>>(),
                &[],
                &self.schema.model(),
            )
            .expect("building from zero");
        rebuilt.finish_construction().expect("finishing the build");
        StoreProjection::read(&mut self.store)
            .expect("a projection")
            .assert_equivalent(
                &StoreProjection::read(&mut rebuilt).expect("a projection"),
                subject,
            );
        assert_eq!(
            DerivedRows::read(&mut self.store)
                .expect("the derived rows")
                .fields(),
            DerivedRows::read(&mut rebuilt)
                .expect("the derived rows")
                .fields(),
            "{subject}"
        );
        self.store.verify_integrity().expect(subject);
    }

    /// The findings a validate answers under `params`, with the rules each
    /// cites resolved.
    fn validated(&self, params: impl FnOnce(ValidateParams) -> ValidateParams) -> Vec<Row> {
        let reader = std::sync::Arc::new(self.store.open_reader().reader.expect("a reader"));
        let answer = reader
            .try_take()
            .expect("a connection")
            .establish()
            .expect("a snapshot")
            .validate(
                &params(ValidateParams::new(VaultAddress::name(
                    VaultName::new("notes").expect("a name"),
                ))),
                &self.schema.model(),
            )
            .unwrap_or_else(|refusal| panic!("a validate: {refusal}"));
        assert_eq!(answer.unsatisfied, Vec::new());
        let Validation::Findings {
            rows, rule_sets, ..
        } = answer.answer
        else {
            panic!("a page of findings");
        };
        rows.into_iter()
            .map(|row| {
                let rules = row
                    .rule_set
                    .and_then(|id| rule_sets.iter().find(|set| set.id == id))
                    .map(|set| set.rules.clone())
                    .unwrap_or_default();
                Row { row, rules }
            })
            .collect()
    }

    /// Each wrong target type standing, as its holder, field, link, note,
    /// type found and types allowed.
    fn wrong(&self) -> Vec<Wrong> {
        self.validated(|params| params.with_kinds([FindingKind::WrongTargetType]))
            .iter()
            .map(Wrong::of)
            .collect()
    }

    /// The kinds standing at `at`, in the order a reader reads them.
    fn kinds(&mut self, at: &str) -> Vec<String> {
        self.store
            .begin_request()
            .stored_findings(&path(at))
            .expect("reading findings")
            .into_iter()
            .map(|finding| finding.kind)
            .collect()
    }
}

struct Row {
    row: FindingRow,
    rules: Vec<String>,
}

/// One wrong target type as a case reads it.
#[derive(Debug, Eq, PartialEq)]
struct Wrong {
    at: String,
    field: String,
    link: String,
    note: String,
    found: Option<String>,
    allowed: Vec<String>,
}

impl Wrong {
    fn of(Row { row, .. }: &Row) -> Self {
        let target_type = row.target_type.as_ref().expect("the link and the types");
        assert_eq!(row.head.total(), 1, "the one note the link names");
        assert_eq!(row.head.candidates().len(), 1);
        assert_eq!(
            target_type.allowed.total() as usize,
            target_type.allowed.types().len()
        );
        Wrong {
            at: row.path.as_str().to_string(),
            field: row.target.clone().expect("the field"),
            link: target_type.link.clone(),
            note: row.head.candidates()[0].path.as_str().to_string(),
            found: row.value.as_ref().map(|value| value.text().to_string()),
            allowed: target_type.allowed.types().to_vec(),
        }
    }
}

fn wrong(
    at: &str,
    field: &str,
    link: &str,
    note: &str,
    found: Option<&str>,
    allowed: &[&str],
) -> Wrong {
    Wrong {
        at: at.to_string(),
        field: field.to_string(),
        link: link.to_string(),
        note: note.to_string(),
        found: found.map(str::to_string),
        allowed: allowed.iter().map(|name| name.to_string()).collect(),
    }
}

fn counted(counters: &DerivationCounters, name: &str) -> u64 {
    counters
        .get(name)
        .unwrap_or_else(|| panic!("the counter `{name}`"))
}

/// A task holding `project` as written.
fn task(project: &str) -> String {
    format!("---\ntype: task\nproject: {project}\n---\nA task.\n")
}

/// A note of `kind`, as YAML writes it, over `body`.
fn typed(kind: &str, body: &str) -> String {
    format!("---\ntype: {kind}\n---\n{body}\n")
}

// ---- what is judged ----

/// **Each link a constrained field holds is judged on its own, by the exact
/// text of the note's `type`.** A scalar's link, each list entry's and one
/// inside longer text are each judged; an alias and a heading decide nothing
/// and the heading stays in the link as written; a body link, a Markdown link
/// and an unconstrained field's links are not judged. The row carries the
/// field, the link, the note, the type found and the types allowed, and cites
/// every contributing rule at the highest of their severities.
#[test]
fn each_link_of_a_constrained_field_is_judged_by_the_notes_exact_type() {
    let vault = Vault::holding(
        "target-type-judged",
        NARROWED,
        &[
            ("p/right.md", &typed("project", "x")),
            ("p/goal.md", &typed("goal", "x")),
            ("p/cased.md", &typed("Project", "x")),
            ("p/number.md", &typed("5", "x")),
            ("p/listed.md", &typed("[project]", "x")),
            ("p/mapped.md", &typed("{ a: project }", "x")),
            ("p/null.md", &typed("null", "x")),
            ("p/untyped.md", "---\nstatus: open\n---\nx\n"),
            ("p/bare.md", "x\n"),
            ("p/phase.md", &typed("phase", "# Plan\n")),
            (
                "h/parents.md",
                "---\nparent:\n  - \"[[phase]]\"\n  - \"[[phase#Plan|the plan]]\"\n  - \"see [[cased]] and [[number]]\"\n  - \"[[listed]]\"\n  - \"[[mapped]]\"\n  - \"[[null]]\"\n  - \"[[untyped]]\"\n  - \"[[bare]]\"\n  - \"[md](../p/goal.md)\"\n  - goal\nother: \"[[goal]]\"\n---\n[[goal]] and [md](../p/goal.md)\n",
            ),
            ("h/scalar.md", &task("\"[[p/goal#Nope|x]]\"")),
        ],
    );
    let parents: &[&str] = &["initiative", "phase"];
    assert_eq!(
        vault.wrong(),
        [
            wrong(
                "h/parents.md",
                "parent",
                "cased",
                "p/cased.md",
                Some("Project"),
                parents
            ),
            wrong(
                "h/parents.md",
                "parent",
                "number",
                "p/number.md",
                Some("5"),
                parents
            ),
            wrong(
                "h/parents.md",
                "parent",
                "listed",
                "p/listed.md",
                Some("[\"project\"]"),
                parents
            ),
            wrong(
                "h/parents.md",
                "parent",
                "mapped",
                "p/mapped.md",
                Some("{\"a\":\"project\"}"),
                parents
            ),
            wrong("h/parents.md", "parent", "null", "p/null.md", None, parents),
            wrong(
                "h/parents.md",
                "parent",
                "untyped",
                "p/untyped.md",
                None,
                parents
            ),
            wrong("h/parents.md", "parent", "bare", "p/bare.md", None, parents),
            // Two rules that share no name allow no type, whatever it is.
            wrong(
                "h/scalar.md",
                "project",
                "p/goal#Nope",
                "p/goal.md",
                Some("goal"),
                &[]
            ),
        ]
    );
    let rows = vault.validated(|params| params);
    let scalar = rows
        .iter()
        .find(|row| {
            row.row.path.as_str() == "h/scalar.md" && row.row.kind == FindingKind::WrongTargetType
        })
        .expect("the scalar's finding");
    assert_eq!(scalar.rules, ["areas", "tasks"]);
    assert_eq!(scalar.row.severity, Severity::Error);
    assert_ne!(scalar.row.message, "", "a person reads a message");
    let missing = rows
        .iter()
        .find(|row| row.row.kind == FindingKind::WrongTargetType && row.row.value.is_none())
        .expect("a missing type");
    assert_ne!(
        scalar.row.message, missing.row.message,
        "a missing type is said to be missing"
    );
    assert!(
        rows.iter().any(|row| {
            row.row.path.as_str() == "h/scalar.md" && row.row.kind == FindingKind::MissingHeading
        }),
        "a missing heading stands beside the wrong type"
    );
    assert!(
        rows.iter()
            .filter(|row| row.row.kind != FindingKind::WrongTargetType)
            .all(|row| row.row.target_type.is_none() && row.row.rule_set.is_none()),
        "no other kind carries a target type"
    );

    // Selected by rule, severity and kind as any rule finding is.
    let by_rule = |name: &str| {
        vault
            .validated(|params| params.with_rule(name))
            .iter()
            .map(|row| row.row.path.as_str().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(by_rule("tasks"), ["h/scalar.md"]);
    assert_eq!(by_rule("areas"), ["h/scalar.md"]);
    assert_eq!(by_rule("parents").len(), 7);
    assert_eq!(
        vault
            .validated(|params| params.with_severity(Severity::Error))
            .len(),
        1
    );
}

/// **Two links to one note are two findings**, each at its own link.
#[test]
fn two_links_to_one_note_are_two_findings() {
    let mut vault = Vault::holding(
        "target-type-twice",
        HOLDING,
        &[
            ("area.md", &typed("area", "x")),
            ("t.md", &task("[\"[[area]]\", \"[[area|again]]\"]")),
        ],
    );
    let found = wrong(
        "t.md",
        "project",
        "area",
        "area.md",
        Some("area"),
        &["project"],
    );
    let stands = vault.wrong();
    assert_eq!(stands.len(), 2);
    assert!(stands.iter().all(|stands| *stands == found), "{stands:?}");
    vault.assert_rebuilds("two links to one note");
}

/// **A long type and many allowed names leave the row bounded**, and the type
/// is told from another by its whole text.
#[test]
fn a_long_type_is_carried_as_a_head() {
    let long = "x".repeat(5_000);
    let vault = Vault::holding(
        "target-type-long",
        HOLDING,
        &[
            ("area.md", &typed(&long, "x")),
            ("t.md", &task("\"[[area]]\"")),
        ],
    );
    let rows = vault.validated(|params| params);
    let value = rows[0].row.value.as_ref().expect("the type found");
    assert_eq!(value.byte_length(), 5_000);
    assert!(value.is_truncated());
}

// ---- what is not judged, and each way into and out of it ----

/// **A link naming no one readable, judged note raises no wrong type**, and
/// each change into or out of such a state is followed: broken, ambiguous, a
/// vault file, an unreadable note, one whose frontmatter nothing read, an
/// exempt note, and an exempt holder.
#[test]
fn links_with_no_type_to_judge_raise_none_and_every_change_of_state_is_followed() {
    for order in [Sensitive, Folding] {
        let mut vault = Vault::new("target-type-unjudged", order, HOLDING);
        vault.write(&[("t.md", &task("\"[[area]]\""))]);
        let stands = |at: &str| {
            vec![wrong(
                "t.md",
                "project",
                "area",
                at,
                Some("area"),
                &["project"],
            )]
        };
        let area = typed("area", "x");
        let unread = "---\ntype: [area\nstatus: }\n---\nx\n".to_string();
        assert!(
            norn_text::Document::parse(&unread)
                .frontmatter_refusal()
                .is_some(),
            "the block is one nothing reads"
        );
        type Step<'a> = (
            &'a str,
            Vec<(&'a str, Option<Held>)>,
            Vec<Wrong>,
            &'a [&'a str],
        );
        let steps: Vec<Step<'_>> = vec![
            ("broken", vec![], none_of(), &["link/broken"]),
            (
                "created",
                vec![("p/area.md", note(&area))],
                stands("p/area.md"),
                &["field/wrong-target-type"],
            ),
            (
                "a second note of the name",
                vec![("q/area.md", note(&typed("project", "x")))],
                none_of(),
                &["link/ambiguous"],
            ),
            ("the first gone", vec![("p/area.md", None)], none_of(), &[]),
            (
                "the second retyped",
                vec![("q/area.md", note(&area))],
                stands("q/area.md"),
                &["field/wrong-target-type"],
            ),
            (
                "its frontmatter unread",
                vec![("q/area.md", note(&unread))],
                none_of(),
                &[],
            ),
            (
                "read again",
                vec![("q/area.md", note(&area))],
                stands("q/area.md"),
                &["field/wrong-target-type"],
            ),
            (
                "its bytes unread",
                vec![("q/area.md", Some(Held::Unreadable))],
                none_of(),
                &[],
            ),
            (
                "moved into the exempt folder",
                vec![("q/area.md", None), ("exempt/area.md", note(&area))],
                none_of(),
                &[],
            ),
            (
                "moved out of it",
                vec![("exempt/area.md", None), ("r/area.md", note(&area))],
                stands("r/area.md"),
                &["field/wrong-target-type"],
            ),
            (
                "deleted, a file of the name standing",
                vec![("r/area.md", None), ("r/area.png", Some(Held::File))],
                none_of(),
                &["link/broken"],
            ),
            (
                "the link names the file",
                vec![("t.md", note(&task("\"[[area.png]]\"")))],
                none_of(),
                &[],
            ),
            (
                "the link names a wrong note",
                vec![
                    ("t.md", note(&task("\"[[area]]\""))),
                    ("r/area.md", note(&area)),
                ],
                stands("r/area.md"),
                &["field/wrong-target-type"],
            ),
            (
                "the holder is no longer selected",
                vec![(
                    "t.md",
                    note("---\ntype: note\nproject: \"[[area]]\"\n---\nx\n"),
                )],
                none_of(),
                &[],
            ),
        ];
        for (subject, changes, expected, kinds) in steps {
            let subject = format!("{subject} on a {order:?} root");
            vault.take(&changes);
            assert_eq!(vault.wrong(), expected, "{subject}");
            assert_eq!(vault.kinds("t.md"), kinds, "{subject}");
            vault.assert_rebuilds(&subject);
        }
        // An exempt holder's links are held to nothing.
        vault.write(&[("exempt/t.md", &task("\"[[area]]\""))]);
        assert_eq!(vault.wrong(), Vec::new());
        vault.assert_rebuilds("an exempt holder");
    }
}

fn none_of() -> Vec<Wrong> {
    Vec::new()
}

/// **A note's type alone moving is followed in both directions**, gaining and
/// losing one included, whatever else the edit moves, and by both the edit
/// that leaves the body standing and one that rewrites it.
#[test]
fn a_retyped_note_moves_its_holders_findings_in_both_directions() {
    let holders = [
        ("a.md", task("\"[[hub]]\"")),
        ("b.md", task("[\"[[hub#Top]]\", \"[[other]]\"]")),
    ];
    let mut vault = Vault::new("target-type-retyped", Sensitive, HOLDING);
    for (at, source) in &holders {
        vault.write(&[(at, source)]);
    }
    vault.write(&[
        ("hub.md", &typed("project", "# Top\nbody")),
        ("other.md", &typed("project", "x")),
    ]);
    assert_eq!(vault.wrong(), Vec::new());
    let found = |kind: Option<&str>| {
        vec![
            wrong("a.md", "project", "hub", "hub.md", kind, &["project"]),
            wrong("b.md", "project", "hub#Top", "hub.md", kind, &["project"]),
        ]
    };
    for (subject, source, expected) in [
        (
            "another type",
            typed("area", "# Top\nbody"),
            found(Some("area")),
        ),
        ("back", typed("project", "# Top\nbody"), Vec::new()),
        (
            "none",
            "---\nstatus: x\n---\n# Top\nbody\n".to_string(),
            found(None),
        ),
        ("no block", "# Top\nbody\n".to_string(), found(None)),
        (
            "a list",
            typed("[project]", "# Top\nbody"),
            found(Some("[\"project\"]")),
        ),
        (
            "back with a new body",
            typed("project", "# Top\nother"),
            Vec::new(),
        ),
        (
            "wrong with a new body",
            typed("area", "# Top\nmore"),
            found(Some("area")),
        ),
    ] {
        let counters = vault.write(&[("hub.md", &source)]);
        assert_eq!(vault.wrong(), expected, "{subject}");
        if subject != "no block" {
            assert_eq!(
                counted(&counters, "target_types_judged"),
                2,
                "{subject}: the two links to the note and no other"
            );
        }
        vault.assert_rebuilds(subject);
    }
    // The type moved and an anchor with it: the link reached both ways is
    // judged once.
    let counters = vault.write(&[("hub.md", &typed("project", "# Bottom\nmore"))]);
    assert_eq!(counted(&counters, "links_redecided"), 2);
    assert_eq!(vault.kinds("b.md"), ["link/missing-heading"]);
    vault.assert_rebuilds("a type and an anchor");
}

// ---- the work ----

/// `links` tasks held to the type of `hub.md`, beside as many body links to
/// it, a second hub with links of its own, and `unrelated` notes.
fn hub(label: &str, schema: Schema, links: usize, unrelated: usize) -> Vault {
    let mut notes: Vec<(String, String)> = vec![
        ("hub.md".to_string(), typed("project", "# Top\nbody")),
        ("side.md".to_string(), typed("project", "x")),
    ];
    for at in 0..links {
        notes.push((format!("h/{at:05}.md"), task("\"[[hub]]\"")));
        notes.push((format!("b/{at:05}.md"), "see [[hub]]\n".to_string()));
        notes.push((format!("s/{at:05}.md"), task("\"[[side]]\"")));
    }
    for at in 0..unrelated {
        notes.push((
            format!("u/{at:05}.md"),
            format!("---\ntype: note\n---\nnote {at}\n"),
        ));
    }
    let notes: Vec<(&str, &str)> = notes
        .iter()
        .map(|(at, source)| (at.as_str(), source.as_str()))
        .collect();
    Vault::holding(label, schema, &notes)
}

/// **Retyping a note costs the constrained links to it**, at two scales, and
/// nothing for the links no rule constrains, for another note's links or for
/// the vault around them; every edit that leaves the type alone costs this
/// rule nothing.
#[test]
fn the_work_of_a_type_change_follows_the_constrained_links_to_the_note() {
    for (links, unrelated) in [(20, 0), (20, 400), (300, 0)] {
        let mut vault = hub("target-type-work", HOLDING, links, unrelated);
        let subject = format!("{links} links beside {unrelated} notes");
        let mut spent = |source: &str| {
            let counters = vault.write(&[("hub.md", source)]);
            (
                counted(&counters, "links_redecided"),
                counted(&counters, "target_types_judged"),
                counted(&counters, "link_health_keys_resolved"),
            )
        };
        // One key holds every link, resolved once across its pages.
        let retyped = (links as u64, links as u64, 1);
        assert_eq!(spent(&typed("area", "# Top\nbody")), retyped, "{subject}");
        for (edit, source) in [
            ("a body edit", typed("area", "# Top\nbody, longer")),
            (
                "another field",
                "---\ntype: area\nstatus: open\n---\n# Top\nbody, longer\n".to_string(),
            ),
            ("a heading edit", typed("area", "# Other\nbody")),
            ("the same bytes", typed("area", "# Other\nbody")),
            (
                "the type respelled",
                "---\ntype: \"area\"\n---\n# Other\nbody\n".to_string(),
            ),
        ] {
            assert_eq!(spent(&source), (0, 0, 0), "{subject}: {edit}");
        }
        assert_eq!(
            spent(&typed("project", "# Other\nbody")),
            retyped,
            "{subject}"
        );
        let unrelated = vault.write(&[("u/new.md", &typed("note", "x"))]);
        assert_eq!(counted(&unrelated, "target_types_judged"), 0, "{subject}");
        assert_eq!(vault.wrong(), Vec::new(), "{subject}");
    }
}

/// **Retyping or retitling notes no link names costs a share of an occupancy
/// read for each key they are named by**, and no read of links per key,
/// however many notes move at once and though another note's links are held to
/// a type. More than one occupancy chunk of keys moves.
#[test]
fn moving_the_type_or_heading_of_notes_no_link_names_reads_no_links() {
    const NOTES: usize = 300;
    /// The keys a note at `u/00000.md` is named by: two suffixes and a path.
    const KEYS: u64 = 3;
    let mut vault = hub("target-type-unnamed", HOLDING, 1, NOTES);
    let place = |at: usize| format!("u/{at:05}.md");
    for (edit, source) in [
        ("retyped", typed("area", "x")),
        ("retitled", typed("area", "# Top\nx")),
    ] {
        let changes: Vec<(String, _)> = (0..NOTES).map(|at| (place(at), note(&source))).collect();
        let changes: Vec<(&str, _)> = changes
            .iter()
            .map(|(at, now)| (at.as_str(), now.clone()))
            .collect();
        let (counters, steps) = vault.take_measured(&changes);
        assert_eq!(counted(&counters, "links_redecided"), 0, "{edit}");
        let most = STEPS_PER_EMPTY_KEY * KEYS * NOTES as u64;
        assert!(
            steps <= most,
            "{NOTES} notes {edit} took {steps} steps, more than {most}"
        );
    }
    vault.assert_rebuilds("notes no link names");
}

/// **A schema stating no target type compares no type at all**: retyping a
/// popular note reaches no link, and no judgment reads one.
#[test]
fn a_schema_with_no_target_type_pays_nothing_for_a_type_change() {
    let mut vault = hub("target-type-unused", UNHOLDING, 20, 0);
    let mut request = vault.store.begin_request();
    let before = request.read_steps();
    request
        .apply_increment(
            IncrementProvenance::Derived,
            [Change::Upsert(read(
                "hub.md",
                &typed("area", "# Top\nbody"),
                &UNHOLDING,
                Sensitive,
            ))],
            &[],
            &UNHOLDING.model(),
        )
        .expect("a retype");
    assert_eq!(
        request.read_steps() - before,
        0,
        "no link is read for a type no rule reads"
    );
    let counters = request.finish();
    assert_eq!(counted(&counters, "links_redecided"), 0);
    assert_eq!(counted(&counters, "target_types_judged"), 0);
}

/// **A link's two findings falling in two pages of one class are both
/// replaced.** Every holder here has a missing heading beside a wrong type,
/// each finding keyed under the class its note is named in and not under any
/// key the changeset moves, so the findings pass reads them, more than a page
/// of them, and meets one link's pair across the page's edge.
#[test]
fn a_links_two_findings_split_across_a_page_are_both_replaced() {
    let mut notes: Vec<(String, String)> =
        vec![("x/t.md".to_string(), typed("area", "# Top\nbody"))];
    // An odd count ahead of the pairs, so some pair straddles a page's edge.
    notes.push((
        "a/first.md".to_string(),
        "see [p](../x/t.md#Nope)\n".to_string(),
    ));
    for at in 0..300 {
        notes.push((format!("h/{at:05}.md"), task("\"[[vault://x/t#Nope]]\"")));
    }
    let notes: Vec<(&str, &str)> = notes
        .iter()
        .map(|(at, source)| (at.as_str(), source.as_str()))
        .collect();
    let mut vault = Vault::holding("target-type-pages", HOLDING, &notes);
    assert_eq!(vault.kinds("h/00000.md").len(), 2);
    // A second note of the stem renames the first in every finding.
    vault.write(&[("y/t.md", &typed("area", "x"))]);
    assert_eq!(vault.wrong().len(), 100, "a full page of them");
    vault.assert_rebuilds("a renamed candidate");
}

// ---- reload ----

/// **A reload that adds, narrows, moves or removes a target type lands what a
/// build from zero lands**: the rules, their severities, their selectors and
/// the exemption alike, whether or not the bytes of any document moved.
#[test]
fn a_reload_lands_the_target_types_a_rebuild_lands() {
    let notes: &[(&str, &str)] = &[
        ("notes/area.md", &typed("area", "x")),
        ("notes/project.md", &typed("project", "x")),
        ("exempt/goal.md", &typed("goal", "x")),
        ("top.md", &typed("goal", "x")),
        (
            "t.md",
            &task("[\"[[area]]\", \"[[goal]]\", \"[[top]]\", \"[[gone]]\"]"),
        ),
        ("notes/t2.md", &task("\"[[project#Nope]]\"")),
        ("exempt/t3.md", &task("\"[[area]]\"")),
        (
            "c.md",
            "---\ntype: chore\nproject: \"[[top]]\"\nparent: \"[[area]]\"\n---\nx\n",
        ),
    ];
    let mut vault = Vault::holding("target-type-reload", UNHOLDING, notes);
    let mut stood = BTreeSet::new();
    for schema in [
        HOLDING, NARROWED, MOVED, HOLDING, UNHOLDING, MOVED, UNHOLDING, NARROWED,
    ] {
        let counters = vault.reload(schema);
        vault.assert_rebuilds(&format!("a reload to {}", schema.fingerprint));
        stood.insert(vault.wrong().len());
        assert_eq!(
            counted(&counters, "target_types_judged") == 0,
            schema.rules.is_empty(),
            "{}",
            schema.fingerprint
        );
        // The store the reload left follows an edit as any other does.
        vault.write(&[("notes/area.md", &typed("phase", "x"))]);
        vault.assert_rebuilds(&format!("an edit after {}", schema.fingerprint));
        vault.write(&[("notes/area.md", &typed("area", "x"))]);
    }
    assert!(
        stood.len() > 2,
        "the schemas say different things: {stood:?}"
    );
}

/// **A pin that no reload follows empties what the old rules held**, so a
/// changeset before the documents are derived again judges no link by a rule
/// the store no longer pins.
#[test]
fn a_pin_empties_what_the_previous_rules_held_links_to() {
    let mut vault = Vault::holding(
        "target-type-pin",
        HOLDING,
        &[
            ("area.md", &typed("area", "x")),
            ("t.md", &task("\"[[area]]\"")),
        ],
    );
    assert_eq!(vault.wrong().len(), 1);
    vault
        .store
        .begin_request()
        .pin_vault_schema(b"moved", MOVED.fingerprint)
        .expect("another schema");
    vault.schema = MOVED;
    vault.write(&[("area.md", &typed("goal", "x"))]);
    assert_eq!(vault.wrong(), Vec::new());
    // The heal the pin owes derives every document again.
    let notes: Vec<(String, Option<Held>)> = vault
        .held
        .iter()
        .map(|(at, now)| (at.clone(), Some(now.clone())))
        .collect();
    let notes: Vec<(&str, Option<Held>)> = notes
        .iter()
        .map(|(at, now)| (at.as_str(), now.clone()))
        .collect();
    vault.take(&notes);
    vault.assert_rebuilds("the heal");
}

// ---- the property ----

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % bound as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

/// Where the script writes: names that resolve apart and together, by stem, by
/// suffix, by path, in an exempt folder, and in one kept out of short links.
const PLACES: &[&str] = &[
    "a.md",
    "notes/a.md",
    "exempt/a.md",
    "archive/a.md",
    "notes/b.md",
    "b.md",
    "c.md",
    "notes/deep/c.md",
    "v1.md.md",
    "v1.md",
];

const LINKS: &[&str] = &[
    "[[a]]",
    "[[A]]",
    "[[notes/a]]",
    "[[/a]]",
    "[[vault://notes/a]]",
    "[[archive/a]]",
    "[[b|alias]]",
    "[[b#Top]]",
    "[[c#Nope]]",
    "[[c#^id]]",
    "[[v1.md]]",
    "[[v1]]",
    "[[gone]]",
    "[[pic.png]]",
    "see [[a]] and [[c]]",
];

fn random_note(rng: &mut Rng) -> String {
    let kind = rng.pick(&[
        "type: task",
        "type: task",
        "type: chore",
        "type: project",
        "type: Project",
        "type: phase",
        "type: goal",
        "type: [project]",
        "type: null",
        "type: 5",
        "status: open",
        "type: [unread",
    ]);
    let mut source = format!("---\n{kind}\n");
    for field in ["project", "parent", "other"] {
        match rng.below(4) {
            0 => {}
            1 => source.push_str(&format!("{field}: \"{}\"\n", rng.pick(LINKS))),
            _ => {
                source.push_str(&format!("{field}:\n"));
                for _ in 0..1 + rng.below(3) {
                    source.push_str(&format!("  - \"{}\"\n", rng.pick(LINKS)));
                }
            }
        }
    }
    source.push_str("---\n");
    source.push_str(rng.pick(&["# Top\n", "# Nope\n", "line ^id\n", "plain\n"]));
    source.push_str(rng.pick(&["", "[[a]]\n", "[md](notes/a.md)\n"]));
    source
}

/// **Any script of changesets and reloads equals a build from zero over what
/// it leaves**, on both roots.
#[test]
fn a_script_of_edits_and_reloads_equals_a_rebuild() {
    // Longer runs are one variable away.
    let seeds = std::env::var("NORN_TARGET_TYPE_SEEDS")
        .ok()
        .and_then(|seeds| seeds.parse().ok())
        .unwrap_or(4u64);
    let mut met = 0;
    for seed in 0..seeds {
        let order = if seed % 2 == 0 { Sensitive } else { Folding };
        let mut rng = Rng(0x7a7 + seed);
        let mut vault = Vault::new("target-type-script", order, HOLDING);
        for step in 0..25 {
            if rng.below(8) == 0 {
                let schema = [HOLDING, UNHOLDING, NARROWED, MOVED][rng.below(4)];
                if schema.fingerprint != vault.schema.fingerprint {
                    vault.reload(schema);
                }
            }
            let mut changes: BTreeMap<&str, Option<Held>> = BTreeMap::new();
            for _ in 0..1 + rng.below(4) {
                let at = rng.pick(PLACES);
                let now = match rng.below(12) {
                    0 | 1 => None,
                    2 => Some(Held::Unreadable),
                    _ => Some(Held::Note(random_note(&mut rng))),
                };
                changes.insert(at, now);
            }
            if rng.below(6) == 0 {
                let file = "notes/pic.png";
                let now = (!vault.held.contains_key(file)).then_some(Held::File);
                changes.insert(file, now);
            }
            let changes: Vec<(&str, Option<Held>)> = changes.into_iter().collect();
            vault.take(&changes);
            met += vault.wrong().len();
            vault.assert_rebuilds(&format!("seed {seed}, step {step}: {changes:?}"));
        }
    }
    assert!(met > 80, "the scripts met {met} wrong types");
}

/// The door that judges a selection and files nothing answers the same
/// findings, health ahead of type at one link.
#[test]
fn judging_a_selection_answers_what_the_changeset_filed() {
    let mut vault = Vault::holding(
        "target-type-door",
        HOLDING,
        &[
            ("area.md", &typed("area", "x")),
            ("t.md", &task("\"[[area#Nope]]\"")),
        ],
    );
    let mut summaries = KeySummaries::default();
    let model = vault.schema.model();
    let judged = vault
        .store
        .begin_request()
        .judge_selected_links(
            LinkSelection::Documents(&[path("t.md")]),
            &mut summaries,
            &model,
        )
        .expect("a judgment");
    let kinds: Vec<String> = judged
        .iter()
        .map(|finding| finding.kind.as_str().to_string())
        .collect();
    assert_eq!(kinds, ["link/missing-heading", "field/wrong-target-type"]);
    assert_eq!(vault.kinds("t.md").len(), 2);
    assert_eq!(summaries.target_types_judged(), 1);
}
