#![forbid(unsafe_code)]
//! The roots inside a vault Norn does not read, and the one answer to whether a
//! path lies in one.
//!
//! Every root is vault-relative and is resolved through the vault root's own
//! [`PathNormalizer`], so membership is decided on normalized identity: the case
//! behavior the root proved decides it, and only whole components match. A walk
//! rooted at a subdirectory therefore excludes the same paths a walk of the
//! whole vault does — the set is a property of the vault, never of where a
//! traversal happens to start.
//!
//! Beside the fixed roots stands the vault's **declared exclusion**: the
//! places the vault's own schema keeps out of the vault. This crate does not
//! read schemas, so the host hands the declaration over as a
//! [`DeclaredExclusion`] and this module asks it about each folder on a path,
//! outermost first. One answer therefore decides a walk, a reach and a plan
//! destination, and a declared place is the same nothing to each of them as a
//! dot-led one.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::path::{CaseSensitivity, NormalizedPath, PathError, PathNormalizer};
use crate::shadow::FALLBACK;

/// The places a vault declares outside itself, as the host reads them off
/// the vault's schema.
///
/// The host owns the grammar; this crate owns where it is asked. It is asked
/// about one place at a time — never about a place's folders, which this
/// crate asks about on their own — so an implementation answers whether the
/// place itself is named.
pub trait DeclaredExclusion: Send + Sync + fmt::Debug {
    /// Whether the vault-relative `path`, `/`-separated in the spelling the
    /// vault holds it at, is a place the vault declares outside itself, under
    /// the case behavior `case` the vault root proved.
    fn names(&self, path: &str, case: CaseSensitivity) -> bool;
}

/// What a vault's walks are told not to read, before it is resolved against
/// the vault root: the host-supplied roots and the vault's declared
/// exclusion, where it declares one.
///
/// [`ExclusionSpec::open`] is the one way to open a vault under both.
#[derive(Clone, Debug, Default)]
pub struct ExclusionSpec {
    hosts: Vec<PathBuf>,
    declared: Option<Arc<dyn DeclaredExclusion>>,
}

impl ExclusionSpec {
    /// The host roots `hosts` and the declared exclusion `declared`.
    pub fn new(hosts: Vec<PathBuf>, declared: Option<Arc<dyn DeclaredExclusion>>) -> Self {
        Self { hosts, declared }
    }

    /// Adds the host root `root`.
    pub fn push_host(&mut self, root: PathBuf) {
        self.hosts.push(root);
    }

    /// The host-supplied roots.
    pub fn hosts(&self) -> &[PathBuf] {
        &self.hosts
    }

    /// The vault's declared exclusion, where it declares one.
    pub fn declared(&self) -> Option<&Arc<dyn DeclaredExclusion>> {
        self.declared.as_ref()
    }

    /// Opens the vault at `root` under these exclusions.
    pub fn open(&self, root: &Path) -> Result<crate::walk::Vault, crate::walk::WalkError> {
        Ok(crate::walk::Vault::open(root, &self.hosts)?.declaring(self.declared.clone()))
    }
}

impl From<Vec<PathBuf>> for ExclusionSpec {
    fn from(hosts: Vec<PathBuf>) -> Self {
        Self::new(hosts, None)
    }
}

/// Why a path lies inside a root Norn does not read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Excluded {
    /// A root supplied by the host.
    Host,
    /// Norn's own `.norn/tmp` fallback subtree. It is dot-led as well, and is
    /// named on its own so Norn's staging stays outside the vault on the
    /// strength of its own rule rather than the parity rule beside it.
    Mechanism,
    /// A file or folder whose name leads with a dot, which Obsidian ignores
    /// and the vault therefore does not hold: `.git`, `.obsidian`, `.trash`,
    /// `.norn` beyond its fallback subtree, or a dotfile anywhere.
    DotLed,
    /// A place the vault's schema declares outside the vault, or a place
    /// beneath one ([`DeclaredExclusion`]).
    Declared,
}

/// A supplied exclusion root with no vault-relative identity.
#[derive(Clone, Debug)]
pub struct ExclusionError {
    /// The root as it was supplied.
    pub path: PathBuf,
    /// Why it names nothing inside the vault.
    pub source: PathError,
}

impl fmt::Display for ExclusionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "cannot normalize exclusion {}: {}",
            self.path.display(),
            self.source
        )
    }
}

impl std::error::Error for ExclusionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// The excluded roots of one vault, resolved against that vault's identity.
#[derive(Clone, Debug)]
pub struct Exclusions {
    hosts: BTreeSet<NormalizedPath>,
    mechanism: NormalizedPath,
    declared: Option<Arc<dyn DeclaredExclusion>>,
    case: CaseSensitivity,
}

impl Exclusions {
    /// Resolves host-supplied roots against `normalizer`, alongside Norn's own
    /// built-in fallback root.
    pub fn new(normalizer: &PathNormalizer, hosts: &[PathBuf]) -> Result<Self, ExclusionError> {
        let hosts = hosts
            .iter()
            .map(|path| {
                normalizer.normalize(path).map_err(|source| ExclusionError {
                    path: path.clone(),
                    source,
                })
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        let mechanism = normalizer
            .normalize(Path::new(FALLBACK))
            .expect("the fixed mechanism root is relative and normalized");
        Ok(Self {
            hosts,
            mechanism,
            declared: None,
            case: normalizer.case_sensitivity(),
        })
    }

    /// These exclusions with `declared` as the vault's declared exclusion,
    /// in place of any it held.
    pub fn declaring(mut self, declared: Option<Arc<dyn DeclaredExclusion>>) -> Self {
        self.declared = declared;
        self
    }

    /// The outermost place at or above `path` the declared exclusion names:
    /// each folder from the vault root down, then `path` itself.
    ///
    /// The cost is one question per segment of `path`, which the walk pays
    /// only where the vault declares an exclusion.
    fn declared_root(&self, path: &NormalizedPath) -> Option<NormalizedPath> {
        let declared = self.declared.as_ref()?;
        path.segment_prefixes()
            .find(|prefix| declared.names(&String::from_utf8_lossy(prefix), self.case))
            .map(|prefix| path.truncated(prefix.len()))
    }

    /// Why `path` is excluded, or `None` when Norn reads it.
    ///
    /// A path under an excluded root is excluded with its root's reason, so the
    /// answer holds for a path a traversal reaches without passing through the
    /// root itself.
    pub fn reason(&self, path: &NormalizedPath) -> Option<Excluded> {
        if self.hosts.iter().any(|root| path.starts_with(root)) {
            Some(Excluded::Host)
        } else if path.starts_with(&self.mechanism) {
            Some(Excluded::Mechanism)
        } else if path.has_dot_led_segment() {
            Some(Excluded::DotLed)
        } else if self.declared_root(path).is_some() {
            Some(Excluded::Declared)
        } else {
            None
        }
    }

    /// The excluded root `path` lies in, with its reason.
    ///
    /// The root is what a consumer converging derived state acts over: every
    /// place beneath it holds the same nothing, so one reading of the root
    /// answers for every path inside it rather than one reading per path. A
    /// supplied root answers first and the fallback subtree next, so a path
    /// beneath either keeps that root though it may also be dot-led. A path
    /// otherwise answers with the outermost of its dot-led and declared
    /// roots, the dot-led one where both are one place.
    pub(crate) fn covering_root(
        &self,
        path: &NormalizedPath,
    ) -> Option<(Cow<'_, NormalizedPath>, Excluded)> {
        if let Some(root) = self.hosts.iter().find(|root| path.starts_with(root)) {
            Some((Cow::Borrowed(root), Excluded::Host))
        } else if path.starts_with(&self.mechanism) {
            Some((Cow::Borrowed(&self.mechanism), Excluded::Mechanism))
        } else {
            let dot_led = path.dot_led_root();
            let declared = self.declared_root(path);
            match (dot_led, declared) {
                (Some(dot), Some(declared))
                    if declared.as_path().as_os_str().len() < dot.as_path().as_os_str().len() =>
                {
                    Some((Cow::Owned(declared), Excluded::Declared))
                }
                (Some(dot), _) => Some((Cow::Owned(dot), Excluded::DotLed)),
                (None, Some(declared)) => Some((Cow::Owned(declared), Excluded::Declared)),
                (None, None) => None,
            }
        }
    }

    /// Whether `path` lies in any excluded root.
    pub fn excludes(&self, path: &NormalizedPath) -> bool {
        self.reason(path).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::CaseSensitivity;

    fn exclusions(sensitivity: CaseSensitivity, hosts: &[&str]) -> (PathNormalizer, Exclusions) {
        let normalizer = PathNormalizer::for_sensitivity(sensitivity);
        let hosts = hosts.iter().map(PathBuf::from).collect::<Vec<_>>();
        let set = Exclusions::new(&normalizer, &hosts).expect("vault-relative roots");
        (normalizer, set)
    }

    #[test]
    fn exclusions_cover_host_mechanism_dot_led_precedence_and_case_behavior() {
        let (paths, excluded) = exclusions(CaseSensitivity::Sensitive, &["staging"]);
        let path = |spelling| paths.normalize(Path::new(spelling)).unwrap();
        let member = |spelling| excluded.reason(&path(spelling));
        let root = |spelling| {
            excluded
                .covering_root(&path(spelling))
                .map(|(r, reason)| (r.as_path().to_path_buf(), reason))
        };

        // Host exclusion covers whole components only.
        assert_eq!(member("staging"), Some(Excluded::Host));
        assert_eq!(member("staging/deep/note.md"), Some(Excluded::Host));
        assert_eq!(member("staging-old/note.md"), None);
        assert_eq!(member("note.md"), None);
        assert!(!excluded.excludes(&path("notes/note.md")));

        // Mechanism root vs dot-led segments and outermost root reporting.
        assert_eq!(member(FALLBACK), Some(Excluded::Mechanism));
        assert_eq!(
            member(".norn/tmp/norn-dev/notes/0f0f0f0f/staged"),
            Some(Excluded::Mechanism)
        );
        assert_eq!(member(".norn"), Some(Excluded::DotLed));
        assert_eq!(member(".norn/notes.md"), Some(Excluded::DotLed));
        assert_eq!(member("folder/.norn/tmp/live.md"), Some(Excluded::DotLed));
        assert_eq!(
            root(".trash/note.md"),
            Some((PathBuf::from(".trash"), Excluded::DotLed))
        );
        assert_eq!(
            root("a/.hidden/b/.deeper/c.md"),
            Some((PathBuf::from("a/.hidden"), Excluded::DotLed))
        );
        assert_eq!(root("notes/v1.2/note.md"), None);

        // Host and mechanism roots take precedence over dot-led segments.
        assert_eq!(
            root("staging/.trash/note.md"),
            Some((PathBuf::from("staging"), Excluded::Host))
        );
        assert_eq!(
            root(".norn/tmp/staged"),
            Some((PathBuf::from(FALLBACK), Excluded::Mechanism))
        );

        // Case sensitivity controls matching of host and mechanism roots.
        for sensitivity in [CaseSensitivity::Sensitive, CaseSensitivity::Insensitive] {
            let (p, ex) = exclusions(sensitivity, &["Staging"]);
            let folded = sensitivity == CaseSensitivity::Insensitive;
            assert_eq!(
                ex.reason(&p.normalize(Path::new("staging/note.md")).unwrap())
                    .is_some(),
                folded
            );
            assert_eq!(
                ex.reason(&p.normalize(Path::new(".NORN/TMP/staged")).unwrap()),
                Some(if folded {
                    Excluded::Mechanism
                } else {
                    Excluded::DotLed
                })
            );
        }
    }

    /// Names the listed spellings exactly, ASCII case folded where the root
    /// folds: the shape of a host's declaration, without its grammar.
    #[derive(Debug)]
    struct Named(&'static [&'static str]);

    impl DeclaredExclusion for Named {
        fn names(&self, path: &str, case: CaseSensitivity) -> bool {
            self.0.iter().any(|name| match case {
                CaseSensitivity::Sensitive => *name == path,
                CaseSensitivity::Insensitive => name.eq_ignore_ascii_case(path),
            })
        }
    }

    #[test]
    fn a_declared_place_excludes_itself_and_beneath_under_the_roots_case() {
        for sensitivity in [CaseSensitivity::Sensitive, CaseSensitivity::Insensitive] {
            let normalizer = PathNormalizer::for_sensitivity(sensitivity);
            let excluded = Exclusions::new(&normalizer, &[PathBuf::from("staging")])
                .unwrap()
                .declaring(Some(Arc::new(Named(&[
                    "archive",
                    "notes/secret.md",
                    "a/.hidden",
                    "staging/x",
                ]))));
            let path = |spelling: &str| normalizer.normalize(Path::new(spelling)).unwrap();
            let root = |spelling: &str| {
                excluded
                    .covering_root(&path(spelling))
                    .map(|(root, reason)| (root.as_path().to_path_buf(), reason))
            };
            let folded = sensitivity == CaseSensitivity::Insensitive;

            // The place itself, and everything beneath it, by whole segments.
            assert_eq!(excluded.reason(&path("archive")), Some(Excluded::Declared));
            assert_eq!(
                root("archive/deep/note.md"),
                Some((PathBuf::from("archive"), Excluded::Declared))
            );
            assert_eq!(excluded.reason(&path("archive-2024/note.md")), None);
            assert_eq!(
                excluded.reason(&path("notes/secret.md")),
                Some(Excluded::Declared)
            );
            assert_eq!(excluded.reason(&path("notes/public.md")), None);
            assert_eq!(excluded.reason(&path("notes")), None);

            // The root's case behavior decides a spelling in another case.
            assert_eq!(excluded.excludes(&path("Archive/note.md")), folded);
            assert_eq!(excluded.excludes(&path("NOTES/Secret.md")), folded);

            // The outermost root answers: a declared folder above a dot-led
            // one, a dot-led folder above a declared one, and a supplied
            // root above both.
            assert_eq!(
                root("archive/.trash/note.md"),
                Some((PathBuf::from("archive"), Excluded::Declared))
            );
            assert_eq!(
                root(".trash/archive/note.md"),
                Some((PathBuf::from(".trash"), Excluded::DotLed))
            );
            assert_eq!(
                root("a/.hidden/note.md"),
                Some((PathBuf::from("a/.hidden"), Excluded::DotLed))
            );
            assert_eq!(
                root("staging/x/note.md"),
                Some((PathBuf::from("staging"), Excluded::Host))
            );

            // No declaration is no declared exclusion.
            let undeclared = excluded.clone().declaring(None);
            assert_eq!(undeclared.reason(&path("archive/note.md")), None);
        }
    }

    #[test]
    fn a_root_with_no_vault_relative_identity_is_refused() {
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Sensitive);
        let error = Exclusions::new(&normalizer, &[PathBuf::from("/absolute")]).unwrap_err();
        assert_eq!(error.source, PathError::Absolute);
        assert_eq!(error.path, Path::new("/absolute"));
    }
}
