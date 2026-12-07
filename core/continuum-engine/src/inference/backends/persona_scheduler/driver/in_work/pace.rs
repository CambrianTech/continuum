//! How much of her prefill learns (MIND-PARTS.md §8c): learning is a share of serving, never a lane of its own, so
//! the share follows what it measurably costs, both ways (CLAUDE.md, "Control both ways"). Two levers, one duty cycle:
//! her newest `newest` rows learn on one prefill step in `every`. Within budget, the cycle tightens first (`every`
//! halves), then more rows learn (`newest` doubles); over it, fewer rows learn first, then the cycle widens. The budget:
//! learning's added time over a cycle stays within what that cycle's rows cost to serve, so learning at most doubles
//! the time serving takes and never stalls it. Serving's cost is measured on her ordinary prefill steps here.
//!
//! Why the cycle (the M5, 2026-11-30 13:06Z, 0c4138c041): with one row the floor and no cycle, a step of one prefill row
//! and one labelled row took 700 ms over its 4.3 ms of serving, every step, and the node made no act for an hour.

use std::num::NonZeroU32;
use std::time::Duration;

pub(in super::super) struct LearnPace {
    /// Her newest rows that learn in a step that learns.
    newest: NonZeroU32,
    /// The most rows a step of hers may label without growing the compute the engine holds (`in_work.rs`).
    ceiling: NonZeroU32,
    /// One prefill step in this many learns.
    every: NonZeroU32,
    /// Prefill steps since the last that learned.
    since: u32,
    /// What one prefill row costs to serve here, from the steps that learned nothing: `None` before the first.
    serve_ms_per_row: Option<f64>,
}

impl LearnPace {
    /// One row on every prefill step to start, never past `ceiling`.
    pub(in super::super) fn within(ceiling: NonZeroU32) -> Self {
        Self { newest: NonZeroU32::MIN, ceiling, every: NonZeroU32::MIN, since: 0, serve_ms_per_row: None }
    }

    /// Whether this prefill step learns, and how many of her newest rows: `None` on the steps the cycle skips.
    pub(in super::super) fn this_step(&mut self) -> Option<NonZeroU32> {
        // a step that learns is priced against what serving costs, so nothing learns before a step served alone (the
        // M5 07:33Z: every step learned from the first, the cost never measured, the cycle never widened: 1,024 rows
        // with one labelled took 19-23 s)
        self.serve_ms_per_row?;
        self.since = self.since.saturating_add(1);
        if self.since < self.every.get() {
            return None;
        }
        self.since = 0;
        Some(self.newest)
    }

    /// A prefill step that learned nothing: `rows` served in `took`.
    pub(in super::super) fn served(&mut self, rows: u32, took: Duration) {
        let Some(per_row) = per_row(rows, took) else { return };
        self.serve_ms_per_row = Some(match self.serve_ms_per_row {
            // the recent half and the history half: one slow step moves it, never sets it
            Some(known) => (known + per_row) / 2.0,
            None => per_row,
        });
    }

    /// A prefill step of `rows` whose newest `labelled` learned, in `took`: what learning added, against what the
    /// cycle's rows cost to serve, moves the share.
    pub(in super::super) fn learned(&mut self, rows: u32, labelled: u32, took: Duration) {
        let serve_ms_per_row = match self.serve_ms_per_row {
            Some(measured) => measured,
            None => return, // nothing served yet to set it against: the share holds
        };
        let added_ms = took.as_secs_f64() * 1e3 - f64::from(rows) * serve_ms_per_row;
        let cycle_ms = f64::from(self.every.get()) * f64::from(rows) * serve_ms_per_row;
        if added_ms <= cycle_ms {
            // within budget: tighten the cycle first, then more rows
            match NonZeroU32::new(self.every.get() / 2) {
                Some(every) if self.every.get() > 1 => self.every = every,
                _ => {
                    let doubled = self.newest.get().saturating_mul(2);
                    let ceiling = doubled.min(rows).min(self.ceiling.get());
                    if let Some(more) = NonZeroU32::new(ceiling) {
                        self.newest = more; // a step of no rows (ceiling 0) leaves the share as it is
                    }
                }
            }
        } else {
            // over budget: fewer rows first, then a wider cycle
            match NonZeroU32::new(self.newest.get() / 2) {
                Some(newest) => self.newest = newest,
                None => self.every = self.every.saturating_mul(NonZeroU32::MIN.saturating_add(1)),
            }
        }
        continuum_base::probe!(class = "learning.pace", rows, labelled, added_ms, cycle_ms, newest = self.newest.get(), every = self.every.get(),
            "a learning step's added time against its cycle's serving cost, and the share that follows");
    }
}

/// Milliseconds per row of a step: `None` for a step of no rows.
fn per_row(rows: u32, took: Duration) -> Option<f64> {
    match rows {
        0 => None,
        rows => Some(took.as_secs_f64() * 1e3 / f64::from(rows)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (the M5 13:06Z): a floor of one row learning every step, so a row that costs far more than its
    // serving stalls her prefill; and a share that only ever shrinks (control both ways)
    #[test]
    fn a_row_over_budget_widens_the_cycle_and_a_cheap_one_tightens_it_then_adds_rows() {
        let mut pace = LearnPace::within(NonZeroU32::MAX);
        pace.served(1, Duration::from_micros(4_300)); // 4.3 ms a row
        for _ in 0..8 {
            pace.learned(1, 1, Duration::from_millis(704)); // 700 ms added for one row
        }
        assert_eq!(pace.newest.get(), 1);
        assert_eq!(pace.every.get(), 256, "the cycle widens until learning stays within serving");
        let learning = (0..256).filter(|_| pace.this_step().is_some()).count();
        assert_eq!(learning, 1, "one prefill step in the cycle learns");
        pace.learned(1, 1, Duration::from_millis(5)); // cheap now
        assert_eq!(pace.every.get(), 128, "within budget the cycle tightens first");
    }

    // what this catches (the M5 07:33Z): learning from the first step, so serving's cost is never measured and the
    // cycle never widens however slow learning is
    #[test]
    fn nothing_learns_before_a_step_served_alone() {
        let mut pace = LearnPace::within(NonZeroU32::MAX);
        assert_eq!(pace.this_step(), None, "the first step serves, measuring what serving costs");
        pace.served(1024, Duration::from_millis(5_000));
        assert!(pace.this_step().is_some(), "then a step learns");
        pace.learned(1024, 1, Duration::from_millis(20_000)); // 15 s added against a 5 s cycle
        assert_eq!(pace.every.get(), 2, "over budget at one row: the cycle widens");
    }

    // what this catches: rows added past what the engine's held compute fits, so a cheap step grows the arena serving
    // holds (the bound priced when her shadow was grown, `in_work.rs`)
    #[test]
    fn rows_never_grow_past_the_ceiling() {
        let ceiling = NonZeroU32::MIN.saturating_add(3); // four rows
        let mut pace = LearnPace::within(ceiling);
        pace.served(512, Duration::from_millis(512));
        for _ in 0..16 {
            pace.learned(512, pace.newest.get(), Duration::from_millis(513)); // always within budget
        }
        assert_eq!(pace.newest, ceiling, "rows double only up to the ceiling");
    }
}
