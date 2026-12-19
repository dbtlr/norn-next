//! The verification order: signature, then fields, then archive bytes.

use std::fmt;
use std::io::{self, Read};

use sha2::{Digest, Sha256};
use ssh_key::{Algorithm, HashAlg, SshSig};

use crate::manifest::{Archive, Class, Manifest, ManifestError, Target};
use crate::policy::TrustPolicy;
use crate::version::Version;
use crate::{LEGACY_REPOSITORY_ID, NAMESPACE, ORIGIN, PRODUCT, REPOSITORY_ID};

/// What the caller decided before it downloaded anything.
///
/// Every field comes from the caller's own state — the channel preference,
/// the release it selected, the platform it runs on, the version installed
/// now — and never from the download, which is what the manifest is checked
/// against.
#[derive(Clone, Debug)]
pub struct Expectation {
    pub class: Class,
    /// The exact version selected; the manifest's tag must be `v<version>`.
    pub version: Version,
    pub target: Target,
    /// The lowest version the caller accepts. A selected version below it is
    /// an unexpected regression and is refused; a deliberate return to an
    /// older stable release states that older floor itself.
    pub minimum: Option<Version>,
}

/// A release whose manifest signature, fields and archive bytes have all
/// been checked. Holding one is the only licence to extract the archive.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Verified {
    pub manifest: Manifest,
    /// The expected target's archive record, which the bytes matched.
    pub archive: Archive,
    /// The fingerprint of the root that signed the manifest.
    pub signer: String,
}

/// Why a release is not believed. Every refusal is final for that download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A pin is malformed, not Ed25519, or disagrees with its fingerprint.
    InvalidRoot(String),
    /// One key is pinned as both a stable and a nightly root.
    SharedRoot(String),
    /// No root is pinned for the class: the release owner has not provisioned
    /// that production identity.
    MissingProductionRoot(Class),
    /// The signature is not an armored SSHSIG.
    MalformedSignature,
    /// The signature is not Ed25519 over SHA-512 under [`NAMESPACE`].
    SignaturePolicy(String),
    /// The signing key is revoked.
    Revoked(String),
    /// The signing key is a root of the other class.
    WrongClassSigner {
        expected: Class,
        signer: String,
    },
    /// The signing key is not a pinned root.
    UntrustedSigner(String),
    /// The signature does not verify over these manifest bytes.
    BadSignature,
    Manifest(ManifestError),
    WrongProduct(String),
    WrongOrigin(String),
    /// The manifest names the legacy repository.
    LegacyRepository,
    WrongRepository(u64),
    /// The manifest is signed for one class and names the other.
    WrongClass {
        expected: Class,
        found: Class,
    },
    WrongVersion {
        expected: String,
        found: String,
    },
    /// The selected version is older than the caller's floor.
    Regression {
        minimum: String,
        found: String,
    },
    ArchiveLength {
        expected: u64,
        found: u64,
    },
    ArchiveDigest,
    /// The archive could not be read; nothing about it was believed.
    ArchiveRead(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::InvalidRoot(detail) => write!(f, "invalid trust root {detail}"),
            Refusal::SharedRoot(fp) => {
                write!(f, "trust root {fp} is pinned for both stable and nightly")
            }
            Refusal::MissingProductionRoot(class) => write!(
                f,
                "no production trust root is pinned for {class} releases; the release owner \
                 has not provisioned that signing identity"
            ),
            Refusal::MalformedSignature => f.write_str("the signature is not an SSH signature"),
            Refusal::SignaturePolicy(detail) => write!(f, "unacceptable signature: {detail}"),
            Refusal::Revoked(fp) => write!(f, "the signing key {fp} is revoked"),
            Refusal::WrongClassSigner { expected, signer } => {
                write!(f, "{signer} is not a {expected} signer")
            }
            Refusal::UntrustedSigner(fp) => write!(f, "{fp} is not a trusted signer"),
            Refusal::BadSignature => f.write_str("the signature does not match the manifest"),
            Refusal::Manifest(error) => write!(f, "malformed manifest: {error}"),
            Refusal::WrongProduct(product) => write!(f, "the manifest is for {product:?}"),
            Refusal::WrongOrigin(origin) => write!(f, "the manifest names origin {origin:?}"),
            Refusal::LegacyRepository => {
                f.write_str("the manifest names the legacy repository, which is never trusted")
            }
            Refusal::WrongRepository(id) => write!(f, "the manifest names repository {id}"),
            Refusal::WrongClass { expected, found } => {
                write!(f, "expected a {expected} release, the manifest is {found}")
            }
            Refusal::WrongVersion { expected, found } => {
                write!(f, "expected version {expected}, the manifest is {found}")
            }
            Refusal::Regression { minimum, found } => {
                write!(
                    f,
                    "version {found} is older than the accepted minimum {minimum}"
                )
            }
            Refusal::ArchiveLength { expected, found } => {
                write!(
                    f,
                    "the archive is {found} bytes, the manifest records {expected}"
                )
            }
            Refusal::ArchiveDigest => f.write_str("the archive digest does not match"),
            Refusal::ArchiveRead(error) => write!(f, "the archive could not be read: {error}"),
        }
    }
}

impl std::error::Error for Refusal {}

/// Authenticate a downloaded release.
///
/// `manifest` is the exact manifest bytes, `signature` the armored SSHSIG
/// published beside it, and `archive` the expected target's archive. The
/// checks run in the order the release contract fixes, and a later one never
/// runs before an earlier one passes:
///
/// 1. the signature over `manifest`, made by a root `policy` pins for
///    `expected.class`, not revoked, under [`NAMESPACE`];
/// 2. the manifest's encoding and fields against the fixed product, origin
///    and repository and against `expected`;
/// 3. the archive's length and SHA-256 against the expected target's record,
///    reading at most one byte past the recorded length.
pub fn authenticate(
    policy: &TrustPolicy,
    expected: &Expectation,
    manifest: &[u8],
    signature: &[u8],
    archive: impl Read,
) -> Result<Verified, Refusal> {
    let (manifest, signer) = signed_manifest(policy, expected, manifest, signature)?;
    let record = manifest.archive(expected.target).clone();
    check_archive(&record, archive)?;
    Ok(Verified {
        manifest,
        archive: record,
        signer,
    })
}

/// Authenticate a release's manifest alone: steps 1 and 2 of
/// [`authenticate`], the signature over the exact bytes under a root pinned
/// for `expected.class`, then the fields against the fixed identity and
/// `expected`.
///
/// An updater choosing among the releases an origin lists believes each
/// candidate's version through this before it fetches any archive. The
/// manifest it returns grants nothing to extract or run: only
/// [`authenticate`], with the archive bytes, gives a [`Verified`].
pub fn authenticate_manifest(
    policy: &TrustPolicy,
    expected: &Expectation,
    manifest: &[u8],
    signature: &[u8],
) -> Result<Manifest, Refusal> {
    signed_manifest(policy, expected, manifest, signature).map(|(manifest, _)| manifest)
}

fn signed_manifest(
    policy: &TrustPolicy,
    expected: &Expectation,
    manifest: &[u8],
    signature: &[u8],
) -> Result<(Manifest, String), Refusal> {
    let signer = check_signature(policy, expected.class, manifest, signature)?;
    let manifest = Manifest::parse(manifest).map_err(Refusal::Manifest)?;
    check_fields(&manifest, expected)?;
    Ok((manifest, signer))
}

fn check_signature(
    policy: &TrustPolicy,
    class: Class,
    manifest: &[u8],
    signature: &[u8],
) -> Result<String, Refusal> {
    let roots = policy.roots(class);
    if roots.is_empty() {
        return Err(Refusal::MissingProductionRoot(class));
    }
    let signature = SshSig::from_pem(signature).map_err(|_| Refusal::MalformedSignature)?;
    if signature.algorithm() != Algorithm::Ed25519 {
        return Err(Refusal::SignaturePolicy(format!(
            "algorithm {}",
            signature.algorithm()
        )));
    }
    if signature.hash_alg() != HashAlg::Sha512 {
        return Err(Refusal::SignaturePolicy(format!(
            "hash {}",
            signature.hash_alg()
        )));
    }
    if signature.namespace() != NAMESPACE {
        return Err(Refusal::SignaturePolicy(format!(
            "namespace {:?}",
            signature.namespace()
        )));
    }
    let signer = signature.public_key();
    let fingerprint = signer.fingerprint(HashAlg::Sha256).to_string();
    if policy.is_revoked(signer) {
        return Err(Refusal::Revoked(fingerprint));
    }
    let Some(root) = roots.iter().find(|root| root.key.key_data() == signer) else {
        let other = match class {
            Class::Stable => Class::Nightly,
            Class::Nightly => Class::Stable,
        };
        if policy
            .roots(other)
            .iter()
            .any(|root| root.key.key_data() == signer)
        {
            return Err(Refusal::WrongClassSigner {
                expected: class,
                signer: fingerprint,
            });
        }
        return Err(Refusal::UntrustedSigner(fingerprint));
    };
    root.key
        .verify(NAMESPACE, manifest, &signature)
        .map_err(|_| Refusal::BadSignature)?;
    Ok(root.fingerprint.clone())
}

fn check_fields(manifest: &Manifest, expected: &Expectation) -> Result<(), Refusal> {
    if manifest.product != PRODUCT {
        return Err(Refusal::WrongProduct(manifest.product.clone()));
    }
    if manifest.origin != ORIGIN {
        return Err(Refusal::WrongOrigin(manifest.origin.clone()));
    }
    if manifest.repository_id == LEGACY_REPOSITORY_ID {
        return Err(Refusal::LegacyRepository);
    }
    if manifest.repository_id != REPOSITORY_ID {
        return Err(Refusal::WrongRepository(manifest.repository_id));
    }
    if manifest.class != expected.class {
        return Err(Refusal::WrongClass {
            expected: expected.class,
            found: manifest.class,
        });
    }
    if manifest.version != expected.version {
        return Err(Refusal::WrongVersion {
            expected: expected.version.to_string(),
            found: manifest.version.to_string(),
        });
    }
    if let Some(minimum) = &expected.minimum
        && manifest.version < *minimum
    {
        return Err(Refusal::Regression {
            minimum: minimum.to_string(),
            found: manifest.version.to_string(),
        });
    }
    Ok(())
}

fn check_archive(record: &Archive, archive: impl Read) -> Result<(), Refusal> {
    let mut digest = Sha256::new();
    let mut limited = archive.take(record.length.saturating_add(1));
    let mut buffer = [0u8; 64 * 1024];
    let mut length = 0u64;
    loop {
        let read = match limited.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Refusal::ArchiveRead(error.to_string())),
        };
        digest.update(&buffer[..read]);
        length += read as u64;
    }
    if length != record.length {
        return Err(Refusal::ArchiveLength {
            expected: record.length,
            found: length,
        });
    }
    if digest.finalize().as_slice() != record.sha256 {
        return Err(Refusal::ArchiveDigest);
    }
    Ok(())
}
