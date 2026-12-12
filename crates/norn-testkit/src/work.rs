//! The work bar: how much engine work a drain of `n` rows is allowed to cost.
//!
//! A plan bar reads the shape SQLite *reported* for a statement, and a statement
//! bar reads the text the crate emitted. Both are judgments about wording. This
//! one is a judgment about work: it takes the step count the engine actually
//! spent — [`norn_store::Request::read_steps`] — and holds it under a line in
//! the number of rows drained.
//!
//! **Why a line.** A paged reader that seeks its cursor pays a bounded amount
//! per page, so a drain of `n` rows costs `floor + coefficient × n`. A reader
//! whose cursor has been demoted to a filter — the shape a novel spelling of the
//! same predicate can reintroduce without changing the reported plan's index
//! name — re-reads the rows ahead of its own position and costs a multiple of
//! `n²`.
//!
//! **The row count is half the bar.** A line separates the two shapes only for
//! `n` large enough, and "large enough" is arithmetic rather than a feeling: a
//! quadratic drain of `c` steps per row squared is refused exactly when
//! `c × n² > floor + per_row × n`, so the smallest coefficient a bar can see is
//! `(floor + per_row × n) / n²` — which falls roughly as `1/n`. A caller that
//! doubles its row count halves the coefficient its bar catches. This matters
//! because the shape to worry about is rarely a full re-read: a reader that
//! revisits a *fraction* of the rows ahead of it is quadratic too, with a
//! coefficient that fraction times smaller, and it is admitted by any `n` chosen
//! only against the full re-read. So a caller states its row count against the
//! revisit it means to catch — the marginal cost of one revisited row, times the
//! fraction revisited — and not against what a control happens to cost.
//!
//! **Why the numbers are not specified.** A step count is engine-version
//! sensitive: the same statement over the same rows steps a different number of
//! times under a different SQLite build. So a bar states a coefficient measured
//! against the build in the lockfile plus an absorber wide enough to survive an
//! engine bump, and its authority comes from the negative control beside it and
//! the row count it was taken at rather than from the number's tightness. A bar
//! with no failing control is a bar that says nothing, and a control that fails
//! only because it re-read everything says nothing about a reader that re-read
//! some of it.

/// **The Layer 3 mass-delete cost limit**: the steps a class or a path a
/// changeset names, which no link and no finding is held under, costs that
/// changeset's re-decision at most, read off [`norn_store::Request::read_steps`]
/// over the changeset's request.
///
/// A mass delete names a class and a path per document it removes, and most
/// name ones no link points at; what holds such a delete's cost to its own
/// size is that each of those keys costs a small constant. Two bars read it:
/// the store's re-decision suite over a bare changeset, and the host's counter
/// lane over a plan of deletes applied through the host, so the limit the
/// store holds is the one the `delete` verb is held to.
pub const STEPS_PER_EMPTY_KEY: u64 = 20;

/// A line in the row count: what a drain of `n` rows may cost.
///
/// `floor` absorbs what a drain pays once — preparing, opening the cursor, the
/// final page that comes back empty. `per_row` is the measured coefficient plus
/// its absorber.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkBar {
    pub floor: u64,
    pub per_row: u64,
}

impl WorkBar {
    /// The most a drain of `rows` rows may step.
    pub fn ceiling(&self, rows: u64) -> u64 {
        self.floor.saturating_add(self.per_row.saturating_mul(rows))
    }

    /// **The bar.** `steps` is under the line this bar draws through `rows`.
    ///
    /// The failure prints the reading, the ceiling and the per-row cost that
    /// was actually paid, because what a reader wants next is whether the
    /// coefficient drifted or the shape changed.
    pub fn assert_within(&self, subject: &str, rows: u64, steps: u64) {
        let ceiling = self.ceiling(rows);
        assert!(
            steps <= ceiling,
            "{subject}: draining {rows} rows stepped the engine {steps} times, over the {ceiling} \
             this bar allows ({} + {} per row). Paid {} steps per row. A reading a little over \
             the line is a coefficient to re-measure; a reading that grows with the square of the \
             row count is a cursor that stopped seeking and started filtering.",
            self.floor,
            self.per_row,
            crate::readings::multiple(crate::readings::per_mille(steps, rows)),
        );
    }

    /// **The negative control.** `steps` is *over* the line, which is what says
    /// the bar can fail.
    ///
    /// A work bar's whole claim is that it separates a reader that seeks from
    /// one that re-reads. Asserting that the quadratic shape really does exceed
    /// the ceiling is what makes the passing reading beside it mean something:
    /// without it, a bar wide enough to admit anything passes exactly the same
    /// way.
    pub fn assert_exceeded(&self, subject: &str, rows: u64, steps: u64) {
        let ceiling = self.ceiling(rows);
        assert!(
            steps > ceiling,
            "{subject}: the control drained {rows} rows in {steps} steps, which is inside the \
             {ceiling} this bar allows. The control exists to prove the bar can fail, so a \
             control that passes it means the bar admits the shape it was drawn to exclude — \
             widen the control's row count or narrow the bar."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::WorkBar;

    const BAR: WorkBar = WorkBar {
        floor: 100,
        per_row: 10,
    };

    #[test]
    fn work_bar_ceiling_boundary_and_quadratic_separation() {
        assert_eq!(BAR.ceiling(0), 100);
        assert_eq!(BAR.ceiling(50), 600);
        BAR.assert_within("at the line", 50, 600);
        assert!(
            std::panic::catch_unwind(|| BAR.assert_within("one past", 50, 601))
                .expect_err("past ceiling")
                .downcast_ref::<String>()
                .unwrap()
                .contains("over the 600 this bar allows")
        );
        assert!(
            std::panic::catch_unwind(|| BAR.assert_exceeded("under ceiling", 50, 600))
                .expect_err("control under ceiling")
                .downcast_ref::<String>()
                .unwrap()
                .contains("The control exists to prove the bar can fail")
        );

        let rows = 200u64;
        BAR.assert_within("linear", rows, BAR.floor + 8 * rows);
        BAR.assert_exceeded("quadratic", rows, 8 * rows * rows / 2);
        BAR.assert_exceeded("partial quadratic at 800", 800, 800 * 800 / 50);
    }
}
