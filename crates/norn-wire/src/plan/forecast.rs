//! What a plan would do, as a preview and a refusal report it.
//!
//! **A forecast is an answer, not a plan.** It is read the way every answer
//! is, dropping a field it does not know.
//!
//! **A forecast carries only what the plan beside it does not.** It always
//! crosses beside a resolved plan, which already names each target and its
//! two states, so a forecast repeating them would carry every transition of
//! a vault-wide preview twice. What the plan cannot say is left: which targets
//! drifted or have already landed, the folders the plan makes and removes,
//! the schema violations its force lets through, the links a caller should
//! look at, and the files a folder move leaves behind.
//!
//! **A drifted target is marked, not judged.** A fresh plan resolved after a
//! refusal marks every target that drifted, because a hash cannot tell a file
//! edited after this plan landed on it from one edited before: the mark says
//! the target may already carry this plan's change, and applying the fresh
//! plan is the caller's decision. A preview resolved from what the vault
//! holds has no drifted target.
//!
//! **A force is loud.** A forced plan bypasses the schema check and nothing
//! else, and the forecast lists every schema violation the force lets
//! through, in the shape a refusal would carry it, so a caller reads what it
//! is forcing before it applies. The applied report lists them again.
//!
//! **A folder is its own path type, and so is a file that is not a
//! document.** Folders are not transitions, and the forecast and the applied
//! report name the folders a plan makes and removes. A document path's grammar
//! would fit a folder, but its published description says it is where a
//! document stands, so a folder path keeps the path floor under a name and a
//! description of its own. A folder move takes only the documents its folder
//! holds, and the forecast names every other file it leaves there — an
//! attachment, a file the vault does not read — by a file path: the same floor
//! rules again, since neither a document path nor a folder path describes it.
//!
//! **A link advisory names its link as the change set would, rather than
//! repeating it.** A resolved plan records every link whose resolution it
//! changes, before and after, as a condition. The forecast advises on what
//! that record cannot say — a link the plan's cascade matched and left as
//! written, and why — and on the links whose new resolution a caller should
//! look at: left broken, made ambiguous, or retargeted — an ambiguous link
//! the plan resolves otherwise, or a link that named one document and names
//! another after the plan without being rewritten.
//! Each advisory names its link by the key the change set holds it under, or
//! would hold it under, never by a resolution of its own. A link left broken
//! or made ambiguous has an entry, from which the advisory follows; a link
//! the cascade skipped may have none, and an ambiguous link retargeted from
//! several documents to several others has none, since `several` on both
//! sides is no change the set records.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::address::IllegalPath;
use crate::document::DocumentPath;
use crate::plan::document::LinkKey;
use crate::plan::outcome::SchemaViolation;
use crate::read::validate::RuleSet;
use crate::vault_path::PathProblem;

/// A path relative to the vault root under a name and a description of its
/// own, read through on every door by the floor every vault-relative path
/// keeps ([`PathProblem::of_place`]): it names something, does not start at a
/// filesystem root, and carries no NUL. A folder or file path names a place on disk at
/// the spelling the tree lists it, which the document grammar does not
/// govern, so it keeps the floor alone.
macro_rules! vault_relative_path {
    (
        $(#[$doc:meta])*
        $name:ident, $what:literal, $schema_description:literal
    ) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// The path `text` spells, or the reason it spells none.
            pub fn new(text: impl AsRef<str>) -> Result<Self, IllegalPath> {
                let text = text.as_ref();
                match PathProblem::of_place(text) {
                    Some(problem) => Err(IllegalPath::new(text, $what, problem.message())),
                    None => Ok($name(text.to_string())),
                }
            }

            /// The path as the string it is.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            /// A path arrives as the string it is written as and is read
            /// through the grammar, so a path that crossed is a path that
            /// parsed.
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let text = String::deserialize(deserializer)?;
                $name::new(text).map_err(D::Error::custom)
            }
        }

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                Cow::Borrowed(stringify!($name))
            }

            fn schema_id() -> Cow<'static, str> {
                Cow::Borrowed(concat!("norn_wire::", stringify!($name)))
            }

            /// A string with a floor of one character, and the rule against a
            /// leading slash or NUL stated in the description, as a document
            /// path states its grammar.
            fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
                json_schema!({
                    "type": "string",
                    "description": $schema_description,
                    "minLength": 1,
                })
            }
        }
    };
}

vault_relative_path!(
    /// Where a folder stands in its vault, relative to the vault root.
    ///
    /// On the wire a folder path is the string itself: `"notes/archive"`. It is
    /// not empty, it does not start with a slash, and it carries no NUL.
    FolderPath,
    "folder path",
    "Where a folder stands in its vault, relative to the vault root. Not empty, never starting with a slash, and never carrying NUL."
);

vault_relative_path!(
    /// Where a file that is not a vault document stands in its vault, relative
    /// to the vault root: an attachment, or any other file the vault does not
    /// read as a document.
    ///
    /// On the wire a file path is the string itself: `"notes/diagram.png"`. It
    /// is not empty, it does not start with a slash, and it carries no NUL.
    FilePath,
    "file path",
    "Where a file that is not a vault document stands in its vault, relative to the vault root. Not empty, never starting with a slash, and never carrying NUL."
);

/// What a plan does to one link that a caller should look at.
///
/// A skipped link, and an ambiguous link retargeted among several documents,
/// are what the resolution change set does not say; a link left broken or
/// made ambiguous follows from its entry, and is advised on so a caller need
/// not derive it. Where the set holds no entry for the link, the key is the
/// one it would hold.
///
/// On the wire an advisory is an object tagged `advisory`, naming its link by
/// the key the change set holds it under, or would:
/// `{"advisory":"left_broken","link":{"holder":"notes/c.md","syntax":"wikilink","address":"b"}}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "advisory", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LinkAdvisory {
    /// The link resolves to several documents, so whether it names the one
    /// the plan moves or removes is not known, and it is left as written.
    #[non_exhaustive]
    SkippedAmbiguous {
        /// The link.
        link: LinkKey,
    },
    /// The new address is not one the link's syntax can spell where its
    /// address is written, or would read back as something else there, so
    /// the link is left as written.
    #[non_exhaustive]
    SkippedUnrepresentable {
        /// The link.
        link: LinkKey,
    },
    /// The target's full vault path names several documents under the
    /// comparison key, so no spelling can name the target alone.
    #[non_exhaustive]
    SkippedTargetHasTwin {
        /// The link.
        link: LinkKey,
    },
    /// The link is written in a frontmatter value that cannot hold the new
    /// address and still read as the same value with only its address
    /// changed, so it is left as written.
    #[non_exhaustive]
    SkippedWouldCorruptFrontmatter {
        /// The link.
        link: LinkKey,
    },
    /// The link's own bytes give no place to write any address — a wikilink
    /// spanning a line break, a Markdown destination written with escapes —
    /// so it is left as written.
    #[non_exhaustive]
    SkippedNotRewritable {
        /// The link.
        link: LinkKey,
    },
    /// The link has no place in its document's bytes — it is written in a
    /// frontmatter value whose bytes are not its text, such as a flow
    /// sequence item, an escaped, folded or block scalar or a nested value,
    /// or in a frontmatter block whose fields cannot be told apart — so no
    /// bytes stand for its address and it is left as written. Where the
    /// block's fields can be edited, setting the field's whole value is what
    /// rewrites it.
    #[non_exhaustive]
    SkippedUnplaced {
        /// The link.
        link: LinkKey,
    },
    /// The plan leaves the link broken, as a delete allowing broken links
    /// says it may.
    #[non_exhaustive]
    LeftBroken {
        /// The link.
        link: LinkKey,
    },
    /// The plan makes the link ambiguous: it resolves to several documents
    /// after the plan where it did not before.
    #[non_exhaustive]
    MadeAmbiguous {
        /// The link.
        link: LinkKey,
    },
    /// The plan changes what the link resolves to without rewriting it: it
    /// was ambiguous — a delete leaving one of its candidates, say — or it
    /// named one document and names another after the plan, as a document
    /// appearing at or leaving a suffix link's exact vault path makes it.
    /// A link still naming its document where a move carries it,
    /// or already naming what a rewriting delete or a wikilink rewrite names,
    /// is not retargeted.
    #[non_exhaustive]
    Retargeted {
        /// The link.
        link: LinkKey,
    },
}

impl LinkAdvisory {
    /// The advisory as the string the wire writes under `advisory`.
    pub const fn as_str(&self) -> &'static str {
        match self {
            LinkAdvisory::SkippedAmbiguous { .. } => "skipped_ambiguous",
            LinkAdvisory::SkippedUnrepresentable { .. } => "skipped_unrepresentable",
            LinkAdvisory::SkippedTargetHasTwin { .. } => "skipped_target_has_twin",
            LinkAdvisory::SkippedWouldCorruptFrontmatter { .. } => {
                "skipped_would_corrupt_frontmatter"
            }
            LinkAdvisory::SkippedNotRewritable { .. } => "skipped_not_rewritable",
            LinkAdvisory::SkippedUnplaced { .. } => "skipped_unplaced",
            LinkAdvisory::LeftBroken { .. } => "left_broken",
            LinkAdvisory::MadeAmbiguous { .. } => "made_ambiguous",
            LinkAdvisory::Retargeted { .. } => "retargeted",
        }
    }

    /// The link the advisory is about, whatever it says of it.
    pub const fn link(&self) -> &LinkKey {
        match self {
            LinkAdvisory::SkippedAmbiguous { link }
            | LinkAdvisory::SkippedUnrepresentable { link }
            | LinkAdvisory::SkippedTargetHasTwin { link }
            | LinkAdvisory::SkippedWouldCorruptFrontmatter { link }
            | LinkAdvisory::SkippedNotRewritable { link }
            | LinkAdvisory::SkippedUnplaced { link }
            | LinkAdvisory::LeftBroken { link }
            | LinkAdvisory::MadeAmbiguous { link }
            | LinkAdvisory::Retargeted { link } => link,
        }
    }

    /// `link` is ambiguous, and left as written.
    pub const fn skipped_ambiguous(link: LinkKey) -> Self {
        LinkAdvisory::SkippedAmbiguous { link }
    }

    /// `link` cannot spell its new address, and is left as written.
    pub const fn skipped_unrepresentable(link: LinkKey) -> Self {
        LinkAdvisory::SkippedUnrepresentable { link }
    }

    /// A link whose target has a twin under the comparison key.
    pub const fn skipped_target_has_twin(link: LinkKey) -> Self {
        LinkAdvisory::SkippedTargetHasTwin { link }
    }

    /// `link`'s frontmatter value cannot hold its new address, and it is left
    /// as written.
    pub const fn skipped_would_corrupt_frontmatter(link: LinkKey) -> Self {
        LinkAdvisory::SkippedWouldCorruptFrontmatter { link }
    }

    /// `link`'s bytes give no place to write an address, and it is left as
    /// written.
    pub const fn skipped_not_rewritable(link: LinkKey) -> Self {
        LinkAdvisory::SkippedNotRewritable { link }
    }

    /// `link` has no place in its document's bytes, and it is left as
    /// written.
    pub const fn skipped_unplaced(link: LinkKey) -> Self {
        LinkAdvisory::SkippedUnplaced { link }
    }

    /// The plan leaves `link` broken.
    pub const fn left_broken(link: LinkKey) -> Self {
        LinkAdvisory::LeftBroken { link }
    }

    /// The plan makes `link` ambiguous.
    pub const fn made_ambiguous(link: LinkKey) -> Self {
        LinkAdvisory::MadeAmbiguous { link }
    }

    /// The plan changes what `link` resolves to without rewriting it.
    pub const fn retargeted(link: LinkKey) -> Self {
        LinkAdvisory::Retargeted { link }
    }
}

/// What a resolved plan would do that the plan itself does not say: which of
/// its targets drifted or landed, the folders it makes and removes, what it
/// forces, the links to inspect and the files a folder move leaves behind.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct Forecast {
    /// Targets a successful preview found at their after-states, in plan
    /// order. The resolved plan keeps them for recovery. On a refusal the
    /// envelope lists the original plan's landed targets separately.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landed: Vec<DocumentPath>,
    /// Each target that held neither its before-state nor its after-state
    /// when the plan was resolved afresh. A drifted target may already carry
    /// this plan's change. Empty on a preview.
    pub drifted: Vec<DocumentPath>,
    /// The folders the plan makes for the files it creates.
    pub folders_made: Vec<FolderPath>,
    /// The folders the plan's removals leave empty, which it removes.
    pub folders_removed: Vec<FolderPath>,
    /// Every schema violation a result introduces that the plan's force lets
    /// through. Empty for a plan that is not forced, and for a forced plan
    /// that introduces no violation.
    pub forced: Vec<SchemaViolation>,
    /// Every rule set the violations in `forced` cite, each once, in the
    /// order of its identity; empty where none cites one.
    pub rule_sets: Vec<RuleSet>,
    /// What the plan does to each link a caller should look at: a link its
    /// cascade left as written and why, a link it leaves broken or makes
    /// ambiguous, and an ambiguous link it retargets.
    pub links: Vec<LinkAdvisory>,
    /// Holders in plan order whose original text was unavailable when
    /// checking the rewrites, so some warnings may be missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incomplete_link_holders: Option<Box<[DocumentPath]>>,
    /// Every file that is not a document, left in a folder the plan's folder
    /// moves move from: a folder move takes only the documents it holds.
    pub left_behind: Vec<FilePath>,
}

impl Forecast {
    /// A plan whose targets `drifted` drifted, making `folders_made` and
    /// removing `folders_removed`, forcing nothing through, advising on no
    /// link and leaving no file behind.
    pub const fn new(
        drifted: Vec<DocumentPath>,
        folders_made: Vec<FolderPath>,
        folders_removed: Vec<FolderPath>,
    ) -> Self {
        Forecast {
            landed: Vec::new(),
            drifted,
            folders_made,
            folders_removed,
            forced: Vec::new(),
            rule_sets: Vec::new(),
            links: Vec::new(),
            incomplete_link_holders: None,
            left_behind: Vec::new(),
        }
    }

    /// The forecast of a plan advising `links` about the links it touches.
    #[must_use]
    pub fn with_links(mut self, links: Vec<LinkAdvisory>) -> Self {
        self.links = links;
        self
    }

    /// The forecast of a plan whose folder moves leave `left_behind`.
    #[must_use]
    pub fn with_left_behind(mut self, left_behind: Vec<FilePath>) -> Self {
        self.left_behind = left_behind;
        self
    }

    /// The forecast of a forced plan letting `forced` through, which cite
    /// `rule_sets`.
    #[must_use]
    pub fn with_forced(mut self, forced: Vec<SchemaViolation>, rule_sets: Vec<RuleSet>) -> Self {
        self.forced = forced;
        self.rule_sets = rule_sets;
        self
    }
}
