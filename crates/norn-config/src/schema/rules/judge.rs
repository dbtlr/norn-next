//! Rule judgment ([`VaultSchema::judge`]): what one document's path and
//! frontmatter breach, under the field declarations and the combined
//! constraint of every rule selecting it.
//!
//! **One judge, one reading.** Selection is the matcher every selection site
//! reads ([`VaultSchema::selects`]); a value's shape is read as a selector
//! reads it ([`read_shape`]); an element is read against its field's type, a
//! length limit and a closed set as schema read judges a rule's own members
//! and defaults ([`Element`]); and an empty combined constraint is the one
//! [`CombinedConstraint`] reports. Nothing here reads the schema a second way.
//!
//! # What is judged, and what each finding names
//!
//! **The field declarations judge every document**, whatever rules the schema
//! states. A declared field holding a list where it is declared
//! [`Shape::Single`], or one value where it is declared [`Shape::List`], is one
//! [`Breach::ShapeMismatch`] naming the whole value. Otherwise each distinct
//! element — the value itself where it is no list — that does not read as the
//! declared type is one [`Breach::TypeMismatch`] naming that element. A map is
//! a value of neither shape the grammar names, and no type reads one, so a map
//! — the field's value or an element of its list — does not read as the type.
//! A null is no value: it reads as nothing and breaches neither. These cite no
//! rule and are always a warning.
//!
//! **A value judged by its type or shape is judged by that alone.** The closed
//! set and the length limit judge only the elements that read as the field's
//! declared type and shape; whether the field is present still answers to
//! `required` and `forbidden`. An undeclared field reads as text, so only a
//! nested list or a map element fails it, and with no declaration to breach
//! such an element is judged against the closed set as the value it is,
//! outside every set of scalars.
//!
//! **The rules judge the documents they select**, field by field in key order,
//! each field once per constraint kind against the combined constraint:
//!
//! - a field some rule requires is unmet where it is absent or null
//!   ([`Breach::RequiredMissing`]), naming no value and citing every rule
//!   requiring it;
//! - a field some rule forbids is breached by its key, null included
//!   ([`Breach::Forbidden`]), naming its whole value — none where it holds
//!   null, which is no value — and citing every rule forbidding it;
//! - each value outside the intersection of the closed sets is one
//!   [`Breach::NotOneOf`], citing every rule closing the field;
//! - each value a spelling of which is longer than the smallest limit, in
//!   Unicode scalar values, is one [`Breach::TooLong`], citing every rule
//!   limiting the field.
//!
//! **An offending value is its equality key**, as a closed set compares it
//! ([`VaultSchema::equality_key`]): a tag key's tag under the tag fold, a
//! typed key's typed value, any other key's text. So one value written
//! several ways in one list — `play`, `#play` and `PLAY` under a tag key, `2`
//! and `2.0` under a number — is one finding, naming the spelling written
//! first: for a length, the first spelling past the limit. A value with no
//! equality key — an element not reading as its declared type, a list, a map
//! — is told apart by its spelling: a scalar by the text its field row holds,
//! so `1` and `"1"` are one, and a list or a map by its structure, map
//! entries in key order. So is the whole value a forbidden field, a shape
//! mismatch or a conflict names.
//!
//! **An empty combined constraint is one conflict per field, in place of the
//! findings it makes unanswerable.** A field one rule requires and another
//! forbids, or whose closed sets share no member where some rule requires it,
//! is one [`Breach::FieldRulesConflict`] whatever it holds, citing every rule
//! contributing to the conflict, instead of its required, forbidden and
//! closed-set findings. Closed sets sharing no member on a field no rule
//! requires are one conflict, citing the rules closing the field, instead of
//! its closed-set findings alone, and only where the field holds an element
//! the closed sets judge — one reading as its declared type and shape — so a
//! rule forbidding the field still breaches beside it. A conflict names the
//! field's whole value where it holds one and none where it is absent or
//! null. The length limit still judges a conflicted field.
//!
//! **Placement is judged where it fails.** A document standing where some
//! contributing rule's allowed paths do not admit it is
//! [`Breach::Misplaced`], citing every rule stating allowed paths — unless
//! two or more of them share no document path at all, which makes it
//! [`Breach::DocumentRulesConflict`] instead, citing the same rules. Neither
//! names a field or a value. One rule's allowed paths alone always admit
//! some document path, since schema read refuses a rule whose allowed paths
//! admit none, so a document one placement rule selects is misplaced or
//! placed, never in conflict.
//!
//! A finding citing rules is reported at the highest of their severities.
//!
//! # What is answered and not judged
//!
//! **A target type is a constraint on another document**, so nothing here
//! judges it: the judgment answers, for each field the document holds whose
//! links some selecting rule constrains, the types allowed, the rules allowing
//! them and their highest severity ([`TargetTypes`]). It is answered whatever
//! else the field's value breaches, since a list in a single-shaped field and
//! a link inside longer text both hold links. Rules whose types share no name
//! allow none, which is an answer and no conflict.
//!
//! # What judging costs
//!
//! **Judging reads one document and the schema.** Its findings are a pure
//! function of the two. Its work is tallied as [`RuleWork`], and every count
//! but the placement counts is a function of the document and the schema
//! alone — never of another document — and grows with the parameters the
//! schema declares: the rule count, the terms a selector holds, the
//! constraints and closed-set members the selecting rules state, the bytes
//! of the selector values and constraint entries read, and the characters
//! of the globs a path is matched against. The placement counts
//! depend on the verdicts the parsed schema has already reached, which the
//! next paragraph states.
//!
//! **The placement walk is paid once per set of two or more placement
//! rules.** Whether the allowed paths of a set of rules share a document path
//! depends on the set alone, so the verdict is memoized on the schema per set
//! and fold ([`PlacementVerdicts`](super::placement::PlacementVerdicts)), and
//! a misplaced document whose set was decided before reads the verdict
//! instead of walking. A set of one rule is never walked: schema read
//! decided it. A walk costs at most a constant times
//! [`PLACEMENT_CEILING`](super::PLACEMENT_CEILING): about a second on globs
//! built of hundreds of wildcards, microseconds on globs of ordinary length.

use std::collections::BTreeSet;

use norn_wire::{AuthoredValue, CaseFold, FindingKind, Severity, ValueMap};

use super::super::{Shape, TypedValue, VaultSchema};
use super::combined::{CombinedConstraint, FieldConstraint, RulesConflict};
use super::{Rule, higher, is_missing, value_in};

/// What judging one document concludes: every finding it breaches, and the
/// work the judgment paid.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Judgment {
    findings: Vec<RuleFinding>,
    target_types: Vec<TargetTypes>,
    work: RuleWork,
}

/// The types the notes reached by the wikilinks of one field may have, under
/// every rule selecting the document that constrains them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetTypes {
    /// The field, as the document's frontmatter spells it.
    pub field: String,
    /// The names every contributing rule allows, compared with a document's
    /// `type` exactly; empty where the rules share none, which allows no type.
    pub allowed: BTreeSet<String>,
    /// Every rule constraining the field's links, by name; never empty.
    pub rules: BTreeSet<String>,
    /// The highest severity of those rules.
    pub severity: Severity,
}

impl Judgment {
    /// Every finding, field findings in key order — a field's type or shape
    /// first — then the document's placement.
    pub fn findings(&self) -> &[RuleFinding] {
        &self.findings
    }

    /// The findings, taken out of the judgment.
    pub fn into_findings(self) -> Vec<RuleFinding> {
        self.findings
    }

    /// What the document's fields' links are held to, one per field it holds
    /// that a selecting rule constrains, in key order.
    pub fn target_types(&self) -> &[TargetTypes] {
        &self.target_types
    }

    /// The findings and the target types, taken out of the judgment.
    pub fn into_parts(self) -> (Vec<RuleFinding>, Vec<TargetTypes>) {
        (self.findings, self.target_types)
    }

    /// What the judgment paid.
    pub fn work(&self) -> RuleWork {
        self.work
    }
}

/// One breach the judge found: one path, field, constraint kind and
/// offending value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleFinding {
    breach: Breach,
    field: Option<String>,
    value: Option<AuthoredValue>,
    rules: Vec<String>,
    severity: Severity,
    identity: FindingIdentity,
}

/// What tells one violation from another, as the write gate compares a
/// plan's result with what stood before it: the constraint kind,
/// the field, the offending value by its equality key, and the combined
/// constraint breached, **compared by value, never by the rules stating it**.
///
/// **The offending value is what the finding names.** A closed set, a length
/// limit and a type judge each element, so each offending element is its own
/// identity, told apart as one finding is from another. A forbidden field, a
/// shape mismatch and a conflict over a field are one finding per field, and
/// the whole value each names is its offending value, told apart by its
/// spelling as a value with no equality key is: a write swapping one value
/// for another on such a field introduces a violation. A null names no
/// value, so a forbidden field gone from a value to null, or from null to a
/// value, is another identity too.
///
/// The combined constraint is the one the finding's kind breaches on its
/// field: for a closed set, the intersection's members by equality key; for a
/// length limit, the smallest limit; for a missing or a forbidden field, that
/// the field is required or forbidden; for a conflict over a field, which of
/// its constraints leave it nothing to hold; for a placement, the allowed
/// paths of each rule stating them, each rule's globs as a set; and for a
/// type or shape mismatch, the field's declaration, which no rule states.
/// So a second rule stating a constraint the document already breaches
/// leaves the finding one identity though it now cites both rules, and a
/// value outside `[todo]` and outside `[done]` breaches two constraints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FindingIdentity {
    breach: Breach,
    field: Option<String>,
    value: Option<Identity>,
    constraint: Constraint,
}

/// The combined constraint a finding breaches, by value. See
/// [`FindingIdentity`].
#[derive(Clone, Debug, Eq, PartialEq)]
enum Constraint {
    /// The field's declared type or shape, which states no rule.
    Declaration,
    /// Some rule requires the field.
    Required,
    /// Some rule forbids the field.
    Forbidden,
    /// The values every closed set over the field admits, by equality key.
    OneOf(BTreeSet<TypedValue>),
    /// The smallest length limit stated on the field.
    MaxLength(u64),
    /// Which of the field's constraints leave it nothing to hold: required
    /// and forbidden at once, and closed sets sharing no member, with
    /// whether a rule requires the field beside them.
    Conflict {
        required_and_forbidden: bool,
        empty_closed_set: bool,
        required: bool,
    },
    /// Each placement rule's allowed paths, as a set of globs.
    Placement(BTreeSet<BTreeSet<String>>),
}

impl RuleFinding {
    /// The constraint kind breached.
    pub fn breach(&self) -> Breach {
        self.breach
    }

    /// The field the finding is about, or `None` for one about where the
    /// document stands.
    pub fn field(&self) -> Option<&str> {
        self.field.as_deref()
    }

    /// The offending value: one element — or the value itself where it is no
    /// list — for a closed set, a length limit and a type, at the spelling
    /// written first among those of its equality key; the field's whole value
    /// for a forbidden field, a shape and a conflict over a field the
    /// document holds; `None` for a missing field, a placement and a conflict
    /// over an absent field. **A null is no value throughout**: a forbidden
    /// field or a conflicted field holding null names none either.
    pub fn value(&self) -> Option<&AuthoredValue> {
        self.value.as_ref()
    }

    /// Every rule contributing to the constraint breached, in name order,
    /// each once; empty for a type or shape mismatch.
    pub fn rules(&self) -> &[String] {
        &self.rules
    }

    /// The highest severity of the rules cited, or a warning where none is.
    pub fn severity(&self) -> Severity {
        self.severity
    }

    /// What tells this violation from another: its kind, field, offending
    /// value and combined constraint, the last by value. See
    /// [`FindingIdentity`].
    pub fn identity(&self) -> &FindingIdentity {
        &self.identity
    }
}

/// A constraint kind a document breaches: the closed vocabulary of rule
/// judgment, each a document-scoped finding kind.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Breach {
    /// A required field is absent or null.
    RequiredMissing,
    /// A forbidden field's key is present.
    Forbidden,
    /// An element is outside the field's closed set.
    NotOneOf,
    /// An element is past the field's length limit.
    TooLong,
    /// An element does not read as the field's declared type.
    TypeMismatch,
    /// The value is not of the field's declared shape.
    ShapeMismatch,
    /// The document stands where its placement rules do not allow.
    Misplaced,
    /// The rules selecting the document constrain a field so nothing meets
    /// it.
    FieldRulesConflict,
    /// The placement rules selecting the document, two or more, share no
    /// document path.
    DocumentRulesConflict,
}

impl Breach {
    /// Every breach, in declaration order.
    pub const ALL: [Breach; 9] = [
        Breach::RequiredMissing,
        Breach::Forbidden,
        Breach::NotOneOf,
        Breach::TooLong,
        Breach::TypeMismatch,
        Breach::ShapeMismatch,
        Breach::Misplaced,
        Breach::FieldRulesConflict,
        Breach::DocumentRulesConflict,
    ];

    /// The finding kind a breach is recorded under.
    pub const fn kind(self) -> FindingKind {
        match self {
            Breach::RequiredMissing => FindingKind::RequiredMissing,
            Breach::Forbidden => FindingKind::Forbidden,
            Breach::NotOneOf => FindingKind::NotOneOf,
            Breach::TooLong => FindingKind::TooLong,
            Breach::TypeMismatch => FindingKind::TypeMismatch,
            Breach::ShapeMismatch => FindingKind::ShapeMismatch,
            Breach::Misplaced => FindingKind::Misplaced,
            Breach::FieldRulesConflict => FindingKind::FieldRulesConflict,
            Breach::DocumentRulesConflict => FindingKind::DocumentRulesConflict,
        }
    }

    /// The breach as a finding's message states it. It names no field, value
    /// or rule: those are the finding's target, value and citations, so a
    /// message's bytes grow with none of them.
    pub const fn statement(self) -> &'static str {
        match self {
            Breach::RequiredMissing => "a field its rules require is missing",
            Breach::Forbidden => "it holds a field its rules forbid",
            Breach::NotOneOf => "a field holds a value outside the values its rules allow",
            Breach::TooLong => "a field holds a value longer than its rules allow",
            Breach::TypeMismatch => "a field holds a value that does not read as its declared type",
            Breach::ShapeMismatch => "a field holds a value that is not of its declared shape",
            Breach::Misplaced => "it stands where its rules do not allow",
            Breach::FieldRulesConflict => "its rules constrain a field so no value meets them all",
            Breach::DocumentRulesConflict => "its rules allow no path in common",
        }
    }
}

/// What judging one document, or filling one created document's rule
/// defaults, paid: the logical counts of rule work, which no statement
/// counter sees.
///
/// Every count but the placement counts is a function of the one document
/// judged or created and the schema, so its work is the same however many
/// documents the vault holds. The placement counts depend on the verdicts the
/// parsed schema had memoized before the judgment: a set of placement rules
/// is walked once per parsed schema, by the first judgment that asks. The
/// defaults fixpoint ([`VaultSchema::fill_rule_defaults`]) tallies the rules
/// it evaluates and selects, the selector terms, bytes and glob characters
/// it reads doing so, and its own three counts; a judgment leaves those
/// three at zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RuleWork {
    /// Rules whose selector was evaluated: every rule, once per judgment.
    pub rules_evaluated: u64,
    /// Selector terms evaluated — a `match.frontmatter` key, a `match.path`
    /// glob, an `exclude.path` glob — stopping at a rule's first failing one.
    pub selector_terms: u64,
    /// Rules that selected the document.
    pub rules_selected: u64,
    /// Constraint entries the selecting rules' combination read: one per
    /// field required, forbidden or limited, one per closed-set member, and one
    /// per target type.
    pub constraint_entries: u64,
    /// Bytes of the declaration the judgment read, beside the globs whose
    /// characters [`RuleWork::pattern_characters`] counts: each
    /// `match.frontmatter` term evaluated, its key and every value it
    /// matches, and each constraint entry combined, a required, forbidden or
    /// limited field by its name and a closed-set member or a target type as
    /// written.
    pub declaration_bytes: u64,
    /// Constraints judged: a field's presence against `required` or
    /// `forbidden`, one element against its type, a closed set or a limit, a
    /// value against its declared shape, a field's combined constraint found
    /// empty, and a path against the allowed paths.
    pub constraints_judged: u64,
    /// Characters of every glob a path was matched against, selectors' and
    /// allowed paths' alike.
    pub pattern_characters: u64,
    /// Placement walks run, each over a set of two or more rules whose
    /// verdict no earlier judgment had reached.
    pub placement_walks: u64,
    /// The weight those walks carried: the product of each walked set's
    /// allowed-path weights ([`Rule::placement_weight`]).
    pub placement_weight: u64,
    /// Placement verdicts read from the schema's memo instead of walked.
    pub placement_verdicts_reused: u64,
    /// Findings the judgment minted.
    pub findings: u64,
    /// Rounds the defaults fixpoint ran, the last, which fills nothing,
    /// included.
    pub defaults_rounds: u64,
    /// Fields the defaults fixpoint filled.
    pub defaults_filled: u64,
    /// Path bindings the defaults fixpoint took: each rule whose default
    /// reads a capture binding its `match.path` against the created path,
    /// once.
    pub captures_bound: u64,
}

impl RuleWork {
    /// No work at all.
    pub const NONE: RuleWork = RuleWork {
        rules_evaluated: 0,
        selector_terms: 0,
        rules_selected: 0,
        constraint_entries: 0,
        declaration_bytes: 0,
        constraints_judged: 0,
        pattern_characters: 0,
        placement_walks: 0,
        placement_weight: 0,
        placement_verdicts_reused: 0,
        findings: 0,
        defaults_rounds: 0,
        defaults_filled: 0,
        captures_bound: 0,
    };

    /// Every count by name, in declaration order.
    pub fn counts(self) -> [(&'static str, u64); 14] {
        [
            ("rules_evaluated", self.rules_evaluated),
            ("selector_terms", self.selector_terms),
            ("rules_selected", self.rules_selected),
            ("constraint_entries", self.constraint_entries),
            ("declaration_bytes", self.declaration_bytes),
            ("constraints_judged", self.constraints_judged),
            ("pattern_characters", self.pattern_characters),
            ("placement_walks", self.placement_walks),
            ("placement_weight", self.placement_weight),
            ("placement_verdicts_reused", self.placement_verdicts_reused),
            ("findings", self.findings),
            ("defaults_rounds", self.defaults_rounds),
            ("defaults_filled", self.defaults_filled),
            ("captures_bound", self.captures_bound),
        ]
    }

    /// This work and `other` together.
    #[must_use]
    pub fn plus(self, other: RuleWork) -> RuleWork {
        RuleWork {
            rules_evaluated: self.rules_evaluated + other.rules_evaluated,
            selector_terms: self.selector_terms + other.selector_terms,
            rules_selected: self.rules_selected + other.rules_selected,
            constraint_entries: self.constraint_entries + other.constraint_entries,
            declaration_bytes: self.declaration_bytes + other.declaration_bytes,
            constraints_judged: self.constraints_judged + other.constraints_judged,
            pattern_characters: self.pattern_characters + other.pattern_characters,
            placement_walks: self.placement_walks + other.placement_walks,
            placement_weight: self.placement_weight.saturating_add(other.placement_weight),
            placement_verdicts_reused: self.placement_verdicts_reused
                + other.placement_verdicts_reused,
            findings: self.findings + other.findings,
            defaults_rounds: self.defaults_rounds + other.defaults_rounds,
            defaults_filled: self.defaults_filled + other.defaults_filled,
            captures_bound: self.captures_bound + other.captures_bound,
        }
    }
}

/// A value as its field's declared shape reads it: the elements it holds, or
/// that it is not of the declared shape.
///
/// **The one shape reading**, which selection and judgment share. A list's
/// elements are what it holds, unless its field is declared
/// [`Shape::Single`]; any other value is its one element, unless its field is
/// declared [`Shape::List`]; and a null is no value, holding no element. A
/// map is one element whatever the shape, and it reads as no type.
pub(super) enum ShapeReading<'v> {
    /// The elements to judge or compare, in the order written.
    Elements(Vec<&'v AuthoredValue>),
    /// A value of the other shape than its field declares.
    WrongShape,
}

/// `value` under the declared shape `shape`. See [`ShapeReading`].
pub(super) fn read_shape(shape: Option<Shape>, value: &AuthoredValue) -> ShapeReading<'_> {
    match value {
        AuthoredValue::Null => ShapeReading::Elements(Vec::new()),
        AuthoredValue::List(_) if shape == Some(Shape::Single) => ShapeReading::WrongShape,
        AuthoredValue::List(items) => ShapeReading::Elements(items.iter().collect()),
        AuthoredValue::Map(_) => ShapeReading::Elements(vec![value]),
        _ if shape == Some(Shape::List) => ShapeReading::WrongShape,
        _ => ShapeReading::Elements(vec![value]),
    }
}

/// One element value read against a field: its text where it is a scalar,
/// and the value it is compared by — `None` where it does not read as the
/// field's declared type, as a list or a map never does.
///
/// **The one element reading.** Schema read judges a rule's own defaults,
/// members and synonym targets through it, and rule judgment each element a
/// document holds, so a type, a length and a closed set are read one way
/// whether the element is the schema's or a document's.
pub(super) struct Element {
    text: Option<String>,
    key: Option<TypedValue>,
}

impl Element {
    /// `raw`, a scalar's text, read as an element of `field` under `schema`.
    pub(super) fn read(schema: &VaultSchema, field: &str, raw: &str) -> Self {
        Element {
            key: schema.equality_key(field, raw),
            text: Some(raw.to_string()),
        }
    }

    /// `value`, one element a document holds, read as an element of `field`:
    /// a scalar by the text its field row holds, and a list or a map as a
    /// value with no text, which reads as no type.
    fn of(schema: &VaultSchema, field: &str, value: &AuthoredValue) -> Self {
        match value.scalar_text() {
            Some(raw) => Element {
                key: schema.equality_key(field, &raw),
                text: Some(raw),
            },
            None => Element {
                text: None,
                key: None,
            },
        }
    }

    /// Whether the element reads as its field's declared type.
    pub(super) fn reads_as_type(&self) -> bool {
        self.key.is_some()
    }

    /// Whether the element is a scalar, which has a length to judge.
    fn is_scalar(&self) -> bool {
        self.text.is_some()
    }

    /// Whether the element is longer than `limit` in Unicode scalar values:
    /// the unit a length limit counts. A list or a map has no length, so it
    /// is longer than none.
    pub(super) fn longer_than(&self, limit: u64) -> bool {
        self.text
            .as_deref()
            .is_some_and(|raw| u64::try_from(raw.chars().count()).unwrap_or(u64::MAX) > limit)
    }

    /// Whether the element is one of a closed set, by the value it is
    /// compared by: `admits` answers for a member's equality key. An element
    /// that does not read as its type is a member of none.
    pub(super) fn is_in(&self, admits: impl Fn(&TypedValue) -> bool) -> bool {
        self.key.as_ref().is_some_and(admits)
    }
}

/// One element of a field as the judge holds it: the value as written, its
/// reading against the field, and what tells it from the field's other
/// elements.
struct Held<'v> {
    value: &'v AuthoredValue,
    element: Element,
    identity: Identity,
}

/// What tells one offending value from another. **A value is its equality
/// key**, as a closed set compares it ([`VaultSchema::equality_key`]): a tag
/// key's tag under the tag fold, a typed key's typed value, any other key's
/// text, so `play`, `#play` and `PLAY` under a tag key are one value, and so
/// are `2` and `2.0` under a number. A value with no equality key — an
/// element not reading as its declared type, a list, a map — is told apart by
/// its spelling: a scalar by the text its field row holds, so `1` and `"1"`
/// are one, and a list or a map by its structure, map entries in key order,
/// so two spellings of one map are one. One finding stands per field, kind
/// and identity.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Identity {
    Key(TypedValue),
    Text(String),
    Structure(AuthoredValue),
}

impl Identity {
    /// The identity of `value`, read as `element`.
    fn of(value: &AuthoredValue, element: &Element) -> Self {
        match &element.key {
            Some(key) => Identity::Key(key.clone()),
            None => Identity::spelled(value),
        }
    }

    /// The identity of `value` by its spelling, as a value with no equality
    /// key is told apart: a scalar by the text its field row holds, and a
    /// list or a map by its structure. A whole value a forbidden field, a
    /// shape mismatch or a conflict names is told apart this way.
    fn spelled(value: &AuthoredValue) -> Self {
        match value.scalar_text() {
            Some(text) => Identity::Text(text),
            None => Identity::Structure(normal_form(value)),
        }
    }
}

impl VaultSchema {
    /// Judge the document at `path` holding `frontmatter`: every finding the
    /// field declarations and the combined constraint of the rules selecting
    /// it conclude — one per field, constraint kind and offending value, a
    /// list judged element by element — and the work that cost.
    ///
    /// The findings are a pure function of the path, the frontmatter and the
    /// schema — the placement memo it reads and fills is the schema's own and
    /// changes no answer — so derivation files them in the document's own
    /// changeset. The work is likewise, except the placement counts, which
    /// the memo makes paid once per set of placement rules per parsed schema
    /// ([`RuleWork`]). `case` is how the path globs' literal letters compare
    /// with the path's, as for [`VaultSchema::selects`].
    pub fn judge(&self, path: &str, frontmatter: &ValueMap, case: CaseFold) -> Judgment {
        let mut work = RuleWork::default();
        let entries = frontmatter.entries();
        let mut findings = Vec::new();
        let mut target_types = Vec::new();

        // Every field's value read against its declaration: its type and
        // shape findings filed, and the elements the rules may judge kept.
        let mut admissible: Vec<(&str, Vec<Held<'_>>)> = Vec::new();
        for (field, value) in entries {
            let held = self.judge_declaration(field, value, &mut work, &mut findings);
            admissible.push((field, held));
        }

        let selected = self.selecting_rules(path, frontmatter, case, &mut work);
        if !selected.is_empty() {
            let combined = self.combined(&selected);
            work.constraint_entries += selected.iter().map(|rule| entries_of(rule)).sum::<u64>();
            work.declaration_bytes += selected.iter().map(|rule| bytes_of(rule)).sum::<u64>();
            let conflicts = combined.field_conflicts();
            for (field, constraint) in combined.fields() {
                let value = value_in(entries, field);
                let elements = admissible
                    .iter()
                    .find(|(held, _)| *held == field)
                    .map_or(&[][..], |(_, elements)| elements.as_slice());
                judge_field(
                    &JudgedField {
                        name: field,
                        constraint,
                        value,
                        elements,
                        conflicts: &conflicts,
                    },
                    &mut work,
                    &mut findings,
                );
                if let Some(target_type) = constraint.target_type()
                    && !is_missing(value)
                {
                    target_types.push(TargetTypes {
                        field: field.to_string(),
                        allowed: target_type.names().map(str::to_string).collect(),
                        rules: target_type
                            .rules()
                            .map(|rule| rule.name().to_string())
                            .collect(),
                        severity: target_type
                            .rules()
                            .fold(Severity::Warning, |severity, rule| {
                                higher(severity, rule.severity())
                            }),
                    });
                }
            }
            self.judge_placement(&combined, path, case, &mut work, &mut findings);
        }
        // Field findings in key order, a field's type and shape first, then
        // where the document stands; the sort is stable, so each field keeps
        // the order its findings were judged in.
        findings.sort_by(|left: &RuleFinding, right: &RuleFinding| {
            (left.field.is_none(), &left.field).cmp(&(right.field.is_none(), &right.field))
        });
        work.findings = findings.len() as u64;
        Judgment {
            findings,
            target_types,
            work,
        }
    }

    /// Judge `value` against `field`'s declaration, filing its type and shape
    /// findings, and answer the elements of it the rules may judge: every
    /// element that reads as the declared type and shape, in the order
    /// written.
    fn judge_declaration<'v>(
        &self,
        field: &str,
        value: &'v AuthoredValue,
        work: &mut RuleWork,
        findings: &mut Vec<RuleFinding>,
    ) -> Vec<Held<'v>> {
        let declaration = self.field(field);
        let shape = declaration.and_then(|declared| declared.shape());
        if shape.is_some() {
            work.constraints_judged += 1;
        }
        let elements = match read_shape(shape, value) {
            ShapeReading::WrongShape => {
                findings.push(mismatch(
                    Breach::ShapeMismatch,
                    field,
                    value.clone(),
                    Identity::spelled(value),
                ));
                return Vec::new();
            }
            ShapeReading::Elements(elements) => elements,
        };
        let mut held: Vec<Held<'v>> = Vec::new();
        let mut mismatched: Vec<Identity> = Vec::new();
        // A null element is no value, as a null field is: nothing judges it.
        for value in elements
            .into_iter()
            .filter(|element| **element != AuthoredValue::Null)
        {
            let element = Element::of(self, field, value);
            let identity = Identity::of(value, &element);
            if declaration.is_some() {
                work.constraints_judged += 1;
                if !element.reads_as_type() {
                    if !mismatched.contains(&identity) {
                        mismatched.push(identity.clone());
                        findings.push(mismatch(
                            Breach::TypeMismatch,
                            field,
                            value.clone(),
                            identity,
                        ));
                    }
                    continue;
                }
            }
            held.push(Held {
                value,
                element,
                identity,
            });
        }
        held
    }

    /// Judge where the document stands against the placement rules of
    /// `combined` and, where they do not admit it, whether two or more of
    /// them share any document path, reading the memoized verdict where one
    /// was reached. One rule alone is no walk: schema read refuses a rule
    /// whose allowed paths admit no document path, so a lone rule's set
    /// always holds one.
    fn judge_placement(
        &self,
        combined: &CombinedConstraint<'_>,
        path: &str,
        case: CaseFold,
        work: &mut RuleWork,
        findings: &mut Vec<RuleFinding>,
    ) {
        let placed: Vec<&Rule> = combined.placement_rules().collect();
        if placed.is_empty() {
            return;
        }
        work.constraints_judged += 1;
        if combined.admits_path(path, case, work) {
            return;
        }
        let breach = if placed.len() == 1 || self.placement_shared(&placed, case, work) {
            Breach::Misplaced
        } else {
            Breach::DocumentRulesConflict
        };
        let allowed = placed
            .iter()
            .filter_map(|rule| rule.allowed_paths.as_ref())
            .map(|allowed| {
                allowed
                    .paths
                    .iter()
                    .map(|glob| glob.as_str().to_string())
                    .collect()
            })
            .collect();
        findings.push(cited(
            breach,
            None,
            None,
            Constraint::Placement(allowed),
            placed,
        ));
    }
}

/// One field as [`judge_field`] judges it.
struct JudgedField<'a, 's, 'v> {
    name: &'s str,
    constraint: &'a FieldConstraint<'s>,
    /// The value the document holds under the field, null included.
    value: Option<&'v AuthoredValue>,
    /// The elements of that value that read as the field's declared type and
    /// shape, in the order written.
    elements: &'a [Held<'v>],
    /// Every way the combined constraint is empty on some field.
    conflicts: &'a [RulesConflict],
}

/// Judge one constrained field against the combined constraint.
///
/// An empty combined constraint stands in place of the findings it makes
/// unanswerable. A field required and forbidden, or required with closed
/// sets sharing no member, is one conflict instead of its required,
/// forbidden and closed-set findings. Closed sets sharing no member on a
/// field no rule requires are one conflict instead of its closed-set findings
/// alone, and only where the field holds an element they judge; its
/// forbidden finding still stands. The length limit judges the field either
/// way.
fn judge_field(
    field: &JudgedField<'_, '_, '_>,
    work: &mut RuleWork,
    findings: &mut Vec<RuleFinding>,
) {
    // The rules in conflict over whether the field may stand at all, and
    // those in conflict over its closed set alone.
    let mut over_presence: BTreeSet<&str> = BTreeSet::new();
    let mut over_closed_set: BTreeSet<&str> = BTreeSet::new();
    for conflict in field.conflicts {
        match conflict {
            RulesConflict::RequiredAndForbidden {
                field: named,
                rules,
            }
            | RulesConflict::EmptyOneOf {
                field: named,
                required: true,
                rules,
            } if named == field.name => {
                over_presence.extend(rules.iter().map(String::as_str));
            }
            RulesConflict::EmptyOneOf {
                field: named,
                required: false,
                rules,
            } if named == field.name && !field.elements.is_empty() => {
                over_closed_set.extend(rules.iter().map(String::as_str));
            }
            _ => {}
        }
    }
    if over_presence.is_empty() {
        judge_presence(field, work, findings);
        if over_closed_set.is_empty() {
            judge_closed_set(field, work, findings);
        } else {
            judge_conflict(field, &over_closed_set, work, findings);
        }
    } else {
        judge_conflict(field, &over_presence, work, findings);
    }
    judge_length(field, work, findings);
}

/// File the conflict among `conflicting`, the rules whose constraints on the
/// field leave it nothing to hold, citing them and no other rule.
fn judge_conflict(
    field: &JudgedField<'_, '_, '_>,
    conflicting: &BTreeSet<&str>,
    work: &mut RuleWork,
    findings: &mut Vec<RuleFinding>,
) {
    work.constraints_judged += 1;
    let constraint = field.constraint;
    let rules: Vec<&Rule> = constraint
        .required_by()
        .chain(constraint.forbidden_by())
        .chain(constraint.one_of().into_iter().flat_map(|set| set.rules()))
        .filter(|rule| conflicting.contains(rule.name()))
        .collect();
    let in_conflict = |rule: &Rule| conflicting.contains(rule.name());
    let required = constraint.required_by().any(in_conflict);
    let forbidden = constraint.forbidden_by().any(in_conflict);
    let closed = constraint
        .one_of()
        .into_iter()
        .flat_map(|set| set.rules())
        .any(in_conflict);
    findings.push(cited(
        Breach::FieldRulesConflict,
        Some(field.name),
        field
            .value
            .map(|value| (value.clone(), Identity::spelled(value))),
        Constraint::Conflict {
            required_and_forbidden: required && forbidden,
            empty_closed_set: closed,
            required,
        },
        rules,
    ));
}

/// Judge whether the field is present against `required` and `forbidden`.
fn judge_presence(
    field: &JudgedField<'_, '_, '_>,
    work: &mut RuleWork,
    findings: &mut Vec<RuleFinding>,
) {
    let constraint = field.constraint;
    if constraint.is_required() {
        work.constraints_judged += 1;
        if is_missing(field.value) {
            findings.push(cited(
                Breach::RequiredMissing,
                Some(field.name),
                None,
                Constraint::Required,
                constraint.required_by().collect(),
            ));
        }
    }
    if constraint.is_forbidden() {
        work.constraints_judged += 1;
        if let Some(value) = field.value {
            findings.push(cited(
                Breach::Forbidden,
                Some(field.name),
                Some((value.clone(), Identity::spelled(value))),
                Constraint::Forbidden,
                constraint.forbidden_by().collect(),
            ));
        }
    }
}

/// Judge each element against the intersection of the closed sets: one
/// finding per value outside it, carrying the value's first spelling.
fn judge_closed_set(
    field: &JudgedField<'_, '_, '_>,
    work: &mut RuleWork,
    findings: &mut Vec<RuleFinding>,
) {
    let Some(set) = field.constraint.one_of() else {
        return;
    };
    let mut offending: Vec<&Identity> = Vec::new();
    for held in field.elements {
        work.constraints_judged += 1;
        if !held.element.is_in(|key| set.admits(key)) && !offending.contains(&&held.identity) {
            offending.push(&held.identity);
            findings.push(cited(
                Breach::NotOneOf,
                Some(field.name),
                Some((held.value.clone(), held.identity.clone())),
                Constraint::OneOf(set.keys()),
                set.rules().collect(),
            ));
        }
    }
}

/// Judge each scalar element's spelling against the smallest length limit:
/// one finding per value some spelling of which is past it, carrying the
/// first such spelling.
fn judge_length(
    field: &JudgedField<'_, '_, '_>,
    work: &mut RuleWork,
    findings: &mut Vec<RuleFinding>,
) {
    let Some(limit) = field.constraint.max_length() else {
        return;
    };
    let mut offending: Vec<&Identity> = Vec::new();
    for held in field
        .elements
        .iter()
        .filter(|held| held.element.is_scalar())
    {
        work.constraints_judged += 1;
        if held.element.longer_than(limit) && !offending.contains(&&held.identity) {
            offending.push(&held.identity);
            findings.push(cited(
                Breach::TooLong,
                Some(field.name),
                Some((held.value.clone(), held.identity.clone())),
                Constraint::MaxLength(limit),
                field.constraint.max_length_by().collect(),
            ));
        }
    }
}

/// A finding breaching `constraint`, citing `rules`, at the highest of their
/// severities, naming `value` with its identity unless it is null: a null is
/// no value to name, and its finding's identity names none.
fn cited(
    breach: Breach,
    field: Option<&str>,
    value: Option<(AuthoredValue, Identity)>,
    constraint: Constraint,
    rules: Vec<&Rule>,
) -> RuleFinding {
    let names: BTreeSet<&str> = rules.iter().map(|rule| rule.name()).collect();
    let (value, identity) = match value {
        Some((value, identity)) if value != AuthoredValue::Null => (Some(value), Some(identity)),
        _ => (None, None),
    };
    RuleFinding {
        breach,
        field: field.map(str::to_string),
        value,
        severity: rules.iter().fold(Severity::Warning, |severity, rule| {
            higher(severity, rule.severity())
        }),
        rules: names.into_iter().map(str::to_string).collect(),
        identity: FindingIdentity {
            breach,
            field: field.map(str::to_string),
            value: identity,
            constraint,
        },
    }
}

/// A type or shape mismatch of `value`, told apart by `identity`: judged
/// against the field declarations, which state no rule and no severity.
fn mismatch(breach: Breach, field: &str, value: AuthoredValue, identity: Identity) -> RuleFinding {
    RuleFinding {
        breach,
        field: Some(field.to_string()),
        value: Some(value),
        rules: Vec::new(),
        severity: Severity::Warning,
        identity: FindingIdentity {
            breach,
            field: Some(field.to_string()),
            value: Some(identity),
            constraint: Constraint::Declaration,
        },
    }
}

/// `value` with every map's entries in key order, so two values spelling one
/// structure compare equal however their maps were written.
fn normal_form(value: &AuthoredValue) -> AuthoredValue {
    match value {
        AuthoredValue::List(items) => AuthoredValue::List(items.iter().map(normal_form).collect()),
        AuthoredValue::Map(map) => {
            let mut entries: Vec<(String, AuthoredValue)> = map
                .entries()
                .iter()
                .map(|(key, value)| (key.clone(), normal_form(value)))
                .collect();
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            AuthoredValue::Map(ValueMap::new(entries).expect("a map's keys are each held once"))
        }
        scalar => scalar.clone(),
    }
}

/// The constraint entries `rule` states: one per field it requires, forbids
/// or limits, one per member of each closed set, and one per target type.
fn entries_of(rule: &Rule) -> u64 {
    let members: usize = rule.one_of.values().map(|set| set.values.len()).sum();
    let types: usize = rule.target_type.values().map(Vec::len).sum();
    (rule.required.len() + rule.forbidden.len() + rule.max_length.len() + members + types) as u64
}

/// The bytes of the constraint entries `rule` states: each field it
/// requires, forbids or limits by its name, and each member of each closed
/// set and each target type as written.
fn bytes_of(rule: &Rule) -> u64 {
    let fields = rule
        .required
        .keys()
        .chain(rule.forbidden.keys())
        .chain(rule.max_length.keys());
    let members = rule.one_of.values().flat_map(|set| &set.values);
    let types = rule.target_type.values().flatten();
    fields
        .chain(members)
        .chain(types)
        .map(|written| written.len() as u64)
        .sum()
}
