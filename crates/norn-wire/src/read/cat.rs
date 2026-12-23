//! `cat`: one whole document, exactly as its file holds it.
//!
//! **The text is the file's, not the index's.** A target resolves over the
//! index as `get` resolves it, and the document it names is then read from
//! disk as the request is answered, so the text can be newer than the index
//! the answer's reading describes. Nothing is parsed, normalized or put back
//! together: comments, line endings, a byte order mark and a missing final
//! newline are the file's own.
//!
//! **Never cut.** A report carries every byte the read found. A document
//! whose text cannot be carried whole, or cannot be carried as text, is
//! `vault/source-refused` with a [`SourceRefusal`] saying why, and so is a
//! file seen changing. A save in progress is waited out for a short, bounded
//! time; an in-place save that pauses part-way for longer can still be read
//! part-written.
//!
//! **The hash is the text's.** [`CatReport::content_hash`] is taken over
//! exactly the bytes [`CatReport::text`] carries, so it guards a later write
//! as a plan's `content_hash` condition does: where the text was part-written,
//! the write is refused once the save completes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::address::VaultAddress;
use crate::document::DocumentPath;
use crate::plan::hash::ContentHash;
use crate::target::ResolutionTarget;

/// What a `cat` request carries.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct CatParams {
    /// The vault to answer from.
    pub vault: VaultAddress,
    /// The document to return whole. A target naming a heading or a block is
    /// refused: `get` reads those.
    pub target: ResolutionTarget,
}

impl CatParams {
    /// A `cat` of the document `target` names in `vault`.
    pub const fn new(vault: VaultAddress, target: ResolutionTarget) -> Self {
        CatParams { vault, target }
    }
}

/// What `cat` answers with: one document's whole source.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[non_exhaustive]
pub struct CatReport {
    /// The document the text is the source of.
    pub path: DocumentPath,
    /// The hash of exactly the bytes `text` carries, in the form a plan's
    /// `content_hash` condition takes.
    pub content_hash: ContentHash,
    /// The file's whole content as UTF-8, unchanged, as it stood when read.
    pub text: String,
}

impl CatReport {
    /// The document at `path`, holding `text`, whose bytes hash to
    /// `content_hash`.
    pub fn new(path: DocumentPath, content_hash: ContentHash, text: impl Into<String>) -> Self {
        CatReport {
            path,
            content_hash,
            text: text.into(),
        }
    }
}

/// Why a document's source was not returned, as `vault/source-refused`
/// carries it.
///
/// On the wire a reason is an object tagged `kind`: `{"kind":"missing"}`.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SourceRefusal {
    /// The schema's `paths.exclude` keeps the place out of the vault.
    Excluded {},
    /// The index holds the document and no file stands at its path any more.
    Missing {},
    /// What stands at the document's path is a symbolic link, lies beneath
    /// one, or is no regular file.
    NotAFile {},
    /// The host may not read the file, or a folder above it.
    PermissionDenied {},
    /// Reading the file failed.
    #[non_exhaustive]
    Unreadable {
        /// What failed, in words, for a person reading a message or a log.
        /// Clients never match on it.
        detail: String,
    },
    /// The file is not UTF-8, so it cannot be carried as text.
    #[non_exhaustive]
    NotUtf8 {
        /// How many bytes from the start of the file are valid UTF-8.
        valid_up_to: u64,
    },
    /// The file is longer than the longest this verb returns.
    #[non_exhaustive]
    TooLarge {
        /// How many bytes the file holds.
        bytes: u64,
        /// The most it may hold.
        limit: u64,
    },
    /// The file was still changing after a short wait, or changed while it
    /// was read, so what it held may be no version of it. Asking again reads
    /// it afresh.
    Changed {},
}

impl SourceRefusal {
    /// The place is excluded from the vault.
    pub const fn excluded() -> Self {
        SourceRefusal::Excluded {}
    }

    /// No file stands at the document's path.
    pub const fn missing() -> Self {
        SourceRefusal::Missing {}
    }

    /// Something other than a regular file stands there.
    pub const fn not_a_file() -> Self {
        SourceRefusal::NotAFile {}
    }

    /// The host may not read it.
    pub const fn permission_denied() -> Self {
        SourceRefusal::PermissionDenied {}
    }

    /// Reading it failed, described by `detail`.
    pub fn unreadable(detail: impl Into<String>) -> Self {
        SourceRefusal::Unreadable {
            detail: detail.into(),
        }
    }

    /// Its bytes stop being UTF-8 after `valid_up_to` of them.
    pub const fn not_utf8(valid_up_to: u64) -> Self {
        SourceRefusal::NotUtf8 { valid_up_to }
    }

    /// It holds `bytes`, over `limit`.
    pub const fn too_large(bytes: u64, limit: u64) -> Self {
        SourceRefusal::TooLarge { bytes, limit }
    }

    /// It would not stand still to be read.
    pub const fn changed() -> Self {
        SourceRefusal::Changed {}
    }
}
