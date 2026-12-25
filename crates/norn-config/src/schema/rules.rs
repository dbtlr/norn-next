//! Schema rules: named constraints a vault schema places on the documents it
//! selects.
//!
//! # The shape a rule is written in
//!
//! ```yaml
//! rules:
//!   task:
//!     description: A tracked task
//!     severity: error
//!     match:
//!       frontmatter: { type: [task, chore] }
//!       path: "projects/<project>/**"
//!     exclude:
//!       path: ["projects/*/archive/**"]
//!     required:
//!       status: { default: todo }
//!       title:
//!     forbidden:
//!       due_date: { rename_to: due }
//!       scratch: remove
//!       legacy:
//!     one_of:
//!       status: { values: [todo, doing, done], synonyms: { complete: done } }
//!     max_length: { title: 120 }
//!     target_type: { project: project, parent: [phase, initiative] }
//!     allowed_paths:
//!       paths: ["projects/*/tasks/**"]
//!       route: "projects/{{path.project}}/tasks/"
//! ```
//!
//! `rules:` maps each rule's name to the rule, so two rules of one name are a
//! mapping key written twice, which the YAML reader refuses. A name is an
//! identifier, as a creation rule's is. `severity` is `error` or `warning`,
//! `warning` where absent.
//!
//! **Selectors.** `match.frontmatter` maps a key to one value or to an any-of
//! list; its keys are ANDed. Each value compares by its equality key
//! ([`VaultSchema::equality_key`]): a tag key — the tag carrier `tags`,
//! declared or not, or a key declared `tags` — by the tag it names under the
//! tag fold, a key declared `number`, `boolean` or `date` by its typed value,
//! a key declared `link` by the link with its alias dropped, and any other key
//! exactly as written. A document's list value matches
//! where any element does, as a find's equality matches a list field —
//! except under a key declared [`Shape::Single`]. **A value that does not
//! read as its key's declared type or shape matches no selector**: a list or
//! map under a single-shaped key is not the key's value, as a value failing
//! its type has no typed value to compare. Find's field equality reads a value
//! the same way — the tag fold on a tag key, the link key on a link key, and a
//! value of the wrong declared shape as no value — in the store's own SQL,
//! held to this reading by `norn-host`'s suite. `match.path` is a glob whose
//! whole segments spelled `<name>` are captures, each matching one segment as
//! a whole-segment `*` does; `exclude.path` lists globs none of which may
//! match. A rule that selects by neither — or whose selectors normalize to
//! none: an empty `frontmatter`, a `match.path` of `**`, an empty `exclude`
//! list — is **selectorless** and selects every document.
//!
//! **`<` and `>` stand in no other rule glob.** A document path may hold
//! them, but in a rule glob a `<name>` segment reads as a capture, and only
//! `match.path` binds one: an `exclude.path` or `allowed_paths` glob holding
//! `<x>` would read as a capture the grammar binds nowhere there, so it is
//! refused rather than read literally, and so is a stray `<` or `>`, as
//! `match.path` refuses one that spells no whole-segment capture. A rule
//! glob matches a literal `<x>` segment through wildcards — `?x?`, or `*` —
//! which take any character. The tag patterns and the ambiguity-ignore set
//! read no capture, so `<name>` there is the literal text it spells. No rule
//! glob holds an empty segment, which no document path holds either.
//!
//! **Constraints and their fixes**. `required` maps a field to
//! its default, or to nothing; a field is missing where it is absent or null,
//! and an empty string or list meets it. `forbidden` maps a field to
//! `remove`, `{rename_to: <field>}`, or nothing, which is no fix. `one_of`
//! maps a field to `{values: [...], synonyms: {written: member}}`, `values`
//! never empty. `max_length` maps a field to a positive limit on each
//! element's length in Unicode scalar values. `target_type` maps a field to
//! the `type` a note reached by one of its wikilinks may have: one name or a
//! non-empty list of them, compared exactly as written. `allowed_paths` lists
//! the globs a selected document may stand at and, optionally, a `route`:
//! where a misplaced document belongs. A route ending in `/` names a folder,
//! the document's file name kept; any other ends in `.md` and names the file.
//!
//! **Templates.** A default and a route read the template grammar restricted
//! to `{{now}}`, `{{date}}`, `{{time}}` and `{{path.<name>}}` for a capture
//! the rule's own `match.path` defines, `{{date}}` and `{{time}}` formatted
//! or not; a route holds no `:`, as a creation rule's target holds none, so
//! `{{now}}`, `{{time}}` and a format writing `/`, `\` or `:` itself, or
//! holding `Z`, stand in one only where their filter chain holds `slug`. A
//! route alone reads the document it moves too: `{{frontmatter.<field>}}`, a
//! scalar its frontmatter holds, and `{{stem}}`, its file name without the
//! extension.
//!
//! # Rules judge themselves at schema read
//!
//! Every refusal below is a schema read error, so a reload refuses it and
//! the served declaration stands. Beside the structural refusals — an unknown
//! key at any level, a node of the wrong shape, a capture misplaced — the
//! schema refuses:
//!
//! - an untemplated default that fails its own rule as a whole field value:
//!   a type or shape its field does not declare, a value outside the rule's
//!   `one_of` or past its `max_length`, a list's elements each judged;
//! - a `one_of` member or synonym target that fails as one element: not
//!   reading as its key's type, past the rule's `max_length`, or, for a
//!   target, outside the rule's own `values`. A collection's shape is judged
//!   on the composed field alone, so a `shape: list` field takes scalar
//!   members;
//! - **a closed set that holds a wikilink**: a `one_of` on a field declared
//!   `link`, or any member, synonym written side or synonym target holding a
//!   wikilink the text layer parses, an embed included
//!   ([`super::typed::holds_wikilink`]). A closed set is a list of values the vault
//!   spells out, and a link is an address the vault's own moves respell, so a
//!   set of them is drift; brackets the text layer reads as no wikilink, such
//!   as `[x]` or `a]]b`, are plain text and load;
//! - a route naming no file or folder a document could stand at under the
//!   rule's own `allowed_paths`: the route's text, each token standing as a
//!   `*` and a file name `*.md` after a folder, is a glob sharing no document path with
//!   them under the route's own spelling, [`CaseFold::Exact`]; and a route
//!   whose glob weighs past [`PLACEMENT_CEILING`] with those paths;
//! - a template token a default or route does not admit, or a capture its
//!   own `match.path` does not define;
//! - a `rename_to` onto a field the same rule forbids, or onto a field
//!   another of its forbidden fields renames to;
//! - a `target_type` on a field declared as a type that cannot hold a link —
//!   any but `link` and `text`;
//! - a neighbourhood of allowed paths past [`PLACEMENT_CEILING`];
//! - a rule whose `allowed_paths` admit no document path, a **statically
//!   unavoidable conflict** on every document it selects, naming that rule;
//! - a **statically unavoidable conflict** among rules that select together
//!   on every document any of them selects — where one is selectorless, or
//!   where their selectors are identical once any-of and `exclude.path` lists
//!   are read as sets, capture names erased and a `match.path` of `**` read
//!   as absent: a field required and forbidden, a closed-set intersection
//!   with no member on a field one of them requires, target types with no name
//!   in common, or allowed paths with no document path in common, naming every
//!   contributing rule in name order.
//!
//! Two rules may select one document together unless both select on a key
//! declared `shape: single` with value sets sharing no equality key, and the
//! ceiling weighs each rule's allowed paths with those of every rule that
//! may select beside it. A conflict between rules holds on every root, so it
//! is judged under the wider fold, [`CaseFold::Ascii`], and so is one rule's
//! allowed paths alone; a route is one author's spelling against their own
//! globs, judged exactly. Only a path a document could stand at counts as a
//! path a set admits or two sets share. A schema read costs at most one walk
//! bounded by the ceiling per route, per rule with allowed paths and per
//! group of rules that select together — a declared limit, since no budget
//! spans walks.
//!
//! Every other conflict — one that depends on a value or a path — and every
//! templated default are judged where a document is.
//!
//! # Where rules are consumed
//!
//! Selection ([`VaultSchema::selecting_rules`], one rule at a time
//! [`VaultSchema::selects`]), the combined constraint
//! ([`VaultSchema::combined`]), rule judgment ([`VaultSchema::judge`]) and
//! the defaults fixpoint ([`VaultSchema::fill_rule_defaults`]) are pure
//! functions of a path, a frontmatter and the schema. **Derivation judges
//! every document by them**: `norn-host` calls [`VaultSchema::judge`] alone,
//! which selects through [`VaultSchema::selecting_rules`], combines through
//! [`VaultSchema::combined`] and places through
//! [`CombinedConstraint::admits_path`], and files each finding the judgment
//! concludes in the document's own changeset, citing its rules and naming its
//! offending value, so a rule is a term of
//! [`VaultSchema::rederives_documents`]. **A `target_type` concludes nothing
//! here**, since it judges the document a link reaches: the judgment answers
//! what each field of the document is held to ([`TargetTypes`]), derivation
//! hands that to the store as a fact of the document, and the store judges it
//! wherever it judges the link. **The write gate judges a plan's
//! documents by the same judgment**: `norn-host`'s applier runs the
//! derivation on each composed result and refuses each violation whose
//! identity ([`FindingIdentity`]) no document it was composed from held.
//! Every creation — `new` by a creation rule, inbox capture and `new` at a
//! bare path — takes the defaults fixpoint at planning, and repair fills a
//! selected missing field from the defaults its contributing rules declare
//! (`norn-host`'s `planner::repair::declared`), replaces an offending value
//! by the member a `one_of`'s synonym maps it to, and removes or renames a
//! forbidden field as the rule declares, and moves a misplaced document to
//! where its rule's `allowed_paths` route names, the route filled for the
//! document as it stands ([`Rule::fill_route`]). A rule's declaration reaches
//! `norn-host` too: it reads each rule's accessors into
//! the content model the store holds, which `describe`'s rule facet reports
//! as the schema writes it and a `validate` naming a rule is checked against.
//!
//! **A path selector makes a carried move's judgment necessary.** A rule's
//! `match.path`, `exclude.path` and `allowed_paths` conclude about a document
//! from where it stands, so the same bytes can be valid at one path and in
//! breach at another; the host applier judges a document a move carries byte
//! for byte again at its destination wherever the schema states such a rule
//! ([`VaultSchema::reads_document_paths`]), from the store's projection of its
//! frontmatter.

mod checks;
mod combined;
mod defaults;
mod fill;
mod judge;
mod placement;
mod read;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_wire::{
    AuthoredValue, Captures, CaseFold, DocumentPath, Severity, ValueMap, fold_tag, leaf_stem,
};

pub use combined::{
    CombinedConstraint, FieldConstraint, OneOfIntersection, RulesConflict, TargetTypeIntersection,
};
pub use defaults::{DefaultCandidate, DefaultsConflict, RuleDefaultsRefusal};
pub use fill::{FillRefusal, PathBindings};
pub use judge::{Breach, FindingIdentity, Judgment, RuleFinding, RuleWork, TargetTypes};
pub use placement::PLACEMENT_CEILING;

pub(super) use checks::check_rules;
pub(super) use placement::PlacementVerdicts;
pub(super) use read::read_rules;

use super::creation::{DefaultValue, STAND_IN};
use super::moment::Locale;
use super::template::{
    FillError, LONGEST_NAME, LocalTimestamp, Part, Slot, Template, TemplateValues, Token, file_name,
};
use super::{FieldType, Pattern, Shape, TypedValue, VaultSchema};

/// One named schema rule: what it selects, what it requires of what it
/// selects, and the fixes it declares.
///
/// Schema read's own checks read it, rule judgment reads it as a constraint
/// ([`VaultSchema::judge`]) for derivation and the write gate alike, and
/// `norn-host` reads its accessors into the declaration `describe`'s rule
/// facet reports, and repair reads the defaults its required fields declare,
/// the synonyms its `one_of` maps, the fix it declares for a forbidden field
/// and the route its `allowed_paths` sends a misplaced document along (see
/// [`Rule::fill_route`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    name: String,
    description: Option<String>,
    severity: Severity,
    selector: Selector,
    required: BTreeMap<String, Option<RuleDefault>>,
    forbidden: BTreeMap<String, ForbiddenFix>,
    one_of: BTreeMap<String, ClosedSet>,
    max_length: BTreeMap<String, u64>,
    target_type: BTreeMap<String, Vec<String>>,
    allowed_paths: Option<AllowedPaths>,
}

impl Rule {
    /// The rule's name, unique in the schema.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the schema says the rule is for.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The severity a finding under this rule is reported at; `warning`
    /// where the schema states none.
    pub fn severity(&self) -> Severity {
        self.severity
    }

    /// What the rule selects documents by.
    pub fn selector(&self) -> &Selector {
        &self.selector
    }

    /// Each field the rule requires, in key order, with its default where the
    /// rule declares one.
    pub fn required(&self) -> impl Iterator<Item = (&str, Option<&RuleDefault>)> {
        self.required
            .iter()
            .map(|(field, default)| (field.as_str(), default.as_ref()))
    }

    /// Each field the rule forbids, in key order, with its declared fix.
    pub fn forbidden(&self) -> impl Iterator<Item = (&str, &ForbiddenFix)> {
        self.forbidden
            .iter()
            .map(|(field, fix)| (field.as_str(), fix))
    }

    /// Each field the rule closes over a set of values, in key order.
    pub fn one_of(&self) -> impl Iterator<Item = (&str, &ClosedSet)> {
        self.one_of.iter().map(|(field, set)| (field.as_str(), set))
    }

    /// Each field the rule limits in length, in key order, with its limit in
    /// Unicode scalar values per element.
    pub fn max_length(&self) -> impl Iterator<Item = (&str, u64)> {
        self.max_length
            .iter()
            .map(|(field, limit)| (field.as_str(), *limit))
    }

    /// Each field whose links the rule constrains, in key order, with the
    /// `type` names it allows the note a link reaches, as written, in the
    /// order written; never empty.
    pub fn target_type(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.target_type
            .iter()
            .map(|(field, types)| (field.as_str(), types.as_slice()))
    }

    /// Where a document the rule selects may stand, where the rule says.
    pub fn allowed_paths(&self) -> Option<&AllowedPaths> {
        self.allowed_paths.as_ref()
    }

    /// The weight of the rule's allowed paths: the sum over its globs of each
    /// glob's length in characters plus one, which bounds the states of the
    /// automaton the globs make together. Zero for a rule that states none.
    /// See [`PLACEMENT_CEILING`].
    ///
    /// Schema read weighs every neighbourhood by it, and rule judgment
    /// reports the weight of each placement walk it pays by it
    /// ([`RuleWork::placement_weight`]), a logical count derivation tallies.
    pub fn placement_weight(&self) -> u64 {
        self.allowed_paths
            .as_ref()
            .map_or(0, |allowed| placement::weight(&allowed.paths))
    }
}

/// What a rule selects documents by. See the [module](self) for how each
/// part compares.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Selector {
    frontmatter: BTreeMap<String, SelectorValues>,
    path: Option<Pattern>,
    exclude: Vec<Pattern>,
}

/// One `match.frontmatter` key's any-of values: in the order written, each in
/// a field row's spelling of the scalar — `1.50` reads `1.5`, and `1` and `"1"`
/// both read `1` — and as the equality keys a document's value is compared by.
#[derive(Clone, Debug, Eq, PartialEq)]
struct SelectorValues {
    written: Vec<String>,
    keys: BTreeSet<TypedValue>,
}

impl Selector {
    /// Each `match.frontmatter` key, in key order, with the values any of
    /// which it matches, in the order written and in a field row's spelling
    /// of each scalar.
    pub fn frontmatter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.frontmatter
            .iter()
            .map(|(key, values)| (key.as_str(), values.written.as_slice()))
    }

    /// The `match.path` glob, captures and all, where the rule states one.
    pub fn path(&self) -> Option<&Pattern> {
        self.path.as_ref()
    }

    /// The `exclude.path` globs, in the order written.
    pub fn exclude(&self) -> &[Pattern] {
        &self.exclude
    }

    /// Whether the selector selects every document.
    ///
    /// Schema read groups the rules that always select together by it, and
    /// this crate's suite reads it. `describe`'s rule facet reports a selector
    /// as the schema writes it rather than through this reading, so nothing
    /// outside this crate reads it.
    pub fn is_selectorless(&self) -> bool {
        self.normal_form() == NormalSelector::default()
    }

    /// The selector as two selectors are compared for identity: any-of and
    /// `exclude.path` lists as sets, capture names erased, and a `match.path`
    /// of `**` read as absent.
    fn normal_form(&self) -> NormalSelector<'_> {
        NormalSelector {
            frontmatter: self
                .frontmatter
                .iter()
                .map(|(key, values)| (key.as_str(), &values.keys))
                .collect(),
            path: self
                .path
                .as_ref()
                .filter(|path| path.as_str() != "**")
                .map(erased_captures),
            exclude: self.exclude.iter().map(Pattern::as_str).collect(),
        }
    }
}

/// A selector in the form two selectors are compared for identity in.
#[derive(Debug, Default, Eq, PartialEq)]
struct NormalSelector<'a> {
    frontmatter: BTreeMap<&'a str, &'a BTreeSet<TypedValue>>,
    path: Option<String>,
    exclude: BTreeSet<&'a str>,
}

/// `pattern`'s text with every capture's name erased: `<a>` and `<b>` in one
/// place are one selector.
fn erased_captures(pattern: &Pattern) -> String {
    let captures: BTreeSet<&str> = pattern.captures().collect();
    pattern
        .as_str()
        .split('/')
        .map(|segment| {
            match segment
                .strip_prefix('<')
                .and_then(|rest| rest.strip_suffix('>'))
            {
                Some(name) if captures.contains(name) => "<>",
                _ => segment,
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A required field's default: a value, a list of values, or a template
/// that fills to one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleDefault {
    value: DefaultValue,
}

impl RuleDefault {
    /// The default as the schema writes it: every string a template's source
    /// text.
    pub fn source(&self) -> AuthoredValue {
        self.value.source()
    }

    /// Whether some string of the default holds a token, so what it fills to
    /// is fixed only when a document is.
    pub fn is_templated(&self) -> bool {
        self.value.templates().any(Template::is_templated)
    }

    /// The default filled at `at`, each format written in `locale`, each
    /// `{{path.<name>}}` from `captures`: what the rule's match bound. `at`
    /// may be `None` for a default reading no clock token, and `locale` for
    /// one with no format; one that needs what is absent refuses as
    /// [`FillError::NoClock`] or [`FillError::NoLocale`].
    ///
    /// Read through [`Rule::fill_default`], which binds the captures and
    /// reads the clock for the defaults fixpoint and for repair's declared
    /// fix alike.
    pub fn fill(
        &self,
        at: Option<LocalTimestamp>,
        locale: Option<Locale>,
        captures: Captures,
    ) -> Result<AuthoredValue, FillError> {
        self.value.fill(&rule_values(at, locale, captures))
    }

    /// Whether the default reads a path capture, so filling it needs its
    /// rule's `match.path` bound uniquely in the document's path.
    fn reads_captures(&self) -> bool {
        self.value
            .templates()
            .any(|template| template.path_captures().next().is_some())
    }

    /// Whether the default reads the clock, so filling it needs a reading.
    fn reads_clock(&self) -> bool {
        self.value.templates().any(Template::reads_clock)
    }

    /// Whether the default holds a format, so filling it needs a locale.
    fn needs_locale(&self) -> bool {
        self.value.templates().any(Template::needs_locale)
    }
}

/// What a schema rule's default or route is filled from, but for the note a
/// route moves.
fn rule_values(
    at: Option<LocalTimestamp>,
    locale: Option<Locale>,
    captures: Captures,
) -> TemplateValues {
    let values = TemplateValues::reading(BTreeMap::new(), at).with_captures(captures);
    match locale {
        Some(locale) => values.with_locale(locale),
        None => values,
    }
}

/// The fix a rule declares for a field it forbids.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForbiddenFix {
    /// None: the field is forbidden and repair skips it with its value.
    Unfixed,
    /// The field is removed.
    Remove,
    /// The field is renamed to this one.
    RenameTo(String),
}

/// The closed set of values a rule allows a field, and the synonyms it maps
/// onto them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClosedSet {
    values: Vec<String>,
    members: BTreeMap<TypedValue, String>,
    synonyms: Vec<(String, String)>,
    /// Each synonym's member as the schema wrote it, in the order of
    /// `synonyms`.
    synonym_values: Vec<AuthoredValue>,
}

impl ClosedSet {
    /// The members, as written, in the order written.
    pub fn values(&self) -> &[String] {
        &self.values
    }

    /// Each synonym, as written, and the member it maps onto.
    pub fn synonyms(&self) -> impl Iterator<Item = (&str, &str)> {
        self.synonyms
            .iter()
            .map(|(written, member)| (written.as_str(), member.as_str()))
    }

    /// Each synonym, as written, and the member it maps onto as the schema
    /// wrote it: the YAML scalar with its type, so a member written as the
    /// string `"1.50"` is that string, and one written `true` a boolean. A
    /// number written unquoted is the number the YAML reader reads: its
    /// spelling is the canonical one, which the reader leaves no other of.
    ///
    /// Read by repair, which writes the member into a document as the owner
    /// wrote it rather than as the field's type would re-spell it.
    pub fn synonym_values(&self) -> impl Iterator<Item = (&str, &AuthoredValue)> {
        self.synonyms
            .iter()
            .zip(&self.synonym_values)
            .map(|((written, _), member)| (written.as_str(), member))
    }
}

/// Where a document a rule selects may stand, and where a misplaced one is
/// routed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AllowedPaths {
    paths: Vec<Pattern>,
    route: Option<Route>,
}

impl AllowedPaths {
    /// The globs a document may stand at, in the order written; never empty.
    pub fn paths(&self) -> &[Pattern] {
        &self.paths
    }

    /// Where a misplaced document is routed to, where the rule declares it.
    pub fn route(&self) -> Option<&Route> {
        self.route.as_ref()
    }

    /// Whether some glob admits `path`, tallying in `work` the characters of
    /// each glob matched up to the first that admits it.
    fn admits(&self, path: &str, case: CaseFold, work: &mut RuleWork) -> bool {
        self.paths.iter().any(|glob| {
            work.pattern_characters += glob.as_str().chars().count() as u64;
            glob.matches(path, case)
        })
    }
}

/// Where an `allowed_paths` route sends a misplaced document, as a template:
/// a folder where it ends in `/`, the document keeping its file name, and
/// otherwise the file itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Route {
    template: Template,
    /// The fields the route reads that the schema declares `link`, which give
    /// it no value.
    link_fields: BTreeSet<String>,
}

impl Route {
    /// The route as it is written.
    pub fn as_str(&self) -> &str {
        self.template.as_str()
    }

    /// The template the route is.
    pub fn template(&self) -> &Template {
        &self.template
    }

    /// Whether the route names the file, rather than a folder the document
    /// keeps its file name in.
    pub fn names_file(&self) -> bool {
        !self.as_str().ends_with('/')
    }

    /// The route with the file name of the document at `path` after it where
    /// it names a folder, each token as written: what stands for its
    /// destination where the clock gives it no reading.
    ///
    /// Schema read judges a route's literal text, not the text inside its
    /// tokens, so a format such as `YYYY//MM` spells no path. Each token then
    /// stands as its kind alone, `{{date}}`, which breaks no segment.
    pub fn unfilled(&self, path: &str) -> DocumentPath {
        let name = if self.names_file() {
            ""
        } else {
            file_name(path)
        };
        DocumentPath::new(format!("{}{name}", self.as_str())).unwrap_or_else(|_| {
            let kinds: String = self
                .template
                .parts()
                .iter()
                .map(|part| match part {
                    Part::Literal(text) => text.clone(),
                    Part::Token(token) => format!("{{{{{}}}}}", token.kind()),
                })
                .collect();
            DocumentPath::new(format!("{kinds}{name}"))
                .expect("schema read refuses a route whose literal text spells no path")
        })
    }

    /// Where the route sends the document at `path` holding `fields` (`None`
    /// where its frontmatter does not read), filled at `at`, each
    /// `{{path.<name>}}` from `captures`: what the rule's match bound. `at`
    /// may be `None` for a route reading no clock token; one reading the clock
    /// refuses it as [`FillError::NoClock`].
    ///
    /// **Each value is judged as a creation rule's target judges one**: a
    /// value empty after its filters, holding `/`, `\` or `:`, or that is `.`
    /// or `..`, is refused as [`FillError::UnsafeValue`], so a capture
    /// spelled with a `:`, which a document path admits, never writes one
    /// into a route, whose own text holds none. The whole filled path is
    /// judged as a document path too, since a value stands beside literal
    /// text, and each of its names is held to the length a file system takes.
    ///
    /// **A new file name is one a wikilink reaches** ([`linkable`]), since
    /// every link to the document is left as written, and breaks, where none
    /// can spell its name. A name the document already has is kept, and a
    /// folder's is not held to this: a wikilink names a document by its stem.
    ///
    /// Read through [`Rule::fill_route`], which fills a misplaced document's
    /// destination as [`Rule::fill_default`] fills a rule default.
    fn fill(
        &self,
        path: &str,
        fields: Option<ValueMap>,
        at: Option<LocalTimestamp>,
        locale: Option<Locale>,
        captures: Captures,
    ) -> Result<DocumentPath, FillError> {
        let values = rule_values(at, locale, captures).moving(path, fields, &self.link_fields);
        let mut to = super::creation::fill_path(self.template.parts(), &values)?;
        if !self.names_file() {
            to.push_str(file_name(path));
        }
        if let Some(name) = to.split('/').find(|name| name.len() > LONGEST_NAME) {
            return Err(FillError::NameTooLong {
                name: name.to_string(),
            });
        }
        let stem = leaf_stem(file_name(&to));
        if stem != leaf_stem(file_name(path)) && !linkable(stem) {
            return Err(FillError::UnlinkableName {
                name: stem.to_string(),
                field: self.unlinkable_field(&values),
            });
        }
        match norn_wire::PathProblem::of_document(&to) {
            Some(problem) => Err(FillError::NotADocumentPath { path: to, problem }),
            None => Ok(DocumentPath::new(to).expect("the document-path grammar admits it")),
        }
    }

    /// The field at fault for a file name no wikilink reaches, filled under
    /// `values`: one whose value replaced alone mends the name, else the first
    /// whose own value, trimmed, breaks one; `None` where no field is at fault.
    fn unlinkable_field(&self, values: &TemplateValues) -> Option<String> {
        let parts = self.template.parts();
        let folders = parts
            .iter()
            .rposition(|part| matches!(part, Part::Literal(text) if text.contains('/')))
            .unwrap_or(0);
        let filled: Vec<(Option<&str>, String)> = parts[folders..]
            .iter()
            .filter_map(|part| match part {
                Part::Literal(text) => Some((None, text.clone())),
                Part::Token(token) => {
                    let field = match &token.slot {
                        Slot::Field(name) => Some(name.as_str()),
                        _ => None,
                    };
                    Some((field, token.fill(values).ok()?))
                }
            })
            .collect();
        let mended = |without: usize| {
            let name: String = filled
                .iter()
                .enumerate()
                .map(|(at, (_, text))| if at == without { STAND_IN } else { text })
                .collect();
            linkable(leaf_stem(file_name(&name)))
        };
        let fields = || {
            filled
                .iter()
                .enumerate()
                .filter_map(|(at, (field, text))| Some((at, (*field)?, text)))
        };
        fields()
            .find(|(at, ..)| mended(*at))
            .or_else(|| {
                fields().find(|(_, _, text)| !text.trim().is_empty() && !linkable(text.trim()))
            })
            .map(|(_, field, _)| field.to_string())
    }

    /// Whether the route reads a field of the document, so filling it needs
    /// the frontmatter.
    fn reads_fields(&self) -> bool {
        self.template.note_fields().next().is_some()
    }

    /// Whether the destination is held to the rule's own allowed paths as it
    /// fills: a route that reads the document or names the file.
    ///
    /// A route of a fixed or captured folder is not. Schemas declaring one
    /// were written before a route was held to this, and they keep the moves
    /// they make.
    fn held_to_allowed_paths(&self) -> bool {
        self.names_file() || self.template.tokens().any(Token::reads_moved_note)
    }

    /// Whether the route reads a path capture, so filling it needs its
    /// rule's `match.path` bound uniquely in the document's path.
    fn reads_captures(&self) -> bool {
        self.template.path_captures().next().is_some()
    }

    /// Whether the route reads the clock, so filling it needs a reading.
    fn reads_clock(&self) -> bool {
        self.template.reads_clock()
    }

    /// Whether the route holds a format, so filling it needs a locale.
    fn needs_locale(&self) -> bool {
        self.template.needs_locale()
    }
}

/// Whether a wikilink reaches a document whose stem is `stem`: one the text
/// layer writes and reads back, holding neither `^` nor `%%`, which Obsidian
/// lists among the characters a link may not work with
/// (<https://obsidian.md/help/links>).
fn linkable(stem: &str) -> bool {
    norn_text::wikilink_target_is_representable(stem) && !stem.contains('^') && !stem.contains("%%")
}

/// What is wrong with a schema rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuleProblem {
    /// The rule's name is not an identifier.
    Name {
        /// The name, as written.
        name: String,
    },
    /// A `match.frontmatter` value that does not read as its key's declared
    /// type, which no document's value would equal.
    SelectorValue {
        /// The value, as written.
        value: String,
        /// The key's declared type.
        declared: FieldType,
    },
    /// A default of the wrong shape for its field.
    DefaultShape {
        /// The shape the field declares.
        declared: Shape,
    },
    /// An untemplated default element its own rule refuses.
    Default {
        /// The element, as written.
        value: String,
        /// Why the rule refuses it.
        problem: ElementProblem,
    },
    /// A `one_of` member its own rule refuses as an element.
    Member {
        /// The member, as written.
        value: String,
        /// Why the rule refuses it.
        problem: ElementProblem,
    },
    /// A synonym's written side its rule refuses: a closed set holds no
    /// wikilink on either side of a synonym.
    SynonymWritten {
        /// The written value, as written.
        value: String,
        /// Why the rule refuses it.
        problem: ElementProblem,
    },
    /// A closed set on a field declared `link`: a closed set never holds a
    /// wikilink, so it cannot close a field whose values are all links.
    LinkFieldClosed,
    /// A synonym's target its own rule refuses as an element.
    SynonymTarget {
        /// The target, as written.
        value: String,
        /// Why the rule refuses it.
        problem: ElementProblem,
    },
    /// A template breaks the template grammar.
    Template(super::TemplateError),
    /// A default holds a token it does not admit.
    InadmissibleToken {
        /// The token between its braces, with its filters and no spaces.
        token: String,
    },
    /// A route holds a token it does not admit.
    InadmissibleRouteToken {
        /// The token between its braces, with its filters and no spaces.
        token: String,
    },
    /// A default or route reads a capture its rule's `match.path` does not
    /// define.
    UndefinedCapture {
        /// The capture read.
        name: String,
    },
    /// A route ends in neither `/`, which names a folder, nor `.md`, which
    /// names the file.
    RouteNamesNoPlace,
    /// A route's file name is `.md` alone.
    RouteFileNameEmpty,
    /// A route names no folder or document path, judged on its literal text with each
    /// token standing as a plain value.
    RoutePath(norn_wire::PathProblem),
    /// A route's literal text holds `:`, `*` or `?`.
    ///
    /// `:` is not portable in a file or folder name, and a route is refused it as a
    /// creation rule's target is. `*` and `?` are refused because a route is
    /// judged as a glob against its rule's allowed paths, and the glob
    /// grammar has no escape: a literal `*` there would read as a wildcard,
    /// judging some other place than the one the route names.
    RouteCharacter {
        /// The character.
        character: char,
    },
    /// A route holds `{{now}}` or `{{time}}` with no `slug` among its filters,
    /// each of which writes the clock with a `:` in it.
    RouteClockWithColon {
        /// The token between its braces, with its filters: `now|upper`.
        token: String,
    },
    /// A route holds a format that writes `/`, `\` or `:` at every fill,
    /// with no `slug` among its filters.
    RouteFormatNeverFills {
        /// The token between its braces, with its format and filters.
        token: String,
        /// `Z`, the offset token, or the character its literal text writes.
        holds: char,
    },
    /// No document the route could name, directly inside its folder or as its
    /// file, could stand at any of the rule's own allowed paths, under the
    /// route's own spelling.
    RouteOutsideAllowedPaths,
    /// The route's glob and the rule's allowed paths weigh more together than
    /// [`PLACEMENT_CEILING`], the bound on the walk that judges one against
    /// the other.
    RouteWeight {
        /// What they weigh: the route glob's weight times the rule's.
        weight: u64,
    },
    /// A `target_type` on a field declared as a type that cannot hold a link.
    TargetTypeField {
        /// The field's declared type.
        declared: FieldType,
    },
    /// A `rename_to` onto a field the same rule forbids.
    RenameOntoForbidden {
        /// The rename's target.
        target: String,
    },
    /// Two forbidden fields of one rule renamed onto one target.
    RenameTwice {
        /// The target both rename onto.
        target: String,
        /// The other forbidden field renamed onto it.
        other: String,
    },
}

/// Why a rule refuses one element value it states.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ElementProblem {
    /// It does not read as its field's declared type.
    NotType(FieldType),
    /// It is longer, in Unicode scalar values, than the rule's limit.
    TooLong(u64),
    /// It is not a member of the rule's closed set for the field.
    OutsideOneOf,
    /// It holds a wikilink, which a closed set never holds.
    HoldsWikilink,
}

impl fmt::Display for ElementProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ElementProblem::NotType(declared) => {
                write!(formatter, "does not read as the field's type, {declared}")
            }
            ElementProblem::TooLong(limit) => write!(
                formatter,
                "is longer than the rule's `max_length` of {limit}"
            ),
            ElementProblem::OutsideOneOf => {
                formatter.write_str("is not one of the rule's `one_of` values")
            }
            ElementProblem::HoldsWikilink => {
                formatter.write_str("holds a wikilink, and a closed set never holds one")
            }
        }
    }
}

impl fmt::Display for RuleProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const IDENTIFIER: &str = "an ASCII letter or `_` followed by letters, digits, `_` or `-`";
        match self {
            RuleProblem::Name { name } => write!(
                formatter,
                "names the rule `{name}`, and a rule's name is {IDENTIFIER}"
            ),
            RuleProblem::SelectorValue { value, declared } => write!(
                formatter,
                "selects `{value}`, which does not read as the key's type, {declared}, so no value equals it"
            ),
            RuleProblem::DefaultShape { declared } => write!(
                formatter,
                "is a default of the wrong shape: the field is declared {declared}"
            ),
            RuleProblem::Default { value, problem } => {
                write!(formatter, "defaults to `{value}`, which {problem}")
            }
            RuleProblem::Member { value, problem } => {
                write!(formatter, "holds the member `{value}`, which {problem}")
            }
            RuleProblem::SynonymTarget { value, problem } => {
                write!(formatter, "maps a synonym onto `{value}`, which {problem}")
            }
            RuleProblem::SynonymWritten { value, problem } => {
                write!(formatter, "writes a synonym `{value}`, which {problem}")
            }
            RuleProblem::LinkFieldClosed => formatter.write_str(
                "closes a field declared `link`, and a closed set never holds a wikilink",
            ),
            RuleProblem::Template(error) => write!(formatter, "{error}"),
            RuleProblem::InadmissibleToken { token } => write!(
                formatter,
                "holds `{{{{{token}}}}}`, and a rule's default admits only `{{{{now}}}}`, `{{{{date}}}}`, `{{{{time}}}}` and `{{{{path.NAME}}}}`"
            ),
            RuleProblem::InadmissibleRouteToken { token } => {
                write!(
                    formatter,
                    "holds `{{{{{token}}}}}`, and a route admits only `{{{{now}}}}`, `{{{{date}}}}`, `{{{{time}}}}`, `{{{{path.NAME}}}}`, `{{{{frontmatter.NAME}}}}` and `{{{{stem}}}}`"
                )?;
                if token.split('|').next() == Some("title") {
                    formatter.write_str(
                        "; `{{stem}}` is the note's current file name and `{{frontmatter.title}}` is its `title` field",
                    )?;
                }
                Ok(())
            }
            RuleProblem::UndefinedCapture { name } => write!(
                formatter,
                "reads the path capture `{name}`, which the rule's `match.path` does not capture"
            ),
            RuleProblem::RouteNamesNoPlace => formatter.write_str(
                "names neither a folder nor a file; end it in `/` to name a folder and keep the file name, or in `.md` to name the file",
            ),
            RuleProblem::RouteFileNameEmpty => {
                formatter.write_str("names a file with nothing before its `.md`")
            }
            RuleProblem::RoutePath(problem) => {
                write!(formatter, "names no path in the vault: {problem}")
            }
            RuleProblem::RouteCharacter { character } => write!(
                formatter,
                "holds `{character}`, which is not portable in a file or folder name"
            ),
            RuleProblem::RouteFormatNeverFills { token, holds } => {
                super::creation::never_fills(formatter, token, *holds)
            }
            RuleProblem::RouteClockWithColon { token } => write!(
                formatter,
                "holds `{{{{{token}}}}}`, which writes the clock with `:`, and `:` is not portable in a file or folder name; `{{{{{token}|slug}}}}` writes it without"
            ),
            RuleProblem::RouteOutsideAllowedPaths => formatter.write_str(
                "routes to a place no document could stand at under the rule's own `allowed_paths`",
            ),
            RuleProblem::RouteWeight { weight } => write!(
                formatter,
                "routes to a place that weighs {weight} with the rule's own `allowed_paths`, past the ceiling of {PLACEMENT_CEILING} on judging one against the other"
            ),
            RuleProblem::TargetTypeField { declared } => write!(
                formatter,
                "constrains the notes the field's links reach, and the field is declared {declared}, which holds no link"
            ),
            RuleProblem::RenameOntoForbidden { target } => write!(
                formatter,
                "renames onto `{target}`, which the same rule forbids"
            ),
            RuleProblem::RenameTwice { target, other } => write!(
                formatter,
                "renames onto `{target}`, which the same rule's forbidden field `{other}` renames onto too"
            ),
        }
    }
}

impl VaultSchema {
    /// The schema rules, in the byte order of their names.
    pub fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.rules.values()
    }

    /// Whether judging a document reads where it stands: some rule's
    /// `match.path`, `exclude.path` or `allowed_paths`, or a
    /// `paths.validation_exempt` place, which decides whether the document
    /// is judged at all ([`VaultSchema::exempts`]). Where none does, one
    /// frontmatter is judged alike at every path ([`VaultSchema::judge`]),
    /// so the write gate judges a document a move carries byte for byte
    /// again only where this holds.
    pub fn reads_document_paths(&self) -> bool {
        !self.validation_exempt.is_empty()
            || self.rules.values().any(|rule| {
                rule.selector.path.is_some()
                    || !rule.selector.exclude.is_empty()
                    || rule.allowed_paths.is_some()
            })
    }

    /// The rule called `name`, if the schema declares one.
    ///
    /// Repair reads back by it each rule a finding cites for every fix it
    /// declares: the default of a required field, the synonyms of a closed
    /// set and the remedy of a forbidden field, and names a route its allowed
    /// paths declare (`norn-host`'s `planner::repair::declared`). Rule
    /// judgment reads the rules selecting a document rather than one by name,
    /// `describe` reports every rule, in name order, and takes no rule name,
    /// and a `validate` naming a rule is checked against the declaration the
    /// store holds rather than here.
    pub fn rule(&self, name: &str) -> Option<&Rule> {
        self.rules.get(name)
    }

    /// The value `raw` is compared by under `field`, by a selector, a closed
    /// set and the disjointness the ceiling credits alike: a tag key — the
    /// tag carrier `tags`, declared or not and whatever type it is declared
    /// with, or a key declared `tags` — by the tag `raw` names, `#` marker
    /// optional, under the tag fold; any other key declared `number`,
    /// `boolean` or `date` by its typed value; and any other key exactly as
    /// written. `None` where `raw` does not read as the declared type, which
    /// equals nothing — the tag carrier included.
    ///
    /// Find's field equality compares by the same key: the store holds a tag
    /// key's fold beside each value it reads, and a typed key's sort key.
    pub fn equality_key(&self, field: &str, raw: &str) -> Option<TypedValue> {
        equality_key(field, self.declared_type(field), raw)
    }

    /// Whether the values of `field` compare as text, exactly as written:
    /// it is declared `text`, or undeclared, and is no tag key, which
    /// compares under the tag fold ([`VaultSchema::equality_key`]). A repair's
    /// case and white space fold is made only on such a field
    /// (`norn-host`'s `planner::repair::declared`).
    pub fn compares_as_text(&self, field: &str) -> bool {
        let declared = self.declared_type(field);
        declared == FieldType::Text && !is_tag_key(field, declared)
    }

    /// Whether `rule` selects the document at `path` holding `frontmatter`.
    ///
    /// The defaults fixpoint and rule judgment select by the same reading
    /// ([`VaultSchema::judge`]), and the write gate selects a planned
    /// document's rules through that judgment.
    ///
    /// `case` says how the path globs' literal letters compare with the
    /// path's: the store's recorded path order names it
    /// (`norn_store::StoredPathOrder::glob_case`), as it does for every glob
    /// over a vault path.
    pub fn selects(&self, rule: &Rule, path: &str, frontmatter: &ValueMap, case: CaseFold) -> bool {
        self.selects_in(rule, path, frontmatter.entries(), case)
    }

    /// Every rule that selects the document at `path` holding `frontmatter`,
    /// in name order, tallying in `work` each rule evaluated, each selector
    /// term evaluated and the rules selected. See [`VaultSchema::selects`]
    /// for `case`.
    ///
    /// Rule judgment selects a document's rules through it
    /// ([`VaultSchema::judge`]), so the selection a caller reads and the one
    /// derivation judges by are one function.
    pub fn selecting_rules(
        &self,
        path: &str,
        frontmatter: &ValueMap,
        case: CaseFold,
        work: &mut RuleWork,
    ) -> Vec<&Rule> {
        let selected: Vec<&Rule> = self
            .rules
            .values()
            .filter(|rule| self.selects_counted(rule, path, frontmatter.entries(), case, work))
            .collect();
        work.rules_selected += selected.len() as u64;
        selected
    }

    /// Whether `rule` selects a document at `path` whose frontmatter holds
    /// `entries`.
    fn selects_in(
        &self,
        rule: &Rule,
        path: &str,
        entries: &[(String, AuthoredValue)],
        case: CaseFold,
    ) -> bool {
        self.selects_counted(rule, path, entries, case, &mut RuleWork::default())
    }

    /// **The one matcher**: whether `rule` selects a document at `path` whose
    /// frontmatter holds `entries`, tallying in `work` the rule evaluated,
    /// each selector term evaluated up to the first that fails, the bytes of
    /// each `match.frontmatter` term's key and values, and the characters of
    /// each glob matched.
    fn selects_counted(
        &self,
        rule: &Rule,
        path: &str,
        entries: &[(String, AuthoredValue)],
        case: CaseFold,
        work: &mut RuleWork,
    ) -> bool {
        let selector = &rule.selector;
        work.rules_evaluated += 1;
        let glob = |glob: &Pattern, work: &mut RuleWork| {
            work.selector_terms += 1;
            work.pattern_characters += glob.as_str().chars().count() as u64;
            glob.matches(path, case)
        };
        selector.frontmatter.iter().all(|(key, values)| {
            work.selector_terms += 1;
            work.declaration_bytes +=
                (key.len() + values.written.iter().map(String::len).sum::<usize>()) as u64;
            self.matches_value(key, value_in(entries, key), &values.keys)
        }) && selector
            .path
            .as_ref()
            .is_none_or(|path_glob| glob(path_glob, work))
            && !selector.exclude.iter().any(|excluded| glob(excluded, work))
    }

    /// Whether `value`, held under `key`, equals one of `keys` by its
    /// equality key ([`VaultSchema::equality_key`]).
    ///
    /// A value that does not read as its key's declared type or shape
    /// matches no selector. A list matches where any element does, as find's
    /// equality matches a list field, unless the key is declared
    /// [`Shape::Single`]; a scalar matches unless the key is declared
    /// [`Shape::List`]. A value of the other shape, like a map anywhere, is
    /// not a value of the key's shape, so it has nothing to compare. The shape
    /// is read as rule judgment reads it ([`judge::read_shape`]), and find's
    /// field equality reads it the same way, by the container its key's
    /// presence row names.
    fn matches_value(
        &self,
        key: &str,
        value: Option<&AuthoredValue>,
        keys: &BTreeSet<TypedValue>,
    ) -> bool {
        let shape = self.field(key).and_then(|field| field.shape());
        match value.map(|value| judge::read_shape(shape, value)) {
            Some(judge::ShapeReading::Elements(elements)) => elements.iter().any(|element| {
                element
                    .scalar_text()
                    .and_then(|raw| self.equality_key(key, &raw))
                    .is_some_and(|value| keys.contains(&value))
            }),
            Some(judge::ShapeReading::WrongShape) | None => false,
        }
    }
}

/// The value `entries` holds under `key`, where it holds one.
fn value_in<'a>(entries: &'a [(String, AuthoredValue)], key: &str) -> Option<&'a AuthoredValue> {
    entries
        .iter()
        .find(|(held, _)| held == key)
        .map(|(_, value)| value)
}

/// The value `raw` is compared by under `field`, declared `declared`.
///
/// A tag key — the tag carrier, declared or not, or a key declared `tags` —
/// compares by the tag `raw` names: its `#` marker optional, as a frontmatter
/// tag is read, and under the tag fold ([`fold_tag`]). Any other key compares
/// by its typed value, which a text key's raw text is, and a link key by the
/// link with its alias dropped ([`link_key`](super::typed::link_key)). `None`
/// where `raw` does not read as the declared type.
fn equality_key(field: &str, declared: FieldType, raw: &str) -> Option<TypedValue> {
    let typed = declared.read(raw).ok()?;
    if is_tag_key(field, declared) {
        let name = raw.strip_prefix('#').unwrap_or(raw);
        Some(TypedValue::Text(fold_tag(name)))
    } else {
        Some(typed)
    }
}

/// Whether `field`, declared `declared`, is a tag key: the tag carrier
/// `tags`, declared or not and whatever type it is declared with, or a key
/// declared `tags`.
fn is_tag_key(field: &str, declared: FieldType) -> bool {
    field == norn_text::TAGS_FIELD || declared == FieldType::Tags
}

/// Whether a field declared `declared` can hold a wikilink: a link field is
/// one, and text may hold one anywhere in it.
fn holds_links(declared: FieldType) -> bool {
    matches!(declared, FieldType::Link | FieldType::Text)
}

/// Whether `value` leaves a required field unmet: absent or null.
fn is_missing(value: Option<&AuthoredValue>) -> bool {
    matches!(value, None | Some(AuthoredValue::Null))
}

/// The higher of two severities: an error over a warning.
fn higher(left: Severity, right: Severity) -> Severity {
    if left == Severity::Error || right == Severity::Error {
        Severity::Error
    } else {
        Severity::Warning
    }
}

/// `names` as a refusal lists them: each in backticks, comma separated.
pub(super) fn named(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether a template's literal text holds `character`.
fn literal_holds(template: &Template, character: char) -> bool {
    template.parts().iter().any(|part| match part {
        Part::Literal(text) => text.contains(character),
        Part::Token(_) => false,
    })
}
