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
//! One row count measured has no fixed part to read: it is its own case (`Line::OneWidth`), never a line through zero.
//! Read as one, a row's whole time was priced per row, so two rows were quoted at twice a step they cost 1.5 of, and a
//! mind squeezed to one row stayed there once her wider steps aged out of the newest eight (the M5, 2026-12-21
//! 19:18:00-19:18:12Z). One more row is tried only where its dearest price fits (`RowCost::probe`), so a test never
//! spends a waiting mind's slack; and each row count keeps its newest cost, so a squeeze forgets nothing.
//!
//! Rows grow at most to twice the most measured (a price is never extrapolated past what one doubling tests), and never
//! past one ubatch (`ceiling`, `in_work.rs`).

use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::cases::lane::{ProbeLimit, RowCost};

/// The row counts her pace keeps a cost for, the least recently measured leaving first: a doubling a step reaches 128
/// rows within them.
const WIDTHS: usize = 8;

/// The rows of her prefill step that could learn, and how deep in her context they start: what she lived follows a
/// generation of hers, so never at its start, and a cost is never scaled from a depth of nothing.
#[derive(Debug, Clone, Copy)]
pub(in super::super) struct Tail {
    pub rows: NonZeroU32,
    pub depth: NonZeroU32,
}

/// What held a learning step to the rows it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Nothing was measured yet and nobody waits: one row, to price a step.
    Unpriced,
    /// The rows she had to learn from, or one ubatch.
    Eligible,
    /// What serving had paid for.
    Paid,
    /// The least slack of the minds waiting.
    Slack,
    /// One test past what was measured.
    Tested,
}

impl From<ProbeLimit> for Held {
    fn from(limit: ProbeLimit) -> Self {
        match limit {
            ProbeLimit::Eligible => Self::Eligible,
            ProbeLimit::Paid => Self::Paid,
            ProbeLimit::Slack => Self::Slack,
        }
    }
}

/// A step her pace let learn: what it was asked under and what bounded it, said with what it cost.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Granted {
    rows: NonZeroU32,
    held: Held,
    allowed: Option<Duration>,
    eligible: NonZeroU32,
    depth: NonZeroU32,
}

/// The newest cost of one row count, and how deep her context was: a backward reads her whole window, so a cost read
/// at a shallower one is dearer now.
#[derive(Debug, Clone, Copy)]
struct Sample {
    cost: RowCost,
    depth: NonZeroU32,
}

impl Sample {
    /// Its cost at `depth`, never less than measured: grown with her window where that grew, and standing where it
    /// shrank, until the row count is measured again.
    fn at_depth(self, depth: NonZeroU32) -> RowCost {
        let grown = (f64::from(depth.get()) / f64::from(self.depth.get())).max(1.0);
        RowCost { rows: self.cost.rows, service: self.cost.service.mul_f64(grown) }
    }
}

pub(in super::super) struct LearnPace {
    /// Whose learning it paces: the owner of the shadow, whichever of her streams is on the Core.
    owner: PersonaId,
    /// The most rows one step labels: one ubatch (`in_work.rs`).
    ceiling: NonZeroU32,
    /// The serving this cycle spent since her last learning step: its rows and its milliseconds.
    served: (u64, f64),
    /// What learning added at each row count, each its newest, the least recently measured first.
    priced: Vec<Sample>,
    /// The step last let learn, until what it cost is known.
    granted: Option<Granted>,
    /// Her first learning step, refused since because somebody waited at every chance of it.
    blocked: Option<Blocked>,
}

/// A first learning step nobody could price, refused while a mind waited: said once when it starts and once when it
/// ends, both under one `span`, with the chances it lost.
struct Blocked {
    owner: PersonaId,
    span: uuid::Uuid,
    since: Instant,
    chances: u64,
    end: End,
}

/// How a blocked first step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// A step nobody waited on came, and it was granted.
    Granted,
    /// Her pace ended before one did: she left, or the core stopped.
    Dropped,
}

impl Blocked {
    fn began(owner: PersonaId, allowed: Duration, tail: Tail) -> Self {
        let span = uuid::Uuid::now_v7();
        continuum_base::probe!(class = "learning.pace.blocked", persona = %owner.0, span = %span, allowed_ms = allowed.as_secs_f64() * 1e3, eligible = tail.rows.get(), depth = tail.depth.get(),
            "her first learning step waits: its cost is unknown and a mind is waiting");
        Self { owner, span, since: Instant::now(), chances: 0, end: End::Dropped }
    }

    /// The step came. Every other end is a drop.
    fn granted(mut self) {
        self.end = End::Granted;
    }
}

impl Drop for Blocked {
    fn drop(&mut self) {
        continuum_base::probe!(class = "learning.pace.block_ended", persona = %self.owner.0, span = %self.span, end = ?self.end, blocked_ms = self.since.elapsed().as_millis() as u64, chances = self.chances,
            "her first learning step waits no longer: it was granted, or her pace ended first");
    }
}

/// What the slack leaves for learning once the step's own serving is out of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Room {
    /// Nobody waits.
    Unbounded,
    /// This much, nothing included: serving that takes the slack exactly fits, and leaves none.
    Left(Duration),
    /// The rows' own serving alone runs past it: no step of them fits, whatever learning adds.
    Overrun,
}

impl Room {
    fn beside(rows: NonZeroU32, row_ms: f64, allowed: Option<Duration>) -> Self {
        let Some(allowed) = allowed else { return Self::Unbounded };
        match allowed.checked_sub(ms(row_ms * f64::from(rows.get()))) {
            Some(left) => Self::Left(left),
            None => Self::Overrun,
        }
    }
}

/// What her measured steps say a step costs.
#[derive(Debug, Clone, Copy)]
enum Line {
    /// One row count measured: its cost, and nothing about how it splits.
    OneWidth(RowCost),
    /// Two or more: a fixed part and a part per row.
    Fitted(Price),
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
    fn within(self, ms: f64, most: NonZeroU32) -> Option<NonZeroU32> {
        let left = ms - self.fixed_ms;
        if left < self.per_row_ms.max(0.0) {
            return None;
        }
        if self.per_row_ms <= 0.0 {
            return Some(most);
        }
        NonZeroU32::new((left / self.per_row_ms) as u32).map(|rows| rows.min(most)) // as u32: a non-negative row count, saturating
    }

    /// What a step of `rows` costs, in milliseconds.
    fn at(self, rows: NonZeroU32) -> f64 {
        (self.fixed_ms + self.per_row_ms * f64::from(rows.get())).max(self.fixed_ms)
    }
}

impl LearnPace {
    /// Nothing priced yet: her first learning step is one row, after a step served alone.
    pub(in super::super) fn within(owner: PersonaId, ceiling: NonZeroU32) -> Self {
        Self { owner, ceiling, served: (0, 0.0), priced: Vec::with_capacity(WIDTHS), granted: None, blocked: None }
    }

    /// Whether this prefill step learns, and how many of `tail`'s rows, when the step may hold the Core for `allowed`
    /// (every other mind's least slack before her wait bound; `None` when nobody else waits): `None` while the serving
    /// since her last learning step has not paid for the step, or while its own time does not fit `allowed`.
    ///
    /// Elastic both ways (Joel 12-09, "elastic or Goldilocks"): a step's rows a second rise with its rows, its fixed
    /// part paid once, but a step holds the Core while it runs, so its size is the most rows whose whole time, their
    /// own serving with what learning adds, fits what the minds waiting can still bear. Minds waiting shrink the step
    /// (or it waits, serving on, when even its fixed part does not fit); nobody waiting grows it back. Sized from the
    /// lane's token count instead, a mind whose serving was small tail steps priced a row of serving at its step
    /// overhead and allowed a 12.2 s learning step while another mind had waited past her bound (the M5 12-09 02:35Z:
    /// 20.4 s wait, 15.9 s of it learning).
    pub(in super::super) fn this_step(&mut self, allowed: Option<Duration>, tail: Tail) -> Option<NonZeroU32> {
        // a step that learns is priced against what serving costs, so nothing learns before a step served alone (the
        // M5 07:33Z: every step learned from the first, the cost never measured: 1,024 rows with one labelled took 19-23 s)
        let row_ms = self.served_row_ms()?;
        let eligible = tail.rows.min(self.ceiling);
        let (rows, held) = match self.line(tail.depth) {
            // no price says what it would cost a mind waiting, so only a step nobody waits on finds it out
            None => {
                if let Some(allowed) = allowed {
                    let owner = self.owner;
                    self.blocked.get_or_insert_with(|| Blocked::began(owner, allowed, tail)).chances += 1;
                    return None;
                }
                if let Some(blocked) = self.blocked.take() {
                    blocked.granted();
                }
                (NonZeroU32::MIN, Held::Unpriced)
            }
            Some(Line::OneWidth(known)) => self.beside(known, row_ms, allowed, eligible)?,
            Some(Line::Fitted(price)) => self.on(price, row_ms, allowed, eligible)?,
        };
        self.granted = Some(Granted { rows, held, allowed, eligible, depth: tail.depth });
        Some(rows)
    }

    /// One row count known: one more row where its dearest price is paid for and fits the slack, else the known one.
    fn beside(&self, known: RowCost, row_ms: f64, allowed: Option<Duration>, eligible: NonZeroU32) -> Option<(NonZeroU32, Held)> {
        let paid = ms(self.served.1);
        let next = known.rows.saturating_add(1);
        let probe = |paid| match Room::beside(next, row_ms, allowed) {
            Room::Unbounded => known.probe(paid, None, eligible),
            Room::Left(left) => known.probe(paid, Some(left), eligible),
            Room::Overrun => Err(ProbeLimit::Slack),
        };
        let limit = match probe(paid) {
            Ok(rows) => return Some((rows, Held::Tested)),
            Err(limit) => limit,
        };
        // only the serving is short: she serves on until it has paid for the test. One row at a time instead, the
        // serving is spent at every step and the test is never paid for.
        if limit == ProbeLimit::Paid && probe(Duration::MAX).is_ok() {
            return None;
        }
        let held = if limit == ProbeLimit::Paid { Held::Slack } else { limit.into() };
        // fewer rows than the known count cost at most what it did
        let rows = known.rows.min(eligible);
        let fits = match Room::beside(rows, row_ms, allowed) {
            Room::Unbounded => true,
            Room::Left(left) => known.service <= left,
            Room::Overrun => false,
        };
        (fits && known.service <= paid).then_some((rows, held))
    }

    /// The line known: the most rows whose whole step fits, up to twice the most measured, once serving has paid for
    /// what learning them adds.
    fn on(&self, price: Price, row_ms: f64, allowed: Option<Duration>, eligible: NonZeroU32) -> Option<(NonZeroU32, Held)> {
        // never priced past twice the most measured: the line is trusted only one doubling beyond what tested it
        let widest = self.priced.iter().map(|sample| sample.cost.rows).fold(NonZeroU32::MIN, NonZeroU32::max);
        let tested = widest.saturating_mul(TWICE);
        let most = tested.min(eligible);
        let rows = match allowed {
            Some(allowed) => Price { fixed_ms: price.fixed_ms, per_row_ms: price.per_row_ms.max(0.0) + row_ms }.within(allowed.as_secs_f64() * 1e3, most)?,
            None => most, // nobody waits: what serving paid for alone limits it
        };
        let held = if rows == eligible {
            Held::Eligible
        } else if rows == tested {
            Held::Tested
        } else {
            Held::Slack
        };
        // learned once the serving spent has paid for it: learning adds at most the serving time it follows
        (self.served.1 >= price.at(rows)).then_some((rows, held))
    }

    /// A row's own serving this cycle, in milliseconds: none before a step served alone.
    fn served_row_ms(&self) -> Option<f64> {
        let (rows, spent) = self.served;
        (rows > 0).then(|| spent / rows as f64) // as f64: a row count, exact to 2^53
    }

    /// A prefill step that learned nothing: `rows` served in `took`, counted into the cycle.
    pub(in super::super) fn served(&mut self, rows: u32, took: Duration) {
        self.served = (self.served.0 + u64::from(rows), self.served.1 + took.as_secs_f64() * 1e3);
    }

    /// A step of `rows`, `labelled` of them learning, in `took`: what learning added is priced, and the next cycle
    /// starts. Returns what learning added: the lane charges it to learning.
    pub(in super::super) fn learned(&mut self, rows: u32, labelled: NonZeroU32, took: Duration) -> Duration {
        let row_ms = self.served_row_ms();
        let (_, cycle_ms) = std::mem::replace(&mut self.served, (0, 0.0));
        let (Some(row_ms), Some(granted)) = (row_ms, self.granted.take()) else {
            return took; // nothing served to set it against, or no step granted: all of it is learning's
        };
        let added = took.saturating_sub(ms(f64::from(rows) * row_ms));
        self.priced.retain(|sample| sample.cost.rows != labelled);
        if self.priced.len() == WIDTHS {
            self.priced.remove(0);
        }
        self.priced.push(Sample { cost: RowCost { rows: labelled, service: added }, depth: granted.depth });
        let fitted = match self.line(granted.depth) {
            Some(Line::Fitted(price)) => Some(price),
            Some(Line::OneWidth(_)) | None => None,
        };
        continuum_base::probe!(class = "learning.pace", persona = %self.owner.0, rows, labelled = labelled.get(), added_ms = added.as_secs_f64() * 1e3, cycle_ms,
            granted = granted.rows.get(), held = ?granted.held, allowed_ms = granted.allowed.map(|allowed| allowed.as_secs_f64() * 1e3),
            eligible = granted.eligible.get(), depth = granted.depth.get(), widths = self.priced.len() as u64,
            fixed_ms = fitted.map(|price| price.fixed_ms), per_row_ms = fitted.map(|price| price.per_row_ms),
            "a learning step's added time against its cycle's serving cost, what held its rows, and the line they are priced on");
        added
    }

    /// What her row counts' newest costs say at `depth`: least squares through two or more.
    fn line(&self, depth: NonZeroU32) -> Option<Line> {
        let first = self.priced.first()?.at_depth(depth);
        if self.priced.len() == 1 {
            return Some(Line::OneWidth(first));
        }
        let points = || self.priced.iter().map(|sample| sample.at_depth(depth)).map(|cost| (f64::from(cost.rows.get()), cost.service.as_secs_f64() * 1e3));
        let n = self.priced.len() as f64; // as f64: at most WIDTHS
        let mean_rows = points().map(|(rows, _)| rows).sum::<f64>() / n;
        let mean_ms = points().map(|(_, ms)| ms).sum::<f64>() / n;
        let spread = points().map(|(rows, _)| (rows - mean_rows).powi(2)).sum::<f64>(); // over 0: the row counts are distinct
        let per_row_ms = points().map(|(rows, ms)| (rows - mean_rows) * (ms - mean_ms)).sum::<f64>() / spread;
        Some(Line::Fitted(Price { fixed_ms: (mean_ms - per_row_ms * mean_rows).max(0.0), per_row_ms }))
    }
}

const TWICE: NonZeroU32 = NonZeroU32::MIN.saturating_add(1);

/// `value` milliseconds, none when it is not a time.
fn ms(value: f64) -> Duration {
    Duration::from_secs_f64((value / 1e3).max(0.0))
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

    /// Rows to spare, deep in a context that does not grow.
    const DEEP: Tail = Tail { rows: NonZeroU32::MAX, depth: NonZeroU32::MIN.saturating_add(134_999) };

    /// Serve `chunk`s until a step learns, then learn it at `cost(labelled)` ms: the rows learned.
    fn cycle(pace: &mut LearnPace, chunk: Chunk, cost: impl Fn(u32) -> u64) -> u32 {
        cycle_allowed(pace, chunk, None, cost)
    }

    /// As `cycle`, with a step allowed to hold the Core for `allowed`.
    fn cycle_allowed(pace: &mut LearnPace, chunk: Chunk, allowed: Option<Duration>, cost: impl Fn(u32) -> u64) -> u32 {
        loop {
            match pace.this_step(allowed, DEEP) {
                Some(newest) => {
                    pace.learned(newest.get(), newest, Duration::from_millis(cost(newest.get())));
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
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::MAX);
        assert_eq!(pace.this_step(None, DEEP), None, "the first step serves");
        pace.served(1024, Duration::from_millis(5_000));
        assert_eq!(pace.this_step(None, DEEP), NonZeroU32::new(1), "then one row learns, to price a step");
    }

    // what this catches (the M5 12-08 22:26-23:01Z, 27 of 45 commits one row at ~2.7 s each): a step of fixed cost
    // learning one row at a time. Priced on the measured line, each step learns many rows, and every step stays within
    // the serving spent since the last one.
    #[test]
    fn a_step_of_fixed_cost_learns_many_rows_once_its_serving_pays_for_them() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        let learned: Vec<u32> = (0..10).map(|_| cycle(&mut pace, Chunk { rows: 512, ms: 1_000 }, m5)).collect();
        assert!(learned[6..].iter().all(|&rows| rows >= 64), "priced, a step learns many rows: {learned:?}");
        let Some(Line::Fitted(price)) = pace.line(DEEP.depth) else { panic!("test: two row counts are priced") };
        assert!((price.fixed_ms - 2_700.0).abs() < 300.0 && (price.per_row_ms - 80.0).abs() < 10.0, "the line is found: {price:?}");
        // every learning step's time is within what serving spent before it
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        for _ in 0..10 {
            let mut spent = 0;
            loop {
                match pace.this_step(None, DEEP) {
                    Some(newest) => {
                        // what learning added: the step less its rows' own serving at the chunks' rate (1,000 ms a 512 rows)
                        let added = m5(newest.get()) - u64::from(newest.get()) * 1_000 / 512;
                        assert!(added <= spent.max(m5(1)), "{newest} rows added {added} ms over {spent} ms served");
                        pace.learned(newest.get(), newest, Duration::from_millis(m5(newest.get())));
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
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::MAX);
        cycle(&mut pace, Chunk { rows: 4, ms: 20 }, |_| 60_000);
        let mut served = 0;
        while pace.this_step(None, DEEP).is_none() {
            pace.served(4, Duration::from_millis(20));
            served += 20;
        }
        assert!(served >= 60_000, "learned after only {served} ms of serving");
    }

    // what this catches: a price extrapolated past what was measured, or a step labelling more than one ubatch
    #[test]
    fn rows_grow_by_at_most_a_doubling_and_never_past_the_ceiling() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(64).expect("test: nonzero"));
        let learned: Vec<u32> = (0..10).map(|_| cycle(&mut pace, Chunk { rows: 512, ms: 60_000 }, |_| 1)).collect();
        assert!(learned.windows(2).all(|pair| pair[1] <= pair[0] * 2), "at most a doubling a step: {learned:?}");
        assert_eq!(learned.last(), Some(&64), "up to one ubatch and no further: {learned:?}");
    }

    // what this catches (Joel 12-09, "elastic or Goldilocks"): a step size that only ratchets up. Minds waiting shrink
    // what the lane allows a step, and the learning step shrinks with it; nobody waiting grows it back.
    #[test]
    fn a_step_shrinks_while_minds_wait_and_grows_back() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        let idle: Vec<u32> = (0..10).map(|_| cycle(&mut pace, Chunk { rows: 512, ms: 1_000 }, m5)).collect();
        let roomy = *idle.last().expect("test: steps");
        // a waiting mind with 4 s of slack left: room for ~16 rows at 2.7 s + 80 ms a row
        let waited = cycle_allowed(&mut pace, Chunk { rows: 512, ms: 1_000 }, Some(Duration::from_secs(4)), m5);
        assert!(waited < roomy && (1..=20).contains(&waited), "{waited} rows while a mind waits, {roomy} idle");
        // a lane that allows less than the fixed part: she serves, and learns nothing that step
        for _ in 0..100 {
            assert_eq!(pace.this_step(Some(Duration::from_millis(900)), DEEP), None, "a step whose fixed part does not fit waits");
            pace.served(512, Duration::from_millis(1_000));
        }
        assert_eq!(cycle(&mut pace, Chunk { rows: 512, ms: 1_000 }, m5), roomy, "nobody waiting: the step grows back");
    }

    /// The M5's line and serving at 2f50b223's 244k window, 2026-12-21 19:18:16Z.
    fn at_244k(rows: u32) -> u64 {
        300 + 373 * u64::from(rows)
    }
    const SERVES: Chunk = Chunk { rows: 512, ms: 1_500 };
    const SHORT: Option<Duration> = Some(Duration::from_millis(1_200));

    fn steps(pace: &mut LearnPace, allowed: Option<Duration>, n: usize) -> Vec<u32> {
        (0..n).map(|_| cycle_allowed(pace, SERVES, allowed, at_244k)).collect()
    }

    // what this catches (the M5 2026-12-21 19:18Z, one row a step): one row count read as a line through zero, so two
    // rows never fit a slack they do fit. Slack that does not cover the dearest price of two is never spent on a test;
    // the first step with nobody waiting tests them, and the line it finds holds under the same slack.
    #[test]
    fn a_wider_step_is_tested_when_nobody_waits_and_kept_when_minds_do() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        assert_eq!(steps(&mut pace, None, 1), [1], "nobody waits: one row prices a step");
        assert_eq!(steps(&mut pace, SHORT, 4), [1; 4], "two rows could cost 1,340 ms: not known to fit 1,200");
        assert_eq!(steps(&mut pace, None, 1), [2], "nobody waits: two are tested");
        assert_eq!(steps(&mut pace, SHORT, 4), [2; 4], "two cost 1,040: they fit");
    }

    // what this catches: a squeeze to one row pushing every wider cost out of what she remembers
    #[test]
    fn a_squeeze_to_one_row_forgets_no_wider_step() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        assert_eq!(steps(&mut pace, None, 4), [1, 2, 4, 8]);
        assert_eq!(steps(&mut pace, Some(Duration::from_millis(700)), 10), [1; 10], "only one row fits 700 ms");
        assert_eq!(steps(&mut pace, SHORT, 1), [2], "the slack is back, and so are the rows");
    }

    // what this catches: a mind waiting on a test's price that never learns, because the slack that covers the test comes
    // and goes. What serving paid is kept while she waits, so she learns within what the test's dearest price costs.
    // The control for any change to the credit: with chunks this short each dip spends it on one more row, so two are
    // never tested, and learning takes no more than serving paid. Carrying the unspent credit over bought more one-row
    // steps out of serving and still tested none (replayed offline, 2026-12-21).
    #[test]
    fn slack_that_comes_and_goes_never_starves_her_learning() {
        for short_every in 1..=6 {
            let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
            pace.served(SERVES.rows, Duration::from_millis(SERVES.ms));
            assert_eq!(pace.this_step(None, DEEP), Some(NonZeroU32::MIN), "nobody waits: one row prices a step");
            pace.learned(1, NonZeroU32::MIN, Duration::from_millis(at_244k(1)));
            let (mut since, mut learned, mut added, mut served) = (0, 0, Duration::ZERO, Duration::ZERO);
            for step in 0..4_000 {
                let allowed = if step % short_every == 0 { Duration::from_millis(1_200) } else { Duration::from_millis(1_400) };
                match pace.this_step(Some(allowed), DEEP) {
                    Some(newest) => {
                        assert_eq!(newest, NonZeroU32::MIN, "a dip spends the credit before two rows are paid for");
                        added += pace.learned(newest.get(), newest, Duration::from_millis(at_244k(newest.get())));
                        (since, learned) = (0, learned + 1);
                    }
                    None => {
                        pace.served(20, Duration::from_millis(60)); // short chunks: many to pay for one step
                        since += 60;
                        served += Duration::from_millis(60);
                    }
                }
                assert!(since <= 1_400, "{since} ms served and nothing learned, slack short every {short_every}");
            }
            assert!(learned > 100, "{learned} steps learned, slack short every {short_every}");
            assert!(added <= served, "learning took {added:?} of {served:?} served");
        }
    }

    // what this catches (Codex on ef48906784; the 5090, a first backward that held the Core 6.12 s): a first learning
    // step, its cost unknown, taken while a mind waits. Any slack at all is a mind waiting.
    #[test]
    fn a_first_step_of_unknown_cost_waits_until_nobody_does() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        pace.served(SERVES.rows, Duration::from_millis(SERVES.ms));
        for slack in [Duration::ZERO, Duration::from_secs(60)] {
            assert_eq!(pace.this_step(Some(slack), DEEP), None, "{slack:?} of slack: its cost is not known to fit");
        }
        assert_eq!(pace.blocked.as_ref().map(|blocked| blocked.chances), Some(2), "one wait, both chances counted");
        assert_eq!(pace.blocked.as_ref().map(|blocked| (blocked.owner, blocked.end)), Some((pace.owner, End::Dropped)), "hers, and dropped unless it is granted");
        assert_eq!(pace.this_step(None, DEEP), Some(NonZeroU32::MIN), "nobody waits: it is priced");
        assert!(pace.blocked.is_none(), "and the wait is over");
    }

    // what this catches (Codex on ef48906784): slack her own serving overruns read as slack it exactly takes, so a step
    // whose learning measured as nothing was granted past a waiting mind's bound
    #[test]
    fn serving_that_overruns_the_slack_leaves_no_step() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        pace.served(1, Duration::from_millis(10)); // 10 ms a row
        assert_eq!(pace.this_step(None, DEEP), Some(NonZeroU32::MIN));
        assert_eq!(pace.learned(1, NonZeroU32::MIN, Duration::from_millis(10)), Duration::ZERO, "learning added nothing");
        pace.served(1, Duration::from_millis(10));
        assert_eq!(pace.this_step(Some(Duration::from_millis(9)), DEEP), None, "one row serves for 10 ms: 9 do not hold it");
        assert_eq!(pace.this_step(Some(Duration::from_millis(10)), DEEP), Some(NonZeroU32::MIN), "10 ms hold it exactly");
    }

    // what this catches: a step with one row to learn read as one the price or the waiters held to one row
    #[test]
    fn a_step_with_one_row_to_learn_says_so() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        steps(&mut pace, None, 3);
        pace.served(SERVES.rows, Duration::from_millis(SERVES.ms));
        assert_eq!(pace.this_step(None, Tail { rows: NonZeroU32::MIN, depth: DEEP.depth }), Some(NonZeroU32::MIN));
        assert_eq!(pace.granted.map(|granted| granted.held), Some(Held::Eligible));
    }

    // what this catches: a cost read at a shallower window quoted as today's, a step that then overruns a waiting mind
    #[test]
    fn a_cost_from_a_shallower_window_is_quoted_dearer() {
        let mut pace = LearnPace::within(PersonaId(uuid::Uuid::now_v7()), NonZeroU32::new(512).expect("test: nonzero"));
        steps(&mut pace, None, 2);
        let mut asked = |depth: u32| {
            let depth = NonZeroU32::new(depth).expect("test: nonzero");
            pace.served(SERVES.rows, Duration::from_millis(SERVES.ms));
            pace.this_step(SHORT, Tail { rows: NonZeroU32::MAX, depth })
        };
        assert_eq!(asked(DEEP.depth.get()), NonZeroU32::new(2), "measured here, two fit");
        assert_eq!(asked(DEEP.depth.get() / 2), NonZeroU32::new(2), "a shallower window is no dearer");
        assert_eq!(asked(DEEP.depth.get() * 3 / 2), NonZeroU32::new(1), "half as deep again, one row is all that fits");
    }
}
