//! How much of her prefill learns (MIND-PARTS.md §8c): learning is a share of serving, never a lane of its own, so
//! the share follows what it measurably costs, both ways (CLAUDE.md, "Control both ways"). The budget: learning's added
//! time stays within the serving time spent since her last learning step, so learning at most doubles the time serving
//! takes and never stalls it. A step that learns carries only its labelled rows (`step.rs`), so its time is what
//! learning added, less those rows' serving at the cycle's measured rate.
//!
//! A learning step's time is a fixed part plus a part per row: its backward reads her whole window whatever its rows.
//! The M5 12-08 22:26-23:01Z at a ~135k window: 1 row 2.0-3.1 s, 4 rows 3.5 s, 16-32 rows 4.8 s, 64 rows 6.9 s, 128
//! rows 12.8 s, so ~2,700 ms a row at one row and ~100 ms a row at 128. The pace fits that line from her own steps and
//! sizes each step as the most rows whose priced time fits what minds waiting can still bear (see `this_step`), learned
//! once the serving since the last step has paid for them: many rows at once when nobody waits, fewer or none when
//! minds wait. The doubling it replaces started at one row and
//! grew only when a step came in under budget, which a step of fixed cost never does, so 27 of her 45 commits in that
//! window learned one row each at the full fixed cost.
//!
//! Rows grow at most to twice the most measured (a price is never extrapolated past what one doubling tests), and never
//! past one ubatch (`ceiling`, `in_work.rs`).

use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::time::Duration;

/// Her newest learning steps the line is fitted to: enough to follow her window growing, few enough to drop old prices.
const PRICED: usize = 8;

pub(in super::super) struct LearnPace {
    /// The most rows one step labels: one ubatch (`in_work.rs`).
    ceiling: NonZeroU32,
    /// The serving this cycle spent since her last learning step: its rows and its milliseconds.
    served: (u64, f64),
    /// Her newest learning steps: rows labelled, milliseconds learning added.
    priced: VecDeque<(u32, f64)>,
}

/// A learning step's time as a line in its rows: fixed milliseconds, plus milliseconds a row.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Price {
    fixed_ms: f64,
    per_row_ms: f64,
}

impl Price {
    /// The most rows, up to `most`, a step of at most `ms` milliseconds learns: none when its fixed part and one row do
    /// not fit, `most` when rows cost nothing measurable.
    fn within(self, ms: f64, most: u64) -> u64 {
        let left = ms - self.fixed_ms;
        if left < self.per_row_ms.max(0.0) {
            return 0;
        }
        if self.per_row_ms <= 0.0 {
            return most;
        }
        ((left / self.per_row_ms) as u64).min(most) // as u64: a non-negative row count, saturating
    }

    /// What a step of `rows` costs, in milliseconds.
    fn at(self, rows: u32) -> f64 {
        (self.fixed_ms + self.per_row_ms * f64::from(rows)).max(self.fixed_ms)
    }
}

impl LearnPace {
    /// Nothing priced yet: her first learning step is one row, after a step served alone.
    pub(in super::super) fn within(ceiling: NonZeroU32) -> Self {
        Self { ceiling, served: (0, 0.0), priced: VecDeque::with_capacity(PRICED) }
    }

    /// Whether this prefill step learns, and how many of her newest rows, when the step may hold the Core for
    /// `allowed` (every other mind's least slack before her wait bound; `None` when nobody else waits): `None` while the
    /// serving since her last learning step has not paid for the step, or while its own time does not fit `allowed`.
    ///
    /// Elastic both ways (Joel 12-09, "elastic or Goldilocks"): a step's rows a second rise with its rows, its fixed
    /// part paid once, but a step holds the Core while it runs, so its size is the most rows whose priced time fits
    /// what the minds waiting can still bear. Minds waiting shrink the step (or it waits, serving on, when even its
    /// fixed part does not fit); nobody waiting grows it back. Sized from the lane's token count instead, a mind whose
    /// serving was small tail steps priced a row of serving at its step overhead and allowed a 12.2 s learning step
    /// while another mind had waited past her bound (the M5 12-09 02:35Z: 20.4 s wait, 15.9 s of it learning).
    pub(in super::super) fn this_step(&mut self, allowed: Option<Duration>) -> Option<NonZeroU32> {
        // a step that learns is priced against what serving costs, so nothing learns before a step served alone (the
        // M5 07:33Z: every step learned from the first, the cost never measured: 1,024 rows with one labelled took 19-23 s)
        if self.served.0 == 0 {
            return None;
        }
        let Some(price) = self.price() else { return Some(NonZeroU32::MIN) }; // the first step prices one row
        let allowed_ms = match allowed {
            Some(allowed) => allowed.as_secs_f64() * 1e3,
            None => f64::INFINITY, // no wait bound on this step: the price alone limits it
        };
        // never priced past twice the most measured (at least one row): the line is trusted only one doubling beyond
        // what tested it
        let widest = self.priced.iter().map(|&(rows, _)| rows).fold(1, u32::max);
        let priced = price.within(allowed_ms, u64::from(widest) * 2);
        // her ceiling bounds it; a price past every u32 is past her ceiling too
        let rows = match u32::try_from(priced) {
            Ok(rows) => rows.min(self.ceiling.get()),
            Err(_) => self.ceiling.get(),
        };
        let rows = NonZeroU32::new(rows)?;
        // learned once the serving spent has paid for it: learning adds at most the serving time it follows
        (self.served.1 >= price.at(rows.get())).then_some(rows)
    }

    /// A prefill step that learned nothing: `rows` served in `took`, counted into the cycle.
    pub(in super::super) fn served(&mut self, rows: u32, took: Duration) {
        self.served = (self.served.0 + u64::from(rows), self.served.1 + took.as_secs_f64() * 1e3);
    }

    /// A step of `rows`, `labelled` of them learning, in `took`: what learning added is priced, and the next cycle
    /// starts. Returns what learning added: the lane charges it to learning.
    pub(in super::super) fn learned(&mut self, rows: u32, labelled: u32, took: Duration) -> Duration {
        let (served_rows, cycle_ms) = std::mem::replace(&mut self.served, (0, 0.0));
        if served_rows == 0 {
            return took; // nothing served to set it against: all of it is learning's (this_step never learns before a served step)
        }
        let added_ms = (took.as_secs_f64() * 1e3 - f64::from(rows) * cycle_ms / served_rows as f64).max(0.0); // as f64: a row count, exact to 2^53
        if self.priced.len() == PRICED {
            self.priced.pop_front();
        }
        self.priced.push_back((labelled.max(1), added_ms));
        let price = self.price();
        continuum_base::probe!(class = "learning.pace", rows, labelled, added_ms, cycle_ms,
            fixed_ms = price.map(|price| price.fixed_ms), per_row_ms = price.map(|price| price.per_row_ms),
            "a learning step's added time against its cycle's serving cost, and the line its rows are priced on");
        Duration::from_secs_f64((added_ms / 1e3).min(took.as_secs_f64()))
    }

    /// The line through her newest learning steps (least squares). One row count measured prices every row as it did:
    /// all of the time per row, the dearer reading, until a second row count separates the fixed part.
    fn price(&self) -> Option<Price> {
        let n = self.priced.len() as f64; // as f64: at most PRICED
        if self.priced.is_empty() {
            return None;
        }
        let mean_rows = self.priced.iter().map(|&(rows, _)| f64::from(rows)).sum::<f64>() / n;
        let mean_ms = self.priced.iter().map(|&(_, ms)| ms).sum::<f64>() / n;
        let spread = self.priced.iter().map(|&(rows, _)| (f64::from(rows) - mean_rows).powi(2)).sum::<f64>();
        if spread == 0.0 {
            return Some(Price { fixed_ms: 0.0, per_row_ms: mean_ms / mean_rows });
        }
        let per_row_ms = self.priced.iter().map(|&(rows, ms)| (f64::from(rows) - mean_rows) * (ms - mean_ms)).sum::<f64>() / spread;
        Some(Price { fixed_ms: (mean_ms - per_row_ms * mean_rows).max(0.0), per_row_ms })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One serving chunk: its rows and how long it held the Core.
    #[derive(Clone, Copy)]
    struct Chunk {
        rows: u32,
        ms: u64,
    }

    /// Serve `chunk`s until a step learns, then learn it at `cost(labelled)` ms: the rows learned.
    fn cycle(pace: &mut LearnPace, chunk: Chunk, cost: impl Fn(u32) -> u64) -> u32 {
        cycle_allowed(pace, chunk, None, cost)
    }

    /// As `cycle`, with a step allowed to hold the Core for `allowed`.
    fn cycle_allowed(pace: &mut LearnPace, chunk: Chunk, allowed: Option<Duration>, cost: impl Fn(u32) -> u64) -> u32 {
        loop {
            match pace.this_step(allowed) {
                Some(newest) => {
                    pace.learned(newest.get(), newest.get(), Duration::from_millis(cost(newest.get())));
                    return newest.get();
                }
                None => pace.served(chunk.rows, Duration::from_millis(chunk.ms)),
            }
        }
    }

    /// The M5's measured line, 12-08 22:26-23:01Z at a ~135k window: 2.7 s fixed, 80 ms a row.
    fn m5(rows: u32) -> u64 {
        2_700 + 80 * u64::from(rows)
    }

    // what this catches (the M5 07:33Z): learning from the first step, so serving's cost is never measured
    #[test]
    fn nothing_learns_before_a_step_served_alone() {
        let mut pace = LearnPace::within(NonZeroU32::MAX);
        assert_eq!(pace.this_step(None), None, "the first step serves");
        pace.served(1024, Duration::from_millis(5_000));
        assert_eq!(pace.this_step(None), NonZeroU32::new(1), "then one row learns, to price a step");
    }

    // what this catches (the M5 12-08 22:26-23:01Z, 27 of 45 commits one row at ~2.7 s each): a step of fixed cost
    // learning one row at a time. Priced on the measured line, each step learns many rows, and every step stays within
    // the serving spent since the last one.
    #[test]
    fn a_step_of_fixed_cost_learns_many_rows_once_its_serving_pays_for_them() {
        let mut pace = LearnPace::within(NonZeroU32::new(512).expect("test: nonzero"));
        let learned: Vec<u32> = (0..10).map(|_| cycle(&mut pace, Chunk { rows: 512, ms: 1_000 }, m5)).collect();
        assert!(learned[6..].iter().all(|&rows| rows >= 64), "priced, a step learns many rows: {learned:?}");
        let price = pace.price().expect("test: priced");
        assert!((price.fixed_ms - 2_700.0).abs() < 300.0 && (price.per_row_ms - 80.0).abs() < 10.0, "the line is found: {price:?}");
        // every learning step's time is within what serving spent before it
        let mut pace = LearnPace::within(NonZeroU32::new(512).expect("test: nonzero"));
        for _ in 0..10 {
            let mut spent = 0;
            loop {
                match pace.this_step(None) {
                    Some(newest) => {
                        // what learning added: the step less its rows' own serving at the chunks' rate (1,000 ms a 512 rows)
                        let added = m5(newest.get()) - u64::from(newest.get()) * 1_000 / 512;
                        assert!(added <= spent.max(m5(1)), "{newest} rows added {added} ms over {spent} ms served");
                        pace.learned(newest.get(), newest.get(), Duration::from_millis(m5(newest.get())));
                        break;
                    }
                    None => {
                        pace.served(512, Duration::from_millis(1_000));
                        spent += 1_000;
                    }
                }
            }
        }
    }

    // what this catches: a step learning before its serving has paid for it. Short chunks against a 60 s step serve
    // on until the cycle has spent a minute, then learn; never a one-row step at a cost no serving paid for.
    #[test]
    fn a_cycle_that_cannot_pay_for_a_step_serves_on() {
        let mut pace = LearnPace::within(NonZeroU32::MAX);
        cycle(&mut pace, Chunk { rows: 4, ms: 20 }, |_| 60_000);
        let mut served = 0;
        while pace.this_step(None).is_none() {
            pace.served(4, Duration::from_millis(20));
            served += 20;
        }
        assert!(served >= 60_000, "learned after only {served} ms of serving");
    }

    // what this catches: a price extrapolated past what was measured, or a step labelling more than one ubatch
    #[test]
    fn rows_grow_by_at_most_a_doubling_and_never_past_the_ceiling() {
        let mut pace = LearnPace::within(NonZeroU32::new(64).expect("test: nonzero"));
        let learned: Vec<u32> = (0..10).map(|_| cycle(&mut pace, Chunk { rows: 512, ms: 60_000 }, |_| 1)).collect();
        assert!(learned.windows(2).all(|pair| pair[1] <= pair[0] * 2), "at most a doubling a step: {learned:?}");
        assert_eq!(learned.last(), Some(&64), "up to one ubatch and no further: {learned:?}");
    }

    // what this catches (Joel 12-09, "elastic or Goldilocks"): a step size that only ratchets up. Minds waiting shrink
    // what the lane allows a step, and the learning step shrinks with it; nobody waiting grows it back.
    #[test]
    fn a_step_shrinks_while_minds_wait_and_grows_back() {
        let mut pace = LearnPace::within(NonZeroU32::new(512).expect("test: nonzero"));
        let idle: Vec<u32> = (0..10).map(|_| cycle(&mut pace, Chunk { rows: 512, ms: 1_000 }, m5)).collect();
        let roomy = *idle.last().expect("test: steps");
        // a waiting mind with 4 s of slack left: room for ~16 rows at 2.7 s + 80 ms a row
        let waited = cycle_allowed(&mut pace, Chunk { rows: 512, ms: 1_000 }, Some(Duration::from_secs(4)), m5);
        assert!(waited < roomy && (1..=20).contains(&waited), "{waited} rows while a mind waits, {roomy} idle");
        // a lane that allows less than the fixed part: she serves, and learns nothing that step
        for _ in 0..100 {
            assert_eq!(pace.this_step(Some(Duration::from_millis(900))), None, "a step whose fixed part does not fit waits");
            pace.served(512, Duration::from_millis(1_000));
        }
        assert_eq!(cycle(&mut pace, Chunk { rows: 512, ms: 1_000 }, m5), roomy, "nobody waiting: the step grows back");
    }
}
