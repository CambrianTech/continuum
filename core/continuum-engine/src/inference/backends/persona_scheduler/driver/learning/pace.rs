//! How many of her newest prefill rows ride labelled in a step (MIND-PARTS.md §8c): learning is a share of the
//! step, never a lane of its own, so the share follows what it measurably costs. It starts at one row and moves both
//! ways (CLAUDE.md, "Control both ways"): it doubles while a learning step's added time stays within what its
//! labelled rows cost to serve, and halves when it does not. The serving cost is measured on her ordinary prefill
//! steps on this engine, never configured.

use std::num::NonZeroU32;
use std::time::Duration;

pub(in super::super) struct LearnPace {
    /// Her newest rows that learn in the next step.
    newest: NonZeroU32,
    /// What one prefill row costs to serve here, from the steps that learned nothing: `None` before the first.
    serve_ms_per_row: Option<f64>,
}

impl Default for LearnPace {
    fn default() -> Self {
        Self { newest: NonZeroU32::MIN, serve_ms_per_row: None }
    }
}

impl LearnPace {
    pub(in super::super) fn newest(&self) -> NonZeroU32 {
        self.newest
    }

    /// A prefill step that learned nothing: `rows` served in `took`.
    pub(in super::super) fn served(&mut self, rows: usize, took: Duration) {
        let Some(per_row) = per_row(rows, took) else { return };
        self.serve_ms_per_row = Some(match self.serve_ms_per_row {
            // the recent half and the history half: one slow step moves it, never sets it
            Some(known) => (known + per_row) / 2.0,
            None => per_row,
        });
    }

    /// A prefill step of `rows` whose newest `labelled` learned, in `took`: what learning added, against what those
    /// rows cost to serve, moves the share.
    pub(in super::super) fn learned(&mut self, rows: usize, labelled: u32, took: Duration) {
        let serve_ms_per_row = match self.serve_ms_per_row {
            Some(measured) => measured,
            None => return, // nothing served yet to set it against: the share holds
        };
        let added_ms = took.as_secs_f64() * 1e3 - rows as f64 * serve_ms_per_row;
        let rows_ms = f64::from(labelled) * serve_ms_per_row;
        let next = if added_ms <= rows_ms {
            // within budget: double, up to every row the step held
            let doubled = self.newest.get().saturating_mul(2);
            match u32::try_from(rows) {
                Ok(rows) => doubled.min(rows),
                Err(_) => doubled, // more rows than a u32 counts: none of them bounds it
            }
        } else {
            self.newest.get() / 2
        };
        self.newest = match NonZeroU32::new(next) {
            Some(newest) => newest,
            None => NonZeroU32::MIN, // one row always learns: the share is how much, never whether
        };
        continuum_base::probe!(class = "learning.pace", rows = rows as u64, labelled, added_ms, rows_ms, newest = self.newest.get(),
            "a learning step's added time against its labelled rows' serving cost, and the next step's share");
    }
}

/// Milliseconds per row of a step: `None` for a step of no rows.
fn per_row(rows: usize, took: Duration) -> Option<f64> {
    match rows {
        0 => None,
        rows => Some(took.as_secs_f64() * 1e3 / rows as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a share that only ever shrinks (control both ways), or one that moves before anything was
    // served to measure it against
    #[test]
    fn the_share_doubles_within_budget_halves_over_it_and_holds_unmeasured() {
        let mut pace = LearnPace::default();
        pace.learned(100, 1, Duration::from_millis(500));
        assert_eq!(pace.newest().get(), 1, "nothing served yet: the share holds");
        pace.served(100, Duration::from_millis(100)); // 1 ms a row
        pace.learned(100, 1, Duration::from_micros(100_500)); // 0.5 ms added for one row
        assert_eq!(pace.newest().get(), 2);
        pace.learned(100, 2, Duration::from_millis(110)); // 10 ms added for two rows
        assert_eq!(pace.newest().get(), 1);
        pace.learned(100, 1, Duration::from_millis(110));
        assert_eq!(pace.newest().get(), 1, "one row always learns");
    }
}
