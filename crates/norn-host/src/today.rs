//! What a request and the cursor it continues must agree on, settled before
//! the request reaches the store: `today` is read as one calendar day, and a
//! cursor another query minted is refused.
//!
//! **A cursor continues the query that minted it.** A page's cursor names a
//! place among the rows its filters chose, so the same place under other
//! filters skips rows without saying so. [`dated`] records a fingerprint of the
//! choosing parts ([`Paged::selection`]) in each cursor a page mints, and
//! refuses one whose fingerprint is not the request's. The fingerprint is of
//! the request with its `today` already a day, so a continuation on a later day
//! matches. The order is not in it: the cursor's key names the sort and the
//! ladder, and the store judges them, as it judges a count's grouping. A
//! describe filters nothing and reads no day, so it is [`judged`] alone.
//!
//! **A request's `today` is one day from its first page to its last.** An `on`
//! part may ask for `today` ([`OnDay::Today`]), which the store cannot answer:
//! it holds no clock. The host replaces the word with a calendar day here,
//! before the vault is held, so every verb and every client reads it one way.
//! The day is the host's local day, off the clock a plan's templates fill from
//! ([`crate::clock`]), read once; and the page's cursor records it, so a
//! continuation reads that day, no clock, and the rest of the same selection
//! though midnight passed in between.
//!
//! **A plan reads its `where` targets' `today` the same way**, at expansion and
//! off the plan's one clock reading ([`crate::planner::expand`]). The plan it
//! resolves to names documents and holds no selection, so an approved plan
//! selects nothing again.
//!
//! **What a cursor and a request say of `today` can differ**, in two ways. A
//! request asking for `today` with a cursor that recorded no day is refused:
//! the cursor's page was answered for another request, and reading the clock
//! would page one selection by a place in another. A request asking for no
//! `today` reads no recorded day: its filters say what they mean, and the next
//! cursor records none. Naming the cursor's own day is the same query.

use std::borrow::Cow;

use norn_config::schema::NotALocalTimestamp;
use norn_store::{PageRefusal, selection_digest};
use norn_wire::{
    CalendarDay, CountParams, CountReport, Cursor, DescribeParams, DescribeReport, ErrorDetail,
    ErrorEnvelope, FacetKind, FindParams, FindReport, OnDay, PagedRows, Predicate, ReadFailure,
    RepairParams, SearchParams, SearchReport, ValidateParams, ValidateReport,
};

use crate::clock::OneReading;
use crate::lifecycle::{EntryOps, Host};
use crate::refusal::{PageRefused, page_refusal};

/// A request that may continue a cursor.
pub(crate) trait Paged: Clone {
    /// The cursor the request continues and the rows it pages, or `None` where
    /// it continues nothing or is not paged.
    fn continues(&self) -> Option<(&Cursor, PagedRows)>;
    /// The fingerprint of the parts that choose the rows, leaving out those a
    /// continuation may change and the vault's address, which has several
    /// spellings.
    fn selection(&self) -> String;
}

/// A paged request that filters by a conjunction.
pub(crate) trait Selecting: Paged {
    fn predicates(&self) -> &[Predicate];
    fn predicates_mut(&mut self) -> &mut Vec<Predicate>;
}

macro_rules! paged {
    ($($params:ty => $rows:expr, $paged:expr, $selection:expr;)*) => {$(
        impl Paged for $params {
            fn continues(&self) -> Option<(&Cursor, PagedRows)> {
                let paged: fn(&Self) -> bool = $paged;
                self.after
                    .as_ref()
                    .filter(|_| paged(self))
                    .map(|cursor| (cursor, $rows))
            }
            fn selection(&self) -> String {
                let selection: fn(&Self) -> String = $selection;
                selection(self)
            }
        }
    )*};
}

macro_rules! selecting {
    ($($params:ty),*) => {$(
        impl Selecting for $params {
            fn predicates(&self) -> &[Predicate] {
                &self.predicates
            }
            fn predicates_mut(&mut self) -> &mut Vec<Predicate> {
                &mut self.predicates
            }
        }
    )*};
}

selecting!(
    FindParams,
    CountParams,
    SearchParams,
    ValidateParams,
    RepairParams
);

paged! {
    FindParams => PagedRows::Document, |_| true,
        |params| selection_digest(&params.predicates);
    // A summary is not paged, and the store refuses its cursor as one.
    CountParams => PagedRows::Tally, |params| !params.summary,
        |params| selection_digest(&params.predicates);
    SearchParams => PagedRows::Hit, |_| true,
        |params| selection_digest(&(&params.query, &params.predicates, params.min_score));
    // A summary here as there.
    ValidateParams => PagedRows::Finding, |params| !params.summary,
        |params| selection_digest(&(
            &params.predicates,
            &params.kinds,
            &params.fields,
            &params.targets,
            params.severity,
            &params.rule,
        ));
    RepairParams => PagedRows::RepairDocument, |_| true,
        |params| selection_digest(&(
            &params.predicates,
            &params.kinds,
            &params.fields,
            &params.targets,
            params.severity,
            &params.rule,
        ));
    // The kinds are answered in one order whichever order names them.
    DescribeParams => PagedRows::Facet, |_| true, |params| {
        let mut facets: Vec<&str> = params.facets.iter().map(FacetKind::as_str).collect();
        facets.sort_unstable();
        facets.dedup();
        selection_digest(&facets)
    };
}

/// An answer that may hold the cursor its next page continues.
pub(crate) trait Continued {
    fn next_mut(&mut self) -> Option<&mut Cursor>;
}

impl Continued for DescribeReport {
    fn next_mut(&mut self) -> Option<&mut Cursor> {
        self.next.as_mut()
    }
}

impl Continued for FindReport {
    fn next_mut(&mut self) -> Option<&mut Cursor> {
        self.page.next.as_mut()
    }
}

impl Continued for SearchReport {
    fn next_mut(&mut self) -> Option<&mut Cursor> {
        self.page.next.as_mut()
    }
}

impl Continued for CountReport {
    fn next_mut(&mut self) -> Option<&mut Cursor> {
        match self {
            CountReport::Tallies(page) => page.next.as_mut(),
            _ => None,
        }
    }
}

impl Continued for ValidateReport {
    fn next_mut(&mut self) -> Option<&mut Cursor> {
        match self {
            ValidateReport::Findings { page, .. } => page.next.as_mut(),
            _ => None,
        }
    }
}

/// A request whose filters name days alone, with what the cursors its pages
/// mint record: the day its `today` was read as, or `None` where it did not say
/// `today`, and the fingerprint of its query.
pub(crate) struct Dated<'p, P: Clone> {
    pub(crate) params: Cow<'p, P>,
    today: Option<CalendarDay>,
    query: String,
}

impl<P: Clone> Dated<'_, P> {
    /// `cursor`, recording this request's query and day.
    pub(crate) fn recorded(&self, mut cursor: Cursor) -> Cursor {
        if let Some(day) = self.today {
            cursor = cursor.with_today(day);
        }
        cursor.with_query(self.query.clone())
    }

    /// Record them in the cursor `report`'s next page continues.
    pub(crate) fn record_in(&self, report: &mut impl Continued) {
        if let Some(next) = report.next_mut() {
            *next = self.recorded(next.clone());
        }
    }
}

/// Whether a filter asks for `today`.
fn asks_today(predicates: &[Predicate]) -> bool {
    predicates.iter().any(|part| {
        matches!(
            part,
            Predicate::On {
                day: OnDay::Today,
                ..
            }
        )
    })
}

/// `predicates` with every `today` replaced by `day`.
fn on(predicates: &[Predicate], day: CalendarDay) -> Vec<Predicate> {
    predicates
        .iter()
        .map(|part| match part {
            Predicate::On {
                key,
                day: OnDay::Today,
                ..
            } => Predicate::on(key, day),
            part => part.clone(),
        })
        .collect()
}

/// `predicates` with every `today` read as the day `clock`'s one reading
/// names, or `None` where none asks for it, which reads no clock.
pub(crate) fn read_through(
    predicates: &[Predicate],
    clock: &OneReading<'_>,
) -> Option<Result<Vec<Predicate>, NotALocalTimestamp>> {
    asks_today(predicates).then(|| Ok(on(predicates, clock.get()?.day())))
}

/// `params` with its `today` read as one day: the day its cursor recorded, or
/// the day `clock` reads where it continues nothing. A cursor another query
/// minted is refused.
pub(crate) fn dated<'p, P: Selecting>(
    params: &'p P,
    clock: &OneReading<'_>,
) -> Result<Dated<'p, P>, ErrorEnvelope> {
    let (read, today) = if asks_today(params.predicates()) {
        let day = match params.continues() {
            Some((cursor, paged)) => cursor.today().ok_or_else(|| recorded_none(cursor, paged))?,
            None => clock.get().map_err(|_| unreadable_clock())?.day(),
        };
        let mut dated = params.clone();
        *dated.predicates_mut() = on(params.predicates(), day);
        (Cow::Owned(dated), Some(day))
    } else {
        (Cow::Borrowed(params), None)
    };
    judged(read, today)
}

/// `params`, its `today` already read as `today`, with the fingerprint its
/// cursors record. A cursor another query minted is refused.
pub(crate) fn judged<P: Paged>(
    params: Cow<'_, P>,
    today: Option<CalendarDay>,
) -> Result<Dated<'_, P>, ErrorEnvelope> {
    let query = params.selection();
    // A cursor of other rows is left to the store, which names both.
    if let Some((cursor, paged)) = params.continues()
        && cursor.key().rows() == paged
        && cursor.query().is_some_and(|minted| minted != query)
    {
        return Err(other_query(paged));
    }
    Ok(Dated {
        params,
        today,
        query,
    })
}

/// The refusal of a cursor another query minted among the `paged` rows.
fn other_query(paged: PagedRows) -> ErrorEnvelope {
    ErrorEnvelope::new(
        "the cursor belongs to another query; retry without the cursor to start again at the \
         first page",
        ErrorDetail::cursor_not_taken(paged, paged),
    )
}

/// The refusal of a request asking for `today` with `cursor`, which recorded
/// no day. A cursor of other rows is refused as the store refuses one.
fn recorded_none(cursor: &Cursor, paged: PagedRows) -> ErrorEnvelope {
    let of = cursor.key().rows();
    if of != paged
        && let PageRefused::Answered(refused) =
            page_refusal(PageRefusal::CursorNotTaken { cursor: of, paged })
    {
        return refused;
    }
    ErrorEnvelope::new(
        "the cursor continues a request that did not ask for `today`; retry with the filters it \
         was answered for, or without the cursor to start again at the first page",
        ErrorDetail::cursor_not_taken(of, paged),
    )
}

/// The refusal of a read asking for `today` from a clock that gives no local
/// day.
fn unreadable_clock() -> ErrorEnvelope {
    let told = crate::clock::cannot_fill("`today`");
    ErrorEnvelope::new(
        told.clone(),
        ErrorDetail::read_failed(ReadFailure::statement(), told),
    )
}

impl<O: EntryOps> Host<O> {
    /// [`dated`], its clock this host's, read at most once and counted on the
    /// read account.
    pub(crate) fn dated<'p, P: Selecting>(
        &self,
        params: &'p P,
    ) -> Result<Dated<'p, P>, ErrorEnvelope> {
        let clock = || self.ops().local_now();
        let locale = || self.ops().local_locale();
        self.dated_by(params, &OneReading::new(&clock, &locale))
    }

    /// [`dated`] off `clock`, a reading the request's other work shares.
    pub(crate) fn dated_by<'p, P: Selecting>(
        &self,
        params: &'p P,
        clock: &OneReading<'_>,
    ) -> Result<Dated<'p, P>, ErrorEnvelope> {
        let (dated, reads) = crate::evidence::clock_reads_of(|| dated(params, clock));
        self.count_clock_reads(reads);
        dated
    }
}

#[cfg(test)]
mod tests {
    use norn_config::schema::LocalTimestamp;
    use norn_wire::{CursorKey, ReasonCode, Snapshot, Sort, SortKey, VaultAddress, VaultName};

    use super::*;

    fn day(text: &str) -> CalendarDay {
        text.parse().expect("a calendar day")
    }

    fn asking(predicates: impl IntoIterator<Item = Predicate>) -> FindParams {
        let name = VaultName::new("notes").expect("a legal vault name");
        FindParams::new(VaultAddress::name(name)).with_predicates(predicates)
    }

    fn cursor() -> Cursor {
        Cursor::new(
            Snapshot::new("epoch", 1, None, None),
            CursorKey::document(
                Sort::new(SortKey::path(), norn_wire::Direction::Ascending),
                None,
                "a.md",
            ),
        )
    }

    /// **`today` is the clock's day on a first page and the recorded day on a
    /// continuation, and a request that does not say it reads no clock.**
    #[test]
    fn today_is_the_clocks_day_once_and_the_recorded_day_after() {
        let reads = std::cell::Cell::new(0);
        let clock = || {
            reads.set(reads.get() + 1);
            LocalTimestamp::new(2026, 12, 21, 23, 59, 59, -300)
        };
        let monday = Predicate::on("due", day("2026-12-21"));
        let other = Predicate::on("due", day("2026-12-24"));
        let dated_on = |params: &FindParams| {
            dated(params, &OneReading::of(&clock)).map(|dated| {
                (
                    dated.params.predicates.clone(),
                    dated.recorded(cursor()).today(),
                )
            })
        };

        let twice = asking([
            Predicate::on("due", OnDay::Today),
            other.clone(),
            Predicate::on("start", OnDay::Today),
        ]);
        assert_eq!(
            dated_on(&twice),
            Ok((
                vec![
                    monday.clone(),
                    other.clone(),
                    Predicate::on("start", day("2026-12-21"))
                ],
                Some(day("2026-12-21")),
            ))
        );
        assert_eq!(reads.get(), 1);

        let today = asking([Predicate::on("due", OnDay::Today)]);
        let recorded = cursor().with_today(day("2026-12-20"));
        assert_eq!(
            dated_on(&today.clone().with_after(recorded.clone())),
            Ok((
                vec![Predicate::on("due", day("2026-12-20"))],
                Some(day("2026-12-20")),
            ))
        );
        // A named day is its own answer beside a recorded one.
        assert_eq!(
            dated_on(&asking([other.clone()]).with_after(recorded)),
            Ok((vec![other], None))
        );
        let refused = dated_on(&today.with_after(cursor())).expect_err("no day was recorded");
        assert_eq!(*refused.code(), ReasonCode::RequestCursorNotTaken);
        assert!(refused.message().contains("today"), "{refused:?}");
        assert_eq!(reads.get(), 1);
    }

    /// **A cursor continues its own query, by any address and at any page
    /// size, and one recording no query continues any.**
    #[test]
    fn a_cursor_continues_the_query_it_records() {
        let clock = || LocalTimestamp::new(2026, 12, 21, 12, 0, 0, -300);
        let read = |params: &FindParams| {
            dated(params, &OneReading::of(&clock)).map(|dated| dated.recorded(cursor()))
        };
        let due = |text: &str| asking([Predicate::on("due", day(text))]);
        let minted = read(&due("2026-12-21")).expect("a first page");

        let mut elsewhere = due("2026-12-21").with_limit(9).with_after(minted.clone());
        elsewhere.vault = VaultAddress::name(VaultName::new("other").expect("a legal name"));
        assert!(read(&elsewhere).is_ok());

        let refused = read(&due("2026-12-22").with_after(minted)).expect_err("another query");
        assert_eq!(*refused.code(), ReasonCode::RequestCursorNotTaken);

        assert!(read(&due("2026-12-22").with_after(cursor())).is_ok());
    }

    /// **A clock that gives no local day refuses a read asking for `today`**,
    /// and no other.
    #[test]
    fn an_unreadable_clock_refuses_only_a_request_for_today() {
        let clock = || Err(NotALocalTimestamp);
        let refused = dated(
            &asking([Predicate::on("due", OnDay::Today)]),
            &OneReading::of(&clock),
        )
        .map(|_| ())
        .expect_err("the clock gives no day");
        assert_eq!(*refused.code(), ReasonCode::HostReadFailed);
        assert!(
            dated(
                &asking([Predicate::on("due", day("2026-12-21"))]),
                &OneReading::of(&clock)
            )
            .is_ok()
        );
    }
}
