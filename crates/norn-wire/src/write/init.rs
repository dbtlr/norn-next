//! `init`: write a starter schema for a registered vault that declares none.
//!
//! **An init plans only what is missing and never overwrites.** It names a
//! registered vault and states its mode, as every write does, and the host
//! answers one of three outcomes ([`InitReport`]): where the vault reads its
//! schema from the default `.norn/schema.yaml` and nothing stands there, the
//! starter schema is planned — previewed, or applied and taken into service —
//! as one `write_control_file` through the one planner and the one applier;
//! where a schema stands there, the vault is already set up and nothing is
//! planned; and where the registration reads its schema from a
//! `schema_source`, inside the vault or out, the schema lives elsewhere, and
//! nothing is planned either. Rewriting a schema that stands is `vault
//! migrate`'s, not init's.
//!
//! **Why init has a report of its own.** Two of its outcomes plan nothing, so
//! an [`ApplyReport`] cannot carry them: "already set up" and "lives
//! elsewhere" are answers rather than refusals, and the second names the
//! source a caller is sent to. The scaffolded outcome carries the apply's own
//! report whole, so a caller reads a planned or landed starter exactly as it
//! reads any write, and beside a landing the refusal of the reload that
//! followed it, where that reload refused: a write that landed is reported as
//! landed whatever the reload answered.
//!
//! **A confirmation names the plan it approved.** An optional `expected`
//! carries the resolved plan a preview answered. The host plans the starter
//! again only to verify that plan whole, including the registration it pins,
//! and applies it rather than a plan of its own; any difference refuses.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ResolvedPlan;
use crate::address::{SchemaSource, VaultAddress};
use crate::apply::{ApplyMode, ApplyReport};
use crate::audit::ChangeRecord;
use crate::document::DocumentPath;
use crate::error::ErrorEnvelope;

/// What an `init` request carries.
///
/// On the wire: `{"vault":{"by":"name","name":"notes"},"mode":"preview"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct InitParams {
    /// The registered vault set up, addressed by name.
    pub vault: VaultAddress,
    /// Whether to preview the starter schema or apply it. There is no
    /// default.
    pub mode: ApplyMode,
    /// Require exactly this previewed starter, including the registration it
    /// pins and its before-state. A guard never changes the requested mode.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "expected_plan"
    )]
    #[schemars(with = "ResolvedPlan")]
    pub expected: Option<Box<ResolvedPlan>>,
}

// Only omission selects an unguarded init. In particular, reject a missing
// plan supplied as null rather than applying a starter planned afresh.
fn expected_plan<'de, D: serde::Deserializer<'de>>(
    reader: D,
) -> Result<Option<Box<ResolvedPlan>>, D::Error> {
    Box::<ResolvedPlan>::deserialize(reader).map(Some)
}

impl InitParams {
    /// A request to `mode` the setting up of `vault`.
    pub const fn new(vault: VaultAddress, mode: ApplyMode) -> Self {
        InitParams {
            vault,
            mode,
            expected: None,
        }
    }

    /// Require the exact starter plan an init preview returned.
    #[must_use]
    pub fn with_expected(mut self, plan: ResolvedPlan) -> Self {
        self.expected = Some(Box::new(plan));
        self
    }
}

/// What an `init` answers with.
///
/// On the wire a report is an object tagged `outcome`:
/// `{"outcome":"scaffolded","report":{"outcome":"previewed",…},"reload_refused":null}`,
/// `{"outcome":"already_set_up","schema":".norn/schema.yaml"}`,
/// `{"outcome":"schema_elsewhere","source":"/shared/schema.yaml"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum InitReport {
    /// The starter schema was planned or written: a preview's plan and
    /// forecast, or an apply's landing, after which the vault was reloaded
    /// under it.
    #[non_exhaustive]
    Scaffolded {
        /// The apply's own report, boxed since a plan it carries is far larger
        /// than either other outcome.
        report: Box<ApplyReport>,
        /// The refusal of the reload that followed a landing, where that
        /// reload refused: the starter stands on disk and the vault goes on
        /// serving the declaration it served, reporting a reload pending.
        /// `null` where nothing landed or the vault reloaded under it.
        reload_refused: Option<ErrorEnvelope>,
    },
    /// A schema already stands where the vault reads it: nothing was planned
    /// and nothing written.
    #[non_exhaustive]
    AlreadySetUp {
        /// Where the schema stands, vault-relative.
        schema: DocumentPath,
        /// What the audit history holds of an init refused because the schema
        /// was written while it ran. Absent where nothing was tried.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record: Option<ChangeRecord>,
    },
    /// The registration reads its schema from a `schema_source`, which init
    /// does not write: nothing was planned and nothing written.
    #[non_exhaustive]
    SchemaElsewhere {
        /// Where the vault's schema is read from.
        source: SchemaSource,
    },
}

impl InitReport {
    /// The starter schema planned or written, as `report` says.
    pub fn scaffolded(report: ApplyReport) -> Self {
        InitReport::Scaffolded {
            report: Box::new(report),
            reload_refused: None,
        }
    }

    /// The starter schema written, as `report` says, and the reload after it
    /// refused with `refusal`.
    pub fn scaffolded_reload_refused(report: ApplyReport, refusal: ErrorEnvelope) -> Self {
        InitReport::Scaffolded {
            report: Box::new(report),
            reload_refused: Some(refusal),
        }
    }

    /// A schema already stands at `schema`.
    pub const fn already_set_up(schema: DocumentPath) -> Self {
        InitReport::AlreadySetUp {
            schema,
            record: None,
        }
    }

    /// A schema was written at `schema` while init ran, so its own was
    /// refused, which `record` says of it.
    pub fn set_up_meanwhile(schema: DocumentPath, record: Option<ChangeRecord>) -> Self {
        InitReport::AlreadySetUp { schema, record }
    }

    /// The vault's schema is read from `source`.
    pub const fn schema_elsewhere(source: SchemaSource) -> Self {
        InitReport::SchemaElsewhere { source }
    }
}
