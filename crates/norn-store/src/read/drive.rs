//! Which part drives a page, chosen as the page reads.
//!
//! **A page narrowed by a part that keeps what it seeks is driven by one of
//! those parts, or walks its own order.** A part that keeps its documents in
//! the page's order drives it from its source, from the place the page
//! resumes at, so a page costs the documents it reads
//! ([`crate::ReadFilter::is_path_ordered`]), unless a part in another order
//! keeps few and fewer, or a tag tree stands beside a part ranked weaker than
//! it (both below). Any other part reaches its
//! documents in another order, so driving a page from it costs every document
//! it matched, sorted, on every page, which over a drain is quadratic in what
//! it matched; and walking the page's order costs the documents the walk
//! passes, which is the vault where the part keeps few. Which is cheaper is
//! not known before the page reads, and asking a part what it keeps costs
//! what is asked.
//!
//! **An ordered part drives only where no other part keeps few and fewer.** A
//! source reads every document its part keeps until the page fills, so beside
//! a part keeping a handful it costs what the broad part matches: the whole of
//! it for a find, and that once per kind for a validate. So before a source
//! drives, each part in another order that can be counted to a cap
//! ([`crate::ReadFilter::counts_to_a_cap`]) is counted once
//! ([`FindStatement::PartCount`]), at the ceiling below and then at one under
//! the fewest counted. Where none is within the ceiling the source drives, and
//! the page has paid one bounded count per such part and the vault's span.
//! Where one is, the ordered part is asked whether it keeps no more than that
//! ([`FindStatement::PartCeiling`]): if so its source drives, and otherwise the
//! page is driven from what the smaller part matched. Either way the page reads
//! at most the documents of whichever of the two keeps fewer. A request with no
//! such part asks nothing more ([`Snapshot::driver_beside`]). A tag beside the
//! tags nested under it ([`crate::ReadFilter::TagTree`]) keeps the page's order
//! where its names are few, and is counted this way too where another part's
//! source would drive: which ordered part drives is otherwise settled by its
//! shape, never by what it keeps.
//!
//! **Beside an ordered part, a page of findings counts what it would sort.** A
//! page driven from what a part matched reads and sorts every finding of the
//! documents kept, so a drain of it is one of at most `kept / rows` pages only
//! where `kept` counts those findings. The count is therefore taken in rows:
//! one per finding standing at a kept document's path, of any kind, and one
//! for a document with none, which costs its seek all the same
//! ([`Paged::READS_FINDINGS`]). It still stops one row past its cap, and the
//! ordered part is asked whether it keeps no more documents than those rows. A
//! matched drain then sorts at most the ceiling squared over a page's rows: the
//! vault's documents, or [`MATCHED_DRIVE_FACTOR`] squared per row a page reads
//! where the floor sets the ceiling; and each of its pages seeks each kind it
//! reads at no more than the ceiling's documents. A part keeping few documents
//! that hold more findings than the ceiling leaves the source to drive, though
//! the page may read few of their kinds.
//!
//! A part within the ceiling drives even where the source would have filled
//! the page sooner, its documents standing thick at the page's place: that
//! page sorts at most the ceiling's rows, which is what bounds every matched
//! drive beside an ordered part. A full-text match is not counted beside an
//! ordered part, so a rare one there still costs what the ordered part keeps.
//!
//! **A part no index bounds is read by one pass, taken where reading on costs
//! more.** A suffix or a substring is counted, as every part is, by its seek
//! alone, which reaches every document holding its key: where no more hold it
//! than the page reads rows, it drives as a range does. Where more do, only a
//! read of every value the key holds says which documents it keeps
//! ([`crate::ReadFilter::is_found_by_a_pass`]), a cost bounded by the key and
//! not by a cap. A page that took that pass before reading would pay it on
//! every page of a drain a broad match fills at once. So the page first reads
//! as many documents as the ceiling: beside an ordered part, the first its
//! source hands back ([`Driver::Tried`]), and otherwise the rounds below. Where
//! that leaves it short, what it read says what reading on would cost: the
//! steps each document took, times the documents the rows found so far say the
//! page still needs, or every document left where its section holds fewer
//! ([`Snapshot::worth_a_pass`]). Each section left reads the source again, so a
//! validate naming no kind, which has one per kind, counts each; a repair's
//! merged page is one. The pass runs ([`FindStatement::PartPass`]) where the
//! key holds few enough values to cost less ([`FindStatement::ValueCeiling`]).
//! The rows already read stand whatever drives the rest.
//!
//! A part the pass finds within the ceiling, counted in the rows the page would
//! sort as any part beside an ordered one is, drives the rest from the documents
//! the pass read. Every later statement of the request binds those documents
//! rather than read the key's values again. One keeping more leaves the page to
//! the source or the walk.
//!
//! **What a pass can cost.** A page pays for it no more than it expected to pay
//! for reading on, so where one part's matches stand evenly through a source
//! that fills pages, a page costs at most about twice what it would with no
//! pass, and far less where they are few. The expectation can be wrong three
//! ways. Where matches stand unevenly the page may have filled sooner, and has
//! paid for one read of the key's values it did not need: a find drain over
//! clumps of matches has measured five times one with no pass. Where a walk's
//! rows are findings and the vault holds few of them, the walk is sized by the
//! vault's documents and takes a pass it did not need: a validate of a nearly
//! clean vault has measured twelve times the walk alone. And each part only a
//! pass finds may take a pass of its own, so the cost grows with their number.
//!
//! **Where no part drives from its source, the page asks once, then walks and
//! asks in rounds, against a budget
//! that doubles** ([`Snapshot::drive_page`]). That is where no part keeps the
//! page's order, and also where the only parts that do are a presence or a path
//! part beside a tag tree: such a part is ranked weaker than the tree and does
//! not drive from its source, so a tree too wide to merge, or read descending,
//! leaves the page to walk (`settled_driver`). It first asks the parts in the
//! request's order whether one keeps no more documents than the page reads
//! ([`FindStatement::PartCeiling`]); the first that does drives the page from
//! what it matched, walking nothing. Otherwise, a round walks at most a
//! budget of the page's rows past where the last round stopped — the place
//! its window ends at is read first, narrowed by no document part
//! ([`Paged::window`]), and the walk tests every part at each row up to it,
//! every row at that place included — and where that leaves the page short,
//! asks the parts again whether one keeps at most the budget; the
//! first that does drives the rest of the page from what it matched, and
//! otherwise the budget doubles.
//! The budget starts at [`MATCHED_DRIVE_FACTOR`] times the rows the page
//! reads and stops at the ceiling: the greater of that and the square root of
//! the rows the page reads times the documents the vault holds
//! ([`FindStatement::DocumentSpan`], read once, the first time a round of the
//! walk leaves the page short). A page
//! asked at the ceiling that no part drives walks on unbounded, unless a tag
//! tree narrows it: past the ceiling its rounds go on doubling and ask the tree
//! alone, whose count is exact, so the page costs a few times the documents the
//! tree keeps at most, wherever they stand. The rows such a page walks before the
//! tree drives it are about two to four times the documents the tree keeps:
//! the budget doubles until it reaches that count, and each round walks its
//! whole budget. No later page of a drain walks them again, so the drain stays
//! linear in the vault.
//!
//! **A window is counted in the section's source rows**, read by the seek
//! that walks them, so it costs the rows the walk passes and never what stands
//! between them. A find's rows are documents: its path page, and a field
//! sort's missing section, which walks every document in path order passing
//! the ones that carry the key, read the window's end off the documents in
//! that order ([`Snapshot::window_end`]), and a field sort's valued section,
//! one row per document, off its own statement. A validate's and a repair's
//! rows are findings, read in arms, one per kind: each arm reads the path of
//! its finding a budget past the walk's place by its own index seek, narrowed
//! by the path parts alone, which bound its walk, with no merge of the arms
//! and nothing joined; the window ends at the earliest of those paths in the
//! page's order, an arm holding fewer than the budget bounds nothing, and
//! where none holds that many the walk reads to the section's end. The walk
//! reads every row of every arm up to that path, every row at it included,
//! and the next round resumes past the path. A count's rows are complete
//! tallies: its window counts the leading value index's source rows and ends
//! at a leading sort key, the walk reads every row at it to finish the group,
//! and the next round resumes past that whole leading group.
//!
//! **What a page costs.** The first count costs at most the rows the page
//! reads, one document past them per part asked. The budget is one number
//! read in two units: a window counts it in source rows on each arm, and
//! a part's count in documents. Each source row stands at one document, so the
//! budget's rows on an arm stand at no more than the budget's documents, and
//! a part keeping at most the budget drives the rest of the page from that
//! many documents and the rows they hold. A round costs its budget on each
//! arm: its window reads at most that many index rows per arm, each part's
//! count reads its index seek until one document past the budget, and the
//! walk reads fewer than the budget's rows on every arm but the one its
//! window ends on, and on that one the budget's rows and the rest at the end
//! path.
//! The budgets double, so a page costs about the last budget it reached,
//! which is never past the ceiling unless a tag tree narrows the page (above),
//! times the arms it reads. A part asked
//! its documents among the rows its seek reaches alone over-counts where the
//! seek reaches documents the part then rejects, and is only ever taken to
//! keep more than it does.
//!
//! A section with no order to walk — a count's unvalued section — asks the
//! keeping parts at doubling caps instead ([`Snapshot::matched_driver`]),
//! from the page's scale to the document span. Its probes cost about the
//! smallest part's seek per part asked, and a part fitting the cap drives;
//! with no keeping part it walks documents. Where only a pass finds every
//! keeping part, no cap is doubled: the first such part is passed over at
//! once, with no reading before it, and drives. It has no window, so its
//! `read` chooses this driver even where the page's driver walks.
//!
//! - **A part spread through the vault**, keeping a share of its documents,
//!   leaves a page to walk its rows over that share; the rounds stop at the
//!   first budget past that walk, so the page costs about the walk it needs —
//!   at least eight times its rows on each arm — and its counts no more than
//!   that, the first one a document per row it reads.
//!   The rows a round's window counts past the page's last row on an arm,
//!   which the next page counts again, are at most that budget: eight per
//!   row on the first round, and otherwise twice what the page walked before
//!   it, since a budget doubles only past a round whose window held its
//!   budget's rows on some arm and was walked whole; the walk itself reads no
//!   row past the page's last. So a drain counts each row a bounded number of
//!   times on its arm and walks it once, and is linear in the vault.
//! - **A part keeping few documents** — no more than the ceiling — drives a
//!   page from what it matched once the budget reaches them, or at once where
//!   it keeps no more than the page reads, so the page
//!   costs about what the part keeps, and a drain of it its pages times that:
//!   the documents it keeps squared over the rows a page reads — at most the
//!   vault where the vault's term sets the ceiling, and eight documents per
//!   row it reads where the floor does.
//! - **A selective page**, whose part keeps no more documents than the page
//!   reads, is driven from what the part matched by its first count, reading
//!   no window and no span of the vault: it costs what the part keeps, as it
//!   did before any walk. A nearly selective one, whose part keeps more than
//!   the page reads but no more than eight documents per row, walks its first
//!   window before its second count drives it: the price of walking before
//!   asking, up to about five times the steps such a page took when it asked
//!   at the ceiling first, and constant in the vault.
//!
//! **A presence part is path-ordered only while its key holds few nulls.** Its
//! source passes every null scalar between the documents it keeps, so past
//! [`NULL_SKIP_CEILING`] nulls it drives as a part in another order does: from
//! what it matched, which reads no null, or by a walk.
//!
//! **What stays a declared limit** is a page that walks past many rows to
//! reach the next of a few once the budget reaches the ceiling: a part
//! keeping more than the ceiling with its documents bunched together, or a
//! part whose seek reaches many documents it rejects — findings at paths no
//! document stands at, values of the wrong declared shape or failing a
//! folded key's typed order, links whose key names another document, paths
//! under a glob's literal prefix the glob rejects — which its count takes
//! for documents it keeps, so the page walks on — or a part keeping many
//! documents of which few hold the rows the page selects, which stand among
//! many at documents the part rejects: a validate's findings of one kind,
//! severity or rule, or about one field or link target, or a field sort's
//! section of documents carrying its key, where the count is of documents and
//! not of those rows, so the page walks on past the ceiling. Such a page pays its rounds to the ceiling
//! first — windows counted in its own rows, and counts — which, as each
//! round but the last walks its whole window, come to a few times the rows
//! the page passes; then each row past the ceiling's rounds is walked once
//! over a drain, so the drain stays linear: no index holds a range's, a
//! full-text match's, a resolution's or a links-to part's documents in a
//! page's order, and a count that judged each row would read without bound.
//!
//! **A later read of the same request walks on from where an earlier one
//! stopped** ([`Settled`]): a repair batch cut inside a document reads one
//! finding past it to tell whether more remain, and where the batch's first
//! read filled within a round of its walk, that read takes up the round: it
//! walks to the end of the round's window where that lies past where it
//! resumes, then in rounds from the first budget again, asking no count the
//! first read answered. It needs one finding where the first read needed a
//! page, so a first window short of the budget the first read reached may
//! hold it, and the budgets it doubles through below that one cost a window
//! each and no count.

use std::collections::VecDeque;

use norn_db::rusqlite::types::Value;

use crate::error::{self, StoreError};
use crate::find::{FindStatement, compose_document_span};
use crate::store::Snapshot;

use super::page::{KeysetPage, fill_from};
use super::{Filter, Lookups, NULL_SKIP_CEILING, Ran, Reach, ReadFilter, Stepped};

#[cfg(test)]
mod tests;

/// The fewest documents, per row a page reads, a part may keep and still
/// drive the page from what it matched, however small the vault: a floor on
/// the ceiling, so a page in a small vault sorts at most this many documents
/// per row rather than walking it. It is also the walk's first budget, per
/// row: what a page walks before it asks any part what it keeps.
pub const MATCHED_DRIVE_FACTOR: usize = 8;

/// The steps a pass takes for each value its key holds: about three to count it
/// against what the page can afford, and seven to test it.
const PASS_STEPS_PER_VALUE: u64 = 10;

/// How a page reaches the documents its parts keep, by the part's position
/// among the parts a page tests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Driver {
    /// The part keeps its documents in the page's order and drives the page
    /// from its source ([`Filter::source`]).
    Ordered(usize),
    /// The part at `at` drives as [`Driver::Ordered`] does, from the first
    /// `documents` its source hands back and no more: a page this leaves short
    /// may have rows past them, which the driver it settles on reads.
    Tried { at: usize, documents: usize },
    /// The part keeps at most the budget's documents, and drives the page
    /// from what it matched, which is sorted.
    Matched(usize),
    /// No part drives: the page walks its own order and tests each part at
    /// every document it reads.
    Walked,
}

impl Driver {
    /// The part whose source drives, and the most documents it hands back where
    /// that is bounded; `None` where no source drives.
    pub(crate) fn source(self) -> Option<(usize, Option<usize>)> {
        match self {
            Driver::Ordered(at) => Some((at, None)),
            Driver::Tried { at, documents } => Some((at, Some(documents))),
            Driver::Matched(_) | Driver::Walked => None,
        }
    }
}

/// What a page has read without filling, and what is left to read.
struct Reading {
    /// The steps the reading took.
    steps: u64,
    /// The documents it read, or the rows a walk passed.
    documents: usize,
    /// The documents left in the section it reads.
    left: usize,
    /// The documents the sections after it hold, once for each.
    later: usize,
    /// The page's rows found among those read.
    found: usize,
    /// The rows the page still wants.
    wanted: usize,
}

impl Reading {
    /// The documents the page is expected to read before it fills: as many for
    /// each row it wants as it read for each it found, where its section holds
    /// that many more, and otherwise every document left. What it found says
    /// nothing of a later section, whose kind may stand at no document.
    fn ahead(&self) -> usize {
        self.documents
            .saturating_mul(self.wanted)
            .checked_div(self.found)
            .filter(|expected| *expected <= self.left)
            .unwrap_or_else(|| self.left.saturating_add(self.later))
    }

    /// The steps those documents take, each taking what one read so far did.
    fn steps_ahead(&self) -> u64 {
        self.steps
            .saturating_mul(self.ahead() as u64)
            .checked_div(self.documents as u64)
            .unwrap_or(0)
    }
}

/// The steps the statements recorded from `before` on took.
fn steps_since(record: &[Ran], before: usize) -> u64 {
    record[before..]
        .iter()
        .map(|ran| ran.stepped.vm_steps)
        .sum()
}

/// The sections of one page, read as the drive reads them.
///
/// A section is one statement's reach in the page's order and the place it
/// resumes past; a row is what the statement hands back. A bound is a place in
/// that order a walk's window ends at — a document's place, or a count's
/// leading group — which a section reads up to, every row at it included,
/// and resumes past. A count returns tallies and budgets source value rows,
/// so finding a window never requires grouping the values it passes.
pub(crate) trait Paged {
    type Section: Clone;
    type Row;
    type Bound: Clone;

    /// Whether the page's rows are findings, of which one document may hold
    /// many, so a part is counted beside an ordered one by the findings its
    /// documents hold ([`Snapshot::driver_beside`]).
    const READS_FINDINGS: bool = false;

    /// At most `rows` of `section`'s rows, driven by `driver`, and where
    /// `until` names one, none past it in the page's order: the walk's
    /// window, which only a walked read is given. A section with no order to
    /// walk may choose a matched driver when given `Walked`: a count's unvalued
    /// section asks the keeping parts at doubling caps instead of walking.
    fn read(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &Self::Section,
        driver: Driver,
        until: Option<&Self::Bound>,
        rows: usize,
    ) -> Result<Vec<Self::Row>, StoreError>;

    /// Where a walk of `offset + 1` source rows past `section`'s place ends,
    /// narrowed by no document part: on each arm the section reads, the place
    /// of its row `offset` rows past the section's,
    /// and the earliest of those in the page's order — or `None` where no arm
    /// holds more than `offset` past it, or the section has no order to walk,
    /// as a count's unvalued section does: its `read` may choose a matched driver.
    fn window(
        &self,
        snapshot: &Snapshot,
        record: &mut Vec<Ran>,
        section: &Self::Section,
        offset: usize,
    ) -> Result<Option<Self::Bound>, StoreError>;

    /// `section`, resumed past `bound` and every row at it.
    fn resumed(&self, section: &Self::Section, bound: &Self::Bound) -> Self::Section;

    /// The place `row` stands at, in a page an ordered part can drive.
    fn place(&self, _row: &Self::Row) -> Self::Bound {
        unreachable!("only a page in the answer's path order is driven from a source")
    }

    /// Where a source driving `section` reads from and stops, in a page an
    /// ordered part can drive.
    fn reach(&self, _section: &Self::Section) -> Reach {
        unreachable!("only a page in the answer's path order is driven from a source")
    }
}

/// What a read of a page has established about how its request is driven,
/// which a later read of the same request, further on in the same order,
/// takes up rather than establish again.
#[derive(Clone, Debug)]
pub(crate) enum Settled<R> {
    /// Nothing yet: the read asks from its first count.
    Unasked,
    /// The driver the read settled on, which a later read takes as it is.
    Driver(Driver),
    /// The read filled — or read to its end — within a round of its walk,
    /// before any part was found to drive it: a round within the ceiling, or
    /// one past it where a tag tree keeps the rounds doubling. A later read
    /// walks on from that round's window, and asks no count it answered.
    Walking(Round<R>),
}

impl<R> Settled<R> {
    /// This, for a later read that resumes where `ahead` says whether it
    /// resumes before a bound: a round's window stays the walk's where the
    /// later read resumes before the document the window ends at, and is read
    /// again from where the later read resumes otherwise.
    pub(crate) fn resumed_where(self, ahead: impl FnOnce(&R) -> bool) -> Self {
        match self {
            Settled::Walking(Round {
                window: Window::EndsAt(end),
                budget,
                asked,
                ceiling,
            }) if !ahead(&end) => Settled::Walking(Round {
                window: Window::Unread,
                budget,
                asked,
                ceiling,
            }),
            settled => settled,
        }
    }
}

/// A round of a page's walk, as far as it went.
#[derive(Clone, Debug)]
pub(crate) struct Round<R> {
    /// The round's budget.
    budget: usize,
    /// The greatest cap every part keeping what it seeks has been counted at
    /// and found to keep more than: the rows the page reads, then each budget
    /// a round asked at. A round whose budget is no greater asks no count.
    asked: usize,
    /// The ceiling the budget stops at, once a round has read the vault's
    /// span.
    ceiling: Option<Ceiling>,
    /// Where the round's window ends.
    window: Window<R>,
}

impl<R> Round<R> {
    /// The first round of a page of `scale` rows, whose first count, at
    /// `scale`, found every part keeping more: it reads its window.
    fn first(scale: usize) -> Self {
        Round {
            budget: scale.saturating_mul(MATCHED_DRIVE_FACTOR).max(1),
            asked: scale,
            ceiling: None,
            window: Window::Unread,
        }
    }

    /// This round, taken up by a later read of a page of `scale` rows: its
    /// window, the counts it answered and its ceiling kept, its budget
    /// started over at the first round's. A later read that needs fewer rows
    /// may find them in a window short of the budget the earlier read
    /// reached, and the budgets it doubles through again ask no count below
    /// that one, so walking them costs about one window of it.
    fn taken_up(self, scale: usize) -> Self {
        Round {
            budget: Round::<R>::first(scale).budget,
            ..self
        }
    }
}

/// The most documents a part may keep and drive a page, and the vault's span
/// it is scaled by.
#[derive(Clone, Copy, Debug)]
struct Ceiling {
    rows: usize,
    span: usize,
}

/// Where a round's window ends.
#[derive(Clone, Debug)]
pub(crate) enum Window<R> {
    /// Not read: the round reads it first, its budget in the page's rows on
    /// each arm past where the round starts ([`Paged::window`]).
    Unread,
    /// At this document's place, which the walk reads up to, every row at it
    /// included.
    EndsAt(R),
    /// Past the section's end, which the walk reads to.
    SectionEnds,
}

/// What a page the drive read holds and cost.
pub(crate) struct Driven<T, B> {
    /// The rows, at most the page's bound, in the page's order.
    pub(crate) rows: Vec<T>,
    /// What the read established about how its request is driven.
    pub(crate) settled: Settled<B>,
    /// What SQLite counted stepping every statement the drive ran: the
    /// walk's windows, the parts' counts and the vault's span beside the
    /// page statements.
    pub(crate) stepped: Stepped,
}

impl<T: Clone, B> Driven<T, B> {
    /// The page of at most `limit` rows these are, read one past it.
    pub(crate) fn into_page(self, limit: usize) -> KeysetPage<T> {
        KeysetPage::cut(self.rows, limit, self.stepped)
    }
}

impl Snapshot {
    /// One page of at most `rows` rows narrowed by `parts`, read from
    /// `sections` in order by the driver it settles on.
    ///
    /// A part that keeps its documents in the page's order — `descending`
    /// names which way the page reads the answer's path order, and is `None`
    /// for a page in any other order and for one selecting findings by severity,
    /// field or link target — drives it from its source, choosing the
    /// most selective such part (with ties broken by request order), unless a
    /// part in another order keeps few and fewer documents
    /// ([`Snapshot::driver_beside`]). Where none
    /// does and some part keeps what it seeks, the page asks the parts whether
    /// one keeps no more
    /// documents than `scale`, the rows the page reads, and the first that
    /// does drives it from what it matched; otherwise the page walks its own
    /// order in rounds: each walks at
    /// most a budget of the page's rows past where the last stopped
    /// ([`Paged::window`]), and where that leaves the page short, asks the
    /// parts in the request's order whether one keeps at most the budget
    /// ([`FindStatement::PartCeiling`]); the first that does drives the rest
    /// of the page from what it matched, and otherwise the budget doubles.
    /// The budget starts at [`MATCHED_DRIVE_FACTOR`] per row of `scale` and
    /// stops at the ceiling ([`Snapshot::drive_ceiling`]); a page no part
    /// within the ceiling drives walks on unbounded past it, unless a tag tree
    /// narrows it, whose rounds go on doubling until the tree fits one and
    /// drives. `settled` is
    /// what an earlier read of the same request established, which this read
    /// takes up without asking again: the driver it settled on, or the round
    /// its walk filled in, which this read walks on from.
    #[allow(clippy::too_many_arguments)] // One page's every input, each named at its call.
    pub(crate) fn drive_page<P: Paged>(
        &self,
        paged: &P,
        parts: &[&Filter],
        descending: Option<bool>,
        scale: usize,
        sections: Vec<P::Section>,
        rows: usize,
        settled: Settled<P::Bound>,
        lookups: &mut Lookups,
    ) -> Result<Driven<P::Row, P::Bound>, StoreError> {
        let ran_before = lookups.ran.len();
        let mut found: Vec<P::Row> = Vec::new();
        let mut queue: VecDeque<P::Section> = sections.into();
        let settled = match settled {
            Settled::Unasked => {
                let (driver, bunched) = self.ordered_driver(parts, descending, lookups)?;
                match driver {
                    // A page with no section to read counts nothing.
                    Some(Driver::Ordered(at)) if !queue.is_empty() => {
                        // A tag tree is counted beside the part that drives, though
                        // it too keeps the page's order: one keeping few drives instead.
                        let unordered = |(other, part): (usize, &Filter)| {
                            bunched.contains(&other)
                                || descending.is_none_or(|way| !part.is_path_ordered(way))
                                || (other != at && part.shape() == ReadFilter::TagTree)
                        };
                        let driver = self.driver_beside(
                            parts,
                            at,
                            unordered,
                            P::READS_FINDINGS,
                            scale,
                            lookups,
                        )?;
                        if driver == Driver::Ordered(at) && passed(parts).next().is_some() {
                            // The page a try fills settles nothing: a later read
                            // of the request may find the source thin where it
                            // resumes, and tries it again.
                            self.driver_past_a_try(
                                paged, parts, at, scale, rows, &mut queue, &mut found, lookups,
                            )?
                            .map_or(Settled::Unasked, Settled::Driver)
                        } else {
                            Settled::Driver(driver)
                        }
                    }
                    Some(driver) => Settled::Driver(driver),
                    None => Settled::Unasked,
                }
            }
            settled => settled,
        };
        let settled = match settled {
            Settled::Driver(driver) => {
                self.read_rest(paged, rows, driver, &mut found, &mut queue, lookups)?;
                Settled::Driver(driver)
            }
            // A page with no section to read, or already full, asks nothing.
            settled if queue.is_empty() || found.len() >= rows => settled,
            // A part keeping no more documents than the page reads drives it
            // from what it matched before anything is walked.
            Settled::Unasked
                if let Some(at) = self.first_within(parts, scale, &mut lookups.ran)? =>
            {
                let driver = Driver::Matched(at);
                self.read_rest(paged, rows, driver, &mut found, &mut queue, lookups)?;
                Settled::Driver(driver)
            }
            Settled::Unasked => {
                let first = Round::first(scale);
                self.walk_rounds(
                    paged, parts, scale, rows, first, &mut found, &mut queue, lookups,
                )?
            }
            Settled::Walking(round) => {
                let round = round.taken_up(scale);
                self.walk_rounds(
                    paged, parts, scale, rows, round, &mut found, &mut queue, lookups,
                )?
            }
        };
        let mut stepped = Stepped::default();
        for ran in &lookups.ran[ran_before..] {
            stepped.add(ran.stepped);
        }
        Ok(Driven {
            rows: found,
            settled,
            stepped,
        })
    }

    /// The driver a page's parts settle by their order alone
    /// ([`settled_driver`]). A presence part's source passes every null
    /// scalar standing between the documents it keeps, so where one would
    /// drive, one [`FindStatement::NullCeiling`] asks how many nulls its key
    /// holds, and past [`NULL_SKIP_CEILING`] the part is left to drive as a
    /// part in another order does: the positions of the parts so left stand
    /// beside the driver.
    fn ordered_driver(
        &self,
        parts: &[&Filter],
        descending: Option<bool>,
        lookups: &mut Lookups,
    ) -> Result<(Option<Driver>, Vec<usize>), StoreError> {
        let mut bunched = Vec::new();
        loop {
            let driver = settled_driver(parts, descending, &bunched);
            let Some(Driver::Ordered(at)) = driver else {
                return Ok((driver, bunched));
            };
            let Some(statement) = parts[at].nulls_within(NULL_SKIP_CEILING) else {
                return Ok((driver, bunched));
            };
            let probe = Ran::new(FindStatement::NullCeiling, statement)
                .narrowed_by(vec![parts[at].shape()]);
            if self.ask(&mut lookups.ran, probe, "asking how many nulls a key holds")? {
                return Ok((driver, bunched));
            }
            bunched.push(at);
        }
    }

    /// The driver of a page the part at `ordered` would drive from its source:
    /// that source, unless a part `unordered` names, which does not keep the
    /// page's order or is a tag tree of few names that does, keeps at most the
    /// ceiling's documents
    /// ([`Snapshot::drive_ceiling`]) and fewer than the ordered part, and so
    /// drives from what it matched. Where the page reads `findings`, such a
    /// part's documents are counted by the findings they hold, one at least
    /// each.
    ///
    /// Each such part that can be counted to a cap is counted once, in the
    /// request's order, each after the first within the ceiling only as far as
    /// it would keep fewer. A part only a pass finds is counted no further than
    /// the rows the page reads: its count reaches every document holding its
    /// key, which says nothing of a key many hold. The ordered part is asked last, and only against a
    /// count within the ceiling, so a request whose other parts all keep many
    /// pays their counts alone.
    fn driver_beside(
        &self,
        parts: &[&Filter],
        ordered: usize,
        unordered: impl Fn((usize, &Filter)) -> bool,
        findings: bool,
        scale: usize,
        lookups: &mut Lookups,
    ) -> Result<Driver, StoreError> {
        #[cfg(test)]
        if tests::ORDERED_ALONE.get() {
            return Ok(Driver::Ordered(ordered));
        }
        let mut countable = keeping(parts)
            .filter(|&(at, part)| unordered((at, part)) && part.shape().counts_to_a_cap())
            .peekable();
        if countable.peek().is_none() {
            return Ok(Driver::Ordered(ordered));
        }
        let mut cap = self.drive_ceiling(scale, lookups)?.rows;
        let mut fewest = None;
        for (at, part) in countable {
            let cap_here = match part.shape().is_found_by_a_pass() {
                true => cap.min(scale),
                false => cap,
            };
            let kept = self.kept_count(part, cap_here, findings, &mut lookups.ran)?;
            if kept > cap_here {
                continue;
            }
            fewest = Some((at, kept));
            match kept.checked_sub(1) {
                Some(fewer) => cap = fewer,
                None => break,
            }
        }
        Ok(match fewest {
            Some((at, kept)) if !self.keeps_within(parts[ordered], kept, &mut lookups.ran)? => {
                Driver::Matched(at)
            }
            _ => Driver::Ordered(ordered),
        })
    }

    /// The driver of a page the part at `ordered` would drive from its source,
    /// where a part only a pass finds stands beside it: that source, unless it
    /// reads the ceiling's documents of the first section of `queue`, which
    /// holds one at least, without filling the page, a pass costs less than
    /// reading on, and the pass finds that part within the ceiling. `None` where
    /// those documents filled the page.
    ///
    /// The rows read stand in `found`, and `queue` resumes past the last of
    /// them, or at the next section where the first was read to its end.
    #[allow(clippy::too_many_arguments)] // One page's every input, each named at its call.
    fn driver_past_a_try<P: Paged>(
        &self,
        paged: &P,
        parts: &[&Filter],
        ordered: usize,
        scale: usize,
        rows: usize,
        queue: &mut VecDeque<P::Section>,
        found: &mut Vec<P::Row>,
        lookups: &mut Lookups,
    ) -> Result<Option<Driver>, StoreError> {
        let source = Some(Driver::Ordered(ordered));
        if passes_skipped() {
            return Ok(source);
        }
        let ceiling = self.drive_ceiling(scale, lookups)?.rows;
        let tried = Driver::Tried {
            at: ordered,
            documents: ceiling,
        };
        let ran_before = lookups.ran.len();
        *found = paged.read(self, &mut lookups.ran, &queue[0], tried, None, rows)?;
        if found.len() >= rows {
            return Ok(None);
        }
        let mut reading = Reading {
            steps: steps_since(&lookups.ran, ran_before),
            documents: ceiling,
            left: usize::MAX,
            later: 0,
            found: found.len(),
            wanted: rows - found.len(),
        };
        // The source is counted from where the try started, no further than
        // the documents the page is expected to need.
        let reach = Reach {
            documents: Some(ceiling.saturating_add(reading.ahead()).min(MOST_DOCUMENTS)),
            ..paged.reach(&queue[0])
        };
        let handed = self.source_count(parts[ordered], &reach, &mut lookups.ran)?;
        // A later section reads the source from its own start, however near
        // its end this one resumed. So where this one resumed, the source is
        // counted once more from there, as far as this count went, rather
        // than taken to hold what this section had left.
        let whole = match queue.get(1).map(|next| paged.reach(next)) {
            Some(start) if start.from == reach.from && start.inclusive == reach.inclusive => handed,
            Some(start) => {
                let start = Reach {
                    documents: reach.documents,
                    ..start
                };
                self.source_count(parts[ordered], &start, &mut lookups.ran)?
            }
            None => 0,
        };
        // A section is finished only where the source held fewer documents
        // than the try read. A page of findings resumes at its cursor's own
        // document, which the try reads and the count starts past, so a
        // count equal to the ceiling leaves one document unread.
        if handed < ceiling {
            queue.pop_front();
        } else if let Some(last) = found.last() {
            queue[0] = paged.resumed(&queue[0], &paged.place(last));
        }
        let later = queue.len() - usize::from(handed >= ceiling);
        reading.documents = handed.min(ceiling);
        reading.left = handed.saturating_sub(ceiling);
        reading.later = whole.saturating_mul(later);
        let worth = self.worth_a_pass(parts, &reading, &mut lookups.ran)?;
        Ok(self
            .passed_within(parts, &worth, ceiling, P::READS_FINDINGS, &mut lookups.ran)?
            .map(Driver::Matched)
            .or(source))
    }

    /// The parts only a pass finds, by their positions, whose pass costs less
    /// than `reading` on: those whose key holds no more values than the steps
    /// that would take pay for, asked by one [`FindStatement::ValueCeiling`]
    /// each.
    fn worth_a_pass(
        &self,
        parts: &[&Filter],
        reading: &Reading,
        record: &mut Vec<Ran>,
    ) -> Result<Vec<usize>, StoreError> {
        let mut worth = Vec::new();
        let values = reading.steps_ahead() / PASS_STEPS_PER_VALUE;
        if values == 0 || passes_skipped() {
            return Ok(worth);
        }
        let values = usize::try_from(values)
            .unwrap_or(usize::MAX)
            .min(MOST_DOCUMENTS);
        for (at, part) in passed(parts) {
            let probe = Ran::new(FindStatement::ValueCeiling, part.values_within(values))
                .narrowed_by(vec![part.shape()]);
            if self.ask(record, probe, "asking how many values a key holds")? {
                worth.push(at);
            }
        }
        Ok(worth)
    }

    /// The first of the parts standing at `asked` among `parts`, each one only
    /// a pass finds, that keeps at most `ceiling` documents, and where the page
    /// reads `findings`, no more rows than that for it to sort: one
    /// [`FindStatement::PartPass`] per part asked, in the request's order, and
    /// one [`FindStatement::PartCount`] of the documents it found. They are kept
    /// for every later statement of the request ([`Filter::keep_found`]).
    fn passed_within(
        &self,
        parts: &[&Filter],
        asked: &[usize],
        ceiling: usize,
        findings: bool,
        record: &mut Vec<Ran>,
    ) -> Result<Option<usize>, StoreError> {
        const OPERATION: &str = "reading the documents a part keeps";
        for &at in asked {
            let part = parts[at];
            if part.found().is_none() {
                let pass = Ran::new(FindStatement::PartPass, part.pass(ceiling))
                    .narrowed_by(vec![part.shape()]);
                let documents: Vec<i64> = self
                    .run_statement(record, pass, |row| row.get(0))
                    .map_err(|problem| error::sql(OPERATION, problem))?;
                if documents.len() > ceiling {
                    continue;
                }
                part.keep_found(&documents);
            }
            if !findings || self.kept_count(part, ceiling, true, record)? <= ceiling {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// `found` filled to `rows` from the sections `queue` holds, each read
    /// whole by `driver`, as a page reads its sections ([`fill_from`]).
    fn read_rest<P: Paged>(
        &self,
        paged: &P,
        rows: usize,
        driver: Driver,
        found: &mut Vec<P::Row>,
        queue: &mut VecDeque<P::Section>,
        lookups: &mut Lookups,
    ) -> Result<(), StoreError> {
        fill_from(
            queue.drain(..),
            rows,
            found,
            &mut lookups.ran,
            |record, section, room| paged.read(self, record, &section, driver, None, room),
        )?;
        Ok(())
    }

    /// `found` filled to `rows` from the sections `queue` holds by a walk in
    /// rounds from `round`, for a page of `scale` rows no part drove before
    /// it walked: each round walks at most its budget of rows on each arm
    /// past where the last stopped — up to its window's end, read first where
    /// it is not known —
    /// and where that leaves the page short, asks `parts` whether one keeps
    /// at most the budget; the first that does drives the rest of the page,
    /// and otherwise the budget doubles, to the ceiling, where a part only a
    /// pass finds is passed over where that costs less than walking on, and the
    /// page walks on unless it keeps no more than the ceiling. Beside a tag tree
    /// the budget doubles on past the ceiling, until the tree keeps no more than
    /// it. The driver the page settled on, or the round it filled
    /// — or read
    /// every section — in.
    #[allow(clippy::too_many_arguments)] // One walk's every input, each named at its call.
    fn walk_rounds<P: Paged>(
        &self,
        paged: &P,
        parts: &[&Filter],
        scale: usize,
        rows: usize,
        mut round: Round<P::Bound>,
        found: &mut Vec<P::Row>,
        queue: &mut VecDeque<P::Section>,
        lookups: &mut Lookups,
    ) -> Result<Settled<P::Bound>, StoreError> {
        let (ran_before, found_before) = (lookups.ran.len(), found.len());
        let mut rows_passed = 0_usize;
        loop {
            let Some(section) = queue.front().cloned() else {
                return Ok(Settled::Walking(round));
            };
            let end = match std::mem::replace(&mut round.window, Window::Unread) {
                Window::Unread => {
                    paged.window(self, &mut lookups.ran, &section, round.budget - 1)?
                }
                Window::EndsAt(end) => Some(end),
                Window::SectionEnds => None,
            };
            let walked = paged.read(
                self,
                &mut lookups.ran,
                &section,
                Driver::Walked,
                end.as_ref(),
                rows - found.len(),
            )?;
            found.extend(walked);
            if found.len() >= rows {
                round.window = match end {
                    Some(end) => Window::EndsAt(end),
                    None => Window::SectionEnds,
                };
                return Ok(Settled::Walking(round));
            }
            let Some(end) = end else {
                // The section ended inside the window, so the walk read all
                // of it: the next one starts a window of its own.
                queue.pop_front();
                continue;
            };
            queue[0] = paged.resumed(&section, &end);
            rows_passed = rows_passed.saturating_add(round.budget);
            let Ceiling {
                rows: ceiling,
                span,
            } = match round.ceiling {
                Some(ceiling) => ceiling,
                None => *round.ceiling.insert(self.drive_ceiling(scale, lookups)?),
            };
            let cap = round.budget.min(ceiling);
            // Where every part was counted at this cap or past it and kept
            // more, the page asks nothing again.
            let within = if cap > round.asked {
                self.first_within(parts, cap, &mut lookups.ran)?
            } else {
                None
            };
            // A tag tree's count stops at its cap and holds no document the part
            // rejects, so past the ceiling the walk goes on in rounds and asks it
            // alone: a page passes two to four times as many rows as the tree
            // keeps documents before they drive it, each round walking its
            // whole doubled budget.
            let past = round.budget > ceiling;
            let within = match within {
                None if past => self.tree_within(parts, round.budget, &mut lookups.ran)?,
                within => within,
            };
            let driver = match within {
                Some(at) => Driver::Matched(at),
                None if past => {
                    round.budget = round.budget.saturating_mul(2);
                    continue;
                }
                None if cap >= ceiling => {
                    let reading = Reading {
                        steps: steps_since(&lookups.ran, ran_before),
                        documents: rows_passed,
                        left: span.saturating_sub(rows_passed),
                        later: span.saturating_mul(queue.len() - 1),
                        found: found.len() - found_before,
                        wanted: rows - found.len(),
                    };
                    let worth = self.worth_a_pass(parts, &reading, &mut lookups.ran)?;
                    let findings = P::READS_FINDINGS;
                    match self.passed_within(parts, &worth, ceiling, findings, &mut lookups.ran)? {
                        Some(at) => Driver::Matched(at),
                        None if trees(parts).next().is_some() => {
                            round.asked = round.asked.max(cap);
                            round.budget = round.budget.saturating_mul(2);
                            continue;
                        }
                        None => Driver::Walked,
                    }
                }
                None => {
                    round.asked = round.asked.max(cap);
                    round.budget = round.budget.saturating_mul(2).min(ceiling);
                    continue;
                }
            };
            self.read_rest(paged, rows, driver, found, queue, lookups)?;
            return Ok(Settled::Driver(driver));
        }
    }

    /// The first of `parts` that keeps what it seeks and keeps at most `cap`
    /// documents, by its position, asked in the request's order and no
    /// further than the first that does: one [`FindStatement::PartCeiling`]
    /// per part asked.
    fn first_within(
        &self,
        parts: &[&Filter],
        cap: usize,
        record: &mut Vec<Ran>,
    ) -> Result<Option<usize>, StoreError> {
        for (at, part) in keeping(parts) {
            if self.keeps_within(part, cap, record)? {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// The first tag tree among `parts` that keeps at most `cap` documents, by its
    /// position, asked as [`Snapshot::first_within`] asks.
    fn tree_within(
        &self,
        parts: &[&Filter],
        cap: usize,
        record: &mut Vec<Ran>,
    ) -> Result<Option<usize>, StoreError> {
        for (at, part) in trees(parts) {
            if self.keeps_within(part, cap, record)? {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// Whether `part` keeps at most `cap` documents: one
    /// [`FindStatement::PartCeiling`].
    fn keeps_within(
        &self,
        part: &Filter,
        cap: usize,
        record: &mut Vec<Ran>,
    ) -> Result<bool, StoreError> {
        let probe = Ran::new(FindStatement::PartCeiling, part.kept_within(cap))
            .narrowed_by(vec![part.shape()]);
        self.ask(record, probe, "asking how many documents a part keeps")
    }

    /// How many documents `part` keeps, or where `findings`, how many rows a
    /// page of findings it drives sorts, one past `cap` standing for more: one
    /// [`FindStatement::PartCount`].
    fn kept_count(
        &self,
        part: &Filter,
        cap: usize,
        findings: bool,
        record: &mut Vec<Ran>,
    ) -> Result<usize, StoreError> {
        self.counted(part, part.kept_count(cap, findings), record)
    }

    /// The count `composed`, over what `part` keeps, answers.
    fn counted(
        &self,
        part: &Filter,
        composed: (String, Vec<Value>),
        record: &mut Vec<Ran>,
    ) -> Result<usize, StoreError> {
        const OPERATION: &str = "counting the documents a part keeps";
        let count = Ran::new(FindStatement::PartCount, composed).narrowed_by(vec![part.shape()]);
        let kept: i64 = self
            .run_statement(record, count, |row| row.get(0))
            .map_err(|problem| error::sql(OPERATION, problem))?
            .into_iter()
            .next()
            .expect("a count returns a row");
        Ok(usize::try_from(kept).expect("a count is not negative"))
    }

    /// The most documents a part may keep and still drive a page reading
    /// `rows` rows from what it matched, which is where the walk's budget
    /// stops doubling: the greater of [`MATCHED_DRIVE_FACTOR`] per row and
    /// the square root of `rows` times the vault's greatest document row id.
    /// One [`FindStatement::DocumentSpan`].
    fn drive_ceiling(&self, rows: usize, lookups: &mut Lookups) -> Result<Ceiling, StoreError> {
        let span = self.document_span(&mut lookups.ran)?;
        let rows = rows
            .saturating_mul(MATCHED_DRIVE_FACTOR)
            .max(rows.saturating_mul(span).isqrt());
        Ok(Ceiling { rows, span })
    }

    /// How many documents the source of `part` hands back over `reach`: one
    /// [`FindStatement::PartCount`].
    fn source_count(
        &self,
        part: &Filter,
        reach: &Reach,
        record: &mut Vec<Ran>,
    ) -> Result<usize, StoreError> {
        self.counted(part, part.source_count(reach), record)
    }

    /// A driver for a section with no order to walk: ask the keeping parts
    /// at caps doubling from `scale`, and take the first within one. The
    /// cap costs at most twice the smallest part's seek, or `scale` where
    /// that is greater, per part asked. The document span bounds the caps;
    /// where no part fits by then, the first keeping part drives, since a
    /// seek counting rows it rejects may over-count the documents it keeps.
    /// Where only a pass finds every keeping part, the first is passed over
    /// once and drives: its documents are kept, so a request of several
    /// statements reads the key's values once.
    pub(crate) fn matched_driver(
        &self,
        parts: &[&Filter],
        scale: usize,
        record: &mut Vec<Ran>,
    ) -> Result<Driver, StoreError> {
        let Some((first, _)) = keeping(parts).next() else {
            return Ok(Driver::Walked);
        };
        if keeping(parts).all(|(_, part)| part.shape().is_found_by_a_pass()) {
            let span = self.document_span(record)?.max(1);
            self.passed_within(parts, &[first], span, false, record)?;
            return Ok(Driver::Matched(first));
        }
        let mut cap = scale.max(1);
        let mut span = None;
        loop {
            if let Some(at) = self.first_within(parts, cap, record)? {
                return Ok(Driver::Matched(at));
            }
            let span = match span {
                Some(span) => span,
                None => *span.insert(self.document_span(record)?.max(1)),
            };
            if cap >= span {
                return Ok(Driver::Matched(first));
            }
            cap = cap.saturating_mul(2).min(span);
        }
    }

    /// The vault's greatest document row id, read by one
    /// [`FindStatement::DocumentSpan`]: an upper bound on its documents.
    fn document_span(&self, record: &mut Vec<Ran>) -> Result<usize, StoreError> {
        const OPERATION: &str = "reading how many documents the vault may hold";
        let span: i64 = self
            .run_statement(
                record,
                Ran::new(FindStatement::DocumentSpan, compose_document_span()),
                |row| row.get(0),
            )
            .map_err(|problem| error::sql(OPERATION, problem))?
            .into_iter()
            .next()
            .unwrap_or(0);
        Ok(usize::try_from(span).unwrap_or(0))
    }
}

/// The parts that keep what they seek, each beside its position among
/// `parts`. A part that excludes drives nothing.
fn keeping<'a>(parts: &'a [&'a Filter]) -> impl Iterator<Item = (usize, &'a Filter)> + 'a {
    parts
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, part)| !part.shape().excludes())
}

/// A cap no part's documents reach, for a count read whole.
const MOST_DOCUMENTS: usize = u32::MAX as usize;

/// The parts only a pass finds, each beside its position among `parts`.
fn passed<'a>(parts: &'a [&'a Filter]) -> impl Iterator<Item = (usize, &'a Filter)> + 'a {
    keeping(parts).filter(|(_, part)| part.shape().is_found_by_a_pass())
}

/// The tag trees, each beside its position among `parts`.
fn trees<'a>(parts: &'a [&'a Filter]) -> impl Iterator<Item = (usize, &'a Filter)> + 'a {
    keeping(parts).filter(|(_, part)| part.shape() == ReadFilter::TagTree)
}

/// Whether a test has every page driven with no pass, to compare the two.
fn passes_skipped() -> bool {
    #[cfg(test)]
    return tests::ORDERED_ALONE.get();
    #[cfg(not(test))]
    false
}

/// The rank of a tag tree, and of a membership, among path-ordered drivers
/// ([`ordered_selectivity`]).
const TREE_RANK: u8 = 3;

/// Static selectivity rank for path-ordered drivers (lower is more selective).
/// Used to break choice among multiple path-ordered filters without extra SQL
/// probes; ties keep the first filter in caller order.
fn ordered_selectivity(part: &Filter) -> u8 {
    match part {
        Filter::Bound { shape, .. } => match shape {
            crate::read::ReadFilter::Finding | crate::read::ReadFilter::AnyFinding => 0,
            crate::read::ReadFilter::Equal(_) => 1,
            crate::read::ReadFilter::Tag => 2,
            crate::read::ReadFilter::Member(_) | crate::read::ReadFilter::TagTree => TREE_RANK,
            crate::read::ReadFilter::Present => 5,
            _ => 6,
        },
        Filter::Path(path) => {
            if !path.has_literal_prefix() {
                5
            } else {
                4
            }
        }
        Filter::ExcludedPath(_) => 6,
    }
}

/// The driver a page's parts settle by their order alone: the most selective part
/// that keeps its documents in the page's order where the page reads in the
/// answer's path order, and a walk where no part keeps what it seeks. A part
/// at a position in `unordered` does not drive from its source.
///
/// Nor does a part ranked weaker than a tag tree where a tree stands among the
/// parts. A tree few enough names make keeps the page's order and outranks
/// such a part anyway. One too wide, or read descending, does not, and a
/// presence or a path part most documents pass would then drive from its
/// source, reading the vault for the few the tree keeps, the count beside it
/// stopping at the ceiling. Left with no ordered part, the page walks, and its
/// rounds ask the tree past the ceiling.
///
/// A tree also loses a tie of rank, whichever part the request names first: a
/// tree is counted beside the part that drives and takes the page from it where
/// it keeps fewer, and a membership ranked with it is not, so the membership
/// drives and the request's order changes no cost.
fn settled_driver(
    parts: &[&Filter],
    descending: Option<bool>,
    unordered: &[usize],
) -> Option<Driver> {
    let outranked =
        |part: &Filter| trees(parts).next().is_some() && ordered_selectivity(part) > TREE_RANK;
    if let Some(descending) = descending
        && let Some((at, _)) = keeping(parts)
            .filter(|(at, part)| part.is_path_ordered(descending) && !unordered.contains(at))
            .filter(|(_, part)| !outranked(part))
            .min_by_key(|(_, part)| {
                (
                    ordered_selectivity(part),
                    part.shape() == ReadFilter::TagTree,
                )
            })
    {
        return Some(Driver::Ordered(at));
    }
    match keeping(parts).next() {
        None => Some(Driver::Walked),
        Some(_) => None,
    }
}
