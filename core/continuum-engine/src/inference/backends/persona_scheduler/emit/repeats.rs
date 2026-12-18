//! Whether an answer is repeating itself: for every period up to its span, how many of the latest
//! tokens equal the token one period before them. It reports repeats as they double, and names the
//! one an answer has become ([`Repeats::runaway`]), which Emit halts. Its probes are the
//! receipt that stop was designed from (the M5, 2026-12-03: Benchy and Aiko each
//! held one generation for hours under a cap of the whole free window, ~227k tokens, and no token
//! of it was visible; Codex asked for the captured period, beside legitimately repetitive code,
//! before any stop).
//!
//! Each token costs one comparison per period (`span` of them) against a ring of the last `span`
//! tokens, on Emit's worker, never the engine thread. A run is reported when it reaches 2, 4, 8, ...
//! periods past its first copy (3, 5, 9, ... copies), at its smallest period only, so a loop of
//! hours is a handful of lines.

/// A repeat: `run` consecutive tokens each equal to the token `period` before it. Copies of the
/// cycle so far: `run / period + 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cycle {
    pub(super) period: u32,
    pub(super) run: u32,
}

impl Cycle {
    pub(super) fn copies(&self) -> u32 {
        self.run / self.period + 1
    }
}

/// One answer's repeats, over periods `1..=span`.
pub(super) struct Repeats {
    /// The last `span` tokens; `seen % span` is where the next goes.
    ring: Box<[i32]>,
    seen: usize,
    /// `run[p - 1]`: how many of the latest tokens equal the token `p` before each.
    run: Box<[u32]>,
    /// The answer's longest repeat of at least two copies, at its smallest period.
    longest: Option<Cycle>,
    /// The period whose text was last shown: a period's first report shows its cycle, later ones
    /// only its numbers.
    shown: Option<u32>,
    /// The longest repeat still running at the latest token, at its smallest period.
    live: Option<Cycle>,
}

impl Repeats {
    /// Watching periods up to `span` tokens (at least one).
    pub(super) fn new(span: usize) -> Self {
        let span = span.max(1);
        Self { ring: vec![0; span].into_boxed_slice(), seen: 0, run: vec![0; span].into_boxed_slice(), longest: None, shown: None, live: None }
    }

    /// Take the next token; a repeat that just doubled, if one did.
    pub(super) fn push(&mut self, token: i32) -> Option<Cycle> {
        let span = self.ring.len();
        let mut doubled = None;
        self.live = None;
        for period in 1..=span.min(self.seen) {
            let earlier = self.ring[(self.seen - period) % span];
            if earlier != token {
                self.run[period - 1] = 0;
                continue;
            }
            self.run[period - 1] = self.run[period - 1].saturating_add(1);
            let cycle = Cycle { period: period as u32, run: self.run[period - 1] }; // period <= span, a ring length
            if cycle.run < cycle.period || self.a_shorter_period_holds(cycle) {
                continue;
            }
            if self.longest.is_none_or(|longest| cycle.run > longest.run) {
                self.longest = Some(cycle);
            }
            if self.live.is_none_or(|live| cycle.run > live.run) {
                self.live = Some(cycle);
            }
            let past_first = cycle.run / cycle.period;
            // two periods doubling on one token: the longer run is the one reported (a 338-token loop's
            // first report was lost to a whitespace triple on the same token, the M5 2026-12-03)
            let longer = doubled.is_none_or(|reported: Cycle| cycle.run > reported.run);
            if longer && cycle.run % cycle.period == 0 && past_first >= 2 && past_first.is_power_of_two() {
                doubled = Some(cycle);
            }
        }
        self.ring[self.seen % span] = token;
        self.seen += 1;
        doubled
    }

    /// Whether a divisor of the cycle's period repeats at least as long: then the cycle is that
    /// shorter one counted again, and is not reported.
    fn a_shorter_period_holds(&self, cycle: Cycle) -> bool {
        let period = cycle.period as usize;
        (1..period).any(|shorter| period % shorter == 0 && self.run[shorter - 1] >= cycle.run)
    }

    /// The latest `period` tokens, oldest first: one copy of a cycle of that period.
    pub(super) fn last(&self, period: u32) -> Vec<i32> {
        let span = self.ring.len();
        let period = (period as usize).min(span).min(self.seen);
        (self.seen - period..self.seen).map(|at| self.ring[at % span]).collect() // cold: only a repeat's first report, to read the loop
    }

    /// Tokens taken so far.
    pub(super) fn seen(&self) -> usize {
        self.seen
    }

    /// Whether `cycle` is its period's first report: its text is shown then, once.
    pub(super) fn first_shown(&mut self, cycle: Cycle) -> bool {
        let first = self.shown != Some(cycle.period);
        self.shown = Some(cycle.period);
        first
    }

    pub(super) fn longest(&self) -> Option<Cycle> {
        self.longest
    }

    /// The repeat her answer has become, if it has: checked at every token, apart from the reports.
    /// All three hold of the repeat running at her latest token:
    /// - at least three exact copies of its cycle;
    /// - its run is at least the whole watched span, so opening whitespace, indentation and a list's
    ///   repeated bullets (runs of a few tokens, majority at an answer's start) are never it;
    /// - its run is longer than everything she wrote before it began, so a long answer that quotes
    ///   one repeated block is never it.
    ///
    /// Benchy's 338-token cycle (the M5, 2026-12-03 22:40Z, request 1ebae6e4: 3,347 tokens written
    /// first, then 154,483 repeated over 2 h 28 min) is it at 3,348 repeated tokens.
    pub(super) fn runaway(&self) -> Option<Cycle> {
        let span = self.ring.len();
        self.live.filter(|cycle| {
            let run = cycle.run as usize; // u32 to usize: lossless
            cycle.copies() >= 3 && run >= span && run > self.seen - run
        })
    }
}
