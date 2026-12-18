#![forbid(unsafe_code)]
//! Release-manifest authentication: the signed manifest format, the pinned
//! trust roots, and the one order in which a downloaded release is believed.
//!
//! A release publishes four archives and one manifest naming them, signed as
//! an OpenSSH signature (SSHSIG) with an Ed25519 key under the fixed
//! namespace [`NAMESPACE`]. [`authenticate`] takes what the caller already
//! decided — the release class, the exact version, the target and the lowest
//! version it will accept, together an [`Expectation`] — and believes the
//! download only in this order:
//!
//! 1. the signature over the exact manifest bytes, under a root the
//!    [`TrustPolicy`] pins for the expected class;
//! 2. the manifest's fields, parsed strictly and compared with the
//!    expectation and the fixed release identity;
//! 3. the archive's byte length and SHA-256 digest.
//!
//! Only then is there a [`Verified`] value, and nothing upstream of it may
//! extract or execute a byte of the archive. A key that arrives with the
//! release confers nothing: the signer is trusted only by being one of the
//! compiled-in roots, and no argument, attachment or environment setting
//! names another one.
//!
//! The manifest format and the policy are specified in `docs/release.md`;
//! `scripts/release/bootstrap-verify.sh` is the independent bootstrap reading
//! of the same format with `ssh-keygen -Y verify`, and this crate's tests hold
//! the two to the same verdict on every fixture.
//!
//! # A dormant carrier
//!
//! Nothing in the shipped binary calls this crate yet, and no workspace crate
//! depends on it. Its consumers are the installer (NORN-681), which must
//! authenticate a package before it writes or runs anything, and
//! `norn self-update` (NORN-682), which must do the same before it replaces an
//! installed executable. Neither exists yet, so the call graph does not reach
//! this crate; it lands first because both consumers, the bootstrap script and
//! the publication workflow must agree on one format and one rejection set.
//! Its tests are its seam until then.
//!
//! # Production roots
//!
//! The release owner provisions the stable and nightly signing identities and
//! supplies their public keys and fingerprints; until then both pin lists in
//! [`policy`] are empty and every production verification refuses with
//! [`Refusal::MissingProductionRoot`]. The `test-roots` feature exposes
//! `TrustPolicy::for_tests` for disposable identities; a release build that
//! turns it on is refused by `scripts/release/build.py`.

mod manifest;
pub mod policy;
mod verify;
mod version;

pub use manifest::{Archive, Class, Manifest, ManifestError, Target};
pub use policy::{Pin, TrustPolicy};
pub use verify::{Expectation, Refusal, Verified, authenticate};
pub use version::{Version, VersionError};

/// The SSHSIG namespace every release manifest is signed under.
///
/// A signature carries its namespace inside the signed data, so a signature
/// the same key made for anything else (a Git commit, a file under the
/// `file` namespace) cannot be replayed as a manifest signature.
pub const NAMESPACE: &str = "norn-release-manifest";

/// The manifest format this crate reads; any other is refused.
pub const FORMAT_VERSION: u32 = 1;

/// The product every manifest must name.
pub const PRODUCT: &str = "norn";

/// The release origin every manifest must name.
pub const ORIGIN: &str = "https://github.com/dbtlr/norn/releases";

/// The immutable GitHub repository ID of the rewrite.
///
/// Pinned apart from the repository's name, which changes when the rewrite
/// takes over the release address; the ID does not.
pub const REPOSITORY_ID: u64 = 1_314_137_500;

/// The immutable repository ID of the legacy line, which occupies the release
/// address until the rewrite takes it over. A manifest naming it is always
/// refused.
pub const LEGACY_REPOSITORY_ID: u64 = 1_242_282_804;
