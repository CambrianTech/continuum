//! How many reply rows a lesson's next unit learns at once (Joel, 2026-12-26: "Does it learn to optimize this?").
//!
//! A unit cannot be cut short, so its size is a trade: each unit pays a fixed part again, and while one runs every mind
//! beside it waits. What a size is worth is measured, never assumed to lie on a line: on the M5 that day a unit took
//! 0.447 s at 2 rows, 1.294 at 36 and 2.997 at 55, a step in the kernel no fixed part and row part can hold.
//!
//! **What is least:** Core seconds a trained row, the wait it imposes among them. A pause costs its length weighted by how
//! much of the act bound it uses, `t^2 / 2B`, for each mind who may wait: the lane's own price of a pause
//! ([`super::lane::visit`]), so a unit and a visit are weighed on one scale and no size or time is chosen by hand. The rows
//! decoded again to reach a unit's own are units of their own, between which turns run: their time is paid, and holds
//! nobody.
//!
//! **How it is found:** the walk trains last row first, so each unit may have a size of its own and each is a trial. The
//! first is one row: what a size takes is known when a unit of it ends, and nothing measured on prompt rows says it (the
//! M5, 2026-12-26: a reply's first tile was sized by what its replay cost, and held the Core 25.9 s, tile after tile). The
//! best size measured serves, and another is tried only while it could still win, by the least it can cost (a
//! wider unit takes at least as long, a narrower one at least its share). A trial that wins is followed twice as far the
//! same way, so it climbs from one row in a few units. One that loses makes the next wait a unit longer
//! and reach a size further, narrower ones first: a step like the M5's hides the best size behind worse ones, and a
//! search of the next size alone stopped at 192 rows beyond it. A size that surprises starts the asking again, since the
//! machine is not the one the others were measured on.
//!
//! Time is kept in prompt rows of the same depth, so what a lesson measured at 11k holds for the next at 200k.

use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use super::super::policy::{Choice, Policy, PolicyId, Refused};
use super::super::surprise::Surprise;
use super::super::use_case::{Gate, UseCase};

/// The sizes a unit may be: each a half or a third wider than the last, so a neighbour is a real difference.
pub const SIZES: [u32; 19] = [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768];

/// The units a size is judged on: a second one tells a size from an accident. Two of 128 rows on the M5 took 25,907 and
/// 25,897 ms (2026-12-26 23:38Z).
const JUDGED: f64 = 2.0;
/// The units a size remembers until its own surprise cuts them.
const REMEMBERS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(31);
/// The most sizes one trial passes over: three are about three times the rows, so no trial is a pause nobody could foresee.
const FARTHEST: i32 = 3;
/// How far past the best a trial goes wider when none has won: a wide unit is a pause for everyone, a narrow one only slow.
const WIDER: i32 = 2;
const LEAST_REMEMBERED: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

/// An open walk about to train its next unit.
#[derive(Debug, Clone, Copy)]
pub struct Situation {
    /// The most rows a unit's workspace holds.
    pub most: u32,
    /// The minds who may wait while a unit runs: never none, for one can arrive while it does.
    pub others: NonZeroU32,
    /// What a prompt row takes here at the lesson's depth.
    pub row: Duration,
    /// The bound acts are held to.
    pub bound: Duration,
}

/// One unit as it ran at the size it was given.
#[derive(Debug, Clone, Copy)]
pub struct Ran {
    pub rows: u32,
    /// How long it held the Core.
    pub took: Duration,
    /// The time of the units before it that decoded again to reach its rows.
    pub again: Duration,
    /// What a prompt row took at their depth.
    pub row: Duration,
}

/// The decision: the rows of a lesson's next unit.
pub struct LessonUnit;

impl UseCase for LessonUnit {
    type Situation = Situation;
    type Action = u32;
    type Outcome = Ran;
    const NAME: &'static str = "lesson_unit";

    fn envelope(situation: &Situation, admissible: &mut Vec<u32>) -> Gate<u32> {
        admissible.extend(SIZES.iter().copied().filter(|&rows| rows <= situation.most));
        if admissible.len() > 1 { Gate::Choose } else { Gate::Forced(1) }
    }
}

/// What one size was measured at.
#[derive(Debug, Clone, Copy)]
struct Size {
    units: f64,
    /// A unit's time, in prompt rows of its depth.
    takes: f64,
    /// The time of what was decoded again to reach one, in the same.
    again: f64,
    /// How many units back it remembers, by what it weighs.
    weighs: f64,
    surprise: Surprise<1>,
    /// The unit it last was; 0 for none.
    ran_in: u64,
}

impl Size {
    fn new() -> Self {
        Self { units: 0.0, takes: 0.0, again: 0.0, weighs: 0.0, surprise: Surprise::new(LEAST_REMEMBERED, REMEMBERS), ran_in: 0 }
    }

    fn takes(&self) -> Option<f64> {
        (self.units >= JUDGED).then_some(self.takes)
    }
}

/// Climbs to the size that costs least and keeps asking its neighbours.
#[derive(Debug)]
pub struct Climb {
    sizes: [Size; SIZES.len()],
    /// The units judged so far.
    unit: u64,
    /// The size to go to next, while trials win: each win goes twice as far the same way.
    onward: Option<i32>,
    /// Trials lost since one won: how long the next waits, and how far it reaches.
    lost: u32,
    /// The unit the next trial may be.
    asks_at: u64,
    running: Option<Running>,
}

/// The unit now running.
#[derive(Debug, Clone, Copy)]
struct Running {
    situation: Situation,
    /// The size it was given, and the one that was best then.
    at: usize,
    was: Option<usize>,
}

impl Default for Climb {
    fn default() -> Self {
        Self { sizes: [Size::new(); SIZES.len()], unit: 0, onward: None, lost: 0, asks_at: 0, running: None }
    }
}

/// What a row costs in a unit of `rows` that runs `seconds`, after `again` spent to reach it.
fn cost(situation: &Situation, rows: u32, seconds: f64, again: f64) -> f64 {
    let waited = f64::from(situation.others.get()) * seconds * seconds / (2.0 * situation.bound.as_secs_f64());
    (seconds + again + waited) / f64::from(rows)
}

impl Climb {
    /// The measured size that costs least in `situation`, and what it costs.
    fn best(&self, situation: &Situation, offered: usize) -> Option<(usize, f64)> {
        let row = situation.row.as_secs_f64();
        (0..offered).filter_map(|at| Some((at, cost(situation, SIZES[at], self.sizes[at].takes()? * row, self.sizes[at].again * row)))).min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// The least size `at` could cost, from what `best` was measured to take.
    fn least(&self, situation: &Situation, at: usize, best: usize) -> f64 {
        let row = situation.row.as_secs_f64();
        let share = if at > best { 1.0 } else { f64::from(SIZES[at]) / f64::from(SIZES[best]) };
        cost(situation, SIZES[at], self.sizes[best].takes * share * row, self.sizes[best].again * row) // reached by the same rows, whatever its size
    }

    /// A size worth a unit beside `best`, or none.
    fn trial(&self, situation: &Situation, offered: usize, (best, costs): (usize, f64)) -> Option<usize> {
        let to = |far: i32| usize::try_from(best as i32 + far).ok().map(|at| at.min(offered - 1)).filter(|&at| at != best); // nineteen sizes: every index fits
        let could_win = |at: usize| self.least(situation, at, best) < costs;
        if let Some(at) = self.onward.and_then(to).filter(|&at| self.sizes[at].takes().is_none() && could_win(at)) {
            return Some(at);
        }
        if self.unit < self.asks_at {
            return None;
        }
        // within reach, the one that ran longest ago; of those that never did the nearest, the narrower first
        let reach = 1 + self.lost as i32 / 2; // both sides of a distance before the next
        (1..=reach).flat_map(|far| [to(-far), to(far).filter(|_| far <= WIDER)]).flatten().filter(|&at| could_win(at)).min_by_key(|&at| self.sizes[at].ran_in)
    }

    /// One unit, at the size it was given.
    fn ran(&mut self, ran: Ran) {
        let Some(Running { situation, at, was }) = self.running.take() else { return };
        let row = ran.row.as_secs_f64();
        if SIZES[at] != ran.rows || row <= 0.0 {
            return; // a tile's first rows, fewer than it was sized for, or none: they say nothing of the size
        }
        self.unit += 1;
        let (takes, again) = (ran.took.as_secs_f64() / row, ran.again.as_secs_f64() / row);
        let size = &mut self.sizes[at];
        // what it measured counts for less the longer ago it was: the size in use keeps all of it, one asked again after
        // twenty units next to none, so a kernel since fixed is judged as it runs now
        size.weighs /= (self.unit - size.ran_in) as f64; // at least one: it last was a unit before this one
        if size.weighs > 0.0 {
            let miss = (takes / size.takes).ln(); // a size that takes twice as long is as far off as one that takes half
            size.weighs *= size.surprise.keep_holding([(miss * miss, 0.0)], size.weighs);
        }
        let changed = size.weighs > 0.0 && size.surprise.span() <= LEAST_REMEMBERED.get() as f64;
        size.weighs += 1.0;
        size.takes += (takes - size.takes) / size.weighs;
        size.again += (again - size.again) / size.weighs;
        size.units += 1.0;
        size.ran_in = self.unit;
        let Some(was) = was else { return };
        if at != was && self.sizes[at].takes().is_none() {
            self.onward = Some(at as i32 - was as i32); // too few units yet to say: the next goes on asking it
            return;
        }
        let won = at != was && self.best(&situation, SIZES.len()).is_some_and(|(best, _)| best == at);
        self.onward = won.then_some(((at as i32 - was as i32) * 2).clamp(-FARTHEST, FARTHEST));
        if won || changed {
            self.lost = 0;
        } else if at != was {
            self.lost += 1;
        } else {
            return; // the best served: nothing was asked
        }
        self.asks_at = self.unit + u64::from(self.lost / 2); // both sides of a distance before the wait grows, as the reach does
    }
}

impl Policy<LessonUnit> for Climb {
    fn id(&self) -> PolicyId {
        PolicyId { name: "climb", parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation, admissible: &[u32]) -> Choice {
        let best = self.best(situation, admissible.len());
        let trial = best.and_then(|best| self.trial(situation, admissible.len(), best));
        // nothing measured yet: one row, which is measured first
        let (at, expected) = match (trial, best) {
            (Some(at), _) => (at, None),
            (None, Some((at, costs))) => (at, Some(costs)),
            (None, None) => (0, None),
        };
        self.running = Some(Running { situation: *situation, at, was: best.map(|(at, _)| at) });
        Choice { index: at, expected }
    }

    fn learn(&mut self, record: &super::super::record::Record<LessonUnit>) {
        if let Some(ran) = record.outcome {
            self.ran(ran);
        }
    }

    fn save(&self, into: &mut Vec<u8>) {
        for size in &self.sizes {
            for value in [size.units, size.takes, size.again, size.weighs] {
                into.extend_from_slice(&value.to_le_bytes());
            }
        }
    }

    /// What each size measured. How long the next trial waits is not kept: a restart is when a build or a machine
    /// changes, so it asks afresh.
    fn load(&mut self, from: &[u8]) -> Result<(), Refused> {
        let refused = Refused::State { algorithm: "climb", bytes: from.len() };
        let (values, rest) = from.as_chunks::<8>();
        let values: Vec<f64> = values.iter().map(|bytes| f64::from_le_bytes(*bytes)).collect();
        if !rest.is_empty() || values.len() != SIZES.len() * 4 || !values.iter().all(|value| value.is_finite() && *value >= 0.0) {
            return Err(refused);
        }
        *self = Self::default();
        for (size, kept) in self.sizes.iter_mut().zip(values.chunks_exact(4)) {
            (size.units, size.takes, size.again, size.weighs) = (kept[0], kept[1], kept[2], kept[3]);
        }
        Ok(())
    }
}

/// A unit's seconds by its rows as the M5 ran them, 2026-12-26 18:44-19:07Z (means of 53, 1, 29, 1 and 10 units), a line
/// between, the last line on past it.
#[cfg(test)]
pub(super) fn m5(rows: f64) -> f64 {
    let live = [(1.0, 0.44), (2.0, 0.447), (10.0, 0.834), (36.0, 1.294), (52.0, 1.52), (55.0, 2.997), (86.0, 3.522)];
    let at = live.windows(2).find(|pair| rows <= pair[1].0).unwrap_or(&live[5..]); // unwrap_or: wider than any that ran
    let ((a, took_a), (b, took_b)) = (at[0], at[1]);
    took_a + (rows - a) / (b - a) * (took_b - took_a)
}

#[cfg(test)]
mod tests {
    use super::super::super::record::{Decided, Decider};
    use super::*;

    /// A prompt row at 11k on the M5 that day (2.5 ms): the measured units are kept in these.
    const ROW: f64 = 0.0025;

    fn situation(others: u32, deep: f64) -> Situation {
        Situation { most: 512, others: NonZeroU32::new(others).expect("test: someone"), row: Duration::from_secs_f64(ROW * deep), bound: Duration::from_secs(1) }
    }

    /// A Core training units that take `takes` seconds, each after `again` seconds to reach it.
    struct Core(Decider<LessonUnit>);

    impl Core {
        fn new() -> Self {
            Self(Decider::new(Box::new(Climb::default()), NonZeroUsize::MIN.saturating_add(7)))
        }

        fn unit(&mut self, situation: Situation, takes: impl Fn(f64) -> f64) -> u32 {
            self.unit_after(situation, 0.0, takes)
        }

        fn unit_after(&mut self, situation: Situation, again: f64, takes: impl Fn(f64) -> f64) -> u32 {
            let Decided::Act(id, rows) = self.0.decide(&situation, &[]) else { panic!("test: decided") };
            let took = Duration::from_secs_f64(takes(f64::from(rows)));
            assert!(self.0.outcome(id, Ran { rows, took, again: Duration::from_secs_f64(again), row: situation.row }).is_some());
            rows
        }
    }

    /// What a row of a unit of `rows` costs on the M5, beside `others`.
    fn dear(rows: u32, others: u32) -> f64 {
        cost(&situation(others, 1.0), rows, m5(f64::from(rows)), 0.0)
    }

    fn cheapest(others: u32) -> u32 {
        SIZES.into_iter().filter(|&rows| rows <= 512).min_by(|&a, &b| dear(a, others).total_cmp(&dear(b, others))).expect("test: sizes")
    }

    // what this catches (Joel): an engine that steers to a time and never finds the size that teaches most. From one row it
    // reaches the cheapest size there is, across the step no line fits, and serves it in most units after.
    #[test]
    fn it_finds_the_size_that_costs_least_and_keeps_to_it() {
        for others in [1, 3] {
            let mut core = Core::new();
            let sizes: Vec<u32> = (0..80).map(|_| core.unit(situation(others, 1.0), m5)).collect();
            let best = cheapest(others);
            assert_eq!(sizes[0], 1, "nothing measured is one row");
            assert!(sizes[..24].contains(&best), "beside {others}: {best} within 24 units: {sizes:?}");
            let kept = sizes[40..].iter().filter(|&&rows| rows == best).count();
            assert!(kept >= 28, "beside {others}: {best} in {kept} of the last 40: {sizes:?}");
            assert!(sizes[40..].iter().any(|&rows| rows != best), "its neighbours are still asked: {sizes:?}");
        }
    }

    // what this catches (the M5, 2026-12-26 23:37-23:41Z, c460f51b81): a lesson whose every tile held the Core 25.9 s because its size was
    // chosen from what prompt rows cost. A reverse unit there took 2.0 s and 0.187 s a row (45 rows in 10.40 s, 128 in 25.91
    // and 25.90): it settles where a row costs everyone least, and on the way none holds the Core as long as its 45 rows did.
    #[test]
    fn a_deep_lesson_never_holds_the_core_for_a_whole_tile() {
        let deep = |rows: f64| 2.0 + 0.187 * rows;
        let there = Situation { most: 128, row: Duration::from_millis(3), ..situation(1, 1.0) };
        let costs = |rows: u32| cost(&there, rows, deep(f64::from(rows)), 0.0);
        let least = SIZES.into_iter().filter(|&rows| rows <= 128).map(costs).fold(f64::INFINITY, f64::min);
        let mut core = Core::new();
        let sizes: Vec<u32> = (0..60).map(|_| core.unit(there, deep)).collect();
        assert!(sizes.iter().all(|&rows| deep(f64::from(rows)) < 10.4), "{sizes:?}");
        let near = sizes[20..].iter().filter(|&&rows| costs(rows) <= least * 1.1).count();
        assert!(near >= 30, "{near} of the last 40 within a tenth of the cheapest: {sizes:?}");
        assert!(costs(128) > least * 2.0, "what a whole tile cost there");
    }

    // what this catches (Codex on #6616): a size judged without what it makes a walk decode again. Held to a host budget a
    // walk keeps a checkpoint every so many rows, and each unit decodes from the last one to its own: the same few hundred
    // rows whatever its size, so narrow units pay it more often and the best size is wider. Those units are cut short for a
    // turn, so their time is paid and holds nobody.
    #[test]
    fn a_walk_that_decodes_again_to_each_unit_learns_in_wider_ones() {
        let smooth = |rows: f64| 0.4 + 0.0235 * rows; // the M5 without its step at 53 rows, past which the search will not leap
        let settled = |again: f64| {
            let mut core = Core::new();
            let sizes: Vec<u32> = (0..100).map(|_| core.unit_after(situation(1, 1.0), again, smooth)).collect();
            let takes = |rows: u32| cost(&situation(1, 1.0), rows, smooth(f64::from(rows)), again);
            let least = SIZES.into_iter().filter(|&rows| rows <= 512).map(takes).fold(f64::INFINITY, f64::min);
            let near = sizes[60..].iter().filter(|&&rows| takes(rows) <= least * 1.1).count();
            assert!(near >= 28, "{again} s again: {near} of the last 40 within a tenth of the cheapest: {sizes:?}");
            sizes[60..].iter().map(|&rows| f64::from(rows)).sum::<f64>() / 40.0
        };
        let (none, some) = (settled(0.0), settled(1.25));
        assert!(some > none, "{some} rows a unit where each decodes 1.25 s again, {none} where none does");
    }

    // what this catches: what was learned lost at another depth, where every row takes ten times as long; and a machine that
    // changed (a stuck GPU, a kernel fixed) served for ever by what the old one taught.
    #[test]
    fn it_holds_at_another_depth_and_learns_a_changed_machine_afresh() {
        let mut core = Core::new();
        (0..40).for_each(|_| {
            core.unit(situation(1, 1.0), m5);
        });
        // ten times as deep every unit takes ten times as long: what is cheapest there is known before a unit ran there
        let deep = situation(1, 10.0);
        let there = SIZES.into_iter().filter(|&rows| rows <= 512).min_by(|&a, &b| cost(&deep, a, 10.0 * m5(f64::from(a)), 0.0).total_cmp(&cost(&deep, b, 10.0 * m5(f64::from(b)), 0.0)));
        let sizes: Vec<u32> = (0..2).map(|_| core.unit(deep, |rows| 10.0 * m5(rows))).collect();
        assert!(sizes.contains(&there.expect("test: a size")), "{there:?} there: {sizes:?}");
        // the step is fixed: past 52 rows the line goes on
        let fixed = |rows: f64| if rows > 52.0 { m5(52.0) + (rows - 52.0) * 0.0142 } else { m5(rows) };
        let of = |rows: u32| cost(&situation(1, 1.0), rows, fixed(f64::from(rows)), 0.0);
        let least = SIZES.into_iter().filter(|&rows| rows <= 512).map(of).fold(f64::INFINITY, f64::min);
        let sizes: Vec<u32> = (0..100).map(|_| core.unit(situation(1, 1.0), fixed)).collect();
        let near = sizes[60..].iter().filter(|&&rows| of(rows) <= least * 1.05).count(); // two sizes there differ by one part in a hundred
        assert!(near >= 28, "{near} of the last 40 within a twentieth of the cheapest: {sizes:?}");
        assert!(sizes.iter().all(|&rows| m5(f64::from(rows)) < 8.0), "and no trial held the Core long: {sizes:?}");
    }

    // what this catches: a restart that forgets what units taught (hours of them), or bytes of another build read as sizes.
    #[test]
    fn what_was_learned_comes_back_and_asks_afresh() {
        let mut core = Core::new();
        let last = (0..40).map(|_| core.unit(situation(1, 1.0), m5)).last();
        let mut kept = Vec::new();
        core.0.save(&mut kept);
        let mut again = Core::new();
        assert_eq!(again.0.load(&kept), Ok(()));
        let sizes: Vec<u32> = (0..6).map(|_| again.unit(situation(1, 1.0), m5)).collect();
        assert!(sizes.contains(&cheapest(1)) && sizes.iter().any(|&rows| rows != cheapest(1)), "{last:?} then {sizes:?}");
        assert!(again.0.load(&kept[1..]).is_err() && again.0.load(&[0xff; 608]).is_err());
    }

    // what this catches: a unit wider than its tile, or none at all.
    #[test]
    fn a_unit_never_passes_what_its_tile_holds() {
        let mut core = Core::new();
        for _ in 0..30 {
            assert!(core.unit(Situation { most: 10, ..situation(1, 1.0) }, m5) <= 8);
        }
        assert_eq!(core.unit(Situation { most: 1, ..situation(1, 1.0) }, m5), 1);
    }
}
