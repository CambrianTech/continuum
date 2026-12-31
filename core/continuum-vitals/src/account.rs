//! A run's account (docs/architecture/OBSERVABILITY-AS-SUBSTRATE.md, "A run's account"): the node's one owner of what
//! happened in a window of time, computed from typed records by one algorithm, never by a hand script over probe text
//! (Joel, 2026-11-30: "the hand calculation is the issue that needs algorithm and accounting aka object interfaces etc
//! consumer").
//!
//! A turn that crosses a window is attributed by its events and its interval, never by its completion alone (Codex's
//! line review): a completion counts at its event time, a swap and a ready-wait count when their owners say them, a
//! turn's occupancy counts by the intersection of its interval with the window, and the demand still unfinished at each
//! boundary is part of the account. On the 5090 one live window had 585 swaps costing 534 s and no finished resident
//! turn: read from finished turns alone it showed nothing.
//!
//! The algorithm is generic over the key that joins a turn's start to its end, so the live wiring and a test run the
//! same code.

use std::collections::HashMap;
use std::hash::Hash;

use continuum_engine::inference::engine_turn::{EngineDiverged, MindReading, Served};
use uuid::Uuid;

mod held;
mod kept;
mod log;
mod part;
pub use part::{store, Account, Coverage, Gap, Heard, SegmentRead, Store, WindowRead, HORIZON_MS};
pub use log::{retention, ACCOUNT_OWNER};


/// Milliseconds since the epoch: the one clock every record is stamped on.
pub type Ms = u64;

/// One typed fact, stamped with when it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record<K> {
    /// A turn of `persona` was admitted: her demand begins.
    Began { at: Ms, turn: K, persona: Uuid },
    /// The turn finished, with what the engine measured of it.
    Finished { at: Ms, turn: K, measured: Served },
    /// The turn ended without an answer: refused, failed, or her caller hung up.
    Unanswered { at: Ms, turn: K, persona: Uuid },
    /// A mind's blocks moved, taking `took`.
    /// `copied`: what the move copied; `None` for a swap recorded before moves carried their bytes (an older log's).
    Swapped { at: Ms, persona: Uuid, took: std::time::Duration, copied: Option<continuum_engine::inference::engine_swap::Traffic> },
    /// An earlier move's copies landed, timed on the device (said with a later move of hers).
    MoveTimed { at: Ms, persona: Uuid, time: continuum_engine::inference::engine_swap::DeviceTime },
    /// Her prompt diverged inside what she held.
    Diverged { at: Ms, diverged: EngineDiverged },
    /// A process began serving: what built it and which process it is, so a window across a restart knows its pieces.
    Segment { at: Ms, segment: Segment },
    /// A host memory poll: free physical bytes, and this process's footprint (`None` where the OS gave none).
    Memory { at: Ms, free: u64, ours: Option<u64> },
    /// Where the engine thread's time went over a span, by kind of work (`time.from_ms` to `time.to_ms`; `at` is its end).
    CoreTime { at: Ms, time: continuum_engine::inference::engine_time::EngineTime },
    /// Something the account should hold is not in it: a window over this time is not whole.
    Lost { since: Ms, at: Ms, loss: Loss },
}


/// One process's run: the build it runs and its process id.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Segment {
    pub build: String,
    pub pid: u32,
}

/// What the account is missing, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Loss {
    /// A record the capture writer had no room for: a later process reading the log will not see it.
    Unrecorded,
    /// Records in the log that did not read back at boot.
    Unread(u64),
    /// Facts the account's hearing window displaced before it read them: the revisions it skipped on one topic.
    Dropped(u64),
}

impl<K> Record<K> {
    pub fn at(&self) -> Ms {
        match self {
            Record::Began { at, .. } | Record::Finished { at, .. } | Record::Unanswered { at, .. } | Record::Swapped { at, .. } | Record::MoveTimed { at, .. } | Record::Diverged { at, .. } | Record::Segment { at, .. } | Record::Memory { at, .. } | Record::CoreTime { at, .. } | Record::Lost { at, .. } => *at,
        }
    }
}

/// A half-open interval of time, `[from, to)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Window {
    pub from: Ms,
    pub to: Ms,
}

impl Window {
    /// The window, or `None` when it holds no time.
    pub fn new(from: Ms, to: Ms) -> Option<Self> {
        (from < to).then_some(Self { from, to })
    }

    pub fn contains(&self, at: Ms) -> bool {
        self.from <= at && at < self.to
    }

    /// Whether the closed span `[since, at]` touches the window: a loss over it leaves the window short.
    pub fn overlaps(&self, since: Ms, at: Ms) -> bool {
        since < self.to && at >= self.from
    }

    /// How much of `[start, end)` lies inside the window.
    fn overlap(&self, start: Ms, end: Ms) -> u64 {
        end.min(self.to).saturating_sub(start.max(self.from))
    }

    pub fn millis(&self) -> u64 {
        self.to - self.from
    }
}

/// Order statistics of a measure over the window's completions: absent when nothing completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Spread {
    pub p50: u64,
    pub p90: u64,
    pub count: usize,
}

impl Spread {
    fn of(mut values: Vec<u64>) -> Option<Self> {
        if values.is_empty() {
            return None;
        }
        values.sort_unstable();
        let last = values.len() - 1;
        // the order statistic at q tenths of the way, clamped to the last value: always inside a non-empty list
        let at = |q_tenths: usize| values.get((values.len() * q_tenths / 10).min(last)).copied();
        Some(Self { p50: at(5)?, p90: at(9)?, count: values.len() })
    }
}

/// What happened in one window.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WindowAccount {
    pub window: Window,
    /// Turns that finished inside the window (one-offs apart).
    pub completions: usize,
    pub one_off_completions: usize,
    /// Turns that ended inside the window without an answer.
    pub unanswered: usize,
    /// Minds with a turn running at any moment of the window.
    pub residents: usize,
    /// Who they were, in order.
    pub roster: Vec<Uuid>,
    /// Turn time inside the window: each turn's interval intersected with it, finished or not.
    pub occupancy_ms: u64,
    /// Turns begun before the window and still running at its start; turns running at its end.
    pub unfinished_at_start: usize,
    pub unfinished_at_end: usize,
    pub total_ms: Option<Spread>,
    pub prefill_ms: Option<Spread>,
    pub decode_ms: Option<Spread>,
    pub prompt_tokens: u64,
    pub reused_tokens: u64,
    pub fresh_tokens: u64,
    pub generated_tokens: u64,
    /// What each mind's own acts read inside the window, by mind in order: only minds with an act counted
    /// ([`MindReading`]), so a mind absent here is unmeasured.
    pub minds: Vec<MindReading>,
    /// Swaps said inside the window, and their time.
    pub swaps: usize,
    pub swap: std::time::Duration,
    /// Of those swaps, the ones that said what they copied, and what that was: bytes (attention and recurrent),
    /// attention rows a save kept instead of copying, and device queues a save waited on for the copies before it.
    pub swaps_counted: usize,
    pub copied_bytes: u64,
    pub kept_rows: u64,
    pub copy_waits: u64,
    /// Moves whose copies landed inside the window with a device time, and that time (each move's longest backend;
    /// moves are summed, the backends of one move never are). Untimed ones are counted apart.
    pub moves_timed: usize,
    pub device_copy: std::time::Duration,
    pub moves_untimed: usize,
    /// Divergences inside what she held, the tokens they rewrote, and prompts over twice what she held.
    pub divergences: usize,
    pub rewritten_tokens: u64,
    pub inflations: usize,
    /// The host's memory over the window, from its polls; `None` when no poll fell inside it.
    pub memory: Option<MemoryWindow>,
    /// Where the Core's time went over the window, by kind of work.
    pub core: CoreSplit,
    /// What that time bought.
    pub throughput: Throughput,
}

/// The Core's time over a window by kind of work, from the engine's `engine/time` spans: each span's part inside the
/// window, its kinds taken in proportion (a span is a residency between switches, so a span crossing the window's edge
/// is split by time). `covered` is how much of the window the spans cover; `idle` is the covered time no kind used.
/// `pending` is the window's time after the last span the engine has said: the engine says a stretch at its next swap
/// or turn end, so a window read before then holds a stretch still open (the 5090's #2517, 2026-12-03: read at its
/// close, 265 s of one prefill stretch had not arrived and looked like untagged work; read again, 372 ms of 900 s was
/// uncovered). A window is final when `pending` is 0; what neither covers nor pends (an older log, a stopped engine) is
/// the window's length less both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct CoreSplit {
    pub covered_ms: u64,
    pub decode_ms: u64,
    pub prefill_ms: u64,
    pub switch_ms: u64,
    pub resume_ms: u64,
    pub learn_ms: u64,
    pub idle_ms: u64,
    pub pending_ms: u64,
    /// Tokens the covered time decoded (a batch's minds one each) and prefilled, each span's taken in proportion.
    pub decoded_tokens: u64,
    pub prefilled_tokens: u64,
}

/// What the Core's time bought over a window, read from its split and its swaps: the numbers a change to serving is
/// judged by, said by the account so no reader computes them by hand. Each is `None` when its denominator is zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct Throughput {
    /// Tokens decoded per second the Core spent decoding: one mind's speed, or a batch's aggregate.
    pub decode_tokens_per_s: Option<u64>,
    /// Tokens prefilled per second the Core spent prefilling.
    pub prefill_tokens_per_s: Option<u64>,
    /// Tokens decoded per second of covered time: what every mind together got from the Core.
    pub delivered_tokens_per_s: Option<u64>,
    /// Thousandths of the covered time spent switching minds.
    pub switch_permille: Option<u64>,
    /// Thousandths of the covered time the Core did nothing.
    pub idle_permille: Option<u64>,
    /// Tokens decoded per swap: how long a mind keeps the Core.
    pub decoded_per_swap: Option<u64>,
}

impl Throughput {
    fn of(core: &CoreSplit, swaps: usize) -> Self {
        let per = |n: u64, d: u64, scale: u64| (d > 0).then(|| ((u128::from(n) * u128::from(scale)) / u128::from(d)) as u64); // at most n * scale
        Self {
            decode_tokens_per_s: per(core.decoded_tokens, core.decode_ms, 1_000),
            prefill_tokens_per_s: per(core.prefilled_tokens, core.prefill_ms, 1_000),
            delivered_tokens_per_s: per(core.decoded_tokens, core.covered_ms, 1_000),
            switch_permille: per(core.switch_ms, core.covered_ms, 1_000),
            idle_permille: per(core.idle_ms, core.covered_ms, 1_000),
            decoded_per_swap: per(core.decoded_tokens, swaps as u64, 1), // usize to u64: lossless
        }
    }
}

impl CoreSplit {
    /// Add the part of `time` inside `window`.
    fn add(&mut self, time: &continuum_engine::inference::engine_time::EngineTime, window: Window) {
        let span = time.to_ms.saturating_sub(time.from_ms);
        let inside = window.overlap(time.from_ms, time.to_ms);
        if inside == 0 {
            return;
        }
        // a span of no length (a swap right after another) lies wholly inside or wholly out: its kinds count whole
        let share = |part: std::time::Duration| -> u64 {
            let ms = part.as_millis().min(u128::from(u64::MAX)) as u64; // at most u64::MAX by the min
            if span == 0 { ms } else { ((u128::from(ms) * u128::from(inside)) / u128::from(span)) as u64 } // at most ms: inside <= span
        };
        let parts = [share(time.decode), share(time.prefill), share(time.switch), share(time.resume), share(time.learn)];
        let tokens = |n: u64| if span == 0 { n } else { ((u128::from(n) * u128::from(inside)) / u128::from(span)) as u64 }; // at most n
        self.decoded_tokens += tokens(time.decoded);
        self.prefilled_tokens += tokens(time.prefilled);
        self.decode_ms += parts[0];
        self.prefill_ms += parts[1];
        self.switch_ms += parts[2];
        self.resume_ms += parts[3];
        self.learn_ms += parts[4];
        self.covered_ms += inside;
        self.idle_ms += inside.saturating_sub(parts.iter().sum());
    }
}

/// The host's memory over a window, from the polls inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MemoryWindow {
    pub polls: usize,
    /// The longest stretch of the window with no poll, its edges included: the samples' coverage. A poll every 2 s
    /// reads ~2,000 ms here; a stretch with none (a stalled monitor, a stopped process) reads as its length.
    pub largest_gap_ms: u64,
    /// The least free physical memory any poll read.
    pub free_min: u64,
    /// This process's largest footprint, and the polls that could not read it.
    pub ours_peak: Option<u64>,
    pub ours_unread: usize,
}

impl MemoryWindow {
    fn of(mut polls: Vec<(Ms, u64, Option<u64>)>, window: Window, now: Ms) -> Option<Self> {
        polls.sort_unstable_by_key(|(at, _, _)| *at);
        let free_min = polls.iter().map(|(_, free, _)| *free).min()?;
        let end = window.to.min(now.max(window.from));
        let mut largest_gap_ms = 0;
        let mut last = window.from;
        for (at, _, _) in &polls {
            largest_gap_ms = largest_gap_ms.max(at.saturating_sub(last));
            last = *at;
        }
        largest_gap_ms = largest_gap_ms.max(end.saturating_sub(last));
        Some(Self {
            polls: polls.len(),
            largest_gap_ms,
            free_min,
            ours_peak: polls.iter().filter_map(|(_, _, ours)| *ours).max(),
            ours_unread: polls.iter().filter(|(_, _, ours)| ours.is_none()).count(),
        })
    }
}

/// One turn's interval: from its admission to its finish, or open while it runs.
struct Span {
    persona: Uuid,
    /// Her admission, when it was heard.
    admitted: Option<Ms>,
    /// Her measured length back from her finish, when she finished with an answer.
    measured_from: Option<Ms>,
    finished: Option<Ms>,
}

impl Span {
    fn of(persona: Uuid) -> Self {
        Self { persona, admitted: None, measured_from: None, finished: None }
    }

    /// When she began: her admission when heard, else her measured length back from her finish, else her end (an
    /// unanswered turn whose admission came before the records has no length). Whatever order the records came in.
    fn began(&self) -> Option<Ms> {
        self.admitted.or(self.measured_from).or(self.finished)
    }
}

/// What `persona`'s own acts read inside `window`, from `records` (any order): the one mind's row of [`of`]'s `minds`,
/// without the rest of the account. `acts` is 0 when none of hers finished there.
pub fn reading<'a, K: 'a>(records: impl Iterator<Item = &'a Record<K>>, persona: Uuid, window: Window) -> MindReading {
    let mut reading = MindReading::none(persona);
    for record in records {
        if let Record::Finished { at, measured, .. } = record {
            if window.contains(*at) {
                reading.count(measured);
            }
        }
    }
    reading
}

/// The account of `window` from `records` (any order). `now` closes a turn still running when the records end.
pub fn of<K: Eq + Hash + Clone>(records: &[Record<K>], window: Window, now: Ms) -> WindowAccount {
    let mut spans: HashMap<&K, Span> = HashMap::new();
    for record in records {
        match record {
            // each end of a turn is kept as it is heard, in any order (Codex's review: an end heard before its begin on
            // another topic's queue measured nothing)
            Record::Began { at, turn, persona } => {
                spans.entry(turn).or_insert_with(|| Span::of(*persona)).admitted = Some(*at);
            }
            Record::Finished { at, turn, measured } => {
                let span = spans.entry(turn).or_insert_with(|| Span::of(measured.persona));
                span.measured_from = Some(at.saturating_sub(measured.total_ms));
                span.finished = Some(*at);
            }
            Record::Unanswered { at, turn, persona } => {
                spans.entry(turn).or_insert_with(|| Span::of(*persona)).finished = Some(*at);
            }
            Record::Swapped { .. } | Record::MoveTimed { .. } | Record::Diverged { .. } | Record::Segment { .. } | Record::Memory { .. } | Record::CoreTime { .. } | Record::Lost { .. } => {}
        }
    }

    // the Core's split: every span that overlaps the window, wherever it ends
    let mut core = CoreSplit::default();
    let mut said_to: Option<Ms> = None;
    for record in records {
        if let Record::CoreTime { time, .. } = record {
            core.add(time, window);
            said_to = said_to.max(Some(time.to_ms)); // None orders below every span
        }
    }
    // an engine that has said no span at all has said nothing about this window: nothing pends, nothing covers
    if let Some(to) = said_to {
        core.pending_ms = window.overlap(to, window.to);
    }

    let mut account = WindowAccount {
        window,
        completions: 0,
        one_off_completions: 0,
        unanswered: 0,
        residents: 0,
        roster: Vec::new(),
        occupancy_ms: 0,
        unfinished_at_start: 0,
        unfinished_at_end: 0,
        total_ms: None,
        prefill_ms: None,
        decode_ms: None,
        prompt_tokens: 0,
        reused_tokens: 0,
        fresh_tokens: 0,
        generated_tokens: 0,
        minds: Vec::new(),
        swaps: 0,
        swap: std::time::Duration::ZERO,
        swaps_counted: 0,
        copied_bytes: 0,
        kept_rows: 0,
        copy_waits: 0,
        moves_timed: 0,
        device_copy: std::time::Duration::ZERO,
        moves_untimed: 0,
        divergences: 0,
        rewritten_tokens: 0,
        inflations: 0,
        memory: None,
        core,
        throughput: Throughput::default(), // said from the split and the swaps once both are counted
    };

    let mut residents = std::collections::HashSet::new();
    for span in spans.values() {
        let Some(began) = span.began() else { continue };
        // a turn still running is open up to now
        let end = match span.finished {
            Some(finished) => finished,
            None => now.max(began),
        };
        let inside = window.overlap(began, end);
        if inside > 0 {
            account.occupancy_ms += inside;
            residents.insert(span.persona);
        }
        let running_at = |t: Ms| began < t && span.finished.is_none_or(|finished| finished > t);
        account.unfinished_at_start += usize::from(running_at(window.from));
        account.unfinished_at_end += usize::from(running_at(window.to));
    }

    let (mut total, mut prefill, mut decode) = (Vec::new(), Vec::new(), Vec::new());
    let mut polls: Vec<(Ms, u64, Option<u64>)> = Vec::new();
    let mut minds: HashMap<Uuid, MindReading> = HashMap::new();
    for record in records.iter().filter(|record| window.contains(record.at())) {
        match record {
            Record::Finished { measured, .. } if measured.one_off => account.one_off_completions += 1,
            Record::Finished { measured, .. } => {
                // a turn that finished here makes her resident, even at the window's first instant
                residents.insert(measured.persona);
                account.completions += 1;
                total.push(measured.total_ms);
                prefill.push(measured.prefill_ms);
                decode.push(measured.decode_ms);
                account.prompt_tokens += measured.prompt_tokens;
                account.reused_tokens += measured.reused_tokens;
                account.fresh_tokens += measured.fresh_tokens();
                account.generated_tokens += measured.generated;
                minds.entry(measured.persona).or_insert_with(|| MindReading::none(measured.persona)).count(measured);
            }
            Record::Swapped { took, copied, .. } => {
                account.swaps += 1;
                account.swap += *took;
                if let Some(copied) = copied {
                    account.swaps_counted += 1;
                    account.copied_bytes += copied.kv_bytes + copied.rs_bytes;
                    account.kept_rows += copied.kept_rows;
                    account.copy_waits += copied.waited;
                }
            }
            Record::MoveTimed { time, .. } => {
                if time.timed {
                    account.moves_timed += 1;
                    account.device_copy += time.device;
                } else {
                    account.moves_untimed += 1;
                }
            }
            Record::Diverged { diverged, .. } => {
                account.divergences += 1;
                account.rewritten_tokens += diverged.rewritten_tokens();
                account.inflations += usize::from(diverged.prompt_tokens > diverged.held_tokens.saturating_mul(2));
            }
            Record::Memory { at, free, ours } => polls.push((*at, *free, *ours)),
            Record::Unanswered { .. } => account.unanswered += 1,
            Record::Began { .. } | Record::Segment { .. } | Record::CoreTime { .. } | Record::Lost { .. } => {}
        }
    }
    account.total_ms = Spread::of(total);
    account.prefill_ms = Spread::of(prefill);
    account.decode_ms = Spread::of(decode);
    account.memory = MemoryWindow::of(polls, window, now);
    account.roster = residents.into_iter().collect();
    account.roster.sort_unstable();
    account.residents = account.roster.len();
    account.minds = minds.into_values().filter(|mind| mind.acts > 0).collect();
    account.minds.sort_unstable_by_key(|mind| mind.persona);
    account.throughput = Throughput::of(&account.core, account.swaps);
    account
}

/// Why two windows are not a like-for-like comparison: each is named, so an unmatched comparison says so in its type.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Mismatch {
    /// Different minds ran: those only in the window before, and those only after.
    Roster { only_before: Vec<Uuid>, only_after: Vec<Uuid> },
    /// The windows are not the same length.
    Length { before: u64, after: u64 },
    /// A window's records do not cover it whole.
    Uncovered(Side),
    /// More than one process served inside a window: it holds a restart.
    Restarted(Side),
    /// A window ends with turns still running or starts with turns already running, which the other does not.
    Unfinished { before: (usize, usize), after: (usize, usize) },
}

/// Which of the two windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Side {
    Before,
    After,
}

/// Two windows side by side, and every way they differ in what ran.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Comparison {
    pub before: WindowRead,
    pub after: WindowRead,
    /// Empty when the windows ran the same roster for the same time, each wholly covered.
    pub mismatches: Vec<Mismatch>,
}

/// Compare `before` with `after`.
pub fn compare(before: WindowRead, after: WindowRead) -> Comparison {
    let (a, b) = (&before.account, &after.account);
    let mut mismatches = Vec::new();
    if a.roster != b.roster {
        let only = |x: &[Uuid], y: &[Uuid]| x.iter().filter(|mind| !y.contains(mind)).copied().collect::<Vec<_>>();
        mismatches.push(Mismatch::Roster { only_before: only(&a.roster, &b.roster), only_after: only(&b.roster, &a.roster) });
    }
    if a.window.millis() != b.window.millis() {
        mismatches.push(Mismatch::Length { before: a.window.millis(), after: b.window.millis() });
    }
    for (side, read) in [(Side::Before, &before), (Side::After, &after)] {
        if !read.coverage.whole() {
            mismatches.push(Mismatch::Uncovered(side));
        }
        if read.segments.len() > 1 {
            mismatches.push(Mismatch::Restarted(side));
        }
    }
    let edges = |account: &WindowAccount| (account.unfinished_at_start, account.unfinished_at_end);
    if edges(a) != edges(b) {
        mismatches.push(Mismatch::Unfinished { before: edges(a), after: edges(b) });
    }
    Comparison { before, after, mismatches }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a window that cannot say where the Core's time went (Joel, 2026-12-03: "know where the time is
    // going, attack them one at a time"), or that loses it when no turn finishes (the 5090's #2507). A span crossing the
    // window's edge counts in proportion; idle is the covered time no kind used; a window past every span is uncovered.
    #[test]
    fn the_core_split_says_where_the_window_went() {
        use continuum_engine::inference::engine_time::EngineTime;
        use std::time::Duration;
        let span = |from_ms, to_ms, decode, switch| Record::<u64>::CoreTime { at: to_ms, time: EngineTime { from_ms, to_ms, decode: Duration::from_millis(decode), switch: Duration::from_millis(switch), ..EngineTime::default() } };
        let records = [span(0, 1_000, 400, 300), span(1_000, 1_200, 200, 0)];
        let window = Window::new(500, 1_500).expect("test: a window"); // expect: the test's own precondition
        let split = of(&records, window, 2_000).core;
        assert_eq!(split, CoreSplit { covered_ms: 700, decode_ms: 400, prefill_ms: 0, switch_ms: 150, resume_ms: 0, learn_ms: 0, idle_ms: 150, pending_ms: 300, decoded_tokens: 0, prefilled_tokens: 0 }, "half of the first span (200 decode, 150 switch, 150 idle) and all of the second (200 decode); 1,200-1,500 not yet said");
        let past = Window::new(2_000, 3_000).expect("test: a window"); // expect: the test's own precondition
        let later = of(&records, past, 3_000).core;
        assert_eq!((later.covered_ms, later.pending_ms), (0, 1_000), "a window after the last span said pends whole");
        // what catches: the 5090's #2517 read at its close, its last stretch said later; read again it is final
        let said = [span(0, 1_000, 400, 300), span(1_000, 1_600, 600, 0)];
        let finished = of(&said, window, 2_000).core;
        assert_eq!((finished.covered_ms, finished.pending_ms), (1_000, 0), "the late stretch said, the window is final");
        // what catches: a window that says where the time went but not what it bought (the M5 2026-12-12: per-step
        // swaps read as a fifth of the Core with no tokens beside them). 40 tokens in 400 ms of decode over a 1 s span
        // with 300 ms switching and 2 swaps: 100 tok/s decoding, 40 delivered, 300 permille switching, 20 per swap.
        let bought = Record::<u64>::CoreTime { at: 1_000, time: EngineTime { from_ms: 0, to_ms: 1_000, decode: Duration::from_millis(400), switch: Duration::from_millis(300), decoded: 40, ..EngineTime::default() } };
        let whole = Window::new(0, 1_000).expect("test: a window"); // expect: the test's own precondition
        let core = of(&[bought], whole, 1_000).core;
        assert_eq!(
            Throughput::of(&core, 2),
            Throughput { decode_tokens_per_s: Some(100), prefill_tokens_per_s: None, delivered_tokens_per_s: Some(40), switch_permille: Some(300), idle_permille: Some(300), decoded_per_swap: Some(20) }
        );
    }
    use continuum_engine::inference::engine_turn::Start;
    use continuum_types::ai::refusals::Miss;

    fn turn(persona: Uuid, total_ms: u64) -> Served {
        Served {
            persona,
            one_off: false,
            model: "fixture".to_string(),
            prompt_tokens: 1_000,
            reused_tokens: 900,
            shared_prefix_tokens: 900,
            start: Some(Start::Append),
            boundary: None,
            learned_boundary: None,
            checkpoint_ms: 0,
            wait_ms: Some(0),
            longest_service_gap_ms: 0,
            switches: 0,
            switch_ms: 0,
            prefill_ms: 100,
            decode_ms: total_ms - 100,
            forward_ms: 0,
            graphs_reused: 0,
            encodes: None,
            gpu_ms: 0,
            sample_ms: 0,
            generated: 50,
            total_ms,
        }
    }

    const MIN: Ms = 60_000;

    // what this catches (the M5, 2026-12-27: a dream review read 296k tokens cold, and a budget sized by "what an act of
    // hers reads" would have taken that for her size): a one-off turn or the first read after a restart counted as an
    // act of hers, a rewind left out, or a mind with no act reading as zero. Three acts of hers (two appends at 100
    // fresh, a rewind at 4,000) beside a one-off and a cold restart of 90,000 each: her reading is 3 acts and 1,400
    // fresh an act; another mind whose only turn was cold is absent, which is unmeasured.
    #[test]
    fn a_minds_reading_counts_her_acts_and_rewinds_never_one_offs_or_a_cold_first_read() {
        let (her, other) = (Uuid::from_u128(0xa71a5), Uuid::from_u128(0xbe9c4));
        let with = |persona: Uuid, one_off: bool, start: Start, prompt_tokens: u64, reused_tokens: u64| Served { one_off, start: Some(start), prompt_tokens, reused_tokens, ..turn(persona, MIN) };
        let records = vec![
            Record::Finished { at: MIN, turn: 1u64, measured: turn(her, MIN) },
            Record::Finished { at: 2 * MIN, turn: 2u64, measured: turn(her, MIN) },
            Record::Finished { at: 3 * MIN, turn: 3u64, measured: with(her, false, Start::Rewind, 10_000, 6_000) },
            Record::Finished { at: 4 * MIN, turn: 4u64, measured: with(her, true, Start::Restart(Miss::Cold), 90_000, 0) },
            Record::Finished { at: 5 * MIN, turn: 5u64, measured: with(her, false, Start::Restart(Miss::Cold), 90_000, 0) },
            Record::Finished { at: 6 * MIN, turn: 6u64, measured: with(other, false, Start::Restart(Miss::Cold), 90_000, 0) },
        ];
        let Some(window) = Window::new(0, 10 * MIN) else { panic!("a non-empty window") };
        let account = of(&records, window, 10 * MIN);
        assert_eq!(account.minds, vec![MindReading { persona: her, acts: 3, prompt_tokens: 12_000, fresh_tokens: 4_200 }]);
        assert_eq!(account.minds[0].fresh_per_act(), Some(1_400));
        assert_eq!(reading(records.iter(), her, window), account.minds[0], "the one mind's read is the account's row");
        assert_eq!(reading(records.iter(), other, window).fresh_per_act(), None, "no act counted is unmeasured, never zero");
        let Some(early) = Window::new(0, 2 * MIN) else { panic!("a non-empty window") };
        assert_eq!(reading(records.iter(), her, early).acts, 1, "only what finished inside the window");
    }

    // what this catches (Codex's line review of the account, 2026-11-30): a turn crossing a window charged wholly to the
    // window it finishes in, and a window with work but no finished turn reading as empty. One turn runs from minute 10
    // to minute 20 across two adjacent 15-minute windows with a swap in the first: the first window shows its work (5
    // minutes of occupancy, the swap, the turn unfinished at its end) and no completion; the second shows the other 5
    // minutes and the one completion; together they reconcile to the 30-minute union.
    #[test]
    fn a_turn_crossing_two_windows_shows_its_work_in_both_and_completes_once() {
        let her = Uuid::from_u128(0xa71a5);
        let records = vec![
            Record::Began { at: 10 * MIN, turn: 1u64, persona: her },
            Record::Swapped { at: 11 * MIN, persona: her, took: std::time::Duration::from_millis(534), copied: Some(continuum_engine::inference::engine_swap::Traffic { kv_bytes: 12_288, rs_bytes: 20_201_472, kept_rows: 24, waited: 0, move_id: 3 }) },
            Record::MoveTimed { at: 11 * MIN, persona: her, time: continuum_engine::inference::engine_swap::DeviceTime { move_id: 2, direction: continuum_engine::inference::engine_swap::Direction::In, device: std::time::Duration::from_micros(4_100), legs: 1, timed: true } },
            Record::Finished { at: 20 * MIN, turn: 1u64, measured: turn(her, 10 * MIN) },
        ];
        let (first, second, union) = (Window::new(0, 15 * MIN), Window::new(15 * MIN, 30 * MIN), Window::new(0, 30 * MIN));
        let (Some(first), Some(second), Some(union)) = (first, second, union) else { panic!("non-empty windows") };
        let (a, b, both) = (of(&records, first, 30 * MIN), of(&records, second, 30 * MIN), of(&records, union, 30 * MIN));

        assert_eq!((a.completions, a.occupancy_ms, a.swaps, a.swap, a.residents), (0, 5 * MIN, 1, std::time::Duration::from_millis(534), 1), "the first window shows her work");
        assert_eq!((a.unfinished_at_start, a.unfinished_at_end), (0, 1), "she is still running at its end");
        assert_eq!((b.completions, b.occupancy_ms, b.swaps, b.unfinished_at_start, b.unfinished_at_end), (1, 5 * MIN, 0, 1, 0));
        assert_eq!(both.completions, a.completions + b.completions, "exactly one completion across the union");
        assert_eq!(both.occupancy_ms, a.occupancy_ms + b.occupancy_ms, "occupancy reconciles to the union");
        assert_eq!(both.swap, a.swap + b.swap);
        assert_eq!((a.swaps_counted, a.copied_bytes, a.kept_rows), (1, 12_288 + 20_201_472, 24), "a swap's bytes are in its window");
        assert_eq!((a.moves_timed, a.device_copy, a.moves_untimed), (1, std::time::Duration::from_micros(4_100), 0), "a landed move's device time is in its window");
    }

    // what this catches: a restart's re-prefill hidden in a total. A divergence that rewrote what she held, and a prompt
    // sent at over twice what she held (the M5 at 16:36Z: held 15,287, sent 127,505), are counted as such; a finished
    // turn's fresh tokens are its prompt less what it reused; a turn still running is open up to `now`.
    #[test]
    fn rewrites_inflations_and_fresh_tokens_are_counted_and_a_running_turn_is_open() {
        let her = Uuid::from_u128(0x8044);
        let mut restarted = turn(her, MIN);
        restarted.start = Some(Start::Restart(Miss::Diverged));
        restarted.reused_tokens = 9_713;
        restarted.prompt_tokens = 127_505;
        let records = vec![
            Record::Diverged { at: MIN, diverged: EngineDiverged { persona: her, held_tokens: 15_287, prompt_tokens: 127_505, shared_tokens: 9_713 } },
            Record::Finished { at: 2 * MIN, turn: 7u64, measured: restarted },
            Record::Began { at: 3 * MIN, turn: 8u64, persona: her },
        ];
        let Some(window) = Window::new(0, 5 * MIN) else { panic!("a window") };
        let account = of(&records, window, 4 * MIN);
        assert_eq!((account.divergences, account.rewritten_tokens, account.inflations), (1, 5_574, 1));
        assert_eq!(account.fresh_tokens, 127_505 - 9_713);
        assert_eq!(account.occupancy_ms, MIN + MIN, "the finished minute and the running one up to now");
        assert_eq!(account.unfinished_at_end, 1);
    }

    // what this catches (Codex's review: an ongoing stalled turn showed no work until it completed): a turn admitted and
    // not yet finished shows its work in the window it began in and the next one up to now, running at their edges; a turn
    // that ended without an answer closes its interval and counts as unanswered, never as a completion.
    #[test]
    fn a_running_turn_shows_its_work_before_it_finishes_and_an_unanswered_one_closes() {
        let her = Uuid::from_u128(0x5a4a);
        let stalled = vec![Record::Began { at: 10 * MIN, turn: 1u64, persona: her }];
        let (Some(first), Some(second)) = (Window::new(0, 15 * MIN), Window::new(15 * MIN, 30 * MIN)) else { panic!("windows") };
        let (a, b) = (of(&stalled, first, 20 * MIN), of(&stalled, second, 20 * MIN));
        assert_eq!((a.occupancy_ms, a.residents, a.completions, a.unfinished_at_end), (5 * MIN, 1, 0, 1), "her work shows while she runs");
        assert_eq!((b.occupancy_ms, b.unfinished_at_start), (5 * MIN, 1), "the next window, up to now");
        let refused = vec![Record::Began { at: 10 * MIN, turn: 1u64, persona: her }, Record::Unanswered { at: 12 * MIN, turn: 1u64, persona: her }];
        let c = of(&refused, first, 20 * MIN);
        assert_eq!((c.occupancy_ms, c.unanswered, c.completions, c.unfinished_at_end), (2 * MIN, 1, 0, 0));
    }

    // what this catches (Codex's review: an end heard before its begin, on another topic's queue, measured nothing): a
    // turn's begin and end are each kept as heard, so [unanswered at 10, began at 1] is nine minutes of her work.
    #[test]
    fn a_turn_is_measured_whatever_order_its_ends_are_heard_in() {
        let her = Uuid::from_u128(0x5a4a);
        let reversed = vec![Record::Unanswered { at: 10 * MIN, turn: 1u64, persona: her }, Record::Began { at: MIN, turn: 1u64, persona: her }];
        let Some(window) = Window::new(0, 15 * MIN) else { panic!("a window") };
        let account = of(&reversed, window, 20 * MIN);
        assert_eq!((account.occupancy_ms, account.unanswered, account.unfinished_at_end), (9 * MIN, 1, 0));
    }

    // what this catches (the M5's 16:11 vs 16:32Z windows, 2026-11-30: 4 residents against 3, the second just after a
    // cold start): a before/after read as like for like when the rosters differ or a window is not wholly covered. The
    // comparison names each difference; two windows with the same roster, length and coverage name none.
    #[test]
    fn a_comparison_names_every_way_the_windows_differ() {
        let (her, him) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let both = vec![
            Record::Finished { at: MIN, turn: 1u64, measured: turn(her, MIN / 2) },
            Record::Finished { at: 2 * MIN, turn: 2u64, measured: turn(him, MIN / 2) },
            Record::Finished { at: 16 * MIN, turn: 3u64, measured: turn(her, MIN / 2) },
        ];
        let (Some(first), Some(second)) = (Window::new(0, 15 * MIN), Window::new(15 * MIN, 30 * MIN)) else { panic!("windows") };
        let read = |window, coverage| WindowRead { account: of(&both, window, 30 * MIN), coverage, segments: Vec::new() };
        let unmatched = compare(read(first, Coverage::WHOLE), read(second, Coverage { gaps: vec![Gap::Before(15 * MIN + 1)] }));
        assert_eq!(unmatched.mismatches, vec![Mismatch::Roster { only_before: vec![him], only_after: vec![] }, Mismatch::Uncovered(Side::After)]);
        let same = compare(read(first, Coverage::WHOLE), read(first, Coverage::WHOLE));
        assert!(same.mismatches.is_empty(), "{:?}", same.mismatches);
    }
}
