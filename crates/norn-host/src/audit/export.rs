//! Writing the records and marks of a history out as JSON Lines, a part at a
//! time (`docs/audit.md`, "Reading the history").
//!
//! **The host keeps nothing of an export.** Each part is one look at the
//! history, and what the next one needs goes to the client and comes back as
//! an [`AuditExportPlace`]. So an export holds no writer back, one that is
//! abandoned leaves nothing behind, and its memory is one part's: about
//! [`PART`] of text, or one target's text where that is longer.
//!
//! **The selection is fixed by where it can still change.** An entry never
//! changes but for a record that is pending, so an export remembers the last
//! entry it selected, the start the age limit kept then, and which pending
//! records it selected. Everything else is found again by the same filters.
//!
//! **A place in the order names no entry for good**: where a backup is put
//! back, the history gives the places after it out again. So each part first
//! holds the last selected entry to what it was. Entries are added at the end
//! alone, so where that one stands, every one before it is there too. A mark can
//! follow a record that is pending, so the record of a line that goes on is held
//! to what it was as well.
//!
//! **A selected record that is gone fails the export**, whether the age limit
//! deleted it or a backup lacks it. The number selected is counted when the
//! export begins, and one that ends with another number, or meets a gap, is
//! refused in place of its last line.

use std::time::SystemTime;

use norn_config::registry::HistoryId;
use norn_store::audit::{
    AgeCutoff, DurableRefusal, Order, Reader, Selected, Span, Targets, TextBudget,
};
use norn_wire::{
    AuditEntry, AuditExportEnd, AuditExportHeader, AuditExportLine, AuditExportParams,
    AuditExportPlace, AuditExportReport, AuditExported, AuditReadRefusal, AuditSelection,
    ErrorEnvelope, UtcTime,
};

use super::archive::unknown_which_are_live;
use super::reading::{Readable, readable_now, refused_as, selected};
use super::{AuditHistories, stop_at};
use crate::Registration;

/// The text a part holds before it ends, in bytes.
const PART: usize = 1024 * 1024;

/// The entries looked for at once.
const AT_ONCE: usize = 512;

/// The targets read at once of a record that holds no text.
const TARGETS_AT_ONCE: usize = 256;

macro_rules! as_json {
    ($value:expr) => {
        serde_json::to_string($value).expect("an entry is plain data with text keys")
    };
}

macro_rules! as_line {
    ($value:expr) => {
        as_json!($value) + "\n"
    };
}

/// Why a part was not written.
enum Unwritten {
    Refused(DurableRefusal),
    /// A selected record is gone.
    Expired,
}

impl From<DurableRefusal> for Unwritten {
    fn from(refusal: DurableRefusal) -> Self {
        Unwritten::Refused(refusal)
    }
}

impl AuditHistories {
    /// The part of an export `params` asks for. `registration` is the vault it
    /// begins with, where it names one.
    pub(crate) fn export(
        &self,
        registration: Option<&Registration>,
        params: &AuditExportParams,
    ) -> Result<AuditExportReport, ErrorEnvelope> {
        match params {
            AuditExportParams::Begin(selection) => self.begin_export(registration, selection),
            AuditExportParams::Resume(place) => self.resume_export(place),
            // The vocabulary is `norn-wire`'s and grows there.
            _ => Err(ErrorEnvelope::new(
                "this host does not know this step of an export",
                norn_wire::ErrorDetail::unknown_verb(),
            )),
        }
    }

    fn begin_export(
        &self,
        registration: Option<&Registration>,
        selection: &AuditSelection,
    ) -> Result<AuditExportReport, ErrorEnvelope> {
        let asked = selected(selection);
        let now = SystemTime::now();
        let Some(readable) = self.readable(registration, selection)? else {
            let registration = registration.expect("only a vault can lack a history");
            let vault = (registration.name.clone(), registration.root.clone());
            let head = AuditExportHeader::new(None, vault, false, time(now), None, given(&asked));
            let text = as_line!(&head) + &as_line!(&AuditExportEnd::new(0));
            return Ok(AuditExportReport::new(text, 0, None));
        };
        let looked = self.read_once(&readable, |reader| {
            let limit = readable.limit(reader)?;
            let vault = match registration {
                Some(vault) => (vault.name.clone(), vault.root.clone()),
                None => reader.told().map(|told| (told.vault, told.root))?,
            };
            let head = AuditExportHeader::new(
                Some(readable.history.clone()),
                vault,
                registration.is_none(),
                time(now),
                limit,
                given(&asked),
            );
            let cutoff = AgeCutoff::of(limit, now);
            let place = fixed(reader, &readable.history, &asked, cutoff)?;
            part(reader, place, as_line!(&head))
        });
        self.answered(&readable, looked)
    }

    /// Go on from `place`, in the history it names, whoever names that by now:
    /// a vault unregistered meanwhile leaves the same entries in its archive.
    #[allow(clippy::disallowed_methods)] // The registry surface is this crate's.
    fn resume_export(&self, place: &AuditExportPlace) -> Result<AuditExportReport, ErrorEnvelope> {
        let registry = norn_config::registry::read(&self.dirs)
            .map_err(|error| unknown_which_are_live(&error))?;
        let readable = readable_now(&registry, place.history.clone());
        let looked = self.read_once(&readable, |reader| {
            let last_entry = reader.identity(place.last)?;
            if !goes_on(place.last_entry.as_deref(), last_entry.as_deref()) {
                return Ok(None);
            }
            // From here on a record that has ended meanwhile stays as it is.
            let place = AuditExportPlace {
                last_entry,
                ..place.clone()
            };
            part(reader, place, String::new())
        });
        stop_at("exported-a-part");
        self.answered(&readable, looked)
    }

    fn answered(
        &self,
        readable: &Readable,
        looked: Result<Option<Part>, DurableRefusal>,
    ) -> Result<AuditExportReport, ErrorEnvelope> {
        let written = looked.map_err(|refusal| self.unread(readable, &refusal))?;
        let Some((mut text, place)) = written else {
            return Err(expired(&readable.history));
        };
        if place.within.is_some() || place.after < place.last {
            return Ok(AuditExportReport::new(text, place.written, Some(place)));
        }
        if place.written != place.selected {
            return Err(expired(&readable.history));
        }
        text.push_str(&as_line!(&AuditExportEnd::new(place.written)));
        Ok(AuditExportReport::new(text, place.written, None))
    }
}

/// Whether the last entry of an export, `then`, is still the one that stands
/// `now` ([`Reader::identity`]). A pending record may have ended meanwhile. No
/// other entry changes, except by a backup put back.
fn goes_on(then: Option<&str>, now: Option<&str>) -> bool {
    match (then, now) {
        (Some(then), Some(now)) if was_pending(then) => {
            now.split(' ').next().is_some_and(|id| id == then)
        }
        _ => then == now,
    }
}

/// The text of a part, and where the next one goes on.
type Part = (String, AuditExportPlace);

/// Where an export of what `asked` selects now begins.
fn fixed(
    reader: &Reader<'_>,
    history: &HistoryId,
    asked: &Selected,
    cutoff: AgeCutoff,
) -> Result<AuditExportPlace, DurableRefusal> {
    let newest = reader.positions(asked, cutoff, Span::ALL, Order::NewestFirst, 1)?;
    let last = newest.first().copied().unwrap_or(0);
    let (mut awaited, mut passed_over) = (Vec::new(), Vec::new());
    for position in reader.pending_positions()? {
        let alone = Span {
            after: position - 1,
            through: position,
        };
        let selected = reader.positions(asked, cutoff, alone, Order::OldestFirst, 1)?;
        match selected.is_empty() {
            true => passed_over.push(position),
            false => awaited.push(position),
        }
    }
    let all = Span {
        after: 0,
        through: last,
    };
    Ok(AuditExportPlace {
        history: history.clone(),
        range: asked.range,
        path: asked.path.clone(),
        record: asked.record.clone(),
        outcomes: asked.outcomes.clone(),
        kept_since: (cutoff != AgeCutoff::NOTHING_PASSES).then_some(cutoff.bound()),
        last,
        last_entry: reader.identity(last)?,
        awaited,
        passed_over,
        selected: reader.count(asked, cutoff, all)?,
        written: 0,
        after: 0,
        within: None,
    })
}

/// Write the part that begins at `place` after `text`, or answer `None` where
/// a selected record is gone. A refusal is the look's own, which remembers
/// damage.
fn part(
    reader: &Reader<'_>,
    mut place: AuditExportPlace,
    mut text: String,
) -> Result<Option<Part>, DurableRefusal> {
    match fill(reader, &mut place, &mut text) {
        Ok(()) => Ok(Some((text, place))),
        Err(Unwritten::Expired) => Ok(None),
        Err(Unwritten::Refused(refusal)) => Err(refusal),
    }
}

/// Write from `place` on until the part is full or the last entry is written.
fn fill(
    reader: &Reader<'_>,
    place: &mut AuditExportPlace,
    text: &mut String,
) -> Result<(), Unwritten> {
    if let Some(line) = place.within.take() {
        let now = reader.identity(line.position)?;
        if !goes_on(Some(&line.entry), now.as_deref()) {
            return Err(Unwritten::Expired);
        }
        record(reader, line, place, text)?;
    }
    while text.len() < PART && place.within.is_none() && place.after < place.last {
        let (found, through) = next(reader, place)?;
        for position in found {
            entry(reader, position, place, text)?;
            if text.len() >= PART || place.within.is_some() {
                return Ok(());
            }
        }
        place.after = through;
    }
    Ok(())
}

/// The next entries of the selection, and the place up to which there are no
/// others.
fn next(reader: &Reader<'_>, place: &AuditExportPlace) -> Result<(Vec<i64>, i64), DurableRefusal> {
    let asked = Selected {
        range: place.range,
        path: place.path.clone(),
        record: place.record.clone(),
        outcomes: place.outcomes.clone(),
    };
    let cutoff = place
        .kept_since
        .map_or(AgeCutoff::NOTHING_PASSES, AgeCutoff::at);
    let left = Span {
        after: place.after,
        through: place.last,
    };
    let mut found = reader.positions(&asked, cutoff, left, Order::OldestFirst, AT_ONCE)?;
    let through = match found.last() {
        Some(last) if found.len() == AT_ONCE => *last,
        _ => place.last,
    };
    // What was pending when the export began goes by what it was then.
    found.retain(|at| !place.awaited.contains(at) && !place.passed_over.contains(at));
    let awaited = place.awaited.iter();
    found.extend(awaited.filter(|at| (place.after + 1..=through).contains(*at)));
    found.sort_unstable();
    Ok((found, through))
}

/// Write the line of the entry at `position`, or its beginning.
fn entry(
    reader: &Reader<'_>,
    position: i64,
    place: &mut AuditExportPlace,
    text: &mut String,
) -> Result<(), Unwritten> {
    match reader.entry(position, Targets::default(), None)? {
        None => Err(Unwritten::Expired),
        Some(entry @ AuditEntry::Mark(_)) => {
            text.push_str(&as_line!(&entry));
            place.written += 1;
            place.after = position;
            Ok(())
        }
        Some(entry) => {
            let Some(identity) = reader.identity(position)? else {
                return Err(Unwritten::Expired);
            };
            // The targets are the last field and none is there yet, so what
            // follows is written in their place.
            let whole = as_json!(&entry);
            let open = whole.strip_suffix("]}").expect("a record ends in targets");
            text.push_str(open);
            let line = AuditExportLine {
                position,
                entry: identity,
                target: 0,
            };
            record(reader, line, place, text)
        }
        #[allow(unreachable_patterns)] // The vocabulary is `norn-wire`'s.
        Some(_) => Err(Unwritten::Expired),
    }
}

/// Write the targets of the record `line` is of from where it stands, and end
/// the line, or leave in `place` where the next part goes on.
fn record(
    reader: &Reader<'_>,
    mut line: AuditExportLine,
    place: &mut AuditExportPlace,
    text: &mut String,
) -> Result<(), Unwritten> {
    let Some(AuditEntry::Record(head)) = reader.entry(line.position, Targets::default(), None)?
    else {
        return Err(Unwritten::Expired);
    };
    // The line began while the record was pending, so it ends as one.
    let pending = was_pending(&line.entry);
    while line.target < head.target_count {
        if text.len() >= PART {
            place.within = Some(line);
            return Ok(());
        }
        let asked = Targets {
            from: line.target,
            limit: if head.holds_text { 1 } else { TARGETS_AT_ONCE },
        };
        let mut whole = TextBudget::WHOLE;
        let targets = reader.targets(line.position, asked, Some(&mut whole))?;
        if targets.is_empty() {
            return Err(Unwritten::Expired);
        }
        for mut target in targets {
            if pending {
                // It was settled after its line began.
                (target.result, target.observed) = (None, None);
            }
            if line.target > 0 {
                text.push(',');
            }
            text.push_str(&as_json!(&target));
            line.target += 1;
        }
    }
    text.push_str("]}\n");
    place.within = None;
    place.written += 1;
    place.after = line.position;
    Ok(())
}

/// Whether the record `identity` is of was pending ([`Reader::identity`]).
fn was_pending(identity: &str) -> bool {
    !identity.contains(' ')
}

/// The filters of `asked` as the first line shows them.
fn given(asked: &Selected) -> AuditExported {
    let bound = |at: i64, none: i64| (at != none).then(|| UtcTime::from_unix_ms(at));
    let mut given = AuditExported::default();
    given.since = bound(asked.range.0, i64::MIN);
    given.until = bound(asked.range.1, i64::MAX);
    given.path.clone_from(&asked.path);
    given.record.clone_from(&asked.record);
    given.outcomes.clone_from(&asked.outcomes);
    given
}

fn expired(history: &HistoryId) -> ErrorEnvelope {
    refused_as(
        format!(
            "history {history} no longer holds a record that this export had selected and not yet \
             written, so the export is incomplete: the age limit deleted the record, or a backup \
             without it was put back. Begin the export again to export what the history holds now"
        ),
        AuditReadRefusal::expired(history.clone()),
    )
}

fn time(at: SystemTime) -> UtcTime {
    UtcTime::from_unix_ms(norn_store::audit::milliseconds(at))
}

#[cfg(test)]
#[path = "export_tests.rs"]
pub(super) mod tests;
