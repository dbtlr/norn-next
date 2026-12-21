#![forbid(unsafe_code)]
//! Vault-relative path identity, normalized once at the filesystem boundary.
//!
//! A [`PathNormalizer`] belongs to one vault root. It keeps the spelling found
//! in the directory tree for display and access, while producing an opaque key
//! for comparisons. The key folds ASCII case only when an existing directory
//! entry proves that the root treats alternate case spellings as the same
//! entry. No platform-name or mount-type guess is made.
//!
//! An absolute path is spelled once too. [`canonical_spelling`] is the one
//! spelling two absolute paths are compared in — the entry the filesystem
//! resolves each to, links taken, and the rest as spelled — so a consumer
//! asking whether one path lies beneath another resolves neither its own way.
//! The watcher is the one other resolution: it anchors a vault root, the
//! parent of each link its registration is spelled through and the parent of
//! its schema source in the filesystem's strict resolution, because a path the
//! filesystem cannot resolve there is a refusal rather than a spelling.
//!
//! # Where case is folded, and what "case-insensitive" means
//!
//! **This module owns the fold that every case-insensitive path comparison in
//! the workspace is held to.** It is the rule's home, not a function every
//! comparison calls: `norn-store` depends on nothing in this crate and orders
//! its pages under SQLite's `NOCASE` collation, which is a *second
//! implementation of the same rule* rather than a derivation of this one. Two
//! implementations held to one written contract is what that is, so each side
//! is pinned by a test against the contract — ASCII lowercase, then bytes —
//! and widening one without the other fails.
//!
//! What no implementation does is rewrite a path's spelling. The spelling a
//! vault's tree carries is the spelling that is stored, reported and written
//! back; folding produces a comparison key beside it, never a replacement for
//! it.
//!
//! **"Case-insensitive" means ASCII case, and only ASCII case.** `A`–`Z` fold
//! onto `a`–`z`; every other byte compares as itself. Unix path names are byte
//! strings, not necessarily UTF-8, so preserving non-ASCII bytes avoids
//! inventing a lossy Unicode policy while still covering the case behavior
//! Norn promises.
//!
//! **A volume's wider fold is outside the contract.** Some roots resolve more
//! than ASCII case to one entry — Unicode case, and on APFS the NFC and NFD
//! spellings of one name — and each such volume folds by its own table, which
//! no fold shipped here matches and which the one-entry proof below cannot
//! prove. So this module folds nothing beyond ASCII on any root, and on such a
//! root a document's identity is **the spelling the tree lists**: `café.md`
//! and `CAFÉ.md` are one entry to the volume, and the one the directory renders
//! is the document. A walk reads only the spelling the parent directory lists,
//! even where the volume answers a stat for another spelling. Filesystem
//! identity, collation and query path globs share this ASCII fold. Link
//! resolution independently compares NFC under Unicode default lowercasing
//! on every root, including ambiguity-ignore globs.
//!
//! **Whether the fold is applied at all is proven, not assumed.** The key
//! folds only where an existing directory entry demonstrates that the root
//! treats alternate case spellings as the same entry — see [`CaseSensitivity`]
//! — and no platform-name or mount-type guess is made.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::mem;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use crate::identity::identity_of;

/// The case behavior established for a vault root.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseSensitivity {
    /// Alternate ASCII case names may identify distinct directory entries.
    Sensitive,
    /// Alternate ASCII case names resolve to the same directory entry.
    Insensitive,
}

impl CaseSensitivity {
    /// Compare two UTF-8 vault-relative spellings with this root's proven
    /// lookup semantics: the fold, then the bytes to break a fold's ties.
    ///
    /// The fold is `fold_onto`'s, the same one every comparison key in this
    /// module is built by. Spelling it again here is how the ordering and the
    /// keys drift apart, so this builds the keys rather than re-deriving them.
    pub fn compare(self, left: &str, right: &str) -> Ordering {
        let mut folded = (Vec::new(), Vec::new());
        fold_onto(self, &mut folded.0, left.as_bytes());
        fold_onto(self, &mut folded.1, right.as_bytes());
        folded
            .0
            .cmp(&folded.1)
            .then_with(|| left.as_bytes().cmp(right.as_bytes()))
    }
}

/// Why a root-scoped normalizer could not be constructed.
#[derive(Debug)]
pub enum NormalizerError {
    /// The supplied root could not be enumerated.
    ReadRoot { root: PathBuf, source: io::Error },
    /// Existing entries provided no safe, case-bearing probe.
    Indeterminate { root: PathBuf },
}

impl fmt::Display for NormalizerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadRoot { root, source } => {
                write!(
                    formatter,
                    "cannot inspect vault root {}: {source}",
                    root.display()
                )
            }
            Self::Indeterminate { root } => write!(
                formatter,
                "cannot determine case sensitivity from entries in vault root {}",
                root.display()
            ),
        }
    }
}

impl std::error::Error for NormalizerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReadRoot { source, .. } => Some(source),
            Self::Indeterminate { .. } => None,
        }
    }
}

/// Why a path has no vault-relative identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PathError {
    /// The vault root itself is not a document identity.
    Empty,
    /// Absolute paths and platform prefixes are outside the vault-relative API.
    Absolute,
    /// A parent component could escape the vault root.
    ParentTraversal,
}

impl fmt::Display for PathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Empty => "a vault-relative path cannot be empty",
            Self::Absolute => "an absolute path has no vault-relative identity",
            Self::ParentTraversal => "a vault-relative path cannot contain `..`",
        })
    }
}

impl std::error::Error for PathError {}

/// The one root-scoped producer of normalized path identities.
#[derive(Clone, Debug)]
pub struct PathNormalizer {
    sensitivity: CaseSensitivity,
}

impl PathNormalizer {
    /// Builds a normalizer after positively determining the root's case behavior.
    ///
    /// Detection is read-only. The root's own entry in its parent is tried
    /// first, so an empty vault can still carry evidence. Existing children are
    /// fallback probes. A same-identity alternate lookup proves insensitivity
    /// only when the alternate spelling is not itself present as a directory
    /// entry; this prevents hardlink aliases from masquerading as insensitive
    /// lookup. A missing alternate spelling or a different identity proves
    /// sensitivity. If no entry can supply safe evidence, construction refuses.
    ///
    /// The root's own entries are read once for the whole call: the walk over
    /// them and the hardlink question every candidate among them asks are
    /// served by `DirNames` from one scan, so a wide root full of alternate
    /// spellings costs one listing rather than one per candidate. The probe
    /// against the root's entry in its parent asks the parent one question per
    /// call, so that one streams through `listing_holds` and keeps nothing.
    pub fn detect(root: &Path) -> Result<Self, NormalizerError> {
        if let (Some(parent), Some(name)) = (root.parent(), root.file_name())
            && same_device(root, parent)
            && let Some(sensitivity) =
                probe_case_behavior(parent, name, |alternate| listing_holds(parent, alternate))
        {
            return Ok(Self { sensitivity });
        }

        let mut entries = DirNames::opened(root).map_err(|source| NormalizerError::ReadRoot {
            root: root.to_owned(),
            source,
        })?;

        while let Some(name) = entries.next_name() {
            let name = name.map_err(|source| NormalizerError::ReadRoot {
                root: root.to_owned(),
                source,
            })?;
            if alternate_ascii_case(&name).is_none() {
                continue;
            }
            if let Some(sensitivity) =
                probe_case_behavior(root, &name, |alternate| Some(entries.contains(alternate)))
            {
                return Ok(Self { sensitivity });
            }
        }

        Err(NormalizerError::Indeterminate {
            root: root.to_owned(),
        })
    }

    /// Returns the case behavior proven when this normalizer was constructed.
    pub fn case_sensitivity(&self) -> CaseSensitivity {
        self.sensitivity
    }

    /// Whether `name` is one of Norn's shadow basenames on this root.
    ///
    /// Shadow-ness is a question about identity, so it is answered the way
    /// every other identity question on this root is: under the case behavior
    /// the root proved. A root that resolves two spellings to one entry holds
    /// one name there, and the walk refuses it whichever spelling reaches it.
    pub(crate) fn names_a_shadow(&self, name: &OsStr) -> bool {
        crate::shadow::is_shadow_name_under(self.sensitivity, name)
    }

    /// A normalizer under a case behavior a test states outright, so identity
    /// rules are judged on both behaviors from any host.
    ///
    /// **Tests only.** A behavior nobody proved for a root names no identity
    /// on it, so a shipped build has no way to state one: a caller deciding
    /// names against a real root takes [`Vault::normalizer`](crate::Vault::normalizer)
    /// or [`detect`](Self::detect). This crate's own tests reach it under
    /// `cfg(test)`, and another crate's tests and harness-reachable surface
    /// through the `test-support` feature: a dev-dependency on this crate
    /// turns it on, and so does `norn-host`'s `induced-failure` feature.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_sensitivity(sensitivity: CaseSensitivity) -> Self {
        Self { sensitivity }
    }

    /// Normalizes a path while retaining its actual access/display spelling.
    pub fn normalize(&self, path: &Path) -> Result<NormalizedPath, PathError> {
        let mut access = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(part) => access.push(part),
                Component::CurDir => {}
                Component::ParentDir => return Err(PathError::ParentTraversal),
                Component::RootDir | Component::Prefix(_) => return Err(PathError::Absolute),
            }
        }
        if access.as_os_str().is_empty() {
            return Err(PathError::Empty);
        }

        let mut key = Vec::new();
        fold_onto(self.sensitivity, &mut key, access.as_os_str().as_bytes());
        Ok(NormalizedPath {
            access,
            key: OsString::from_vec(key),
        })
    }
}

/// The comparison keys of one directory's children, taken a name at a time.
///
/// The key this hands back for `name` is the key [`PathNormalizer::normalize`]
/// produces for the same child path, and
/// `a_child_key_is_the_key_normalization_produces` holds the two together. It
/// exists because a caller enumerating a directory asks for far more keys than
/// it keeps paths: the parent's own bytes are folded once here and only the
/// child's are rewritten after them, so a name the caller discards costs one
/// fold into a buffer it already owns rather than a [`NormalizedPath`].
pub(crate) struct ChildKeys {
    sensitivity: CaseSensitivity,
    /// The parent's key, a separator where the parent is not the root, and
    /// whichever child name was asked for last.
    key: Vec<u8>,
    /// How much of `key` is the parent's and stays across names.
    parent: usize,
}

impl ChildKeys {
    /// Keys under `parent`, a normalized vault-relative directory spelling —
    /// empty for the vault root, whose children are named by one component.
    pub(crate) fn under(normalizer: &PathNormalizer, parent: &Path) -> ChildKeys {
        let sensitivity = normalizer.sensitivity;
        let mut key = Vec::new();
        fold_onto(sensitivity, &mut key, parent.as_os_str().as_bytes());
        if !key.is_empty() {
            key.push(b'/');
        }
        ChildKeys {
            sensitivity,
            parent: key.len(),
            key,
        }
    }

    /// The comparison key of this directory's child `name`.
    ///
    /// The returned slice is the buffer this holds, so it stands until the next
    /// name is asked for.
    pub(crate) fn of(&mut self, name: &[u8]) -> &[u8] {
        self.key.truncate(self.parent);
        fold_onto(self.sensitivity, &mut self.key, name);
        &self.key
    }
}

/// A vault-relative path with separate access spelling and comparison identity.
#[derive(Clone, Debug)]
pub struct NormalizedPath {
    access: PathBuf,
    key: OsString,
}

impl NormalizedPath {
    /// The normalized relative spelling to use for display and filesystem access.
    pub fn as_path(&self) -> &Path {
        &self.access
    }

    /// The opaque root-scoped comparison and sort key.
    pub(crate) fn comparison_key(&self) -> &OsStr {
        &self.key
    }

    /// Whether this path is `root` itself or lies beneath it.
    ///
    /// Containment is answered on the comparison key, so a root's case behavior
    /// decides it exactly as it decides equality, and only whole components
    /// match: `notes-archive` lies beneath `notes` no more than a sibling does.
    ///
    /// In-crate: [`Exclusions`](crate::Exclusions) and
    /// [`SkipFact::covers`](crate::SkipFact::covers) are the exported ways to
    /// ask what a root contains — one for the roots Norn does not read, one for
    /// the root a walk states a notation at — so a host reads containment off a
    /// root this crate handed it rather than spelling its own answer out of
    /// this primitive.
    ///
    /// A test asking whether a *reported* root reaches a path is asking a
    /// different question — both sides are values one harness run collected,
    /// with no volume behind them — and it is answered outside this crate, by
    /// `norn_testkit::invalidation::at_or_above`. Neither answer is the other's
    /// substitute: this one carries the vault's proven case behavior, that one
    /// carries none.
    pub(crate) fn starts_with(&self, root: &Self) -> bool {
        let (path, prefix) = (self.key.as_bytes(), root.key.as_bytes());
        path.starts_with(prefix) && matches!(path.get(prefix.len()), None | Some(b'/'))
    }

    /// The length, in bytes, of this path's prefix that ends with its
    /// outermost dot-led segment, or `None` when no segment leads with a dot.
    ///
    /// Folding maps each byte to one byte and leaves `.` and `/` alone, so the
    /// same length cuts the access spelling and the comparison key at the
    /// same segment boundary.
    fn dot_led_prefix_len(&self) -> Option<usize> {
        let path = self.access.as_os_str().as_bytes();
        let mut start = 0;
        for segment in path.split(|byte| *byte == b'/') {
            if segment.first() == Some(&b'.') {
                return Some(start + segment.len());
            }
            start += segment.len() + 1;
        }
        None
    }

    /// Whether any segment of this path leads with a dot.
    pub(crate) fn has_dot_led_segment(&self) -> bool {
        self.dot_led_prefix_len().is_some()
    }

    /// The ancestor of this path, or the path itself, that ends with its
    /// outermost dot-led segment: the root every dot-led path beneath it
    /// shares.
    pub(crate) fn dot_led_root(&self) -> Option<Self> {
        Some(self.truncated(self.dot_led_prefix_len()?))
    }

    /// This path's spelling cut at each segment boundary, outermost first and
    /// the whole path last: the spelling of each folder above it, then its
    /// own.
    pub(crate) fn segment_prefixes(&self) -> impl Iterator<Item = &[u8]> {
        let path = self.access.as_os_str().as_bytes();
        path.iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'/')
            .map(|(at, _)| at)
            .chain(std::iter::once(path.len()))
            .map(move |end| &path[..end])
    }

    /// The ancestor of this path whose spelling is this one's first `len`
    /// bytes, `len` ending at a segment boundary.
    ///
    /// Folding maps each byte to one byte and leaves `/` alone, so one length
    /// cuts the access spelling and the comparison key at one boundary.
    pub(crate) fn truncated(&self, len: usize) -> Self {
        let access = &self.access.as_os_str().as_bytes()[..len];
        let key = &self.key.as_bytes()[..len];
        Self {
            access: PathBuf::from(OsStr::from_bytes(access)),
            key: OsString::from_vec(key.to_vec()),
        }
    }
}

impl PartialEq for NormalizedPath {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for NormalizedPath {}

impl PartialOrd for NormalizedPath {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for NormalizedPath {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key)
    }
}

impl Hash for NormalizedPath {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

/// The one spelling of the absolute `path`, a directory or a file: the entry
/// the filesystem resolves it to, and the rest of it as spelled where the
/// filesystem resolves only part of it.
///
/// The filesystem takes every symbolic link, `.`, `..` and redundant separator
/// in the part it resolves, so a `..` after a link steps out of the link's
/// target and two spellings of one directory come back as one. A component the
/// filesystem does not resolve — an entry that does not exist yet, one beneath
/// a directory this process may not search, a link whose target is missing or
/// loops, a name beneath a file, or a spelling longer than the platform's
/// `PATH_MAX` — is kept as spelled beneath what did resolve, and so is every
/// component under it. A dangling link is therefore spelled as the link, its
/// target not followed. A `..` after a component that resolved, a file
/// included, steps to the directory holding what that component resolved to,
/// where the filesystem itself refuses a `..` after a file. Past what resolves
/// the filesystem gives no answer to
/// take a `..` by, so a `..` there is taken over the spelling: it steps back
/// over the component before it. Once that brings the spelling back to what
/// resolved, each later component is resolved again from there, links taken.
/// That is how a path that does not exist still has a spelling to compare
/// rather than being refused.
///
/// No case is folded. Where the filesystem resolves a component, the
/// spelling is the one it reports; where it does not, the spelling is the
/// caller's. Whether two spellings that differ in case are one directory is
/// the root's own question, answered by [`PathNormalizer::detect`] for a vault
/// and by nothing here.
///
/// A path whose every component resolves costs one resolution. Otherwise each
/// component beneath a resolved spelling costs one resolution of a spelling no
/// longer than `PATH_MAX`, and a component beneath one kept as spelled costs
/// none, so the cost grows linearly with the number of components.
#[allow(clippy::disallowed_methods)] // norn-fs owns path resolution.
pub fn canonical_spelling(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    // `PATH_MAX` counts the terminating NUL, so a spelling this long or longer
    // is one the filesystem refuses to resolve.
    let longest_resolvable = usize::try_from(libc::PATH_MAX).unwrap_or(usize::MAX);
    let mut spelling = PathBuf::new();
    // How many trailing components of `spelling` are kept as spelled. Beneath
    // one of them nothing resolves, so only a spelling with none is resolved
    // further.
    let mut unresolved = 0_usize;
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => spelling.push(component),
            Component::CurDir => {}
            Component::ParentDir => {
                // A resolved spelling has no link left in it, so its parent is
                // the directory the filesystem's `..` reaches; past what
                // resolves, the `..` steps back over the spelling.
                spelling.pop();
                unresolved = unresolved.saturating_sub(1);
            }
            Component::Normal(name) => {
                spelling.push(name);
                if unresolved > 0 {
                    unresolved += 1;
                    continue;
                }
                let resolved = (spelling.as_os_str().len() < longest_resolvable)
                    .then(|| fs::canonicalize(&spelling).ok())
                    .flatten();
                match resolved {
                    Some(resolved) => spelling = resolved,
                    None => unresolved = 1,
                }
            }
        }
    }
    spelling
}

/// The most links a spelling is followed through before it is kept as is.
const MAX_LINK_HOPS: usize = 40;

/// `path` at its [`canonical_spelling`], with every link that dangles now
/// followed to where it will point once its target exists.
///
/// [`canonical_spelling`] keeps a dangling link as spelled, but a file created
/// beneath its target is reached through the link, so two spellings of one
/// absent file must agree on it. A relative link text is taken from the
/// directory holding the link. A chain of more than 40 links, or a loop, is
/// kept at its [`canonical_spelling`], since the filesystem refuses to follow
/// it and no file is ever created through it.
#[allow(clippy::disallowed_methods)] // norn-fs owns path resolution.
pub fn canonical_spelling_through_links(path: &Path) -> PathBuf {
    let spelled = canonical_spelling(path);
    let mut spelling = spelled.clone();
    for _ in 0..MAX_LINK_HOPS {
        let Some((link, rest)) = first_dangling_link(&spelling) else {
            return spelling;
        };
        let Ok(text) = fs::read_link(&link) else {
            return spelling;
        };
        let target = link.parent().unwrap_or(Path::new("/")).join(text);
        spelling = canonical_spelling(&target.join(rest));
    }
    spelled
}

/// The first component of `spelling` that is a link, with the components
/// beneath it. A canonical spelling holds no link that resolves, so one found
/// is one that dangles.
#[allow(clippy::disallowed_methods)] // norn-fs owns path resolution.
fn first_dangling_link(spelling: &Path) -> Option<(PathBuf, PathBuf)> {
    let components: Vec<_> = spelling.components().collect();
    let mut prefix = PathBuf::new();
    for (index, component) in components.iter().enumerate() {
        prefix.push(component);
        if fs::symlink_metadata(&prefix).is_ok_and(|meta| meta.file_type().is_symlink()) {
            let rest = components[index + 1..].iter().collect();
            return Some((prefix, rest));
        }
    }
    None
}

#[cfg(test)]
fn same_identity(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    identity_of(left) == identity_of(right)
}

#[allow(clippy::disallowed_methods)] // The vault filesystem seam: read-only mount detection.
fn same_device(left: &Path, right: &Path) -> bool {
    match (fs::symlink_metadata(left), fs::symlink_metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev(),
        _ => false,
    }
}

/// One directory's entry names, produced by a single scan that every question
/// the walk over that directory asks is answered from.
///
/// Detection asks two kinds of that directory. The walk takes names one at a
/// time looking for a case-bearing candidate, and every candidate whose
/// alternate spelling exists with the same identity asks whether that spelling
/// is itself an entry. The second question is an absence proof over the whole
/// directory, and a root where many entries ask it — hardlink aliases, which is
/// exactly where the question cannot be skipped — would pay a listing per
/// asking entry. Here the first asking takes the rest of the scan the walk is
/// already partway through, and every later one is answered from the names in
/// hand, by lookup rather than by searching them: a root of N alias entries
/// costs one listing and work linear in N, not a listing per entry nor a search
/// of the listing per entry.
///
/// Names are pulled only as they are asked for, so a root whose first candidate
/// settles the case behavior still never lists the rest of itself. What is held
/// is the names one scan has produced, held for the length of the
/// [`PathNormalizer::detect`] call that asked and dropped when it returns; a
/// root that settles on its first entry holds one name, and a root holds its
/// whole width only where a membership question drains the scan, which is where
/// the absence proof is the whole listing. Each held name is one allocation the
/// ordered names and the lookup index share.
///
/// The probe against the root's entry in its parent does not use this. It asks
/// that parent one question per detect call, so there is no later question to
/// answer from held names and nothing is held: it streams through
/// [`listing_holds`].
struct DirNames {
    scan: Scan,
    /// The names the scan produced, in the order it produced them. An entry the
    /// scan could not read holds its place as the error it produced.
    names: Vec<io::Result<Rc<OsStr>>>,
    /// The same names as a membership question asks for them — by value rather
    /// than in order — so an answer costs a lookup rather than a search.
    index: HashSet<Rc<OsStr>>,
    /// How many of `names` the walk has taken.
    walked: usize,
}

/// Where a directory's one scan stands.
enum Scan {
    /// Open, with names it has not produced yet.
    Reading(fs::ReadDir),
    /// Spent: every name it produced is held.
    Spent,
}

impl DirNames {
    /// Names of a directory opened now, so a caller that owes a refusal for a
    /// root it cannot enumerate has the error before it asks for a name.
    #[allow(clippy::disallowed_methods)] // The vault filesystem seam: read-only case detection.
    fn opened(dir: &Path) -> io::Result<Self> {
        let scan = fs::read_dir(dir)?;
        #[cfg(test)]
        count_scan();
        Ok(Self {
            scan: Scan::Reading(scan),
            names: Vec::new(),
            index: HashSet::new(),
            walked: 0,
        })
    }

    /// The next name the walk has not taken, or the error the scan produced in
    /// its place. `None` once the walk has taken every name.
    fn next_name(&mut self) -> Option<io::Result<Rc<OsStr>>> {
        if self.walked == self.names.len() && !self.pull() {
            return None;
        }
        let slot = self.names.get_mut(self.walked)?;
        self.walked += 1;
        Some(match slot {
            Ok(name) => Ok(Rc::clone(name)),
            // The error is handed over and its place is kept, because a
            // membership question passes over an unreadable entry either way.
            failed => mem::replace(failed, Err(io::ErrorKind::Other.into())),
        })
    }

    /// Whether `name` is one of this directory's entries.
    ///
    /// The scan runs on only as far as the name: an answer of yes costs the
    /// names up to it, and only an answer of no costs the whole listing, which
    /// is what establishing an absence costs. Names already produced are
    /// answered by lookup, so a question about a directory the scan has been
    /// drained for costs no reading and no search.
    fn contains(&mut self, name: &OsStr) -> bool {
        loop {
            #[cfg(test)]
            count_name_test();
            if self.index.contains(name) {
                return true;
            }
            if !self.pull() {
                return false;
            }
        }
    }

    /// Takes one more name off the scan. Reports whether a name was added; a
    /// spent scan adds nothing and stays spent.
    fn pull(&mut self) -> bool {
        let Scan::Reading(scan) = &mut self.scan else {
            return false;
        };
        let Some(entry) = scan.next() else {
            self.scan = Scan::Spent;
            return false;
        };
        #[cfg(test)]
        count_dirent();
        match entry {
            Ok(entry) => {
                let name: Rc<OsStr> = Rc::from(entry.file_name().as_os_str());
                self.index.insert(Rc::clone(&name));
                self.names.push(Ok(name));
            }
            Err(error) => self.names.push(Err(error)),
        }
        true
    }
}

/// Whether `dir` holds an entry spelled exactly `name`, or `None` where `dir`
/// cannot be read.
///
/// The scan is taken as a stream and nothing it produces is kept, which is the
/// trade for a caller that asks one question: a second question about the same
/// directory would open a second scan. [`DirNames`] is the other side of it,
/// for the caller that asks a question per entry.
#[allow(clippy::disallowed_methods)] // The vault filesystem seam: read-only case detection.
fn listing_holds(dir: &Path, name: &OsStr) -> Option<bool> {
    let scan = fs::read_dir(dir).ok()?;
    #[cfg(test)]
    count_scan();
    for entry in scan {
        #[cfg(test)]
        count_dirent();
        // An entry the scan could not read is passed over: it names no spelling
        // to match, and it is not this question's to refuse on.
        if entry.is_ok_and(|entry| entry.file_name() == name) {
            return Some(true);
        }
    }
    Some(false)
}

/// The case behavior `name`'s entry in `dir` proves, where it proves one.
///
/// `holds` answers the hardlink question — is the alternate spelling itself an
/// entry of `dir`? — and is the caller's because what answering it costs is the
/// caller's: a walk over `dir`'s entries has a scan of it in hand, and a single
/// probe against `dir` has no second question to keep names for. An answer of
/// `None` is a directory that could not be read, which proves nothing.
#[allow(clippy::disallowed_methods)] // The vault filesystem seam: read-only case detection.
fn probe_case_behavior(
    dir: &Path,
    name: &OsStr,
    holds: impl FnOnce(&OsStr) -> Option<bool>,
) -> Option<CaseSensitivity> {
    probe_case_behavior_by(
        name,
        |spelling| match fs::symlink_metadata(dir.join(spelling)) {
            Ok(metadata) => Lookup::Found(identity_of(&metadata)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Lookup::Missing,
            Err(_) => Lookup::Unanswered,
        },
        holds,
    )
}

/// What looking a spelling up in a directory answered, without following a
/// link at it.
pub(crate) enum Lookup {
    /// The spelling resolves to this file.
    Found(crate::Identity),
    /// Nothing is at the spelling.
    Missing,
    /// The lookup failed for another reason, which proves nothing.
    Unanswered,
}

/// The case behavior `name`'s entry proves, asked through `lookup` — by path
/// for detection, through a directory's handle for the write kernel.
///
/// An alternate ASCII spelling of `name` that resolves to a different file, or
/// to nothing, proves the directory tells spellings apart. One that resolves to
/// the same file proves it folds only where the alternate is not itself an
/// entry, which `holds` answers: two listed spellings of one file are hardlink
/// aliases, not a fold.
pub(crate) fn probe_case_behavior_by(
    name: &OsStr,
    lookup: impl Fn(&OsStr) -> Lookup,
    holds: impl FnOnce(&OsStr) -> Option<bool>,
) -> Option<CaseSensitivity> {
    let alternate = alternate_ascii_case(name)?;
    let Lookup::Found(actual) = lookup(name) else {
        return None;
    };
    match lookup(&alternate) {
        Lookup::Found(other) if other != actual => Some(CaseSensitivity::Sensitive),
        // If both spellings are actual entries, they may merely be hardlink
        // aliases. Only lookup of a spelling absent from the directory can
        // positively demonstrate case-insensitive name resolution.
        Lookup::Found(_) => (!holds(&alternate)?).then_some(CaseSensitivity::Insensitive),
        Lookup::Missing => Some(CaseSensitivity::Sensitive),
        Lookup::Unanswered => None,
    }
}

/// Whether two names are one name under a folding root's key.
///
/// The fold is [`fold_onto`]'s, so a name the write kernel matches in a
/// listing is matched exactly as a walk keys it.
pub(crate) fn fold_together(left: &[u8], right: &[u8]) -> bool {
    let mut folded = (Vec::new(), Vec::new());
    fold_onto(CaseSensitivity::Insensitive, &mut folded.0, left);
    fold_onto(CaseSensitivity::Insensitive, &mut folded.1, right);
    folded.0 == folded.1
}

/// What detection asked of the directories it read and of the names it held,
/// counted for this module's own suite.
///
/// A detect call hands back a case behavior and says nothing about how many
/// times it read a directory, nor about how much of what it read it goes over
/// again; both are the subject of the entry cache above, and neither has any
/// other observable. The counts are thread-local for the reason
/// [`crate::reads`]'s are: what a case reads is what its own thread did, rather
/// than a shared number the cases running beside it also move.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct DetectionReads {
    /// Directory scans opened.
    scans: u64,
    /// Entries pulled off those scans, an entry the scan could not read
    /// included.
    dirents: u64,
    /// Membership lookups against the names one scan holds. A question costs
    /// one for each name it waits for and one for its answer, so every question
    /// a directory of N entries can ask costs on the order of N of them
    /// together; searching the held names per question would cost N each.
    name_tests: u64,
}

#[cfg(test)]
thread_local! {
    static DETECTION_READS: std::cell::Cell<DetectionReads> =
        const { std::cell::Cell::new(DetectionReads { scans: 0, dirents: 0, name_tests: 0 }) };
}

#[cfg(test)]
fn count_scan() {
    count(|reads| reads.scans += 1);
}

#[cfg(test)]
fn count_dirent() {
    count(|reads| reads.dirents += 1);
}

#[cfg(test)]
fn count_name_test() {
    count(|reads| reads.name_tests += 1);
}

#[cfg(test)]
fn count(tally: impl FnOnce(&mut DetectionReads)) {
    DETECTION_READS.with(|counts| {
        let mut reads = counts.get();
        tally(&mut reads);
        counts.set(reads);
    });
}

/// `name` with its first ASCII letter's case changed, or nothing where it has
/// no ASCII letter: the spelling a probe asks a folder about.
pub(crate) fn alternate_ascii_case(name: &OsStr) -> Option<OsString> {
    let mut bytes = name.as_bytes().to_vec();
    let byte = bytes.iter_mut().find(|byte| byte.is_ascii_alphabetic())?;
    *byte = if byte.is_ascii_lowercase() {
        byte.to_ascii_uppercase()
    } else {
        byte.to_ascii_lowercase()
    };
    Some(OsString::from_vec(bytes))
}

/// The one fold every comparison key in this module is built by, appended to
/// `key`. A whole path and a child name reach it by different routes and get
/// the same bytes, which is what lets a caller compare one against the other.
fn fold_onto(sensitivity: CaseSensitivity, key: &mut Vec<u8>, bytes: &[u8]) {
    match sensitivity {
        CaseSensitivity::Sensitive => key.extend_from_slice(bytes),
        CaseSensitivity::Insensitive => key.extend(bytes.iter().map(u8::to_ascii_lowercase)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    use norn_testkit::scratch::Scratch;

    fn normalizer(sensitivity: CaseSensitivity) -> PathNormalizer {
        PathNormalizer::for_sensitivity(sensitivity)
    }

    /// The tree a case that reaches the filesystem works in.
    ///
    /// It is held for the length of the case rather than removed at the end of
    /// one: a case here revokes a directory's permissions and asserts before
    /// putting them back, so a failing assertion would otherwise leave the
    /// tree — and, on a host where the assertion fails, every rerun's tree —
    /// on the machine.
    fn scratch() -> Scratch {
        Scratch::new("norn-path")
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn canonical_spelling_resolves_links_parent_steps_and_unresolved_suffixes() {
        let scratch = scratch();
        let target = scratch.join("elsewhere/target");
        std::fs::create_dir_all(target.join("inner")).unwrap();
        std::fs::create_dir_all(scratch.join("links")).unwrap();
        std::os::unix::fs::symlink(&target, scratch.join("links/link")).unwrap();
        let resolved = std::fs::canonicalize(&target).unwrap();

        assert_eq!(
            canonical_spelling(&scratch.join("links//link/./inner")),
            resolved.join("inner")
        );
        assert_eq!(
            canonical_spelling(&scratch.join("links/link/..")),
            resolved.parent().unwrap()
        );
        assert_eq!(
            canonical_spelling(&scratch.join("links/link/not/yet")),
            resolved.join("not/yet")
        );
        assert_eq!(
            canonical_spelling(&scratch.join("links/link/not/../yet/.")),
            resolved.join("yet")
        );

        let root = scratch.join("v/root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(scratch.join("other/r2/x")).unwrap();
        std::os::unix::fs::symlink(scratch.join("other/r2"), root.join("sub")).unwrap();
        let r2 = std::fs::canonicalize(scratch.join("other/r2")).unwrap();
        assert_eq!(
            canonical_spelling(&root.join("notyet/../sub/x")),
            r2.join("x")
        );
        assert_eq!(
            canonical_spelling(&root.join("notyet/../sub/missing")),
            r2.join("missing")
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn canonical_spelling_through_links_follows_dangling_and_keeps_loops() {
        let scratch = scratch();
        std::fs::create_dir_all(scratch.join("target")).unwrap();
        std::fs::create_dir_all(scratch.join("links")).unwrap();
        let target = std::fs::canonicalize(scratch.join("target")).unwrap();
        let links = std::fs::canonicalize(scratch.join("links")).unwrap();
        let symlink = |name: &str, text: &Path| {
            std::os::unix::fs::symlink(text, links.join(name)).unwrap();
            links.join(name)
        };

        assert_eq!(
            canonical_spelling_through_links(&symlink("absolute", &target.join("absolute.yaml"))),
            target.join("absolute.yaml")
        );
        assert_eq!(
            canonical_spelling_through_links(&symlink("sibling", Path::new("sibling.yaml"))),
            links.join("sibling.yaml")
        );
        assert_eq!(
            canonical_spelling_through_links(&symlink(
                "parent",
                Path::new("../target/parent.yaml")
            )),
            target.join("parent.yaml")
        );
        symlink("second", Path::new("../target/chained.yaml"));
        assert_eq!(
            canonical_spelling_through_links(&symlink("first", Path::new("second"))),
            target.join("chained.yaml")
        );

        let root = std::fs::canonicalize(scratch.join(".")).unwrap();
        for (link, text) in [("a", "b"), ("b", "c"), ("c", "a"), ("x", "y"), ("y", "x")] {
            std::os::unix::fs::symlink(text, root.join(link)).unwrap();
        }
        for spelled in [root.join("a/schema.yaml"), root.join("x/schema.yaml")] {
            assert_eq!(canonical_spelling_through_links(&spelled), spelled);
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_spelling_of_many_components_answers_on_a_small_stack() {
        let scratch = scratch();
        let resolved = std::fs::canonicalize(scratch.root()).unwrap();
        let depth = 20_000;
        let deep = scratch.join("a/".repeat(depth));
        let spelling = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || canonical_spelling(&deep))
            .unwrap()
            .join()
            .expect("the spelling answered without exhausting the stack");
        assert_eq!(spelling, resolved.join("a/".repeat(depth)));
    }

    #[test]
    fn normalization_cleans_paths_refuses_invalid_and_preserves_non_utf8() {
        let sensitive = normalizer(CaseSensitivity::Sensitive);
        let path = sensitive.normalize(Path::new("./notes//today.md")).unwrap();
        assert_eq!(path.as_path(), Path::new("notes/today.md"));
        assert_eq!(path.comparison_key(), OsStr::new("notes/today.md"));
        assert_eq!(
            sensitive.normalize(Path::new(".")).unwrap_err(),
            PathError::Empty
        );
        assert_eq!(
            sensitive.normalize(Path::new("/note.md")).unwrap_err(),
            PathError::Absolute
        );
        assert_eq!(
            sensitive
                .normalize(Path::new("notes/../note.md"))
                .unwrap_err(),
            PathError::ParentTraversal
        );

        let raw = OsStr::from_bytes(b"Notes/\xffTODAY.md");
        let folded = normalizer(CaseSensitivity::Insensitive)
            .normalize(Path::new(raw))
            .unwrap();
        assert_eq!(
            folded.as_path().as_os_str().as_bytes(),
            b"Notes/\xffTODAY.md"
        );
        assert_eq!(folded.comparison_key().as_bytes(), b"notes/\xfftoday.md");
    }

    #[test]
    fn a_child_key_is_the_key_normalization_produces() {
        let parents: [&Path; 3] = [
            Path::new(""),
            Path::new("Notes"),
            Path::new("Notes/Daily Log"),
        ];
        let names: [&OsStr; 4] = [
            OsStr::new("TODAY.md"),
            OsStr::new("today.md"),
            OsStr::new(".hidden"),
            OsStr::from_bytes(b"\xffRaw Bytes.md"),
        ];
        for sensitivity in [CaseSensitivity::Sensitive, CaseSensitivity::Insensitive] {
            let paths = normalizer(sensitivity);
            for parent in parents {
                let mut keys = ChildKeys::under(&paths, parent);
                for name in names {
                    let whole = paths.normalize(&parent.join(name)).unwrap();
                    assert_eq!(keys.of(name.as_bytes()), whole.comparison_key().as_bytes());
                }
            }
        }
    }

    #[test]
    fn equality_containment_and_ordering_follow_root_scoped_case_sensitivity() {
        let sensitive = normalizer(CaseSensitivity::Sensitive);
        let insensitive = normalizer(CaseSensitivity::Insensitive);

        let upper = insensitive.normalize(Path::new("Notes/A.md")).unwrap();
        let lower = insensitive.normalize(Path::new("notes/a.md")).unwrap();
        assert_eq!(upper, lower);
        assert_ne!(upper.as_path(), lower.as_path());
        assert!(
            insensitive.normalize(Path::new("a/BETA.md")).unwrap()
                < insensitive.normalize(Path::new("Z/alpha.md")).unwrap()
        );

        let root = sensitive.normalize(Path::new("notes")).unwrap();
        assert!(
            sensitive
                .normalize(Path::new("notes"))
                .unwrap()
                .starts_with(&root)
        );
        assert!(
            sensitive
                .normalize(Path::new("notes/today.md"))
                .unwrap()
                .starts_with(&root)
        );
        assert!(
            !sensitive
                .normalize(Path::new("notes-archive/today.md"))
                .unwrap()
                .starts_with(&root)
        );
        assert!(!root.starts_with(&sensitive.normalize(Path::new("notes/today.md")).unwrap()));

        for paths in [&sensitive, &insensitive] {
            let r = paths.normalize(Path::new("Notes")).unwrap();
            let u = paths.normalize(Path::new("notes/today.md")).unwrap();
            assert_eq!(
                u.starts_with(&r),
                paths.case_sensitivity() == CaseSensitivity::Insensitive
            );
        }
    }

    const FOLD_CONTRACT_SAMPLE: &[&str] = &[
        "B.md",
        "a.md",
        "A.md",
        "_x.md",
        "[y.md",
        "Zeta.md",
        "zeta.md",
        "Éclair.md",
        "éclair.md",
        "Straße.md",
        "STRASSE.md",
        "Éb.md",
        "éa.md",
        "a/Z.md",
        "A/b.md",
        "ab/no.md",
    ];

    fn contract_order(sample: &[&str]) -> Vec<String> {
        let mut ordered: Vec<String> = sample.iter().map(|path| (*path).to_string()).collect();
        ordered.sort_by(|left, right| {
            left.bytes()
                .map(|byte| byte.to_ascii_lowercase())
                .cmp(right.bytes().map(|byte| byte.to_ascii_lowercase()))
                .then_with(|| left.as_bytes().cmp(right.as_bytes()))
        });
        ordered
    }

    #[test]
    fn the_insensitive_order_is_the_written_ascii_fold_contract() {
        assert!(
            CaseSensitivity::Insensitive
                .compare("a/Z.md", "A/b.md")
                .is_gt()
        );
        assert!(CaseSensitivity::Insensitive.compare("A.md", "a.md").is_lt());
        assert!(CaseSensitivity::Sensitive.compare("A.md", "a.md").is_lt());

        let mut ordered: Vec<String> = FOLD_CONTRACT_SAMPLE
            .iter()
            .map(|p| (*p).to_string())
            .collect();
        ordered.sort_by(|l, r| CaseSensitivity::Insensitive.compare(l, r));
        assert_eq!(ordered, contract_order(FOLD_CONTRACT_SAMPLE));
        let at = |path: &str| ordered.iter().position(|h| h == path).unwrap();
        assert!(at("A.md") < at("a.md"));
        assert!(at("Éclair.md") < at("éclair.md"));
        assert!(at("STRASSE.md") < at("Straße.md"));
        assert!(at("Éb.md") < at("éa.md"));
    }

    fn detection_reads(work: impl FnOnce()) -> DetectionReads {
        DETECTION_READS.set(DetectionReads::default());
        work();
        DETECTION_READS.get()
    }

    #[allow(clippy::disallowed_methods)]
    fn linked_alias(spelling: &Path, alias: &Path) -> bool {
        if fs::hard_link(spelling, alias).is_ok() {
            return true;
        }
        let folded = fs::symlink_metadata(spelling)
            .ok()
            .zip(fs::symlink_metadata(alias).ok())
            .is_some_and(|(spelled, aliased)| same_identity(&spelled, &aliased));
        assert!(folded);
        false
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn detection_uses_entries_or_root_name_and_reads_no_further_than_settling_entry() {
        let tree = scratch();
        let root = tree.root();
        let parent = root.parent().unwrap();
        let expected = probe_case_behavior(parent, root.file_name().unwrap(), |alt| {
            listing_holds(parent, alt)
        })
        .unwrap();
        assert_eq!(
            PathNormalizer::detect(root).unwrap().case_sensitivity(),
            expected
        );
        assert!(same_device(root, root));
        assert!(!same_device(&root.join("missing"), root));

        const ENTRIES: u64 = 6;
        let uncased = root.join("123");
        fs::create_dir(&uncased).unwrap();
        for index in 0..ENTRIES {
            fs::write(uncased.join(format!("Probe{index}")), b"").unwrap();
        }
        let alternate_resolves = fs::symlink_metadata(uncased.join("probe0")).is_ok();
        let mut detected = None;
        let reads = detection_reads(|| detected = Some(PathNormalizer::detect(&uncased)));
        assert_eq!(
            detected.unwrap().unwrap().case_sensitivity(),
            if alternate_resolves {
                CaseSensitivity::Insensitive
            } else {
                CaseSensitivity::Sensitive
            }
        );
        assert_eq!(
            reads,
            DetectionReads {
                scans: 1,
                dirents: if alternate_resolves { ENTRIES } else { 1 },
                name_tests: if alternate_resolves { ENTRIES } else { 0 },
            }
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn detection_handles_hardlink_ambiguity_linearly_and_refuses_missing_or_uncased_roots() {
        let tree = scratch();
        let missing = tree.root().join("missing");
        assert!(matches!(
            PathNormalizer::detect(&missing),
            Err(NormalizerError::ReadRoot { root, source })
                if root == missing && source.kind() == io::ErrorKind::NotFound
        ));

        let uncased = tree.root().join("123");
        fs::create_dir(&uncased).unwrap();
        fs::write(uncased.join("123"), b"").unwrap();
        assert!(matches!(
            PathNormalizer::detect(&uncased),
            Err(NormalizerError::Indeterminate { .. })
        ));

        const ALIASES: u64 = 32;
        const ENTRIES: u64 = 2 * ALIASES;
        let aliased = tree.root().join("456");
        fs::create_dir(&aliased).unwrap();
        for index in 0..ALIASES {
            let spelling = aliased.join(format!("Probe{index}"));
            fs::write(&spelling, b"").unwrap();
            if !linked_alias(&spelling, &aliased.join(format!("probe{index}"))) {
                return;
            }
        }
        let mut detected = None;
        let reads = detection_reads(|| detected = Some(PathNormalizer::detect(&aliased)));
        assert!(matches!(
            detected,
            Some(Err(NormalizerError::Indeterminate { .. }))
        ));
        assert_eq!((reads.scans, reads.dirents), (1, ENTRIES));
        assert!(reads.name_tests <= 2 * ENTRIES, "{reads:?}");
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn an_unlistable_directory_answers_no_membership_question() {
        use std::os::unix::fs::PermissionsExt;

        let tree = scratch();
        let holder = tree.root().join("holder");
        fs::create_dir(&holder).unwrap();
        let root = holder.join("Case");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&holder, fs::Permissions::from_mode(0o111)).unwrap();
        let listable = fs::read_dir(&holder).is_ok();

        let answer = listing_holds(&holder, OsStr::new("case"));
        let folds = fs::symlink_metadata(holder.join("case"))
            .ok()
            .zip(fs::symlink_metadata(&root).ok())
            .is_some_and(|(a, r)| same_identity(&a, &r));
        let detected = PathNormalizer::detect(&root).map(|paths| paths.case_sensitivity());
        fs::set_permissions(&holder, fs::Permissions::from_mode(0o755)).unwrap();

        if listable {
            return;
        }
        assert_eq!(answer, None);
        if folds {
            assert!(matches!(
                detected,
                Err(NormalizerError::Indeterminate { .. })
            ));
        } else {
            assert!(matches!(detected, Ok(CaseSensitivity::Sensitive)));
        }
    }
}
