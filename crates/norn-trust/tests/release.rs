//! The verifier at its seam, beside the bootstrap script, on one fixture set.
//!
//! Every identity here is disposable: an Ed25519 key generated from fresh
//! randomness when the case runs, held only in memory and in the case's
//! scratch tree, and gone when the case ends. No private key is committed.
//!
//! Each case builds a release — manifest bytes, signature, archive — and
//! hands it to both verifiers: [`norn_trust::authenticate`], and
//! `scripts/release/bootstrap-verify.sh` run from a copy of the script beside
//! the case's own `trust/` pins. Both must reach the same verdict. Each
//! verdict is then held to what happens after it: a stand-in installer
//! extracts and runs the archive and replaces a destination **only** on a
//! verified release, and the archive's executable leaves a marker when it
//! runs, so a refused release is shown never to have executed and never to
//! have touched the destination.

// Harness scaffolding: a case writes its release, its pins and its
// destination into a scratch tree it owns, and reads them back.
#![allow(clippy::disallowed_methods)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use norn_testkit::scratch::Scratch;
use norn_trust::policy::{NIGHTLY_ROOTS, REVOKED, STABLE_ROOTS};
use norn_trust::{
    Class, Expectation, ManifestError, NAMESPACE, Pin, Refusal, Target, TrustPolicy, Version,
    authenticate, authenticate_manifest,
};
use sha2::{Digest, Sha256};
use ssh_key::private::Ed25519Keypair;
use ssh_key::{HashAlg, LineEnding, PrivateKey};

const SOURCE: &str = "0123456789abcdef0123456789abcdef01234567";
const TARGET: Target = Target::LinuxMuslX86_64;
const OLD_DESTINATION: &[u8] = b"the installed executable\n";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A disposable signing identity.
struct Identity {
    key: PrivateKey,
    line: String,
    fingerprint: String,
}

impl Identity {
    fn new() -> Identity {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).expect("operating system randomness");
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
        let public = key.public_key();
        Identity {
            line: public.to_openssh().unwrap(),
            fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
            key,
        }
    }

    fn pin(&self) -> Pin<'_> {
        Pin {
            key: &self.line,
            fingerprint: &self.fingerprint,
        }
    }

    fn sign_in(&self, namespace: &str, hash: HashAlg, bytes: &[u8]) -> Vec<u8> {
        let signature = self.key.sign(namespace, hash, bytes).unwrap();
        signature.to_pem(LineEnding::LF).unwrap().into_bytes()
    }

    fn sign(&self, bytes: &[u8]) -> Vec<u8> {
        self.sign_in(NAMESPACE, HashAlg::Sha512, bytes)
    }
}

/// Which identities a case pins, for both verifiers.
#[derive(Default)]
struct Trust<'a> {
    stable: Vec<&'a Identity>,
    nightly: Vec<&'a Identity>,
    revoked: Vec<&'a Identity>,
}

impl Trust<'_> {
    fn policy(&self) -> Result<TrustPolicy, Refusal> {
        fn pins<'a>(ids: &[&'a Identity]) -> Vec<Pin<'a>> {
            ids.iter().map(|id| id.pin()).collect()
        }
        TrustPolicy::for_tests(
            &pins(&self.stable),
            &pins(&self.nightly),
            &pins(&self.revoked),
        )
    }

    /// The bootstrap distribution: the script, and its `trust/` pins.
    fn distribution(&self, dir: &Path) -> PathBuf {
        let trust = dir.join("trust");
        fs::create_dir_all(&trust).unwrap();
        let script = dir.join("bootstrap-verify.sh");
        fs::copy(
            repository().join("scripts/release/bootstrap-verify.sh"),
            &script,
        )
        .unwrap();
        let signers = |class: &str, ids: &[&Identity]| {
            let lines: String = ids
                .iter()
                .map(|id| format!("norn-{class} namespaces=\"{NAMESPACE}\" {}\n", id.line))
                .collect();
            fs::write(trust.join(format!("{class}.allowed_signers")), lines).unwrap();
        };
        signers("stable", &self.stable);
        signers("nightly", &self.nightly);
        let revoked: String = self
            .revoked
            .iter()
            .map(|id| format!("{}\n", id.line))
            .collect();
        fs::write(trust.join("revoked_keys"), revoked).unwrap();
        script
    }
}

/// The manifest's lines, before any case alters them.
struct Release {
    class: Class,
    version: String,
    archives: Vec<(Target, Vec<u8>)>,
}

impl Release {
    fn new(class: Class, version: &str, executable: &[u8]) -> Release {
        let archives = Target::ALL
            .into_iter()
            .map(|target| {
                let bytes = if target == TARGET {
                    executable.to_vec()
                } else {
                    format!("the {target} archive\n").into_bytes()
                };
                (target, bytes)
            })
            .collect();
        Release {
            class,
            version: version.to_string(),
            archives,
        }
    }

    fn archive(&self, target: Target) -> &[u8] {
        &self.archives.iter().find(|(t, _)| *t == target).unwrap().1
    }

    fn manifest(&self) -> String {
        let v = &self.version;
        let mut text = format!(
            "norn-release-manifest 1\nproduct norn\norigin https://github.com/dbtlr/norn/releases\n\
             repository-id 1314137500\nclass {}\nversion {v}\ntag v{v}\nsource {SOURCE}\n\
             build {v}+{}\n",
            self.class,
            &SOURCE[..8],
        );
        for (target, bytes) in &self.archives {
            let digest: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            text.push_str(&format!(
                "archive {} {} {digest}\n",
                target.archive_name(),
                bytes.len()
            ));
        }
        text
    }
}

/// The archive the expected target publishes: a real `tar.xz` whose `norn`
/// leaves a marker at `$NORN_TRUST_MARKER` when it runs.
fn executable_archive(dir: &Path) -> Vec<u8> {
    let content = dir.join("content");
    fs::create_dir_all(&content).unwrap();
    let norn = content.join("norn");
    fs::write(&norn, "#!/bin/sh\necho executed > \"$NORN_TRUST_MARKER\"\n").unwrap();
    fs::set_permissions(&norn, fs::Permissions::from_mode(0o755)).unwrap();
    let archive = dir.join("archive.tar.xz");
    let status = Command::new("tar")
        .arg("-cJf")
        .arg(&archive)
        .arg("-C")
        .arg(&content)
        .arg("norn")
        .status()
        .expect("tar is on PATH");
    assert!(status.success(), "tar -cJf");
    fs::read(&archive).unwrap()
}

/// What a case hands the verifiers.
struct Download {
    expected: Expectation,
    manifest: Vec<u8>,
    signature: Vec<u8>,
    archive: Vec<u8>,
    /// The version the bootstrap is asked for, when it is not the
    /// expectation's: a version the Rust verifier cannot be asked for at all
    /// because it does not parse.
    bootstrap_version: Option<&'static str>,
}

fn expectation(class: Class, version: &str) -> Expectation {
    Expectation {
        class,
        version: Version::parse(version).unwrap(),
        target: TARGET,
        minimum: None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verifier {
    Rust,
    Bootstrap,
}

/// The stand-in installer: verify, then extract, run and replace — the last
/// three only after the verifier said yes.
struct Installer {
    scratch: Scratch,
}

impl Installer {
    fn new() -> Installer {
        let scratch = Scratch::new("norn-trust-install");
        fs::create_dir_all(scratch.join("bin")).unwrap();
        fs::write(scratch.join("bin/norn"), OLD_DESTINATION).unwrap();
        Installer { scratch }
    }

    fn marker(&self) -> PathBuf {
        self.scratch.join("marker")
    }

    fn destination(&self) -> PathBuf {
        self.scratch.join("bin/norn")
    }

    fn verify(&self, verifier: Verifier, trust: &Trust, download: &Download) -> Result<(), String> {
        match verifier {
            Verifier::Rust => {
                let policy = trust.policy().map_err(|e| e.to_string())?;
                authenticate(
                    &policy,
                    &download.expected,
                    &download.manifest,
                    &download.signature,
                    download.archive.as_slice(),
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            }
            Verifier::Bootstrap => {
                let dist = self.scratch.join("dist");
                let script = trust.distribution(&dist);
                bootstrap(&script, &self.scratch.join("download"), download)
            }
        }
    }

    /// Run one verifier and, on success only, extract, execute and replace.
    fn install(
        &self,
        verifier: Verifier,
        trust: &Trust,
        download: &Download,
    ) -> Result<(), String> {
        self.verify(verifier, trust, download)?;
        let staging = self.scratch.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("archive.tar.xz"), &download.archive).unwrap();
        let status = Command::new("tar")
            .arg("-xf")
            .arg("archive.tar.xz")
            .current_dir(&staging)
            .status()
            .unwrap();
        assert!(status.success(), "a verified archive extracts");
        let status = Command::new(staging.join("norn"))
            .env("NORN_TRUST_MARKER", self.marker())
            .status()
            .unwrap();
        assert!(status.success(), "the verified executable runs");
        fs::copy(staging.join("norn"), self.destination()).unwrap();
        Ok(())
    }

    fn assert_untouched(&self, case: &str, verifier: Verifier) {
        assert!(
            !self.marker().exists(),
            "{case} ({verifier:?}): a refused release executed"
        );
        assert!(
            !self.scratch.join("staging").exists(),
            "{case} ({verifier:?}): a refused release was extracted"
        );
        assert_eq!(
            fs::read(self.destination()).unwrap(),
            OLD_DESTINATION,
            "{case} ({verifier:?}): a refused release replaced the destination"
        );
    }
}

/// Run the bootstrap script over a download written to `dir`.
fn bootstrap(script: &Path, dir: &Path, download: &Download) -> Result<(), String> {
    fs::create_dir_all(dir).unwrap();
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    };
    let manifest = file("manifest", &download.manifest);
    let signature = file("manifest.sig", &download.signature);
    let archive = file("archive", &download.archive);
    let output = Command::new("sh")
        .arg(script)
        .args(["--class", download.expected.class.as_str()])
        .args([
            "--version",
            download
                .bootstrap_version
                .unwrap_or(download.expected.version.as_str()),
        ])
        .args(["--target", download.expected.target.triple()])
        .arg("--manifest")
        .arg(&manifest)
        .arg("--signature")
        .arg(&signature)
        .arg("--archive")
        .arg(&archive)
        .output()
        .expect("sh runs the bootstrap verifier");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    match output.status.code() {
        Some(0) => Ok(()),
        Some(2) => Err(stderr),
        other => panic!("bootstrap-verify exited {other:?}, which is neither a verdict: {stderr}"),
    }
}

/// One refusal case: the download, the pins, and the refusal the Rust
/// verifier must give. `bootstrap` is the reason the bootstrap script must
/// give, or `None` only for a check the bootstrap path has no input for (a
/// caller's minimum version).
struct Case<'a> {
    name: &'a str,
    trust: Trust<'a>,
    download: Download,
    refusal: fn(&Refusal) -> bool,
    bootstrap: Option<&'a str>,
}

fn refuses(case: Case) {
    let rust = match case.trust.policy() {
        Err(refusal) => refusal,
        Ok(policy) => authenticate(
            &policy,
            &case.download.expected,
            &case.download.manifest,
            &case.download.signature,
            case.download.archive.as_slice(),
        )
        .map(|_| ())
        .expect_err(case.name),
    };
    assert!(
        (case.refusal)(&rust),
        "{}: unexpected refusal {rust:?}",
        case.name
    );

    let mut verifiers = vec![(Verifier::Rust, None)];
    if let Some(reason) = case.bootstrap {
        verifiers.push((Verifier::Bootstrap, Some(reason)));
    }
    for (verifier, reason) in verifiers {
        let installer = Installer::new();
        let verdict = installer.install(verifier, &case.trust, &case.download);
        let refusal = verdict.expect_err(&format!("{} ({verifier:?}) verified", case.name));
        if let Some(reason) = reason {
            assert!(
                refusal.contains(reason),
                "{}: bootstrap refused for {refusal:?}",
                case.name
            );
        }
        installer.assert_untouched(case.name, verifier);
    }
}

/// The ordinary arrangement: a stable and a nightly identity, a valid stable
/// release, and its download.
struct World {
    stable: Identity,
    nightly: Identity,
    stranger: Identity,
    executable: Vec<u8>,
    _scratch: Scratch,
}

impl World {
    fn new() -> World {
        let scratch = Scratch::new("norn-trust-world");
        World {
            stable: Identity::new(),
            nightly: Identity::new(),
            stranger: Identity::new(),
            executable: executable_archive(scratch.root()),
            _scratch: scratch,
        }
    }

    fn trust(&self) -> Trust<'_> {
        Trust {
            stable: vec![&self.stable],
            nightly: vec![&self.nightly],
            revoked: vec![],
        }
    }

    fn stable_release(&self) -> Release {
        Release::new(Class::Stable, "0.49.0", &self.executable)
    }

    fn nightly_release(&self) -> Release {
        Release::new(
            Class::Nightly,
            "0.50.0-nightly.20261217.1",
            &self.executable,
        )
    }

    /// A stable download whose manifest text `edit` changes before `signer`
    /// signs it, so the change is authentic and only the fields can refuse it.
    fn signed(&self, signer: &Identity, edit: impl Fn(String) -> String) -> Download {
        let release = self.stable_release();
        let manifest = edit(release.manifest()).into_bytes();
        Download {
            expected: expectation(Class::Stable, "0.49.0"),
            signature: signer.sign(&manifest),
            manifest,
            archive: release.archive(TARGET).to_vec(),
            bootstrap_version: None,
        }
    }
}

#[test]
fn a_valid_release_verifies_in_both_verifiers_and_only_then_installs() {
    let world = World::new();
    for (release, signer) in [
        (world.stable_release(), &world.stable),
        (world.nightly_release(), &world.nightly),
        // The largest version part both verifiers accept: u64::MAX.
        (
            Release::new(Class::Stable, "18446744073709551615.0.0", &world.executable),
            &world.stable,
        ),
    ] {
        let manifest = release.manifest().into_bytes();
        let download = Download {
            expected: expectation(release.class, &release.version),
            signature: signer.sign(&manifest),
            manifest,
            archive: release.archive(TARGET).to_vec(),
            bootstrap_version: None,
        };
        let policy = world.trust().policy().unwrap();
        let verified = authenticate(
            &policy,
            &download.expected,
            &download.manifest,
            &download.signature,
            download.archive.as_slice(),
        )
        .unwrap();
        assert_eq!(verified.manifest.class, release.class);
        assert_eq!(verified.manifest.version.as_str(), release.version);
        assert_eq!(
            verified.manifest.build,
            format!("{}+01234567", release.version)
        );
        assert_eq!(verified.archive.target, TARGET);
        assert_eq!(verified.signer, signer.fingerprint);

        for verifier in [Verifier::Rust, Verifier::Bootstrap] {
            let installer = Installer::new();
            installer
                .install(verifier, &world.trust(), &download)
                .unwrap_or_else(|e| panic!("{} ({verifier:?}): {e}", release.class));
            assert!(installer.marker().exists(), "the verified executable ran");
            assert_ne!(fs::read(installer.destination()).unwrap(), OLD_DESTINATION);
        }
    }
}

#[test]
fn a_signature_made_by_ssh_keygen_verifies() {
    let world = World::new();
    let scratch = Scratch::new("norn-trust-keygen");
    let key = scratch.join("signing-key");
    fs::write(
        &key,
        world
            .stable
            .key
            .to_openssh(LineEnding::LF)
            .unwrap()
            .as_bytes(),
    )
    .unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let release = world.stable_release();
    let manifest_path = scratch.join("manifest");
    fs::write(&manifest_path, release.manifest()).unwrap();
    let status = Command::new("ssh-keygen")
        .args(["-q", "-Y", "sign", "-n", NAMESPACE, "-f"])
        .arg(&key)
        .arg(&manifest_path)
        .status()
        .expect("ssh-keygen is on PATH");
    assert!(status.success(), "ssh-keygen -Y sign");
    let download = Download {
        expected: expectation(Class::Stable, "0.49.0"),
        manifest: fs::read(&manifest_path).unwrap(),
        signature: fs::read(scratch.join("manifest.sig")).unwrap(),
        archive: release.archive(TARGET).to_vec(),
        bootstrap_version: None,
    };
    for verifier in [Verifier::Rust, Verifier::Bootstrap] {
        Installer::new()
            .verify(verifier, &world.trust(), &download)
            .unwrap_or_else(|e| panic!("{verifier:?}: {e}"));
    }
}

#[test]
fn identity_mismatches_are_refused_before_execution_and_replacement() {
    let world = World::new();
    let swap = |from: &'static str, to: &'static str| move |text: String| text.replace(from, to);
    let cases = [
        Case {
            name: "wrong product",
            trust: world.trust(),
            download: world.signed(
                &world.stable,
                swap("product norn\n", "product norn-legacy\n"),
            ),
            refusal: |r| matches!(r, Refusal::WrongProduct(_)),
            bootstrap: Some("line 2 is product"),
        },
        Case {
            name: "wrong origin",
            trust: world.trust(),
            download: world.signed(
                &world.stable,
                swap("dbtlr/norn/releases", "dbtlr/norn-next/releases"),
            ),
            refusal: |r| matches!(r, Refusal::WrongOrigin(_)),
            bootstrap: Some("line 3 is origin"),
        },
        Case {
            name: "legacy repository",
            trust: world.trust(),
            download: world.signed(&world.stable, swap("1314137500", "1242282804")),
            refusal: |r| *r == Refusal::LegacyRepository,
            bootstrap: Some("legacy repository"),
        },
        Case {
            name: "wrong repository",
            trust: world.trust(),
            download: world.signed(&world.stable, swap("1314137500", "1314137501")),
            refusal: |r| *r == Refusal::WrongRepository(1_314_137_501),
            bootstrap: Some("wrong repository"),
        },
        Case {
            name: "wrong version",
            trust: world.trust(),
            download: world.signed(&world.stable, swap("0.49.0", "0.49.1")),
            refusal: |r| matches!(r, Refusal::WrongVersion { .. }),
            bootstrap: Some("line 6 is version"),
        },
        Case {
            name: "manifest names the other class",
            trust: world.trust(),
            download: world.signed(&world.stable, |text| {
                text.replace("class stable", "class nightly")
                    .replace("0.49.0", "0.49.0-nightly.20261217.1")
            }),
            refusal: |r| {
                *r == Refusal::WrongClass {
                    expected: Class::Stable,
                    found: Class::Nightly,
                }
            },
            bootstrap: Some("line 5 is class"),
        },
    ];
    for case in cases {
        refuses(case);
    }
}

#[test]
fn a_version_outside_the_release_grammar_or_its_class_is_refused() {
    let world = World::new();
    // The manifest names `version` and its class's own key signs it, and the
    // bootstrap is asked for exactly that version, so only the version's
    // shape can refuse it. The Rust verifier cannot be asked for a version
    // that does not parse; it expects a valid one and refuses the manifest's.
    let download = |class: Class, version: &'static str| {
        let release = Release::new(class, version, &world.executable);
        let manifest = release.manifest().into_bytes();
        let (signer, fallback) = match class {
            Class::Stable => (&world.stable, "0.49.0"),
            Class::Nightly => (&world.nightly, "0.50.0-nightly.20261217.1"),
        };
        let expected = if Version::parse(version).is_ok() {
            version
        } else {
            fallback
        };
        Download {
            expected: expectation(class, expected),
            signature: signer.sign(&manifest),
            manifest,
            archive: release.archive(TARGET).to_vec(),
            bootstrap_version: Some(version),
        }
    };
    let cases = [
        (Class::Nightly, "0.50.0-nightly"),
        (Class::Nightly, "0.50.0-nightly."),
        (Class::Nightly, "0.50.0-nightly.20261217.01"),
        (Class::Nightly, "0.50.0-rc-nightly.1"),
        (Class::Nightly, "0.50.0-nightly.18446744073709551616"),
        (Class::Stable, "0.49.0+meta"),
        (Class::Stable, "01.49.0"),
        (Class::Stable, "0.49"),
        (Class::Stable, "18446744073709551616.0.0"),
    ];
    for (class, version) in cases {
        refuses(Case {
            name: version,
            trust: world.trust(),
            download: download(class, version),
            refusal: |r| {
                matches!(
                    r,
                    Refusal::Manifest(ManifestError::InvalidValue {
                        field: "version",
                        ..
                    })
                )
            },
            bootstrap: Some(match class {
                Class::Stable => "is not a stable release version",
                Class::Nightly => "is not a nightly release version",
            }),
        });
    }
}

#[test]
fn an_unexpected_regression_is_refused() {
    let world = World::new();
    let mut download = world.signed(&world.stable, |text| text);
    download.expected.minimum = Some(Version::parse("0.49.1").unwrap());
    refuses(Case {
        name: "regression below the caller's floor",
        trust: world.trust(),
        download,
        refusal: |r| matches!(r, Refusal::Regression { .. }),
        // The bootstrap installs a first copy; it has no installed floor.
        bootstrap: None,
    });
    // The floor itself is accepted.
    let mut download = world.signed(&world.stable, |text| text);
    download.expected.minimum = Some(Version::parse("0.49.0").unwrap());
    Installer::new()
        .verify(Verifier::Rust, &world.trust(), &download)
        .unwrap();
}

#[test]
fn untrusted_revoked_and_wrong_class_signers_are_refused() {
    let world = World::new();
    let nightly_release = world.nightly_release();
    let nightly_manifest = nightly_release.manifest().into_bytes();
    let stable_manifest = world.stable_release().manifest().into_bytes();
    let cases = [
        Case {
            name: "untrusted bootstrap signer",
            trust: world.trust(),
            download: world.signed(&world.stranger, |text| text),
            refusal: |r| matches!(r, Refusal::UntrustedSigner(_)),
            bootstrap: Some("not a valid stable signature"),
        },
        Case {
            name: "nightly signer for a stable release",
            trust: world.trust(),
            download: world.signed(&world.nightly, |text| text),
            refusal: |r| {
                matches!(
                    r,
                    Refusal::WrongClassSigner {
                        expected: Class::Stable,
                        ..
                    }
                )
            },
            bootstrap: Some("not a valid stable signature"),
        },
        Case {
            name: "stable signer for a nightly release",
            trust: world.trust(),
            download: Download {
                expected: expectation(Class::Nightly, &nightly_release.version),
                signature: world.stable.sign(&nightly_manifest),
                manifest: nightly_manifest.clone(),
                archive: nightly_release.archive(TARGET).to_vec(),
                bootstrap_version: None,
            },
            refusal: |r| {
                matches!(
                    r,
                    Refusal::WrongClassSigner {
                        expected: Class::Nightly,
                        ..
                    }
                )
            },
            bootstrap: Some("not a valid nightly signature"),
        },
        Case {
            name: "revoked root",
            trust: Trust {
                stable: vec![&world.stable],
                nightly: vec![&world.nightly],
                revoked: vec![&world.stable],
            },
            download: world.signed(&world.stable, |text| text),
            refusal: |r| matches!(r, Refusal::Revoked(_)),
            bootstrap: Some("not a valid stable signature"),
        },
        Case {
            name: "missing stable root",
            trust: Trust {
                stable: vec![],
                nightly: vec![&world.nightly],
                revoked: vec![],
            },
            download: world.signed(&world.stable, |text| text),
            refusal: |r| *r == Refusal::MissingProductionRoot(Class::Stable),
            bootstrap: Some("no production trust root"),
        },
        Case {
            name: "shared root",
            trust: Trust {
                stable: vec![&world.stable],
                nightly: vec![&world.nightly, &world.stable],
                revoked: vec![],
            },
            download: world.signed(&world.stable, |text| text),
            refusal: |r| matches!(r, Refusal::SharedRoot(_)),
            bootstrap: Some("both stable and nightly"),
        },
        Case {
            name: "manifest changed after signing",
            trust: world.trust(),
            download: Download {
                expected: expectation(Class::Stable, "0.49.0"),
                signature: world.stable.sign(&stable_manifest),
                manifest: String::from_utf8(stable_manifest.clone())
                    .unwrap()
                    .replace("source 0", "source 1")
                    .into_bytes(),
                archive: world.stable_release().archive(TARGET).to_vec(),
                bootstrap_version: None,
            },
            refusal: |r| *r == Refusal::BadSignature,
            bootstrap: Some("not a valid stable signature"),
        },
        Case {
            name: "signature under another namespace",
            trust: world.trust(),
            download: Download {
                expected: expectation(Class::Stable, "0.49.0"),
                signature: world
                    .stable
                    .sign_in("file", HashAlg::Sha512, &stable_manifest),
                manifest: stable_manifest.clone(),
                archive: world.stable_release().archive(TARGET).to_vec(),
                bootstrap_version: None,
            },
            refusal: |r| matches!(r, Refusal::SignaturePolicy(_)),
            bootstrap: Some("not a valid stable signature"),
        },
        Case {
            // What `ssh-keygen -Y sign -O hashalg=sha256` makes.
            name: "signature over a SHA-256 message hash",
            trust: world.trust(),
            download: Download {
                expected: expectation(Class::Stable, "0.49.0"),
                signature: world
                    .stable
                    .sign_in(NAMESPACE, HashAlg::Sha256, &stable_manifest),
                manifest: stable_manifest.clone(),
                archive: world.stable_release().archive(TARGET).to_vec(),
                bootstrap_version: None,
            },
            refusal: |r| *r == Refusal::SignaturePolicy("hash sha256".to_string()),
            bootstrap: Some("SHA-512"),
        },
        Case {
            name: "no signature",
            trust: world.trust(),
            download: Download {
                expected: expectation(Class::Stable, "0.49.0"),
                signature: b"not a signature\n".to_vec(),
                manifest: stable_manifest.clone(),
                archive: world.stable_release().archive(TARGET).to_vec(),
                bootstrap_version: None,
            },
            refusal: |r| *r == Refusal::MalformedSignature,
            bootstrap: Some("not a valid stable signature"),
        },
    ];
    for case in cases {
        refuses(case);
    }
}

#[test]
fn substituted_or_changed_archives_are_refused() {
    let world = World::new();
    let release = world.stable_release();
    let mut changed = release.archive(TARGET).to_vec();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    let mut longer = release.archive(TARGET).to_vec();
    longer.push(0);
    let cases = [
        (
            "cross-target substitution",
            release.archive(Target::AppleArm64).to_vec(),
        ),
        ("changed archive bytes", changed),
        ("longer archive", longer),
    ];
    for (name, archive) in cases {
        let mut download = world.signed(&world.stable, |text| text);
        download.archive = archive;
        refuses(Case {
            name,
            trust: world.trust(),
            download,
            refusal: |r| matches!(r, Refusal::ArchiveLength { .. } | Refusal::ArchiveDigest),
            bootstrap: Some("the archive"),
        });
    }
    // Same length, other bytes: the digest is what refuses it.
    let mut download = world.signed(&world.stable, |text| text);
    download.archive[0] ^= 1;
    let refusal = authenticate(
        &world.trust().policy().unwrap(),
        &download.expected,
        &download.manifest,
        &download.signature,
        download.archive.as_slice(),
    )
    .unwrap_err();
    assert_eq!(refusal, Refusal::ArchiveDigest);
}

#[test]
fn malformed_manifests_are_refused_even_when_authentically_signed() {
    let world = World::new();
    type Edit = fn(String) -> String;
    type Expect = fn(&ManifestError) -> bool;
    let cases: [(&str, Edit, Expect); 16] = [
        (
            "an unselected archive length beyond 64 bits",
            |t| {
                t.lines()
                    .map(|l| {
                        if l.contains("aarch64-apple-darwin") {
                            let f: Vec<&str> = l.split(' ').collect();
                            format!("{} {} 18446744073709551616 {}\n", f[0], f[1], f[3])
                        } else {
                            format!("{l}\n")
                        }
                    })
                    .collect()
            },
            |e| {
                matches!(
                    e,
                    ManifestError::InvalidValue {
                        field: "archive length",
                        ..
                    }
                )
            },
        ),
        (
            "unknown format",
            |t| t.replacen("manifest 1", "manifest 2", 1),
            |e| matches!(e, ManifestError::UnknownFormat(_)),
        ),
        (
            "a NUL in place of the first line feed",
            |t| t.replacen('\n', "\0", 1),
            |e| matches!(e, ManifestError::UnknownFormat(_)),
        ),
        (
            "carriage returns",
            |t| t.replace('\n', "\r\n"),
            |e| *e == ManifestError::NotCanonicalText,
        ),
        (
            "no final line feed",
            |t| t.trim_end().to_string(),
            |e| *e == ManifestError::NotCanonicalText,
        ),
        (
            "unknown field",
            |t| t.replace("tag ", "channel x\ntag "),
            |e| matches!(e, ManifestError::UnknownField(_)),
        ),
        (
            "duplicate field",
            |t| t.replace("product norn\n", "product norn\nproduct norn\n"),
            |e| matches!(e, ManifestError::DuplicateField(_)),
        ),
        (
            "duplicate header",
            |t| t.replace("product norn\n", "norn-release-manifest 1\nproduct norn\n"),
            |e| matches!(e, ManifestError::DuplicateField(_)),
        ),
        (
            "missing field",
            |t| {
                t.lines()
                    .filter(|l| !l.starts_with("build "))
                    .map(|l| format!("{l}\n"))
                    .collect()
            },
            |e| *e == ManifestError::MissingField("build"),
        ),
        (
            "missing platform",
            |t| {
                t.lines()
                    .filter(|l| !l.contains("aarch64-unknown-linux-musl"))
                    .map(|l| format!("{l}\n"))
                    .collect()
            },
            |e| matches!(e, ManifestError::MissingPlatform(Target::LinuxMuslArm64)),
        ),
        (
            "ambiguous record",
            |t| {
                let record = t
                    .lines()
                    .find(|l| l.contains("x86_64-unknown-linux-musl"))
                    .unwrap()
                    .to_string();
                t.lines()
                    .map(|l| {
                        if l.contains("aarch64-unknown-linux-musl") {
                            format!("{record}\n")
                        } else {
                            format!("{l}\n")
                        }
                    })
                    .collect()
            },
            |e| matches!(e, ManifestError::AmbiguousArchive(_)),
        ),
        (
            "unknown archive",
            |t| {
                t.replace(
                    "norn-aarch64-unknown-linux-musl",
                    "norn-aarch64-unknown-linux-gnu",
                )
            },
            |e| matches!(e, ManifestError::UnknownArchive(_)),
        ),
        (
            "fields out of order",
            |t| {
                t.replace(
                    "class stable\nversion 0.49.0\n",
                    "version 0.49.0\nclass stable\n",
                )
            },
            |e| *e == ManifestError::FieldOrder,
        ),
        (
            "double space",
            |t| t.replace("product norn", "product  norn"),
            |e| matches!(e, ManifestError::MalformedLine(_)),
        ),
        (
            "tag that is not the version",
            |t| t.replace("tag v0.49.0", "tag v0.49.0-retag"),
            |e| matches!(e, ManifestError::InvalidValue { field: "tag", .. }),
        ),
        (
            "build identity of another commit",
            |t| t.replace("+01234567", "+76543210"),
            |e| matches!(e, ManifestError::InvalidValue { field: "build", .. }),
        ),
    ];
    for (name, edit, expected) in cases {
        let download = world.signed(&world.stable, edit);
        let refusal = authenticate(
            &world.trust().policy().unwrap(),
            &download.expected,
            &download.manifest,
            &download.signature,
            download.archive.as_slice(),
        )
        .unwrap_err();
        assert!(
            matches!(&refusal, Refusal::Manifest(error) if expected(error)),
            "{name}: {refusal:?}"
        );
        for verifier in [Verifier::Rust, Verifier::Bootstrap] {
            let installer = Installer::new();
            let refusal = installer
                .install(verifier, &world.trust(), &download)
                .expect_err(&format!("{name} ({verifier:?}) verified"));
            assert!(
                refusal.contains("manifest"),
                "{name} ({verifier:?}): {refusal}"
            );
            installer.assert_untouched(name, verifier);
        }
    }
}

#[test]
fn the_production_policy_refuses_until_the_owner_pins_both_roots() {
    let world = World::new();
    let download = world.signed(&world.stable, |text| text);
    let policy = TrustPolicy::production().unwrap();
    for class in [Class::Stable, Class::Nightly] {
        let mut expected = download.expected.clone();
        expected.class = class;
        let pinned = match class {
            Class::Stable => STABLE_ROOTS,
            Class::Nightly => NIGHTLY_ROOTS,
        };
        if pinned.is_empty() {
            let refusal = authenticate(
                &policy,
                &expected,
                &download.manifest,
                &download.signature,
                download.archive.as_slice(),
            )
            .unwrap_err();
            assert_eq!(refusal, Refusal::MissingProductionRoot(class));
        }
    }
    // The committed bootstrap pins, run in place, refuse the same way: a
    // disposable signer is never a production root.
    let scratch = Scratch::new("norn-trust-production");
    let verdict = bootstrap(
        &repository().join("scripts/release/bootstrap-verify.sh"),
        scratch.root(),
        &download,
    );
    let refusal = verdict.expect_err("a disposable signer is not a production root");
    if STABLE_ROOTS.is_empty() {
        assert!(refusal.contains("no production trust root"), "{refusal}");
    }
}

/// The key blob of each OpenSSH public key line in a pinned file.
fn pinned_blobs(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap();
    let mut blobs: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|l| {
            let fields: Vec<&str> = l.split_whitespace().collect();
            let at = fields
                .iter()
                .position(|f| *f == "ssh-ed25519")
                .expect("an ssh-ed25519 key");
            fields[at + 1].to_string()
        })
        .collect();
    blobs.sort();
    blobs
}

fn compiled_blobs(pins: &[Pin<'_>]) -> Vec<String> {
    let mut blobs: Vec<String> = pins
        .iter()
        .map(|pin| pin.key.split_whitespace().nth(1).unwrap().to_string())
        .collect();
    blobs.sort();
    blobs
}

#[test]
fn the_bootstrap_pins_are_the_compiled_pins() {
    let trust = repository().join("scripts/release/trust");
    assert_eq!(
        pinned_blobs(&trust.join("stable.allowed_signers")),
        compiled_blobs(STABLE_ROOTS)
    );
    assert_eq!(
        pinned_blobs(&trust.join("nightly.allowed_signers")),
        compiled_blobs(NIGHTLY_ROOTS)
    );
    assert_eq!(
        pinned_blobs(&trust.join("revoked_keys")),
        compiled_blobs(REVOKED)
    );
}

#[test]
fn a_pin_must_be_an_ed25519_key_matching_its_fingerprint() {
    let world = World::new();
    let wrong = Pin {
        key: &world.stable.line,
        fingerprint: &world.nightly.fingerprint,
    };
    assert!(matches!(
        TrustPolicy::for_tests(&[wrong], &[], &[]),
        Err(Refusal::InvalidRoot(_))
    ));
    let garbage = Pin {
        key: "ssh-ed25519 not-base64",
        fingerprint: "SHA256:x",
    };
    assert!(matches!(
        TrustPolicy::for_tests(&[], &[garbage], &[]),
        Err(Refusal::InvalidRoot(_))
    ));
}

#[test]
fn the_signature_is_judged_before_the_fields_and_the_fields_before_the_archive() {
    let world = World::new();
    let judge = |download: &Download| {
        authenticate(
            &world.trust().policy().unwrap(),
            &download.expected,
            &download.manifest,
            &download.signature,
            download.archive.as_slice(),
        )
        .unwrap_err()
    };
    // Malformed fields and a changed archive, from an untrusted signer: the
    // signer is what refuses it, so nothing about the bytes was read first.
    let mut download = world.signed(&world.stranger, |t| t.replace("product norn", "product x"));
    download.archive.push(0);
    assert!(matches!(judge(&download), Refusal::UntrustedSigner(_)));
    // The same from the trusted signer: the fields refuse it before the archive.
    let mut download = world.signed(&world.stable, |t| t.replace("product norn", "product x"));
    download.archive.push(0);
    assert!(matches!(judge(&download), Refusal::WrongProduct(_)));
}

/// **A candidate's manifest is believed before its archive is fetched.**
/// An updater choosing among listed releases authenticates each one's
/// signature and fields alone, under the same policy and order; the archive
/// check stays for the one it selects. A wrong class signer, a changed field
/// and a version other than the tag selected are refused exactly as the
/// whole release would be.
#[test]
fn a_manifest_alone_authenticates_under_the_same_policy_and_order() {
    let world = World::new();
    let policy = world.trust().policy().unwrap();
    let release = world.stable_release();
    let manifest = release.manifest().into_bytes();
    let expected = expectation(Class::Stable, "0.49.0");
    let read = authenticate_manifest(&policy, &expected, &manifest, &world.stable.sign(&manifest))
        .unwrap();
    assert_eq!(read.version.as_str(), "0.49.0");
    assert_eq!(
        read.archive(TARGET).length,
        release.archive(TARGET).len() as u64
    );

    let wrong_signer = authenticate_manifest(
        &policy,
        &expected,
        &manifest,
        &world.nightly.sign(&manifest),
    );
    assert!(
        matches!(wrong_signer, Err(Refusal::WrongClassSigner { .. })),
        "{wrong_signer:?}"
    );
    let changed = release.manifest().replace("product norn", "product other");
    let changed = changed.into_bytes();
    let refused = authenticate_manifest(&policy, &expected, &changed, &world.stable.sign(&changed));
    assert!(
        matches!(refused, Err(Refusal::WrongProduct(_))),
        "{refused:?}"
    );
    let other = expectation(Class::Stable, "0.49.1");
    let refused = authenticate_manifest(&policy, &other, &manifest, &world.stable.sign(&manifest));
    assert!(
        matches!(refused, Err(Refusal::WrongVersion { .. })),
        "{refused:?}"
    );
}
