#![forbid(unsafe_code)]
//! A streaming inventory of one vault tree.
//!
//! The walk keeps one bounded, sorted directory page per depth rather than a
//! tree of every path. That makes its memory a function of directory depth and
//! the fixed page size, not of the number of documents in the vault or one
//! directory's fan-out. Files and typed skip notations are yielded in
//! normalized-path lexicographic order; directories themselves are traversal
//! machinery; a directory that cannot be opened or listed is an unreadable fact.
//!
//! Symbolic links are facts about names, never traversal edges. Host exclusions
//! are roots, not schema rules, and Norn's cross-device shadow fallback is the
//! one built-in mechanism root. A file or folder whose name leads with a dot is
//! not part of the vault, because Obsidian ignores every one: the walk states
//! its outermost dot-led name as a [`SkipReason::DotLed`] root and reads
//! nothing beneath it, so `.git`, `.obsidian` and `.trash` are never entered.
//! A place the vault's schema declares outside the vault is the same nothing:
//! the host hands the declaration over ([`crate::DeclaredExclusion`]), and the
//! walk states the outermost declared place as a [`SkipReason::Declared`] root.
//!
//! A walk is always identified by the vault root, whether it traverses the whole
//! vault or one subtree of it. Paths, exclusion membership and link containment
//! are therefore vault-relative in both, and a subtree walk of `notes` reads the
//! same files the vault walk reads under `notes`.
//!
//! **The windows between the walk's own observations converge on absence.** A
//! walk observes a name more than once — the listing that names it, the stat of
//! the name that listing returned, the open or the readlink that follows that
//! stat, and, for a file, the open its consumer makes of the fact. Another
//! writer can unlink the name — or unlink it and give the name to something else
//! — inside any of those pairs, and one doctrine answers all of them: the walk
//! read nothing at that name, because a walk begun now holds nothing there
//! either. It says so, as [`SkipReason::Vanished`], rather than refusing or
//! staying silent: a name the walk read nothing at is a name whose derived state
//! this walk earned no authority over. A listed name whose stat fails answers
//! unreadable, as does a directory that cannot be opened or listed. Process
//! resource failures and failures at the vault root still refuse.
//!
//! The one observation with no such window before it is the open of the vault
//! root itself. A root that is not there is the vault gone rather than one name
//! inside it changing, and it refuses.

pub(crate) mod faults;
#[cfg(feature = "induced-failure")]
pub use faults::{
    DocumentOpenFailure, deny_document_opens, exhaust_document_opens, fail_document_stats,
};
pub mod inventory;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::ops::ControlFlow;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rustix::fs::{AtFlags, Dir, FileType, Mode, open, openat, readlinkat, statat};

use self::faults::{Paged, WalkFaults};
use crate::exclusion::{Excluded, ExclusionError, Exclusions};
use crate::hash::{ContentHash, read_bytes_and_hash};
use crate::identity::{Identity, identity_of, identity_of_stat};
use crate::open::{
    OpenError, PathOrEnvironment, Reached, directory_flags, open_regular_at, open_regular_at_with,
};
use crate::path::{
    CaseSensitivity, ChildKeys, NormalizedPath, NormalizerError, PathError, PathNormalizer,
};
use crate::read::{Opened, PathKind};

/// Begins a deterministic streaming walk of `root`.
///
/// Construction proves the root's case behavior, validates every exclusion,
/// and opens only the first directory frontier. Later directory failures arrive
/// from the iterator at their deterministic position. The one failure whose
/// position the listing order moves is a refusing stat on a filesystem whose
/// listing carries no entry type, and the page states it.
pub fn walk(root: &Path, exclusions: &[PathBuf]) -> Result<Walk, WalkError> {
    Ok(Vault::open(root, exclusions)?.walk())
}

/// Begins a deterministic streaming walk of the `relative` subtree of `root`.
///
/// The walk is the vault's, narrowed to one subtree: facts carry vault-relative
/// paths, exclusion roots are the vault's own, and a link's containment is
/// judged against the vault root. A subtree the vault walk does not descend to
/// is not entered and yields exactly the skip the vault walk states at the
/// component that stops it.
pub fn walk_subtree(
    root: &Path,
    relative: &Path,
    exclusions: &[PathBuf],
) -> Result<Walk, WalkError> {
    Vault::open(root, exclusions)?.walk_subtree(relative)
}

/// One vault, opened: its root, a descriptor on that root, the case behavior
/// the root proved, and the roots inside it Norn does not read.
///
/// A [`Walk`] is one of these with a frontier on it, and
/// [`reach`](Self::reach) is the same descent carrying no frontier at all.
/// Opening proves the root's case behavior once, so a caller
/// deciding many names against one vault pays for that proof once rather than
/// per name.
#[derive(Clone)]
pub struct Vault {
    root: Arc<PathBuf>,
    root_fd: Arc<OwnedFd>,
    normalizer: PathNormalizer,
    exclusions: Exclusions,
}

impl Vault {
    /// Proves the root's case behavior, validates every exclusion, and opens
    /// the root. Nothing below the root is read.
    pub fn open(root: &Path, exclusions: &[PathBuf]) -> Result<Self, WalkError> {
        let normalizer = PathNormalizer::detect(root).map_err(WalkError::Normalizer)?;
        let exclusions = Exclusions::new(&normalizer, exclusions)?;
        let root_fd = Arc::new(
            open(root, directory_flags(), Mode::empty())
                .map_err(|source| environment_errno("opening directory", root, source))?,
        );
        Ok(Self {
            root: Arc::new(root.to_owned()),
            root_fd,
            normalizer,
            exclusions,
        })
    }

    /// This vault with `declared` as its declared exclusion, in place of any
    /// it held: nothing is read, and the root's proven case behavior and
    /// descriptor are kept.
    ///
    /// A scope change is the one reason to call it: the same root, read
    /// under the places the vault's schema now keeps out of it.
    pub fn declaring(mut self, declared: Option<Arc<dyn crate::DeclaredExclusion>>) -> Self {
        self.exclusions = self.exclusions.declaring(declared);
        self
    }

    /// Begins a deterministic streaming walk of the whole vault, through
    /// this vault's own root descriptor.
    pub fn walk(&self) -> Walk {
        let first = DirectoryFrontier::new(self.root_fd.clone(), Path::new(""));
        let mut walk = self.clone().into_walk();
        walk.stack.push(first);
        walk
    }

    /// Open a fresh directory descriptor at this vault's root while reusing
    /// the already-proven case sensitivity and exclusions, avoiding a disk
    /// case-sensitivity probe while matching the current directory at `root`.
    pub fn reopen(&self) -> Result<Self, WalkError> {
        let root_fd = Arc::new(
            open(self.root.as_path(), directory_flags(), Mode::empty())
                .map_err(|source| environment_errno("opening directory", &self.root, source))?,
        );
        Ok(Self {
            root: Arc::clone(&self.root),
            root_fd,
            normalizer: self.normalizer.clone(),
            exclusions: self.exclusions.clone(),
        })
    }

    /// Walk the subtree rooted at `relative` through this vault's own root
    /// directory descriptor, without reopening `root` or re-probing case
    /// sensitivity.
    pub fn walk_subtree(&self, relative: &Path) -> Result<Walk, WalkError> {
        let vault = self.clone();
        let subtree = vault.normalize(relative)?;
        if let Some(reason) = vault.exclusions.reason(&subtree) {
            let mut walk = vault.into_walk();
            walk.skipped = Some(SkipFact {
                path: subtree,
                reason: reason.into(),
            });
            return Ok(walk);
        }
        let frontier = open_subtree(&vault, &subtree)?;
        let mut walk = vault.into_walk();
        match frontier {
            Frontier::Open(fd) => walk
                .stack
                .push(DirectoryFrontier::new(fd, subtree.as_path())),
            Frontier::Skipped(skipped) => walk.skipped = Some(skipped),
            Frontier::Unlistable(fact) => walk.unlistable = Some(fact),
        }
        Ok(walk)
    }

    /// The path ordering proven for this root.
    pub fn case_sensitivity(&self) -> crate::CaseSensitivity {
        self.normalizer.case_sensitivity()
    }

    /// The identity rule this root proved when the vault was opened: the
    /// one producer of this root's normalized path identities for a caller
    /// deciding names against it.
    pub fn normalizer(&self) -> &PathNormalizer {
        &self.normalizer
    }

    /// Observe a single inventoried name through the vault's anchored descent.
    /// A directory is deferred to the next inventory, with no authority over
    /// its descendants. Content is still read only by `FileFact::read_optional`.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // norn-fs owns vault handles and stats.
    pub fn fact(&self, relative: &Path) -> Result<WalkFact, WalkError> {
        let path = self.normalize(relative)?;
        let reached = match self.reach_inner(relative) {
            Ok(reached) => reached,
            Err(ReachFailure::Unreadable(fact)) => return Ok(WalkFact::Unreadable(fact)),
            Err(ReachFailure::Walk(error)) => return Err(error),
        };
        let reason = match reached {
            Reach::Refused(skip) => return Ok(WalkFact::Skipped(skip)),
            Reach::Stands {
                kind: PathKind::RegularFile,
                at,
            } => {
                let path = at;
                let access = self.root.join(path.as_path());
                let reached = match open_regular_at(self.root_fd.as_fd(), path.as_path(), &access) {
                    Ok(reached) => reached,
                    Err(OpenError::Folder { at, errno }) => {
                        return unreadable_at(
                            self.traversed(&at),
                            UnreadKind::Directory,
                            "opening",
                            &self.root.join(&at),
                            io::Error::from_raw_os_error(errno.raw_os_error()),
                        )
                        .map(WalkFact::Unreadable);
                    }
                    Err(error @ OpenError::Path { .. }) => {
                        return Ok(WalkFact::Unreadable(UnreadableFact {
                            path,
                            operation: error.operation(),
                            cause: error.into_error(),
                            kind: UnreadKind::RegularFile,
                        }));
                    }
                    Err(error) => {
                        return Err(environment(error.operation(), relative, error.into_error()));
                    }
                };
                match reached {
                    Reached::Regular(fd) => {
                        crate::reads::count_stat();
                        let metadata = match fs::File::from(fd).metadata() {
                            Ok(metadata) => metadata,
                            Err(cause) => {
                                return unreadable_at(
                                    path,
                                    UnreadKind::RegularFile,
                                    "stating",
                                    &access,
                                    cause,
                                )
                                .map(WalkFact::Unreadable);
                            }
                        };
                        return Ok(WalkFact::File(FileFact {
                            root: self.root.clone(),
                            root_fd: self.root_fd.clone(),
                            path,
                            stat: stat(&metadata),
                        }));
                    }
                    Reached::Nothing(_) => SkipReason::Vanished,
                }
            }
            Reach::Stands {
                kind: PathKind::Other,
                at,
            } => {
                // Subtree descent treats nondirectories as absent. A stable
                // special entry instead owns a standing, typed refusal.
                let descent = self.descend(names_above(&at))?;
                if let Descent::Stopped {
                    stop: Stop::Unlistable(fact),
                    ..
                } = descent
                {
                    return Ok(WalkFact::Unreadable(fact));
                }
                if let Descent::Reached { directory, .. } = descent {
                    let name = at.as_path().file_name().expect("a normalized leaf");
                    crate::reads::count_stat();
                    let metadata = match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(metadata) => Some(metadata),
                        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => None,
                        Err(source) => {
                            return unreadable_at(
                                at,
                                UnreadKind::Unknown,
                                "stating",
                                relative,
                                io::Error::from_raw_os_error(source.raw_os_error()),
                            )
                            .map(WalkFact::Unreadable);
                        }
                    };
                    if let Some(metadata) = metadata
                        && let EntryKind::Special(special) =
                            classify_file_type(FileType::from_raw_mode(metadata.st_mode as _))
                    {
                        return Ok(WalkFact::Skipped(SkipFact {
                            path: at,
                            reason: SkipReason::SpecialFile(special),
                        }));
                    }
                }
                match open_subtree(self, &at)? {
                    Frontier::Skipped(skip) => return Ok(WalkFact::Skipped(skip)),
                    Frontier::Open(_) => SkipReason::Vanished,
                    Frontier::Unlistable(fact) => return Ok(WalkFact::Unreadable(fact)),
                }
            }
            Reach::Stands {
                kind: PathKind::Directory,
                at,
            } => match open_subtree(self, &at)? {
                Frontier::Unlistable(fact) => return Ok(WalkFact::Unreadable(fact)),
                Frontier::Skipped(skip) => return Ok(WalkFact::Skipped(skip)),
                Frontier::Open(fd) => {
                    let access = self.root.join(at.as_path());
                    let listing = Dir::read_from(&fd).and_then(|mut entries| {
                        for entry in &mut entries {
                            let entry = entry?;
                            if !matches!(entry.file_name().to_bytes(), b"." | b"..") {
                                crate::reads::count_dirents(1);
                            }
                        }
                        Ok(())
                    });
                    if let Err(errno) = listing {
                        return unreadable_at(
                            at,
                            UnreadKind::Directory,
                            "reading directory",
                            &access,
                            io::Error::from_raw_os_error(errno.raw_os_error()),
                        )
                        .map(WalkFact::Unreadable);
                    }
                    SkipReason::Vanished
                }
            },
            Reach::Stands { .. } => SkipReason::Vanished,
        };
        Ok(WalkFact::Skipped(SkipFact { path, reason }))
    }

    /// What this vault's walk finds at `relative`: the notation it states in
    /// place of reaching that name, or the kind standing at the end of it.
    ///
    /// **One descent answers the whole path.** This is [`walk_subtree`]'s
    /// descent with no frontier on the end of it, read in the descent's own
    /// order: an exclusion root covering the path, then each name above the
    /// last one decided the way the walk decides the entries it descends
    /// through, then the last name's own spelling and what stands at it. So a
    /// path under a link answers with the link rather than with its own leaf,
    /// which is the order the walk reaches the two names in. A caller deciding
    /// both questions asks once and pays one descent for them.
    ///
    /// **A refusal stands at the root the walk stops at**, not at the path that
    /// reached it: the excluded root, the shadow basename, the link. Every
    /// place under that root holds the same nothing, so a consumer converging
    /// derived state reads the root once for all of them —
    /// [`SkipFact::covers`] is how it asks which later paths that reading
    /// already answered.
    ///
    /// **A name that is not there is not a refusal.** A path no name leads to
    /// holds nothing, which is [`Reach::Stands`] carrying [`PathKind::Missing`].
    /// A path a *name* blocks is the other case and is a refusal,
    /// [`SkipReason::UnderAnEntry`]: nothing is readable through an entry that
    /// is not a directory.
    ///
    /// **A refusal is a fact about an entry**, so the descent proves each name
    /// above the last one is there before it reads that name as a shadow
    /// basename or as a link. A spelling nothing stands at vanishes on any
    /// root, and the last name's spelling is reached only once every name above
    /// it is there — so an absent ancestor answers, and a shadow basename below
    /// one is never spelled at all.
    ///
    /// **Every refusal this states stands**, in the sense
    /// [`SkipReason::stands`] names: a name that is not there is `Missing`
    /// rather than [`SkipReason::Vanished`], which is what makes that the one
    /// reason this never yields. A caller whose authority turns on the
    /// distinction still asks the reason for it, so a reason class added later
    /// is answered at the consumer rather than by this sentence.
    ///
    /// **A spelling the tree does not list stands at nothing.** On a root that
    /// folds beyond ASCII a stat answers for every spelling the volume
    /// resolves, and this crate's fold equates only ASCII case — so the entry
    /// is the one spelling its directory lists, and every name of the path, the
    /// last one included, is confirmed at the spelling its directory lists —
    /// asked of the entry where the volume answers its stored name, and of the
    /// listing that renders it where it does not. A
    /// caller converging derived state reads `Missing` at the other spellings,
    /// which is what a derivation from zero over this tree holds there.
    pub fn reach(&self, relative: &Path) -> Result<Reach, WalkError> {
        self.reach_or_unreadable(relative)?.map_err(|fact| {
            environment(
                fact.operation,
                &self.root.join(fact.path.as_path()),
                fact.cause,
            )
        })
    }

    /// [`reach`](Self::reach), except that a path failure at a name or folder
    /// answers the unreadable fact rather than an environmental error.
    ///
    /// A caller that accounts for one document it cannot read — a heal marking
    /// it broken, a planner answering that its bytes are unread — takes this
    /// answer; a folder component that cannot be inspected or opened answers
    /// at that folder. Process resource failures remain the `WalkError`.
    pub fn reach_or_unreadable(
        &self,
        relative: &Path,
    ) -> Result<Result<Reach, UnreadableFact>, WalkError> {
        match self.reach_inner(relative) {
            Ok(reach) => Ok(Ok(reach)),
            Err(ReachFailure::Unreadable(fact)) => Ok(Err(fact)),
            Err(ReachFailure::Walk(error)) => Err(error),
        }
    }

    /// Preserve path failures at the final name or the folder that stopped descent.
    fn reach_inner(&self, relative: &Path) -> Result<Reach, ReachFailure> {
        self.reach_inner_with(relative, &WalkFaults::entry())
    }

    fn reach_inner_with(
        &self,
        relative: &Path,
        faults: &WalkFaults,
    ) -> Result<Reach, ReachFailure> {
        let subtree = self.normalize(relative)?;
        if let Some((root, reason)) = self.exclusions.covering_root(&subtree) {
            return Ok(Reach::Refused(SkipFact {
                path: root.into_owned(),
                reason: reason.into(),
            }));
        }
        let (directory, mut listed) = match self.descend_with(names_above(&subtree), faults)? {
            Descent::Reached { directory, listed } => (directory, listed),
            Descent::Stopped { path, stop } => {
                return Ok(match stop {
                    Stop::Unlistable(fact) => return Err(ReachFailure::Unreadable(fact)),
                    Stop::Skipped(reason) => Reach::Refused(SkipFact { path, reason }),
                    Stop::Vanished => Reach::Stands {
                        kind: PathKind::Missing,
                        at: subtree,
                    },
                    Stop::NotADirectory => Reach::Refused(SkipFact {
                        path: subtree,
                        reason: SkipReason::UnderAnEntry,
                    }),
                });
            }
        };
        // A normalized path names at least one component: `normalize` refuses
        // every spelling of the vault root itself as empty.
        let name = subtree
            .as_path()
            .file_name()
            .expect("a normalized path names at least one component");
        // The last name is read the way the descent reads every name above
        // it: an entry is proven there, at the spelling the directory lists,
        // before the spelling is judged as a shadow basename. A refusal is a
        // fact about an entry, so a shadow-spelled name nothing stands at is
        // `Missing`, not a refusal.
        let access = self.root.join(subtree.as_path());
        crate::reads::count_stat();
        let stat = match faults::stat_failing_at(&access) {
            Some(errno) => Err(errno),
            None => statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW),
        };
        let metadata = match stat {
            Ok(metadata) => metadata,
            Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {
                return Ok(Reach::Stands {
                    kind: PathKind::Missing,
                    at: subtree,
                });
            }
            Err(source) => {
                let fact = unreadable_at(
                    subtree,
                    UnreadKind::Unknown,
                    "stating",
                    &access,
                    io::Error::from_raw_os_error(source.raw_os_error()),
                )?;
                return Err(ReachFailure::Unreadable(fact));
            }
        };
        let kind = classify_file_type(FileType::from_raw_mode(metadata.st_mode as _));
        let Some(spelling) = self.listed_spelling(&directory, name, &kind, &access, faults)? else {
            return Ok(Reach::Stands {
                kind: PathKind::Missing,
                at: subtree,
            });
        };
        if self.names_a_shadow(name) {
            return Ok(Reach::Refused(SkipFact {
                path: subtree,
                reason: SkipReason::Shadow,
            }));
        }
        listed.push(spelling);
        Ok(Reach::Stands {
            kind: match kind {
                EntryKind::Directory => PathKind::Directory,
                EntryKind::File => PathKind::RegularFile,
                EntryKind::Symlink | EntryKind::Special(_) => PathKind::Other,
            },
            at: self.traversed(&listed),
        })
    }

    /// Hand `visit` the name of every entry directly inside the folder at
    /// `relative` — the vault root where `relative` is empty — whatever its
    /// kind, until it breaks; `false`, visiting nothing, where the walk
    /// reaches no folder there.
    ///
    /// **The listing streams**: each name is handed over as the directory
    /// yields it and none is kept, so a listing holds one name however wide
    /// the folder is, and a visitor that has its answer breaks rather than
    /// paying for the rest.
    ///
    /// **The folder is reached the way [`reach`](Self::reach) reaches a
    /// name**: an excluded root covering it, and a name above or at it the
    /// walk does not descend through — a shadow basename, a symbolic link, an
    /// entry that is not a directory, a spelling the tree does not list — hold
    /// no folder, and neither does a missing name. What it lists is the
    /// directory's own names as the directory renders them, each once and in
    /// no promised order, with nothing skipped: a caller asking whether a
    /// folder would be empty counts a shadow or an excluded entry inside it as
    /// something that keeps it standing.
    pub fn visit_folder_names(
        &self,
        relative: &Path,
        visit: impl FnMut(&OsStr) -> ControlFlow<()>,
    ) -> Result<bool, WalkError> {
        self.visit_folder_names_or_unreadable(relative, visit)?
            .map_err(|fact| {
                environment(
                    fact.operation,
                    &self.root.join(fact.path.as_path()),
                    fact.cause,
                )
            })
    }

    /// [`visit_folder_names`](Self::visit_folder_names), except that a path
    /// failure at a folder the listing descends through, or at the folder
    /// itself, answers the unreadable fact naming that folder rather than an
    /// environmental error.
    ///
    /// A caller that can do without one folder's names — a planner skipping
    /// the one fix that needed them — takes this answer. The vault root's own
    /// listing, and process resource failures anywhere, remain the
    /// `WalkError`: no folder answers for the root.
    #[allow(clippy::disallowed_methods)] // norn-fs owns the vault walk and its listings.
    pub fn visit_folder_names_or_unreadable(
        &self,
        relative: &Path,
        mut visit: impl FnMut(&OsStr) -> ControlFlow<()>,
    ) -> Result<Result<bool, UnreadableFact>, WalkError> {
        let (directory, access, folder) = if relative.as_os_str().is_empty() {
            (self.root_fd.clone(), self.root.to_path_buf(), None)
        } else {
            let folder = self.normalize(relative)?;
            if self.exclusions.covering_root(&folder).is_some() {
                return Ok(Ok(false));
            }
            let directory = match self.descend(folder.as_path())? {
                Descent::Reached { directory, .. } => directory,
                Descent::Stopped {
                    stop: Stop::Unlistable(fact),
                    ..
                } => return Ok(Err(fact)),
                Descent::Stopped { .. } => return Ok(Ok(false)),
            };
            let access = self.root.join(folder.as_path());
            (directory, access, Some(folder))
        };
        // A listing failure is the folder's own where there is a folder to
        // name, and the root's environmental error where there is none.
        let failed = |operation: &'static str, source: rustix::io::Errno| match &folder {
            Some(folder) => unreadable_at(
                folder.clone(),
                UnreadKind::Directory,
                operation,
                &access,
                io::Error::from_raw_os_error(source.raw_os_error()),
            ),
            None => Err(environment_errno(operation, &access, source)),
        };
        let entries = match Dir::read_from(&directory) {
            Ok(entries) => entries,
            Err(source) => return failed("reading directory", source).map(Err),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(source) => return failed("reading entry in", source).map(Err),
            };
            let name = entry.file_name().to_bytes();
            if name == b"." || name == b".." {
                continue;
            }
            crate::reads::count_dirents(1);
            if visit(OsStr::from_bytes(name)).is_break() {
                break;
            }
        }
        Ok(Ok(true))
    }

    /// Descends `names` from this vault's root, deciding each name the way the
    /// vault walk decides the entries it descends through.
    ///
    /// One descent serves every caller that reaches a name it did not
    /// enumerate — the subtree frontier, the notation a caller reads in place
    /// of reaching a path, and the kind at the end of one — so a name is passed
    /// on one rule and confirmed in one place. [`pass_component`] is that rule.
    ///
    /// A single multi-component open would resolve the intermediate names in
    /// the kernel, where `O_NOFOLLOW` binds only the last of them.
    fn descend(&self, names: &Path) -> Result<Descent, WalkError> {
        self.descend_with(names, &WalkFaults::entry())
    }

    fn descend_with(&self, names: &Path, faults: &WalkFaults) -> Result<Descent, WalkError> {
        let mut directory = self.root_fd.clone();
        let mut traversed = PathBuf::new();
        let mut listed = PathBuf::new();
        for component in names.components() {
            let name = component.as_os_str();
            traversed.push(name);
            let access = self.root.join(&traversed);
            let path = self.traversed(&traversed);
            match pass_component(self, &directory, name, &path, &access, faults)? {
                Passage::Through(spelling) => listed.push(spelling),
                Passage::Stopped(stop) => return Ok(Descent::Stopped { path, stop }),
            }
            directory = match open_component(&directory, name, &path, &access, faults)? {
                Ok(Some(fd)) => fd,
                Err(fact) => {
                    return Ok(Descent::Stopped {
                        path: fact.path.clone(),
                        stop: Stop::Unlistable(fact),
                    });
                }
                // A directory the descent passed and could not open is a name
                // another writer took away inside this walk's own window.
                Ok(None) => {
                    return Ok(Descent::Stopped {
                        path,
                        stop: Stop::Vanished,
                    });
                }
            };
        }
        Ok(Descent::Reached { directory, listed })
    }

    /// The spelling `directory` lists for `name`, the entry the preceding stat
    /// read as `kind`: on a root that folds, the one its listing holds under
    /// this root's key, or `None` where it holds none; on a root that tells
    /// spellings apart, `name` itself, which the stat has already proven.
    ///
    /// **A folding root asks the entry before it reads the listing.** Where the
    /// folder's volume answers the spelling it stores an entry under
    /// ([`stored_name_at`](crate::stored::stored_name_at)), that one query is
    /// the listing's answer: the volume folds every spelling this root's key
    /// equates, so the entry the stat stood at is the one entry the listing
    /// could hold under the key, and it is listed at its stored spelling. A
    /// stored spelling the key does not read as `name` is a spelling only the
    /// volume resolves, which the listing holds nothing at either. Only a
    /// directory or a regular file is asked, since asking opens the entry; a
    /// link, a special file, and every volume with no such answer read the
    /// listing.
    fn listed_spelling(
        &self,
        directory: &Arc<OwnedFd>,
        name: &OsStr,
        kind: &EntryKind,
        access: &Path,
        faults: &WalkFaults,
    ) -> Result<Option<OsString>, ReachFailure> {
        match self.case_sensitivity() {
            CaseSensitivity::Insensitive => {
                if matches!(kind, EntryKind::Directory | EntryKind::File)
                    && let Some(stored) = crate::stored::stored_name_at(directory.as_fd(), name)
                {
                    return Ok(self.keys_alike(&stored, name).then_some(stored));
                }
                let parent = access.parent().unwrap_or(access);
                let relative = parent.strip_prefix(self.root.as_path()).unwrap_or(parent);
                spelling_in_listing(&self.normalizer, directory, name, access, relative, faults)
                    .map_err(|error| match error {
                        WalkError::Environment {
                            operation,
                            path,
                            source,
                        } if PathOrEnvironment::of(&source) == PathOrEnvironment::Path => {
                            let parent = path.strip_prefix(self.root.as_path()).unwrap_or(&path);
                            if parent.as_os_str().is_empty() {
                                return ReachFailure::Walk(environment(operation, &path, source));
                            }
                            ReachFailure::Unreadable(UnreadableFact {
                                path: self.traversed(parent),
                                operation,
                                cause: source,
                                kind: UnreadKind::Directory,
                            })
                        }
                        error => ReachFailure::Walk(error),
                    })
            }
            CaseSensitivity::Sensitive => Ok(Some(name.to_owned())),
        }
    }

    /// Whether this root's key reads `listed` as `name`.
    fn keys_alike(&self, listed: &OsStr, name: &OsStr) -> bool {
        let mut keys = ChildKeys::under(&self.normalizer, Path::new(""));
        let wanted = keys.of(name.as_bytes()).to_vec();
        keys.of(listed.as_bytes()) == wanted
    }

    /// Whether `name` is one of Norn's shadow basenames on this root.
    fn names_a_shadow(&self, name: &OsStr) -> bool {
        self.normalizer.names_a_shadow(name)
    }

    /// This vault's identity for `relative`, or why that spelling names nothing
    /// inside it.
    fn normalize(&self, relative: &Path) -> Result<NormalizedPath, WalkError> {
        self.normalizer
            .normalize(relative)
            .map_err(|source| WalkError::Path {
                path: relative.to_owned(),
                source,
            })
    }

    /// The identity of a leading run of an already normalized path.
    fn traversed(&self, traversed: &Path) -> NormalizedPath {
        self.normalizer
            .normalize(traversed)
            .expect("a leading run of a normalized path's components is normalized")
    }

    /// This vault carrying a walk's frontier state, with no frontier on it yet.
    fn into_walk(self) -> Walk {
        Walk {
            vault: self,
            stack: Vec::new(),
            skipped: None,
            unlistable: None,
            faults: WalkFaults::entry(),
        }
    }
}

/// The subtree frontier, or the skip that stands in place of it.
enum Frontier {
    Open(Arc<OwnedFd>),
    Unlistable(UnreadableFact),
    Skipped(SkipFact),
}

/// Opens the subtree's frontier, through [`Vault::descend`]: a name the vault
/// walk skips ends the descent at that name's own skip, so a subtree walk reads
/// nothing under a name the vault walk never enters.
///
/// **A component that is not there ends the descent at that name's own
/// vanishing**, the way every other window between two observations of a name
/// ends. The caller reached this subtree from an observation of its own, and a
/// writer editing the vault between that observation and this descent is the
/// vault evolving: the walk reads nothing under the name and says so, so what is
/// stored beneath it converges while the findings there stay withheld.
fn open_subtree(vault: &Vault, subtree: &NormalizedPath) -> Result<Frontier, WalkError> {
    Ok(match vault.descend(subtree.as_path())? {
        Descent::Reached { directory, .. } => Frontier::Open(directory),
        Descent::Stopped {
            stop: Stop::Unlistable(fact),
            ..
        } => Frontier::Unlistable(fact),
        Descent::Stopped {
            path,
            stop: Stop::Skipped(reason),
        } => Frontier::Skipped(SkipFact { path, reason }),
        // A frontier is a directory or it is nothing, so an entry standing
        // where one was named leaves this walk the same nothing an absence
        // does.
        Descent::Stopped { path, .. } => Frontier::Skipped(SkipFact {
            path,
            reason: SkipReason::Vanished,
        }),
    })
}

/// The names above a path's last one: its parent run, empty at the vault root.
fn names_above(path: &NormalizedPath) -> &Path {
    path.as_path().parent().unwrap_or(Path::new(""))
}

/// A path failure carries its own name; resource failures refuse the traversal.
enum ReachFailure {
    /// A normalizer, containment, folder, listing or resource failure.
    Walk(WalkError),
    /// The final name alone could not be stated.
    Unreadable(UnreadableFact),
}

impl From<WalkError> for ReachFailure {
    fn from(error: WalkError) -> Self {
        Self::Walk(error)
    }
}

/// Where a descent through a run of names ended.
enum Descent {
    /// Every name was a directory the descent passed: the last of them, open,
    /// and the run of names at the spellings their directories list.
    Reached {
        directory: Arc<OwnedFd>,
        listed: PathBuf,
    },
    /// A name the descent did not pass, and what it met there.
    Stopped { path: NormalizedPath, stop: Stop },
}

/// What a descent does at one name it reads.
enum Passage {
    /// A directory the descent carries on through, at the spelling its parent
    /// lists.
    Through(OsString),
    /// Where the descent ends.
    Stopped(Stop),
}

/// What ends a descent at one name it reads.
enum Stop {
    /// The component could not be inspected or opened, so nothing below it was read.
    Unlistable(UnreadableFact),
    /// The notation the walk states at this name in place of descending it.
    Skipped(SkipReason),
    /// No name is there.
    Vanished,
    /// An entry the walk reads rather than descends into. Nothing the descent
    /// is reaching for stands below it.
    NotADirectory,
}

/// Reads one name a descent passes through, the way the page reads the entries
/// it descends through.
///
/// **The entry is proven first, so every verdict here is a verdict about an
/// entry.** The page judges names a directory stream handed it, and each of
/// those is a name something stands at. This descent is handed a caller's
/// spelling instead, so it proves an entry is there before it reads the name as
/// a Norn shadow basename or as a symbolic link. A spelling nothing stands at
/// is an absence on any root, and a root that tells two spellings apart holds
/// the shadow name and an ordinary neighbour as two separate names.
///
/// **What proves it depends on what the root folds.** Where spellings are told
/// apart the stat is exact and is the whole proof. Where they are folded the
/// volume resolves spellings this crate reads as other identities, so the stat
/// answers at every one of them and the spelling the parent lists is asked as
/// well: the component stands only where the parent lists an entry this root's
/// key reads as that name — see [`Vault::listed_spelling`], one stored-name
/// query where the volume answers one and otherwise [`spelling_in_listing`],
/// which is O(siblings) in wall time. A spelling only the volume resolves
/// names no document, so the descent reads it as the absence it is.
///
/// A Norn shadow basename is never entered, and a symbolic link is a fact about
/// a name rather than an edge to follow. Absence and a non-directory entry are
/// kept apart because they are two different answers about what stands below:
/// nothing is under a name that is not there, and nothing is under an entry the
/// walk reads either — but only the second is a name a caller can be told
/// about.
#[allow(clippy::disallowed_methods)] // norn-fs owns the vault walk and stat.
fn pass_component(
    vault: &Vault,
    directory: &Arc<OwnedFd>,
    name: &OsStr,
    path: &NormalizedPath,
    access: &Path,
    faults: &WalkFaults,
) -> Result<Passage, WalkError> {
    crate::reads::count_stat();
    let metadata = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(metadata) => metadata,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {
            return Ok(Passage::Stopped(Stop::Vanished));
        }
        Err(source) => {
            return unreadable_at(
                path.clone(),
                UnreadKind::Unknown,
                "stating",
                access,
                io::Error::from_raw_os_error(source.raw_os_error()),
            )
            .map(|fact| Passage::Stopped(Stop::Unlistable(fact)));
        }
    };
    let kind = classify_file_type(FileType::from_raw_mode(metadata.st_mode as _));
    let listed = match vault.listed_spelling(directory, name, &kind, access, faults) {
        Ok(Some(listed)) => listed,
        Ok(None) => return Ok(Passage::Stopped(Stop::Vanished)),
        Err(ReachFailure::Unreadable(fact)) => return Ok(Passage::Stopped(Stop::Unlistable(fact))),
        Err(ReachFailure::Walk(error)) => return Err(error),
    };
    if vault.names_a_shadow(name) {
        return Ok(Passage::Stopped(Stop::Skipped(SkipReason::Shadow)));
    }
    Ok(match kind {
        EntryKind::Directory => Passage::Through(listed),
        EntryKind::File | EntryKind::Special(_) => Passage::Stopped(Stop::NotADirectory),
        EntryKind::Symlink => Passage::Stopped(
            match classify_link(
                &vault.root_fd,
                path.as_path(),
                directory,
                name,
                &vault.normalizer,
            )? {
                Some(kind) => Stop::Skipped(SkipReason::SymbolicLink(kind)),
                None => Stop::Vanished,
            },
        ),
    })
}

/// The spelling `directory` lists for the entry this root reads as `name`, or
/// `None` where it lists no such entry.
///
/// **The listing is the answer a stat cannot give on a root that folds beyond
/// ASCII.** Such a root resolves several spellings of one entry — Unicode case,
/// and the composed and decomposed spellings of one name — while the fold here
/// equates only ASCII case, so a stat stands at spellings this crate reads as
/// other identities. The entry is the one spelling the directory lists, and
/// that is what this asks for.
///
/// The comparison is the root's own key, built by the same [`ChildKeys`] the
/// page builds its keys with, so a name the fold equates is listed here
/// whichever case it is spelled in — and the spelling that comes back is the
/// listing's, which is the one a walk of this tree names the entry at.
///
/// **The cost is one listing per component**, which is O(siblings) in wall
/// time: a directory is read until the entry is found and read whole to
/// establish that none is. Only a folding root whose volume answers no stored
/// name pays it — where a stat is exact the descent never asks, and where the
/// entry answers its stored name the descent asks the entry instead.
#[allow(clippy::disallowed_methods)] // norn-fs owns the vault walk and its listings.
fn spelling_in_listing(
    normalizer: &PathNormalizer,
    directory: &Arc<OwnedFd>,
    name: &OsStr,
    access: &Path,
    relative: &Path,
    faults: &WalkFaults,
) -> Result<Option<OsString>, WalkError> {
    let display = access.parent().unwrap_or(access);
    let mut keys = ChildKeys::under(normalizer, Path::new(""));
    let wanted = keys.of(name.as_bytes()).to_vec();
    let entries = match faults.listing(relative, false) {
        Some(errno) => Err(errno),
        None => Dir::read_from(directory),
    }
    .map_err(|source| environment_errno("reading directory", display, source))?;
    for entry in entries {
        let entry =
            entry.map_err(|source| environment_errno("reading entry in", display, source))?;
        if let Some(source) = faults.listing(relative, true) {
            return Err(environment_errno("reading entry in", display, source));
        }
        let listed = entry.file_name().to_bytes();
        if listed == b"." || listed == b".." {
            continue;
        }
        crate::reads::count_dirents(1);
        if keys.of(listed) == wanted {
            return Ok(Some(OsStr::from_bytes(listed).to_owned()));
        }
    }
    Ok(None)
}

/// Opens one name of a descent as the next directory, or answers that there is
/// no directory at it to open.
fn open_component(
    directory: &Arc<OwnedFd>,
    name: &OsStr,
    path: &NormalizedPath,
    access: &Path,
    faults: &WalkFaults,
) -> Result<Result<Option<Arc<OwnedFd>>, UnreadableFact>, WalkError> {
    let opened = match faults
        .listing(path.as_path(), false)
        .or_else(|| faults.listing(path.as_path(), true))
    {
        Some(errno) => Err(errno),
        None => openat(directory, name, directory_flags(), Mode::empty()),
    };
    match opened {
        Ok(fd) => Ok(Ok(Some(Arc::new(fd)))),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => {
            Ok(Ok(None))
        }
        Err(source) => unreadable_at(
            path.clone(),
            UnreadKind::Directory,
            "opening directory",
            access,
            io::Error::from_raw_os_error(source.raw_os_error()),
        )
        .map(Err),
    }
}

/// A streaming vault walk.
///
/// Any yielded error is terminal: later calls return `None`, so exhaustion can
/// describe a complete inventory only when every preceding item was `Ok`.
pub struct Walk {
    vault: Vault,
    stack: Vec<DirectoryFrontier>,
    skipped: Option<SkipFact>,
    unlistable: Option<UnreadableFact>,
    /// Which of this walk's paging observations a foreign writer's edit stands
    /// in place of. Empty in every process that armed nothing, which is every
    /// process outside the induced-failure suites.
    faults: WalkFaults,
}

impl Iterator for Walk {
    type Item = Result<WalkFact, WalkError>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(fact) = self.unlistable.take() {
            return Some(Ok(WalkFact::Unreadable(fact)));
        }
        if let Some(skipped) = self.skipped.take() {
            return Some(Ok(WalkFact::Skipped(skipped)));
        }
        loop {
            let frontier = self.stack.last_mut()?;
            let pending = match frontier.next_pending(
                &self.vault.root_fd,
                &self.vault.normalizer,
                &self.vault.exclusions,
                &self.faults,
            ) {
                Ok(Some(pending)) => pending,
                Ok(None) => {
                    self.stack.pop();
                    continue;
                }
                Err(WalkError::Environment {
                    operation, source, ..
                }) if !frontier.relative.as_os_str().is_empty()
                    && PathOrEnvironment::of(&source) == PathOrEnvironment::Path =>
                {
                    let path = self.vault.traversed(&frontier.relative);
                    self.stack.pop();
                    return Some(Ok(WalkFact::Unreadable(UnreadableFact {
                        path,
                        operation,
                        cause: source,
                        kind: UnreadKind::Directory,
                    })));
                }
                Err(error) => {
                    self.stack.clear();
                    return Some(Err(error));
                }
            };

            match pending.observed {
                Observed::Unreadable(cause) => {
                    return Some(Ok(WalkFact::Unreadable(UnreadableFact {
                        path: pending.path,
                        operation: "stating",
                        cause,
                        kind: UnreadKind::Unknown,
                    })));
                }
                Observed::Skipped(reason) => {
                    return Some(Ok(WalkFact::Skipped(SkipFact {
                        path: pending.path,
                        reason,
                    })));
                }
                Observed::File(stat) => {
                    return Some(Ok(WalkFact::File(FileFact {
                        root: self.vault.root.clone(),
                        root_fd: self.vault.root_fd.clone(),
                        path: pending.path,
                        stat,
                    })));
                }
                // **The page's stat and this open are two observations of the
                // same name**, and it is the widest of the walk's windows: a
                // page is stat'd whole and its entries are handed out one at a
                // time, so a directory late in a page is opened only after every
                // earlier entry — whole subtrees included — has been read. A
                // writer removing the directory in that span, or replacing it
                // with something that is not one, leaves nothing here to enter,
                // which is the answer a walk begun now gives at that name.
                Observed::Directory => {
                    let access = self.vault.root.join(pending.path.as_path());
                    let opened = match self.faults.listing(pending.path.as_path(), false) {
                        Some(errno) => Err(errno),
                        None => openat(
                            &pending.parent,
                            &pending.name,
                            directory_flags(),
                            Mode::empty(),
                        ),
                    };
                    match opened {
                        Ok(fd) => self
                            .stack
                            .push(DirectoryFrontier::new(Arc::new(fd), pending.path.as_path())),
                        Err(
                            rustix::io::Errno::NOENT
                            | rustix::io::Errno::NOTDIR
                            | rustix::io::Errno::LOOP,
                        ) => {
                            return Some(Ok(WalkFact::Skipped(SkipFact {
                                path: pending.path,
                                reason: SkipReason::Vanished,
                            })));
                        }
                        Err(source) => {
                            let fact = unreadable_at(
                                pending.path,
                                UnreadKind::Directory,
                                "opening directory",
                                &access,
                                io::Error::from_raw_os_error(source.raw_os_error()),
                            );
                            if fact.is_err() {
                                self.stack.clear();
                            }
                            return Some(fact.map(WalkFact::Unreadable));
                        }
                    }
                }
            }
        }
    }
}

impl Walk {
    /// The path ordering proven for this walk's root.
    pub fn case_sensitivity(&self) -> crate::CaseSensitivity {
        self.vault.case_sensitivity()
    }
}

/// One filesystem fact from a walk.
#[derive(Debug)]
pub enum WalkFact {
    /// A non-directory, non-symlink entry, whatever its extension or bytes.
    File(FileFact),
    /// A name whose stat, open or listing failed at this path alone.
    Unreadable(UnreadableFact),
    /// One root Norn deliberately did not enter or read.
    Skipped(SkipFact),
}

impl WalkFact {
    /// The normalized vault-relative identity of this fact.
    pub fn path(&self) -> &NormalizedPath {
        match self {
            Self::File(file) => file.path(),
            Self::Unreadable(unreadable) => unreadable.path(),
            Self::Skipped(skip) => skip.path(),
        }
    }
}

/// A name the filesystem could not read, without an environmental failure.
#[derive(Debug)]
pub struct UnreadableFact {
    path: NormalizedPath,
    operation: &'static str,
    cause: io::Error,
    kind: UnreadKind,
}

/// The kind evidence available when a path failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnreadKind {
    /// The name's stat failed before its kind could be established.
    Unknown,
    /// The name was established as a regular file before the operation failed.
    RegularFile,
    /// The name was established as a directory before opening or listing failed.
    Directory,
}

impl UnreadableFact {
    /// The kind established before the operation failed.
    /// Unknown names and directories may withhold descendants; a regular file
    /// accounts for its own name alone.
    pub fn kind(&self) -> UnreadKind {
        self.kind
    }

    /// The normalized vault-relative name that must remain accounted for.
    pub fn path(&self) -> &NormalizedPath {
        &self.path
    }

    /// The operation the machine could not complete.
    pub fn operation(&self) -> &'static str {
        self.operation
    }

    /// The machine's cause, retained for the path's finding.
    pub fn cause(&self) -> &io::Error {
        &self.cause
    }
}

/// Preserve the evidence that was available without reclassifying a traversal error.
fn unreadable_at(
    path: NormalizedPath,
    kind: UnreadKind,
    operation: &'static str,
    access: &Path,
    cause: io::Error,
) -> Result<UnreadableFact, WalkError> {
    match PathOrEnvironment::of(&cause) {
        PathOrEnvironment::Path => Ok(UnreadableFact {
            path,
            operation,
            cause,
            kind,
        }),
        PathOrEnvironment::Environment => Err(environment(operation, access, cause)),
    }
}

/// A file observed during traversal, before its content is requested.
#[derive(Debug)]
pub struct FileFact {
    root: Arc<PathBuf>,
    root_fd: Arc<OwnedFd>,
    path: NormalizedPath,
    stat: FileStat,
}

impl FileFact {
    /// The normalized vault-relative identity.
    pub fn path(&self) -> &NormalizedPath {
        &self.path
    }

    /// The cheap traversal-time observation. It may prioritize; it concludes
    /// nothing about content.
    pub fn stat(&self) -> &FileStat {
        &self.stat
    }

    /// Opens once, reads the bytes once, and hashes exactly those returned
    /// bytes — or answers that there is no file at this name to read.
    ///
    /// Consuming the fact makes a second read through this observation
    /// unspellable. The returned stat comes from the held descriptor and may
    /// differ from the traversal-time stat if another writer replaced the name.
    ///
    /// The path is resolved from the walk's own root descriptor, so a fact this
    /// walk yielded is read through the tree it walked.
    ///
    /// **A name that has stopped identifying a regular file since it was
    /// yielded is an answer, not a refusal.** Removed, replaced by a link, by a
    /// pipe or by a directory are one answer — *nothing to read here* — because
    /// a walk begun now yields no file at that name in any of those cases
    /// either, so a caller converging on what the tree holds converges the same
    /// way for all of them. Enumeration and open are separate observations of a
    /// tree other writers are editing, and the window between them is ordinary
    /// churn rather than a broken environment.
    ///
    /// A file's failed open, stat or read answers [`Opened::Unreadable`],
    /// carrying the machine's cause without exposing any partial content.
    /// A folder-component path failure answers [`Opened::UnreadableFolder`];
    /// process resource failures remain refusals.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // norn-fs owns vault handles and reads.
    pub fn read_optional(self) -> Result<Opened<ReadFile>, WalkError> {
        self.read_optional_with(&WalkFaults::entry())
    }

    #[allow(clippy::disallowed_methods, clippy::disallowed_types)] // norn-fs owns vault handles and reads.
    fn read_optional_with(self, faults: &WalkFaults) -> Result<Opened<ReadFile>, WalkError> {
        let access = self.root.join(self.path.as_path());
        let fd = match open_regular_at_with(
            self.root_fd.as_fd(),
            self.path.as_path(),
            &access,
            faults,
        ) {
            Ok(Reached::Regular(fd)) => fd,
            Ok(Reached::Nothing(_)) => return Ok(Opened::Nothing),
            Err(OpenError::Folder { at: folder, errno }) => {
                return Ok(Opened::UnreadableFolder {
                    folder,
                    operation: "opening",
                    cause: io::Error::from_raw_os_error(errno.raw_os_error()),
                });
            }
            Err(error @ OpenError::Path { .. }) => {
                return Ok(Opened::Unreadable {
                    operation: error.operation(),
                    cause: error.into_error(),
                });
            }
            Err(error) => return Err(environment(error.operation(), &access, error.into_error())),
        };
        let mut file = fs::File::from(fd);
        crate::reads::count_stat();
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(cause) => return content_failure("stating", &access, cause),
        };
        let (bytes, content_hash) = match read_bytes_and_hash(&mut file, &access) {
            Ok(read) => read,
            Err(cause) => return content_failure("reading", &access, cause),
        };
        Ok(Opened::Read(ReadFile {
            path: self.path,
            stat: stat(&metadata),
            bytes,
            content_hash,
        }))
    }
}

/// Classifies a descriptor failure without exposing partial content.
fn content_failure<T>(
    operation: &'static str,
    path: &Path,
    cause: io::Error,
) -> Result<Opened<T>, WalkError> {
    match PathOrEnvironment::of(&cause) {
        PathOrEnvironment::Path => Ok(Opened::Unreadable { operation, cause }),
        PathOrEnvironment::Environment => Err(environment(operation, path, cause)),
    }
}

/// Bytes and identity produced by one read of one held descriptor.
#[derive(Clone, Debug)]
pub struct ReadFile {
    path: NormalizedPath,
    stat: FileStat,
    bytes: Vec<u8>,
    content_hash: ContentHash,
}

impl ReadFile {
    /// The normalized vault-relative identity whose bytes were read.
    pub fn path(&self) -> &NormalizedPath {
        &self.path
    }

    /// The identity observed through the held file descriptor.
    pub fn stat(&self) -> &FileStat {
        &self.stat
    }

    /// The bytes read in the single filesystem pass.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The SHA-256 computed from exactly [`Self::bytes`].
    pub fn content_hash(&self) -> ContentHash {
        self.content_hash
    }

    /// Splits the observation into the bytes parsers consume and their hash.
    pub fn into_parts(self) -> (Vec<u8>, ContentHash, FileStat) {
        (self.bytes, self.content_hash, self.stat)
    }
}

/// The stat fields the walk's consumers actually use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileStat {
    pub len: u64,
    pub mtime: SystemTime,
    pub identity: Identity,
}

/// What [`Vault::reach`] found at one caller-supplied path: a root the walk
/// states a notation at instead of reading through, or the kind that stands at
/// the end of the path.
///
/// **The two arms are the whole answer, and neither half is available alone.**
/// A refusal is decided before a kind is: a path under an excluded root, under
/// or at a Norn shadow basename, under a symbolic link, or under an entry that
/// is not a directory is [`Reach::Refused`] and no kind is read at it — so a
/// caller cannot see a document the walk refuses to reach. A path the walk does
/// reach is [`Reach::Stands`], and the kind there is the last name's own, with
/// [`PathKind::Missing`] for a name that is not there or a spelling this root's
/// tree does not list.
///
/// **A spelling the fold equates with the listed one stands at the listed
/// one.** On a root that folds ASCII case, a path asked at a spelling its
/// directories no longer render — a report written before a case-only rename
/// of the entry or of a directory above it — names the same entry, and
/// [`Reach::Stands`] carries the spelling a walk of the tree names it at. A
/// consumer converging derived state at that spelling lands what a build from
/// zero lands, whatever spelling the path was asked at.
#[derive(Clone, Debug)]
pub enum Reach {
    /// The root the walk stops at, and the notation it states there.
    Refused(SkipFact),
    /// What stands at the end of the path, and the spelling it stands at.
    Stands {
        /// The last name's own kind.
        kind: PathKind,
        /// Where an entry stands, the path at the spelling this root's tree
        /// lists, each name as its directory renders it; where nothing stands,
        /// the path as asked.
        at: NormalizedPath,
    },
}

/// One root the walk read nothing under, and why.
///
/// Most are roots Norn deliberately does not enter. One is not: a name that went
/// away inside one of the walk's own windows is a root nothing here read either,
/// and it carries the same notation so a consumer holds one rule for both.
#[derive(Clone, Debug)]
pub struct SkipFact {
    path: NormalizedPath,
    reason: SkipReason,
}

impl SkipFact {
    /// The normalized vault-relative root that was skipped.
    pub fn path(&self) -> &NormalizedPath {
        &self.path
    }

    /// Why this root has no descendant facts.
    pub fn reason(&self) -> SkipReason {
        self.reason
    }

    /// Whether `path` is this root or lies beneath it.
    ///
    /// Containment is answered on the vault's proven case behavior, the way
    /// every identity question on that root is. A consumer holding many paths
    /// asks it so that one reading of this root answers for every path the root
    /// already covers.
    pub fn covers(&self, path: &NormalizedPath) -> bool {
        path.starts_with(&self.path)
    }
}

/// Why a root has one notation and no descendant facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkipReason {
    /// A root supplied by the host.
    HostExclusion,
    /// Norn's exact `.norn/tmp` fallback subtree.
    Mechanism,
    /// A name that leads with a dot, which Obsidian ignores and the vault
    /// does not hold: the outermost dot-led segment of a path.
    DotLed,
    /// A place the vault's schema declares outside the vault: the outermost
    /// such place on a path ([`crate::DeclaredExclusion`]).
    Declared,
    /// A Norn shadow basename, read under the root's own case behavior.
    Shadow,
    /// A symbolic link, which is never traversed.
    SymbolicLink(LinkKind),
    /// A device-like entry unsafe to open as document content.
    SpecialFile(FileKind),
    /// A name below an entry the walk reads rather than descends into.
    ///
    /// The walk yields that entry — a document, or its own notation at a name
    /// that is neither file nor directory — and nothing beneath it. So this
    /// root is a spelling the vault holds nothing at, and holds nothing at for
    /// as long as that entry stands.
    ///
    /// [`Vault::reach`] is what states it, for a caller deciding one
    /// name it never enumerated. A walk carries it in no fact of its own: a
    /// frontier is a directory or it is nothing, so a subtree walk named
    /// through such an entry reads nothing at the name and says
    /// [`SkipReason::Vanished`] there.
    UnderAnEntry,
    /// A name another writer took away — or took away and gave to something
    /// else — between two of this walk's observations of it.
    ///
    /// **The walk read nothing at the name**, which is the whole of what this
    /// says. What is stored under it converges on the answer a walk begun now
    /// holds, and a consumer that concludes from enumeration owes this root the
    /// same hold it owes every other one here: nothing this walk did earns
    /// authority over the places beneath a name it never read.
    ///
    /// A name that is not there is this, whatever it is spelled: shadow-ness is
    /// a fact about an entry, so no spelling earns a refusal where no entry
    /// stands.
    Vanished,
}

impl SkipReason {
    /// Whether a walk begun now reaches this root no further than this one did.
    ///
    /// Every reason but [`SkipReason::Vanished`] is a fact about an entry that
    /// stands: an exclusion root, a mechanism subtree, a shadow basename, a
    /// link, a device-like entry, a name below an entry the walk reads rather
    /// than descends into. A derivation started from zero over this tree
    /// refuses each of them the same way, so a consumer converging derived
    /// state against what such a derivation holds may conclude the places
    /// beneath one: they hold nothing, and will hold nothing for as long as the
    /// entry stands.
    ///
    /// A vanished name is the other answer. Nothing was read at it, and what
    /// stands there now is a question this walk never asked — so a consumer
    /// owes the places beneath it the hold [`SkipReason::Vanished`] states.
    pub fn stands(self) -> bool {
        match self {
            Self::HostExclusion
            | Self::Mechanism
            | Self::DotLed
            | Self::Declared
            | Self::Shadow
            | Self::SymbolicLink(_)
            | Self::SpecialFile(_)
            | Self::UnderAnEntry => true,
            Self::Vanished => false,
        }
    }
}

impl From<Excluded> for SkipReason {
    fn from(excluded: Excluded) -> Self {
        match excluded {
            Excluded::Host => Self::HostExclusion,
            Excluded::Mechanism => Self::Mechanism,
            Excluded::DotLed => Self::DotLed,
            Excluded::Declared => Self::Declared,
        }
    }
}

/// What an unsupported symbolic link was observed to name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkKind {
    /// A direct, contained target that is a regular or special file.
    InVaultFile,
    /// A direct, contained directory target.
    InVaultDirectory,
    /// An absent target or a target path containing another symbolic link.
    Dangling,
    /// A lexical target outside the vault root.
    Outbound,
    /// A link or its contained target could not be inspected at this path.
    Unreachable,
}

/// A filesystem entry that is neither a document-like file nor a directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileKind {
    /// A named pipe.
    Fifo,
    /// A Unix-domain socket.
    Socket,
    /// A block device.
    BlockDevice,
    /// A character device.
    CharacterDevice,
    /// Another platform-specific special kind.
    Other,
}

/// A walk or content-read failure, always naming the affected path.
#[derive(Debug)]
pub enum WalkError {
    Normalizer(NormalizerError),
    Path {
        path: PathBuf,
        source: PathError,
    },
    Environment {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

impl From<ExclusionError> for WalkError {
    fn from(error: ExclusionError) -> Self {
        Self::Path {
            path: error.path,
            source: error.source,
        }
    }
}

impl fmt::Display for WalkError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Normalizer(error) => error.fmt(formatter),
            Self::Path { path, source } => {
                write!(formatter, "cannot normalize {}: {source}", path.display())
            }
            Self::Environment {
                operation,
                path,
                source,
            } => write!(formatter, "{operation} {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for WalkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Normalizer(error) => Some(error),
            Self::Path { source, .. } => Some(source),
            Self::Environment { source, .. } => Some(source),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryKind {
    Directory,
    File,
    Symlink,
    Special(FileKind),
}

struct Pending {
    parent: Arc<OwnedFd>,
    name: OsString,
    path: NormalizedPath,
    observed: Observed,
}

/// What the page's stat of one listed name found there.
///
/// Every name a page covers gets one of these, so the page hands back as many
/// entries as it took in and a name that went away is an entry saying so rather
/// than a gap.
enum Observed {
    /// A name whose stat failed at this path alone.
    Unreadable(io::Error),
    /// A directory the walk descends into.
    Directory,
    /// A file, with the stat the page took of it.
    File(FileStat),
    /// A name the walk states a notation for instead of reading.
    Skipped(SkipReason),
}

struct Candidate {
    name: OsString,
    path: NormalizedPath,
    /// The kind the listing named, or nothing where the name was already gone
    /// when the stat that learned its kind ran.
    listed: Option<EntryKind>,
    unreadable: Option<io::Error>,
    sort_key: Vec<u8>,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.sort_key.cmp(&other.sort_key)
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.sort_key == other.sort_key
    }
}

impl Eq for Candidate {}

const FRONTIER_PAGE: usize = 256;

/// The lowest-keyed run of a directory's names one page is choosing from.
///
/// It holds `FRONTIER_PAGE + 1` names: the page's own entries, and one more
/// whose presence is the answer to whether the directory holds anything past
/// them. A max-heap, because the question the listing asks of it once per name
/// is "can this name still get in", and the highest key it holds is what
/// answers that in one comparison.
struct Run {
    kept: std::collections::BinaryHeap<Candidate>,
}

impl Run {
    const CAPACITY: usize = FRONTIER_PAGE + 1;

    fn new() -> Run {
        Run {
            kept: std::collections::BinaryHeap::with_capacity(Self::CAPACITY + 1),
        }
    }

    /// Whether a name whose sort key is at least `floor` can still enter.
    ///
    /// The caller has a lower bound on the name's sort key before it has the
    /// name's identity, and that is enough: a run already holding
    /// `CAPACITY` names at or below that bound cannot take another.
    fn reaches(&self, floor: &[u8]) -> bool {
        self.kept.len() < Self::CAPACITY
            || self
                .kept
                .peek()
                .is_some_and(|highest| floor < highest.sort_key.as_slice())
    }

    fn offer(&mut self, candidate: Candidate) {
        self.kept.push(candidate);
        if self.kept.len() > Self::CAPACITY {
            self.kept.pop();
        }
    }

    /// The run in ascending sort-key order.
    fn ascending(self) -> Vec<Candidate> {
        self.kept.into_sorted_vec()
    }
}

/// Whether a name whose comparison key is `key` can sort past `cursor`.
///
/// A listed name's sort key is its own comparison key, or that key and a
/// separator where the name is a directory the walk descends into — so the key
/// alone is the lowest sort key the name can carry. Both spellings pass a
/// cursor the key itself passes. Where the key does not, only the separator
/// spelling can, and only while the cursor runs on past the key with a byte
/// below the separator; that is at most a handful of the directory's names, and
/// they are the only ones this cannot settle without their kind.
fn can_sort_past(key: &[u8], cursor: &[u8]) -> bool {
    key > cursor
        || (cursor.starts_with(key) && cursor.get(key.len()).is_none_or(|byte| *byte < b'/'))
}

/// Whether a listed name whose comparison key is `key` is worth an identity.
///
/// Two rejections are settled on the key alone, before the name has cost
/// anything else: a name that cannot sort past `cursor` is one an earlier page
/// already handed out, and a name `run` cannot reach is one this page is already
/// full past. Neither can enter the page, so what this answers is what the page
/// spends, never what it holds.
fn worth_identifying(run: &Run, cursor: Option<&[u8]>, key: &[u8]) -> bool {
    cursor.is_none_or(|cursor| can_sort_past(key, cursor)) && run.reaches(key)
}

struct DirectoryFrontier {
    fd: Arc<OwnedFd>,
    relative: PathBuf,
    cursor: Option<Vec<u8>>,
    page: std::vec::IntoIter<Pending>,
    done: bool,
    #[cfg(test)]
    max_page: usize,
    /// How many of the names its listings returned this frontier built an
    /// identity for — the normalized path, the kind the entry holds, and the
    /// sort key the two decide. It is the per-name work a page spends, and it
    /// is what the listing count above it is not: a page lists the whole
    /// directory and identifies only the run it can still reach.
    #[cfg(test)]
    identified: u64,
}

impl DirectoryFrontier {
    fn new(fd: Arc<OwnedFd>, relative: &Path) -> Self {
        Self {
            fd,
            relative: relative.to_owned(),
            cursor: None,
            page: Vec::new().into_iter(),
            done: false,
            #[cfg(test)]
            max_page: 0,
            #[cfg(test)]
            identified: 0,
        }
    }

    /// The next entry this directory holds, paging the directory again where the
    /// page in hand is spent.
    ///
    /// **Every name a page covers comes back as an entry**, so a spent page is a
    /// spent run of names and the cursor it leaves is the last of them. A name
    /// another writer took away inside the page's own window comes back as the
    /// notation saying so rather than as nothing, which is what keeps the run the
    /// page covered and the entries it hands out one list.
    fn next_pending(
        &mut self,
        root_fd: &Arc<OwnedFd>,
        normalizer: &PathNormalizer,
        exclusions: &Exclusions,
        faults: &WalkFaults,
    ) -> Result<Option<Pending>, WalkError> {
        if let Some(item) = self.page.next() {
            return Ok(Some(item));
        }
        if self.done {
            return Ok(None);
        }
        let page = match directory_page(
            root_fd,
            &self.fd,
            &self.relative,
            self.cursor.as_deref(),
            normalizer,
            exclusions,
            faults,
        ) {
            Ok(page) => page,
            Err(error) => {
                self.done = true;
                return Err(error);
            }
        };
        self.done = !page.more;
        #[cfg(test)]
        {
            self.max_page = self.max_page.max(page.pending.len());
            self.identified += page.identified;
        }
        if let Some(covered) = page.covered {
            self.cursor = Some(covered);
        }
        self.page = page.pending.into_iter();
        Ok(self.page.next())
    }
}

/// One bounded page of a directory's entries.
struct Page {
    /// The entries the page holds, in order — one per name it covered.
    pending: Vec<Pending>,
    /// Whether the directory holds names past the ones this page covered.
    more: bool,
    /// The highest sort key this page covered, which is where the next page of
    /// the same directory starts.
    covered: Option<Vec<u8>>,
    /// How many listed names this page built an identity for.
    #[cfg(test)]
    identified: u64,
}

/// One page of `directory`, listed and then stat'd.
///
/// **The listing and the stats are two observations, and the page converges on
/// what the second one holds.** A name the listing returned can be unlinked
/// before its stat runs, and it can be unlinked and taken by an entry of another
/// kind; both are one edit to a tree other writers share, and both are answered
/// the same way — the page read nothing at that name, and states it as
/// [`SkipReason::Vanished`]. That is the answer a walk begun now gives, since it
/// lists no such entry, so a heal reading this page converges on the same state
/// either way.
///
/// **A name stated that way is a name this walk earned nothing over.** The page
/// says so rather than passing the name over in silence, because a consumer that
/// prunes what its enumeration did not account for would otherwise read the
/// silence as a name it had read and found empty. What stands at the name now —
/// the successor of a replacement, or nothing at all — is not this page's to
/// describe: it is a change of the vault's own, reached by the watcher delivery
/// that edit raises or by the next heal that reads the name.
///
/// **A failed path is not an absent name.** A denied stat or failing device
/// yields an unreadable fact at the listed name, so consumers can withhold what
/// they could not read. Process resource failures still end the walk.
///
/// # Every page lists the whole directory, and only the cursor is spared
///
/// A directory stream returns names in no order, so a page that yields the
/// lowest keys the directory still holds has to read every name to find them.
/// Carrying names forward in memory is what would read fewer, and the
/// frontier's memory bound forbids it: a walk's memory is a function of depth
/// and the fixed page size, never of one directory's fan-out. **The listing cost
/// of a wide directory is therefore quadratic in its width, and that is accepted
/// rather than overlooked**: the bar it is accepted up to is authored in this
/// module's own suite, at a stated width, over the dirents a walk reads — and so
/// is the width past which the shape has to change instead.
///
/// **A sorted listing spilled to a file and paged back from would read each name
/// once and keep the memory bound too, so the bound is not what rules it out.**
/// Two properties of a walk are. The first is that a walk takes nothing on the
/// vault: it opens, lists, stats and reads, and writes nowhere. A spill needs a
/// writable place — the vault, which puts the walk's own bookkeeping inside the
/// tree it is inventorying and into the changes the watcher delivers back, or
/// the mechanism root, which makes an inventory refuse on a vault the process
/// may read and may not write beside. A read that can fail for want of write
/// access is a failure class this path does not have. The second is that a
/// spilled listing is one observation replayed: today the names a page acts on
/// came off a stream that page drained itself, so the window between a listing
/// and the stats that answer it is one page wide, and every later page lists the
/// directory as it stands then. A replayed spill widens that window to the whole
/// walk of the directory. The doctrine above still converges every name in it,
/// but the number of names standing in the window goes from one page's worth to
/// the directory's width, and the walk reports reading nothing at names that
/// were there when it looked.
///
/// Those costs are worth paying at a width the rescan cannot serve, which is why
/// the bar states one. They are not worth paying at the width the bar accepts.
///
/// What the listing must not also cost is the *identity* of every name it
/// returns. A name at or below the cursor is one an earlier page already handed
/// out, and a name above every key the run in hand holds cannot get into this
/// one; both are settled on the name's comparison key, which is a fold into a
/// buffer this already owns. Only a name that passes both is worth a normalized
/// path, the stat a type-less listing owes it, and the sort key those decide.
/// On a filesystem whose listing carries no entry type, that stat is the whole
/// per-name cost, so what bounds the identities bounds the stats too.
///
/// On a filesystem whose listing carries no type, a stat can also fail while
/// candidates are being selected. A path failure is retained with its candidate
/// and yielded at the name's sorted position. A resource failure refuses at the
/// page that met it, which is the listing order's to decide.
///
/// # What resumes a directory is a key, not a kernel offset
///
/// Each page opens its own stream over the directory descriptor the frontier
/// holds and reads it from the top; nothing is carried between pages except the
/// highest sort key the last one covered. **No `telldir` cookie or stream
/// offset survives a page**, which is what makes the resumption mean the same
/// thing on every platform this crate builds for — Linux's `getdents64` and
/// macOS's `getdirentries` differ in how an offset behaves across a directory
/// edit, and neither answer is load-bearing here.
///
/// So a directory edited between two pages is answered by the key ordering
/// alone, identically on both, and there are four answers. A name created above
/// the cursor is listed by a later page and walked; a name created at or below
/// it is not seen by this walk, and reaches derived state through the watcher
/// delivery its creation raises or the next heal. A name removed between pages
/// is simply not listed again.
///
/// **The fourth is a name replaced in place by an entry of another kind, and it
/// is the one a single walk can report twice.** A page cannot reject a name
/// whose key runs *into* the cursor rather than past it — the cursor's own name,
/// or a name the cursor extends with a byte below the separator — since a
/// directory of that name sorts above the cursor where the bare name does not.
/// So a name an earlier page handed out as a document, standing as a directory
/// the walk descends into when a later page lists it, is listed again and sorts
/// above the cursor this time: the same walk yields the document at that name
/// and then the documents under it. Both are things this walk read: it read a
/// file there, and it read a tree there afterwards. Nothing prunes either on that
/// account, because the walk accounted for the name; the pair converges through
/// the watcher delivery the replacement raises or the next heal, the same way the
/// three above do. The replacement running the other way — a directory a page
/// descended into, standing as a document when the next page lists it — sorts
/// the survivor at or below the cursor the separator left, so that name is not
/// listed again and the walk reports it once.
///
/// What a single listing owes under a concurrent edit is the platform's
/// own — a name added or removed while one stream is being drained may or may
/// not appear — and that is the same window a walk of any shape stands in.
#[allow(clippy::disallowed_methods)] // norn-fs owns the vault walk and stat.
fn directory_page(
    root_fd: &Arc<OwnedFd>,
    directory: &Arc<OwnedFd>,
    relative: &Path,
    cursor: Option<&[u8]>,
    normalizer: &PathNormalizer,
    exclusions: &Exclusions,
    faults: &WalkFaults,
) -> Result<Page, WalkError> {
    let display = relative;
    let entries = match faults.listing(relative, false) {
        Some(errno) => Err(errno),
        None => Dir::read_from(directory),
    }
    .map_err(|source| environment_errno("reading directory", display, source))?;
    let mut keys = ChildKeys::under(normalizer, relative);
    let mut run = Run::new();
    #[cfg(test)]
    let mut identified = 0;
    for entry in entries {
        let entry =
            entry.map_err(|source| environment_errno("reading entry in", display, source))?;
        if let Some(source) = faults.listing(relative, true) {
            return Err(environment_errno("reading entry in", display, source));
        }
        let listed_name = entry.file_name().to_bytes();
        if listed_name == b"." || listed_name == b".." {
            continue;
        }
        crate::reads::count_dirents(1);
        let key = keys.of(listed_name);
        if !worth_identifying(&run, cursor, key) {
            continue;
        }
        #[cfg(test)]
        {
            identified += 1;
        }
        let name = OsString::from_vec(listed_name.to_vec());
        let relative_path = relative.join(&name);
        let path = normalizer
            .normalize(&relative_path)
            .map_err(|source| WalkError::Path {
                path: relative_path.clone(),
                source,
            })?;
        debug_assert_eq!(
            path.comparison_key().as_bytes(),
            key,
            "the key the rejections above are decided on is the key this path carries"
        );
        // A filesystem whose listing carries no entry type is stat'd to learn
        // one, which opens the same window one call earlier: a name gone by the
        // time this runs is a name this page read nothing at. It is the same
        // doctrine through the same reading, so the two windows cannot answer a
        // deleted name differently — the candidate is taken in either way, and
        // the loop below states it.
        let (listed, unreadable) = if entry.file_type() == FileType::Unknown {
            match stat_listed(directory, &name, &relative_path, Paged::default())? {
                Opened::Read(metadata) => (
                    Some(classify_file_type(FileType::from_raw_mode(
                        metadata.st_mode as _,
                    ))),
                    None,
                ),
                Opened::Nothing => (None, None),
                Opened::UnreadableFolder { .. } => {
                    unreachable!("a single-name stat does not descend")
                }
                Opened::Unreadable { cause, .. } => (None, Some(cause)),
            }
        } else {
            (Some(classify_file_type(entry.file_type())), None)
        };
        let mut sort_key = path.comparison_key().as_bytes().to_vec();
        if listed == Some(EntryKind::Directory)
            && !exclusions.excludes(&path)
            && !normalizer.names_a_shadow(&name)
        {
            sort_key.push(b'/');
        }
        // The separator a descendable directory sorts under is the one thing
        // the key above could not carry, so the cursor is asked again with the
        // sort key in hand.
        if cursor.is_some_and(|cursor| sort_key.as_slice() <= cursor) {
            continue;
        }
        run.offer(Candidate {
            name,
            path,
            listed,
            unreadable,
            sort_key,
        });
    }
    let mut candidates = run.ascending();
    let more = candidates.len() > FRONTIER_PAGE;
    candidates.truncate(FRONTIER_PAGE);
    let covered = candidates.last().map(|last| last.sort_key.clone());

    let mut pending = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        // The sort key is spent: the page's own run of names is what the cursor
        // carries, so nothing past this point reads one entry's key.
        let Candidate {
            name,
            path,
            listed,
            unreadable,
            ..
        } = candidate;
        let relative_path = relative.join(&name);
        let observed = if let Some(cause) = unreadable {
            Observed::Unreadable(cause)
        } else {
            observe_listed(
                root_fd,
                directory,
                &name,
                &relative_path,
                &path,
                listed,
                normalizer,
                exclusions,
                faults,
            )?
        };
        pending.push(Pending {
            parent: directory.clone(),
            name,
            path,
            observed,
        });
    }
    Ok(Page {
        pending,
        more,
        covered,
        #[cfg(test)]
        identified,
    })
}

/// What the page states for one name the listing named.
///
/// The three convergences at this window are all here, and they are one answer:
/// a name already gone when the listing's own stat ran, a name gone when the
/// page's stat runs, and a name holding a kind the listing did not name. The
/// third is the second seen a moment later — the name was unlinked and something
/// took it — so all three say the page read nothing at the name. A symbolic link
/// whose target read meets the same absence is the fourth reading of it, one
/// call further on.
///
/// Everything else is the entry the listing named, classified.
#[allow(clippy::too_many_arguments)] // The whole of one entry's reading, in one place.
fn observe_listed(
    root_fd: &Arc<OwnedFd>,
    directory: &Arc<OwnedFd>,
    name: &OsStr,
    access: &Path,
    path: &NormalizedPath,
    listed: Option<EntryKind>,
    normalizer: &PathNormalizer,
    exclusions: &Exclusions,
    faults: &WalkFaults,
) -> Result<Observed, WalkError> {
    let Some(kind) = listed else {
        return Ok(Observed::Skipped(SkipReason::Vanished));
    };
    let armed = faults.paging(kind);
    let metadata = match stat_listed(directory, name, access, armed)? {
        Opened::Read(metadata) => metadata,
        Opened::Nothing => return Ok(Observed::Skipped(SkipReason::Vanished)),
        Opened::UnreadableFolder { .. } => unreachable!("a single-name stat does not descend"),
        Opened::Unreadable { cause, .. } => return Ok(Observed::Unreadable(cause)),
    };
    let observed_kind = armed
        .observes
        .unwrap_or_else(|| classify_file_type(FileType::from_raw_mode(metadata.st_mode as _)));
    if observed_kind != kind {
        return Ok(Observed::Skipped(SkipReason::Vanished));
    }
    if let Some(reason) = exclusions.reason(path) {
        return Ok(Observed::Skipped(reason.into()));
    }
    if normalizer.names_a_shadow(name) {
        return Ok(Observed::Skipped(SkipReason::Shadow));
    }
    Ok(match kind {
        EntryKind::Symlink => {
            match classify_link(root_fd, path.as_path(), directory, name, normalizer)? {
                Some(link) => Observed::Skipped(SkipReason::SymbolicLink(link)),
                None => Observed::Skipped(SkipReason::Vanished),
            }
        }
        EntryKind::Special(special) => Observed::Skipped(SkipReason::SpecialFile(special)),
        EntryKind::Directory => Observed::Directory,
        EntryKind::File => Observed::File(stat_raw(&metadata)),
    })
}

/// One stat of a name a listing named, taken inside the window that listing
/// opened.
///
/// **Absence is an answer here, never a refusal**, and `armed` is what lets a
/// case reach that answer: the seam hands back the error number the stat meets
/// in place of running, and the reading below is the production one either way.
/// Other path failures answer unreadable; process resource failures still end
/// the walk.
#[allow(clippy::disallowed_methods)] // norn-fs owns the vault walk and stat.
fn stat_listed(
    directory: &Arc<OwnedFd>,
    name: &OsStr,
    access: &Path,
    armed: Paged,
) -> Result<Opened<rustix::fs::Stat>, WalkError> {
    crate::reads::count_stat();
    let observed = match armed.meets {
        Some(errno) => Err(errno),
        None => statat(directory, name, AtFlags::SYMLINK_NOFOLLOW),
    };
    match observed {
        Ok(metadata) => Ok(Opened::Read(metadata)),
        Err(rustix::io::Errno::NOENT) => Ok(Opened::Nothing),
        Err(source) => content_failure(
            "stating",
            access,
            io::Error::from_raw_os_error(source.raw_os_error()),
        ),
    }
}

/// What the link at `name` names, or nothing where the name no longer holds a
/// link.
///
/// **The stat that named this a link and this read of it are two observations.**
/// A writer can unlink the link between them, or replace it with a name that is
/// not a link at all — the reads answer `ENOENT`, `ENOTDIR` and `EINVAL` — and
/// all three say the same thing the rest of the walk's windows say: nothing here
/// read the name. Other path failures leave the link unreachable; process
/// resource failures still refuse.
#[allow(clippy::disallowed_methods)] // norn-fs owns vault links and stat.
fn classify_link(
    root_fd: &Arc<OwnedFd>,
    relative_link: &Path,
    parent: &Arc<OwnedFd>,
    name: &OsStr,
    normalizer: &PathNormalizer,
) -> Result<Option<LinkKind>, WalkError> {
    let read = match WalkFaults::entry().inspecting_link(relative_link) {
        Some(errno) => Err(errno),
        None => readlinkat(parent, name, Vec::new()),
    };
    let target = match read {
        Ok(target) => target,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR | rustix::io::Errno::INVAL) => {
            return Ok(None);
        }
        Err(source) => return unreachable_link("reading link", relative_link, source).map(Some),
    };
    let target = PathBuf::from(OsString::from_vec(target.into_bytes()));
    if target.is_absolute() {
        return Ok(Some(LinkKind::Outbound));
    }
    let Some(relative) = resolve_relative_target(relative_link, &target) else {
        return Ok(Some(LinkKind::Outbound));
    };
    if relative.as_os_str().is_empty() {
        return Ok(Some(LinkKind::InVaultDirectory));
    }
    let relative = normalizer
        .normalize(&relative)
        .expect("the lexical resolver returns a non-empty relative path without parents");
    match inspect_link_target(root_fd, relative.as_path()) {
        Ok(kind) => Ok(Some(kind)),
        Err(source) => unreachable_link("stating link target for", relative_link, source).map(Some),
    }
}

/// A path failure leaves the link's target unknown; resource failures refuse.
fn unreachable_link(
    operation: &'static str,
    path: &Path,
    errno: rustix::io::Errno,
) -> Result<LinkKind, WalkError> {
    let cause = io::Error::from_raw_os_error(errno.raw_os_error());
    match PathOrEnvironment::of(&cause) {
        PathOrEnvironment::Path => Ok(LinkKind::Unreachable),
        PathOrEnvironment::Environment => Err(environment(operation, path, cause)),
    }
}

/// Resolves a link target lexically against the link's vault-relative parent.
/// Crossing above the vault root is outbound; no filesystem name is followed.
fn resolve_relative_target(link: &Path, target: &Path) -> Option<PathBuf> {
    use std::path::Component;

    let mut parts: Vec<_> = link
        .parent()?
        .components()
        .map(|part| part.as_os_str().to_owned())
        .collect();
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_owned()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.into_iter().collect())
}

fn classify_file_type(kind: FileType) -> EntryKind {
    if kind == FileType::Directory {
        EntryKind::Directory
    } else if kind == FileType::RegularFile {
        EntryKind::File
    } else if kind == FileType::Symlink {
        EntryKind::Symlink
    } else if kind == FileType::Fifo {
        EntryKind::Special(FileKind::Fifo)
    } else if kind == FileType::Socket {
        EntryKind::Special(FileKind::Socket)
    } else if kind == FileType::BlockDevice {
        EntryKind::Special(FileKind::BlockDevice)
    } else if kind == FileType::CharacterDevice {
        EntryKind::Special(FileKind::CharacterDevice)
    } else {
        EntryKind::Special(FileKind::Other)
    }
}

fn inspect_link_target(
    root: &Arc<OwnedFd>,
    relative: &Path,
) -> Result<LinkKind, rustix::io::Errno> {
    let mut directory = root.clone();
    let faults = WalkFaults::entry();
    let mut traversed = PathBuf::new();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let name = component.as_os_str();
        traversed.push(name);
        if components.peek().is_some() {
            let opened = match faults
                .listing(&traversed, false)
                .or_else(|| faults.listing(&traversed, true))
            {
                Some(errno) => Err(errno),
                None => openat(&directory, name, directory_flags(), Mode::empty()),
            };
            match opened {
                Ok(fd) => directory = Arc::new(fd),
                Err(
                    rustix::io::Errno::NOENT | rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR,
                ) => return Ok(LinkKind::Dangling),
                Err(error) => return Err(error),
            }
        } else {
            crate::reads::count_stat();
            let observed = match faults.inspecting_link(&traversed) {
                Some(errno) => Err(errno),
                None => statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW),
            };
            return match observed {
                Ok(stat) => match FileType::from_raw_mode(stat.st_mode as _) {
                    FileType::Directory => Ok(LinkKind::InVaultDirectory),
                    FileType::Symlink => Ok(LinkKind::Dangling),
                    _ => Ok(LinkKind::InVaultFile),
                },
                Err(
                    rustix::io::Errno::NOENT | rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR,
                ) => Ok(LinkKind::Dangling),
                Err(error) => Err(error),
            };
        }
    }
    Ok(LinkKind::InVaultDirectory)
}

fn stat(metadata: &fs::Metadata) -> FileStat {
    FileStat {
        len: metadata.len(),
        mtime: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        identity: identity_of(metadata),
    }
}

#[allow(clippy::unnecessary_cast)] // st_dev's native width differs between supported Unix targets.
fn stat_raw(metadata: &rustix::fs::Stat) -> FileStat {
    let mtime = if metadata.st_mtime >= 0 {
        SystemTime::UNIX_EPOCH
            + std::time::Duration::new(metadata.st_mtime as u64, metadata.st_mtime_nsec as u32)
    } else {
        SystemTime::UNIX_EPOCH
    };
    FileStat {
        len: metadata.st_size as u64,
        mtime,
        identity: identity_of_stat(metadata),
    }
}

fn environment_errno(operation: &'static str, path: &Path, source: rustix::io::Errno) -> WalkError {
    environment(
        operation,
        path,
        io::Error::from_raw_os_error(source.raw_os_error()),
    )
}

fn environment(operation: &'static str, path: &Path, source: io::Error) -> WalkError {
    WalkError::Environment {
        operation,
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::faults::{Answer, Stage};
    use super::*;
    use crate::path::CaseSensitivity;
    use crate::scratch::Scratch;
    use norn_testkit::churn::{Folding, runs_where_the_volume_folds};
    use std::io::{Cursor, Read};

    fn walk_armed(root: &Path, armed: &'static [(Stage, Answer)]) -> Walk {
        let mut walk = walk(root, &[]).expect("walk");
        walk.faults = WalkFaults::at(armed);
        walk
    }

    fn paths(walk: Walk) -> Vec<(PathBuf, Option<SkipReason>)> {
        walk.map(|fact| match fact.expect("walk fact") {
            WalkFact::File(file) => (file.path().as_path().to_owned(), None),
            WalkFact::Skipped(skip) => (skip.path().as_path().to_owned(), Some(skip.reason())),
            WalkFact::Unreadable(fact) => panic!("unexpected unreadable fact: {fact:?}"),
        })
        .collect()
    }

    #[track_caller]
    fn folding(root: &Path, case: &str) -> bool {
        runs_where_the_volume_folds(
            match PathNormalizer::detect(root)
                .expect("case behavior")
                .case_sensitivity()
            {
                CaseSensitivity::Insensitive => Folding::Folded,
                CaseSensitivity::Sensitive => Folding::Distinct,
            },
            case,
        )
    }

    fn listed(vault: &Vault, relative: &str) -> Option<Vec<OsString>> {
        let mut names = Vec::new();
        let stood = vault
            .visit_folder_names(Path::new(relative), |name| {
                names.push(name.to_owned());
                ControlFlow::Continue(())
            })
            .expect("a decided folder");
        stood.then_some(names)
    }

    #[test]
    fn unreadable_open_device_and_emfile_outcomes() {
        let scratch = Scratch::new("open-outcomes");
        scratch.place("note.md", b"body");
        let vault = Vault::open(&scratch.at(""), &[]).unwrap();
        let file = || match vault.fact(Path::new("note.md")).unwrap() {
            WalkFact::File(file) => file,
            _ => panic!("a file fact"),
        };

        let denied = file().read_optional_with(&WalkFaults::at(&[(Stage::Open, Answer::Denied)]));
        assert!(
            matches!(denied, Ok(Opened::Unreadable { operation: "opening", cause })
            if cause.raw_os_error() == Some(libc::EACCES))
        );

        let failing = file().read_optional_with(&WalkFaults::at(&[(Stage::Open, Answer::Failing)]));
        assert!(
            matches!(failing, Ok(Opened::Unreadable { operation: "opening", cause })
            if cause.raw_os_error() == Some(libc::EIO))
        );

        let exhausted =
            file().read_optional_with(&WalkFaults::at(&[(Stage::Open, Answer::Exhausted)]));
        assert!(
            matches!(exhausted, Err(WalkError::Environment { source, .. })
            if source.raw_os_error() == Some(libc::EMFILE))
        );
    }

    #[test]
    fn stat_denial_at_ancestor_or_leaf_reports_unknown_unreadable() {
        let scratch = Scratch::new("fact-stat-denied");
        scratch.directory("vault/a/x.md");
        scratch.place("a/x.md/n.md", b"body");
        let note = scratch.place("note.md", b"body");
        let root = scratch.at("");
        let vault = Vault::open(&root, &[]).unwrap();

        let blocked = scratch.at("a");
        scratch.set_mode(&blocked, 0o400);
        #[allow(clippy::disallowed_methods)]
        let denied = fs::symlink_metadata(scratch.at("a/x.md")).is_err();
        if !denied {
            scratch.set_mode(&blocked, 0o755);
            eprintln!("skipped: this account bypasses directory search permissions");
            return;
        }
        let answer = vault.fact(Path::new("a/x.md/n.md"));
        scratch.set_mode(&blocked, 0o755);
        let WalkFact::Unreadable(fact) = answer.unwrap() else {
            panic!("a component whose stat is denied must remain accounted for");
        };
        assert_eq!(fact.path().as_path(), Path::new("a/x.md"));
        assert_eq!(fact.kind(), UnreadKind::Unknown);
        assert_eq!(fact.operation(), "stating");
        assert_eq!(fact.cause().raw_os_error(), Some(libc::EACCES));

        scratch.set_mode(&root, 0o400);
        #[allow(clippy::disallowed_methods)]
        let leaf_denied = fs::symlink_metadata(&note).is_err();
        if leaf_denied {
            let answer = vault.fact(Path::new("note.md"));
            scratch.set_mode(&root, 0o755);
            let WalkFact::Unreadable(fact) = answer.unwrap() else {
                panic!("the final stat did not identify this name's kind");
            };
            assert_eq!(fact.kind(), UnreadKind::Unknown);
            assert_eq!(fact.path().as_path(), Path::new("note.md"));
        } else {
            scratch.set_mode(&root, 0o755);
        }
    }

    #[cfg(feature = "induced-failure")]
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn induced_open_denial_resolves_symlinked_ancestors_preserves_leaf_links_and_regular_kind() {
        let scratch = Scratch::new("open-denied-induced");
        scratch.place("note.md", b"body");
        scratch.place("target.md", b"body");
        std::os::unix::fs::symlink(scratch.path(""), scratch.path("alias")).unwrap();
        std::os::unix::fs::symlink("target.md", scratch.at("link.md")).unwrap();
        let alias = scratch.path("alias/vault");
        let root = fs::canonicalize(scratch.at("")).unwrap();
        let vault = Vault::open(&root, &[]).unwrap();

        let denied = crate::deny_document_opens(&alias.join("note.md"));
        let WalkFact::Unreadable(fact) = vault.fact(Path::new("note.md")).unwrap() else {
            panic!("a denied open through the resolved root");
        };
        assert_eq!(fact.kind(), UnreadKind::RegularFile);
        assert_eq!(fact.path().as_path(), Path::new("note.md"));
        assert_eq!(fact.cause.raw_os_error(), Some(libc::EACCES));
        drop(denied);

        for candidate in [&root, &alias] {
            assert!(matches!(
                Vault::open(candidate, &[])
                    .unwrap()
                    .fact(Path::new("note.md")),
                Ok(WalkFact::File(_))
            ));
        }

        let _link_denied = crate::deny_document_opens(&root.join("link.md"));
        assert!(matches!(
            vault.fact(Path::new("target.md")),
            Ok(WalkFact::File(_))
        ));
    }

    #[test]
    fn walk_order_skips_dot_led_exclusions_nested_norn_and_shadows() {
        let scratch = Scratch::new("walk-order-skips");
        scratch.place("z.md", b"z");
        scratch.place(".hidden.md", b"hidden");
        scratch.directory("vault/.obsidian");
        scratch.place(".obsidian/state.json", b"{}");
        scratch.directory("vault/.norn/tmp/deep");
        scratch.place(".norn/tmp/deep/no.md", b"no");
        scratch.directory("vault/a");
        scratch.place("a/x.bin", &[0xff]);
        scratch.place("a.md", b"a");
        scratch.directory("vault/excluded/deep");
        scratch.place("excluded/deep/no.md", b"no");
        scratch.place("norn-shadow-7-2", b"no");
        scratch.place("norn-shadow-notes.md", b"yes");
        scratch.directory("vault/notes/.norn/tmp");
        scratch.place("notes/.norn/tmp/theirs.md", b"ordinary nested content");

        let facts = paths(walk(&scratch.at(""), &[PathBuf::from("./excluded")]).expect("walk"));
        assert_eq!(
            facts,
            [
                (".hidden.md", Some(SkipReason::DotLed)),
                (".norn", Some(SkipReason::DotLed)),
                (".obsidian", Some(SkipReason::DotLed)),
                ("a.md", None),
                ("a/x.bin", None),
                ("excluded", Some(SkipReason::HostExclusion)),
                ("norn-shadow-7-2", Some(SkipReason::Shadow)),
                ("norn-shadow-notes.md", None),
                ("notes/.norn", Some(SkipReason::DotLed)),
                ("z.md", None),
            ]
            .into_iter()
            .map(|(path, reason)| (PathBuf::from(path), reason))
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn reading_and_hashing_uses_one_forward_pass_and_shares_root_fd() {
        struct Counted {
            inner: Cursor<Vec<u8>>,
            bytes: usize,
        }
        impl Read for Counted {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let read = self.inner.read(buffer)?;
                self.bytes += read;
                Ok(read)
            }
        }

        let mut reader = Counted {
            inner: Cursor::new(b"one pass only".to_vec()),
            bytes: 0,
        };
        let (bytes, hash) =
            read_bytes_and_hash(&mut reader, Path::new("one-pass.md")).expect("one reading");
        assert_eq!(reader.bytes, bytes.len());
        assert_eq!(hash, ContentHash::of(&bytes));

        let scratch = Scratch::new("walk-read-and-fds");
        for index in 0..32 {
            scratch.directory(&format!("vault/{index:04}"));
            scratch.place(&format!("{index:04}/note.md"), b"one observation");
        }
        let files = walk(&scratch.at(""), &[])
            .expect("walk")
            .map(|fact| match fact.expect("fact") {
                WalkFact::File(file) => file,
                WalkFact::Skipped(_) | WalkFact::Unreadable(_) => {
                    panic!("fixture contains readable files")
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 32);
        assert!(
            files
                .iter()
                .all(|file| Arc::ptr_eq(&files[0].root_fd, &file.root_fd))
        );
        let first = files.into_iter().next().unwrap();
        let read = crate::scratch::read(first.read_optional().expect("read"));
        assert_eq!(read.bytes(), b"one observation");
        assert_eq!(read.content_hash(), ContentHash::of(read.bytes()));
        assert_eq!(read.stat().len, read.bytes().len() as u64);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn symbolic_links_classified_by_species_without_following_chains_or_root() {
        let scratch = Scratch::new("walk-links");
        scratch.place("target.md", b"inside file");
        scratch.directory("vault/dir");
        scratch.place("dir/child.md", b"inside directory");
        fs::write(scratch.path("outside.md"), b"outside bytes").expect("outside canary");
        std::os::unix::fs::symlink("target.md", scratch.at("file-link.md")).expect("file link");
        std::os::unix::fs::symlink("dir", scratch.at("dir-link")).expect("directory link");
        std::os::unix::fs::symlink("missing.md", scratch.at("dangling.md")).expect("dangling link");
        std::os::unix::fs::symlink("../outside.md", scratch.at("outbound.md"))
            .expect("outbound link");
        std::os::unix::fs::symlink("outbound.md", scratch.at("chain-first.md"))
            .expect("chain link");
        std::os::unix::fs::symlink(".", scratch.at("root-link")).expect("dot link");
        std::os::unix::fs::symlink("..", scratch.at("dir/parent-link")).expect("parent link");

        let facts = paths(walk(&scratch.at(""), &[]).expect("walk"));
        for (path, kind) in [
            ("dangling.md", LinkKind::Dangling),
            ("dir-link", LinkKind::InVaultDirectory),
            ("file-link.md", LinkKind::InVaultFile),
            ("outbound.md", LinkKind::Outbound),
            ("chain-first.md", LinkKind::Dangling),
            ("root-link", LinkKind::InVaultDirectory),
            ("dir/parent-link", LinkKind::InVaultDirectory),
        ] {
            assert!(
                facts.contains(&(PathBuf::from(path), Some(SkipReason::SymbolicLink(kind)))),
                "{path} -> {kind:?}"
            );
        }
        assert_eq!(
            facts
                .iter()
                .filter(|(path, _)| path == Path::new("dir/child.md"))
                .count(),
            1,
            "the directory link was followed and duplicated its child"
        );

        let root = scratch.at("");
        let normalizer = PathNormalizer::detect(&root).expect("normalizer");
        let root_fd = Arc::new(open(&root, directory_flags(), Mode::empty()).expect("root fd"));
        for name in ["target.md", "never-existed.md"] {
            let observed = classify_link(
                &root_fd,
                Path::new(name),
                &root_fd,
                OsStr::new(name),
                &normalizer,
            )
            .expect("non-link or missing is not a machine failure");
            assert_eq!(observed, None, "{name}");
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn replacing_a_pending_directory_with_an_outbound_link_cannot_escape() {
        let scratch = Scratch::new("walk-directory-swap");
        scratch.place("a.md", b"first");
        scratch.directory("vault/z-pending");
        scratch.place("z-pending/inside.md", b"inside");
        scratch.directory("outside");
        fs::write(scratch.path("outside/canary.md"), b"outside").expect("outside canary");

        let mut facts = walk(&scratch.at(""), &[]).expect("walk");
        assert_eq!(
            facts.next().expect("first").expect("fact").path().as_path(),
            Path::new("a.md")
        );
        fs::remove_dir_all(scratch.at("z-pending")).expect("remove pending directory");
        std::os::unix::fs::symlink("../../outside", scratch.at("z-pending"))
            .expect("replacement link");

        assert_eq!(
            paths(facts),
            vec![(PathBuf::from("z-pending"), Some(SkipReason::Vanished))]
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn special_files_and_deferred_file_races_answer_skip_or_absence_without_blocking() {
        let scratch = Scratch::new("walk-special-and-races");
        let status = std::process::Command::new("mkfifo")
            .arg(scratch.at("pipe"))
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed");
        scratch.place("fifo-race.md", b"first");
        scratch.place("del-race.md", b"first");
        scratch.place("dir-race.md", b"first");

        let mut deferred = Vec::new();
        let mut skips = Vec::new();
        for fact in walk(&scratch.at(""), &[]).expect("walk") {
            match fact.expect("fact") {
                WalkFact::File(file) => deferred.push(file),
                WalkFact::Skipped(skip) => {
                    skips.push((skip.path().as_path().to_owned(), skip.reason()))
                }
                WalkFact::Unreadable(u) => panic!("unexpected unreadable: {u:?}"),
            }
        }
        assert_eq!(
            skips,
            vec![(
                PathBuf::from("pipe"),
                SkipReason::SpecialFile(FileKind::Fifo)
            )]
        );

        fs::remove_file(scratch.at("fifo-race.md")).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(scratch.at("fifo-race.md"))
                .status()
                .unwrap()
                .success()
        );
        fs::remove_file(scratch.at("del-race.md")).unwrap();
        fs::remove_file(scratch.at("dir-race.md")).unwrap();
        fs::create_dir(scratch.at("dir-race.md")).unwrap();

        for file in deferred {
            let path = file.path().as_path().to_owned();
            assert!(
                matches!(file.read_optional().expect("no error"), Opened::Nothing),
                "{path:?}"
            );
        }
    }

    #[test]
    fn page_stat_races_mark_vanished_entries_and_directories_without_losing_siblings() {
        let scratch = Scratch::new("walk-page-races");
        for name in ["a.md", "b.md", "c.md"] {
            scratch.place(name, b"x");
        }
        for answer in [Answer::Vanishes, Answer::Replaced] {
            let facts = paths(walk_armed(
                &scratch.at(""),
                match answer {
                    Answer::Vanishes => &[(Stage::Page, Answer::Vanishes)],
                    Answer::Replaced => &[(Stage::Page, Answer::Replaced)],
                    _ => unreachable!(),
                },
            ));
            assert_eq!(
                facts,
                vec![
                    (PathBuf::from("a.md"), Some(SkipReason::Vanished)),
                    (PathBuf::from("b.md"), None),
                    (PathBuf::from("c.md"), None),
                ]
            );
        }

        let dir_scratch = Scratch::new("walk-page-dir-races");
        dir_scratch.place("a.md", b"x");
        dir_scratch.directory("vault/sub");
        dir_scratch.place("sub/x.md", b"x");
        dir_scratch.place("z.md", b"z");
        for faults in [
            WalkFaults::at(&[(Stage::Page, Answer::Vanishes)])
                .over(super::faults::Reach::Directory),
            WalkFaults::at(&[(Stage::Page, Answer::Replaced)])
                .over(super::faults::Reach::Directory),
        ] {
            let mut w = walk(&dir_scratch.at(""), &[]).expect("walk");
            w.faults = faults;
            assert_eq!(
                paths(w),
                vec![
                    (PathBuf::from("a.md"), None),
                    (PathBuf::from("sub"), Some(SkipReason::Vanished)),
                    (PathBuf::from("z.md"), None),
                ]
            );
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn directory_removed_or_replaced_before_descent_vanishes() {
        for replace_with_file in [false, true] {
            let scratch = Scratch::new("walk-descent-vanish");
            scratch.place("a.md", b"x");
            scratch.directory("vault/z-dir");
            scratch.place("z-dir/inside.md", b"inside");

            let mut w = walk(&scratch.at(""), &[]).expect("walk");
            let first = w.next().expect("first").expect("file");
            assert_eq!(first.path().as_path(), Path::new("a.md"));
            fs::remove_dir_all(scratch.at("z-dir")).unwrap();
            if replace_with_file {
                fs::write(scratch.at("z-dir"), b"a file now").unwrap();
            }
            assert_eq!(
                paths(w),
                vec![(PathBuf::from("z-dir"), Some(SkipReason::Vanished))]
            );
        }
    }

    #[test]
    fn unreadable_directories_midway_listing_and_denied_stat_keep_walk_going() {
        // Directory denied at descent.
        let scratch = Scratch::new("walk-unreadable-seams");
        scratch.place("a.md", b"x");
        scratch.directory("vault/z-dir");
        scratch.place("z-dir/inside.md", b"inside");
        let mut w = walk(&scratch.at(""), &[]).expect("walk");
        w.next().unwrap().unwrap();
        w.faults =
            WalkFaults::at(&[(Stage::List, Answer::Denied)]).at_directory(Path::new("z-dir"));
        let WalkFact::Unreadable(fact) = w.next().unwrap().unwrap() else {
            panic!("expected unreadable directory");
        };
        assert_eq!(fact.path().as_path(), Path::new("z-dir"));
        assert_eq!(fact.kind(), UnreadKind::Directory);
        assert_eq!(fact.cause().raw_os_error(), Some(libc::EACCES));
        assert!(w.next().is_none());

        // Listing fails midway with EIO, later sibling still walked.
        let mid = Scratch::new("walk-listing-fails");
        mid.directory("vault/a-dir");
        mid.place("a-dir/hidden.md", b"hidden");
        mid.place("z.md", b"visible");
        let mut w = walk(&mid.at(""), &[]).unwrap();
        w.faults = WalkFaults::at(&[(Stage::List, Answer::Failing)]);
        let WalkFact::Unreadable(fact) = w.next().unwrap().unwrap() else {
            panic!("failed stream must account for its directory");
        };
        assert_eq!(fact.path().as_path(), Path::new("a-dir"));
        assert_eq!(fact.kind(), UnreadKind::Directory);
        assert_eq!(fact.cause().raw_os_error(), Some(libc::EIO));
        assert_eq!(
            w.next().unwrap().unwrap().path().as_path(),
            Path::new("z.md")
        );
        assert!(w.next().is_none());

        // Reach denied ancestor reports the ancestor directory.
        let vault = Vault::open(&mid.at(""), &[]).unwrap();
        let faults = WalkFaults::at(&[(Stage::List, Answer::Denied)]);
        let Err(ReachFailure::Unreadable(fact)) =
            vault.reach_inner_with(Path::new("a-dir/hidden.md"), &faults)
        else {
            panic!("ancestor must answer unreadable");
        };
        assert_eq!(fact.path().as_path(), Path::new("a-dir"));
        assert_eq!(fact.kind(), UnreadKind::Directory);
        assert_eq!(fact.cause().raw_os_error(), Some(libc::EACCES));

        // Page entry stat denied reports Unknown and continues to siblings.
        let stat_scratch = Scratch::new("walk-page-denied");
        for name in ["a.md", "b.md", "c.md"] {
            stat_scratch.place(name, b"x");
        }
        let mut facts = walk_armed(&stat_scratch.at(""), &[(Stage::Page, Answer::Denied)]);
        let WalkFact::Unreadable(unreadable) = facts.next().unwrap().unwrap() else {
            panic!("expected unreadable fact");
        };
        assert_eq!(unreadable.path().as_path(), Path::new("a.md"));
        assert_eq!(unreadable.operation(), "stating");
        assert_eq!(unreadable.kind(), UnreadKind::Unknown);
        assert_eq!(unreadable.cause().raw_os_error(), Some(libc::EACCES));
        assert_eq!(
            facts
                .map(|fact| fact.unwrap().path().as_path().to_owned())
                .collect::<Vec<_>>(),
            [PathBuf::from("b.md"), PathBuf::from("c.md")]
        );
    }

    #[test]
    fn permission_denied_directory_file_and_ancestor_report_unreadable() {
        // Blocked directory during walk.
        let scratch = Scratch::new("walk-perm-dir");
        scratch.place("a.md", b"first");
        let blocked = scratch.directory("vault/z-blocked");
        scratch.place("z-blocked/no.md", b"unreadable");
        scratch.set_mode(&blocked, 0o000);
        #[allow(clippy::disallowed_methods)]
        let actually_blocked = fs::read_dir(&blocked).is_err();
        let mut facts = walk(&scratch.at(""), &[]).expect("walk");
        if !actually_blocked {
            facts.faults = WalkFaults::at(&[(Stage::List, Answer::Denied)]);
        }
        assert_eq!(
            facts.next().unwrap().unwrap().path().as_path(),
            Path::new("a.md")
        );
        let WalkFact::Unreadable(fact) = facts.next().unwrap().unwrap() else {
            panic!("expected directory fact");
        };
        assert_eq!(fact.path().as_path(), Path::new("z-blocked"));
        assert_eq!(fact.kind(), UnreadKind::Directory);
        assert!(facts.next().is_none());
        scratch.set_mode(&blocked, 0o755);

        // Denied ancestor when reading a previously enumerated file fact.
        let anc_scratch = Scratch::new("walk-perm-ancestor");
        let folder = anc_scratch.directory("vault/folder");
        anc_scratch.place("folder/note.md", b"present");
        let file = walk(&anc_scratch.at(""), &[])
            .expect("walk")
            .find_map(|f| match f.expect("fact") {
                WalkFact::File(file) => Some(file),
                _ => None,
            })
            .expect("one file");
        anc_scratch.set_mode(&folder, 0o000);
        #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
        let anc_blocked = fs::File::open(anc_scratch.at("folder/note.md")).is_err();
        let outcome = if anc_blocked {
            file.read_optional()
        } else {
            file.read_optional_with(&WalkFaults::at(&[(Stage::List, Answer::Denied)]))
        };
        anc_scratch.set_mode(&folder, 0o755);
        let Ok(Opened::UnreadableFolder {
            folder: reported,
            operation,
            cause,
        }) = outcome
        else {
            panic!("folder must answer unreadable");
        };
        assert_eq!(reported, Path::new("folder"));
        assert_eq!(operation, "opening");
        assert_eq!(cause.raw_os_error(), Some(libc::EACCES));

        // Unreadable present file (when account honors mode 000).
        let file_scratch = Scratch::new("walk-perm-file");
        let blocked_file = file_scratch.place("blocked.md", b"present");
        file_scratch.set_mode(&blocked_file, 0o000);
        #[allow(clippy::disallowed_methods, clippy::disallowed_types)]
        if fs::File::open(&blocked_file).is_err() {
            let WalkFact::File(file) = walk(&file_scratch.at(""), &[])
                .expect("walk")
                .next()
                .unwrap()
                .unwrap()
            else {
                panic!("present file must be a file fact");
            };
            let answer = file.read_optional();
            file_scratch.set_mode(&blocked_file, 0o600);
            assert!(
                matches!(answer, Ok(Opened::Unreadable { cause, .. }) if cause.raw_os_error() == Some(libc::EACCES))
            );
        } else {
            file_scratch.set_mode(&blocked_file, 0o600);
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn paging_boundaries_preserve_vanished_names_shared_stems_and_replacements() {
        // Vanished first entry does not hide or duplicate across the page boundary.
        let vanished = Scratch::new("walk-page-vanishes-wide");
        for index in 0..(FRONTIER_PAGE + 1) {
            vanished.place(&format!("{index:04}.md"), b"x");
        }
        let mut expected: Vec<(PathBuf, Option<SkipReason>)> =
            vec![(PathBuf::from("0000.md"), Some(SkipReason::Vanished))];
        expected.extend(
            (1..(FRONTIER_PAGE + 1)).map(|index| (PathBuf::from(format!("{index:04}.md")), None)),
        );
        assert_eq!(
            paths(walk_armed(
                &vanished.at(""),
                &[(Stage::Page, Answer::Vanishes)],
            )),
            expected
        );

        // Directory sharing stem with page-boundary file sorts after it and is not dropped.
        let stem = Scratch::new("walk-page-boundary-stem");
        for index in 0..(FRONTIER_PAGE - 1) {
            stem.place(&format!("a{index:04}.md"), b"x");
        }
        stem.place("note.md", b"last");
        stem.directory("vault/note");
        stem.place("note/inner.md", b"inner");
        stem.place("zz.md", b"past");
        let mut expected: Vec<(PathBuf, Option<SkipReason>)> = (0..(FRONTIER_PAGE - 1))
            .map(|index| (PathBuf::from(format!("a{index:04}.md")), None))
            .collect();
        expected.push((PathBuf::from("note.md"), None));
        expected.push((PathBuf::from("note/inner.md"), None));
        expected.push((PathBuf::from("zz.md"), None));
        assert_eq!(paths(walk(&stem.at(""), &[]).expect("walk")), expected);

        // Boundary file replaced by a directory between pages yields both document and subtree.
        let replaced = Scratch::new("walk-page-boundary-replacement");
        for index in 0..FRONTIER_PAGE {
            replaced.place(&format!("{index:05}.md"), b"x");
        }
        replaced.place("zzzzz.md", b"past");
        let boundary = format!("{:05}.md", FRONTIER_PAGE - 1);
        let mut w = walk(&replaced.at(""), &[]).expect("walk");
        let first_page: Vec<PathBuf> = w
            .by_ref()
            .take(FRONTIER_PAGE)
            .map(|fact| match fact.expect("fact") {
                WalkFact::File(file) => file.path().as_path().to_owned(),
                other => panic!("unexpected fact: {other:?}"),
            })
            .collect();
        assert_eq!(
            first_page.last().map(PathBuf::as_path),
            Some(Path::new(&boundary))
        );
        fs::remove_file(replaced.at(&boundary)).unwrap();
        replaced.directory(&format!("vault/{boundary}"));
        replaced.place(&format!("{boundary}/inner.md"), b"inner");
        assert_eq!(
            paths(w),
            vec![
                (PathBuf::from(format!("{boundary}/inner.md")), None),
                (PathBuf::from("zzzzz.md"), None),
            ]
        );
    }

    #[test]
    fn a_page_stops_identifying_a_name_its_run_is_already_full_past() {
        let paths = PathNormalizer::for_sensitivity(CaseSensitivity::Sensitive);
        let candidate = |name: &str| {
            let path = paths
                .normalize(Path::new(name))
                .expect("a vault-relative name");
            let sort_key = path.comparison_key().as_bytes().to_vec();
            Candidate {
                name: OsString::from(name),
                path,
                listed: Some(EntryKind::File),
                unreadable: None,
                sort_key,
            }
        };

        let mut run = Run::new();
        for index in 0..Run::CAPACITY {
            let name = format!("{index:05}.md");
            assert!(worth_identifying(&run, None, name.as_bytes()));
            run.offer(candidate(&name));
        }

        assert!(!worth_identifying(&run, None, b"99999.md"));
        assert!(worth_identifying(&run, None, b"00100.md"));
        assert!(!worth_identifying(&run, Some(b"00100.md"), b"00099.md"));
        assert!(worth_identifying(&run, Some(b"00100.md"), b"00100.md"));
    }

    const WIDE_BAR_WIDTH: usize = 10_000;
    const WIDE_BAR_DIRENTS: u64 = 400_000;
    const WIDE_BAR_IDENTITIES: u64 = 200_359;

    #[test]
    fn a_wide_directory_pages_inside_its_listing_identity_and_memory_bars() {
        let scratch = Scratch::new("walk-wide-paging-cost");
        for index in 0..WIDE_BAR_WIDTH {
            scratch.place(&format!("{index:05}.md"), b"x");
        }
        let normalizer = PathNormalizer::detect(&scratch.at("")).expect("normalizer");
        let root_fd =
            Arc::new(open(scratch.at(""), directory_flags(), Mode::empty()).expect("root fd"));
        let exclusions = Exclusions::new(&normalizer, &[]).expect("no host roots");
        let mut frontier = DirectoryFrontier::new(root_fd.clone(), Path::new(""));

        let window = crate::reads::ReadWindow::open();
        let mut yielded = 0;
        while frontier
            .next_pending(&root_fd, &normalizer, &exclusions, &WalkFaults::default())
            .expect("page")
            .is_some()
        {
            yielded += 1;
            assert!(frontier.max_page <= FRONTIER_PAGE);
        }
        let tally = window.finish();

        assert_eq!(yielded, WIDE_BAR_WIDTH);
        assert!(
            tally.walk_dirents <= WIDE_BAR_DIRENTS,
            "paging {WIDE_BAR_WIDTH} entries read {} dirents > {WIDE_BAR_DIRENTS}",
            tally.walk_dirents,
        );
        assert!(
            frontier.identified <= WIDE_BAR_IDENTITIES,
            "paging {WIDE_BAR_WIDTH} entries identified {} names > {WIDE_BAR_IDENTITIES}",
            frontier.identified,
        );
    }

    #[test]
    fn subtree_walk_missing_non_dir_and_shadow_roots() {
        let scratch = Scratch::new("walk-subtree-roots");
        scratch.place("keep.md", b"keep");
        scratch.place("file.md", b"a file, not a directory");
        scratch.directory("vault/norn-shadow-4-1");
        scratch.place("norn-shadow-4-1/note.md", b"body");

        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("gone"), &[]).expect("walk")),
            vec![(PathBuf::from("gone"), Some(SkipReason::Vanished))]
        );
        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("file.md/under"), &[]).expect("walk")),
            vec![(PathBuf::from("file.md"), Some(SkipReason::Vanished))]
        );
        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("norn-shadow-3-3"), &[]).expect("walk")),
            vec![(PathBuf::from("norn-shadow-3-3"), Some(SkipReason::Vanished))]
        );
        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("norn-shadow-4-1"), &[]).expect("walk")),
            vec![(PathBuf::from("norn-shadow-4-1"), Some(SkipReason::Shadow))]
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn subtree_walk_preserves_vault_exclusions_dot_led_and_link_containment() {
        let scratch = Scratch::new("walk-subtree-contracts");
        scratch.directory("vault/notes/.norn/tmp");
        scratch.place("notes/.norn/tmp/theirs.md", b"nested");
        scratch.place("notes/today.md", b"today");
        scratch.place("outside.md", b"outside");
        scratch.directory("vault/.norn/tmp/deep");
        scratch.place(".norn/tmp/deep/staged", b"staged");
        scratch.directory("vault/excluded/deep");
        scratch.place("excluded/deep/no.md", b"no");
        scratch.directory("vault/real/sub");
        scratch.place("real/sub/doc.md", b"doc");
        std::os::unix::fs::symlink("real", scratch.at("link")).expect("link");
        std::os::unix::fs::symlink("../outside.md", scratch.at("notes/up.md")).expect("up link");

        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("notes"), &[]).expect("walk")),
            vec![
                (PathBuf::from("notes/.norn"), Some(SkipReason::DotLed)),
                (PathBuf::from("notes/today.md"), None),
                (
                    PathBuf::from("notes/up.md"),
                    Some(SkipReason::SymbolicLink(LinkKind::InVaultFile))
                ),
            ]
        );
        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new(".norn"), &[]).expect("walk")),
            vec![(PathBuf::from(".norn"), Some(SkipReason::DotLed))]
        );
        assert_eq!(
            paths(
                walk_subtree(
                    &scratch.at(""),
                    Path::new("excluded/deep"),
                    &[PathBuf::from("excluded")],
                )
                .expect("walk")
            ),
            vec![(
                PathBuf::from("excluded/deep"),
                Some(SkipReason::HostExclusion)
            )]
        );
        let linked = vec![(
            PathBuf::from("link"),
            Some(SkipReason::SymbolicLink(LinkKind::InVaultDirectory)),
        )];
        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("link/sub"), &[]).expect("walk")),
            linked
        );
        assert_eq!(
            paths(walk_subtree(&scratch.at(""), Path::new("link"), &[]).expect("walk")),
            linked
        );
    }

    #[test]
    fn folding_volume_subtree_and_reach_respect_ascii_fold_and_listed_spellings() {
        let scratch = Scratch::new("walk-folding-volume");
        let root = scratch.at("");
        if !folding(
            &root,
            "folding_volume_subtree_and_reach_respect_ascii_fold_and_listed_spellings",
        ) {
            return;
        }
        scratch.directory("vault/\u{c9}clair");
        scratch.place("\u{c9}clair/note.md", b"body");
        scratch.directory("vault/Notes/DEEP");
        scratch.place("Notes/DEEP/Note.md", b"body");

        assert_eq!(
            paths(walk_subtree(&root, Path::new("\u{e9}clair"), &[]).expect("walk")),
            vec![(PathBuf::from("\u{e9}clair"), Some(SkipReason::Vanished))]
        );
        assert_eq!(
            paths(walk_subtree(&root, Path::new("\u{e9}clair/note.md"), &[]).expect("walk")),
            vec![(PathBuf::from("\u{e9}clair"), Some(SkipReason::Vanished))]
        );
        assert_eq!(
            paths(walk_subtree(&root, Path::new("\u{c9}clair"), &[]).expect("walk")),
            vec![(PathBuf::from("\u{c9}clair/note.md"), None)]
        );
        assert_eq!(
            paths(walk_subtree(&root, Path::new("notes"), &[]).expect("walk")),
            vec![(PathBuf::from("notes/DEEP/Note.md"), None)]
        );
        assert_eq!(
            paths(walk_subtree(&root, Path::new("notes/DEEP/Note.md"), &[]).expect("walk")),
            vec![(
                PathBuf::from("notes/DEEP/Note.md"),
                Some(SkipReason::Vanished)
            )]
        );

        let decomposed = "e\u{301}clair";
        if scratch.exists(&scratch.at(decomposed)) {
            assert_eq!(
                paths(walk_subtree(&root, Path::new(decomposed), &[]).expect("walk")),
                vec![(PathBuf::from(decomposed), Some(SkipReason::Vanished))]
            );
        }

        let vault = Vault::open(&root, &[]).expect("vault");
        for (asked, kind, at) in [
            (
                "notes/deep/note.md",
                PathKind::RegularFile,
                "Notes/DEEP/Note.md",
            ),
            (
                "NOTES/Deep/NOTE.md",
                PathKind::RegularFile,
                "Notes/DEEP/Note.md",
            ),
            ("notes/deep", PathKind::Directory, "Notes/DEEP"),
            (
                "notes/deep/gone.md",
                PathKind::Missing,
                "notes/deep/gone.md",
            ),
        ] {
            let Reach::Stands {
                kind: reached,
                at: spelled,
            } = vault.reach(Path::new(asked)).expect("decided")
            else {
                panic!("walk reaches {asked}");
            };
            assert_eq!(
                (reached, spelled.as_path()),
                (kind, Path::new(at)),
                "{asked}"
            );
        }
    }

    #[test]
    fn descent_listing_costs_on_sensitive_and_folding_roots() {
        let scratch = Scratch::new("walk-descent-costs");
        scratch.directory("vault/Notes/deep");
        scratch.place("Notes/deep/note.md", b"body");
        scratch.place("CAF\u{c9}.md", b"body");
        let root = scratch.at("");
        let root_fd = Arc::new(open(&root, directory_flags(), Mode::empty()).expect("root fd"));

        // Case-sensitive root reads zero dirents to descend and reach.
        let sensitive = Vault {
            root: Arc::new(root.clone()),
            root_fd: root_fd.clone(),
            normalizer: PathNormalizer::for_sensitivity(CaseSensitivity::Sensitive),
            exclusions: Exclusions::new(
                &PathNormalizer::for_sensitivity(CaseSensitivity::Sensitive),
                &[],
            )
            .unwrap(),
        };
        let subtree = sensitive.normalize(Path::new("Notes")).unwrap();
        let window = crate::reads::ReadWindow::open();
        let frontier = open_subtree(&sensitive, &subtree).unwrap();
        let Reach::Stands { kind, .. } = sensitive.reach(Path::new("Notes/deep/note.md")).unwrap()
        else {
            panic!("expected stands");
        };
        let tally = window.finish();
        assert!(matches!(frontier, Frontier::Open(_)));
        assert_eq!(kind, PathKind::RegularFile);
        assert_eq!(tally.walk_dirents, 0);

        // Folding root confirms each component once (stored-name queries on macOS, listings elsewhere).
        let folding_scratch = Scratch::new("walk-descent-folding-cost");
        folding_scratch.directory("vault/notes/deep");
        folding_scratch.place("notes/deep/note.md", b"body");
        let froot = folding_scratch.at("");
        let folding_vault = Vault {
            root: Arc::new(froot.clone()),
            root_fd: Arc::new(open(&froot, directory_flags(), Mode::empty()).unwrap()),
            normalizer: PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive),
            exclusions: Exclusions::new(
                &PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive),
                &[],
            )
            .unwrap(),
        };
        let window = crate::reads::ReadWindow::open();
        let reached = folding_vault
            .reach(Path::new("notes/deep/note.md"))
            .unwrap();
        let tally = window.finish();
        assert!(matches!(
            reached,
            Reach::Stands {
                kind: PathKind::RegularFile,
                ..
            }
        ));
        let expected = if cfg!(target_os = "macos") {
            (3, 0)
        } else {
            (0, 3)
        };
        assert_eq!((tally.name_queries, tally.walk_dirents), expected);

        // Listing confirmation uses ASCII fold key, not non-ASCII folding.
        let normalizer = PathNormalizer::for_sensitivity(CaseSensitivity::Insensitive);
        for (spelling, expected_listed) in [
            ("Notes", Some("Notes")),
            ("notes", Some("Notes")),
            ("CAF\u{c9}.md", Some("CAF\u{c9}.md")),
            ("caf\u{e9}.md", None),
            ("gone.md", None),
        ] {
            assert_eq!(
                spelling_in_listing(
                    &normalizer,
                    &root_fd,
                    OsStr::new(spelling),
                    &scratch.at(spelling),
                    Path::new(""),
                    &WalkFaults::default(),
                )
                .unwrap()
                .as_deref(),
                expected_listed.map(OsStr::new),
                "{spelling}"
            );
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn vault_reach_decides_skips_missing_and_under_entry_paths() {
        let scratch = Scratch::new("vault-reach");
        scratch.directory("vault/dir/norn-shadow-7-2");
        scratch.directory("vault/real");
        scratch.directory("vault/excluded/deep");
        scratch.place("dir/norn-shadow-7-2/note.md", b"body");
        scratch.place("dir/plain.md", b"body");
        scratch.place("real/note.md", b"body");
        scratch.place("excluded/deep/note.md", b"body");
        std::os::unix::fs::symlink("../real", scratch.at("dir/link")).expect("link");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(scratch.at("pipe"))
                .status()
                .unwrap()
                .success()
        );

        let vault = Vault::open(&scratch.at(""), &[PathBuf::from("excluded")]).expect("vault");
        let proved = PathNormalizer::detect(&scratch.at("")).unwrap();
        assert_eq!(
            vault.normalizer().case_sensitivity(),
            proved.case_sensitivity()
        );
        assert_eq!(
            vault.normalizer().normalize(Path::new("./dir/plain.md")),
            proved.normalize(Path::new("dir/plain.md"))
        );

        let refusal = |relative: &str| match vault.reach(Path::new(relative)).unwrap() {
            Reach::Refused(fact) => Ok((fact.path().as_path().to_owned(), fact.reason())),
            Reach::Stands { kind, .. } => Err(kind),
        };
        assert_eq!(
            refusal("dir/norn-shadow-7-2/note.md"),
            Ok((PathBuf::from("dir/norn-shadow-7-2"), SkipReason::Shadow))
        );
        assert_eq!(
            refusal("dir/norn-shadow-7-2"),
            Ok((PathBuf::from("dir/norn-shadow-7-2"), SkipReason::Shadow))
        );
        assert_eq!(
            refusal("dir/link/note.md"),
            Ok((
                PathBuf::from("dir/link"),
                SkipReason::SymbolicLink(LinkKind::InVaultDirectory)
            ))
        );
        assert_eq!(
            refusal("dir/link/norn-shadow-1-1"),
            Ok((
                PathBuf::from("dir/link"),
                SkipReason::SymbolicLink(LinkKind::InVaultDirectory)
            ))
        );
        assert_eq!(
            refusal("excluded/deep/note.md"),
            Ok((PathBuf::from("excluded"), SkipReason::HostExclusion))
        );
        for blocked in [
            "dir/plain.md/under.md",
            "pipe/under.md",
            "dir/plain.md/a/b.md",
        ] {
            assert_eq!(
                refusal(blocked),
                Ok((PathBuf::from(blocked), SkipReason::UnderAnEntry)),
                "{blocked}"
            );
        }
        assert_eq!(refusal("dir/plain.md"), Err(PathKind::RegularFile));
        assert_eq!(refusal("dir"), Err(PathKind::Directory));
        for absent in [
            "gone",
            "gone/note.md",
            "gone/norn-shadow-1-1",
            "norn-shadow-3-3/x.md",
            "dir/norn-shadow-9-9",
        ] {
            assert_eq!(refusal(absent), Err(PathKind::Missing), "{absent}");
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn vault_visit_folder_names_lists_root_subfolders_and_stops_on_break() {
        let scratch = Scratch::new("vault-folder-names");
        scratch.directory("vault/dir/sub/deep");
        scratch.directory("vault/dir/empty");
        scratch.directory("vault/excluded");
        scratch.place("a.md", b"a");
        scratch.place("dir/a.md", b"a");
        scratch.place("dir/b.md", b"b");
        scratch.place("dir/sub/deep/b.md", b"b");
        scratch.place("excluded/c.md", b"c");
        std::os::unix::fs::symlink("../excluded", scratch.at("dir/link")).expect("link");

        let vault = Vault::open(&scratch.at(""), &[PathBuf::from("excluded")]).expect("vault");
        let names = |relative: &str| {
            listed(&vault, relative).map(|mut names| {
                names.sort();
                names
            })
        };
        let os = |names: &[&str]| names.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(names(""), Some(os(&["a.md", "dir", "excluded"])));
        assert_eq!(
            names("dir"),
            Some(os(&["a.md", "b.md", "empty", "link", "sub"]))
        );
        assert_eq!(names("dir/empty"), Some(Vec::new()));
        assert_eq!(names("dir/sub"), Some(os(&["deep"])));
        for non_folder in [
            "dir/gone",
            "dir/a.md",
            "dir/a.md/under",
            "dir/link",
            "excluded",
        ] {
            assert_eq!(names(non_folder), None, "{non_folder}");
        }

        let mut visited = 0;
        let stood = vault
            .visit_folder_names(Path::new("dir"), |_| {
                visited += 1;
                ControlFlow::Break(())
            })
            .expect("folder");
        assert!(stood);
        assert_eq!(visited, 1);
    }

    #[test]
    fn a_shadow_basename_is_refused_under_the_root_s_own_case_behavior() {
        let scratch = Scratch::new("walk-shadow-case");
        scratch.directory("vault/NORN-SHADOW-7-2");
        scratch.place("NORN-SHADOW-7-2/note.md", b"body");
        scratch.place("plain.md", b"body");

        let facts = paths(walk(&scratch.at(""), &[]).expect("walk"));
        let vault = Vault::open(&scratch.at(""), &[]).expect("a vault");
        let spelled_lower = match vault.reach(Path::new("norn-shadow-7-2/note.md")).unwrap() {
            Reach::Refused(fact) => Some(fact.reason()),
            Reach::Stands { .. } => None,
        };
        if vault.case_sensitivity() == CaseSensitivity::Sensitive {
            assert!(facts.contains(&(PathBuf::from("NORN-SHADOW-7-2/note.md"), None)));
            assert_eq!(spelled_lower, None);
            return;
        }
        assert_eq!(
            facts,
            vec![
                (PathBuf::from("NORN-SHADOW-7-2"), Some(SkipReason::Shadow)),
                (PathBuf::from("plain.md"), None),
            ]
        );
        assert_eq!(spelled_lower, Some(SkipReason::Shadow));
    }
}
