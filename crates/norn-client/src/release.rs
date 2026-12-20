//! Finding a release at the origin: the listing, each candidate's signed
//! manifest, and the newest one this binary believes.
//!
//! **Where releases are listed.** The GitHub API lists the rewrite's
//! releases by its immutable repository ID, never by the repository's name,
//! which changes when the rewrite takes over the release address. The
//! listing is unsigned and grants nothing: a candidate counts only once its
//! manifest and signature authenticate under this binary's roots
//! ([`norn_trust::authenticate_manifest`]) for the class and version its tag
//! names, with the fixed product, origin and repository ID. A compromised
//! origin can withhold a newer release, so an update may find nothing new;
//! it can never deliver unsigned bytes, another product's or another
//! repository's.
//!
//! **What is fetched.** The system `curl` does every download, as the system
//! `tar` reads every archive: no HTTP or TLS stack is linked for this, and
//! the signature, not the transport, establishes trust. A shipped build
//! fetches only over HTTPS. Candidates are tried newest first, by the
//! version their tag names, and the first that authenticates ends the
//! search, so an update fetches the listing and one manifest and signature
//! in the usual case, never one per listed release. An older or replayed
//! release is never fetched while a newer one authenticates.
//!
//! **The test source.** A build with the `test-roots` feature, which only
//! test builds turn on and the release driver refuses, reads the listing
//! from the URL `NORN_TEST_RELEASE_SOURCE` names and fetches only `file:`
//! URLs; without it such a build has no release source, so no test reaches
//! the network.

use std::io;
use std::process::Command;

use norn_trust::{Class, Expectation, Manifest, Target, TrustPolicy, Version};
use serde::{Deserialize, Serialize};

use super::install::run;

/// The listing of the rewrite's releases, newest first, by its immutable
/// repository ID. One page of 100 is far more than the newest release of
/// each class needs.
fn production_listing() -> String {
    format!(
        "https://api.github.com/repositories/{}/releases?per_page=100",
        norn_trust::REPOSITORY_ID
    )
}

/// The variable a `test-roots` build reads its release listing's URL from.
#[cfg(feature = "test-roots")]
pub(crate) const TEST_RELEASE_SOURCE: &str = "NORN_TEST_RELEASE_SOURCE";

/// The largest listing read: GitHub's page of 100 releases with their
/// assets is far below it.
const LISTING_LIMIT: u64 = 16 * 1024 * 1024;

/// The largest manifest or signature read; both are a few hundred bytes.
const SMALL_LIMIT: u64 = 64 * 1024;

/// The package check's bound on the compressed download.
const ARCHIVE_MAX_BYTES: u64 = 64 << 20;

/// Check the authenticated record before opening or fetching the archive.
/// Only the selected platform's archive is needed.
pub(crate) fn archive_length(manifest: &Manifest, target: Target) -> io::Result<u64> {
    let length = manifest.archive(target).length;
    if length > ARCHIVE_MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("the archive is {length} bytes, over the {ARCHIVE_MAX_BYTES}-byte limit"),
        ));
    }
    Ok(length)
}

/// The release files this module fetches by name.
pub(crate) const MANIFEST_NAME: &str = "norn-release-manifest";
pub(crate) const SIGNATURE_NAME: &str = "norn-release-manifest.sig";

/// Where releases are listed and which protocols may fetch them.
pub(crate) struct Source {
    listing: String,
    protocols: &'static str,
}

impl Source {
    /// The release source this build uses: the production listing over
    /// HTTPS, or in a `test-roots` build the test source, without which it
    /// has none.
    pub(crate) fn configured() -> Result<Source, String> {
        #[cfg(feature = "test-roots")]
        {
            let _ = production_listing;
            match std::env::var(TEST_RELEASE_SOURCE) {
                Ok(listing) if !listing.is_empty() => Ok(Source {
                    listing,
                    protocols: "=file",
                }),
                _ => Err(format!(
                    "this test build has no release source; {TEST_RELEASE_SOURCE} names its \
                     listing"
                )),
            }
        }
        #[cfg(not(feature = "test-roots"))]
        Ok(Source {
            listing: production_listing(),
            protocols: "=https",
        })
    }

    /// The bytes at `url`, at most `limit` of them, fetched by the system
    /// `curl` under this source's protocols, redirects included. The user's
    /// `.curlrc` is not read (`--disable`, which must come first): a setting
    /// such as `write-out` would add bytes to every manifest. Proxies set in
    /// the environment still apply.
    fn fetch(&self, url: &str, limit: u64) -> io::Result<Vec<u8>> {
        let limit_text = limit.to_string();
        let args = [
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            self.protocols,
            "--proto-redir",
            self.protocols,
            "--max-filesize",
            &limit_text,
            "--max-time",
            "300",
            "--header",
            "Accept: application/vnd.github+json",
            "--",
            url,
        ];
        // curl reports CURLE_FILESIZE_EXCEEDED (63) when it can enforce
        // the limit itself. Older versions need the pipe bound as well.
        let ran = run(Command::new("curl").args(args), &[], limit).map_err(|error| {
            io::Error::new(error.kind(), format!("cannot fetch {url}: {error}"))
        })?;
        if ran.code == Some(63) {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("{url} is larger than {limit} bytes"),
            ));
        }
        if ran.code != Some(0) {
            let said = String::from_utf8_lossy(&ran.stderr).trim().to_owned();
            return Err(io::Error::other(match (ran.code, said.is_empty()) {
                (_, false) => format!("curl could not fetch {url}: {said}"),
                (Some(code), true) => format!("curl could not fetch {url}: it exited {code}"),
                (None, true) => format!("curl could not fetch {url}: a signal stopped it"),
            }));
        }
        Ok(ran.stdout)
    }
}

/// One release as the listing gives it. Every field is unsigned.
#[derive(Deserialize)]
struct Listed {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// A listed release whose tag names a release version of a known class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub(crate) tag: String,
    pub(crate) version: Version,
    pub(crate) class: Class,
    /// Each asset's download URL, by name.
    assets: Vec<(String, String)>,
}

impl Candidate {
    fn asset(&self, name: &str) -> Option<&str> {
        self.assets
            .iter()
            .find(|(asset, _)| asset == name)
            .map(|(_, url)| url.as_str())
    }
}

/// A listed release that was not taken, and why.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Ignored {
    pub(crate) tag: String,
    pub(crate) reason: String,
}

/// What one search fetched: the releases listed, the candidates whose
/// manifests were fetched, and those not taken.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct Search {
    pub(crate) listed: u64,
    pub(crate) manifests_fetched: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) ignored: Vec<Ignored>,
}

/// The newest release found for a preference, its manifest authenticated.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub(crate) manifest_bytes: Vec<u8>,
    pub(crate) signature: Vec<u8>,
    pub(crate) manifest: Manifest,
    archive_url: String,
}

impl Found {
    pub(crate) fn version(&self) -> &Version {
        &self.manifest.version
    }

    pub(crate) fn class(&self) -> Class {
        self.manifest.class
    }

    /// Fetch only within the package and signed limits. The bytes still
    /// need the length and digest checks in [`norn_trust::authenticate`].
    pub(crate) fn archive(&self, source: &Source, target: Target) -> io::Result<Vec<u8>> {
        source.fetch(&self.archive_url, archive_length(&self.manifest, target)?)
    }
}

/// The listing's releases that name a release version of a known class,
/// newest first, by the version their tag names. Drafts, tags that are not
/// `v<version>`, and prereleases other than nightlies are left out and
/// counted as ignored.
fn candidates(listing: &[u8]) -> Result<(Vec<Candidate>, Search), String> {
    let listed: Vec<Listed> = serde_json::from_slice(listing)
        .map_err(|error| format!("the release listing is not a list of releases: {error}"))?;
    let mut search = Search {
        listed: listed.len() as u64,
        ..Search::default()
    };
    let mut found: Vec<Candidate> = Vec::new();
    for release in listed {
        let ignore = |reason: &str| Ignored {
            tag: release.tag_name.clone(),
            reason: reason.to_owned(),
        };
        if release.draft {
            search.ignored.push(ignore("a draft"));
            continue;
        }
        let Some(version) = release
            .tag_name
            .strip_prefix('v')
            .and_then(|text| Version::parse(text).ok())
        else {
            search
                .ignored
                .push(ignore("the tag names no release version"));
            continue;
        };
        let class = if version.is_nightly() {
            Class::Nightly
        } else if version.is_prerelease() {
            search
                .ignored
                .push(ignore("a prerelease that is not a nightly"));
            continue;
        } else {
            Class::Stable
        };
        if found.iter().any(|known| known.version == version) {
            search.ignored.push(ignore("listed twice"));
            continue;
        }
        found.push(Candidate {
            tag: release.tag_name,
            version,
            class,
            assets: release
                .assets
                .into_iter()
                .map(|asset| (asset.name, asset.browser_download_url))
                .collect(),
        });
    }
    found.sort_by(|a, b| b.version.cmp(&a.version));
    Ok((found, search))
}

/// The newest listed release of a class `accept` takes whose manifest
/// authenticates for `target`, with what the search fetched. A candidate
/// whose files are missing or whose manifest does not authenticate is
/// ignored with its reason, and the search goes on to the next older one.
/// Fails only when the listing cannot be fetched or read.
pub(crate) fn newest(
    policy: &TrustPolicy,
    source: &Source,
    target: Target,
    accept: impl Fn(Class) -> bool,
) -> Result<(Option<Found>, Search), String> {
    let listing = source
        .fetch(&source.listing, LISTING_LIMIT)
        .map_err(|error| error.to_string())?;
    let (candidates, mut search) = candidates(&listing)?;
    for candidate in candidates {
        if !accept(candidate.class) {
            continue;
        }
        let ignore = |reason: String| Ignored {
            tag: candidate.tag.clone(),
            reason,
        };
        let archive_name = target.archive_name();
        let (Some(manifest_url), Some(signature_url), Some(archive_url)) = (
            candidate.asset(MANIFEST_NAME),
            candidate.asset(SIGNATURE_NAME),
            candidate.asset(&archive_name),
        ) else {
            search.ignored.push(ignore(format!(
                "it does not publish {MANIFEST_NAME}, {SIGNATURE_NAME} and {archive_name}"
            )));
            continue;
        };
        search.manifests_fetched += 1;
        let fetched = source
            .fetch(manifest_url, SMALL_LIMIT)
            .and_then(|manifest| Ok((manifest, source.fetch(signature_url, SMALL_LIMIT)?)));
        let (manifest_bytes, signature) = match fetched {
            Ok(files) => files,
            Err(error) => {
                search.ignored.push(ignore(error.to_string()));
                continue;
            }
        };
        let expectation = Expectation {
            class: candidate.class,
            version: candidate.version.clone(),
            target,
            minimum: None,
        };
        match norn_trust::authenticate_manifest(policy, &expectation, &manifest_bytes, &signature) {
            Ok(manifest) => {
                return Ok((
                    Some(Found {
                        manifest_bytes,
                        signature,
                        manifest,
                        archive_url: archive_url.to_owned(),
                    }),
                    search,
                ));
            }
            Err(refusal) => search
                .ignored
                .push(ignore(format!("not authenticated: {refusal}"))),
        }
    }
    Ok((None, search))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(tags: &[&str]) -> Vec<u8> {
        let releases: Vec<serde_json::Value> = tags
            .iter()
            .map(|tag| serde_json::json!({ "tag_name": tag, "assets": [] }))
            .collect();
        serde_json::to_vec(&releases).unwrap()
    }

    /// Candidates come newest first by semantic version, whatever order the
    /// listing gives; a final release outranks its nightlies; drafts, other
    /// prereleases, unversioned tags and a version listed twice are ignored.
    #[test]
    fn candidates_are_ordered_by_version_and_unknown_tags_are_ignored() {
        let mut text = listing(&[
            "v0.51.0-nightly.20261217.2",
            "v0.50.0",
            "v0.51.0-nightly.20261217.10",
            "v0.51.0",
            "v0.52.0-rc.1",
            "nightly",
            "v0.50.0",
        ]);
        let draft = br#"{"tag_name":"v9.0.0","draft":true}"#;
        text.pop();
        text.push(b',');
        text.extend_from_slice(draft);
        text.push(b']');
        let (found, search) = candidates(&text).unwrap();
        let order: Vec<(&str, Class)> = found
            .iter()
            .map(|candidate| (candidate.tag.as_str(), candidate.class))
            .collect();
        assert_eq!(
            order,
            [
                ("v0.51.0", Class::Stable),
                ("v0.51.0-nightly.20261217.10", Class::Nightly),
                ("v0.51.0-nightly.20261217.2", Class::Nightly),
                ("v0.50.0", Class::Stable),
            ]
        );
        assert_eq!(search.listed, 8);
        let ignored: Vec<&str> = search.ignored.iter().map(|i| i.tag.as_str()).collect();
        assert_eq!(ignored, ["v0.52.0-rc.1", "nightly", "v0.50.0", "v9.0.0"]);
        assert!(candidates(b"{\"message\": \"Not Found\"}").is_err());
    }
}
