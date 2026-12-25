//! What the run's account saw the engine do over the health window (OBSERVABILITY-AS-SUBSTRATE.md, "A run's account"):
//! the minds it served, the turns still running at the window's end, and where the Core's time went. The hour's verdict
//! reads this beside the ledger's counters, so an hour without tool acts is named by the engine's own evidence, and an
//! hour whose evidence is missing is never read as a measured idle one.

use crate::account::{Gap, WindowRead};

/// The engine over the window, as the account holds it: what it saw, and what it could not see. What it saw counts even
/// in a partial window (a served mind is served); only a measured idle needs the whole window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineHour {
    pub seen: EngineSeen,
    /// Why the window's evidence is not whole; `None` when the account holds all of it.
    pub missing: Option<Unobserved>,
}

/// Why the window's engine evidence is not whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unobserved {
    /// No engine served lanes in the window.
    NoEngine,
    /// The window held no time, so the account was not read.
    NoWindow,
    /// The account misses part of the window: no record at all, records only from later than its start, or records lost.
    Gaps(usize),
}

/// What the engine did in the window, from the records the account holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineSeen {
    /// Distinct minds with a turn running at some moment of the window: the minds served, never inferred from a count of
    /// generations.
    pub minds_served: u64,
    /// Turns still running at the window's end: a long prefill with no completion yet is work, not idleness.
    pub running_at_end: u64,
    /// The Core's time on decode, prefill, switching and resuming.
    pub serving_ms: u64,
    /// The Core's time on learning jobs: learning on the engine, not a review step.
    pub learn_ms: u64,
}

impl EngineHour {
    /// The engine's part of the window from its account read. `lanes` is the most the node served in the window; none
    /// means no engine served, so nothing it did not say can be read as idle.
    pub fn of(read: &WindowRead, lanes: u64) -> Self {
        let account = &read.account;
        let core = &account.core;
        let seen = EngineSeen {
            minds_served: account.roster.len() as u64,
            running_at_end: account.unfinished_at_end as u64,
            serving_ms: core.decode_ms + core.prefill_ms + core.switch_ms + core.resume_ms,
            learn_ms: core.learn_ms,
        };
        // the health window ends now, so an open end is not a gap: what has not happened yet is not missing
        let gaps = read.coverage.gaps.iter().filter(|gap| !matches!(gap, Gap::Open(_))).count();
        let missing = match (lanes, gaps) {
            (0, _) => Some(Unobserved::NoEngine),
            (_, 0) => None,
            (_, gaps) => Some(Unobserved::Gaps(gaps)),
        };
        Self { seen, missing }
    }

    /// No account read: the window held no time, so nothing in it is measured.
    pub const UNREAD: Self = Self { seen: EngineSeen { minds_served: 0, running_at_end: 0, serving_ms: 0, learn_ms: 0 }, missing: Some(Unobserved::NoWindow) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{of, Coverage, Record, Window};
    use continuum_engine::inference::engine_time::EngineTime;
    use std::time::Duration;

    fn read(records: &[Record<u32>], gaps: Vec<Gap>) -> WindowRead {
        let window = Window { from: 0, to: 3_600_000 };
        WindowRead { account: of(records, window, 3_600_000), coverage: Coverage { gaps }, segments: Vec::new() }
    }

    // what this catches: the engine evidence the hour's verdict reads, from the account and nothing else. A turn still
    // running at the end (a long prefill) and learning time are seen; the served minds are the account's distinct roster;
    // an open end is not missing, an earlier start or no engine is.
    #[test]
    fn the_engine_hour_is_the_accounts_read_with_what_it_misses() {
        let mind = uuid::Uuid::now_v7();
        let time = EngineTime { from_ms: 0, to_ms: 3_000_000, prefill: Duration::from_secs(1_800), learn: Duration::from_secs(600), ..EngineTime::default() };
        let records = [Record::Began { at: 1_000, turn: 1, persona: mind }, Record::CoreTime { at: 3_000_000, time }];
        let whole = EngineHour::of(&read(&records, vec![Gap::Open(3_600_000)]), 1);
        assert_eq!(whole.missing, None, "the window ends now: an open end is not a gap");
        assert_eq!(whole.seen.minds_served, 1);
        assert_eq!(whole.seen.running_at_end, 1, "a turn with no completion yet is running, not idle");
        assert!(whole.seen.learn_ms > 0 && whole.seen.serving_ms > 0, "{:?}", whole.seen);
        let late = EngineHour::of(&read(&records, vec![Gap::Before(1_000_000)]), 1);
        assert_eq!(late.missing, Some(Unobserved::Gaps(1)));
        assert_eq!(late.seen, whole.seen, "what a partial window saw still counts");
        assert_eq!(EngineHour::of(&read(&[], Vec::new()), 0).missing, Some(Unobserved::NoEngine));
    }
}
