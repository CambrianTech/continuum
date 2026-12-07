//! How much of her prefill learns (MIND-PARTS.md §8c): learning is a share of serving, never a lane of its own, so
//! the share follows what it measurably costs, both ways (CLAUDE.md, "Control both ways"). Two levers, one duty cycle:
//! her newest `newest` rows learn on one prefill step in `every`. Within budget, the cycle tightens first (`every`
//! halves), then more rows learn (`newest` doubles); over it, fewer rows learn first, then the cycle widens. The budget:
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
    /// The most rows a step of hers may label without growing the compute the engine holds (`in_work.rs`).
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
    /// spent, moves the share, and the next cycle starts.
    pub(in super::super) fn learned(&mut self, rows: u32, labelled: u32, took: Duration) {
        let (served_rows, cycle_ms) = std::mem::replace(&mut self.served, (0, 0.0));
        if served_rows == 0 {
            return; // nothing served to set it against: the share holds (this_step never learns before a served step)
        }
        let added_ms = took.as_secs_f64() * 1e3 - f64::from(rows) * cycle_ms / served_rows as f64; // as f64: a row count, exact to 2^53
        if added_ms <= cycle_ms {
            // within budget: tighten the cycle first, then more rows
            match NonZeroU32::new(self.every.get() / 2) {
                Some(every) if self.every.get() > 1 => self.every = every,
                _ => {
                    let doubled = self.newest.get().saturating_mul(2);
                    let ceiling = doubled.min(self.ceiling.get());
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
        assert!(pace.newest.get() > 1, "and then learns more rows");
        // short steps of 4 rows at 20 ms: 1.3 s of learning is far over, so rows halve, then the cycle widens
        for _ in 0..12 {
            cycle(&mut pace, 4, 20, 1_300);
        }
        assert_eq!(pace.newest.get(), 1, "over budget: fewer rows first");
        assert!(pace.every.get() >= 32, "then a wider cycle, until learning stays within the serving it spent");
    }

    // what this catches: rows added past what the engine's held compute fits, so a cheap step grows the arena serving
    // holds (the bound priced when her shadow was grown, `in_work.rs`)
    #[test]
    fn rows_never_grow_past_the_ceiling() {
        let ceiling = NonZeroU32::MIN.saturating_add(3); // four rows
        let mut pace = LearnPace::within(ceiling);
        for _ in 0..16 {
            cycle(&mut pace, 512, 512, 1); // always within budget
        }
        assert_eq!(pace.newest, ceiling, "rows double only up to the ceiling");
    }
}
