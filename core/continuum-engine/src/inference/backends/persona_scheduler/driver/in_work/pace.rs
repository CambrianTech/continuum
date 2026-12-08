//! How much of her prefill learns (MIND-PARTS.md §8c): learning is a share of serving, never a lane of its own, so
//! the share follows what it measurably costs, both ways (CLAUDE.md, "Control both ways"). Two levers, one duty cycle:
//! her newest `newest` rows learn on one prefill step in `every`. A learning step's time is mostly fixed (its backward
//! reads her whole window whatever its rows: the M5 12-08 13:05Z, one row 2.9-3.0 s on 188k tokens), so rows are never
//! cut to save time, only added: within budget more rows learn first (`newest` doubles, up to one ubatch), then the cycle
//! tightens (`every` halves); over it, the cycle widens and every step that learns keeps its rows. The budget:
//! learning's added time stays within the serving time the cycle actually spent since her last learning step, so
//! learning at most doubles the time serving takes and never stalls it. A step that learns carries only its labelled
//! rows (`step.rs`), so its time is what learning added, less those rows' serving at the cycle's measured rate.
//!
//! Why the cycle (the M5, 2026-11-30 13:06Z, 0c4138c041): with one row the floor and no cycle, a step of one prefill row
//! and one labelled row took 700 ms over its 4.3 ms of serving, every step, and the node made no act for an hour.

use std::num::NonZeroU32;
use std::time::Duration;

pub(in super::super) struct LearnPace {
    /// Her newest rows that learn in a step that learns.
    newest: NonZeroU32,
    /// The most rows one step labels: one ubatch (`in_work.rs`).
    ceiling: NonZeroU32,
    /// One prefill step in this many learns.
    every: NonZeroU32,
    /// Prefill steps since the last that learned.
    since: u32,
    /// The serving this cycle spent since her last learning step: its rows and its milliseconds.
    served: (u64, f64),
}

impl LearnPace {
    /// One row on every prefill step to start, never past `ceiling`.
    pub(in super::super) fn within(ceiling: NonZeroU32) -> Self {
        Self { newest: NonZeroU32::MIN, ceiling, every: NonZeroU32::MIN, since: 0, served: (0, 0.0) }
    }

    /// Whether this prefill step learns, and how many of her newest rows: `None` on the steps the cycle skips.
    pub(in super::super) fn this_step(&mut self) -> Option<NonZeroU32> {
        // a step that learns is priced against what serving costs, so nothing learns before a step served alone (the
        // M5 07:33Z: every step learned from the first, the cost never measured, the cycle never widened: 1,024 rows
        // with one labelled took 19-23 s)
        if self.served.0 == 0 {
            return None;
        }
        self.since = self.since.saturating_add(1);
        if self.since < self.every.get() {
            return None;
        }
        self.since = 0;
        Some(self.newest)
    }

    /// A prefill step that learned nothing: `rows` served in `took`, counted into the cycle.
    pub(in super::super) fn served(&mut self, rows: u32, took: Duration) {
        self.served = (self.served.0 + u64::from(rows), self.served.1 + took.as_secs_f64() * 1e3);
    }

    /// A step of `rows`, `labelled` of them learning, in `took`: what learning added, against the serving the cycle
    /// spent, moves the share, and the next cycle starts. Returns what learning added: the lane charges it to learning.
    pub(in super::super) fn learned(&mut self, rows: u32, labelled: u32, took: Duration) -> Duration {
        let (served_rows, cycle_ms) = std::mem::replace(&mut self.served, (0, 0.0));
        if served_rows == 0 {
            return took; // nothing served to set it against: all of it is learning's (this_step never learns before a served step)
        }
        let added_ms = took.as_secs_f64() * 1e3 - f64::from(rows) * cycle_ms / served_rows as f64; // as f64: a row count, exact to 2^53
        if added_ms <= cycle_ms {
            // within budget: more rows first, then a tighter cycle
            if self.newest < self.ceiling {
                self.newest = self.newest.saturating_mul(NonZeroU32::MIN.saturating_add(1)).min(self.ceiling);
            } else if let Some(every) = NonZeroU32::new(self.every.get() / 2) {
                self.every = every;
            }
        } else {
            // over budget: a wider cycle; a step that learns keeps its rows, since cutting them saves almost none of its time
            self.every = self.every.saturating_mul(NonZeroU32::MIN.saturating_add(1));
        }
        continuum_base::probe!(class = "learning.pace", rows, labelled, added_ms, cycle_ms, newest = self.newest.get(), every = self.every.get(),
            "a learning step's added time against its cycle's serving cost, and the share that follows");
        Duration::from_secs_f64((added_ms / 1e3).clamp(0.0, took.as_secs_f64()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One cycle: `every` steps of `rows` serving `ms` each, then the learning step taking `learn_ms`.
    fn cycle(pace: &mut LearnPace, rows: u32, ms: u64, learn_ms: u64) {
        loop {
            match pace.this_step() {
                Some(newest) => {
                    pace.learned(newest.get(), newest.get(), Duration::from_millis(learn_ms));
                    return;
                }
                None => pace.served(rows, Duration::from_millis(ms)),
            }
        }
    }

    // what this catches (the M5 07:33Z): learning from the first step, so serving's cost is never measured and the
    // cycle never widens however slow learning is
    #[test]
    fn nothing_learns_before_a_step_served_alone() {
        let mut pace = LearnPace::within(NonZeroU32::MAX);
        assert_eq!(pace.this_step(), None, "the first step serves");
        pace.served(1024, Duration::from_millis(5_000));
        assert!(pace.this_step().is_some(), "then a step learns");
    }

    // what this catches (the M5 07:58Z, 668faa5ab7): a cycle priced as `every` x the learning step's own rows, a few
    // milliseconds for one row, so the cycle widened without end; and a share that only shrinks (control both ways)
    #[test]
    fn the_cycle_is_the_serving_it_spent_and_moves_both_ways() {
        let mut pace = LearnPace::within(NonZeroU32::MAX);
        // 1,024-row chunks at 6 s; one labelled row costs 1.3 s: within one chunk's serving, so learning tightens
        for _ in 0..4 {
            cycle(&mut pace, 1024, 6_000, 1_300);
        }
        assert_eq!(pace.every.get(), 1, "learning within the serving spent keeps the tightest cycle");
        let rows = pace.newest;
        assert!(rows.get() > 1, "and learns more rows");
        // short steps of 4 rows at 20 ms (5 ms a row): a learning step of 60 s is far over what its rows serve in, so the
        // cycle widens and the rows stay
        for _ in 0..12 {
            cycle(&mut pace, 4, 20, 60_000);
        }
        assert_eq!(pace.newest, rows, "over budget: a step that learns keeps its rows (the M5 12-08: one row cost 3 s, as many did)");
        assert!(pace.every.get() >= 32, "a wider cycle, until learning stays within the serving it spent");
    }

    // what this catches: a step labelling more than one ubatch, the most one engine step decodes
    #[test]
    fn rows_never_grow_past_the_ceiling() {
        let ceiling = NonZeroU32::MIN.saturating_add(3); // four rows
        let mut pace = LearnPace::within(ceiling);
        for _ in 0..16 {
            cycle(&mut pace, 512, 512, 1); // always within budget
        }
        assert_eq!(pace.newest, ceiling, "rows double only up to one ubatch");
    }
}
