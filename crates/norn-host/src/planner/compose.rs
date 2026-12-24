//! Composition: each target's after-bytes from its before-bytes and the
//! operations touching it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use norn_fs::NormalizedPath;
use norn_text::RewriteSkip;
use norn_wire::{
    ContentHash, ControlFile, DocumentPath, FileState, LinkFamily, LinkRewrite, Operation,
    OperationKind,
};

use super::control::{control_path, unreadable_as_role};
use super::edit::{self, ListWrites};
use super::lineage::{Carried, Lineage};
use super::links::{self, wire_family};
use super::view::{Body, Entry, VaultView, document_path, identity_of, wire_hash};
use crate::derivation::{decodes, document_links};

/// What composing a plan's operations came to.
pub(crate) struct Composition {
    /// One per file an operation touches, by the spelling the plan writes it
    /// at.
    pub(crate) targets: BTreeMap<DocumentPath, ComposedTarget>,
    /// The spelling each identity the plan touches was read at, whose target
    /// carries what the vault held there before the plan.
    pub(crate) read_at: BTreeMap<NormalizedPath, DocumentPath>,
    /// Each operation that did not resolve against the state it met.
    pub(crate) unresolvable: Vec<Unresolvable>,
    /// Each link a cascade's rewrite matched and left as written, in the
    /// order the cascades composed.
    pub(crate) skipped: Vec<Skipped>,
    /// Each link a holder's rewrites left as written without matching any of
    /// them, at an address one of them writes, in the order the holders
    /// composed.
    pub(crate) kept: Vec<Kept>,
}

/// A link no rewrite of its holder's batch matched, written at an address a
/// rewrite of that batch respells another link to.
///
/// **Why it is named.** The change set keys a link by its holder, syntax and
/// address, so this link and the one respelled to its address are one key,
/// and every link under a key a rewrite writes reads as written. The
/// forecast says of a link the cascade left behind, or left for its
/// ambiguity, why it stayed; this names the key that still holds such a
/// link beside a written one, so its change of meaning is said. Keyed as
/// [`Skipped`] is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Kept {
    pub(crate) holder: DocumentPath,
    pub(crate) syntax: LinkFamily,
    pub(crate) address: String,
}

/// A link a cascade's rewrite matched and the text layer left as written.
///
/// **Keyed as the change set keys it**: the holder at the spelling the plan
/// writes it, the syntax, and the address the link is still written with —
/// the rewrite's `from`. The link keeps its entry in the plan's resolution
/// change set, and the forecast says why it stayed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Skipped {
    pub(crate) holder: DocumentPath,
    pub(crate) syntax: LinkFamily,
    pub(crate) address: String,
    pub(crate) reason: RewriteSkip,
}

impl Composition {
    /// What the vault held at `identity` before the plan, where the plan
    /// touches it.
    pub(crate) fn before(&self, identity: &NormalizedPath) -> Option<&FileState> {
        let spelling = self.read_at.get(identity)?;
        Some(&self.targets[spelling].before)
    }
}

/// One file's two sides.
pub(crate) struct ComposedTarget {
    /// What the file held before the plan.
    pub(crate) before: FileState,
    /// What it holds after.
    pub(crate) after: After,
}

/// What a file holds after the plan, as composition leaves it.
///
/// **A document a move carries byte for byte is never held here.** Which
/// documents those are is the plan's one rule ([`Carried`]). Its content is
/// another file's before-state, unchanged, so it is named by where it stood
/// and the state it stood at — the hash of its bytes and whether they
/// decode — and nothing here reads its bytes: not composition, which only
/// puts it somewhere; not the plan's transitions, which carry that state;
/// and not the change set, which reads the links it holds from the store's
/// index where the index read it at that hash, or from the file read whole
/// once where it did not (`super::links::CarriedLinks`). A document an edit,
/// a link rewrite or a cascade lands on is no carried one: it is read whole
/// and held ([`After::Bytes`]).
#[derive(Clone, Debug)]
pub(crate) enum After {
    /// No file stands there.
    Absent,
    /// These bytes.
    Bytes(Arc<[u8]>),
    /// The bytes the document at `from` held before the plan, at `state`,
    /// unread.
    Carried {
        /// The before-state of the file the content was read at.
        state: FileState,
        /// That file, at the spelling the plan writes it.
        from: DocumentPath,
    },
}

impl After {
    /// Whether a file stands there.
    pub(crate) fn stands(&self) -> bool {
        !matches!(self, After::Absent)
    }

    /// The state the file is at: read from the bytes where they are held
    /// ([`holding`]), and the carried before-state otherwise, which no bytes
    /// are read to know.
    pub(crate) fn state(&self) -> FileState {
        match self {
            After::Absent => FileState::absent(),
            After::Bytes(bytes) => holding(bytes, content_hash(bytes)),
            After::Carried { state, .. } => state.clone(),
        }
    }

    /// Whether the post-state decodes as a document, without hashing bytes.
    pub(crate) fn is_document(&self) -> bool {
        match self {
            After::Absent => false,
            After::Bytes(bytes) => crate::derivation::decodes(bytes),
            After::Carried { state, .. } => state.is_document(),
        }
    }
}

/// An operation that met a state it cannot act on.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Unresolvable {
    /// Its position in the plan's operation list.
    pub(crate) position: usize,
    /// Why, in words.
    pub(crate) detail: String,
}

/// Compose `operations`, taken in `order`, over what `view` holds.
///
/// **A cascade composes after every operation.** An operation and its link
/// cascade are one operation, but each of the cascade's rewrites is an edit
/// in place of a holder named at the spelling it holds after the plan, so
/// the rewrites of every operation that acted compose once all operations
/// have: a holder another operation edits is rewritten on its final bytes,
/// and a link a moved document holds is rewritten at its destination.
/// Planning read each link a cascade rewrites from exactly those bytes, so
/// generating a cascade and composing it are one function of the same state.
///
/// **A holder's rewrites compose as one batch.** Every rewrite naming one
/// holder, whichever operation's cascade carries it, is composed by one call
/// over the holder's final bytes ([`edit::rewritten`]), each link matched as
/// those bytes write it, so no rewrite respells a link another one wrote and
/// the order the operations compose in says nothing about what a holder
/// reads. A cascade naming a holder that holds no document leaves its
/// operation unresolvable whole, its rewrites composing nowhere, since
/// planning names only holders that stand; and a holder whose batch the text
/// layer cannot prove within its reads ([`norn_text::REWRITE_PROOF_READS`])
/// leaves every operation writing into it unresolvable, the detail telling
/// its author to send fewer at once.
///
/// **An authored link rewrite joins its holder's batch.** A `rewrite_link`
/// names its document where the plan leaves it, as a cascade's rewrite
/// does, and composes in the same batch as every cascade rewrite naming that
/// document. It must match: where no document stands there, or no link of
/// its syntax there is written `from`, it is unresolvable, as an edit whose
/// text does not occur is, rather than landing as a change of nothing. One
/// matching a link the text layer leaves as written, or respelling a link to
/// what it already holds, acts, and its document may land found.
/// **Name rewrites precede address cascades.** All acted anchor operations
/// of one holder share one parse and proof, and so do its tag operations.
/// A refused proof is searched by halving over the same starting bytes. Individually
/// refused operations keep their position and detail; survivors compose again as one
/// batch over those bytes. A set with no individual refusal is refused whole.
pub(crate) fn compose<V: VaultView>(
    operations: &[Operation],
    order: &[usize],
    view: &V,
) -> Result<Composition, V::Error> {
    compose_writing(operations, order, view, ListWrites::Items)
}

/// [`compose`], every list an operation writes written as `lists` says.
pub(crate) fn compose_writing<V: VaultView>(
    operations: &[Operation],
    order: &[usize],
    view: &V,
    lists: ListWrites,
) -> Result<Composition, V::Error> {
    let lineage = Lineage::of(operations, order, view.normalizer());
    let carried = Carried::of(operations, &lineage, view.normalizer());
    let mut vault = Simulated::over(view, carried, lists);
    let mut unresolvable = Vec::new();
    for &position in order {
        if let Err(detail) = vault.apply(&operations[position].kind)? {
            unresolvable.push(Unresolvable { position, detail });
        }
    }
    let failed: std::collections::BTreeSet<usize> = unresolvable
        .iter()
        .map(|unresolvable: &Unresolvable| unresolvable.position)
        .collect();
    let acted = || order.iter().filter(|position| !failed.contains(position));
    // Name rewrites edit holders where the plan leaves them, before address
    // cascades match those holders' final text.
    let mut names: BTreeMap<(DocumentPath, &'static str), Vec<usize>> = BTreeMap::new();
    for &position in acted() {
        let kind = &operations[position].kind;
        let path = match kind {
            OperationKind::RewriteAnchor { path, .. } | OperationKind::RewriteTag { path, .. } => {
                path
            }
            _ => continue,
        };
        match vault.standing(path)? {
            Ok(spelling) => names
                .entry((spelling, kind.name()))
                .or_default()
                .push(position),
            Err(detail) => unresolvable.push(Unresolvable { position, detail }),
        }
    }
    for ((spelling, _), positions) in names {
        let mut bytes = match vault.held(&spelling) {
            Ok(bytes) => bytes,
            Err(detail) => {
                unresolvable.extend(positions.into_iter().map(|position| Unresolvable {
                    position,
                    detail: detail.clone(),
                }));
                continue;
            }
        };
        let outcomes = edit::compose_set(&mut bytes, &positions, &mut |bytes, positions| {
            let kinds: Vec<_> = positions
                .iter()
                .map(|&position| &operations[position].kind)
                .collect();
            edit::rewritten_names(&kinds, bytes, lists)
        });
        let acted = outcomes.iter().any(Result::is_ok);
        for (position, outcome) in positions.into_iter().zip(outcomes) {
            if let Err(reason) = outcome {
                unresolvable.push(Unresolvable {
                    position,
                    detail: reason.detail(&operations[position].kind),
                });
            }
        }
        // A holder none of whose name rewrites acts keeps its target as it was.
        if acted {
            vault.target(&spelling).after = After::Bytes(bytes);
        }
    }
    // Each authored link rewrite, as the rewrite it writes into its holder's
    // batch.
    let authored: Vec<(usize, LinkRewrite)> = acted()
        .filter_map(|&position| match &operations[position].kind {
            OperationKind::RewriteLink {
                path,
                syntax,
                from,
                to,
            } => Some((
                position,
                LinkRewrite::new(path.clone(), *syntax, from.clone(), to.clone()),
            )),
            _ => None,
        })
        .collect();
    // Each holder's rewrites, and the positions of the operations carrying
    // them.
    let mut holders: BTreeMap<DocumentPath, (Vec<&LinkRewrite>, Vec<usize>)> = BTreeMap::new();
    for &position in acted() {
        match vault.holders(&operations[position].cascade)? {
            Ok(named) => {
                for (holder, rewrite) in named {
                    let (rewrites, carriers) = holders.entry(holder).or_default();
                    rewrites.push(rewrite);
                    carriers.push(position);
                }
            }
            Err(detail) => unresolvable.push(Unresolvable { position, detail }),
        }
    }
    for (position, rewrite) in &authored {
        match vault.matching(rewrite)? {
            Ok(holder) => {
                let (rewrites, carriers) = holders.entry(holder).or_default();
                rewrites.push(rewrite);
                carriers.push(*position);
            }
            Err(detail) => unresolvable.push(Unresolvable {
                position: *position,
                detail,
            }),
        }
    }
    for (holder, (rewrites, mut carriers)) in holders {
        // A holder's bytes are held and its batch proven, but for a file
        // gone or changed while the plan was read ([`Simulated::held`]) or a
        // batch the text layer cannot prove within its reads
        // ([`Simulated::rewrite`]): then every operation writing into it is
        // left out, as one whose text no longer occurs.
        if let Err(detail) = vault.rewrite(&holder, &rewrites) {
            carriers.sort_unstable();
            carriers.dedup();
            unresolvable.extend(carriers.into_iter().map(|position| Unresolvable {
                position,
                detail: detail.clone(),
            }));
        }
    }
    Ok(Composition {
        targets: vault.targets,
        read_at: vault.read_at,
        unresolvable,
        skipped: vault.skipped,
        kept: vault.kept,
    })
}

/// The files the plan touches, each as it stood before and as it stands so
/// far, over the view the before-states are read from.
///
/// **A file is its identity.** Every name an operation carries is normalized
/// by the view's one rule, so two spellings of one file — on a root that
/// folds case, `A.md` and `a.md` — are one file,
/// held at the spelling the tree lists. The one act that gives an identity a
/// second spelling is a case-only rename, which writes the file at its new
/// spelling and takes it away at its old one.
struct Simulated<'view, V> {
    view: &'view V,
    /// The files the plan carries byte for byte, read streamed and never
    /// held ([`Carried`]).
    carried: Carried,
    /// How each list written is spelled.
    lists: ListWrites,
    targets: BTreeMap<DocumentPath, ComposedTarget>,
    /// The spelling each identity was first read at.
    read_at: BTreeMap<NormalizedPath, DocumentPath>,
    /// The spelling each identity stands at now: where it was read, or where a
    /// case-only rename moved it.
    spelled: BTreeMap<NormalizedPath, DocumentPath>,
    /// How many documents stand so far beneath each folder identity, so
    /// whether a name is a folder the plan makes is one lookup however large
    /// the plan.
    standing_below: BTreeMap<NormalizedPath, usize>,
    /// The spelling each folder identity was first given by a document
    /// standing beneath it: the tree's, or the one an operation made it at.
    /// Publication makes a folder before the create it is made for and
    /// removes none until the end, so a folder keeps that spelling for the
    /// whole plan. The spelling is kept even when a later operation of the
    /// plan removes the document that gave it, so no publication makes the
    /// folder: a second spelling is then refused where it could have stood,
    /// which costs the author a re-plan and never a wrong transition.
    folder_spelled: BTreeMap<NormalizedPath, PathBuf>,
    /// Each link a cascade's rewrite left as written, so far.
    skipped: Vec<Skipped>,
    /// Each link a holder's batch kept at an address it writes, so far.
    kept: Vec<Kept>,
}

/// Why one operation cannot act on the state it met, in words.
pub(crate) type Unresolved = String;

/// Each rewrite of a cascade beside the spelling of the holder it names.
type HeldRewrites<'c> = Vec<(DocumentPath, &'c LinkRewrite)>;

/// Where one name an operation carries leads.
enum Place {
    /// A file the plan composes, at the spelling it is written at.
    File(NormalizedPath, DocumentPath),
    /// A place no document is read from or made at, and why.
    NoFile(Unresolved),
}

impl<'view, V: VaultView> Simulated<'view, V> {
    fn over(view: &'view V, carried: Carried, lists: ListWrites) -> Self {
        Simulated {
            view,
            carried,
            lists,
            targets: BTreeMap::new(),
            read_at: BTreeMap::new(),
            spelled: BTreeMap::new(),
            standing_below: BTreeMap::new(),
            folder_spelled: BTreeMap::new(),
            skipped: Vec::new(),
            kept: Vec::new(),
        }
    }

    /// Where `path` leads, reading its before-state the first time the plan
    /// touches its identity.
    ///
    /// **A control file is no place a document operation leads to**, whatever
    /// the vault holds there: the vault schema and config are written whole
    /// by `write_control_file` alone ([`super::control`]), so an edit, a
    /// create, a removal or a move naming either path, or a name beneath
    /// either — which would make a control file's path a folder — does not
    /// resolve. The schema path a registration names elsewhere in the vault
    /// is a place the vault's walk does not enter, with every name beneath
    /// it, which the view answers as blocked.
    ///
    /// **The plan's one rule decides what is held** ([`Carried`]): a file
    /// the plan carries byte for byte is read streamed and carried unread
    /// ([`After::Carried`]) wherever its moves take it, whatever the view
    /// hands back, and every other file is read whole and held. A file the
    /// view cannot hand whole at the state it first read — one that changed
    /// between a streamed read of it and this whole one
    /// ([`super::view::Remembered`]) — is carried at that first state too,
    /// so an edit landing on it does not resolve ([`Self::held`]).
    fn place(&mut self, path: &DocumentPath) -> Result<Place, V::Error> {
        let identity = identity_of(self.view.normalizer(), path);
        if let Some((file, beneath)) = self.control_file_at(&identity) {
            let role = match file {
                ControlFile::Schema => "schema",
                ControlFile::Config => "config",
            };
            return Ok(Place::NoFile(if beneath {
                format!(
                    "`{path}` lies beneath the vault {role}'s path, a control file's place no document operation reaches"
                )
            } else {
                format!(
                    "`{path}` is the vault {role}, a control file no document operation writes: `write_control_file` writes it whole"
                )
            }));
        }
        if let Some(spelling) = self.spelled.get(&identity) {
            return Ok(Place::File(identity, spelling.clone()));
        }
        let carried = self.carried.carries(&identity);
        let entry = if carried {
            self.view.streamed_entry(&identity)?
        } else {
            self.view.entry(&identity)?
        };
        let (spelling, before, after) = match entry {
            Entry::Document { at, hash, body } => {
                let before = standing(&body, hash);
                let after = match body {
                    Body::Held(bytes) if !carried => After::Bytes(bytes),
                    Body::Held(_) | Body::Streamed { .. } => After::Carried {
                        state: before.clone(),
                        from: at.clone(),
                    },
                };
                (at, before, after)
            }
            Entry::Absent { at } => (at, FileState::absent(), After::Absent),
            Entry::Folder => {
                return Ok(Place::NoFile(format!(
                    "a folder stands at `{path}`, where a document would be"
                )));
            }
            Entry::Blocked { detail, .. } => return Ok(Place::NoFile(detail)),
        };
        self.targets.insert(
            spelling.clone(),
            ComposedTarget {
                before,
                after: After::Absent,
            },
        );
        self.set_after(&spelling, after);
        self.read_at.insert(identity.clone(), spelling.clone());
        self.spelled.insert(identity.clone(), spelling.clone());
        Ok(Place::File(identity, spelling))
    }

    /// The role of the control file `identity` names or lies beneath, and
    /// whether it lies beneath, under the vault's identity rule, so no
    /// spelling of a control file's path — or of a name beneath it, which
    /// would make that path a folder — reaches it as a document.
    fn control_file_at(&self, identity: &NormalizedPath) -> Option<(ControlFile, bool)> {
        let normalizer = self.view.normalizer();
        identity
            .as_path()
            .ancestors()
            .filter(|at| !at.as_os_str().is_empty())
            .enumerate()
            .find_map(|(depth, at)| {
                let at = normalizer.normalize(at).ok()?;
                [ControlFile::Schema, ControlFile::Config]
                    .into_iter()
                    .find(|&file| identity_of(normalizer, control_path(file)) == at)
                    .map(|file| (file, depth > 0))
            })
    }

    /// The document standing so far at the file `path` leads to, or why none
    /// does.
    fn standing(
        &mut self,
        path: &DocumentPath,
    ) -> Result<Result<DocumentPath, Unresolved>, V::Error> {
        Ok(match self.place(path)? {
            Place::NoFile(detail) => Err(detail),
            Place::File(_, spelling) if self.targets[&spelling].after.stands() => Ok(spelling),
            Place::File(..) => Err(format!("no document stands at `{path}`")),
        })
    }

    /// The bytes the document standing at `spelling` holds so far, or why
    /// they cannot be had.
    ///
    /// **An edit composes only on bytes held.** An edit, an authored link
    /// rewrite and a cascade's rewrite each compose from the bytes, and the
    /// plan's one rule reads whole every file one of them lands on
    /// ([`Carried`]), so the document they meet holds its bytes. One carried
    /// instead is a file the view could not hand whole at the state it first
    /// read ([`Self::place`]): it changed while the plan was read, and the
    /// operation does not resolve on it.
    fn held(&mut self, spelling: &DocumentPath) -> Result<Arc<[u8]>, Unresolved> {
        match &self.targets[spelling].after {
            After::Bytes(bytes) => Ok(bytes.clone()),
            After::Absent => Err(format!("no document stands at `{spelling}`")),
            After::Carried { from, .. } => {
                debug_assert!(
                    !self
                        .carried
                        .carries(&identity_of(self.view.normalizer(), from)),
                    "an edit lands on `{from}`, which the plan's rule carries unread"
                );
                Err(format!("`{from}` changed while the plan was read"))
            }
        }
    }

    /// The file a document can be put at for `path`, or why none can: the
    /// name holds a document, a folder the plan makes, or lies beneath a
    /// document; or `path` spells a folder above it differently from the tree
    /// or from the operation that made it.
    fn vacant(
        &mut self,
        path: &DocumentPath,
    ) -> Result<Result<DocumentPath, Unresolved>, V::Error> {
        let (identity, spelling) = match self.place(path)? {
            Place::NoFile(detail) => return Ok(Err(detail)),
            Place::File(identity, spelling) => (identity, spelling),
        };
        if self.targets[&spelling].after.stands() {
            return Ok(Err(format!("a document stands at `{path}`")));
        }
        if let Some(above) = self.document_above(&identity) {
            return Ok(Err(format!(
                "`{path}` lies beneath the document the plan puts at `{above}`"
            )));
        }
        if self
            .standing_below
            .get(&identity)
            .is_some_and(|&count| count > 0)
        {
            return Ok(Err(format!(
                "a folder stands at `{path}`, where the plan puts a document beneath it"
            )));
        }
        if let Some(made) = self.folder_spelled_otherwise(&identity) {
            return Ok(Err(format!(
                "`{path}` runs through the folder the plan puts at `{}`: a document is put at the spelling its folder already has, and a folder's change of case is not planned",
                made.display()
            )));
        }
        if spelling.as_str() != spelled_as_asked(&identity) {
            return Ok(Err(format!(
                "`{path}` is spelled `{spelling}` in the vault: a document is put at the spelling the vault lists, and a folder's change of case is not planned"
            )));
        }
        Ok(Ok(spelling))
    }

    /// The document standing so far at a folder above `identity`.
    fn document_above(&self, identity: &NormalizedPath) -> Option<&DocumentPath> {
        identity
            .as_path()
            .ancestors()
            .skip(1)
            .filter(|above| !above.as_os_str().is_empty())
            .filter_map(|above| self.view.normalizer().normalize(above).ok())
            .filter_map(|above| self.spelled.get(&above))
            .find(|spelling| self.targets[*spelling].after.stands())
    }

    /// The spelling of a folder above `identity` that this plan has given
    /// another spelling than `identity` asks for.
    fn folder_spelled_otherwise(&self, identity: &NormalizedPath) -> Option<&PathBuf> {
        identity
            .as_path()
            .ancestors()
            .skip(1)
            .filter(|above| !above.as_os_str().is_empty())
            .find_map(|above| {
                let folder = self.view.normalizer().normalize(above).ok()?;
                self.folder_spelled
                    .get(&folder)
                    .filter(|made| made.as_path() != above)
            })
    }

    /// Set what the file at `spelling` holds so far, counting it beneath
    /// every folder above it while a document stands there.
    fn set_after(&mut self, spelling: &DocumentPath, after: After) {
        let target = self.target(spelling);
        let change = match (target.after.stands(), after.stands()) {
            (false, true) => Some(true),
            (true, false) => Some(false),
            _ => None,
        };
        target.after = after;
        let Some(arrives) = change else {
            return;
        };
        for above in Path::new(spelling.as_str()).ancestors().skip(1) {
            if above.as_os_str().is_empty() {
                break;
            }
            let Ok(folder) = self.view.normalizer().normalize(above) else {
                continue;
            };
            if arrives {
                self.folder_spelled
                    .entry(folder.clone())
                    .or_insert_with(|| above.to_owned());
            }
            let count = self.standing_below.entry(folder).or_default();
            if arrives {
                *count += 1;
            } else {
                *count -= 1;
            }
        }
    }

    /// Act on `kind`, or say why it cannot act, leaving the state as it was.
    fn apply(&mut self, kind: &OperationKind) -> Result<Result<(), Unresolved>, V::Error> {
        Ok(match kind {
            OperationKind::CreateDocument { path, content } => {
                self.vacant(path)?.map(|spelling| {
                    self.set_after(&spelling, After::Bytes(Arc::from(content.as_bytes())));
                })
            }
            OperationKind::StrReplace {
                path,
                old_str,
                new_str,
            } => match self.standing(path)? {
                Err(detail) => Err(detail),
                Ok(spelling) => match self.held(&spelling) {
                    Err(detail) => Err(detail),
                    Ok(bytes) => replace_once(&bytes, old_str, new_str).map(|replaced| {
                        self.target(&spelling).after = After::Bytes(replaced);
                    }),
                },
            },
            OperationKind::MoveDocument { from, to } => self.move_document(from, to)?,
            // What becomes of the links naming the document is its link
            // cascade's, which composes after every operation, and planning's
            // to judge (`super::cascade`): the removal is the same whatever
            // the delete says of them.
            OperationKind::DeleteDocument { path, .. } => {
                self.standing(path)?.map(|spelling| {
                    self.set_after(&spelling, After::Absent);
                })
            }
            // A wikilink rewrite touches nothing itself: what it writes is
            // its cascade, which composes after every operation, and which
            // wikilinks it retargets is planning's to judge
            // (`super::cascade`).
            OperationKind::RewriteWikilink { .. } => Ok(()),
            // An authored link rewrite composes with its holder's batch,
            // after every operation, where the plan leaves its document
            // ([`compose`]).
            OperationKind::RewriteLink { .. }
            | OperationKind::RewriteAnchor { .. }
            | OperationKind::RewriteTag { .. } => Ok(()),
            // Planning expands a folder move into the document moves it
            // makes before anything composes (`super::expand`), so only a
            // plan resolved without expansion meets one here, which the
            // applier refuses first as an unexpanded target.
            OperationKind::MoveFolder { from, .. } => Err(format!(
                "the folder move from `{from}` is planned only as the document moves it expands into, and was not expanded"
            )),
            // Planning expands a creation by rule into the `create_document`
            // its rule makes before anything composes (`super::rule`), so
            // only a plan resolved without expansion meets one here, which
            // the applier refuses first as an unexpanded rule.
            OperationKind::CreateByRule { .. } => Err(
                "a creation by rule is planned only as the `create_document` it expands into, and was not expanded"
                    .to_string(),
            ),
            OperationKind::SetFrontmatter { .. }
            | OperationKind::RemoveFrontmatter { .. }
            | OperationKind::RenameFrontmatter { .. }
            | OperationKind::PushFrontmatter { .. }
            | OperationKind::PopFrontmatter { .. }
            | OperationKind::ReplaceBody { .. }
            | OperationKind::ReplaceSection { .. }
            | OperationKind::AppendToSection { .. }
            | OperationKind::DeleteSection { .. }
            | OperationKind::InsertBeforeHeading { .. }
            | OperationKind::InsertAfterHeading { .. } => self.edit_in_place(kind)?,
            OperationKind::WriteControlFile { file, content } => {
                self.write_control_file(*file, content)?
            }
        })
    }

    /// Write the control file `file` whole, holding `content`: created where
    /// it is absent, replaced where it stands.
    ///
    /// **A control file is read as one, never as a document**
    /// ([`VaultView::control_entry`]), at the one path its role is named at
    /// ([`control_path`]), which the view reads where the role lives — the
    /// schema where the registration reads it — and its content
    /// must read as its role's model
    /// ([`unreadable_as_role`]): a write the next reload would refuse does
    /// not resolve. No folder is counted for it, since no document of the
    /// plan stands beside it.
    fn write_control_file(
        &mut self,
        file: ControlFile,
        content: &str,
    ) -> Result<Result<(), Unresolved>, V::Error> {
        if let Some(detail) = unreadable_as_role(file, content.as_bytes()) {
            return Ok(Err(detail));
        }
        let path = control_path(file);
        let identity = identity_of(self.view.normalizer(), path);
        let spelling = match self.spelled.get(&identity) {
            Some(spelling) => spelling.clone(),
            None => {
                let before = match self.view.control_entry(&identity)? {
                    Entry::Document { hash, body, .. } => standing(&body, hash),
                    Entry::Absent { .. } => FileState::absent(),
                    Entry::Folder => {
                        return Ok(Err(format!(
                            "a folder stands at `{path}`, where the control file would be"
                        )));
                    }
                    Entry::Blocked { detail, .. } => return Ok(Err(detail)),
                };
                self.targets.insert(
                    path.clone(),
                    ComposedTarget {
                        before,
                        after: After::Absent,
                    },
                );
                self.read_at.insert(identity.clone(), path.clone());
                self.spelled.insert(identity, path.clone());
                path.clone()
            }
        };
        self.target(&spelling).after = After::Bytes(Arc::from(content.as_bytes()));
        Ok(Ok(()))
    }

    /// Edit the document a document-local `kind` names where it stands, as a
    /// pure function of what it holds so far (see [`super::edit`]).
    fn edit_in_place(&mut self, kind: &OperationKind) -> Result<Result<(), Unresolved>, V::Error> {
        let path = match edit::local_target(kind).expect("a document-local kind") {
            Ok(path) => path,
            Err(detail) => return Ok(Err(detail)),
        };
        if let Some(detail) = edit::refused_whatever_the_document(kind) {
            return Ok(Err(detail));
        }
        let spelling = match self.standing(path)? {
            Ok(spelling) => spelling,
            Err(detail) => return Ok(Err(detail)),
        };
        let bytes = match self.held(&spelling) {
            Ok(bytes) => bytes,
            Err(detail) => return Ok(Err(detail)),
        };
        Ok(
            edit::edited_writing(kind, &bytes, self.lists).map(|edited| {
                self.target(&spelling).after = After::Bytes(edited);
            }),
        )
    }

    /// Move the document at `from` to `to`.
    ///
    /// **A case-only rename is a move.** On a root that folds case a
    /// destination differing from its source only in case names the source
    /// itself, so the destination is not an occupied name: the
    /// document is written at the new spelling and taken away at the old, two
    /// transitions the applier publishes as one respell. A destination whose
    /// spelling is the source's own is a move onto itself, which names no
    /// change.
    ///
    /// **A move reads nothing it does not hold already**: it puts what its
    /// source holds so far at its destination, bytes or content carried
    /// unread ([`After::Carried`]), as the plan's one rule read the source
    /// ([`Self::place`]).
    fn move_document(
        &mut self,
        from: &DocumentPath,
        to: &DocumentPath,
    ) -> Result<Result<(), Unresolved>, V::Error> {
        let source = match self.standing(from)? {
            Ok(source) => source,
            Err(detail) => return Ok(Err(detail)),
        };
        let identity = |path: &DocumentPath| identity_of(self.view.normalizer(), path);
        let (from_identity, to_identity) = (identity(from), identity(to));
        let destination = if to_identity == from_identity {
            let respelled = spelled_as_asked(&to_identity);
            if respelled == source.as_str() {
                return Ok(Err(format!("`{from}` would be moved onto itself")));
            }
            if Path::new(&respelled).parent() != Path::new(source.as_str()).parent() {
                return Ok(Err(format!(
                    "`{to}` differs from `{source}` in the case of a folder, and a folder's change of case is not planned"
                )));
            }
            // The source already passed the index's grammar, and a change of
            // ASCII case alone never changes that grammar's verdict.
            let respelled = DocumentPath::new(&respelled).expect("a normalized document path");
            self.targets
                .entry(respelled.clone())
                .or_insert(ComposedTarget {
                    before: FileState::absent(),
                    after: After::Absent,
                });
            self.spelled.insert(to_identity, respelled.clone());
            respelled
        } else {
            match self.vacant(to)? {
                Ok(destination) => destination,
                Err(detail) => return Ok(Err(detail)),
            }
        };
        let moved = self.target(&source).after.clone();
        self.set_after(&source, After::Absent);
        self.set_after(&destination, moved);
        Ok(Ok(()))
    }

    /// The holder each rewrite of `cascade` names, at the spelling it stands
    /// at so far, or why one of them holds no document to rewrite.
    fn holders<'c>(
        &mut self,
        cascade: &'c [LinkRewrite],
    ) -> Result<Result<HeldRewrites<'c>, Unresolved>, V::Error> {
        let mut named = Vec::with_capacity(cascade.len());
        for rewrite in cascade {
            match self.standing(&rewrite.path)? {
                Ok(spelling) => named.push((spelling, rewrite)),
                Err(detail) => {
                    return Ok(Err(format!(
                        "its link cascade rewrites `{}`, where it cannot: {detail}",
                        rewrite.path
                    )));
                }
            }
        }
        Ok(Ok(named))
    }

    /// The spelling of the document the authored link rewrite `rewrite`
    /// names where it stands so far, or why it acts on none there: no
    /// document stands there, or none of its links of the rewrite's syntax
    /// is written with its `from`.
    fn matching(
        &mut self,
        rewrite: &LinkRewrite,
    ) -> Result<Result<DocumentPath, Unresolved>, V::Error> {
        let spelling = match self.standing(&rewrite.path)? {
            Ok(spelling) => spelling,
            Err(detail) => return Ok(Err(detail)),
        };
        let bytes = match self.held(&spelling) {
            Ok(bytes) => bytes,
            Err(detail) => return Ok(Err(detail)),
        };
        let matches = document_links(&bytes).iter().any(|link| {
            wire_family(link.family) == rewrite.syntax && links::address(link) == rewrite.from
        });
        Ok(if matches {
            Ok(spelling)
        } else {
            let syntax = match rewrite.syntax {
                LinkFamily::Wikilink => "wikilink",
                LinkFamily::Markdown => "Markdown link",
                _ => "link of its syntax",
            };
            Err(format!(
                "no {syntax} in `{}` is written `{}`, so the rewrite changes nothing",
                rewrite.path, rewrite.from
            ))
        })
    }

    /// Respell, in the document standing at `spelling`, every link each of
    /// `rewrites` names, all at once, recording each matching link the text
    /// layer leaves as written under the address it is still written with,
    /// and each link no rewrite matches at an address one of them writes; or
    /// say why its bytes cannot be had ([`Self::held`]), or why the batch
    /// cannot be proven and what a retry should send instead.
    fn rewrite(
        &mut self,
        spelling: &DocumentPath,
        rewrites: &[&LinkRewrite],
    ) -> Result<(), Unresolved> {
        let bytes = self.held(spelling)?;
        let edit::Rewritten {
            bytes: rewritten,
            skipped,
            links,
        } = edit::rewritten(&bytes, rewrites.iter().copied()).map_err(|unproven| {
            format!(
                "the link rewrites into `{spelling}` were not proven, so none is written: {unproven}; plan fewer moves or link rewrites into `{spelling}` at once, or lower a repair's limit, and retry"
            )
        })?;
        let kept = kept_at_written(&links, batch::Addresses::of(rewrites));
        self.target(spelling).after = After::Bytes(rewritten);
        self.skipped.extend(skipped.into_iter().map(|skip| Skipped {
            holder: spelling.clone(),
            syntax: match skip.link.family {
                norn_text::LinkFamily::Wikilink => LinkFamily::Wikilink,
                norn_text::LinkFamily::Markdown => LinkFamily::Markdown,
            },
            address: match &skip.link.protocol {
                Some(protocol) => format!("{protocol}://{}", skip.link.target),
                None => skip.link.target.clone(),
            },
            reason: skip.reason,
        }));
        self.kept
            .extend(kept.into_iter().map(|(syntax, address)| Kept {
                holder: spelling.clone(),
                syntax,
                address,
            }));
        Ok(())
    }

    fn target(&mut self, spelling: &DocumentPath) -> &mut ComposedTarget {
        self.targets
            .get_mut(spelling)
            .expect("a placed file has a target")
    }
}

/// The syntax and address of each of `links`, as the change set reads them,
/// that `batch` matches no link by and writes one as: what a batch over the
/// holder of `links` keeps under a key it also writes, each once, in the
/// order the holder holds them.
fn kept_at_written(
    links: &[norn_store::LinkFact],
    mut batch: batch::Addresses<'_>,
) -> Vec<(LinkFamily, String)> {
    let mut kept: Vec<(LinkFamily, String)> = Vec::new();
    for link in links {
        let syntax = wire_family(link.family);
        let address = links::address(link);
        if batch.keeps(syntax, &address) {
            kept.push((syntax, address));
        }
    }
    kept
}

/// A holder's batch of rewrites as the addresses it matches links by and
/// writes them as, answering for one link at a time and offering no pass
/// over them, so what the batch does to a link is a lookup however many
/// rewrites the holder takes.
mod batch {
    use std::collections::HashSet;

    use norn_wire::{LinkFamily, LinkRewrite};

    pub(super) struct Addresses<'r> {
        matched: HashSet<(LinkFamily, &'r str)>,
        written: HashSet<(LinkFamily, String)>,
        kept: HashSet<(LinkFamily, String)>,
    }

    impl<'r> Addresses<'r> {
        /// Account for each Markdown occurrence's delimiter form.
        pub(super) fn of(rewrites: &[&'r LinkRewrite]) -> Self {
            let mut matched = HashSet::new();
            let mut written = HashSet::new();
            for rewrite in rewrites {
                #[cfg(test)]
                super::tests::REWRITES_READ.with(|reads| reads.set(reads.get() + 1));
                matched.insert((rewrite.syntax, rewrite.from.as_str()));
                let destinations = if rewrite.syntax == LinkFamily::Markdown {
                    crate::planner::link_spelling::spelling_variants(rewrite.syntax, &rewrite.to)
                } else {
                    vec![rewrite.to.clone()]
                };
                written.extend(
                    destinations
                        .into_iter()
                        .map(|destination| (rewrite.syntax, destination)),
                );
            }
            Addresses {
                matched,
                written,
                kept: HashSet::new(),
            }
        }

        /// Whether a link of `syntax` at `address` is one the batch keeps
        /// under a key it writes — matched by no rewrite, at an address one
        /// writes — and is the first such link asked about at that key.
        pub(super) fn keeps(&mut self, syntax: LinkFamily, address: &str) -> bool {
            self.written.contains(&(syntax, address.to_string()))
                && !self.matched.contains(&(syntax, address))
                && self.kept.insert((syntax, address.to_owned()))
        }
    }
}

/// `identity` at the spelling its operation asked for, normalized.
fn spelled_as_asked(identity: &NormalizedPath) -> String {
    document_path(identity.as_path())
        .map(|path| path.as_str().to_string())
        .unwrap_or_default()
}

/// Whether `kind` edits a document in place, changing the content the file
/// it names already holds: a `str_replace` and every document-local kind,
/// each where the document stands when it composes, and an authored link
/// rewrite, where the plan leaves the document it names. Such an edit names
/// no name it fills or empties and carries no content from another file.
pub(crate) fn edits_in_place(kind: &OperationKind) -> bool {
    match kind {
        OperationKind::StrReplace { .. }
        | OperationKind::RewriteLink { .. }
        | OperationKind::RewriteAnchor { .. }
        | OperationKind::RewriteTag { .. } => true,
        other => edit::local_target(other).is_some(),
    }
}

/// The files an operation touches: a move touches its source and its
/// destination, a frontmatter kind with a `where` target none until planning
/// expands it, a folder move, a wikilink rewrite and a creation by rule none —
/// each names its documents only once planning expands it — a control-file
/// write the path its role lives at, and every other kind the one file it
/// names.
pub(crate) fn touches(kind: &OperationKind) -> impl Iterator<Item = &DocumentPath> {
    let (first, second) = match kind {
        OperationKind::CreateDocument { path, .. }
        | OperationKind::StrReplace { path, .. }
        | OperationKind::DeleteDocument { path, .. }
        | OperationKind::RewriteLink { path, .. }
        | OperationKind::RewriteAnchor { path, .. }
        | OperationKind::RewriteTag { path, .. }
        | OperationKind::ReplaceBody { path, .. }
        | OperationKind::ReplaceSection { path, .. }
        | OperationKind::AppendToSection { path, .. }
        | OperationKind::DeleteSection { path, .. }
        | OperationKind::InsertBeforeHeading { path, .. }
        | OperationKind::InsertAfterHeading { path, .. } => (Some(path), None),
        OperationKind::SetFrontmatter { target, .. }
        | OperationKind::RemoveFrontmatter { target, .. }
        | OperationKind::RenameFrontmatter { target, .. }
        | OperationKind::PushFrontmatter { target, .. }
        | OperationKind::PopFrontmatter { target, .. } => (target.as_path(), None),
        OperationKind::MoveDocument { from, to } => (Some(from), Some(to)),
        OperationKind::WriteControlFile { file, .. } => (Some(control_path(*file)), None),
        OperationKind::MoveFolder { .. }
        | OperationKind::RewriteWikilink { .. }
        | OperationKind::CreateByRule { .. } => (None, None),
    };
    first.into_iter().chain(second)
}

/// The files `operation` touches: those its kind names ([`touches`]), then
/// each holder its link cascade rewrites. An operation and its cascade are
/// one operation, so every file either names stands or falls with it, and
/// every such file carries a transition.
pub(crate) fn touched(operation: &Operation) -> impl Iterator<Item = &DocumentPath> {
    touches(&operation.kind).chain(operation.cascade.iter().map(|rewrite| &rewrite.path))
}

/// `bytes` with the one occurrence of `old` replaced by `new`.
///
/// **Exactly one occurrence, counted at every offset.** An edit's anchor names
/// one place: text found nowhere, or at more than one offset — overlapping
/// offsets included — names none, and so does the empty text, which occurs at
/// every offset. The search is over bytes, so a document that is not UTF-8 is
/// edited where the anchor's bytes occur.
fn replace_once(bytes: &[u8], old: &str, new: &str) -> Result<Arc<[u8]>, Unresolved> {
    let needle = old.as_bytes();
    if needle.is_empty() {
        return Err("an edit's text is empty, so it names no one place".to_string());
    }
    let mut offsets = bytes
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(offset, _)| offset);
    let Some(at) = offsets.next() else {
        return Err(format!("the text `{old}` no longer occurs in the document"));
    };
    if offsets.next().is_some() {
        return Err(format!(
            "the text `{old}` occurs more than once in the document"
        ));
    }
    let mut replaced = Vec::with_capacity(bytes.len() - old.len() + new.len());
    replaced.extend_from_slice(&bytes[..at]);
    replaced.extend_from_slice(new.as_bytes());
    replaced.extend_from_slice(&bytes[at + old.len()..]);
    Ok(Arc::from(replaced))
}

/// The wire's content hash of `bytes`.
pub(crate) fn content_hash(bytes: &[u8]) -> ContentHash {
    wire_hash(norn_fs::ContentHash::of(bytes))
}

/// The state of a file holding `bytes`, whose hash is `hash`: quarantined
/// where the bytes do not decode as a vault document, by the derivation's
/// own rule ([`decodes`]). **Every file state planning or the applier reads
/// from bytes is built here or by [`standing`]**, so the two record and
/// compare one flag.
pub(crate) fn holding(bytes: &[u8], hash: ContentHash) -> FileState {
    stood_at(decodes(bytes), hash)
}

/// The state of a document read as `body`, whose hash is `hash`: by
/// [`holding`] where its bytes were held, and by the decode verdict its
/// streamed read kept otherwise, which is the one rule [`decodes`] states.
pub(crate) fn standing(body: &Body, hash: ContentHash) -> FileState {
    match body {
        Body::Held(bytes) => holding(bytes, hash),
        Body::Streamed { decodes } => stood_at(*decodes, hash),
    }
}

/// A present state at `hash`, quarantined where its bytes do not decode.
fn stood_at(decodes: bool, hash: ContentHash) -> FileState {
    if decodes {
        FileState::present(hash)
    } else {
        FileState::quarantined(hash)
    }
}

#[cfg(test)]
mod tests {
    use norn_wire::{AuthoredValue, WriteTarget};

    use super::super::view::memory::MemoryVault;
    use super::*;

    pub(crate) fn path(text: &str) -> DocumentPath {
        DocumentPath::new(text).expect("a legal document path")
    }

    fn after_text(composition: &Composition, at: &str) -> Option<String> {
        let target = composition.targets.get(&path(at)).expect("a target");
        match &target.after {
            After::Absent => None,
            After::Bytes(bytes) => Some(String::from_utf8(bytes.to_vec()).expect("utf-8")),
            After::Carried { .. } => panic!("`{at}` is carried, its bytes unread"),
        }
    }

    fn in_order(operations: &[Operation]) -> Vec<usize> {
        (0..operations.len()).collect()
    }

    /// Anchor rewrites edit at the moved destination, reject unmatched anchors,
    /// and halve refused batches without chaining surviving edits.
    #[test]
    fn rewrite_anchor_composes_rejects_unmatched_and_halves_refused_batches() {
        let moved = MemoryVault::with(&[("a.md", "[[a#Old|Shown]]")]);
        let ops = [
            Operation::new(OperationKind::rewrite_anchor(
                path("h.md"),
                norn_wire::LinkFamily::Wikilink,
                "a",
                "Old",
                "New",
            )),
            Operation::new(OperationKind::move_document(path("a.md"), path("h.md"))),
        ];
        let comp = compose(&ops, &in_order(&ops), &moved).expect("a view");
        assert!(comp.unresolvable.is_empty(), "{:?}", comp.unresolvable);
        assert_eq!(
            after_text(&comp, "h.md").as_deref(),
            Some("[[a#New|Shown]]")
        );

        let plain = MemoryVault::with(&[("h.md", "plain")]);
        let unmatched_ops = [Operation::new(OperationKind::rewrite_anchor(
            path("h.md"),
            norn_wire::LinkFamily::Wikilink,
            "a",
            "Old",
            "New",
        ))];
        let unmatched = compose(&unmatched_ops, &in_order(&unmatched_ops), &plain).expect("a view");
        assert_eq!(unmatched.unresolvable.len(), 1);
        assert_eq!(unmatched.unresolvable[0].position, 0);
        assert_eq!(after_text(&unmatched, "h.md").as_deref(), Some("plain"));

        let batch_vault = MemoryVault::with(&[("h.md", "[[t#old]] [[t#new]] [[t#bad]]")]);
        let batch_ops: Vec<_> = [("old", "new"), ("new", "done"), ("bad", "new|alias")]
            .into_iter()
            .map(|(from, to)| {
                Operation::new(OperationKind::rewrite_anchor(
                    path("h.md"),
                    norn_wire::LinkFamily::Wikilink,
                    "t",
                    from,
                    to,
                ))
            })
            .collect();
        let batch = compose(&batch_ops, &in_order(&batch_ops), &batch_vault).expect("a view");
        assert_eq!(
            after_text(&batch, "h.md").as_deref(),
            Some("[[t#new]] [[t#done]] [[t#bad]]")
        );
        assert_eq!(
            batch
                .unresolvable
                .iter()
                .map(|refused| refused.position)
                .collect::<Vec<_>>(),
            [2]
        );
    }

    /// Tag rewrites edit at the moved destination and reject unmatched tags.
    #[test]
    fn rewrite_tag_composes_on_moved_destination_and_rejects_unmatched() {
        let moved = MemoryVault::with(&[("a.md", "#ΟΔΟΣ #οδοσ #οδος")]);
        let ops = [
            Operation::new(OperationKind::rewrite_tag(path("h.md"), "οδοσ", "Place")),
            Operation::new(OperationKind::move_document(path("a.md"), path("h.md"))),
        ];
        let comp = compose(&ops, &in_order(&ops), &moved).expect("a view");
        assert!(comp.unresolvable.is_empty(), "{:?}", comp.unresolvable);
        assert_eq!(
            after_text(&comp, "h.md").as_deref(),
            Some("#Place #Place #οδος")
        );

        let plain = MemoryVault::with(&[("h.md", "plain")]);
        let unmatched_ops = [Operation::new(OperationKind::rewrite_tag(
            path("h.md"),
            "work",
            "Place",
        ))];
        let unmatched = compose(&unmatched_ops, &in_order(&unmatched_ops), &plain).expect("a view");
        assert_eq!(unmatched.unresolvable.len(), 1);
        assert_eq!(unmatched.unresolvable[0].position, 0);
        assert_eq!(after_text(&unmatched, "h.md").as_deref(), Some("plain"));
    }

    fn rewrite(at: &str, from: &str, to: &str) -> norn_wire::LinkRewrite {
        norn_wire::LinkRewrite::new(path(at), norn_wire::LinkFamily::Wikilink, from, to)
    }

    /// **A holder's batch derives its links once.**
    #[test]
    fn a_holders_batch_parses_its_bytes_once() {
        let vault = MemoryVault::with(&[("a.md", "[me](a.md), [[a]] and [[z]]\n")]);
        let operations = [
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md")))
                .with_cascade(vec![rewrite("b.md", "a", "b")]),
        ];
        crate::derivation::PARSES.with(|parses| parses.set(0));
        let composition =
            compose(&operations, &in_order(&operations), &vault).expect("an infallible view");
        assert!(composition.unresolvable.is_empty());
        assert_eq!(
            after_text(&composition, "b.md").as_deref(),
            Some("[me](a.md), [[b]] and [[z]]\n")
        );
        assert_eq!(crate::derivation::PARSES.with(std::cell::Cell::get), 1);
    }

    thread_local! {
        /// Rewrites [`batch::Addresses::of`] read on this thread.
        pub(super) static REWRITES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// A hub linking `documents` documents by path, each in its own list
    /// item, and a move of each into `to/` whose cascade respells the hub's
    /// link to it, `to/` spelled as `folder`.
    fn hub_moves(documents: usize, folder: &str) -> (Vec<(String, String)>, Vec<Operation>) {
        let hub: String = (0..documents)
            .map(|document| format!("- [[notes/d{document}]]\n"))
            .collect();
        let mut files = vec![("hub.md".to_string(), hub)];
        let mut operations = Vec::new();
        for document in 0..documents {
            files.push((format!("notes/d{document}.md"), format!("d{document}\n")));
            operations.push(
                Operation::new(OperationKind::move_document(
                    path(&format!("notes/d{document}.md")),
                    path(&format!("{folder}/d{document}.md")),
                ))
                .with_cascade(vec![rewrite(
                    "hub.md",
                    &format!("notes/d{document}"),
                    &format!("{folder}/d{document}"),
                )]),
            );
        }
        (files, operations)
    }

    fn composed(files: &[(String, String)], operations: &[Operation]) -> Composition {
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(at, text)| (at.as_str(), text.as_str()))
            .collect();
        let vault = MemoryVault::with(&files);
        compose(operations, &in_order(operations), &vault).expect("an infallible view")
    }

    /// **A hub's batch reads each of its rewrites once**, however many links
    /// the hub holds.
    #[test]
    fn a_hubs_batch_reads_each_of_its_rewrites_once() {
        for documents in [100, 200] {
            let (files, operations) = hub_moves(documents, "moved");
            REWRITES_READ.with(|reads| reads.set(0));
            let composition = composed(&files, &operations);
            assert!(composition.unresolvable.is_empty());
            assert!(composition.skipped.is_empty());
            assert_eq!(REWRITES_READ.with(std::cell::Cell::get), documents);
            assert_eq!(
                after_text(&composition, "hub.md").as_deref(),
                Some(
                    (0..documents)
                        .map(|document| format!("- [[moved/d{document}]]\n"))
                        .collect::<String>()
                        .as_str()
                )
            );
        }
    }

    /// **A holder whose batch the text layer cannot prove within its reads
    /// leaves every operation writing into it unresolvable.**
    #[test]
    fn a_holder_unproven_within_its_reads_leaves_its_writers_unresolvable_and_says_to_send_fewer() {
        let documents = 2 * norn_text::REWRITE_PROOF_READS;
        let (mut files, operations) = hub_moves(documents, "odd`");
        files[0].1 = (0..documents)
            .map(|document| format!("[[notes/d{document}]] "))
            .collect::<String>()
            + "\n";
        let composition = composed(&files, &operations);
        let positions: Vec<usize> = composition
            .unresolvable
            .iter()
            .map(|unresolvable| unresolvable.position)
            .collect();
        assert_eq!(positions, (0..documents).collect::<Vec<_>>());
        let detail = &composition.unresolvable[0].detail;
        assert!(
            detail.contains("`hub.md`") && detail.contains("fewer") && detail.contains("retry"),
            "{detail}"
        );
        assert_eq!(
            after_text(&composition, "hub.md").as_deref(),
            Some(files[0].1.as_str())
        );
    }

    /// **Cascades compose after every operation as one order-independent batch per holder.**
    #[test]
    fn cascades_compose_after_operations_as_one_order_independent_batch() {
        let after_edits_vault =
            MemoryVault::with(&[("a.md", "self [[a]]\n"), ("h.md", "[[a]] and old\n")]);
        let after_edits_ops = [
            Operation::new(OperationKind::move_document(path("a.md"), path("x/b.md")))
                .with_cascade(vec![rewrite("h.md", "a", "b"), rewrite("x/b.md", "a", "b")]),
            Operation::new(OperationKind::str_replace(path("h.md"), "old", "new")),
        ];
        let after_edits = compose(
            &after_edits_ops,
            &in_order(&after_edits_ops),
            &after_edits_vault,
        )
        .expect("an infallible view");
        assert!(after_edits.unresolvable.is_empty());
        assert!(after_edits.skipped.is_empty());
        assert_eq!(
            after_text(&after_edits, "h.md").as_deref(),
            Some("[[b]] and new\n")
        );
        assert_eq!(
            after_text(&after_edits, "x/b.md").as_deref(),
            Some("self [[b]]\n")
        );
        assert_eq!(after_text(&after_edits, "a.md"), None);

        let vault = MemoryVault::with(&[
            ("a.md", "A\n"),
            ("p/b.md", "B\n"),
            ("h.md", "[[a]] [[b]]\n"),
            ("a/b/m.md", "[p](../N2.md) [q](../../N2.md)\n"),
        ]);
        let first = Operation::new(OperationKind::move_document(path("a.md"), path("r/b.md")))
            .with_cascade(vec![rewrite("h.md", "a", "b")]);
        let second = Operation::new(OperationKind::move_document(path("p/b.md"), path("q/z.md")))
            .with_cascade(vec![rewrite("h.md", "b", "z")]);
        let own = Operation::new(OperationKind::move_document(
            path("a/b/m.md"),
            path("z/m.md"),
        ))
        .with_cascade(vec![
            norn_wire::LinkRewrite::new(
                path("z/m.md"),
                norn_wire::LinkFamily::Markdown,
                "../../N2.md",
                "../N2.md",
            ),
            norn_wire::LinkRewrite::new(
                path("z/m.md"),
                norn_wire::LinkFamily::Markdown,
                "../N2.md",
                "../a/N2.md",
            ),
        ]);
        for operations in [
            [first.clone(), second.clone(), own.clone()],
            [second.clone(), first.clone(), own.clone()],
        ] {
            let composition =
                compose(&operations, &in_order(&operations), &vault).expect("an infallible view");
            assert!(composition.unresolvable.is_empty());
            assert_eq!(
                after_text(&composition, "h.md").as_deref(),
                Some("[[b]] [[z]]\n")
            );
            assert_eq!(
                after_text(&composition, "z/m.md").as_deref(),
                Some("[p](../a/N2.md) [q](../N2.md)\n")
            );
        }
    }

    /// **Cascade no-ops leave holders unchanged, unrepresentable rewrites report
    /// skips, and cascades targeting absent holders are unresolvable.**
    #[test]
    fn cascade_no_ops_skipped_links_and_missing_holders_report_expected_outcomes() {
        let noop_vault = MemoryVault::with(&[("a.md", "A\n"), ("h.md", "[[other]]\n")]);
        let noop_ops = [
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md")))
                .with_cascade(vec![rewrite("h.md", "a", "b")]),
        ];
        let noop =
            compose(&noop_ops, &in_order(&noop_ops), &noop_vault).expect("an infallible view");
        assert!(noop.unresolvable.is_empty());
        assert_eq!(
            noop.targets[&path("h.md")].before,
            FileState::present(content_hash(b"[[other]]\n"))
        );
        assert_eq!(after_text(&noop, "h.md").as_deref(), Some("[[other]]\n"));

        let skip_vault = MemoryVault::with(&[("a.md", "A\n"), ("h.md", "[[a]]\n")]);
        let skip_ops = [
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md")))
                .with_cascade(vec![rewrite("h.md", "a", "b]]c")]),
        ];
        let skip =
            compose(&skip_ops, &in_order(&skip_ops), &skip_vault).expect("an infallible view");
        assert!(skip.unresolvable.is_empty());
        assert_eq!(after_text(&skip, "h.md").as_deref(), Some("[[a]]\n"));
        assert_eq!(
            skip.skipped,
            vec![Skipped {
                holder: path("h.md"),
                syntax: norn_wire::LinkFamily::Wikilink,
                address: "a".to_string(),
                reason: norn_text::RewriteSkip::Unrepresentable,
            }]
        );

        let missing_vault = MemoryVault::with(&[("a.md", "A\n")]);
        let detail = unresolvable_detail(
            &missing_vault,
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md")))
                .with_cascade(vec![rewrite("gone.md", "a", "b")]),
        );
        assert!(detail.contains("gone.md"), "{detail}");
    }

    /// **Document operations never write at or beneath a control file's path.**
    #[test]
    fn document_operations_on_or_beneath_control_files_do_not_resolve() {
        let vault = MemoryVault::with(&[
            (".norn/config.toml", "[engine.sample]\n"),
            (".norn/schema.yaml", "version: 1\n"),
            ("a.md", "A\n"),
            (".norn/schema.yaml/h.md", "see [[a]]\n"),
        ]);
        for at in [".norn/config.toml", ".norn/schema.yaml"] {
            for kind in [
                OperationKind::str_replace(path(at), "1", "2"),
                OperationKind::replace_body(path(at), "x\n"),
                OperationKind::delete_document(path(at)),
                OperationKind::create_document(path(at), "x\n"),
                OperationKind::move_document(path("a.md"), path(at)),
                OperationKind::move_document(path(at), path("b.md")),
            ] {
                let name = kind.name();
                let detail = unresolvable_detail(&vault, Operation::new(kind));
                assert!(detail.contains("control file"), "{name} at {at}: {detail}");
            }
        }
        for kind in [
            OperationKind::create_document(path(".norn/config.toml/x.md"), "X\n"),
            OperationKind::create_document(path(".norn/schema.yaml/x.md"), "X\n"),
            OperationKind::move_document(path("a.md"), path(".norn/config.toml/a.md")),
        ] {
            let name = kind.name();
            let detail = unresolvable_detail(&vault, Operation::new(kind));
            assert!(detail.contains("control file"), "{name}: {detail}");
        }
        let cascade_detail = unresolvable_detail(
            &vault,
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md")))
                .with_cascade(vec![rewrite(".norn/schema.yaml/h.md", "a", "b")]),
        );
        assert!(cascade_detail.contains("control file"), "{cascade_detail}");
    }

    fn unresolvable_detail(vault: &MemoryVault, operation: Operation) -> String {
        let operations = [operation];
        let composition =
            compose(&operations, &in_order(&operations), vault).expect("an infallible view");
        let [
            Unresolvable {
                position: 0,
                detail,
            },
        ] = &composition.unresolvable[..]
        else {
            panic!("the one operation is unresolvable");
        };
        detail.clone()
    }

    /// `str_replace` replaces a unique match and rejects missing, duplicate,
    /// overlapping, empty, and absent-document targets.
    #[test]
    fn str_replace_replaces_unique_occurrences_and_rejects_invalid_matches() {
        let vault = MemoryVault::with(&[("a.md", "status: draft\nbody\n")]);
        let ops = [Operation::new(OperationKind::str_replace(
            path("a.md"),
            "draft",
            "final",
        ))];
        let comp = compose(&ops, &in_order(&ops), &vault).expect("an infallible view");
        assert!(comp.unresolvable.is_empty());
        assert_eq!(
            comp.targets[&path("a.md")].before,
            FileState::present(content_hash(b"status: draft\nbody\n"))
        );
        assert_eq!(
            after_text(&comp, "a.md").as_deref(),
            Some("status: final\nbody\n")
        );

        for (content, old, new, expected) in [
            (
                Some("status: final\n"),
                "draft",
                "final",
                "no longer occurs",
            ),
            (
                Some("draft and draft\n"),
                "draft",
                "final",
                "more than once",
            ),
            (Some("aaa"), "aa", "b", "more than once"),
            (Some(""), "", "text", "empty"),
            (None, "x", "y", "no document"),
        ] {
            let v = match content {
                Some(text) => MemoryVault::with(&[("a.md", text)]),
                None => MemoryVault::default(),
            };
            let detail = unresolvable_detail(
                &v,
                Operation::new(OperationKind::str_replace(path("a.md"), old, new)),
            );
            assert!(
                detail.contains(expected),
                "{old:?} in {content:?}: {detail}"
            );
        }
    }

    /// Create and delete compose presence transitions and reject occupied/absent targets.
    #[test]
    fn create_and_delete_compose_presence_transitions_and_reject_mismatched_presence() {
        let create_ops = [Operation::new(OperationKind::create_document(
            path("notes/new.md"),
            "hello",
        ))];
        let created = compose(&create_ops, &in_order(&create_ops), &MemoryVault::default())
            .expect("an infallible view");
        assert!(created.unresolvable.is_empty());
        assert_eq!(
            created.targets[&path("notes/new.md")].before,
            FileState::absent()
        );
        assert_eq!(
            after_text(&created, "notes/new.md").as_deref(),
            Some("hello")
        );

        let standing_detail = unresolvable_detail(
            &MemoryVault::with(&[("a.md", "here")]),
            Operation::new(OperationKind::create_document(path("a.md"), "new")),
        );
        assert!(
            standing_detail.contains("a document stands"),
            "{standing_detail}"
        );

        let del_ops = [Operation::new(OperationKind::delete_document(path("a.md")))];
        let deleted = compose(
            &del_ops,
            &in_order(&del_ops),
            &MemoryVault::with(&[("a.md", "gone")]),
        )
        .expect("an infallible view");
        assert!(deleted.unresolvable.is_empty());
        assert_eq!(
            deleted.targets[&path("a.md")].before,
            FileState::present(content_hash(b"gone"))
        );
        assert_eq!(after_text(&deleted, "a.md"), None);

        let absent_detail = unresolvable_detail(
            &MemoryVault::default(),
            Operation::new(OperationKind::delete_document(path("a.md"))),
        );
        assert!(absent_detail.contains("no document"), "{absent_detail}");
    }

    /// The whole reads and the streamed reads `vault` took of `at`.
    fn reads_of(vault: &MemoryVault, at: &str) -> (usize, usize) {
        let all = vault.reads.borrow().get(at).copied().unwrap_or_default();
        let streamed = vault.streamed.borrow().get(at).copied().unwrap_or_default();
        (all - streamed, streamed)
    }

    /// Moves carry documents unread via streamed reads until edited (when read
    /// whole once), and reject occupied, self, or absent endpoints.
    #[test]
    fn moves_carry_documents_unread_until_edited_and_reject_invalid_endpoints() {
        let vault = MemoryVault::with(&[("a.md", "moved [[b]]\n")]).streaming();
        let ops = [Operation::new(OperationKind::move_document(
            path("a.md"),
            path("archive/a.md"),
        ))];
        let carried = compose(&ops, &in_order(&ops), &vault).expect("an infallible view");
        assert!(carried.unresolvable.is_empty());
        assert_eq!(after_text(&carried, "a.md"), None);
        assert_eq!(
            carried.targets[&path("archive/a.md")].before,
            FileState::absent()
        );
        let before = FileState::present(content_hash(b"moved [[b]]\n"));
        assert!(matches!(
            &carried.targets[&path("archive/a.md")].after,
            After::Carried { state, from } if *state == before && *from == path("a.md")
        ));
        assert!(
            carried
                .targets
                .values()
                .all(|target| !matches!(target.after, After::Bytes(_)))
        );
        assert_eq!(reads_of(&vault, "a.md"), (0, 1));

        let edited_vault = MemoryVault::with(&[("a.md", "draft [[a]]\n")]).streaming();
        let edited_ops = [
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md")))
                .with_cascade(vec![rewrite("b.md", "a", "b")]),
            Operation::new(OperationKind::str_replace(path("b.md"), "draft", "final")),
        ];
        let edited = compose(&edited_ops, &in_order(&edited_ops), &edited_vault)
            .expect("an infallible view");
        assert!(edited.unresolvable.is_empty());
        assert_eq!(
            after_text(&edited, "b.md").as_deref(),
            Some("final [[b]]\n")
        );
        assert_eq!(reads_of(&edited_vault, "a.md"), (1, 0));

        for (files, from, to, expected) in [
            (
                &[("a.md", "a"), ("b.md", "b")][..],
                "a.md",
                "b.md",
                "a document stands",
            ),
            (&[("a.md", "a")][..], "a.md", "a.md", "onto itself"),
            (&[][..], "a.md", "b.md", "no document"),
        ] {
            let detail = unresolvable_detail(
                &MemoryVault::with(files),
                Operation::new(OperationKind::move_document(path(from), path(to))),
            );
            assert!(detail.contains(expected), "{from} -> {to}: {detail}");
        }
    }

    /// Operations compose in order across edits/moves/creates, and unresolvable
    /// steps leave the state they met untouched for later steps.
    #[test]
    fn operations_compose_in_order_and_unresolvable_steps_leave_prior_state() {
        let vault = MemoryVault::with(&[("a.md", "one two")]);
        let ops = [
            Operation::new(OperationKind::str_replace(path("a.md"), "one", "three")),
            Operation::new(OperationKind::move_document(path("a.md"), path("b.md"))),
            Operation::new(OperationKind::str_replace(
                path("b.md"),
                "three two",
                "four",
            )),
        ];
        let comp = compose(&ops, &in_order(&ops), &vault).expect("an infallible view");
        assert!(comp.unresolvable.is_empty());
        assert_eq!(
            comp.targets.keys().collect::<Vec<_>>(),
            vec![&path("a.md"), &path("b.md")]
        );
        assert_eq!(after_text(&comp, "a.md"), None);
        assert_eq!(after_text(&comp, "b.md").as_deref(), Some("four"));

        let partial_ops = [
            Operation::new(OperationKind::str_replace(path("a.md"), "absent", "x")),
            Operation::new(OperationKind::str_replace(path("a.md"), "one", "two")),
        ];
        let partial = compose(
            &partial_ops,
            &in_order(&partial_ops),
            &MemoryVault::with(&[("a.md", "one")]),
        )
        .expect("an infallible view");
        assert_eq!(partial.unresolvable.len(), 1);
        assert_eq!(after_text(&partial, "a.md").as_deref(), Some("two"));

        let created_ops = [
            Operation::new(OperationKind::create_document(path("a.md"), "## Log\n")),
            Operation::new(OperationKind::push_frontmatter(
                at("a.md"),
                "tags",
                AuthoredValue::string("new"),
            )),
            Operation::new(OperationKind::append_to_section(
                path("a.md"),
                "Log",
                "entry",
            )),
        ];
        let created = compose(
            &created_ops,
            &in_order(&created_ops),
            &MemoryVault::default(),
        )
        .expect("an infallible view");
        assert!(
            created.unresolvable.is_empty(),
            "{:?}",
            created.unresolvable
        );
        let text = after_text(&created, "a.md").expect("a document");
        assert!(
            text.contains("new") && text.ends_with("## Log\nentry\n"),
            "{text}"
        );
    }

    /// On a case-folding root, alternate spellings map to the listed file and
    /// compose into one target.
    #[test]
    fn folding_case_equates_path_spellings_into_one_target() {
        let vault = MemoryVault::with(&[("a/b.md", "b")]).folding_case();
        for spelling in ["A/b.md", "a/B.md", "A/B.MD"] {
            let ops = [Operation::new(OperationKind::delete_document(path(
                spelling,
            )))];
            let comp = compose(&ops, &in_order(&ops), &vault).expect("an infallible view");
            assert!(comp.unresolvable.is_empty(), "{spelling}");
            assert_eq!(
                comp.targets.keys().collect::<Vec<_>>(),
                vec![&path("a/b.md")],
                "{spelling}"
            );
        }

        let edit_vault = MemoryVault::with(&[("a/b.md", "one two")]).folding_case();
        let edit_ops = [
            Operation::new(OperationKind::str_replace(path("a/b.md"), "one", "1")),
            Operation::new(OperationKind::str_replace(path("A/b.md"), "two", "2")),
        ];
        let edited =
            compose(&edit_ops, &in_order(&edit_ops), &edit_vault).expect("an infallible view");
        assert!(edited.unresolvable.is_empty());
        assert_eq!(edited.targets.len(), 1);
        assert_eq!(after_text(&edited, "a/b.md").as_deref(), Some("1 2"));
    }

    fn composed_text(vault: &MemoryVault, operation: Operation, at: &str) -> Option<String> {
        let operations = [operation];
        let composition =
            compose(&operations, &in_order(&operations), vault).expect("an infallible view");
        assert!(
            composition.unresolvable.is_empty(),
            "{:?}",
            composition.unresolvable
        );
        after_text(&composition, at)
    }

    fn at(text: &str) -> WriteTarget {
        WriteTarget::path(path(text))
    }

    /// Frontmatter `set`, `remove`, `push` (existing, absent, null), `pop`, and
    /// nested map/list values compose as specified.
    #[test]
    fn frontmatter_set_remove_push_pop_and_nested_values_compose() {
        let base = MemoryVault::with(&[("a.md", "---\nstatus: draft\ntitle: A\n---\nbody\n")]);
        assert_eq!(
            composed_text(
                &base,
                Operation::new(OperationKind::set_frontmatter(
                    at("a.md"),
                    "status",
                    AuthoredValue::string("done"),
                )),
                "a.md",
            )
            .as_deref(),
            Some("---\nstatus: done\ntitle: A\n---\nbody\n")
        );
        assert_eq!(
            composed_text(
                &base,
                Operation::new(OperationKind::remove_frontmatter(at("a.md"), "status")),
                "a.md",
            )
            .as_deref(),
            Some("---\ntitle: A\n---\nbody\n")
        );

        let push_vault = MemoryVault::with(&[
            ("a.md", "---\ntags:\n  - x\n---\n"),
            ("b.md", "---\ntitle: B\n---\n"),
            ("c.md", "---\ntags:\n---\n"),
        ]);
        let push = |at_path: &str| {
            Operation::new(OperationKind::push_frontmatter(
                at(at_path),
                "tags",
                AuthoredValue::string("x"),
            ))
        };
        assert_eq!(
            composed_text(&push_vault, push("a.md"), "a.md").as_deref(),
            Some("---\ntags:\n  - x\n  - x\n---\n")
        );
        for at_path in ["b.md", "c.md"] {
            let made = composed_text(&push_vault, push(at_path), at_path).expect("a document");
            let doc = norn_text::Document::parse(&made);
            assert_eq!(
                doc.frontmatter()
                    .and_then(norn_text::Value::as_map)
                    .and_then(|map| map.get("tags"))
                    .cloned(),
                Some(norn_text::Value::Sequence(vec![norn_text::Value::from(
                    "x"
                )])),
                "{at_path}"
            );
        }

        let pop_vault = MemoryVault::with(&[("a.md", "---\ntags:\n  - x\n  - y\n  - x\n---\n")]);
        assert_eq!(
            composed_text(
                &pop_vault,
                Operation::new(OperationKind::pop_frontmatter(
                    at("a.md"),
                    "tags",
                    AuthoredValue::string("x"),
                )),
                "a.md",
            )
            .as_deref(),
            Some("---\ntags:\n  - y\n---\n")
        );

        let nested_vault = MemoryVault::with(&[("a.md", "---\ntags: []\nrows:\n  - k: 1\n---\n")]);
        let map = |value| {
            AuthoredValue::map([("k".to_string(), AuthoredValue::Integer(value))]).expect("a map")
        };
        let grid = AuthoredValue::list([AuthoredValue::list([AuthoredValue::string("a")])]);
        for (kind, written) in [
            (
                OperationKind::set_frontmatter(at("a.md"), "owner", map(2)),
                "---\ntags: []\nrows:\n  - k: 1\nowner:\n  k: 2\n---\n",
            ),
            (
                OperationKind::set_frontmatter(at("a.md"), "grid", grid),
                "---\ntags: []\nrows:\n  - k: 1\ngrid:\n  - - a\n---\n",
            ),
            (
                OperationKind::push_frontmatter(at("a.md"), "rows", map(2)),
                "---\ntags: []\nrows:\n  - k: 1\n  - k: 2\n---\n",
            ),
            (
                OperationKind::pop_frontmatter(at("a.md"), "rows", map(1)),
                "---\ntags: []\nrows: []\n---\n",
            ),
        ] {
            let name = kind.name();
            assert_eq!(
                composed_text(&nested_vault, Operation::new(kind), "a.md").as_deref(),
                Some(written),
                "{name}"
            );
        }
    }

    /// Frontmatter push onto non-lists, pop of absent values/fields, and remove
    /// of absent fields do not resolve.
    #[test]
    fn frontmatter_edits_reject_wrong_types_missing_fields_and_absent_pop_values() {
        let vault = MemoryVault::with(&[
            ("scalar.md", "---\ntags: one\n---\n"),
            ("map.md", "---\ntags:\n  k: v\n---\n"),
            ("list.md", "---\ntags:\n  - y\nempty:\n---\n"),
            ("noblock.md", "no block\n"),
        ]);
        let cases = [
            (
                OperationKind::push_frontmatter(
                    at("scalar.md"),
                    "tags",
                    AuthoredValue::string("x"),
                ),
                "not a list",
            ),
            (
                OperationKind::push_frontmatter(at("map.md"), "tags", AuthoredValue::string("x")),
                "not a list",
            ),
            (
                OperationKind::pop_frontmatter(at("list.md"), "tags", AuthoredValue::string("x")),
                "holds no element",
            ),
            (
                OperationKind::pop_frontmatter(at("list.md"), "empty", AuthoredValue::string("x")),
                "holds no element",
            ),
            (
                OperationKind::pop_frontmatter(
                    at("list.md"),
                    "missing",
                    AuthoredValue::string("x"),
                ),
                "not present",
            ),
            (
                OperationKind::remove_frontmatter(at("list.md"), "status"),
                "not present",
            ),
            (
                OperationKind::remove_frontmatter(at("noblock.md"), "status"),
                "not present",
            ),
        ];
        for (kind, expected) in cases {
            let name = kind.name();
            let detail = unresolvable_detail(&vault, Operation::new(kind));
            assert!(detail.contains(expected), "{name}: {detail}");
        }
    }

    /// `replace_body` preserves frontmatter bytes and all five section operations
    /// edit their addressed ranges.
    #[test]
    fn replace_body_and_section_operations_edit_expected_ranges() {
        let body_vault =
            MemoryVault::with(&[("a.md", "---\ntitle:   'A'  # kept\n---\nold body\n")]);
        assert_eq!(
            composed_text(
                &body_vault,
                Operation::new(OperationKind::replace_body(path("a.md"), "new body\n")),
                "a.md",
            )
            .as_deref(),
            Some("---\ntitle:   'A'  # kept\n---\nnew body\n")
        );

        let vault = MemoryVault::with(&[("a.md", "# Top\n\n## Tasks\n\none\n\n## Notes\n\ntwo\n")]);
        for (kind, expected) in [
            (
                OperationKind::replace_section(path("a.md"), "tasks", "fresh\n"),
                "# Top\n\n## Tasks\n\nfresh\n\n## Notes\n\ntwo\n",
            ),
            (
                OperationKind::delete_section(path("a.md"), "Tasks"),
                "# Top\n\n## Notes\n\ntwo\n",
            ),
            (
                OperationKind::append_to_section(path("a.md"), "Tasks", "added"),
                "# Top\n\n## Tasks\n\none\nadded\n\n## Notes\n\ntwo\n",
            ),
            (
                OperationKind::insert_before_heading(path("a.md"), "Notes", "above"),
                "# Top\n\n## Tasks\n\none\n\nabove\n## Notes\n\ntwo\n",
            ),
            (
                OperationKind::insert_after_heading(path("a.md"), "Notes", "below"),
                "# Top\n\n## Tasks\n\none\n\n## Notes\nbelow\n\ntwo\n",
            ),
        ] {
            let name = kind.name();
            assert_eq!(
                composed_text(&vault, Operation::new(kind), "a.md").as_deref(),
                Some(expected),
                "{name}"
            );
        }
    }

    /// Section edits reject ambiguous, missing, and container headings as well
    /// as empty appends/inserts, while empty replace clears the section.
    #[test]
    fn section_edits_reject_ambiguous_missing_container_headings_and_empty_inserts() {
        let dup_vault = MemoryVault::with(&[("a.md", "## Tasks\n\none\n\n### tasks\n\ntwo\n")]);
        let ambiguous = unresolvable_detail(
            &dup_vault,
            Operation::new(OperationKind::delete_section(path("a.md"), "Tasks")),
        );
        assert!(
            ambiguous.contains("2 headings") && !ambiguous.contains("occurrence"),
            "{ambiguous}"
        );
        let missing = unresolvable_detail(
            &dup_vault,
            Operation::new(OperationKind::replace_section(path("a.md"), "Notes", "x")),
        );
        assert!(missing.contains("no heading"), "{missing}");

        let quoted = unresolvable_detail(
            &MemoryVault::with(&[("a.md", "> ## Quoted\n> body\n")]),
            Operation::new(OperationKind::replace_section(path("a.md"), "Quoted", "x")),
        );
        assert!(quoted.contains("blockquote or list item"), "{quoted}");

        let simple = MemoryVault::with(&[("a.md", "## Tasks\n\none\n")]);
        for kind in [
            OperationKind::append_to_section(path("a.md"), "Tasks", ""),
            OperationKind::insert_before_heading(path("a.md"), "Tasks", ""),
            OperationKind::insert_after_heading(path("a.md"), "Tasks", ""),
        ] {
            let name = kind.name();
            let detail = unresolvable_detail(&simple, Operation::new(kind));
            assert!(detail.contains("empty content"), "{name}: {detail}");
        }
        assert_eq!(
            composed_text(
                &simple,
                Operation::new(OperationKind::replace_section(path("a.md"), "Tasks", "")),
                "a.md",
            )
            .as_deref(),
            Some("## Tasks\n\n")
        );
    }

    /// `norn-text` refusals (comments, unreadable frontmatter), non-UTF-8 files,
    /// and absent documents fail document-local edits with their reasons.
    #[test]
    fn norn_text_refusals_non_utf8_and_absent_documents_fail_document_local_edits() {
        let vault = MemoryVault::with_bytes(&[
            ("a.md", b"---\ntags: [a]  # keep\n---\n"),
            ("b.md", b"---\ntitle: [unclosed\n---\n"),
            ("bin.md", b"\xff\xfe body\n"),
        ]);
        for (kind, expected) in [
            (
                OperationKind::push_frontmatter(at("a.md"), "tags", AuthoredValue::string("b")),
                "comment",
            ),
            (
                OperationKind::set_frontmatter(at("b.md"), "status", AuthoredValue::Bool(true)),
                "cannot be read",
            ),
            (
                OperationKind::replace_body(path("bin.md"), "x"),
                "not UTF-8",
            ),
            (
                OperationKind::replace_body(path("missing.md"), "x"),
                "no document",
            ),
        ] {
            let name = kind.name();
            let detail = unresolvable_detail(&vault, Operation::new(kind));
            assert!(detail.contains(expected), "{name}: {detail}");
        }
    }

    /// **A `where` target reaching composition does not resolve, and an empty
    /// one says why it names nothing.**
    #[test]
    fn a_where_target_does_not_resolve_and_an_empty_one_is_refused() {
        let vault = MemoryVault::with(&[("a.md", "---\nstatus: draft\n---\n")]);
        let predicate: norn_wire::Predicate =
            serde_json::from_str(r#"{"op":"eq","key":"status","value":"draft"}"#)
                .expect("a predicate");
        let matching = unresolvable_detail(
            &vault,
            Operation::new(OperationKind::set_frontmatter(
                WriteTarget::matching([predicate]),
                "status",
                AuthoredValue::string("done"),
            )),
        );
        assert!(matching.contains("not yet expanded"), "{matching}");
        let empty = unresolvable_detail(
            &vault,
            Operation::new(OperationKind::remove_frontmatter(
                WriteTarget::matching(Vec::new()),
                "status",
            )),
        );
        assert!(empty.contains("at least one predicate"), "{empty}");
    }
}
