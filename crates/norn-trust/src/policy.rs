//! The trust roots: which public keys may sign a manifest of each class, and
//! which keys are revoked.
//!
//! The production pins below are the only roots a production build knows.
//! They are compiled in, reviewed like code and changed only by a commit, so
//! no release attachment, workflow input or environment setting can name
//! another one. `docs/release.md` describes how the release owner provisions
//! the two identities, supplies these pins, and rotates them through an
//! already-trusted update. The bootstrap verifier pins the same keys in
//! `scripts/release/trust/`, and a test holds the two lists equal.

use ssh_key::{Algorithm, HashAlg, PublicKey};

use crate::manifest::Class;
use crate::verify::Refusal;

/// One pinned public key: an OpenSSH `ssh-ed25519` public key line and its
/// SHA-256 fingerprint as `ssh-keygen -l` prints it (`SHA256:…`).
///
/// The fingerprint is redundant with the key on purpose: the owner supplies
/// both through separate channels, and a pin whose two halves disagree is
/// refused rather than trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin<'a> {
    pub key: &'a str,
    pub fingerprint: &'a str,
}

/// Roots that may sign a stable manifest. Empty until the release owner
/// provisions the stable identity.
pub const STABLE_ROOTS: &[Pin<'static>] = &[];

/// Roots that may sign a nightly manifest. Empty until the release owner
/// provisions the nightly identity.
pub const NIGHTLY_ROOTS: &[Pin<'static>] = &[];

/// Keys that are never trusted again, whichever list still names them.
pub const REVOKED: &[Pin<'static>] = &[];

/// A parsed pin: the key and its checked fingerprint.
#[derive(Clone, Debug)]
pub(crate) struct Root {
    pub(crate) key: PublicKey,
    pub(crate) fingerprint: String,
}

/// The verification policy: the pinned roots of each class and the revoked
/// keys.
///
/// A production policy comes only from [`TrustPolicy::production`]. Building
/// one refuses a malformed pin, a key that is not Ed25519, a fingerprint that
/// does not match its key, and a key pinned for both classes — stable and
/// nightly authority are separate identities by contract, so a shared root
/// would let the automatic nightly signer speak for stable.
#[derive(Clone, Debug)]
pub struct TrustPolicy {
    stable: Vec<Root>,
    nightly: Vec<Root>,
    revoked: Vec<Root>,
}

fn root(pin: &Pin<'_>) -> Result<Root, Refusal> {
    let invalid = |reason: &str| Refusal::InvalidRoot(format!("{}: {reason}", pin.fingerprint));
    let key = PublicKey::from_openssh(pin.key).map_err(|_| invalid("not an OpenSSH public key"))?;
    if key.algorithm() != Algorithm::Ed25519 {
        return Err(invalid("not an Ed25519 key"));
    }
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    if fingerprint != pin.fingerprint {
        return Err(invalid("the fingerprint does not match the key"));
    }
    Ok(Root { key, fingerprint })
}

fn roots(pins: &[Pin<'_>]) -> Result<Vec<Root>, Refusal> {
    pins.iter().map(root).collect()
}

impl TrustPolicy {
    /// The compiled-in production policy.
    pub fn production() -> Result<TrustPolicy, Refusal> {
        TrustPolicy::from_pins(STABLE_ROOTS, NIGHTLY_ROOTS, REVOKED)
    }

    /// A policy over disposable test identities, built by the same rules as
    /// the production one.
    ///
    /// Only the `test-roots` feature compiles this, and only test builds turn
    /// that feature on: `scripts/release/build.py` refuses a release build
    /// whose graph carries it, so a shipped binary has no way to name a root
    /// that is not a production pin.
    #[cfg(feature = "test-roots")]
    pub fn for_tests(
        stable: &[Pin<'_>],
        nightly: &[Pin<'_>],
        revoked: &[Pin<'_>],
    ) -> Result<TrustPolicy, Refusal> {
        TrustPolicy::from_pins(stable, nightly, revoked)
    }

    fn from_pins(
        stable: &[Pin<'_>],
        nightly: &[Pin<'_>],
        revoked: &[Pin<'_>],
    ) -> Result<TrustPolicy, Refusal> {
        let policy = TrustPolicy {
            stable: roots(stable)?,
            nightly: roots(nightly)?,
            revoked: roots(revoked)?,
        };
        if let Some(shared) = policy.stable.iter().find(|s| {
            policy
                .nightly
                .iter()
                .any(|n| n.key.key_data() == s.key.key_data())
        }) {
            return Err(Refusal::SharedRoot(shared.fingerprint.clone()));
        }
        Ok(policy)
    }

    /// The roots pinned for `class`.
    pub(crate) fn roots(&self, class: Class) -> &[Root] {
        match class {
            Class::Stable => &self.stable,
            Class::Nightly => &self.nightly,
        }
    }

    /// Whether `key` is revoked.
    pub(crate) fn is_revoked(&self, key: &ssh_key::public::KeyData) -> bool {
        self.revoked.iter().any(|r| r.key.key_data() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_production_pins_build_a_policy() {
        TrustPolicy::production().expect("the compiled-in pins are well formed and unshared");
    }
}
