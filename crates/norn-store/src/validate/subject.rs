//! What the findings a selection keeps are about: a frontmatter field, a link
//! as it is written, or both.
//!
//! **A finding's `target` holds what it is about**, and its kind says what
//! that is: the field for a `field/` kind, and the link's address for a
//! `link/` kind, its protocol and its heading or block included and its alias
//! left out. A `field/wrong-target-type` finding is about both, and holds the
//! link inside its `target_type`. So a selection naming fields or links reads
//! only the kinds that can be about one ([`Subject::reaches`]), and a kind it
//! cannot match costs no section, arm or cell.
//!
//! **The subject is a test and never a seek.** No index holds a finding's
//! `target`, so each read tests the findings its own seek reaches, at the
//! finding's row. A page costs the findings it passes before it fills, and a
//! drain passes each finding once. Beside a part judging the document, a page
//! tests the subject first, since few findings may be about it where most
//! documents pass.
//!
//! **A link is compared as text**, by its case, path and extension as written.
//! An address without a `#` names the link alone or with any heading or block,
//! so what stands before the first `#` is compared; one with a `#` names that
//! whole address.

use norn_db::rusqlite::types::Value;
use norn_wire::{FindingFamily, FindingKind};

use crate::read::Binder;

/// What the findings a selection keeps are about.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Subject {
    /// The fields kept, as a JSON list; `None` keeps a finding whatever field
    /// it is about, and about none.
    fields: Option<String>,
    links: Option<Links>,
}

/// The links kept, each list as JSON.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Links {
    /// The addresses naming one heading or block, matched whole.
    whole: String,
    /// The addresses matched with any heading or block, or none.
    anywhere: String,
}

impl Subject {
    /// The subject keeping the findings about any of `fields` and, beside
    /// them, about a link written to any of `links`; `None` where it names
    /// neither, which keeps every finding.
    pub(super) fn of(fields: &[String], links: &[String]) -> Option<Self> {
        if fields.is_empty() && links.is_empty() {
            return None;
        }
        let (whole, anywhere): (Vec<&str>, Vec<&str>) = links
            .iter()
            .map(String::as_str)
            .partition(|link| link.contains('#'));
        let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
        Some(Subject {
            fields: (!fields.is_empty()).then(|| listed(&fields)),
            links: (!links.is_empty()).then(|| Links {
                whole: listed(&whole),
                anywhere: listed(&anywhere),
            }),
        })
    }

    /// Whether a finding of the kind stored as `kind` can be about what the
    /// subject names.
    pub(super) fn reaches(&self, kind: &str) -> bool {
        let among = |kinds: &[FindingKind]| kinds.iter().any(|of| of.as_str() == kind);
        (self.fields.is_none() || among(FindingFamily::Field.kinds()))
            && (self.links.is_none()
                || among(FindingFamily::Link.kinds())
                || among(&[FindingKind::WrongTargetType]))
    }

    /// The test that the finding row aliased `finding`, of a kind the subject
    /// reaches, is about what it names.
    pub(super) fn test(&self, finding: &str, binder: &mut Binder) -> String {
        let mut tests = Vec::new();
        if let Some(fields) = &self.fields {
            tests.push(within(&format!("{finding}.target"), fields, binder));
        }
        if let Some(links) = &self.links {
            // `target_type` is held for a wrong target type and no other kind.
            let link = format!("coalesce({finding}.target_type ->> '$.link', {finding}.target)");
            let address = format!("substr({link}, 1, instr({link} || '#', '#') - 1)");
            tests.push(format!(
                "({} OR {})",
                within(&address, &links.anywhere, binder),
                within(&link, &links.whole, binder)
            ));
        }
        tests.join(" AND ")
    }
}

/// `values` as the one JSON list a statement binds, so no count of them meets
/// SQLite's bound on parameters.
fn listed(values: &[&str]) -> String {
    serde_json::to_string(values).expect("a list of texts serializes")
}

/// Whether `text` is one of the texts `list` holds.
fn within(text: &str, list: &str, binder: &mut Binder) -> String {
    let list = binder.bind(Value::Text(list.to_string()));
    format!("{text} IN (SELECT value FROM json_each({list}))")
}
