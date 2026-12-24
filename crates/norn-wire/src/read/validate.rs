//! `validate`: the findings standing over a vault.
//!
//! **`PartialEq` alone on [`ValidateReport`].** A page carries the cursor it
//! continues at, and a cursor carries a relevance score.
//!
//! **`validate` reports what stands; it runs no rule.** Findings are derived
//! where documents are derived and read back here, so a request neither
//! re-judges a vault nor waits on one being re-judged.
//!
//! **`validate` emits no plan.** What to do about a finding is a repair's
//! question, and this verb answers only that the finding stands.
//!
//! **A finding cites its rules by set, and a page resolves each set once**,
//! as every response carrying finding rows does.
//! A finding judged against the schema rules names the set of rules it cites
//! by one number ([`FindingRow::rule_set`]), and a page of findings carries
//! each set its rows cite once, as the names of its rules
//! ([`RuleSet`]) — exactly those sets, and none where no row cites one. So a
//! row's bytes stay the same however many rules it cites, and a page's grow
//! with the distinct sets it holds rather than with its rows.
//!
//! **A request may select the findings citing one rule.** `rule` names a rule
//! the pinned schema declares, and the page or tally answers only the
//! findings whose rule set holds it, composed with every other part of the
//! request. A rule the schema does not declare is refused by name rather than
//! answered with an empty page, because an empty page would say the rule
//! holds everywhere.
//!
//! **A request may select findings by what they are about.** `fields` selects
//! the `field/` findings about a frontmatter field, and `targets` the findings
//! about a link written to a target, whether or not it names a document. Each
//! judges the finding, as `kinds` and `rule` do, where a predicate judges the
//! document: `missing` keeps every finding of a document without the field.
//!
//! **Both shapes carry the selection's error verdict.** `has_errors` answers
//! whether an error-severity finding stands anywhere the request selects —
//! every predicate, kind, field, target, severity floor and rule applied —
//! independently of
//! the page's bound and cursor: every page of one selection and its summary
//! answer the same verdict, read on the snapshot the report was answered
//! from, so an error on an earlier or a later page is reported on this one.
//! An unsatisfied part is reported alongside the verdict, even when it
//! excludes every finding. It takes precedence in the CLI exit status.
//!
//! **A resolution predicate is not applicable.** `resolves` answers which
//! documents a target names, which is a `find`; a `validate` carrying one is
//! answered with the findings it earned and reports the part as
//! [`Unsatisfied::ResolvesNotApplicable`](crate::Unsatisfied::ResolvesNotApplicable)
//! rather than refusing.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::address::VaultAddress;
use crate::cursor::{Cursor, Page};
use crate::finding::{FindingKind, Severity};
use crate::finding_row::FindingRow;
use crate::finding_selector::FindingSelector;
use crate::predicate::Predicate;

/// How many findings of one kind stand at one severity.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct KindTally {
    /// The kind the findings are filed under.
    pub kind: FindingKind,
    /// The severity those findings are reported at.
    pub severity: Severity,
    /// How many of them stand.
    pub count: u64,
}

impl KindTally {
    /// The `count` of findings of `kind`, reported at `severity`.
    pub const fn new(kind: FindingKind, severity: Severity, count: u64) -> Self {
        KindTally {
            kind,
            severity,
            count,
        }
    }
}

/// One set of schema rules a response's finding rows cite: its identity, which
/// a finding row cites it by, and the names of its rules.
///
/// On the wire a set is a plain object: `{"id":3,"rules":["open-tasks","tasks"]}`.
/// The names are in byte order, each once, and there is at least one; a set
/// that is not is refused where it is built and where it is read alike.
#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct RuleSet {
    /// The identity a finding row cites the set by. It resolves only against
    /// the rule sets of the response carrying it: an identity is where the
    /// store filed the set, so it is not stable across responses, and a
    /// schema pin files the sets again under new ones.
    pub id: u64,
    /// The names of the rules in the set, in byte order, each once.
    pub rules: Vec<String>,
}

impl RuleSet {
    /// The set `id` of `rules`, named in byte order, each once, whatever order
    /// they are handed in, or [`IllegalRuleSet::Empty`] where none is.
    pub fn new(id: u64, rules: impl IntoIterator<Item = String>) -> Result<Self, IllegalRuleSet> {
        let mut rules: Vec<String> = rules.into_iter().collect();
        rules.sort_unstable();
        rules.dedup();
        IllegalRuleSet::check(&rules)?;
        Ok(RuleSet { id, rules })
    }
}

/// A list of names that is no rule set.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IllegalRuleSet {
    /// The set names no rule. A finding citing no rule cites no set.
    Empty,
    /// `rule` stands after a name it sorts before in byte order.
    OutOfOrder {
        /// The name out of order.
        rule: String,
    },
    /// `rule` is named twice.
    Repeated {
        /// The name given twice.
        rule: String,
    },
}

impl IllegalRuleSet {
    /// Whether `rules` names a set: at least one rule, in byte order, each
    /// once.
    fn check(rules: &[String]) -> Result<(), Self> {
        if rules.is_empty() {
            return Err(IllegalRuleSet::Empty);
        }
        for pair in rules.windows(2) {
            match pair[0].cmp(&pair[1]) {
                std::cmp::Ordering::Less => {}
                std::cmp::Ordering::Equal => {
                    return Err(IllegalRuleSet::Repeated {
                        rule: pair[1].clone(),
                    });
                }
                std::cmp::Ordering::Greater => {
                    return Err(IllegalRuleSet::OutOfOrder {
                        rule: pair[1].clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

impl fmt::Display for IllegalRuleSet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IllegalRuleSet::Empty => write!(formatter, "a rule set names no rule"),
            IllegalRuleSet::OutOfOrder { rule } => write!(
                formatter,
                "a rule set names `{rule}` after a rule it sorts before in byte order"
            ),
            IllegalRuleSet::Repeated { rule } => {
                write!(formatter, "a rule set names `{rule}` twice")
            }
        }
    }
}

impl std::error::Error for IllegalRuleSet {}

/// The rule set as it arrives, before its names are checked. The field names
/// and order are the set's, so the bytes a reader accepts are the bytes a
/// writer produces.
#[derive(Deserialize)]
struct RuleSetFields {
    id: u64,
    rules: Vec<String>,
}

impl<'de> Deserialize<'de> for RuleSet {
    /// A set arrives as its identity and its names and is read back through
    /// the check the constructor holds, so a set naming no rule, or its rules
    /// out of byte order or twice, refuses the read rather than landing as a
    /// set two spellings could name.
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = RuleSetFields::deserialize(deserializer)?;
        IllegalRuleSet::check(&fields.rules).map_err(D::Error::custom)?;
        Ok(RuleSet {
            id: fields.id,
            rules: fields.rules,
        })
    }
}

/// What `validate` answers with.
///
/// On the wire a report is an object tagged `shape`: the findings themselves,
/// or the tally of them one kind and severity at a time.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
#[non_exhaustive]
#[allow(clippy::large_enum_variant)] // One per answer, moved once: a page is the common answer, and boxing it would allocate for the rarer tally's sake.
pub enum ValidateReport {
    /// The findings, one row each.
    #[non_exhaustive]
    Findings {
        /// The page of finding rows.
        page: Page<FindingRow>,
        /// Every rule set the page's rows cite, each once, in the order of its
        /// identity; empty where no row cites one.
        rule_sets: Vec<RuleSet>,
        /// Whether an error-severity finding stands anywhere the request
        /// selects, on this page or any other.
        has_errors: bool,
    },
    /// How many findings stand, one tally per kind and severity.
    #[non_exhaustive]
    Summary {
        /// The tallies, one per kind and severity some finding stands under.
        by_kind: Vec<KindTally>,
        /// Whether an error-severity finding stands anywhere the request
        /// selects: an error tally, answered by its own existence read.
        has_errors: bool,
    },
}

impl ValidateReport {
    /// The findings themselves, with the rule sets their rows cite and
    /// whether an error stands anywhere the request selects.
    pub fn findings(
        page: Page<FindingRow>,
        rule_sets: impl IntoIterator<Item = RuleSet>,
        has_errors: bool,
    ) -> Self {
        ValidateReport::Findings {
            page,
            rule_sets: rule_sets.into_iter().collect(),
            has_errors,
        }
    }

    /// The tally of them, `by_kind`, and whether an error stands anywhere the
    /// request selects.
    pub fn summary(by_kind: impl IntoIterator<Item = KindTally>, has_errors: bool) -> Self {
        ValidateReport::Summary {
            by_kind: by_kind.into_iter().collect(),
            has_errors,
        }
    }

    /// Whether an error-severity finding stands anywhere the request
    /// selects, whichever shape answers it.
    pub const fn has_errors(&self) -> bool {
        match self {
            ValidateReport::Findings { has_errors, .. }
            | ValidateReport::Summary { has_errors, .. } => *has_errors,
        }
    }
}

/// What a `validate` request carries.
///
/// A validate answers the findings standing over a vault, as rows or as one
/// tally per kind and severity, and either way whether an error stands
/// anywhere it selects. A `resolves` predicate is answered with the
/// findings the rest of the request earned and reported back as the
/// unsatisfied part `resolves_not_applicable`. A `rule` narrows either to the
/// findings citing that rule.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct ValidateParams {
    /// The vault to answer from.
    pub vault: VaultAddress,
    /// The conjunction a finding's document must satisfy. Empty reports every
    /// finding in the vault.
    pub predicates: Vec<Predicate>,
    /// The kinds to report, each a kind, the shorthand or a family. A finding
    /// several entries select is reported once. Empty reports every kind.
    pub kinds: Vec<FindingSelector>,
    /// The frontmatter fields whose findings to report, by exact name: a finding
    /// of a `field/` kind about any of them. A finding about a link or a tag
    /// a field holds is about that link or tag, and is not selected. Empty
    /// reports findings whatever they are about. A field that is not in the
    /// schema and that no document carries is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
    /// The written link targets whose findings to report: a finding of a `link/`
    /// kind, or of `field/wrong-target-type`, about a link written to any of
    /// them. Text without `#` matches the link with any heading or block, and
    /// text with one matches that whole address. A whole `[[link]]` is
    /// read without its brackets and alias, and other text is compared to the
    /// byte with the address a finding shows: a Markdown link's path keeps its
    /// percent-encoding, its heading or block is percent-decoded, and backslash
    /// escapes and entities are resolved in both. Empty reports findings
    /// whatever they are about. Other text holding a link's own syntax, such as
    /// `[[gone` or `a](b`, names no link and is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// The severity to report at or above. `null` reports every severity.
    pub severity: Option<Severity>,
    /// The one schema rule whose findings to report: those citing it. `null`
    /// reports findings whatever rules they cite, and those citing none. A
    /// rule the pinned schema does not declare is refused.
    pub rule: Option<String>,
    /// Whether to answer the tally instead of the findings. `false` answers
    /// the findings.
    pub summary: bool,
    /// How many finding rows a page holds at most. `null` leaves the ceiling
    /// to the host. A summary is not paged, and ignores it.
    pub limit: Option<u32>,
    /// Where a page continues from. `null` starts at the first finding. A
    /// summary is not paged, and a request for one carrying a cursor is
    /// refused.
    pub after: Option<Cursor>,
}

impl ValidateParams {
    /// A `validate` over `vault`: every finding of every kind, as rows.
    pub const fn new(vault: VaultAddress) -> Self {
        ValidateParams {
            vault,
            predicates: Vec::new(),
            kinds: Vec::new(),
            fields: Vec::new(),
            targets: Vec::new(),
            severity: None,
            rule: None,
            summary: false,
            limit: None,
            after: None,
        }
    }

    /// The request filtered by `predicates`.
    #[must_use]
    pub fn with_predicates(mut self, predicates: impl IntoIterator<Item = Predicate>) -> Self {
        self.predicates = predicates.into_iter().collect();
        self
    }

    /// The request reporting `kinds` alone.
    #[must_use]
    pub fn with_kinds(
        mut self,
        kinds: impl IntoIterator<Item = impl Into<FindingSelector>>,
    ) -> Self {
        self.kinds = kinds.into_iter().map(Into::into).collect();
        self
    }

    /// The request reporting the findings about any of the frontmatter
    /// fields `fields` alone.
    #[must_use]
    pub fn with_fields(mut self, fields: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.fields = fields.into_iter().map(Into::into).collect();
        self
    }

    /// The request reporting the findings about a link written to any of
    /// `targets` alone.
    #[must_use]
    pub fn with_targets(mut self, targets: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.targets = targets.into_iter().map(Into::into).collect();
        self
    }

    /// The request reporting at `severity` and above.
    #[must_use]
    pub const fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = Some(severity);
        self
    }

    /// The request reporting the findings citing the rule `rule` alone.
    #[must_use]
    pub fn with_rule(mut self, rule: impl Into<String>) -> Self {
        self.rule = Some(rule.into());
        self
    }

    /// The request answering the tally rather than the findings.
    #[must_use]
    pub const fn summarized(mut self) -> Self {
        self.summary = true;
        self
    }

    /// The request bounded at `limit` finding rows.
    #[must_use]
    pub const fn with_limit(mut self, limit: u32) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The request continuing from `after`.
    #[must_use]
    pub fn with_after(mut self, after: Cursor) -> Self {
        self.after = Some(after);
        self
    }
}
