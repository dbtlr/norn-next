//! Link health, and the type of the note a link names: the findings the store
//! judges about a selection of links. A link's health is **broken**,
//! **ambiguous**, **missing heading**, **missing block** or **vault-scheme**,
//! at most one of them, at warning severity. A frontmatter link the schema's
//! rules hold to a target type is judged for that too, and may have a **wrong
//! target type** beside whatever its health is.
//!
//! # The rules are the ones every surface reads a link's health by
//!
//! A link's health is [`LinkHealth::of_address`] over the address kind stored
//! beside it and how many documents or vault files its keys name now — the same judgment a
//! links column reads through [`LinkHealth::of_link`]. What a link names is
//! read through the keys the link index holds it under
//! ([`crate::link::link_keys`]), each class less the places the vault's
//! ambiguity-ignore globs keep out of it, exactly as a read resolves a link.
//!
//! - A link addressed elsewhere,
//!   raise nothing.
//! - A vault address resolving to no document or vault file is broken, with an empty head,
//!   except a path target beneath an unreadable-directory mark, which is unjudged.
//!   Suffix links and links resolving to held names keep their ordinary judgment.
//! - A link resolving to two or more is ambiguous: a head of at most
//!   [`CANDIDATE_HEAD`] of them in the resolution ladder's order, each named by
//!   its minimal disambiguating suffix, beside the exact total.
//! - A link resolving to one document that carries an anchor that document
//!   does not hold ([`crate::anchor`]) has a missing anchor, filed as a
//!   missing heading or a missing block by what the anchor names
//!   ([`crate::anchor::missing_kind`]); its head is that one document, out of
//!   one.
//!
//! # A link is held to a type only where the rules say so
//!
//! What a rule holds the notes a frontmatter field's links reach to is a
//! constraint derivation records beside the link's keys
//! (`link_target_types`), and this judgment reads it with the link. A
//! constrained link resolving to exactly one document is judged against that
//! document's `type`, read as its field rows hold it:
//!
//! - a scalar is allowed where its text is exactly one of the names every
//!   contributing rule allows, case included, and is a wrong type otherwise;
//! - a list or a map is a wrong type whatever it holds;
//! - no `type`, or a null one, is a missing type, which no rule allows.
//!
//! The finding names the field as its target, the document as its one
//! candidate, the type found as its value — none where it is missing — and
//! the link as written beside the types allowed; it cites every contributing
//! rule at the highest of their severities. A broken or ambiguous link names
//! no one document, and a vault file holds no `type`, so neither is judged;
//! nor is a document exempt from validation, or one whose frontmatter or bytes
//! were not read, whose type is unknown and never wrong. The link's health
//! decides nothing here and this decides nothing about its health, so a link
//! to a missing heading of a wrongly typed note raises both.
//!
//! An embed is a link, and is judged as one. A finding stands at the holding
//! document's path, at the link's ordinal and span, and carries the link as
//! written — protocol and anchor included — as its target.
//!
//! # A finding is keyed by its link's keys and its candidates' naming classes
//!
//! A finding's keys are its link's keys, under the comparison key — a
//! suffix key as a class key, and a path key as a path key — and the naming
//! classes of every candidate it carries: the classes the candidate's minimal
//! disambiguating suffix is read from ([`SuffixSpellings::with_naming_classes`]).
//! What a finding says moves with the documents its link's keys name, and with
//! the documents those names are read against, so a change to either reaches
//! it: the changeset's discard on either axis ranges over exactly these keys.
//! `[p](x/t.md#Nope)` is keyed by the path `x/t.md`, and by the class `t/` its
//! candidate is named `t` in, so writing `y/t.md` re-decides it, its
//! candidate named `x/t` now.
//!
//! # The work adds links and candidates, and never multiplies them
//!
//! A link's total is the sum over its keys, and its head the merge of its
//! keys' heads in ladder order, cut to [`CANDIDATE_HEAD`]; the keys' classes
//! are disjoint, so the merge is the head of the whole. The exact path comes
//! first: where any of a link's keys counts a member standing at
//! the key's exact path, the link's total is those exact counts and its head
//! their members ([`crate::resolve::exact_members`]), which lead each key's
//! head in ladder order. So **each distinct key
//! is resolved once**, however many of the links carry it: one statement reads
//! every distinct key's head ([`statement::heads_sql`]), and one counts the
//! keys whose head filled ([`statement::totals_sql`]). What a key names is
//! kept ([`KeySummaries`]), so a judgment taken in chunks of links resolves a
//! key the first chunk resolved in no later one; the changeset's re-decision
//! keeps a key's head only while the chunks holding it run on, and reads the
//! head again where a chunk that does not hold it came between, while a
//! filled key's total is kept and counted once per changeset ([`redecide`]).
//! The links cost their
//! own seeks, and each key its class, so the work is the links plus the
//! candidates they resolve against. Resolving each link against its class, as
//! a read's links column does, would cost the links times the candidates.
//!
//! # Which links are judged is the selection's, and what is found is not
//!
//! The links are selected apart from their judgment ([`LinkSelection`]): by
//! the documents holding them, by a class their suffix keys fall in, or by
//! the path key they spell, or a directory range of path keys.
//! Each selection is one statement ([`statement::links_sql`]) reading the same
//! rows, a link and every key it is held under, so a link is judged alike
//! whichever selection reached it.
//!
//! Six statements judge a selection, whatever it holds: the one reading the
//! links and their keys, the keys' heads, the filled heads' totals, the
//! anchors of the links naming one document, the types of the documents
//! constrained links name, each document once however many name it, and the
//! suffixes of the candidates the findings carry. A statement with nothing to
//! read is not run.
//! With directory marks present, zero-target path links also probe their
//! directory ancestors by indexed equality seeks. Selection carries the
//! presence gate without an extra statement when no marks stand.
//!
//! # The changeset re-decides what it reaches
//!
//! After every entry of a changeset is written, the store judges the links
//! the changeset reaches and files these findings in the same transaction
//! ([`redecide`]): the links its written documents hold, read a
//! chunk at a time off the generation the write stamped them with; then, for
//! each class it changed — every class but an in-place rewrite's that moved
//! no anchor value — the findings standing under the class, discarded a
//! chunk at a time with the links they were about that no key of the class
//! reaches, and the links the class selects; then the links each path key it
//! changed selects, read a chunk at a time too; then, for an in-place rewrite,
//! the links naming an anchor value it moved, and the constrained links that
//! could name a document whose `type` it moved. A class or a path key is
//! walked only where something is held under it: the classes and paths are
//! asked about a chunk at a time first ([`statement::occupied_sql`]), so a
//! mass delete's classes and paths that no link and no finding is held under
//! cost a share of one statement each, and no walk.
//! Filing or ending a directory mark discards the findings in its path-key
//! range and re-judges the path links there in the same transaction. Ranges
//! use the comparison key and segment boundaries, and the path-only link
//! index excludes suffix keys that happen to sort inside them.
//! [`crate::Request::judge_selected_links`] is the door that judges
//! a selection and files nothing, and the plan seam bars each statement
//! either runs.

pub(crate) mod resolution;
pub(crate) mod run;
pub(crate) mod statement;

use run::{OnWriter, ResolutionStatement, Runner};
use statement::{After, Selected};

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use norn_db::rusqlite::types::Value;
use norn_db::rusqlite::{Connection, Transaction, params_from_iter};
use norn_wire::{
    AllowedTypes, FindingKind, LinkHealth, TargetGap, VAULT_PROTOCOL, WrongTargetType,
};

use crate::anchor::{AnchorKind, AnchorMoves, InPlaceMoves, missing_kind};
use crate::error::StoreError;
use crate::facts::{
    CANDIDATE_HEAD, CandidateFact, FindingFacts, LinkAnchor, LinkFact, StoredLink, TargetTypes,
};
use crate::path::{ClassKey, DirectoryPrefix, DocumentPath, PathKey, SuffixKey};
use crate::read::SuffixSpellings;
use crate::request::{self, ReadWork, Request, stored_link_row, unreadable};
use crate::resolve::{self, AmbiguityIgnore};

/// The kinds the store judges and files itself, and no caller records or
/// discards: a link's health, and its note's type.
pub(crate) const STORE_JUDGED_KINDS: [FindingKind; 6] = [
    FindingKind::Broken,
    FindingKind::Ambiguous,
    FindingKind::MissingHeading,
    FindingKind::MissingBlock,
    FindingKind::VaultScheme,
    FindingKind::WrongTargetType,
];

/// The message every broken link's finding carries.
const BROKEN: &str = "the link names no document";

/// The message every ambiguous link's finding carries.
const AMBIGUOUS: &str = "the link names more than one document";

/// The message every missing heading's finding carries.
const MISSING_HEADING: &str = "the document the link names holds no heading its anchor names";

/// The message every missing block's finding carries.
const MISSING_BLOCK: &str = "the document the link names holds no block its anchor names";

/// The message every vault-scheme link's finding carries.
const VAULT_SCHEME: &str = "the link resolves through `vault://`, a scheme Obsidian cannot open; \
     the `/` form names the same document in both";

/// The message of a finding about a note whose type the rules do not allow.
const WRONG_TARGET_TYPE: &str =
    "a link in a field names a note of a type its rules do not allow there";

/// The message of a finding about a note with no type at all.
const MISSING_TARGET_TYPE: &str =
    "a link in a field names a note with no type, and its rules require one there";

/// Which links a judgment judges.
///
/// The changeset reaches its links by documents, classes, paths or directory
/// ranges, and each is a selection here: the links a written document holds, the
/// suffix-addressed links whose keys fall in the class of a changed path, and
/// the path-addressed links whose key is a changed path. Each is read by an
/// index seek — [`crate::ExplainedStatement::LinkHealthLinks`],
/// [`crate::ExplainedStatement::LinkHealthClassLinks`] and
/// [`crate::ExplainedStatement::LinkHealthPathLinks`] — and whichever way a
/// link is reached it is judged alike: the selection decides which links are
/// read, and never what is found about them.
///
/// A key is spelled under the comparison key, as the
/// changeset names its classes and paths
/// ([`crate::IncrementOutcome::affected_classes`],
/// [`crate::IncrementOutcome::affected_paths`]).
#[derive(Clone, Copy, Debug)]
pub enum LinkSelection<'a> {
    /// Every link the documents at these paths hold. A path named twice holds
    /// its links once, and a path no document stands at holds none.
    Documents(&'a [DocumentPath]),
    /// Every link held under a suffix key inside this class: every
    /// suffix-addressed link that could name a document the class holds.
    Class(&'a ClassKey),
    /// Every link held under exactly this path key: every path-addressed link
    /// spelling this path.
    Path(&'a PathKey),
    /// Path-addressed links whose comparison keys lie beneath this directory.
    Beneath(&'a DirectoryPrefix),
}

/// One key a link is held under, under the comparison key, beside its segment
/// count, which a suffix key carries and a path key does not.
// A suffix address has two keys exactly when it spells optional `.md`.
// That spelling names documents alone; a file is named with its own extension.
type Key = (String, Option<u64>, bool);

/// One link under judgment: where it is held, its row, and its keys.
#[derive(Clone)]
struct Held {
    holder: String,
    /// Whether the holding document is exempt from validation, as its row
    /// says (`documents.validation_exempt`): its links are read, keyed and
    /// discarded like any other, and judged to nothing.
    exempt: bool,
    marks_present: bool,
    /// The write generation the holding document was last written at.
    generation: i64,
    id: i64,
    ordinal: u64,
    link: StoredLink,
    /// Each key the link index holds the link under, each once.
    keys: Vec<Key>,
    /// What the rules hold the note the link names to, where any do.
    target_types: Option<TargetTypes>,
}

/// One candidate a key names: its row id, its path, and its rung on the
/// resolution ladder.
#[derive(Clone, Debug)]
struct Named {
    id: i64,
    path: String,
    rung: String,
}

impl Named {
    /// How `self` stands against `other` on the resolution ladder.
    fn ladder(&self, other: &Named) -> Ordering {
        resolve::ladder_cmp((&self.rung, &self.path), (&other.rung, &other.path))
    }
}

/// What one key names: the head of it in ladder order, how many, and how
/// many of them stand at the key's exact path.
#[derive(Debug, Default)]
struct Summary {
    head: Vec<Named>,
    total: u64,
    exact: u64,
}

/// What each key a judgment has resolved names, so a judgment taken in chunks
/// resolves a key once across a run of consecutive chunks that hold it, and
/// counts a filled key's total once however many runs hold it — and how each
/// candidate its findings carried is named,
/// so a candidate is named once while its key is held. A set nothing evicts
/// from, as the public judgment door's, resolves each distinct key once.
///
/// A summary is what the store held when it was read, under the store's key
/// space and the ignore set the judgment was taken under. One set is valid
/// only while no document fact and no link fact moves — the read that filled
/// it and every judgment that reuses it see the same documents, links,
/// headings and blocks, under the same declaration — and a judgment after a
/// write that moves one takes a new one. Findings are no input to a
/// judgment, so filing them between chunks leaves a set valid, as the
/// changeset's re-decision and the complete from-zero judgment do. The latter
/// holds the store mutably, so no fact write interleaves between its chunks.
/// It holds one summary per distinct key it has
/// resolved and not forgotten, each a head of at most [`CANDIDATE_HEAD`]
/// documents, and a name for at most those heads' documents, so the caller
/// bounds its size by the keys it chooses to resolve against it: the
/// re-decision forgets, after each chunk it files, every key that chunk's
/// links do not hold. What forgetting leaves is the exact total of each key
/// whose head filled, one key and one count each, so a key resolved again
/// reads its bounded head and never counts what it names twice.
#[derive(Debug, Default)]
pub struct KeySummaries {
    summaries: BTreeMap<Key, Summary>,
    /// How each candidate a finding carried is named, by its document's row
    /// id: at most the heads of the keys resolved.
    names: HashMap<i64, CandidateName>,
    /// The exact total of each key resolved whose head filled, beside its
    /// exact-path count, which forgetting the key leaves: a key resolved
    /// again reads its head alone, so what a key names is counted once per
    /// set.
    totals: HashMap<Key, (u64, u64)>,
    resolved: u64,
    candidates: u64,
    target_types: u64,
}

impl KeySummaries {
    /// How many key resolutions the judgments taken against this set have
    /// made: one per run of consecutive chunks holding a key, and so one per
    /// distinct key where nothing is evicted between chunks.
    pub fn keys_resolved(&self) -> u64 {
        self.resolved
    }

    /// How many candidates resolving those keys read: each resolution's head,
    /// and each filled key's whole total the one time it is counted.
    pub fn candidates_read(&self) -> u64 {
        self.candidates
    }

    /// How many links the judgments taken against this set held to a target
    /// type: each constrained link that named exactly one document.
    pub fn target_types_judged(&self) -> u64 {
        self.target_types
    }

    /// What `key` names, refused where no judgment against this set resolved
    /// it.
    fn of(&self, key: &Key) -> Result<&Summary, StoreError> {
        self.summaries.get(key).ok_or_else(|| StoreError::Damaged {
            what: format!("a judgment read a key it did not resolve, {key:?}"),
        })
    }

    /// Forget every key no link in `links` holds, and prune candidate names
    /// that no retained key's head still references. A key forgotten is
    /// resolved again if a later judgment holds it, so forgetting one costs
    /// work only where a later chunk holds it and the chunk before that one
    /// does not.
    fn keep_only_keys_of(&mut self, links: &[Held]) {
        let held: BTreeSet<&Key> = links.iter().flat_map(|held| &held.keys).collect();
        let forgotten: Vec<Key> = self
            .summaries
            .keys()
            .filter(|key| !held.contains(key))
            .cloned()
            .collect();
        if forgotten.is_empty() {
            return;
        }
        for key in forgotten {
            self.summaries.remove(&key);
        }
        if !self.names.is_empty() {
            let retained: BTreeSet<i64> = self
                .summaries
                .values()
                .flat_map(|summary| summary.head.iter().map(|named| named.id))
                .collect();
            self.names.retain(|id, _| retained.contains(id));
        }
    }
}

/// How a finding names one candidate: its minimal disambiguating suffix, and
/// the classes that suffix is read from ([`SuffixSpellings::with_naming_classes`]),
/// which the finding is keyed by beside its link's own keys.
#[derive(Debug)]
struct CandidateName {
    suffix: String,
    classes: BTreeSet<ClassKey>,
}

/// The summary at `index` of the arm `arm` among `summaries`, refused where a
/// statement answered a key it was not asked.
fn summary(
    summaries: &mut [Vec<Summary>; 2],
    arm: i64,
    index: usize,
) -> Result<&mut Summary, StoreError> {
    usize::try_from(arm)
        .ok()
        .and_then(|arm| summaries.get_mut(arm))
        .and_then(|summaries| summaries.get_mut(index))
        .ok_or_else(|| StoreError::Damaged {
            what: format!("a key read answered a key it was not asked, {arm}:{index}"),
        })
}

/// What resolving one link found, before its anchor and its candidates'
/// suffixes are read.
enum Verdict {
    Broken,
    Ambiguous {
        head: Vec<Named>,
        total: u64,
    },
    /// The link names exactly this document, and is judged further only where
    /// it carries an anchor, a `vault://` address or a target type.
    One(Named),
}

/// The link-health and target-type findings about every link `selection`
/// selects, judged against the documents the store holds now under the comparison key, less the places `ignore` keeps out of a class. Each key the links
/// hold that `summaries` does not yet hold is resolved and kept there, so a
/// judgment taken in chunks resolves each key once. Each statement runs on
/// `connection` and its steps are added to `work`.
///
/// A class or a path key is read a page of [`LINK_HEALTH_CHUNK`] links at a
/// time, each page judged before the next is read. The findings are in the
/// order of the holding document's path, then the link's ordinal.
pub(crate) fn judge(
    connection: &Connection,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    selection: LinkSelection<'_>,
    summaries: &mut KeySummaries,
) -> Result<Vec<FindingFacts>, StoreError> {
    let key = SuffixKey::Comparison;
    let mut findings = Vec::new();
    match selection {
        LinkSelection::Documents([]) => {}
        LinkSelection::Documents(documents) => {
            // Each document once, so a path named twice reads its links once.
            let paths: BTreeSet<&str> = documents.iter().map(DocumentPath::as_str).collect();
            let values =
                statement::documents_parameters(&paths.into_iter().collect::<Vec<&str>>())?;
            let writer = OnWriter { connection, work };
            let (links, _) = read_links(&writer, key, Selected::Documents, values)?;
            findings = judge_links(connection, work, ignore, &links, summaries)?;
        }
        LinkSelection::Class(_) | LinkSelection::Path(_) | LinkSelection::Beneath(_) => {
            let mut pages = Pages::new(selection);
            while let Some(links) = pages.next(&OnWriter { connection, work }, key)? {
                findings.extend(judge_links(connection, work, ignore, &links, summaries)?);
            }
        }
    }
    // The sort is stable, so a link's health stays ahead of its target type.
    findings.sort_by(|left, right| {
        (left.path.as_str(), left.ordinal).cmp(&(right.path.as_str(), right.ordinal))
    });
    Ok(findings)
}

/// How many links one page of a paged selection holds at most: the chunk a
/// re-decision reads, judges and files before it reads the next, which is
/// what bounds the links, keys and findings it holds at once.
pub(crate) const LINK_HEALTH_CHUNK: usize = 256;

/// A paged selection, read a page of [`LINK_HEALTH_CHUNK`] links at a time.
struct Pages<'a> {
    selected: Selected,
    by: PagedBy<'a>,
    /// Where the next page resumes, or `None` once a page came back short.
    after: Option<After>,
}

/// What a paged selection selects by.
enum PagedBy<'a> {
    Written(i64),
    Document(&'a DocumentPath),
    Every,
    Class(&'a ClassKey),
    Path(&'a PathKey),
    /// Path-addressed links whose comparison keys lie beneath this directory.
    Beneath(&'a DirectoryPrefix),
    /// The anchored links held under exactly this key that name this value:
    /// the anchor arm's seek of the anchored-link index.
    Anchored(&'a str, AnchorKind, &'a str),
    /// The links held under exactly this key that the rules hold to a target
    /// type.
    TargetTyped(&'a str),
    /// Every link the rules hold to a target type.
    EveryTargetTyped,
    /// Exactly one key the link index holds, of either kind: a path key, or
    /// a suffix key, which the index holds as written as it holds a path. The
    /// resolution change set reads the links one changed key holds this way
    /// ([`resolution`]).
    Key(&'a str),
}

impl<'a> Pages<'a> {
    /// The pages of a class or a path key's links.
    fn new(selection: LinkSelection<'a>) -> Self {
        let (by, after) = match selection {
            LinkSelection::Class(class) => (PagedBy::Class(class), After::class_start(class)),
            LinkSelection::Path(path) => (PagedBy::Path(path), After::path_start(path)),
            LinkSelection::Beneath(prefix) => (
                PagedBy::Beneath(prefix),
                After {
                    text: statement::directory_bounds(prefix).0,
                    first: -1,
                    second: -1,
                },
            ),
            LinkSelection::Documents(_) => unreachable!("a documents selection is read whole"),
        };
        Pages {
            selected: Selected::of(selection),
            by,
            after: Some(after),
        }
    }

    /// The pages of the links of every document the write stamped with
    /// `generation` wrote.
    fn written(generation: i64) -> Self {
        Pages {
            selected: Selected::Written,
            by: PagedBy::Written(generation),
            after: Some(After::written_start()),
        }
    }

    /// A touched document's outgoing links, using only its path and ordinal indexes.
    fn document(path: &'a DocumentPath) -> Self {
        Self {
            selected: Selected::Document,
            by: PagedBy::Document(path),
            after: Some(After::written_start()),
        }
    }

    /// Every stored link, once, in binary path and ordinal order.
    fn every() -> Self {
        Pages {
            selected: Selected::Every,
            by: PagedBy::Every,
            after: Some(After::written_start()),
        }
    }

    /// The pages of the anchored links held under exactly `key` whose
    /// anchor is matched by `value` of `kind`: an equality seek of the
    /// anchored-link index at the value and the key.
    fn anchored(key: &'a str, kind: AnchorKind, value: &'a str) -> Self {
        Pages {
            selected: Selected::Anchored,
            by: PagedBy::Anchored(key, kind, value),
            after: Some(After {
                text: key.to_string(),
                first: -1,
                second: 0,
            }),
        }
    }

    /// The pages of the links held under exactly `key` that the rules hold to
    /// a target type.
    fn target_typed(key: &'a str) -> Self {
        Pages {
            selected: Selected::TargetTyped,
            by: PagedBy::TargetTyped(key),
            after: Some(After {
                text: key.to_string(),
                first: -1,
                second: 0,
            }),
        }
    }

    /// The pages of every link the rules hold to a target type, each once.
    fn every_target_typed() -> Self {
        Pages {
            selected: Selected::EveryTargetTyped,
            by: PagedBy::EveryTargetTyped,
            after: Some(After::written_start()),
        }
    }

    /// The pages of the links held under exactly `key`, of either kind,
    /// read as a path key's are: an equality seek of the link index.
    fn by_key(key: &'a str) -> Self {
        Pages {
            selected: Selected::Path,
            by: PagedBy::Key(key),
            after: Some(After {
                text: key.to_string(),
                first: -1,
                second: -1,
            }),
        }
    }

    /// The next page, or `None` once the selection is read through.
    fn next(
        &mut self,
        runner: &impl Runner,
        key: SuffixKey,
    ) -> Result<Option<Vec<Held>>, StoreError> {
        let Some(after) = self.after.take() else {
            return Ok(None);
        };
        let values = match self.by {
            PagedBy::Document(path) => {
                statement::document_parameters(path, &after, LINK_HEALTH_CHUNK)
            }
            PagedBy::Every | PagedBy::EveryTargetTyped => {
                statement::every_parameters(&after, LINK_HEALTH_CHUNK)
            }
            PagedBy::Written(generation) => {
                statement::written_parameters(generation, &after, LINK_HEALTH_CHUNK)
            }
            PagedBy::Class(class) => statement::class_parameters(class, &after, LINK_HEALTH_CHUNK),
            PagedBy::Path(path) => statement::path_parameters(path, &after, LINK_HEALTH_CHUNK),
            PagedBy::Key(key) | PagedBy::TargetTyped(key) => {
                statement::key_parameters(key, &after, LINK_HEALTH_CHUNK)
            }
            PagedBy::Anchored(key, kind, value) => {
                statement::anchored_parameters(key, kind, value, &after, LINK_HEALTH_CHUNK)
            }
            PagedBy::Beneath(prefix) => {
                statement::paged_directory_parameters(prefix, &after, LINK_HEALTH_CHUNK)
            }
        };
        let (links, driven) = read_links(runner, key, self.selected, values)?;
        // A page whose driver read as many rows as its bound may have one
        // after it; a shorter one is the last.
        self.after = driven
            .last()
            .filter(|_| driven.len() == LINK_HEALTH_CHUNK)
            .cloned();
        Ok((!links.is_empty()).then_some(links))
    }
}

/// Judge every link after a from-zero build has landed all facts. Each page
/// commits before its checkpoint; a failure leaves construction unfinished.
/// The mutable store excludes intervening fact writes, keeping the summaries
/// valid across commits. Filled-key totals last for the whole judgment.
pub(crate) fn judge_every_link(
    store: &mut crate::Store,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    counters: &mut crate::DerivationCounters,
    checkpoint: &mut impl FnMut(),
) -> Result<(), StoreError> {
    use crate::counters::Counter;
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("store.link_health_once");
    let finished = !store.under_construction();
    // Probe the findings about links (`ordinal IS NOT NULL`) once in O(1) before
    // paging so chunks can skip per-chunk `discard_judged` whenever no prior
    // link-health findings stand.
    let prior_link_findings = has_prior_link_findings(store.database.connection())?;
    let mut pages = Pages::every();
    let mut summaries = KeySummaries::default();
    while pages.after.is_some() {
        let transaction = store
            .database
            .immediate_transaction("opening a link-health judgment chunk")?;
        let Some(links) = pages.next(
            &OnWriter {
                connection: &transaction,
                work,
            },
            SuffixKey::Comparison,
        )?
        else {
            break;
        };
        let fingerprint: String =
            norn_db::meta::get_meta(&transaction, crate::ddl::meta::VAULT_SCHEMA_FINGERPRINT)?
                .unwrap_or_default();
        let discarded = if prior_link_findings {
            discard_judged(&transaction, &links, &fingerprint)?
        } else {
            0
        };
        let resolved = summaries.keys_resolved();
        let candidates = summaries.candidates_read();
        let target_types = summaries.target_types_judged();
        let findings = judge_links(&transaction, work, ignore, &links, &mut summaries)?;
        if finished && discarded != 0 && findings.is_empty() {
            // A snapshot can observe ended link findings even when there are
            // no replacements to take a write generation.
            norn_db::meta::next_generation(&transaction)?;
        }
        if !findings.is_empty() {
            let generation = norn_db::meta::next_generation(&transaction)?;
            for finding in &findings {
                request::write_finding_stamped(&transaction, finding, &fingerprint, generation)?;
            }
        }
        transaction
            .commit()
            .map_err(|error| crate::error::sql("committing a link-health judgment chunk", error))?;
        counters.add(Counter::LinksJudged, links.len() as u64);
        counters.add(Counter::FindingsDiscarded, discarded);
        counters.add(Counter::FindingsWritten, findings.len() as u64);
        counters.add(
            Counter::LinkHealthKeysResolved,
            summaries.keys_resolved() - resolved,
        );
        counters.add(
            Counter::LinkHealthCandidatesRead,
            summaries.candidates_read() - candidates,
        );
        counters.add(
            Counter::TargetTypesJudged,
            summaries.target_types_judged() - target_types,
        );
        summaries.keep_only_keys_of(&links);
        checkpoint();
    }
    Ok(())
}

/// Judge every stored link inside a caller-owned write transaction, filing all
/// link-health findings under `fingerprint` and `generation` without per-chunk
/// commits. Used by in-database schema reloads when `ambiguity_ignore` changed.
pub(crate) fn judge_every_link_in_transaction(
    transaction: &Transaction<'_>,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    fingerprint: &str,
    generation: i64,
    checkpoint: &mut impl FnMut(),
) -> Result<Redecided, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("store.link_health_once");
    let prior_link_findings = has_prior_link_findings(transaction)?;
    judge_pages_in_transaction(
        transaction,
        work,
        ignore,
        (fingerprint, generation),
        Pages::every(),
        prior_link_findings,
        checkpoint,
    )
}

/// Judge again every link the rules hold to a target type, inside a
/// caller-owned write transaction. Used by an in-database reload that kept
/// link health: what the rules allow, whom they cite and which documents are
/// judged at all may each have moved, and a constrained link's own findings
/// are what any of them reaches, so the work is those links and the keys they
/// hold.
pub(crate) fn judge_target_types_in_transaction(
    transaction: &Transaction<'_>,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    fingerprint: &str,
    generation: i64,
    checkpoint: &mut impl FnMut(),
) -> Result<Redecided, StoreError> {
    judge_pages_in_transaction(
        transaction,
        work,
        ignore,
        (fingerprint, generation),
        Pages::every_target_typed(),
        true,
        checkpoint,
    )
}

/// Judge the links `pages` reads, a page at a time, filing what is found under
/// the fingerprint and generation of `stamp`, each page's standing findings
/// discarded first where `discarding`.
fn judge_pages_in_transaction(
    transaction: &Transaction<'_>,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    (fingerprint, generation): (&str, i64),
    mut pages: Pages<'_>,
    discarding: bool,
    checkpoint: &mut impl FnMut(),
) -> Result<Redecided, StoreError> {
    let mut summaries = KeySummaries::default();
    let mut total = Redecided::default();
    while pages.after.is_some() {
        let Some(links) = pages.next(
            &OnWriter {
                connection: transaction,
                work,
            },
            SuffixKey::Comparison,
        )?
        else {
            break;
        };
        let discarded = if discarding {
            discard_judged(transaction, &links, fingerprint)?
        } else {
            0
        };
        let findings = judge_links(transaction, work, ignore, &links, &mut summaries)?;
        for finding in &findings {
            request::write_finding_stamped(transaction, finding, fingerprint, generation)?;
        }
        total.links += links.len() as u64;
        total.discarded += discarded;
        total.findings += findings.len() as u64;
        summaries.keep_only_keys_of(&links);
        checkpoint();
    }
    total.resolved_by(&summaries);
    Ok(total)
}

/// Judge every link the documents at `documents` hold inside a caller-owned
/// write transaction, filing what it finds under `fingerprint` and
/// `generation`, each document's links a chunk at a time. Used by an
/// in-database reload that moved documents out of the validation exemption:
/// their links held no finding, and nothing else they name moved, so the
/// work is their links and the keys those hold.
pub(crate) fn judge_documents_in_transaction(
    transaction: &Transaction<'_>,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    documents: &[DocumentPath],
    fingerprint: &str,
    generation: i64,
) -> Result<Redecided, StoreError> {
    let writer = OnWriter {
        connection: transaction,
        work,
    };
    let mut summaries = KeySummaries::default();
    let mut total = Redecided::default();
    for document in documents {
        let mut pages = Pages::document(document);
        while let Some(links) = pages.next(&writer, SuffixKey::Comparison)? {
            let findings = judge_links(transaction, work, ignore, &links, &mut summaries)?;
            for finding in &findings {
                request::write_finding_stamped(transaction, finding, fingerprint, generation)?;
            }
            total.links += links.len() as u64;
            total.findings += findings.len() as u64;
            summaries.keep_only_keys_of(&links);
        }
    }
    total.resolved_by(&summaries);
    Ok(total)
}

fn has_prior_link_findings(connection: &Connection) -> Result<bool, StoreError> {
    connection
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM findings WHERE ordinal IS NOT NULL)")
        .and_then(|mut stmt| stmt.query_row([], |row| row.get::<_, bool>(0)))
        .map_err(|error| crate::error::sql("probing prior link-health findings", error))
}

/// What one changeset's link-health re-decision did.
#[derive(Debug, Default)]
pub(crate) struct Redecided {
    /// Links judged, each once however many ways the changeset reached it,
    /// but for the one link [`redecide`]'s anchor arm may judge again.
    pub(crate) links: u64,
    /// Keys resolved: each key once across a run of consecutive chunks
    /// holding it, and once more for each later run.
    pub(crate) keys_resolved: u64,
    /// Candidates the resolution read: each resolution's head, and each
    /// filled key's whole total the one time it is counted.
    pub(crate) candidates_read: u64,
    /// Findings filed.
    pub(crate) findings: u64,
    /// Findings the re-decision discarded: under the classes the changeset
    /// changed, beneath its directories, about each link the arms of an
    /// in-place rewrite judged, and, in a construction rejudgment, about each
    /// link it judged.
    pub(crate) discarded: u64,
    /// Constrained links held to a target type: those among
    /// [`Redecided::links`] that named exactly one document.
    pub(crate) target_types: u64,
}

impl Redecided {
    /// Take from `summaries` what the judgments against it resolved and read.
    fn resolved_by(&mut self, summaries: &KeySummaries) {
        self.keys_resolved = summaries.keys_resolved();
        self.candidates_read = summaries.candidates_read();
        self.target_types = summaries.target_types_judged();
    }
}

/// Re-decide the link health of every link the changeset that stamped
/// `generation` reaches, inside its `transaction`, and file the findings:
///
/// 1. every link a document the changeset wrote holds — those stamped with
///    `generation`;
/// 2. for each of `classes`, the classes of the paths whose names it moved,
///    in order: every link a finding standing under the class was about, and
///    every suffix-addressed link whose keys fall in the class;
/// 3. every path-addressed link whose key is one of `paths`, the same paths
///    as path keys;
/// 4. every path-addressed link beneath one of `directories`;
/// 5. for each key in the anchors `moves` holds and each value moved under
///    it, every anchored link held under that key whose anchor that value
///    matches: the anchored links that could name a document whose anchor
///    values an in-place rewrite moved, and that name a moved value;
/// 6. last, for each key in the types `moves` holds, every link held under
///    that key that the rules hold to a target type: the constrained links
///    that could name a document whose `type` an in-place rewrite moved.
///
/// An in-place rewrite names neither a class nor a path
/// ([`crate::IncrementOutcome::affected_classes`]): one that moves no anchor
/// value and no `type` reaches only the first arm, and one that moves some
/// reaches the first beside the fifth, the sixth or both.
///
/// **The second arm is where a class's findings are discarded.** Each class
/// first reads the findings standing under it that the changeset did not
/// file, a chunk at a time, discards them, and judges each link one of them
/// was about that holds no suffix key in any of `classes`: a finding keyed
/// under the class only through a candidate's naming class, whose link no key
/// of the class reaches. Such a link holds no key in `paths` either, since
/// the path discard took every finding keyed by one before the re-decision
/// began. The discard is known from the rows it takes, a chunk at a time, so
/// nothing past a chunk is held. A link's two findings, about its health and
/// its note's type, are held under the same keys but may fall in two chunks,
/// so each link judged here loses whichever still stands first.
///
/// **Every finding a re-decided link held is gone before it is judged**, so
/// its new finding never meets the old one: the subject discard took every
/// finding at a written document's path; a finding carries every key its link
/// is held under, so the path discard took the finding of every link the
/// third arm reaches; a finding a link the second arm reaches under one
/// of its keys was keyed under that key's class, which the class's own
/// findings pass, or an earlier class's, discarded first; and the fifth and
/// sixth arms discard the findings about each chunk of their links before
/// they judge them, since no name of theirs moved and no discard above
/// reached them.
///
/// **Each link is judged once.** A link the changeset reaches more than one
/// way is judged by the first arm that reaches it and skipped by the rest,
/// and which arm is first is a predicate over the link's own facts: a link
/// whose document the changeset stamped belongs to the first arm; a link
/// holding a suffix key in an affected class belongs to the least such
/// class's keyed pass; a link a finding under a class was about and no such
/// key reaches belongs to the findings pass that discarded that finding, which
/// is the only pass that ever reads it; a link the third arm reaches under
/// one key belongs to the least of its affected paths; a link the fifth
/// arm alone reaches belongs to the least key and value it is held under and
/// named by among those `moves` names together; and a link the sixth arm alone
/// reaches belongs to the least of its keys there. So nothing is remembered
/// between chunks but the key summaries, and the arms hold no set of the
/// links they judged. **The one exception** is a link the findings pass
/// judged because a finding about it stood under a candidate's naming class,
/// which nothing in its own facts records: the fifth or the sixth arm may
/// reach it too, and its discard takes the findings the findings pass filed
/// before it files the same again, so the store stays exact and only the work
/// is counted twice.
///
/// Each arm is read a chunk of [`LINK_HEALTH_CHUNK`] links at a time, judged
/// and filed before the next is read, against one set of key summaries
/// ([`KeySummaries`]) passed from chunk to chunk. A class's two passes and a path key's pass each run only
/// where [`occupied`] finds something they would read, so a key nothing is
/// held under costs a share of one statement and no pass.
///
/// **What is kept between chunks is the keys the last chunk held.** After a
/// chunk is filed, every summary no link in it holds is forgotten, in every
/// arm alike, so what is held at once is a chunk and the keys of two chunks
/// at most, never the re-decided set. A link holds a key in each class its
/// optional `.md` spellings name and one per path its rooted name spells, and those other
/// classes and paths fall outside the walk under way, so no walk order tells
/// when one of them is passed; the chunk that held it is what does. A key
/// held by consecutive chunks is resolved once across them — a hub class's
/// one key, and a key every page of its walk carries — and a key a later
/// chunk holds after a chunk that did not is resolved again: its head, at
/// most [`CANDIDATE_HEAD`] rows, is read once more. A filled key's exact
/// total outlives its head, so what a key names is counted once per
/// changeset and the work stays the links plus the candidates: the totals
/// kept are one per distinct filled key the re-decided links hold.
#[allow(clippy::too_many_arguments)]
pub(crate) fn redecide(
    transaction: &Transaction<'_>,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    generation: Option<i64>,
    classes: &BTreeSet<ClassKey>,
    paths: &BTreeSet<PathKey>,
    directories: &BTreeSet<DirectoryPrefix>,
    moves: &InPlaceMoves,
) -> Result<Redecided, StoreError> {
    redecide_reach(
        transaction,
        work,
        ignore,
        generation,
        classes,
        paths,
        directories,
        moves,
        None,
    )
}

/// Re-decide a construction requeue, including outgoing links across all its commits.
///
/// With `documents`, it is a construction rejudgment, whose reach was
/// gathered by changesets that may have run before the from-zero judgment
/// filed its findings. Their discards then took nothing, so the rule that
/// every finding a re-decided link held is gone before it is judged is kept
/// here instead: each chunk first discards the link-health findings about its
/// own links, as the judgment does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn redecide_reach(
    transaction: &Transaction<'_>,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    generation: Option<i64>,
    classes: &BTreeSet<ClassKey>,
    paths: &BTreeSet<PathKey>,
    directories: &BTreeSet<DirectoryPrefix>,
    moves: &InPlaceMoves,
    documents: Option<&BTreeSet<DocumentPath>>,
) -> Result<Redecided, StoreError> {
    let key = SuffixKey::Comparison;
    let writer = OnWriter {
        connection: transaction,
        work,
    };
    debug_assert!(
        classes.is_empty() || generation.is_some() || documents.is_some(),
        "class findings discard requires a generation stamp"
    );
    let stamp = generation.unwrap_or(-1);
    let rewritten: BTreeSet<_> = documents
        .into_iter()
        .flatten()
        .map(DocumentPath::as_str)
        .collect();
    // A construction rejudgment can follow a judgment that filed findings its
    // reach's own discards ran too early to take: an increment during
    // Relations discards at once, and the judgment may run after it. So each
    // link it judges first loses the link-health finding standing about it,
    // which is what the judgment itself does. A warm changeset's discards run
    // in its own transaction, before this re-decision, and need no second.
    let construction_fingerprint: Option<String> = match documents {
        Some(_) => Some(
            norn_db::meta::get_meta(transaction, crate::ddl::meta::VAULT_SCHEMA_FINGERPRINT)?
                .unwrap_or_default(),
        ),
        None => None,
    };
    let mut range_discarded = 0;
    for prefix in directories {
        let (lower, upper) = statement::directory_bounds(prefix);
        range_discarded += transaction.execute(
            "DELETE FROM findings WHERE id IN (SELECT finding FROM finding_paths WHERE path_key >= ?1 AND path_key < ?2)",
            norn_db::rusqlite::params![lower, upper],
        ).map_err(|error| crate::error::sql("discarding findings beneath a directory", error))? as u64;
    }
    let mut summaries = KeySummaries::default();
    let anchors = &moves.anchors;
    let mut judged_discarded = 0;
    let mut named_discarded = 0;
    let mut redecided = Redecided {
        discarded: range_discarded,
        ..Redecided::default()
    };
    let mut finding_stamp: Option<(String, i64)> = None;
    let mut file = |links: Vec<Held>, summaries: &mut KeySummaries| -> Result<(), StoreError> {
        if links.is_empty() {
            return Ok(());
        }
        redecided.links += links.len() as u64;
        if let Some(fingerprint) = &construction_fingerprint {
            judged_discarded += discard_judged(transaction, &links, fingerprint)?;
        }
        let findings = judge_links(transaction, work, ignore, &links, summaries)?;
        if !findings.is_empty() {
            let (fingerprint, finding_generation) = match &finding_stamp {
                Some((fp, finding_generation)) => (fp.as_str(), *finding_generation),
                None => {
                    let fp = match &construction_fingerprint {
                        Some(fp) => fp.clone(),
                        None => norn_db::meta::get_meta(
                            transaction,
                            crate::ddl::meta::VAULT_SCHEMA_FINGERPRINT,
                        )?
                        .unwrap_or_default(),
                    };
                    let finding_generation = norn_db::meta::next_generation(transaction)?;
                    finding_stamp = Some((fp, finding_generation));
                    let (fp, finding_generation) =
                        finding_stamp.as_ref().expect("just initialized");
                    (fp.as_str(), *finding_generation)
                }
            };
            for finding in &findings {
                request::write_finding_stamped(
                    transaction,
                    finding,
                    fingerprint,
                    finding_generation,
                )?;
                redecided.findings += 1;
            }
        }
        // What the next chunk may reuse is what this one held: a key it
        // holds too is resolved once between them, and a key it does not
        // hold is resolved again, so what is kept is two chunks' keys at
        // most, whatever the changeset re-decides.
        summaries.keep_only_keys_of(&links);
        // The point a re-decision can be torn at: a chunk filed, the
        // transaction open, nothing committed. A build without the
        // `induced-failure` feature carries no check here.
        #[cfg(feature = "induced-failure")]
        crate::faults::abort_if_the_redecision_is_torn();
        Ok(())
    };

    if let Some(documents) = documents {
        for document in documents {
            let mut pages = Pages::document(document);
            while let Some(links) = pages.next(&writer, key)? {
                file(links, &mut summaries)?;
            }
        }
    } else if let Some(generation) = generation {
        let mut written = Pages::written(generation);
        while let Some(links) = written.next(&writer, key)? {
            file(links, &mut summaries)?;
        }
    }
    // A pass runs only over a key it could read something under, a chunk of
    // the keys asked about at a time.
    let listed: Vec<&ClassKey> = classes.iter().collect();
    for chunk in listed.chunks(LINK_HEALTH_CHUNK) {
        let occupied = occupied(&writer, key, chunk, &[])?;
        for (at, class) in chunk.iter().copied().enumerate() {
            // The findings standing under the class go first, where any
            // stands, a page at a time, and each link one of them was about is
            // judged here where no arm reaches it by a key: the finding was
            // keyed under the class only by a candidate's name.
            let mut after = After::class_start(class);
            while occupied.class_findings.contains(&at) {
                let page = Request::read_all_on(
                    transaction,
                    work,
                    &statement::class_findings_sql(),
                    params_from_iter(statement::class_findings_parameters(
                        class,
                        &after,
                        stamp,
                        LINK_HEALTH_CHUNK,
                    )),
                    |row| {
                        Ok(Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                        )))
                    },
                    "reading the findings standing under a class",
                )?;
                let last = page.len() < LINK_HEALTH_CHUNK;
                let Some((text, finding, _)) = page.last() else {
                    break;
                };
                after = After {
                    text: text.clone(),
                    first: *finding,
                    second: 0,
                };
                let findings: BTreeSet<i64> = page.iter().map(|(_, finding, _)| *finding).collect();
                let links: BTreeSet<i64> = page.iter().filter_map(|(_, _, link)| *link).collect();
                redecided.discarded += discard(transaction, &findings)?;
                let mut links = read_links_by_id(&writer, key, &links)?;
                links.retain(|held| !reached_by_a_class(held, classes));
                // The link's other finding may stand in the next page still.
                named_discarded += discard_standing(transaction, &links)?;
                file(links, &mut summaries)?;
                if last {
                    break;
                }
            }

            if !occupied.class_links.contains(&at) {
                continue;
            }
            let mut pages = Pages::new(LinkSelection::Class(class));
            while let Some(mut links) = pages.next(&writer, key)? {
                links.retain(|held| {
                    held.generation != stamp
                        && !rewritten.contains(held.holder.as_str())
                        && !held.keys.iter().any(|(text, segments, _)| {
                            segments.is_some()
                                && class_of(text).is_some_and(|other| {
                                    other < class.as_str() && classes_hold(classes, other)
                                })
                        })
                });
                file(links, &mut summaries)?;
            }
        }
    }
    let listed: Vec<&PathKey> = paths.iter().collect();
    for chunk in listed.chunks(LINK_HEALTH_CHUNK) {
        let occupied = occupied(&writer, key, &[], chunk)?;
        for path in occupied.paths.into_iter().map(|at| chunk[at]) {
            let mut pages = Pages::new(LinkSelection::Path(path));
            while let Some(mut links) = pages.next(&writer, key)? {
                links.retain(|held| {
                    held.generation != stamp
                        && !rewritten.contains(held.holder.as_str())
                        && !held.keys.iter().any(|(text, segments, _)| {
                            segments.is_none()
                                && text.as_str() < path.as_str()
                                && PathKey::new(text).is_ok_and(|other| paths.contains(&other))
                        })
                });
                file(links, &mut summaries)?;
            }
        }
    }
    for prefix in directories {
        let mut pages = Pages::new(LinkSelection::Beneath(prefix));
        while let Some(mut links) = pages.next(&writer, key)? {
            links.retain(|held| {
                held.generation != stamp
                    && !rewritten.contains(held.holder.as_str())
                    && !reached_by_a_class(held, classes)
                    && !held.keys.iter().any(|(text, segments, _)| {
                        segments.is_none()
                            && PathKey::new(text).is_ok_and(|path| paths.contains(&path))
                    })
                    && !directories
                        .range(..prefix)
                        .any(|earlier| beneath(held, earlier))
            });
            file(links, &mut summaries)?;
        }
    }
    // The anchor arm, last: the anchored links that could name a document
    // whose anchor values an in-place rewrite moved and that name a moved
    // value, each judged at the first seek that reaches it. No discard so
    // far reached their findings, since no name of theirs moved, so each
    // chunk takes the findings about its own links before they are judged
    // again; running last, it also takes the finding of a link an earlier arm
    // judged only through a candidate's naming class, which it files again.
    // A key is asked about first, as the arms above ask: most notes an edit
    // retitles or retypes are ones no link names.
    let reached_earlier = |held: &Held| {
        held.generation == stamp
            || rewritten.contains(held.holder.as_str())
            || reached_by_a_class(held, classes)
            || held.keys.iter().any(|(text, segments, _)| {
                segments.is_none() && PathKey::new(text).is_ok_and(|path| paths.contains(&path))
            })
            || directories.iter().any(|prefix| beneath(held, prefix))
    };
    let mut in_place_discarded = 0;
    let listed: Vec<&str> = anchors.keys().map(String::as_str).collect();
    for chunk in listed.chunks(LINK_HEALTH_CHUNK) {
        let occupied = occupied_keys(&writer, key, &[], chunk)?;
        for held_under in occupied.paths.into_iter().map(|at| chunk[at]) {
            for (kind, value) in &anchors[held_under] {
                let mut pages = Pages::anchored(held_under, *kind, value);
                while let Some(mut links) = pages.next(&writer, key)? {
                    links.retain(|held| {
                        !reached_earlier(held)
                            && first_anchored_seek(held, anchors)
                                == Some((held_under, *kind, value.as_str()))
                    });
                    in_place_discarded += discard_standing(transaction, &links)?;
                    file(links, &mut summaries)?;
                }
            }
        }
    }
    // The type arm, after the anchor arm and for the same reasons: the
    // constrained links that could name a document whose `type` moved, each
    // judged at its least moved key, less those the anchor arm judged.
    let listed: Vec<&str> = moves.types.iter().map(String::as_str).collect();
    for chunk in listed.chunks(LINK_HEALTH_CHUNK) {
        let occupied = occupied_keys(&writer, key, &[], chunk)?;
        for held_under in occupied.paths.into_iter().map(|at| chunk[at]) {
            let mut pages = Pages::target_typed(held_under);
            while let Some(mut links) = pages.next(&writer, key)? {
                links.retain(|held| {
                    !reached_earlier(held)
                        && first_anchored_seek(held, anchors).is_none()
                        && !held.keys.iter().any(|(text, _, _)| {
                            text.as_str() < held_under && moves.types.contains(text)
                        })
                });
                in_place_discarded += discard_standing(transaction, &links)?;
                file(links, &mut summaries)?;
            }
        }
    }
    redecided.discarded += judged_discarded + named_discarded + in_place_discarded;
    redecided.resolved_by(&summaries);
    Ok(redecided)
}

/// Which of the keys a re-decision was handed its passes could reach
/// anything under: positions in the lists [`occupied`] was asked about.
#[derive(Debug, Default)]
struct Occupied {
    /// The classes a suffix comparison key falls in.
    class_links: BTreeSet<usize>,
    /// The classes a finding is held under.
    class_findings: BTreeSet<usize>,
    /// The path keys a link is held under.
    paths: BTreeSet<usize>,
}

/// Which of `classes` and of `paths` a re-decision's passes could reach
/// anything under ([`statement::occupied_sql`]).
///
/// Most classes and paths a mass delete names are ones no link and no finding
/// is held under, and their passes would each run a statement to read
/// nothing. So the re-decision asks about its keys [`LINK_HEALTH_CHUNK`] at a
/// time, one statement a chunk, and runs a pass only over a key that pass
/// would read something under: a key nothing is held under costs its share
/// of that statement and no statement of its own. Passing a pass over changes
/// nothing another pass decides, since each such decision asks whether a link
/// holds a key under a class or at a path, and no link holds one under a key
/// whose pass is passed over.
fn occupied(
    runner: &impl Runner,
    key: SuffixKey,
    classes: &[&ClassKey],
    paths: &[&PathKey],
) -> Result<Occupied, StoreError> {
    let paths: Vec<&str> = paths.iter().map(|path| path.as_str()).collect();
    occupied_keys(runner, key, classes, &paths)
}

/// [`occupied`] over `paths` given as the keys the link index holds, of
/// either kind: the path arm's equality seek reads a suffix key as it reads
/// a path key, since the index holds each as written.
fn occupied_keys(
    runner: &impl Runner,
    key: SuffixKey,
    classes: &[&ClassKey],
    paths: &[&str],
) -> Result<Occupied, StoreError> {
    let rows = runner.read_all(
        ResolutionStatement::Occupied,
        statement::occupied_sql(key),
        statement::occupied_parameters(classes, paths)?,
        |row| Ok(Ok((row.get::<_, i64>(0)?, row.get::<_, usize>(1)?))),
        "asking which keys a re-decision reaches anything under",
    )?;
    let mut occupied = Occupied::default();
    for (arm, at) in rows {
        let held = match arm {
            statement::CLASS_ARM => Some((&mut occupied.class_links, classes.len())),
            statement::FINDINGS_ARM => Some((&mut occupied.class_findings, classes.len())),
            statement::PATH_ARM => Some((&mut occupied.paths, paths.len())),
            _ => None,
        };
        match held {
            Some((held, listed)) if at < listed => held.insert(at),
            _ => {
                return Err(StoreError::Damaged {
                    what: format!("an occupancy read answered a key it was not asked, {arm}:{at}"),
                });
            }
        };
    }
    Ok(occupied)
}

/// Whether `held` holds a suffix key in one of `classes`: a link the class arm
/// reaches by its own key.
fn reached_by_a_class(held: &Held, classes: &BTreeSet<ClassKey>) -> bool {
    held.keys.iter().any(|(text, segments, _)| {
        segments.is_some() && class_of(text).is_some_and(|class| classes_hold(classes, class))
    })
}

/// The first seek of the anchor arm that reaches `held`: the least key it is
/// held under and value its anchor is matched by that `anchors` names
/// together, in the order the arm walks them. `None` for a link the arm does
/// not reach.
fn first_anchored_seek<'h>(
    held: &'h Held,
    anchors: &AnchorMoves,
) -> Option<(&'h str, AnchorKind, &'h str)> {
    let values = crate::anchor::values_of(held.link.fact.anchor.as_ref());
    held.keys
        .iter()
        .filter_map(|(text, _, _)| anchors.get(text).map(|moved| (text.as_str(), moved)))
        .flat_map(|(text, moved)| {
            values
                .iter()
                .filter(|(kind, value)| moved.contains(&(*kind, (*value).to_string())))
                .map(move |(kind, value)| (text, *kind, *value))
        })
        .min()
}

/// Discard the findings whose row ids `findings` holds, and report how many
/// went.
fn discard(transaction: &Transaction<'_>, findings: &BTreeSet<i64>) -> Result<u64, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("health.discard");
    if findings.is_empty() {
        return Ok(0);
    }
    let ids: Vec<i64> = findings.iter().copied().collect();
    let values = statement::ids_parameters(&ids)?;
    #[cfg(feature = "induced-failure")]
    let prepare_timing = norn_db::profiling::span("health.prepare_discard");
    let mut statement = transaction
        .prepare_cached(&statement::discard_sql())
        .map_err(|error| crate::error::sql("discarding the findings under a class", error))?;
    #[cfg(feature = "induced-failure")]
    drop(prepare_timing);
    let discarded = statement
        .execute(params_from_iter(values))
        .map_err(|error| crate::error::sql("discarding the findings under a class", error))?;
    Ok(discarded as u64)
}

/// Discard the store's findings standing about `links` under the pinned
/// fingerprint, as [`discard_judged`] does; nothing is read for no link.
fn discard_standing(transaction: &Transaction<'_>, links: &[Held]) -> Result<u64, StoreError> {
    if links.is_empty() {
        return Ok(0);
    }
    let fingerprint: String =
        norn_db::meta::get_meta(transaction, crate::ddl::meta::VAULT_SCHEMA_FINGERPRINT)?
            .unwrap_or_default();
    discard_judged(transaction, links, &fingerprint)
}

/// Discard the store's findings standing about `links` under
/// `fingerprint`, and report how many went: what a judgment replaces before
/// it files a link's findings. Findings of other kinds at those places stand.
fn discard_judged(
    transaction: &Transaction<'_>,
    links: &[Held],
    fingerprint: &str,
) -> Result<u64, StoreError> {
    let subjects: Vec<_> = links
        .iter()
        .map(|held| (held.holder.as_str(), held.ordinal))
        .collect();
    let discarded = transaction
        .execute(
            &statement::judged_discard_sql(),
            params_from_iter(statement::judged_discard_parameters(
                &subjects,
                fingerprint,
            )?),
        )
        .map_err(|error| crate::error::sql("discarding a judged page's findings", error))?;
    Ok(discarded as u64)
}

/// The links whose row ids `links` holds, read as [`read_links`] reads them.
fn read_links_by_id(
    runner: &impl Runner,
    key: SuffixKey,
    links: &BTreeSet<i64>,
) -> Result<Vec<Held>, StoreError> {
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = links.iter().copied().collect();
    let (links, _) = read_links(
        runner,
        key,
        Selected::Links,
        statement::ids_parameters(&ids)?,
    )?;
    Ok(links)
}

/// The class a suffix key falls in: its first segment, separator included,
/// which is the key of the class every document whose stem that segment spells
/// is in.
fn class_of(key: &str) -> Option<&str> {
    key.find('/').map(|at| &key[..=at])
}

/// Whether `classes` holds the class spelled `class`.
fn classes_hold(classes: &BTreeSet<ClassKey>, class: &str) -> bool {
    ClassKey::new(class).is_ok_and(|class| classes.contains(&class))
}

/// The findings about `links`, judged as [`judge`] states, resolving each key
/// `summaries` does not yet hold. The findings are in the order `links` is.
fn judge_links(
    connection: &Connection,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    links: &[Held],
    summaries: &mut KeySummaries,
) -> Result<Vec<FindingFacts>, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("health.judge");
    // A link an exempt document holds is judged to nothing before any key it
    // holds is resolved, so the exemption costs nothing but the column read
    // beside each link, and a copy of the judged links of a chunk that holds
    // an exempt one.
    let judged: Vec<Held>;
    let links: &[Held] = if links.iter().any(|held| held.exempt) {
        judged = links.iter().filter(|held| !held.exempt).cloned().collect();
        &judged
    } else {
        links
    };
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let key = SuffixKey::Comparison;
    resolve_keys(connection, work, key, links, summaries)?;

    let mut marked_dirs: BTreeMap<&str, bool> = BTreeMap::new();
    let verdicts = links
        .iter()
        .map(|held| verdict(connection, work, held, summaries, &mut marked_dirs))
        .collect::<Result<Vec<Option<Verdict>>, StoreError>>()?;
    let missing = missing_anchors(connection, work, links, &verdicts)?;
    let mistyped = wrong_target_types(connection, work, links, &verdicts, summaries)?;

    let mut named: BTreeMap<i64, &str> = BTreeMap::new();
    for (at, verdict) in verdicts.iter().enumerate() {
        match verdict {
            Some(Verdict::Ambiguous { head, .. }) => {
                named.extend(head.iter().map(|one| (one.id, one.path.as_str())));
            }
            Some(Verdict::One(one))
                if missing.contains_key(&at)
                    || mistyped.contains_key(&at)
                    || is_vault_scheme(&links[at]) =>
            {
                named.insert(one.id, one.path.as_str());
            }
            _ => {}
        }
    }
    // Each candidate is named once per set of summaries: a candidate an
    // earlier chunk named keeps the name it was named by.
    named.retain(|id, _| !summaries.names.contains_key(id));
    let named = candidate_names(connection, work, ignore, &named)?;
    summaries.names.extend(named);
    let names = &summaries.names;

    let mut findings = Vec::new();
    for (at, (held, verdict)) in links.iter().zip(verdicts).enumerate() {
        let typed = match &verdict {
            Some(Verdict::One(one)) => mistyped
                .get(&at)
                .map(|value| wrong_target_type(held, one, value.clone(), names))
                .transpose()?,
            _ => None,
        };
        let health = match (verdict, missing.get(&at)) {
            (Some(Verdict::Broken), _) => Some((FindingKind::Broken, Vec::new(), 0, BROKEN)),
            (Some(Verdict::Ambiguous { head, total }), _) => {
                Some((FindingKind::Ambiguous, head, total, AMBIGUOUS))
            }
            (Some(Verdict::One(one)), Some(&(kind, message))) => {
                Some((kind, vec![one], 1, message))
            }
            // A link has one health finding, so the missing anchor above takes
            // precedence over the scheme.
            (Some(Verdict::One(one)), None) if is_vault_scheme(held) => {
                Some((FindingKind::VaultScheme, vec![one], 1, VAULT_SCHEME))
            }
            (Some(Verdict::One(_)) | None, _) => None,
        };
        if let Some((kind, head, total, message)) = health {
            findings.push(finding(held, kind, &head, total, message, names)?);
        }
        findings.extend(typed);
    }
    Ok(findings)
}

/// Whether `held` was written through `vault://`, a scheme Obsidian cannot
/// open, whichever family wrote it.
fn is_vault_scheme(held: &Held) -> bool {
    held.link.fact.protocol.as_deref() == Some(VAULT_PROTOCOL)
}

/// The links one read of [`statement::links_sql`] in the shape `selected`
/// reaches, bound to `values`, each with its keys in the key space `key`
/// selects, in the order of the holding path, then the ordinal; and the
/// driver rows a paged read reached, in order, the last of which a page
/// resumes past.
fn read_links(
    runner: &impl Runner,
    key: SuffixKey,
    selected: Selected,
    values: Vec<Value>,
) -> Result<(Vec<Held>, BTreeSet<After>), StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("health.read_links");
    // A snapshot runs this only in the shape that pages one key's links, so
    // that is the name it records; the writer records no name.
    let rows = runner.read_all(
        ResolutionStatement::KeyLinks,
        statement::links_sql(key, selected),
        values,
        |row| {
            let link = stored_link_row(row)?;
            let holder: String = row.get(14)?;
            let id: i64 = row.get(15)?;
            let ordinal: i64 = row.get(16)?;
            let key: Option<String> = row.get(17)?;
            let segments: Option<i64> = row.get(18)?;
            let generation: i64 = row.get(19)?;
            let marks_present: bool = row.get(23)?;
            let exempt: bool = row.get(24)?;
            let target_types = stored_target_types(row, 25)?;
            let after = match row.get::<_, Option<String>>(20)? {
                Some(text) => Some(After {
                    text,
                    first: row.get(21)?,
                    second: row.get(22)?,
                }),
                None => None,
            };
            Ok(link.and_then(|link| {
                let target_types = target_types?;
                let ordinal = u64::try_from(ordinal)
                    .map_err(|_| unreadable("links.ordinal", &ordinal.to_string()))?;
                let segments = segments
                    .map(|segments| {
                        u64::try_from(segments)
                            .map_err(|_| unreadable("link_keys.segments", &segments.to_string()))
                    })
                    .transpose()?;
                Ok((
                    (holder, exempt),
                    marks_present,
                    generation,
                    id,
                    ordinal,
                    link,
                    key.map(|key| (key, segments, true)),
                    after,
                    target_types,
                ))
            }))
        },
        "reading the links a judgment judges",
    )?;
    let mut links: Vec<Held> = Vec::new();
    let mut by_id: HashMap<i64, usize> = HashMap::new();
    let mut driven: BTreeSet<After> = BTreeSet::new();
    for (
        (holder, exempt),
        marks_present,
        generation,
        id,
        ordinal,
        link,
        key,
        after,
        target_types,
    ) in rows
    {
        driven.extend(after);
        let at = *by_id.entry(id).or_insert_with(|| {
            links.push(Held {
                holder,
                exempt,
                marks_present,
                generation,
                id,
                ordinal,
                link,
                keys: Vec::new(),
                target_types,
            });
            links.len() - 1
        });
        let keys = &mut links[at].keys;
        keys.extend(key.filter(|key| !keys.contains(key)));
    }
    for held in &mut links {
        if held.keys.len() > 1 && held.keys[0].1.is_some() {
            for key in &mut held.keys {
                key.2 = false;
            }
        }
    }
    links.sort_by(|left, right| (&left.holder, left.ordinal).cmp(&(&right.holder, right.ordinal)));
    Ok((links, driven))
}

/// Resolve every distinct key `links` hold that `summaries` does not hold
/// yet: read each one's head, and the total of each whose head filled, and
/// keep them in `summaries`.
fn resolve_keys(
    connection: &Connection,
    work: &ReadWork,
    key: SuffixKey,
    links: &[Held],
    summaries: &mut KeySummaries,
) -> Result<(), StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("health.resolve_keys");
    let unresolved: BTreeSet<&Key> = links
        .iter()
        .flat_map(|held| &held.keys)
        .filter(|key| !summaries.summaries.contains_key(*key))
        .collect();
    if unresolved.is_empty() {
        return Ok(());
    }
    // The keys in the order the two arms list them, each arm's list the
    // statements walk.
    let mut listed: [Vec<&Key>; 2] = [Vec::new(), Vec::new()];
    let mut classes: Vec<(&str, u64, bool)> = Vec::new();
    let mut paths: Vec<&str> = Vec::new();
    for listed_key in unresolved {
        match listed_key {
            (text, Some(segments), files) => {
                classes.push((text, *segments, *files));
                listed[0].push(listed_key);
            }
            (text, None, _) => {
                paths.push(text);
                listed[1].push(listed_key);
            }
        }
    }
    let mut read: [Vec<Summary>; 2] = [
        classes.iter().map(|_| Summary::default()).collect(),
        paths.iter().map(|_| Summary::default()).collect(),
    ];
    let heads = Request::read_all_on(
        connection,
        work,
        &statement::heads_sql(key),
        params_from_iter(statement::heads_parameters(
            &classes,
            &paths,
            CANDIDATE_HEAD,
        )?),
        |row| {
            Ok(Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, usize>(1)?,
                Named {
                    id: row.get(2)?,
                    path: row.get(3)?,
                    rung: row.get(4)?,
                },
            )))
        },
        "reading what a judgment's keys name",
    )?;
    for (arm, index, named) in heads {
        summary(&mut read, arm, index)?.head.push(named);
    }
    // Path heads are bounded per table before merging; the shared ladder
    // keeps the union bounded without letting either kind crowd out the other.
    for heads in &mut read {
        for summary in heads {
            summary.head.sort_by(Named::ladder);
            summary.head.truncate(CANDIDATE_HEAD);
        }
    }

    // A head cut below its bound is the whole of what its key names; only a
    // filled head is counted, and only where no earlier resolution counted it.
    let mut filled: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
    for (arm, heads) in read.iter_mut().enumerate() {
        for (index, summary) in heads.iter_mut().enumerate() {
            summary.total = summary.head.len() as u64;
            let key = listed[arm][index];
            summary.exact = match key {
                (text, Some(_), _) => summary
                    .head
                    .iter()
                    .filter(|named| named.rung == *text)
                    .count() as u64,
                (_, None, _) => 0,
            };
            if summary.head.len() < CANDIDATE_HEAD {
                continue;
            }
            match summaries.totals.get(key) {
                Some((total, exact)) => (summary.total, summary.exact) = (*total, *exact),
                None => filled[arm].push(index),
            }
        }
    }
    if filled.iter().any(|filled| !filled.is_empty()) {
        let classes: Vec<(&str, u64, bool)> = filled[0].iter().map(|at| classes[*at]).collect();
        let paths: Vec<&str> = filled[1].iter().map(|at| paths[*at]).collect();
        let totals = Request::read_all_on(
            connection,
            work,
            &statement::totals_sql(key),
            params_from_iter(statement::totals_parameters(&classes, &paths)?),
            |row| {
                Ok(Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, usize>(1)?,
                    (row.get::<_, u64>(2)?, row.get::<_, u64>(3)?),
                )))
            },
            "counting what a judgment's keys name",
        )?;
        for (arm, at, (total, exact)) in totals {
            let index = usize::try_from(arm)
                .ok()
                .and_then(|arm| filled.get(arm))
                .and_then(|filled| filled.get(at))
                .copied()
                .ok_or_else(|| StoreError::Damaged {
                    what: format!("a count answered a key it was not asked, {arm}:{at}"),
                })?;
            let summary = summary(&mut read, arm, index)?;
            (summary.total, summary.exact) = (total, exact);
        }
    }

    for ((keys, read), counted) in listed.into_iter().zip(read).zip(filled) {
        for (index, (key, summary)) in keys.into_iter().zip(read).enumerate() {
            summaries.resolved += 1;
            // Each arm's counted positions were listed in order.
            if counted.binary_search(&index).is_ok() {
                summaries.candidates += summary.total;
                summaries
                    .totals
                    .insert(key.clone(), (summary.total, summary.exact));
            } else {
                summaries.candidates += summary.head.len() as u64;
            }
            summaries.summaries.insert(key.clone(), summary);
        }
    }
    Ok(())
}

/// What resolving `held` against its keys' summaries found, and `None` where
/// its health raises nothing.
///
/// The exact path comes first: where the link's keys count members at their
/// exact paths, the link names those alone, and its head is the exact members
/// its keys' heads lead with.
fn verdict<'a>(
    connection: &Connection,
    work: &ReadWork,
    held: &'a Held,
    summaries: &KeySummaries,
    marked_dirs: &mut BTreeMap<&'a str, bool>,
) -> Result<Option<Verdict>, StoreError> {
    let read = held
        .keys
        .iter()
        .map(|key| summaries.of(key))
        .collect::<Result<Vec<&Summary>, StoreError>>()?;
    let exact: u64 = read.iter().map(|summary| summary.exact).sum();
    let total: u64 = if exact > 0 {
        exact
    } else {
        read.iter().map(|summary| summary.total).sum()
    };
    let exact_keys: Vec<&str> = held
        .keys
        .iter()
        .filter(|(_, segments, _)| segments.is_some())
        .map(|(text, _, _)| text.as_str())
        .collect();
    let mut head: Vec<Named> = resolve::exact_members(
        &exact_keys,
        read.iter()
            .flat_map(|summary| &summary.head)
            .map(|named| (named.rung.as_str(), named.clone())),
    );
    head.sort_by(Named::ladder);
    let mut gap = TargetGap::None;
    if total == 0 && held.marks_present {
        for (text, segments, _) in &held.keys {
            if segments.is_none()
                && let Some((dir, _)) = text.rsplit_once('/')
            {
                let is_marked = if let Some(&cached) = marked_dirs.get(dir) {
                    cached
                } else {
                    let (sql, values) = statement::directory_probe(text)?;
                    let marked = Request::read_all_on(
                        connection,
                        work,
                        &sql,
                        params_from_iter(values),
                        |row| Ok(Ok(row.get::<_, bool>(0)?)),
                        "probing directory marks",
                    )?;
                    let hit = marked.first() == Some(&true);
                    marked_dirs.insert(dir, hit);
                    hit
                };
                if is_marked {
                    gap = TargetGap::Marked;
                    break;
                }
            }
        }
    }
    Ok(
        match LinkHealth::of_address(held.link.address, total, gap) {
            LinkHealth::Broken => Some(Verdict::Broken),
            LinkHealth::Ambiguous => {
                head.truncate(CANDIDATE_HEAD);
                Some(Verdict::Ambiguous { head, total })
            }
            LinkHealth::Healthy => head.into_iter().next().map(Verdict::One),
            LinkHealth::NotJudged => None,
            // The wire's health is non-exhaustive, so a health it adds compiles
            // here; it stops the judgment rather than raising nothing.
            unknown => unreachable!("a link health the judgment has no finding for: {unknown:?}"),
        },
    )
}

/// Every link naming one document that carries an anchor the document does not
/// hold, by its position in `links`, with the kind and the message its finding
/// is filed under.
fn missing_anchors(
    connection: &Connection,
    work: &ReadWork,
    links: &[Held],
    verdicts: &[Option<Verdict>],
) -> Result<BTreeMap<usize, (FindingKind, &'static str)>, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("health.anchors");
    let (anchored, pairs): (Vec<_>, Vec<_>) = links
        .iter()
        .zip(verdicts)
        .enumerate()
        .filter_map(
            |(at, (held, verdict))| match (verdict, &held.link.fact.anchor) {
                (Some(Verdict::One(one)), Some(anchor)) if one.id > 0 => {
                    Some(((at, missing_kind(anchor)), (held.id, one.id)))
                }
                _ => None,
            },
        )
        .unzip();
    if pairs.is_empty() {
        return Ok(BTreeMap::new());
    }
    let held = Request::read_all_on(
        connection,
        work,
        &statement::anchors_sql(),
        params_from_iter(statement::anchors_parameters(&pairs)?),
        |row| Ok(Ok((row.get::<_, usize>(0)?, row.get::<_, bool>(1)?))),
        "judging the anchors of the links naming one document",
    )?;
    held.into_iter()
        .filter(|(_, held)| !held)
        .map(|(pair, _)| {
            let (at, kind) = anchored
                .get(pair)
                .copied()
                .ok_or_else(|| StoreError::Damaged {
                    what: format!("an anchor read answered a link it was not asked, {pair}"),
                })?;
            let message = match kind {
                FindingKind::MissingBlock => MISSING_BLOCK,
                _ => MISSING_HEADING,
            };
            Ok((at, (kind, message)))
        })
        .collect()
}

/// The `type` a document holds, as a target type compares it.
enum HeldType {
    /// One value, by the text its field row holds.
    Scalar(String),
    /// A list or a map, by its canonical JSON, which is no type's name.
    Composite(String),
    /// None, or a null one.
    Missing,
}

/// Every constrained link naming one document whose `type` its rules do not
/// allow, by its position in `links`, with the type found as a finding's
/// value spells it, `None` where the document has none.
///
/// Each distinct document is read once, however many of the links name it,
/// and a link whose document answers no type to judge ([`statement::target_types_sql`])
/// is passed over. A vault file, whose row id is negative, is no document.
fn wrong_target_types(
    connection: &Connection,
    work: &ReadWork,
    links: &[Held],
    verdicts: &[Option<Verdict>],
    summaries: &mut KeySummaries,
) -> Result<BTreeMap<usize, Option<String>>, StoreError> {
    let constrained: Vec<(usize, &TargetTypes, i64)> = links
        .iter()
        .zip(verdicts)
        .enumerate()
        .filter_map(
            |(at, (held, verdict))| match (verdict, &held.target_types) {
                (Some(Verdict::One(one)), Some(held_to)) if one.id > 0 => {
                    Some((at, held_to, one.id))
                }
                _ => None,
            },
        )
        .collect();
    if constrained.is_empty() {
        return Ok(BTreeMap::new());
    }
    summaries.target_types += constrained.len() as u64;
    let targets: BTreeSet<i64> = constrained.iter().map(|(_, _, target)| *target).collect();
    let types: HashMap<i64, HeldType> = Request::read_all_on(
        connection,
        work,
        &statement::target_types_sql(),
        params_from_iter(statement::ids_parameters(
            &targets.into_iter().collect::<Vec<i64>>(),
        )?),
        |row| {
            let composite: Option<String> = row.get(3)?;
            let scalar: Option<String> = row.get(2)?;
            let held = match (composite, scalar) {
                (Some(json), _) => HeldType::Composite(json),
                (None, Some(text)) => HeldType::Scalar(text),
                (None, None) => HeldType::Missing,
            };
            Ok(Ok((row.get::<_, i64>(0)?, held)))
        },
        "reading the types of the documents constrained links name",
    )?
    .into_iter()
    .collect();
    Ok(constrained
        .into_iter()
        .filter_map(|(at, held_to, target)| {
            let found = match types.get(&target)? {
                HeldType::Scalar(text) if held_to.allowed.contains(text) => return None,
                HeldType::Scalar(text) | HeldType::Composite(text) => Some(text.clone()),
                HeldType::Missing => None,
            };
            Some((at, found))
        })
        .collect())
}

/// What the rules hold a link's note to, as `link_target_types` holds it in
/// the three columns from `first`, and `None` where they are `NULL`, as a
/// `LEFT JOIN` answers an unconstrained link.
pub(crate) fn stored_target_types(
    row: &norn_db::rusqlite::Row<'_>,
    first: usize,
) -> norn_db::rusqlite::Result<Result<Option<TargetTypes>, StoreError>> {
    let (Some(allowed), Some(rules), Some(severity)) = (
        row.get::<_, Option<String>>(first)?,
        row.get::<_, Option<String>>(first + 1)?,
        row.get::<_, Option<String>>(first + 2)?,
    ) else {
        return Ok(Ok(None));
    };
    let names = |column: &str, spelled: &str| {
        serde_json::from_str::<BTreeSet<String>>(spelled).map_err(|_| unreadable(column, spelled))
    };
    let read = || {
        Ok(Some(TargetTypes {
            allowed: names("link_target_types.allowed", &allowed)?,
            rules: names("link_target_types.rules", &rules)?,
            severity: norn_wire::Severity::try_from(severity.as_str())
                .map_err(|_| unreadable("link_target_types.severity", &severity))?,
        }))
    };
    Ok(read())
}

/// How each candidate `named` holds is named, by its id: its minimal
/// disambiguating suffix as a read names it ([`SuffixSpellings`]) — its path
/// where no suffix names it alone — and the classes that suffix is read from,
/// both off the one set of spellings, so the classes a finding is keyed by
/// are the ones its candidates' names were read in.
fn candidate_names(
    connection: &Connection,
    work: &ReadWork,
    ignore: &AmbiguityIgnore,
    named: &BTreeMap<i64, &str>,
) -> Result<HashMap<i64, CandidateName>, StoreError> {
    #[cfg(feature = "induced-failure")]
    let _timing = norn_db::profiling::span("health.candidate_names");
    if named.is_empty() {
        return Ok(HashMap::new());
    }
    let (spellings, mut classes) = SuffixSpellings::with_naming_classes(named, ignore)?;
    let ((sql, values), spelled) = spellings.into_statement();
    let rows = Request::read_all_on(
        connection,
        work,
        &sql,
        params_from_iter(values),
        |row| Ok(Ok((row.get::<_, usize>(0)?, row.get::<_, i64>(1)?))),
        "naming a judgment's candidates by their suffixes",
    )?;
    let mut suffixes = spelled.suffixes(rows)?;
    Ok(named
        .iter()
        .map(|(id, path)| {
            let name = CandidateName {
                suffix: suffixes.remove(id).unwrap_or_else(|| (*path).to_string()),
                classes: classes.remove(id).unwrap_or_default(),
            };
            (*id, name)
        })
        .collect())
}

/// The finding of `kind` about `held`, carrying `head` named by `names`
/// beside `total`.
///
/// It is keyed by its link's keys, each in its own key space, and by the
/// classes its candidates' names are read from: a change in any of them can
/// move what the finding says, so the changeset's discard reaches it through
/// any of them.
fn finding(
    held: &Held,
    kind: FindingKind,
    head: &[Named],
    total: u64,
    message: &str,
    names: &HashMap<i64, CandidateName>,
) -> Result<FindingFacts, StoreError> {
    let mut class_keys = BTreeSet::new();
    let mut path_keys = BTreeSet::new();
    for (key, segments, _) in &held.keys {
        match segments {
            Some(_) => {
                class_keys
                    .insert(ClassKey::new(key).map_err(|_| unreadable("link_keys.key", key))?);
            }
            None => {
                path_keys.insert(PathKey::new(key).map_err(|_| unreadable("link_keys.key", key))?);
            }
        }
    }
    let candidates = head
        .iter()
        .map(|named| {
            let name = names.get(&named.id).ok_or_else(|| StoreError::Damaged {
                what: format!("a judgment named no candidate `{}`", named.path),
            })?;
            class_keys.extend(name.classes.iter().cloned());
            Ok(CandidateFact {
                path: DocumentPath::new(&named.path)
                    .map_err(|_| unreadable("documents.path", &named.path))?,
                suffix: name.suffix.clone(),
            })
        })
        .collect::<Result<Vec<CandidateFact>, StoreError>>()?;
    Ok(FindingFacts {
        kind,
        severity: kind.default_severity(),
        path: DocumentPath::new(&held.holder)
            .map_err(|_| unreadable("documents.path", &held.holder))?,
        class_keys,
        path_keys,
        target: Some(written(&held.link.fact)),
        span: held.link.fact.span,
        ordinal: Some(held.ordinal),
        candidates,
        candidates_total: total,
        message: message.to_string(),
        detail: None,
        // A link's health is judged against no rule and names no value.
        rules: BTreeSet::new(),
        value: None,
        target_type: None,
    })
}

/// The finding that `held`, a constrained link naming `one`, names a document
/// of the type `value`, or of none: keyed as the link's health finding is,
/// so whatever moves one reaches the other.
fn wrong_target_type(
    held: &Held,
    one: &Named,
    value: Option<String>,
    names: &HashMap<i64, CandidateName>,
) -> Result<FindingFacts, StoreError> {
    let held_to = held
        .target_types
        .as_ref()
        .ok_or_else(|| StoreError::Damaged {
            what: "a judgment held an unconstrained link to a target type".to_string(),
        })?;
    let message = match value {
        Some(_) => WRONG_TARGET_TYPE,
        None => MISSING_TARGET_TYPE,
    };
    Ok(FindingFacts {
        severity: held_to.severity,
        target: held.link.fact.field.clone(),
        rules: held_to.rules.clone(),
        value,
        target_type: Some(WrongTargetType::new(
            written(&held.link.fact),
            AllowedTypes::of(held_to.allowed.iter().map(String::as_str)),
        )),
        ..finding(
            held,
            FindingKind::WrongTargetType,
            std::slice::from_ref(one),
            1,
            message,
            names,
        )?
    })
}

/// The link as written: its protocol, its target, and its anchor.
fn written(link: &LinkFact) -> String {
    let protocol = link
        .protocol
        .as_deref()
        .map(|protocol| format!("{protocol}://"))
        .unwrap_or_default();
    let anchor = match &link.anchor {
        Some(LinkAnchor::Heading { written, .. }) => format!("#{written}"),
        Some(LinkAnchor::Block { id }) => format!("#^{id}"),
        None => String::new(),
    };
    format!("{protocol}{}{anchor}", link.target)
}

/// Whether a path key held by this link lies in the directory's indexed range.
fn beneath(held: &Held, prefix: &DirectoryPrefix) -> bool {
    let (lower, upper) = statement::directory_bounds(prefix);
    held.keys
        .iter()
        .any(|(text, segments, _)| segments.is_none() && *text >= lower && *text < upper)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{Change, ContentModel, DocumentFacts, IncrementProvenance, Provenance, Store};

    /// **A mass delete no link reaches runs a statement per chunk of its keys,
    /// never one per key.** Six hundred documents, none linked and none named
    /// by a finding, are killed in one changeset. Its re-decision reads the
    /// links the changeset wrote, then asks about its six hundred classes and
    /// six hundred paths [`LINK_HEALTH_CHUNK`] at a time, and runs no pass:
    /// one statement, then three for the classes and three for the paths.
    #[test]
    fn a_mass_delete_no_link_reaches_runs_a_statement_per_chunk_of_its_keys() {
        const DEATHS: usize = 600;
        let root = norn_testkit::scratch::Scratch::new("norn-store-redecide-mass-delete");
        let mut store = Store::open_throwaway(
            root.join("store.sqlite3"),
            crate::StoredPathOrder::Sensitive,
            crate::DerivationVersion::new(1),
        )
        .expect("opening a store");
        let declared = ContentModel::under("mass-delete");
        let at = |index: usize| DocumentPath::new(&format!("d/{index:05}.md")).expect("a path");
        let mut request = store.begin_request();
        request
            .pin_vault_schema(b"mass-delete", "mass-delete")
            .expect("pinning a schema");
        request
            .apply_increment(
                IncrementProvenance::Derived,
                (0..DEATHS).map(|index| {
                    Change::Upsert(DocumentFacts::new(
                        at(index),
                        format!("{index}"),
                        "alpha\n",
                        6,
                    ))
                }),
                &[],
                &declared,
            )
            .expect("writing the documents");

        let before = request.read_statements();
        request
            .apply_increment(
                IncrementProvenance::Derived,
                (0..DEATHS).map(|index| Change::Death {
                    path: at(index),
                    provenance: Provenance::WatcherRemoval,
                }),
                &[],
                &declared,
            )
            .expect("the mass delete");
        let chunks = DEATHS.div_ceil(LINK_HEALTH_CHUNK) as u64;
        assert_eq!(
            request.read_statements() - before,
            1 + 2 * chunks,
            "a re-decision over {DEATHS} classes and {DEATHS} paths nothing is held under is \
             the written links' read and one occupancy read per chunk of {LINK_HEALTH_CHUNK} \
             keys"
        );
    }
}
