//! The seam every read verb answers through.
//!
//! A read verb resolves the vault its request addresses, takes one hold on
//! that vault's entry, runs its store builder on the hold's snapshot against
//! the content model the snapshot pins, and wraps what the builder answered in
//! a [`VaultAnswer`] carrying the reading the hold was taken under. Every
//! refusal on that path leaves as `norn-wire`'s one envelope: the address's,
//! the hold's through [`ReadRefusal::answer`](crate::ReadRefusal::answer), and
//! the builder's through [`page_refusal`]. Get, Find, validate and search take
//! their hold through request-aware acquisition, which admits them early on a
//! from-zero build whose published step completes what they read; every other
//! verb holds canonically. A builder whose canonical store finds its
//! derived data damaged is the one refusal the entry answers for: the damage
//! is published on the entry, which owes the rebuild that resolves it, and the
//! read is refused with what the entry then publishes.
//!
//! **The answer carries the reading of the snapshot it was read from.** The
//! reading and the snapshot come out of one hold of the entry gate, so the
//! trust state and the store generation an answer names describe the instant
//! its rows were read at.

use std::ops::ControlFlow;

use norn_store::{
    ContentModel, CountWork, Counted, DescribeWork, Described, FindWork, Found, GetWork, Gotten,
    PageRefusal, Snapshot, SnapshotCounters, ValidateWork, Validated,
};
use norn_wire::{
    AnswerAdvisory, AnswerReading, CountParams, CountReport, Cursor, DescribeParams,
    DescribeReport, ErrorDetail, ErrorEnvelope, FindParams, FindReport, GetParams, GetReport,
    ReadFailure, Unsatisfied, ValidateParams, ValidateReport, VaultAnswer, VaultName,
};

use crate::lifecycle::{
    EntryOps, HoldReading, Host, ReadHold, ReadRefusal, ReadSource, SnapshotSource,
};
use crate::refusal::{PageRefused, page_refusal};

/// What a read builder answered on one snapshot: the parts of the request it
/// could not apply, what the parts it applied assumed, the verb's report, and
/// what the builder read to answer it.
pub(crate) struct Built<R, W> {
    pub(crate) unsatisfied: Vec<Unsatisfied>,
    pub(crate) advisories: Vec<AnswerAdvisory>,
    pub(crate) report: R,
    pub(crate) work: W,
}

/// Why a read builder answered nothing: the store refused the request, or the
/// builder refused it with an envelope of its own — a search's rung the vault
/// cannot run.
pub(crate) enum BuildRefused {
    Page(PageRefusal),
    Answered(ErrorEnvelope),
}

impl From<PageRefusal> for BuildRefused {
    fn from(refusal: PageRefusal) -> Self {
        BuildRefused::Page(refusal)
    }
}

/// A read verb's answer, and what reading it cost.
///
/// The answer is what crosses the wire. The two readings beside it are the
/// host's own and cross nothing: `work` is what the verb's builder read, by
/// kind, and `snapshot` is what the snapshot the answer was read from cost —
/// the one snapshot the hold established and every statement run on it.
#[derive(Debug)]
pub struct Answered<R, W> {
    /// The verb's answer, under the reading it was taken at.
    pub answer: VaultAnswer<R>,
    /// What the builder read to answer it.
    pub work: W,
    /// What the snapshot the answer was read from cost.
    pub snapshot: SnapshotCounters,
}

/// `advisories`, with the version change an answer read under the hold
/// carries after them.
fn with_transition(
    mut advisories: Vec<AnswerAdvisory>,
    transition: Option<&AnswerAdvisory>,
) -> Vec<AnswerAdvisory> {
    advisories.extend(transition.cloned());
    advisories
}

impl HoldReading {
    /// The reading an answer taken under this hold carries: the trust state the
    /// entry published and the store reading its snapshot was established at.
    ///
    /// A hold is taken only under a published demand that answers a read —
    /// `Ready`, the healing of an entry that has derived every fact the
    /// read met, or the warming of a from-zero build whose published step
    /// admits the read — so the demand answers with its state, and the trust an
    /// answer carries is what the entry published at the instant its
    /// snapshot was established; one that did not would be refused with its
    /// own envelope, through the mapping every demand renders through. A
    /// write generation below zero names no position in any database, so the
    /// statement that read it is refused under `host/read-failed`.
    pub(crate) fn answer_reading(&self, name: &VaultName) -> Result<AnswerReading, ErrorEnvelope> {
        let trust = self.published().clone().answer(name)?;
        let generation = u64::try_from(self.store().write_generation()).map_err(|_| {
            ErrorEnvelope::new(
                "the store answered this read a write generation below zero",
                ErrorDetail::read_failed(
                    ReadFailure::statement(),
                    "the store's write generation is below zero",
                ),
            )
        })?;
        Ok(AnswerReading::new(trust, self.store().epoch(), generation))
    }
}

impl<O> Host<O>
where
    O: EntryOps,
    <O::Attachment as SnapshotSource>::Reader: ReadSource<Snapshot = Snapshot>,
{
    /// Answer one read verb: resolve `address`, take a hold on the vault it
    /// names, run `build` on that name, the hold's snapshot and the content
    /// model that snapshot pins, and wrap what it built under the hold's
    /// reading.
    ///
    /// The hold is ended when this returns, whichever way it returns, so the
    /// snapshot a builder ran on is given back before the answer leaves. A
    /// builder refused for damage is answered through
    /// [`Host::withdraw_for_read_damage`] while the hold stands, after the
    /// builder returned, so no statement runs under the gate that publishes. A
    /// builder's own envelope leaves as it is.
    pub(crate) fn answer_read<R, W>(
        &self,
        address: &norn_wire::VaultAddress,
        build: impl FnOnce(&VaultName, &Snapshot, &ContentModel) -> Result<Built<R, W>, BuildRefused>,
    ) -> Result<Answered<R, W>, ErrorEnvelope> {
        self.answer_read_on_hold(address, |name, hold| {
            build(name, hold.snapshot(), hold.content_model())
        })
    }

    /// [`Host::answer_read`], its builder handed the hold itself, for a read
    /// that needs what the hold carries beside its snapshot and content
    /// model: the plan ground its establishing hold read, which a builder
    /// reads off the hold rather than taking the entry gate again.
    pub(crate) fn answer_read_on_hold<R, W>(
        &self,
        address: &norn_wire::VaultAddress,
        build: impl FnOnce(&VaultName, &ReadHold<O>) -> Result<Built<R, W>, BuildRefused>,
    ) -> Result<Answered<R, W>, ErrorEnvelope> {
        self.answer_read_on_hold_for(address, norn_store::ReadNeed::Source, build)
    }

    fn answer_read_on_hold_for<R, W>(
        &self,
        address: &norn_wire::VaultAddress,
        need: norn_store::ReadNeed,
        build: impl FnOnce(&VaultName, &ReadHold<O>) -> Result<Built<R, W>, BuildRefused>,
    ) -> Result<Answered<R, W>, ErrorEnvelope> {
        let name = address.registered_name();
        let hold = self.selected_read(address, need)?;
        let reading = hold.reading().answer_reading(name)?;
        let built = build(name, &hold);
        // What the builder ran is the request's whether it answered or
        // refused, so it is counted before either leaves.
        let snapshot = hold.snapshot().counters();
        crate::request_tally::add(crate::request_tally::RequestTally::of_snapshot(snapshot));
        let built = match built {
            Ok(built) => built,
            Err(BuildRefused::Answered(envelope)) => return Err(envelope),
            Err(BuildRefused::Page(refusal)) => {
                return Err(match page_refusal(refusal) {
                    PageRefused::Answered(envelope) => envelope,
                    PageRefused::Damaged(detail) => {
                        self.withdraw_for_read_damage(&hold, detail).answer(name)
                    }
                });
            }
        };
        Ok(Answered {
            answer: VaultAnswer::new(reading, built.unsatisfied, built.report).with_advisories(
                with_transition(built.advisories, hold.reading().transition()),
            ),
            work: built.work,
            snapshot,
        })
    }

    /// Answer one read verb through request-aware acquisition: a canonical
    /// hold where the entry serves, or an early hold on a from-zero build
    /// whose published step admits `request`, its builder exposed only the
    /// operation `request` names.
    ///
    /// An early answer, and any refusal its rows derived, is given only while
    /// no accepted fact or coverage loss known now withdrew the capability it
    /// was read under. A builder's own envelope, and storage and resource
    /// failures, leave as they are.
    pub(crate) fn answer_query<R, W>(
        &self,
        address: &norn_wire::VaultAddress,
        request: crate::lifecycle::loading::Request<'_>,
        build: impl FnOnce(
            &crate::lifecycle::loading::QueryHold<O>,
        ) -> Result<Built<R, W>, BuildRefused>,
    ) -> Result<Answered<R, W>, ErrorEnvelope> {
        let name = address.registered_name();
        let hold = self.selected_query_read(address, norn_store::ReadNeed::Source, request)?;
        let reading = hold.reading().answer_reading(name)?;
        #[cfg(feature = "induced-failure")]
        hold.query_boundary(self, false);
        let result = build(&hold);
        #[cfg(feature = "induced-failure")]
        hold.query_boundary(self, true);
        // What the builder ran is the request's whether it answered or
        // refused, so it is counted before either leaves.
        let snapshot = hold.counters();
        crate::request_tally::add(crate::request_tally::RequestTally::of_snapshot(snapshot));
        // Storage/resource failures keep their actual type. Other refusals require
        // the same final authority judgment as successful rows.
        let depends_on_source = match &result {
            Ok(_) => true,
            Err(BuildRefused::Answered(_)) => false,
            Err(BuildRefused::Page(refusal)) => match refusal {
                PageRefusal::Store(_)
                | PageRefusal::CountCursorExpired
                | PageRefusal::CountResultBusy
                | PageRefusal::CountResultStorageFull
                | PageRefusal::CountResultCapacity { .. }
                | PageRefusal::CountResultTooLarge { .. }
                | PageRefusal::CountResultFailed { .. } => false,
                PageRefusal::UnreadableBound { .. }
                | PageRefusal::DeclarationNotPinned { .. }
                | PageRefusal::OrderChanged(_)
                | PageRefusal::CursorNotTaken { .. }
                | PageRefusal::CursorOtherGrouping { .. }
                | PageRefusal::CursorOtherDocument { .. }
                | PageRefusal::SummaryNotPaged
                | PageRefusal::EmptySummary
                | PageRefusal::EmptyMembership { .. }
                | PageRefusal::OutOfBound { .. }
                | PageRefusal::UnknownPart { .. }
                | PageRefusal::AmbiguousTarget(_)
                | PageRefusal::UnknownTarget { .. }
                | PageRefusal::UnknownRule { .. }
                | PageRefusal::UnknownField { .. }
                | PageRefusal::UnreadableTarget { .. }
                | PageRefusal::PartNotTaken { .. } => true,
            },
        };
        if depends_on_source && !hold.current() {
            return Err(
                ReadRefusal::StillIndexing(hold.reading().published().clone()).answer(name),
            );
        }
        let built = result.map_err(|refused| match refused {
            BuildRefused::Answered(envelope) => envelope,
            BuildRefused::Page(refusal) => match page_refusal(refusal) {
                PageRefused::Answered(envelope) => envelope,
                PageRefused::Damaged(detail) => hold.damage(self, detail).answer(name),
            },
        })?;
        Ok(Answered {
            answer: VaultAnswer::new(reading, built.unsatisfied, built.report).with_advisories(
                with_transition(built.advisories, hold.reading().transition()),
            ),
            work: built.work,
            snapshot,
        })
    }

    /// Answer a `count`: one page of the tallies `params` asks for, or its
    /// summary, from the vault it addresses.
    pub fn count(
        &self,
        params: &CountParams,
    ) -> Result<Answered<CountReport, CountWork>, ErrorEnvelope> {
        let dated = self.dated(params)?;
        let params = dated.params.as_ref();
        let combines = params.by.len() > 1 && !params.summary;
        let need = if combines {
            if params.after.is_none() {
                norn_store::ReadNeed::SourceAndOptionalScratch
            } else {
                norn_store::ReadNeed::SourceAndScratch
            }
        } else {
            norn_store::ReadNeed::Source
        };
        let mut answered = self.answer_read_on_hold_for(&params.vault, need, |name, hold| {
            // A retained count binds its cursor to the serialized selection,
            // its `today` already the day the cursor records.
            // Admission has checked the precondition. Keep the original name
            // in that binding so either spelling can continue the same page.
            let mut query = std::borrow::Cow::Borrowed(params);
            if combines && matches!(params.vault, norn_wire::VaultAddress::Resolved { .. }) {
                query.to_mut().vault = norn_wire::VaultAddress::name(name.clone());
            }
            Ok(hold.snapshot().count(&query, hold.content_model())?.into())
        })?;
        dated.record_in(&mut answered.answer.report);
        Ok(answered)
    }

    /// Answer a `find`: one page of the documents `params` asks for, from the
    /// vault it addresses, with what its order and conjunction assumed.
    pub fn find(
        &self,
        params: &FindParams,
    ) -> Result<Answered<FindReport, FindWork>, ErrorEnvelope> {
        let dated = self.dated(params)?;
        let params = dated.params.as_ref();
        let mut answered = self.answer_query(
            &params.vault,
            crate::lifecycle::loading::Request::Find(params),
            |hold| Ok(hold.find(params)?.into()),
        )?;
        dated.record_in(&mut answered.answer.report);
        Ok(answered)
    }

    /// Answer a `validate`: one page of the findings `params` asks for, or
    /// their tally, from the vault it addresses.
    pub fn validate(
        &self,
        params: &ValidateParams,
    ) -> Result<Answered<ValidateReport, ValidateWork>, ErrorEnvelope> {
        let dated = self.dated(params)?;
        let params = dated.params.as_ref();
        let mut answered = self.answer_query(
            &params.vault,
            crate::lifecycle::loading::Request::Validate(params),
            |hold| Ok(hold.validate(params)?.into()),
        )?;
        dated.record_in(&mut answered.answer.report);
        Ok(answered)
    }

    /// Answer a `describe`: one page of the facets `params` asks for, from
    /// the vault it addresses.
    pub fn describe(
        &self,
        params: &DescribeParams,
    ) -> Result<Answered<DescribeReport, DescribeWork>, ErrorEnvelope> {
        let judged = crate::today::judged(std::borrow::Cow::Borrowed(params), None)?;
        let mut answered = self.answer_read(&params.vault, |_, snapshot, declared| {
            Ok(snapshot.describe(params, declared)?.into())
        })?;
        judged.record_in(&mut answered.answer.report);
        Ok(answered)
    }

    /// Answer a `get`: the one document `params.target` names in the vault
    /// it addresses, as its record, the section or block its anchor names, or
    /// one page of one of its collections; or, for a list of targets, one
    /// result each, all from the one snapshot this hold established.
    ///
    /// A section and a block are cut by `norn-text` from the body the
    /// snapshot holds of the document, so the text answered is the text the
    /// snapshot derived.
    pub fn get(&self, params: &GetParams) -> Result<Answered<GetReport, GetWork>, ErrorEnvelope> {
        self.answer_query(
            &params.vault,
            crate::lifecycle::loading::Request::Get(params),
            |hold| Ok(hold.get(params)?.into()),
        )
    }
}

// ---- what each store builder answered, as the seam wraps it ----
//
// A count, a find and a validate each report the parts they could not apply
// and what the parts they applied assumed. A describe applies every part it
// takes and compares no dates, so it carries neither; a get compares no dates,
// so it carries no advisory.

impl From<Counted> for Built<CountReport, CountWork> {
    fn from(counted: Counted) -> Self {
        let work = counted.work;
        let (unsatisfied, advisories, report) = counted.into_report();
        Built {
            unsatisfied,
            advisories,
            report,
            work,
        }
    }
}

impl From<Found> for Built<FindReport, FindWork> {
    fn from(found: Found) -> Self {
        let work = found.work;
        let (unsatisfied, advisories, report) = found.into_report();
        Built {
            unsatisfied,
            advisories,
            report,
            work,
        }
    }
}

impl From<Validated> for Built<ValidateReport, ValidateWork> {
    fn from(validated: Validated) -> Self {
        let work = validated.work;
        let (unsatisfied, advisories, report) = validated.into_report();
        Built {
            unsatisfied,
            advisories,
            report,
            work,
        }
    }
}

impl From<Described> for Built<DescribeReport, DescribeWork> {
    fn from(described: Described) -> Self {
        let work = described.work;
        Built {
            unsatisfied: Vec::new(),
            advisories: Vec::new(),
            report: described.into_report(),
            work,
        }
    }
}

impl From<Gotten> for Built<GetReport, GetWork> {
    fn from(gotten: Gotten) -> Self {
        let work = gotten.work;
        let (unsatisfied, report) = gotten.into_report();
        Built {
            unsatisfied,
            advisories: Vec::new(),
            report,
            work,
        }
    }
}

/// Every page of `request`, one after another on one snapshot: each read by
/// `page` and handed to `take`, which answers the cursor the next page begins
/// at, `None` where that page was the last, or breaks with a value where
/// reading on would tell it nothing more.
///
/// The answer is how many pages were read and what `take` broke with, if it
/// broke; a refused page ends the reading with its refusal. Both a filtered
/// search's candidates and a `where` target's match read a find request to
/// its end through here, so paging a find is written once.
pub(crate) fn every_page<P, B>(
    request: &FindParams,
    mut page: impl FnMut(&FindParams) -> Result<P, PageRefusal>,
    mut take: impl FnMut(P) -> ControlFlow<B, Option<Cursor>>,
) -> Result<(u64, Option<B>), PageRefusal> {
    let mut pages = 0;
    let mut next = page(request)?;
    loop {
        pages += 1;
        match take(next) {
            ControlFlow::Break(broke) => return Ok((pages, Some(broke))),
            ControlFlow::Continue(None) => return Ok((pages, None)),
            ControlFlow::Continue(Some(after)) => {
                next = page(&request.clone().with_after(after))?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use norn_wire::{CursorKey, Snapshot as Reading, VaultAddress};

    use super::*;

    fn request() -> FindParams {
        let name = VaultName::new("notes").expect("a legal vault name");
        FindParams::new(VaultAddress::name(name)).with_limit(2)
    }

    fn cursor(after: &str) -> Cursor {
        Cursor::new(
            Reading::new("epoch", 1, None, None),
            CursorKey::tally(
                [norn_wire::GroupKey::field("status")],
                [norn_wire::GroupEntry::value(after)],
            ),
        )
    }

    /// Pages of two over `paths`, each the paths after the request's cursor,
    /// recording every request it read.
    struct Pages<'a> {
        paths: &'a [&'a str],
        asked: RefCell<Vec<FindParams>>,
    }

    impl Pages<'_> {
        fn page(&self, request: &FindParams) -> Result<(Vec<String>, Option<Cursor>), PageRefusal> {
            self.asked.borrow_mut().push(request.clone());
            let start = match &request.after {
                None => 0,
                Some(after) => {
                    self.paths
                        .iter()
                        .position(|at| cursor(at) == *after)
                        .expect("a cursor this reader handed out")
                        + 1
                }
            };
            let rows: Vec<String> = self.paths[start..]
                .iter()
                .take(2)
                .map(|at| (*at).to_string())
                .collect();
            let next = (start + 2 < self.paths.len()).then(|| cursor(self.paths[start + 1]));
            Ok((rows, next))
        }
    }

    /// **Every page of a request is read, each continuing the cursor the one
    /// before it named, until a page names none, and a page `take` breaks on
    /// is the last one read.**
    #[test]
    fn every_page_continues_cursors_and_stops_on_break() {
        let paths = &["a.md", "b.md", "c.md", "d.md", "e.md"];

        let pages = Pages {
            paths,
            asked: RefCell::new(Vec::new()),
        };
        let mut read = Vec::new();
        let answered = every_page(
            &request(),
            |request| pages.page(request),
            |(rows, next)| {
                read.extend(rows);
                ControlFlow::<(), _>::Continue(next)
            },
        )
        .expect("every page reads");

        assert_eq!(answered, (3, None));
        assert_eq!(read, ["a.md", "b.md", "c.md", "d.md", "e.md"]);
        let asked = pages.asked.borrow();
        assert_eq!(asked[0], request());
        assert_eq!(asked[2], request().with_after(cursor("d.md")));

        let early = Pages {
            paths,
            asked: RefCell::new(Vec::new()),
        };
        let answered = every_page(
            &request(),
            |request| early.page(request),
            |(rows, _)| ControlFlow::Break(rows),
        )
        .expect("the first page reads");

        assert_eq!(answered, (1, Some(vec!["a.md".into(), "b.md".into()])));
        assert_eq!(early.asked.borrow().len(), 1);
    }
}
