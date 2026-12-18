//! The release manifest, format 1: one canonical text encoding, parsed
//! strictly.
//!
//! The encoding is line-oriented so that the bootstrap verifier can read it
//! with POSIX tools, and canonical so that one manifest has exactly one byte
//! spelling: ASCII, `\n` line ends including the last line, one space between
//! a key and its value, every field present once in a fixed order, and the
//! four archive records in [`Target::ALL`] order. `docs/release.md` is the
//! specification; this module is its reading.

use std::fmt;

use crate::version::Version;

/// The first line's key; its value is the format version.
const HEADER: &str = "norn-release-manifest";

/// The single-valued fields, in their required order.
const FIELDS: [&str; 8] = [
    "product",
    "origin",
    "repository-id",
    "class",
    "version",
    "tag",
    "source",
    "build",
];

/// The repeated field: one record per target.
const ARCHIVE: &str = "archive";

/// A release class. The class a manifest is signed for decides which pinned
/// identity may have signed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Class {
    Stable,
    Nightly,
}

impl Class {
    /// The class as the manifest spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Class::Stable => "stable",
            Class::Nightly => "nightly",
        }
    }

    fn parse(text: &str) -> Option<Class> {
        match text {
            "stable" => Some(Class::Stable),
            "nightly" => Some(Class::Nightly),
            _ => None,
        }
    }
}

impl fmt::Display for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A packaged target. Exactly these four are published, each as
/// `norn-<triple>.tar.xz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    AppleArm64,
    AppleX86_64,
    LinuxMuslX86_64,
    LinuxMuslArm64,
}

impl Target {
    /// Every target, in the order the manifest lists their archives.
    pub const ALL: [Target; 4] = [
        Target::AppleArm64,
        Target::AppleX86_64,
        Target::LinuxMuslX86_64,
        Target::LinuxMuslArm64,
    ];

    /// The Rust target triple.
    pub fn triple(self) -> &'static str {
        match self {
            Target::AppleArm64 => "aarch64-apple-darwin",
            Target::AppleX86_64 => "x86_64-apple-darwin",
            Target::LinuxMuslX86_64 => "x86_64-unknown-linux-musl",
            Target::LinuxMuslArm64 => "aarch64-unknown-linux-musl",
        }
    }

    /// The target a triple names, if it is one of the four.
    pub fn from_triple(triple: &str) -> Option<Target> {
        Target::ALL.into_iter().find(|t| t.triple() == triple)
    }

    /// The archive's file name.
    pub fn archive_name(self) -> String {
        format!("norn-{}.tar.xz", self.triple())
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.triple())
    }
}

/// One archive record: the file a target is published as, its byte length
/// and its SHA-256 digest.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Archive {
    pub target: Target,
    pub name: String,
    pub length: u64,
    pub sha256: [u8; 32],
}

/// A parsed format-1 manifest. Parsing proves the encoding and the fields'
/// internal agreement; it says nothing about who wrote it, which is why the
/// only public way to hold one is inside a [`crate::Verified`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Manifest {
    pub product: String,
    pub origin: String,
    pub repository_id: u64,
    pub class: Class,
    pub version: Version,
    pub tag: String,
    /// The full source commit.
    pub source: String,
    /// The build identity, `<version>+<first 8 hex digits of source>`.
    pub build: String,
    /// One record per target, in [`Target::ALL`] order.
    pub archives: Vec<Archive>,
}

/// Why bytes are not a format-1 manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// The bytes are not ASCII text ending in a line feed, or hold a carriage
    /// return.
    NotCanonicalText,
    /// The first line is not `norn-release-manifest 1`.
    UnknownFormat(String),
    /// A line is not `key value` with one separating space.
    MalformedLine(usize),
    UnknownField(String),
    DuplicateField(String),
    MissingField(&'static str),
    /// Every field is present once, but not in the specified order.
    FieldOrder,
    InvalidValue {
        field: &'static str,
        value: String,
    },
    /// An archive record names no published target's archive.
    UnknownArchive(String),
    /// Two archive records name the same file.
    AmbiguousArchive(String),
    MissingPlatform(Target),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::NotCanonicalText => {
                f.write_str("the manifest is not ASCII text with line-feed line ends")
            }
            ManifestError::UnknownFormat(line) => {
                write!(f, "unknown manifest format {line:?}")
            }
            ManifestError::MalformedLine(n) => write!(f, "line {n} is not `key value`"),
            ManifestError::UnknownField(key) => write!(f, "unknown field {key:?}"),
            ManifestError::DuplicateField(key) => write!(f, "duplicate field {key:?}"),
            ManifestError::MissingField(key) => write!(f, "missing field {key:?}"),
            ManifestError::FieldOrder => f.write_str("fields are not in the specified order"),
            ManifestError::InvalidValue { field, value } => {
                write!(f, "invalid {field} {value:?}")
            }
            ManifestError::UnknownArchive(name) => write!(f, "unknown archive {name:?}"),
            ManifestError::AmbiguousArchive(name) => {
                write!(f, "archive {name:?} is recorded more than once")
            }
            ManifestError::MissingPlatform(target) => {
                write!(f, "no archive is recorded for {target}")
            }
        }
    }
}

impl std::error::Error for ManifestError {}

fn invalid(field: &'static str, value: &str) -> ManifestError {
    ManifestError::InvalidValue {
        field,
        value: value.to_string(),
    }
}

/// A canonical decimal: digits only, no sign, no leading zero.
fn decimal(text: &str) -> Option<u64> {
    let canonical = text == "0" || (!text.is_empty() && !text.starts_with('0'));
    if canonical && text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

fn lower_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256(text: &str) -> Option<[u8; 32]> {
    if !lower_hex(text, 64) {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

fn archive(value: &str) -> Result<Archive, ManifestError> {
    let mut parts = value.split(' ');
    let (Some(name), Some(length), Some(digest), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("archive", value));
    };
    let target = Target::ALL
        .into_iter()
        .find(|t| t.archive_name() == name)
        .ok_or_else(|| ManifestError::UnknownArchive(name.to_string()))?;
    let length = decimal(length)
        .filter(|&n| n > 0)
        .ok_or_else(|| invalid("archive length", length))?;
    let sha256 = sha256(digest).ok_or_else(|| invalid("archive sha256", digest))?;
    Ok(Archive {
        target,
        name: name.to_string(),
        length,
        sha256,
    })
}

impl Manifest {
    /// Parse manifest bytes, refusing every departure from the canonical
    /// encoding. Field values are checked for shape and for agreement with
    /// each other; whether they are the *expected* values is
    /// [`crate::authenticate`]'s judgment.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Manifest, ManifestError> {
        if !bytes.is_ascii() || bytes.contains(&b'\r') || bytes.last() != Some(&b'\n') {
            return Err(ManifestError::NotCanonicalText);
        }
        // ASCII was checked above, so this cannot fail.
        let text = std::str::from_utf8(&bytes[..bytes.len() - 1])
            .map_err(|_| ManifestError::NotCanonicalText)?;
        let mut lines = text.split('\n');
        let header = lines.next().unwrap_or_default();
        if header != format!("{HEADER} {}", crate::FORMAT_VERSION) {
            return Err(ManifestError::UnknownFormat(header.to_string()));
        }

        let mut entries: Vec<(&str, &str)> = Vec::new();
        for (index, line) in lines.enumerate() {
            let number = index + 2;
            let Some((key, value)) = line.split_once(' ') else {
                return Err(ManifestError::MalformedLine(number));
            };
            if key.is_empty() || value.is_empty() || value.starts_with(' ') || value.ends_with(' ')
            {
                return Err(ManifestError::MalformedLine(number));
            }
            if key == HEADER {
                return Err(ManifestError::DuplicateField(key.to_string()));
            }
            if key != ARCHIVE && !FIELDS.contains(&key) {
                return Err(ManifestError::UnknownField(key.to_string()));
            }
            if key != ARCHIVE && entries.iter().any(|(seen, _)| *seen == key) {
                return Err(ManifestError::DuplicateField(key.to_string()));
            }
            if key != ARCHIVE && value.contains(' ') {
                return Err(ManifestError::MalformedLine(number));
            }
            entries.push((key, value));
        }
        for field in FIELDS {
            if !entries.iter().any(|(key, _)| *key == field) {
                return Err(ManifestError::MissingField(field));
            }
        }

        let mut archives: Vec<Archive> = Vec::new();
        for (_, value) in entries.iter().filter(|(key, _)| *key == ARCHIVE) {
            let record = archive(value)?;
            if archives.iter().any(|seen| seen.target == record.target) {
                return Err(ManifestError::AmbiguousArchive(record.name));
            }
            archives.push(record);
        }
        for target in Target::ALL {
            if !archives.iter().any(|record| record.target == target) {
                return Err(ManifestError::MissingPlatform(target));
            }
        }
        let keys: Vec<&str> = entries.iter().map(|(key, _)| *key).collect();
        let canonical: Vec<&str> = FIELDS.iter().copied().chain([ARCHIVE; 4]).collect();
        let targets: Vec<Target> = archives.iter().map(|record| record.target).collect();
        if keys != canonical || targets != Target::ALL {
            return Err(ManifestError::FieldOrder);
        }

        let field = |name: &str| {
            entries
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
                .unwrap_or_default()
        };
        let repository = field("repository-id");
        let repository_id =
            decimal(repository).ok_or_else(|| invalid("repository-id", repository))?;
        let class_text = field("class");
        let class = Class::parse(class_text).ok_or_else(|| invalid("class", class_text))?;
        let version_text = field("version");
        let version = Version::parse(version_text).map_err(|_| invalid("version", version_text))?;
        // A nightly is always a `-nightly.*` prerelease and a stable release
        // never a prerelease, so a version alone cannot pass as the other class.
        let class_fits = match class {
            Class::Stable => !version.is_prerelease(),
            Class::Nightly => version.is_nightly(),
        };
        if !class_fits {
            return Err(invalid("version", version_text));
        }
        let tag = field("tag");
        if tag != format!("v{version}") {
            return Err(invalid("tag", tag));
        }
        let source = field("source");
        if !lower_hex(source, 40) {
            return Err(invalid("source", source));
        }
        let build = field("build");
        if build != format!("{version}+{}", &source[..8]) {
            return Err(invalid("build", build));
        }
        Ok(Manifest {
            product: field("product").to_string(),
            origin: field("origin").to_string(),
            repository_id,
            class,
            version,
            tag: tag.to_string(),
            source: source.to_string(),
            build: build.to_string(),
            archives,
        })
    }

    /// The record for `target`. Every parsed manifest holds one.
    pub fn archive(&self, target: Target) -> &Archive {
        self.archives
            .iter()
            .find(|record| record.target == target)
            .expect("a parsed manifest records every target")
    }
}
