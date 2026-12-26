//! How many reply rows a lesson's unit learns at once (Joel, 2026-12-26: "Does it learn to optimize this?").
//!
//! A unit cannot be cut short, so its size is a trade: each unit pays a fixed part again, and while one runs every mind
//! beside it waits. What a size is worth is measured, never assumed to lie on a line: on the M5 that day a unit took
//! 0.447 s at 2 rows, 1.294 at 36 and 2.997 at 55, a step in the kernel no fixed part and row part can hold.
//!
//! **What is least:** Core seconds a trained row, the wait it imposes among them. A pause costs its length weighted by how
//! much of the act bound it uses, `t^2 / 2B`, for each mind who may wait: the lane's own price of a pause
//! ([`super::lane::visit`]), so a unit and a visit are weighed on one scale and no size or time is chosen by hand.
//!
//! **How it is found:** a lesson runs at one size from end to end (its walk's frontier never moves), so a lesson is the
//! trial. The best size measured serves, and another is tried only while it could still win, by the least it can cost (a
//! wider unit takes at least as long, a narrower one at least its share). A trial that wins is followed twice as far the
//! same way, so a unit stuck at two rows climbs out in a few lessons. One that loses makes the next wait a lesson longer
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

/// The units a size is judged on: fewer say nothing.
const JUDGED: f64 = 4.0;
/// The lessons a size remembers until its own surprise cuts them.
const REMEMBERS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(31);
/// The most sizes one trial passes over: three are about three times the rows, so no trial is a pause nobody could foresee.
const FARTHEST: i32 = 3;
/// How far past the best a trial goes wider when none has won: a wide unit is a pause for everyone, a narrow one only slow.
const WIDER: i32 = 2;
const LEAST_REMEMBERED: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

/// A lesson about to walk its reply.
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
    /// How wide a unit is before any was measured: a visit of the lesson's own replay.
    pub unmeasured: u32,
}

/// The units one lesson ran at the size it was given.
#[derive(Debug, Clone, Copy)]
pub struct Ran {
    pub rows: u32,
    pub units: u64,
    /// Their time together, what each decoded again among it.
    pub took: Duration,
    /// What a prompt row took at their depth.
    pub row: Duration,
}

/// The decision: the rows of a lesson's units.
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
    lessons: f64,
    surprise: Surprise<1>,
    /// The lesson it last ran in; 0 for none.
    ran_in: u64,
}

impl Size {
    fn new() -> Self {
        Self { units: 0.0, takes: 0.0, lessons: 0.0, surprise: Surprise::new(LEAST_REMEMBERED, REMEMBERS), ran_in: 0 }
    }

    fn takes(&self) -> Option<f64> {
        (self.units >= JUDGED).then_some(self.takes)
    }
}

/// Climbs to the size that costs least and keeps asking its neighbours.
#[derive(Debug)]
pub struct Climb {
    sizes: [Size; SIZES.len()],
    lesson: u64,
    /// The size to go to next, while trials win: each win goes twice as far the same way.
    onward: Option<i32>,
    /// Trials lost since one won: how long the next waits, and how far it reaches.
    lost: u32,
    /// The lesson the next trial may run in.
    asks_at: u64,
    /// The lesson now running: where it was sized, and the size that was best then.
    running: Option<(Situation, Option<usize>)>,
}

impl Default for Climb {
    fn default() -> Self {
        Self { sizes: [Size::new(); SIZES.len()], lesson: 0, onward: None, lost: 0, asks_at: 0, running: None }
    }
}

/// What a row costs in a unit of `rows` that runs `seconds`.
fn cost(situation: &Situation, rows: u32, seconds: f64) -> f64 {
    let waited = f64::from(situation.others.get()) * seconds * seconds / (2.0 * situation.bound.as_secs_f64());
    (seconds + waited) / f64::from(rows)
}

impl Climb {
    /// The measured size that costs least in `situation`, and what it costs.
    fn best(&self, situation: &Situation, offered: usize) -> Option<(usize, f64)> {
        let row = situation.row.as_secs_f64();
        (0..offered).filter_map(|at| Some((at, cost(situation, SIZES[at], self.sizes[at].takes()? * row)))).min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// The least size `at` could cost, from what `best` was measured to take.
    fn least(&self, situation: &Situation, at: usize, best: usize) -> f64 {
        let row = situation.row.as_secs_f64();
        let share = if at > best { 1.0 } else { f64::from(SIZES[at]) / f64::from(SIZES[best]) };
        cost(situation, SIZES[at], self.sizes[best].takes * share * row)
    }

    /// A size worth a lesson beside `best`, or none.
    fn trial(&self, situation: &Situation, offered: usize, (best, costs): (usize, f64)) -> Option<usize> {
        let to = |far: i32| usize::try_from(best as i32 + far).ok().map(|at| at.min(offered - 1)).filter(|&at| at != best); // nineteen sizes: every index fits
        let could_win = |at: usize| self.least(situation, at, best) < costs;
        if let Some(at) = self.onward.and_then(to).filter(|&at| self.sizes[at].takes().is_none() && could_win(at)) {
            return Some(at);
        }
        if self.lesson < self.asks_at {
            return None;
        }
        // within reach, the one that ran longest ago; of those that never did the nearest, the narrower first
        let reach = 1 + self.lost as i32 / 2; // both sides of a distance before the next
        (1..=reach).flat_map(|far| [to(-far), to(far).filter(|_| far <= WIDER)]).flatten().filter(|&at| could_win(at)).min_by_key(|&at| self.sizes[at].ran_in)
    }

    /// One lesson's units, at the size it was given.
    fn ran(&mut self, ran: Ran) {
        let running = self.running.take();
        let (Some(at), row) = (SIZES.iter().position(|&rows| rows == ran.rows), ran.row.as_secs_f64()) else { return };
        if ran.units == 0 || row <= 0.0 {
            return; // a reply shorter than its unit, or a lesson that never began: no size was tried
        }
        self.lesson += 1;
        let takes = ran.took.as_secs_f64() / ran.units as f64 / row;
        let size = &mut self.sizes[at];
        // what it measured counts for less the longer ago it was: the size in use keeps all of it, one asked again after
        // twenty lessons next to none, so a kernel since fixed is judged as it runs now
        size.lessons /= (self.lesson - size.ran_in) as f64; // at least one: it last ran in a lesson before this one
        if size.lessons > 0.0 {
            let miss = (takes / size.takes).ln(); // a size that takes twice as long is as far off as one that takes half
            size.lessons *= size.surprise.keep_holding([(miss * miss, 0.0)], size.lessons);
        }
        let changed = size.lessons > 0.0 && size.surprise.span() <= LEAST_REMEMBERED.get() as f64;
        size.lessons += 1.0;
        size.takes += (takes - size.takes) / size.lessons;
        size.units += ran.units as f64;
        size.ran_in = self.lesson;
        let Some((situation, Some(was))) = running else { return };
        if at != was && self.sizes[at].takes().is_none() {
            self.onward = Some(at as i32 - was as i32); // too few units yet to say: the next lesson goes on asking it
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
        self.asks_at = self.lesson + u64::from(self.lost / 2); // both sides of a distance before the wait grows, as the reach does
    }
}

impl Policy<LessonUnit> for Climb {
    fn id(&self) -> PolicyId {
        PolicyId { name: "climb", parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation, admissible: &[u32]) -> Choice {
        let offered = admissible.len();
        let best = self.best(situation, offered);
        self.running = Some((*situation, best.map(|(at, _)| at)));
        let Some(best) = best else {
            // nothing measured yet: the widest size no wider than a visit of the replay
            let at = admissible.partition_point(|&rows| rows <= situation.unmeasured).saturating_sub(1); // a visit under one row is one row
            return Choice { index: at, expected: None };
        };
        match self.trial(situation, offered, best) {
            Some(at) => Choice { index: at, expected: None },
            None => Choice { index: best.0, expected: Some(best.1) },
        }
    }

    fn learn(&mut self, record: &super::super::record::Record<LessonUnit>) {
        if let Some(ran) = record.outcome {
            self.ran(ran);
        }
    }

    fn save(&self, into: &mut Vec<u8>) {
        for size in &self.sizes {
            for value in [size.units, size.takes, size.lessons] {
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
        if !rest.is_empty() || values.len() != SIZES.len() * 3 || !values.iter().all(|value| value.is_finite() && *value >= 0.0) {
            return Err(refused);
        }
        *self = Self::default();
        for (size, kept) in self.sizes.iter_mut().zip(values.chunks_exact(3)) {
            (size.units, size.takes, size.lessons) = (kept[0], kept[1], kept[2]);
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
        Situation { most: 512, others: NonZeroU32::new(others).expect("test: someone"), row: Duration::from_secs_f64(ROW * deep), bound: Duration::from_secs(1), unmeasured: 80 }
    }

    /// A Core learning lessons of 900 rows whose units take `takes` seconds.
    struct Core(Decider<LessonUnit>);

    impl Core {
        fn new() -> Self {
            Self(Decider::new(Box::new(Climb::default()), NonZeroUsize::MIN.saturating_add(7)))
        }

        fn lesson(&mut self, situation: Situation, takes: impl Fn(f64) -> f64) -> u32 {
            let Decided::Act(id, rows) = self.0.decide(&situation, &[]) else { panic!("test: decided") };
            let units = u64::from((900 / rows).max(1));
            let took = Duration::from_secs_f64(takes(f64::from(rows)) * units as f64);
            assert!(self.0.outcome(id, Ran { rows, units, took, row: situation.row }).is_some());
            rows
        }
    }

    /// What a row of a unit of `rows` costs on the M5, beside `others`.
    fn dear(rows: u32, others: u32) -> f64 {
        cost(&situation(others, 1.0), rows, m5(f64::from(rows)))
    }

    fn cheapest(others: u32) -> u32 {
        SIZES.into_iter().filter(|&rows| rows <= 512).min_by(|&a, &b| dear(a, others).total_cmp(&dear(b, others))).expect("test: sizes")
    }

    // what this catches (Joel): an engine that steers to a time and never finds the size that teaches most. From its first
    // guess it reaches the cheapest size there is, across the step no line fits, and serves it in most lessons after.
    #[test]
    fn it_finds_the_size_that_costs_least_and_keeps_to_it() {
        for others in [1, 3] {
            let mut core = Core::new();
            let sizes: Vec<u32> = (0..40).map(|_| core.lesson(situation(others, 1.0), m5)).collect();
            let best = cheapest(others);
            assert!(sizes[..10].contains(&best), "beside {others}: {best} within ten lessons: {sizes:?}");
            let kept = sizes[20..].iter().filter(|&&rows| rows == best).count();
            assert!(kept >= 15, "beside {others}: {best} in {kept} of the last 20: {sizes:?}");
            assert!(sizes[20..].iter().any(|&rows| rows != best), "its neighbours are still asked: {sizes:?}");
        }
    }

    // what this catches: a unit stuck at two rows (the M5, 19:05Z). It climbs out in a few lessons, not in fifty.
    #[test]
    fn from_two_rows_it_climbs_out() {
        let mut core = Core::new();
        let sizes: Vec<u32> = (0..14).map(|_| core.lesson(Situation { unmeasured: 2, ..situation(1, 1.0) }, m5)).collect();
        assert_eq!(sizes[0], 2);
        assert!(sizes.contains(&cheapest(1)), "{sizes:?}");
    }

    // what this catches (Codex on #6616): a size judged without what it makes a walk decode again. Held to a host budget a
    // walk keeps a checkpoint every so many rows, and each unit decodes from the last one to its own: the same few hundred
    // rows whatever its size, so narrow units pay it more often and the best size is wider.
    #[test]
    fn a_walk_that_decodes_again_to_each_unit_learns_in_wider_ones() {
        let smooth = |rows: f64| 0.4 + 0.0235 * rows; // the M5 without its step at 53 rows, past which the search will not leap
        let settled = |again: f64| {
            let mut core = Core::new();
            let sizes: Vec<u32> = (0..60).map(|_| core.lesson(situation(1, 1.0), |rows| smooth(rows) + again * ROW)).collect();
            let takes = |rows: u32| cost(&situation(1, 1.0), rows, smooth(f64::from(rows)) + again * ROW);
            let least = SIZES.into_iter().filter(|&rows| rows <= 512).map(takes).fold(f64::INFINITY, f64::min);
            let near = sizes[40..].iter().filter(|&&rows| takes(rows) <= least * 1.1).count();
            assert!(near >= 14, "{again} rows again: {near} of the last 20 within a tenth of the cheapest: {sizes:?}");
            sizes[40..].iter().map(|&rows| f64::from(rows)).sum::<f64>() / 20.0
        };
        let (none, some) = (settled(0.0), settled(500.0));
        assert!(some > none, "{some} rows a unit where each decodes 500 again, {none} where none does");
    }

    // what this catches: what was learned lost at another depth, where every row takes ten times as long; and a machine that
    // changed (a stuck GPU, a kernel fixed) served for ever by what the old one taught.
    #[test]
    fn it_holds_at_another_depth_and_learns_a_changed_machine_afresh() {
        let mut core = Core::new();
        (0..20).for_each(|_| {
            core.lesson(situation(1, 1.0), m5);
        });
        // ten times as deep every unit takes ten times as long: what is cheapest there is known before a lesson ran there
        let deep = situation(1, 10.0);
        let there = SIZES.into_iter().filter(|&rows| rows <= 512).min_by(|&a, &b| cost(&deep, a, 10.0 * m5(f64::from(a))).total_cmp(&cost(&deep, b, 10.0 * m5(f64::from(b)))));
        let sizes: Vec<u32> = (0..2).map(|_| core.lesson(deep, |rows| 10.0 * m5(rows))).collect();
        assert!(sizes.contains(&there.expect("test: a size")), "{there:?} there: {sizes:?}");
        // the step is fixed: past 52 rows the line goes on
        let fixed = |rows: f64| if rows > 52.0 { m5(52.0) + (rows - 52.0) * 0.0142 } else { m5(rows) };
        let of = |rows: u32| cost(&situation(1, 1.0), rows, fixed(f64::from(rows)));
        let least = SIZES.into_iter().filter(|&rows| rows <= 512).map(of).fold(f64::INFINITY, f64::min);
        let sizes: Vec<u32> = (0..60).map(|_| core.lesson(situation(1, 1.0), fixed)).collect();
        let near = sizes[40..].iter().filter(|&&rows| of(rows) <= least * 1.05).count(); // two sizes there differ by one part in a hundred
        assert!(near >= 14, "{near} of the last 20 within a twentieth of the cheapest: {sizes:?}");
        assert!(sizes.iter().all(|&rows| m5(f64::from(rows)) < 8.0), "and no trial held the Core long: {sizes:?}");
    }

    // what this catches: a restart that forgets what lessons taught (hours of them), or bytes of another build read as sizes.
    #[test]
    fn what_was_learned_comes_back_and_asks_afresh() {
        let mut core = Core::new();
        let last = (0..30).map(|_| core.lesson(situation(1, 1.0), m5)).last();
        let mut kept = Vec::new();
        core.0.save(&mut kept);
        let mut again = Core::new();
        assert_eq!(again.0.load(&kept), Ok(()));
        let sizes: Vec<u32> = (0..4).map(|_| again.lesson(situation(1, 1.0), m5)).collect();
        assert!(sizes.contains(&cheapest(1)) && sizes.iter().any(|&rows| rows != cheapest(1)), "{last:?} then {sizes:?}");
        assert!(again.0.load(&kept[1..]).is_err() && again.0.load(&[0xff; 456]).is_err());
    }

    // what this catches: a unit wider than its workspace holds, or none at all.
    #[test]
    fn a_unit_never_passes_what_its_workspace_holds() {
        let mut core = Core::new();
        for _ in 0..20 {
            assert!(core.lesson(Situation { most: 10, ..situation(1, 1.0) }, m5) <= 8);
        }
        assert_eq!(core.lesson(Situation { most: 1, ..situation(1, 1.0) }, m5), 1);
    }
}
