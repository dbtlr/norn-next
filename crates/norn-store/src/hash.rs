//! The sub-fingerprints a document row carries beside its content hash.
//!
//! A content hash answers whether the *document* changed. A change-feed consumer
//! derives from one part of it — the body, or the frontmatter projection — and
//! needs to know whether **that** part changed, so the row states each part
//! separately and the consumer triages before it fetches anything.
//!
//! One function computes all of them, from the value that is being stored,
//! inside the write that stores it. Two spellings of "the hash of this column"
//! is two answers a bad write could make disagree, and a hash taken anywhere but
//! at the write is a value the row it describes can move out from under.
//!
//! **The same value class as `documents.content_hash`**: SHA-256, spelled as 64
//! lowercase hex digits, which is the form the filesystem seam hands over. So a
//! consumer comparing a body hash against a content hash compares two hashes of
//! bytes rather than meeting a type error dressed as an answer. The two are
//! equal where the body is the whole document — one carrying no frontmatter
//! block — and that costs nothing, because the two values answer
//! different questions and neither is read as the other.
//!
//! **A finding's offending value is hashed at its write too**, for the same
//! reason: the head a finding keeps of its value names the whole value by its
//! hash, and that hash is taken here over the text the write is handed, never
//! carried in beside it.

use std::fmt::Write as _;

use norn_wire::{ContentHash, ValueHead};
use sha2::{Digest, Sha256};

/// The head a finding keeps of the offending value `full`: its first
/// [`norn_wire::VALUE_HEAD_BYTES`] cut at a character boundary, its length,
/// and the SHA-256 of the whole of it.
///
/// **The one head construction.** The finding write takes its head here, and
/// so does the write gate for a violation it refuses or lists, so a value's
/// head on a refusal and on the finding a forced write files are one.
pub fn value_head(full: &str) -> ValueHead {
    ValueHead::of(
        full,
        ContentHash::from_sha256(Sha256::digest(full.as_bytes()).into()),
    )
}

/// The fingerprint of the parts of a request that choose its rows, which a
/// cursor records so that a continuation sending other parts is told from one
/// repeating them. It costs the request's own size and reads nothing.
///
/// Parts are spelled as the request holds them, so the same filters in another
/// order are another selection.
pub fn selection_digest(selection: &impl serde::Serialize) -> String {
    sub_fingerprint(&serde_json::to_string(selection).expect("a typed selection serializes"))
}

/// The hash of one stored text value.
pub(crate) fn sub_fingerprint(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("a string");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::sub_fingerprint;

    /// The value class the column holds: 64 lowercase hex digits, one value per
    /// input, and the same value every time for one input.
    #[test]
    fn a_sub_fingerprint_is_sixty_four_lowercase_hex_digits() {
        let hashed = sub_fingerprint("a body\n");
        assert_eq!(hashed.len(), 64, "`{hashed}` is not 64 digits");
        assert!(
            hashed
                .chars()
                .all(|digit| digit.is_ascii_digit() || ('a'..='f').contains(&digit)),
            "`{hashed}` is not lowercase hex"
        );
        assert_eq!(
            hashed,
            sub_fingerprint("a body\n"),
            "it is not deterministic"
        );
        assert_ne!(hashed, sub_fingerprint("another body\n"));
        assert_ne!(
            sub_fingerprint(""),
            sub_fingerprint(" "),
            "an empty value hashes to a value of its own"
        );
    }
}
