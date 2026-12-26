//! The citizens' health LEDGER: what each mind did this hour (acts, writes, verdicts, lane
//! grants, learning, moves), fed at the mind's own seams and read by the hourly health tick
//! (`modules::citizen_health`). The facts are the mind's, so they live in the mind ring; the
//! service module that snapshots, judges and speaks them stays in the surface.

use continuum_base::time::EpochMs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub mod engine_hour;
pub mod learning;
pub use engine_hour::{EngineHour, EngineSeen, Unobserved};
pub use learning::{learning_terms, CreditOutcome, CreditOutcomeCounts, LearningHour, ReviewQueue};

/// One hour: long enough for a fair sample of a roster that gets a lane every few
/// minutes, short enough that a starved evening is caught before it is a night.
pub const HEALTH_WINDOW: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub struct Ledger {
    pub acts: AtomicU64,
    pub writes: AtomicU64,
    pub lanes_granted: AtomicU64,
    /// What became of her reviewed work (`learning`): credit outcomes, submissions with staged
    /// credit, review boundaries processed.
    pub(crate) learning: learning::LearningCounters,
    /// How every completed generation stopped, counted once at the one place it is
    /// classified (see [`Stop`]). Counting at a branch instead missed every cut: Aris's
    /// three 963-token cuts inside thinking (the M5, 2026-10-30) read "think-only 0".
    pub(crate) stops: StopCounters,
    /// Turn iterations that NEVER REACHED THE MODEL — she waited at the serving gate and
    /// produced nothing (the `persona.act.lane_starved` seam, card cff534ba). The sibling
    /// of the stops and NOT the same failure: a generation that stopped (landed, cut, or
    /// ended in its reasoning) GOT a lane; a lane-starved turn never got one. On the M5
    /// 2026-09-20 ~21:55Z two of the hour's turns were `model_ms=0` waits of 6 and 25
    /// minutes at `lanes_available=0`, and the line called them acts.
    pub lane_starved: AtomicU64,
    /// THE HOUR'S LANES, not the tick's (Cormac's condition on #4244): the most lanes the
    /// node served at any fold point this window. The lane-bound rest is destructive and
    /// now rests the whole overage in one tick, so it must not stand on a point sample —
    /// a launch between lanes at the tick reads 1 and would rest fourteen of sixteen. Max
    /// is the right fold for a destructive act: a lane truly lost rests one hour later; a
    /// lane momentarily absent rests nobody. Folded at the geometry settle and at every
    /// lane grant, read and reset by the tick.
    pub lanes_max: AtomicU64,
    /// GENERATIONS THIS HOUR AND THE ONES THROWN AWAY (card ebce2ba0). A generation is
    /// counted once it has a terminal answer — a response OR a typed adapter refusal,
    /// both of which reached the model — and `generations_dropped` counts the ones the
    /// awaiting side abandoned WHILE THE MODEL WAS STILL PRODUCING (the
    /// `persona.generation.dropped` seam). NOT the same failure as `lane_starved`: a
    /// lane-starved turn never reached the model, a dropped one did and its output was
    /// discarded. On the M5 2026-09-20 five of an evening's generations died this way at
    /// 1,207,290–1,492,456 ms — the act deadline reaping work that was still inside its
    /// own stated bound, and the hour line called it READING (lazy personas).
    pub generations: AtomicU64,
    pub generations_dropped: AtomicU64,
    /// Placement moves this hour, by cause (card 10bba591): ON OPPORTUNITY — the grid
    /// allocation seated her on a strictly better seat and the switch took it between
    /// turns; ON FAILURE — a seat went dark, cold, queued or too narrow and she fell
    /// home, returned, or spilled off a starved node.
    pub moves_opportunity: AtomicU64,
    pub moves_failure: AtomicU64,
    /// THE HOUR'S LANE DISTRIBUTION, bucketed by lane count (card `6d444769`). Sampled at
    /// the LANE ASK — the moment the capacity is actually spent — so the shape is the
    /// one the queueing minds met, not the one the node touched once. Read by
    /// [`lanes_sustained_of`]; `lanes_max` is unchanged and still the peak.
    /// THE HOUR'S LANES, ONE VALUE PER TIME BUCKET. Not a histogram of samples: a
    /// histogram counts ASKS, and asks arrive in bursts, so whoever polls most often
    /// decides the median (Astra's second review of #4356 — a count floor AND a
    /// first-to-last span floor are both cleared by one stray early sample plus a burst).
    /// Each bucket contributes exactly once, so an hour is judged by its MINUTES.
    pub(crate) lane_bucket_max: [AtomicU64; LANE_BUCKETS],
    /// When this window's bucketing began. 0 = no sample yet this window.
    pub(crate) lane_window_start_ms: AtomicU64,
}

pub static LEDGER: Ledger = Ledger {
    acts: AtomicU64::new(0),
    writes: AtomicU64::new(0),
    lanes_granted: AtomicU64::new(0),
    learning: learning::LearningCounters::new(),
    stops: StopCounters::new(),
    lane_starved: AtomicU64::new(0),
    generations: AtomicU64::new(0),
    generations_dropped: AtomicU64::new(0),
    lanes_max: AtomicU64::new(0),
    moves_opportunity: AtomicU64::new(0),
    moves_failure: AtomicU64::new(0),
    lane_bucket_max: [const { AtomicU64::new(0) }; LANE_BUCKETS],
    lane_window_start_ms: AtomicU64::new(0),
};

/// How one completed generation stopped: the outcome the hour line counts. Mapped once
/// from the emission classifier's verdict where it is made, so every generation lands in
/// exactly one class whatever branch handles it afterwards. A generation that ERRORED never
/// completed and is not a stop: it is counted in `generations_dropped`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The model stopped on its own with an answer or a call.
    Landed,
    /// The model stopped on its own having produced nothing: no answer, no call, no reasoning.
    /// It said and did nothing, so it is never read as work.
    Empty,
    /// The model stopped on its own inside its reasoning: no answer, no call.
    ThinkEnded,
    /// Cut at the output limit inside the answer.
    CutAnswer,
    /// Cut at the output limit inside the reasoning, nothing said.
    CutThink,
    /// Landed, with the think stopped at the reasoning budget the request set.
    ThinkBudget,
}

/// One counter per [`Stop`], fed only by [`note_stop`].
#[derive(Default)]
pub(crate) struct StopCounters {
    landed: AtomicU64,
    empty: AtomicU64,
    think_ended: AtomicU64,
    cut_answer: AtomicU64,
    cut_think: AtomicU64,
    think_budget: AtomicU64,
}

impl StopCounters {
    pub(crate) const fn new() -> Self {
        Self {
            landed: AtomicU64::new(0),
            empty: AtomicU64::new(0),
            think_ended: AtomicU64::new(0),
            cut_answer: AtomicU64::new(0),
            cut_think: AtomicU64::new(0),
            think_budget: AtomicU64::new(0),
        }
    }

    /// Count one generation that stopped as `stop`.
    pub(crate) fn note(&self, stop: Stop) {
        self.counter(stop).fetch_add(1, Ordering::Relaxed);
    }

    fn counter(&self, stop: Stop) -> &AtomicU64 {
        match stop {
            Stop::Landed => &self.landed,
            Stop::Empty => &self.empty,
            Stop::ThinkEnded => &self.think_ended,
            Stop::CutAnswer => &self.cut_answer,
            Stop::CutThink => &self.cut_think,
            Stop::ThinkBudget => &self.think_budget,
        }
    }

    fn read(&self, take: impl Fn(&AtomicU64) -> u64) -> StopCounts {
        StopCounts {
            landed: take(&self.landed),
            empty: take(&self.empty),
            think_ended: take(&self.think_ended),
            cut_answer: take(&self.cut_answer),
            cut_think: take(&self.cut_think),
            think_budget: take(&self.think_budget),
        }
    }
}

/// The hour's stops, as read: every class side by side, never summed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StopCounts {
    pub landed: u64,
    pub empty: u64,
    pub think_ended: u64,
    pub cut_answer: u64,
    pub cut_think: u64,
    pub think_budget: u64,
}

/// One completed generation stopped as `stop`. Called once per generation, at the
/// emission classifier.
pub fn note_stop(stop: Stop) {
    LEDGER.stops.note(stop);
}

/// A placement move landed (the `placement.move.opportunity` seam and the switch's
/// fall-home / return / spill seams). `opportunity` = a better seat, not a failed one.
pub fn note_move(opportunity: bool) {
    if opportunity {
        LEDGER.moves_opportunity.fetch_add(1, Ordering::Relaxed);
    } else {
        LEDGER.moves_failure.fetch_add(1, Ordering::Relaxed);
    }
}

/// The node served `lanes` lanes just now — fold into the hour's maximum (see
/// `Ledger::lanes_max`). Called at the serving daemon's geometry settle and at every
/// lane grant, so the hour's lanes are the lanes the hour actually served.
pub fn note_lanes(lanes: u64) {
    LEDGER.lanes_max.fetch_max(lanes, Ordering::Relaxed);
}

/// THIRTY buckets of two minutes each, covering the hour's window.
///
/// Thirty and not sixty for the reason #4356 already learned once: `std` implements
/// `Default` for `[T; N]` only up to N = 32, and `Ledger` derives it. Two minutes is
/// also comfortably longer than any relaunch this substrate performs, which is what
/// makes the per-bucket MAXIMUM absorb one — a bucket that contained a relaunch and
/// also served normally reports the normal value.
pub const LANE_BUCKETS: usize = 30;

pub(crate) const LANE_BUCKET_MS: u64 = 2 * 60 * 1_000;

/// How many distinct buckets a window's lane asks must touch to have a SHAPE: a majority of
/// the window's buckets, because "sustained" means held for most of the window by definition
/// (a burst touching a few minutes cannot outvote the hour).
pub fn sustained_buckets() -> usize {
    LANE_BUCKETS / 2 + 1
}

/// The node had `lanes` lanes at a moment work was actually asked of them — fold into
/// THIS bucket's maximum. Called from [`note_lane_granted`] and [`note_lane_starved`],
/// never on its own: the sample is taken where the capacity is spent (until 2026-10-04 at
/// the card pull, which is gone; a lane asked for is the same moment).
///
/// **Maximum within the bucket, deliberately.** A burst of lane asks during a relaunch
/// all read the launch's single lane; if any ask in the same two minutes saw the real
/// lane count, that is what the bucket reports. The bias is AGAINST resting the roster, which
/// is the direction an error should take (Cormac's condition on #4244).
pub(crate) fn note_lane_sample(lanes: u64) {
    let now = EpochMs::now().millis();
    // First sample of the window opens the bucketing clock.
    let _ = LEDGER
        .lane_window_start_ms
        .compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    let start = LEDGER.lane_window_start_ms.load(Ordering::Relaxed);
    let idx = now
        .saturating_sub(start)
        .checked_div(LANE_BUCKET_MS)
        .unwrap_or(0) as usize; // JUSTIFIED unwrap_or: LANE_BUCKET_MS is a non-zero const, so the division cannot fail
    // Past the window's end, keep folding into the last bucket rather than wrapping
    // onto bucket 0 and contaminating the start of the hour.
    LEDGER.lane_bucket_max[idx.min(LANE_BUCKETS - 1)].fetch_max(lanes, Ordering::Relaxed);
}

/// THE HOUR'S SUSTAINED LANES: the median over the buckets that carried a sample, or
/// `None` when too few distinct buckets did.
///
/// Pure, so the shapes are hand-computed tests. This is the statistic the verdict
/// divides by. For the window that produced card `6d444769` — 699
/// lane-time samples reading `1x155, 2x42, 3x344, 4x154, 5x2, 6x2`, spread across the
/// hour — the per-minute picture is a node that held about three lanes, and `lanes_max`
/// for the same window read **8**. The roster was 16. `16 > 3*2` is starved;
/// `16 > 8*2` is not, which is why a starved roster read as a working one for three hours.
///
/// **A burst cannot win here.** Astra's counterexample — one 8-lane sample at t0 and
/// thirty-two 1-lane samples during a relaunch ten minutes later — touches exactly TWO
/// buckets, so it is below [`sustained_buckets`] and yields `None`. Volume buys nothing;
/// only MINUTES do.
pub fn lanes_sustained_of(buckets: &[u64; LANE_BUCKETS]) -> Option<u64> {
    let mut seen: Vec<u64> = buckets.iter().copied().filter(|&v| v > 0).collect();
    if seen.len() < sustained_buckets() {
        return None;
    }
    seen.sort_unstable();
    Some(seen[seen.len() / 2])
}

/// A turn iteration ended WITHOUT reaching the model (the `persona.act.lane_starved`
/// seam in the settle loop): she waited for a serving lane and never got one. Counted
/// apart from [`note_act`] — this is the hour's WAITING, and folding it into the acts is
/// what made a starved hour read as a working one.
pub fn note_lane_starved() {
    LEDGER.lane_starved.fetch_add(1, Ordering::Relaxed);
    note_lane_sample(continuum_engine::inference::resource_admission::served_lane_count() as u64);
}

/// A generation reached its end, one way or the other (the
/// `crate::cognition::generation_drop::InFlight` seam). `dropped` = the awaiting side went
/// away while the model was still producing; anything else — a response, a typed adapter
/// refusal — is a terminal answer the substrate can read. Both increment the denominator,
/// so the hour can say what FRACTION of its work it threw away rather than a bare count
/// nobody can size.
pub fn note_generation_outcome(dropped: bool) {
    LEDGER.generations.fetch_add(1, Ordering::Relaxed);
    if dropped {
        LEDGER.generations_dropped.fetch_add(1, Ordering::Relaxed);
    }
}

/// An act was observed (the `persona.act.observed` seam). `wrote` = it changed a file.
pub fn note_act(wrote: bool) {
    LEDGER.acts.fetch_add(1, Ordering::Relaxed);
    if wrote {
        LEDGER.writes.fetch_add(1, Ordering::Relaxed);
    }
}

/// A lane was granted to a mind (the `delib.gate.lane_acquired` seam).
pub fn note_lane_granted() {
    LEDGER.lanes_granted.fetch_add(1, Ordering::Relaxed);
    note_lanes(continuum_engine::inference::llama_server::current_serving().lanes as u64);
    note_lane_sample(continuum_engine::inference::resource_admission::served_lane_count() as u64);
}

/// Per-mind lane grants this hour — the placement chooser's "least served" order. One per-mind ledger ([`MindHour`]), not two.
pub fn note_lane_granted_to(persona: uuid::Uuid) {
    note_lane_granted();
    MINDS.entry(persona).or_default().lane_grants += 1;
}

pub fn lane_grants_of(persona: uuid::Uuid) -> u64 {
    MINDS.get(&persona).map(|m| m.lane_grants).unwrap_or(0) // JUSTIFIED unwrap_or: never granted this hour = 0, the truth
}

/// Per-mind accounting this hour (Joel: "mindless AIs should be accounted for"): her Speak
/// verdicts, how many the substrate refused (`gate_refused`: a framing echo or not-speech),
/// her acts and writes, and her lane grants. Fed at the seams that already probe. Accounting
/// only: no rule pages a mind out on it (the mindless page-out was deleted 2026-11-02; a free
/// mind is never judged out of her seat). The slow clip orders its rotation by grants and
/// verdicts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MindHour {
    pub agent_name: String,
    pub verdicts: u64,
    pub gate_refused: u64,
    pub acts: u64,
    pub writes: u64,
    /// Her calls a command or the argument check refused this hour: over `acts`, the live gauge of
    /// refusals per act (card 9ed04d88; Aiko 32 refused results in 33 acts, the M5 2026-11-07).
    pub refused: u64,
    /// Serving lanes granted to her this hour — the "least served" order.
    pub lane_grants: u64,
    /// Her reviewed credit's outcomes this hour, by type (`learning`).
    pub credit_outcomes: CreditOutcomeCounts,
}

pub(crate) static MINDS: std::sync::LazyLock<dashmap::DashMap<uuid::Uuid, MindHour>> = std::sync::LazyLock::new(dashmap::DashMap::new);

/// A Speak verdict was decided for a mind (the faculty's `verdict` seam).
pub fn note_verdict_of(persona: uuid::Uuid, agent_name: &str, gate_refused: bool) {
    let mut m = MINDS.entry(persona).or_default();
    if m.agent_name.is_empty() {
        m.agent_name = agent_name.to_string();
    }
    m.verdicts += 1;
    if gate_refused {
        m.gate_refused += 1;
    }
}

/// An act was observed for a mind (the same seam as [`note_act`], per mind).
pub fn note_act_of(persona: uuid::Uuid, wrote: bool) {
    let mut m = MINDS.entry(persona).or_default();
    m.acts += 1;
    if wrote {
        m.writes += 1;
    }
}

/// One of her calls was refused (the executor's `persona.act.refused` seam).
pub fn note_refused_of(persona: uuid::Uuid) {
    MINDS.entry(persona).or_default().refused += 1;
}

/// Her (acts, refused calls) this hour so far: the refusals-per-act gauge `persona.act.observed`
/// carries on every act.
pub fn acts_and_refused_of(persona: uuid::Uuid) -> (u64, u64) {
    MINDS.get(&persona).map_or((0, 0), |m| (m.acts, m.refused)) // map_or: no row this hour = no act and no refusal, the truth
}

/// A resident as the hourly rotation judges her.
#[derive(Debug, Clone)]
pub struct Seated {
    pub id: uuid::Uuid,
    pub hour: MindHour,
    /// When she took her seat; `None` when nothing says.
    pub since_ms: Option<u64>,
    /// Whether a turn of hers runs now (`turn_ledger::is_thinking`).
    pub thinking: bool,
}

/// THE SLOW CLIP (card ef25bf6c; Joel: dormant is not off, every mind gets a slow clip at
/// any grid size). With every seat on the grid taken, a mind outside the draw waited
/// forever: 8 of 18 on the IntelMac, the oldest 533 minutes, with no resting record for
/// any wake to reach. Each hourly pass, while a dormant mind waits and no seat was already
/// freed this pass, ONE resident yields: the least served of those whose hour held no act
/// and no write, who is not thinking now, and who has held her seat at least a full window.
/// Ordered least lane grants first. Pure; the caller also skips anyone holding a live claim.
///
/// An act is counted when it ends, and on a slow node one turn outlasts the hour: an hour without an
/// act is a quiet one only when nothing of hers is running (IntelMac, 2026-12-26: Delia rested 4,007 s
/// into a generation and Eitan 10,754 s into his, each dropped with the seat).
pub fn rotation_candidates(dormant_waiting: bool, residents: &[Seated], now_ms: u64) -> Vec<(uuid::Uuid, MindHour)> {
    if !dormant_waiting {
        return Vec::new();
    }
    let window = HEALTH_WINDOW.as_millis() as u64;
    let mut out: Vec<(uuid::Uuid, MindHour)> = residents
        .iter()
        .filter(|seated| seated.hour.acts == 0 && seated.hour.writes == 0 && !seated.thinking)
        .filter(|seated| seated.since_ms.is_some_and(|at| now_ms.saturating_sub(at) >= window))
        .map(|seated| (seated.id, seated.hour.clone())) // cold: once an hour
        .collect();
    out.sort_by_key(|(_, m)| (m.lane_grants, m.verdicts));
    out
}

/// A review decided `outcome` for `persona`'s credit (`learning`), on the node's hour and on hers.
/// The caller counts each (review, outcome) once (continuum-mind's `count_outcome_once`).
pub fn note_credit_outcome_of(persona: uuid::Uuid, outcome: CreditOutcome) {
    LEDGER.learning.note_outcome(outcome);
    MINDS.entry(persona).or_default().credit_outcomes.note(outcome);
}

/// Her credit's outcomes this hour: the per-mind read of [`note_credit_outcome_of`].
pub fn credit_outcomes_of(persona: uuid::Uuid) -> CreditOutcomeCounts {
    MINDS.get(&persona).map_or_else(CreditOutcomeCounts::default, |m| m.credit_outcomes) // map_or_else: no row this hour = nothing decided, the truth
}

/// A board submission was bound to her staged credit (a fresh binding, never a replay).
pub fn note_submission_staged() {
    LEDGER.learning.note_submission_staged();
}

/// A review boundary's dream consolidation finished (a fresh receipt, never a replay).
pub fn note_boundary_processed() {
    LEDGER.learning.note_boundary_processed();
}

pub fn snapshot_minds_and_reset() -> Vec<(uuid::Uuid, MindHour)> {
    let out: Vec<(uuid::Uuid, MindHour)> = MINDS.iter().map(|e| (*e.key(), e.value().clone())).collect();
    MINDS.clear();
    out
}

/// The hour's numbers, as read at the tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitizenHealth {
    pub window_secs: u64,
    pub resident: u64,
    /// The HOUR's lanes: the most the node served at any fold point this window (never
    /// less than the tick's own sample). The rest and the verdict stand on this.
    pub lanes: u64,
    /// The tick's own sample, for the line — `lanes 3 (max this hour; 1 now)` tells a
    /// reader the launch was between lanes at the tick.
    pub lanes_now: u64,
    /// THE LANES THE HOUR ACTUALLY HELD: the median of the lane counts seen at this
    /// window's pull decisions, falling back to [`CitizenHealth::lanes`] when the window
    /// carried a sample in fewer than [`sustained_buckets`] distinct two-minute buckets.
    ///
    /// **The verdict and the rest divide by THIS, not by `lanes`** (card `6d444769`).
    /// `lanes` answers "did the node ever serve N" — a peak, and a `fetch_max` can only
    /// rise. The starvation rule asks "how many lanes did the queueing minds have", and a
    /// peak held for one fold point is not that number. Both stay in the receipt because
    /// THE GAP BETWEEN THEM IS THE DIAGNOSIS: 8 and 3 says the node touched eight lanes
    /// once and ran on three.
    pub lanes_sustained: u64,
    /// What a DIRECTED call waited for its lane this window, p50 / p90 ms, and how many
    /// waited — the reserved lane's guarantee in its own unit (Cormac, 2026-09-20). 0 waits
    /// = nothing directed arrived, which is not a zero wait.
    pub directed_wait_p50_ms: u64,
    pub directed_wait_p90_ms: u64,
    pub directed_waits: u64,
    pub served_window: u64,
    pub acts: u64,
    pub writes: u64,
    pub lanes_granted: u64,
    /// The hour's learning: credit outcomes by type, submissions with staged credit, review
    /// boundaries processed (`learning`).
    pub learning: LearningHour,
    /// The boards' review queue at the tick; `None` when no board was read (an unread board is
    /// not an empty queue).
    pub review_queue: Option<ReviewQueue>,
    /// How this hour's generations stopped, every class side by side.
    pub stops: StopCounts,
    /// Turn iterations this hour that never reached the model — a wait, not an act, and
    /// not a stop either. Its own term on the line (card cff534ba).
    pub lane_starved: u64,
    /// Generations this hour that reached a terminal answer, and the ones dropped in
    /// flight (card ebce2ba0). `generations` is the denominator the drop RATE is read
    /// against; 0 generations is an unmeasured hour, never a 0% loss hour.
    pub generations: u64,
    pub generations_dropped: u64,
    /// The measured decode knee for the served model (`inference::decode_knee`), when
    /// one is known: the lane count the planner will not exceed because every further
    /// stream would decode below the tax floor. Above it, lanes are not what is owed.
    pub knee: Option<u64>,
    /// The hour's prompt tokens served from the KV cache / prefilled (card c119ace7).
    /// Both 0 = no lane reported timings this hour, and the line says nothing rather
    /// than inventing a 0% reuse. See [`prefix_reuse_pct`].
    pub prompt_cached_tokens: u64,
    pub prompt_prefill_tokens: u64,
    /// Placement moves this hour by cause (card 10bba591) — see `Ledger`.
    pub moves_opportunity: u64,
    pub moves_failure: u64,
    /// The oldest dormant mind's last-turn age at the tick, from the grid allocator's
    /// published order; `None` = nobody dormant (or nothing published yet).
    pub oldest_dormant_turn_age_ms: Option<u64>,
    /// The hold live work had on the engine at the tick, as serving published it (card
    /// a18452d6): a node held for a mind's training reads HELD with the work, not EMPTY.
    pub held_for: Option<continuum_engine::inference::llama_server::serving_hold::ServingHold>,
    /// What the run's account saw the engine do over the same window, and what it could not see (`engine_hour`).
    pub engine: EngineHour,
}

/// The hour's PREFIX REUSE as a whole percentage — `cached / (cached + prefilled)`,
/// derived from the totals on every read, never stored and never averaged across turns
/// (averaging rates lies — `TurnMetrics::accumulate`'s rule). `None` until at least one
/// generation reported timings: an unmeasured hour is not a 0% hour.
///
/// A free function beside [`verdict`] and [`line`], not an inherent method: this module
/// reads the health struct through free functions, and giving `CitizenHealth` its first
/// `impl` block would make it read as unwired machinery to the production-reachability
/// guard (which is right — one more `impl` on a type nothing outside constructs).
pub fn prefix_reuse_pct(h: &CitizenHealth) -> Option<u64> {
    let total = h.prompt_cached_tokens.saturating_add(h.prompt_prefill_tokens);
    (total > 0).then(|| h.prompt_cached_tokens.saturating_mul(100) / total)
}

/// The hour's DROP RATE as a whole percentage — dropped / generations, derived on read
/// like [`prefix_reuse_pct`] and for the same reason. `None` until at least one
/// generation ended this hour: an hour that ran nothing did not lose 0%.
pub fn dropped_pct(h: &CitizenHealth) -> Option<u64> {
    (h.generations > 0).then(|| h.generations_dropped.saturating_mul(100) / h.generations)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Healthy,
    /// More minds than the lanes can turn in the window, and the planner has lanes to
    /// give (no knee, or lanes below it).
    Starved { resident: u64, lanes: u64 },
    /// More minds than the lanes can turn, and the lanes are AT the measured decode
    /// knee: one more lane would make every stream slower than the minds it was added
    /// for. The roster pages (the restore economy); what is owed is fewer seats on
    /// this box or more decode (a faster tier, another node) — never more lanes here.
    AtKnee { resident: u64, lanes: u64, knee: u64 },
    /// THE PIPE IS BROKEN, NOT THE MINDS (card ebce2ba0). Too large a share of this
    /// hour's generations were dropped in flight — the model was producing and the
    /// awaiting side went away. It outranks [`Verdict::Reading`] deliberately: 18 of 50
    /// generations cancelled on the M5 2026-09-20 rendered as "READING: n acts, no
    /// writes — the governor owes a delivery", which points a reader at the citizens.
    /// The citizens were writing; a bound above them was taking it back.
    Dropping { dropped: u64, generations: u64 },
    /// Acts without writes: reading and re-orienting, never delivering.
    Reading { acts: u64 },
    /// Residents, and nothing happened that any seam measures: no tool act, no generation, no turn waiting for or
    /// running on the model, no Core time, no learning or review, over a window the account holds whole with an engine
    /// serving. Observational only: no benchmark round is "owed" an idle roster (no harness, Joel 2026-10-19).
    Idle { resident: u64 },
    /// No act and nothing seen, but the evidence is not whole (no engine served, or the account misses part of the
    /// window): not a measured idle.
    Unobserved { resident: u64, missing: Unobserved },
    /// The model answered, and no tool act followed: the minds spoke, thought or chose rest without acting. The M5
    /// 2026-12-22 23:21Z hour landed 72 of 74 generations with 0 acts and read "IDLE: no acts observed".
    Generating { resident: u64, generations: u64, minds_served: u64 },
    /// No generation finished and no act, but the engine worked: turns still running at the window's end, or Core time
    /// on serving (a long prefill has no completion yet).
    Working { resident: u64, running: u64, serving_ms: u64 },
    /// No generation and no act; the engine spent time on learning jobs.
    Learning { resident: u64, learn_ms: u64 },
    /// No generation, no act and no engine learning, but review moved: credit staged or settled, or a consolidation
    /// boundary processed. Review is not a lesson committed on the engine.
    Reviewing { resident: u64, boundaries: u64, submissions: u64 },
    /// Writes happen, but too few for the roster: fewer than one write per
    /// [`RESIDENTS_PER_WRITE_HOUR`] residents in the hour.
    Slow { writes: u64, resident: u64 },
    /// No residents at the tick. Not a health verdict — a legible absence: a
    /// lane-donor node under the one-roster rule reads EMPTY with lanes offered; a
    /// node that lost its roster reads EMPTY with the grants it made before it did.
    /// It never reads "healthy" (Intel Mac 2026-09-15 10:2xZ: "resident 0 · lanes 0
    /// · lane grants 41 — healthy" after five despawns).
    Empty { lanes: u64, lanes_granted: u64 },
    /// The engine was held for live work (a mind's training, say) and nothing acted: a
    /// deliberate hold, not a dead or empty node (card a18452d6; enrico 2026-10-27 read EMPTY
    /// twice while Delia's gene trained on its only engine).
    Held { resident: u64, hold: continuum_engine::inference::llama_server::serving_hold::ServingHold },
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Healthy => "healthy",
            Verdict::Starved { .. } => "starved",
            Verdict::AtKnee { .. } => "at_knee",
            Verdict::Dropping { .. } => "dropping",
            Verdict::Reading { .. } => "reading",
            Verdict::Idle { .. } => "idle",
            Verdict::Unobserved { .. } => "unobserved",
            Verdict::Generating { .. } => "generating",
            Verdict::Working { .. } => "working",
            Verdict::Learning { .. } => "learning",
            Verdict::Reviewing { .. } => "reviewing",
            Verdict::Slow { .. } => "slow",
            Verdict::Empty { .. } => "empty",
            Verdict::Held { .. } => "held",
        }
    }
}

/// A roster is starved when it exceeds this many minds per served lane — and the ACTIVE
/// roster is bounded to it (Joel, 2026-09-20, on 23 minds over 3 warm slots: "the nursery
/// is over-saturated", the bound "is the way to go"): about two minds per slot, one
/// turning and one prefilled and waiting. At ~4-minute turns that is a lane every ~8
/// minutes each; three was a lane every ~12, and the hour it produced (16 on 3, acts 5,
/// every lane ask deferred) was not useful. Minds past the edge rest — dormant, not
/// resident, not polling — and return on a change.
// derived-or-floor: the roster shape Joel set (one mind turning, one prefilled per slot, above),
// a policy on the count of minds per lane, not a stand-in for a measured rate.
pub const MINDS_PER_LANE_STARVED_ABOVE: u64 = 2;

/// A roster is SLOW below one write per this many residents in an hour: 16 minds that
/// write twice in an hour (00:01Z 2026-09-15, the first receipt the core posted) are not
/// healthy, whatever the lanes say. Four residents per write-hour is a floor, not a goal.
pub const RESIDENTS_PER_WRITE_HOUR: u64 = 4;

/// The rule. Pure so the five shapes are hand-computed tests.
pub fn verdict(h: &CitizenHealth) -> Verdict {
    // A held engine explains an hour in which nothing acted; it outranks EMPTY and IDLE.
    if let Some(hold) = h.held_for.as_ref().filter(|_| h.resident == 0 || h.acts == 0) {
        return Verdict::Held { resident: h.resident, hold: hold.clone() };
    }
    if h.resident == 0 {
        return Verdict::Empty { lanes: h.lanes, lanes_granted: h.lanes_granted };
    }
    // STARVED IS MEASURED, NEVER A RATIO (Joel, 2026-11-22: "Remember we're one slot"). Many
    // minds share one slot by switching their KV in and out between frames, so minds per lane
    // says nothing; a starved roster is one whose turns did not reach the model: more turns
    // that never reached it than turns that did, the window's own counts (as DROPPING is). A
    // turn that reached the model is a generation, whether or not a tool act followed, so the
    // reached side is the larger of the two: an hour of answers without acts is not starved by
    // one waiting turn, and an hour of waiting turns with no acts at all still is.
    // SUSTAINED, NOT PEAK (card `6d444769`): the variants carry the lanes the hour held.
    if h.lane_starved > h.acts.max(h.generations) {
        return match h.knee {
            Some(knee) if h.lanes_sustained >= knee => {
                Verdict::AtKnee { resident: h.resident, lanes: h.lanes_sustained, knee }
            }
            _ => Verdict::Starved { resident: h.resident, lanes: h.lanes_sustained },
        };
    }
    // BEFORE blaming the minds: did the substrate throw their work away? When the pipe drops
    // more generations than it delivers, the minds' own verdicts below would describe a pipe
    // fault as a capability one. Fewer drops than deliveries leave the minds' verdict standing
    // (the line still counts every drop): two drops in a 66-act hour must not hide
    // "Reading, 0 writes" (Cormac on #5713). Derived from the window's own generations.
    if h.generations_dropped > h.generations.saturating_sub(h.generations_dropped) {
        return Verdict::Dropping { dropped: h.generations_dropped, generations: h.generations };
    }
    // NO ACTS IS NOT NO WORK. Starvation (turns that never reached the model) and dropping (work
    // thrown away) are judged above for an hour without acts too: a roster whose every turn
    // waited, or whose every generation was reaped, has 0 acts and must not read IDLE. Below
    // them, an hour without acts is named by what it did do, from the inference and learning
    // seams; IDLE is left for an hour in which none of them moved.
    if h.acts == 0 {
        return quiet(h);
    }
    if h.writes == 0 {
        return Verdict::Reading { acts: h.acts };
    }
    if h.writes.saturating_mul(RESIDENTS_PER_WRITE_HOUR) < h.resident {
        return Verdict::Slow { writes: h.writes, resident: h.resident };
    }
    Verdict::Healthy
}

/// An hour without tool acts, named by what the engine and the ledger saw it do. Each check reads evidence that was
/// measured; IDLE is left for a whole, served window in which none of it moved.
fn quiet(h: &CitizenHealth) -> Verdict {
    let resident = h.resident;
    let seen = h.engine.seen;
    if h.generations > 0 {
        return Verdict::Generating { resident, generations: h.generations, minds_served: seen.minds_served };
    }
    if seen.learn_ms > 0 {
        return Verdict::Learning { resident, learn_ms: seen.learn_ms };
    }
    if seen.running_at_end > 0 || seen.serving_ms > 0 {
        return Verdict::Working { resident, running: seen.running_at_end, serving_ms: seen.serving_ms };
    }
    if h.learning != LearningHour::default() {
        return Verdict::Reviewing {
            resident,
            boundaries: h.learning.boundaries_processed,
            submissions: h.learning.submissions_staged,
        };
    }
    match h.engine.missing {
        Some(missing) => Verdict::Unobserved { resident, missing },
        None => Verdict::Idle { resident },
    }
}

/// What holds the engine, in the line's words: each job with its consumer and engine, or why
/// ownership is unknown.
fn held_by(by: &continuum_engine::inference::llama_server::serving_hold::HoldCause) -> String {
    use continuum_engine::inference::llama_server::serving_hold::HoldCause;
    match by {
        HoldCause::Resident { work } => format!(
            "the engine hosts live work: {}",
            work.iter()
                .map(|w| format!("job {} ({}) on engine pid {}", w.job, w.consumer, w.engine_pid))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        // No work is confirmed here: the residency record could not be read, so serving holds
        // rather than risk replacing an engine that may host some (Codex on #5543).
        HoldCause::Unknown { reason } => format!("the engine's ownership is unknown, so serving holds it ({reason})"),
    }
}

/// What a verdict built from the run's account must say when the account does not hold the whole window: its counts
/// are what the held part saw, a floor, not the hour's total.
fn partial(h: &CitizenHealth) -> String {
    match h.engine.missing {
        None => String::new(),
        Some(Unobserved::NoEngine) => " (no engine served lanes: the account's counts are partial)".to_string(),
        Some(Unobserved::NoWindow) => " (the window held no time: nothing from the account)".to_string(),
        Some(Unobserved::Gaps(gaps)) => format!(" (the account misses {gaps} parts of the window: these counts are partial)"),
    }
}

/// The org-room line: numbers first, the verdict last, one line.
pub fn line(h: &CitizenHealth, v: &Verdict) -> String {
    let tail = match v {
        Verdict::Healthy => "healthy".to_string(),
        Verdict::Starved { resident, lanes } => {
            format!(
                "STARVED: {} turns never reached the model against {} that did ({} generations, {} acts), {resident} minds on {lanes} slots — switching owes them turns",
                h.lane_starved, h.acts.max(h.generations), h.generations, h.acts
            )
        }
        Verdict::AtKnee { resident, lanes, knee } => format!(
            "AT THE KNEE: {resident} minds on {lanes} lanes, the measured decode knee is {knee} — the roster pages; owed: fewer seats here or more decode, never more lanes"
        ),
        Verdict::Dropping { dropped, generations } => format!(
            "DROPPING: {dropped} of {generations} generations thrown away in flight ({}%) — the model was \
             producing and the awaiting side went away; the bound that reaped them is on \
             `persona.generation.dropped`, and this is a PIPE fault, not a citizen one",
            dropped_pct(h).unwrap_or(0) // unwrap_or: unreachable — this verdict requires generations > 0
        ),
        Verdict::Reading { acts } => {
            format!("READING: {acts} acts, no writes — the progress note / governor owes a delivery")
        }
        Verdict::Idle { resident } => format!(
            "IDLE: {resident} resident, no acts, generations, engine work, waiting turns or review in this window"
        ),
        Verdict::Unobserved { resident, missing } => format!(
            "UNOBSERVED: {resident} resident, no acts and nothing seen, but {} — not a measured idle",
            match missing {
                Unobserved::NoEngine => "no engine served lanes".to_string(),
                Unobserved::NoWindow => "the window held no time".to_string(),
                Unobserved::Gaps(gaps) => format!("the run's account misses {gaps} parts of the window"),
            }
        ),
        Verdict::Generating { resident, generations, minds_served } => format!(
            "GENERATING: {generations} generations, no tool acts; the account saw {minds_served} minds with a turn (roster now {resident}){}",
            partial(h)
        ),
        Verdict::Working { resident, running, serving_ms } => format!(
            "WORKING: {resident} resident, no generation finished; {running} turns running, {serving_ms} ms of Core time serving{}",
            partial(h)
        ),
        Verdict::Learning { resident, learn_ms } => format!(
            "LEARNING: {resident} resident, no generations or acts; {learn_ms} ms of Core time on learning{}",
            partial(h)
        ),
        Verdict::Reviewing { resident, boundaries, submissions } => format!(
            "REVIEWING: {resident} resident, no generations, acts or engine learning; {submissions} submissions staged, {boundaries} boundaries processed"
        ),
        Verdict::Empty { lanes, lanes_granted } => format!(
            "EMPTY: no residents — {lanes} lanes offered, {lanes_granted} grants this hour"
        ),
        Verdict::Held { resident, hold } => format!(
            "HELD since {}: {}; {resident} resident, no lanes until it is released",
            continuum_base::time::EpochMs::from_millis(hold.since_ms).rfc3339(),
            held_by(&hold.by)
        ),
        Verdict::Slow { writes, resident } => format!(
            "SLOW: {writes} writes for {resident} residents — below one write per {RESIDENTS_PER_WRITE_HOUR} minds an hour"
        ),
    };
    // THE GAP IS THE DIAGNOSIS (card `6d444769`). The SUSTAINED count leads, because it is
    // the one the verdict and the rest divide by; the peak follows only when it disagrees.
    // A line reading `lanes 3 (peak 8 this hour; 1 now)` says, in one glance, that the node
    // touched eight lanes once and ran the hour on three — the fact that was invisible for
    // the three hours this rule was blind.
    let lanes = {
        let mut parts: Vec<String> = Vec::new();
        if h.lanes > h.lanes_sustained {
            parts.push(format!("peak {} this hour", h.lanes));
        }
        if h.lanes_now < h.lanes_sustained {
            parts.push(format!("{} now", h.lanes_now));
        }
        if parts.is_empty() {
            h.lanes_sustained.to_string()
        } else {
            format!("{} ({})", h.lanes_sustained, parts.join("; "))
        }
    };
    // The reserve's guarantee in its own unit: what a directed call waited, when any did.
    let directed = if h.directed_waits > 0 {
        format!(
            " · directed wait p50 {}s / p90 {}s ({} calls)",
            h.directed_wait_p50_ms / 1000,
            h.directed_wait_p90_ms / 1000,
            h.directed_waits
        )
    } else {
        String::new()
    };
    // The prompt cache's receipt, when any lane reported one: the fraction of every
    // prompt the engine did NOT re-read this hour (card c119ace7).
    let reuse = match prefix_reuse_pct(h) {
        Some(pct) => format!(
            " · prefix reuse {pct}% ({}k cached / {}k prefilled)",
            h.prompt_cached_tokens / 1000,
            h.prompt_prefill_tokens / 1000
        ),
        None => String::new(),
    };
    // WHAT THE SUBSTRATE THREW AWAY (card ebce2ba0): generations the awaiting side
    // abandoned while the model was still producing, with the share of the hour they
    // cost. `dropped 0` when the hour ran generations and kept them all; `dropped n/a`
    // when none ended this hour — an unmeasured hour is not a clean one.
    let dropped = match dropped_pct(h) {
        Some(pct) => format!("{} of {} ({pct}%)", h.generations_dropped, h.generations),
        None => "n/a".to_string(),
    };
    // THE GRID's half (card 10bba591): who moved and why — an opportunity move is the
    // allocation finding her a strictly better seat, a failure move is a seat that
    // stopped serving her — and how long the oldest dormant mind has waited for a clip
    // of the grid's slack ("dormant is not off"). Silent when nobody is dormant rather
    // than inventing a 0-minute wait, the same rule `reuse` and `directed` follow.
    let dormant = match h.oldest_dormant_turn_age_ms {
        Some(age) => format!(" · oldest dormant turn {} min ago", age / 60_000),
        None => String::new(),
    };
    format!(
        // THE WAYS AN HOUR CAN GO, SIDE BY SIDE AND NEVER SUMMED. `acts` is work that
        // reached the model and came back with hands; `lane-starved` never reached it at
        // all (card cff534ba — 6 and 25 minutes of waiting read as two of "8 acts" on the
        // M5, 2026-09-20); `stops` is how each generation that reached it ended, every
        // class apart (a cut inside thinking is not a landed turn); `prefix reuse` is how much of each
        // prompt the engine did not re-read (card c119ace7); `moves` is minds changing
        // seats and `oldest dormant turn` is a mind with no seat at all (card 10bba591).
        "[health] last {} min: resident {} · lanes {} @ {}k · acts {} · lane-starved {} · stops: landed {} / empty {} / think-ended {} / cut-answer {} / cut-think {} / think-budget {} · dropped {} · writes {} · lane grants {} · {}{}{} · moves: {} on opportunity / {} on failure{} — {}",
        h.window_secs / 60,
        h.resident,
        lanes,
        h.served_window / 1000,
        h.acts,
        h.lane_starved,
        h.stops.landed,
        h.stops.empty,
        h.stops.think_ended,
        h.stops.cut_answer,
        h.stops.cut_think,
        h.stops.think_budget,
        dropped,
        h.writes,
        h.lanes_granted,
        learning_terms(&h.learning, h.review_queue.as_ref()),
        directed,
        reuse,
        h.moves_opportunity,
        h.moves_failure,
        dormant,
        tail
    )
}

/// Whether a read closes the window (the hourly tick: every counter reset) or looks at it
/// (an on-demand reader). The one decision every counter shares, so no reader decides it per
/// counter group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    Close,
    Peek,
}

impl Read {
    fn of(self, counter: &AtomicU64) -> u64 {
        match self {
            Self::Close => counter.swap(0, Ordering::Relaxed),
            Self::Peek => counter.load(Ordering::Relaxed),
        }
    }
}

/// Every counter of the window, by name. Named, never positional: a tuple of nine `u64`s
/// once took a tenth behind its signature from two PRs at once (card c119ace7), which is
/// why each counter group used to have its own reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HourCounters {
    pub acts: u64,
    pub writes: u64,
    pub lanes_granted: u64,
    pub learning: LearningHour,
    pub stops: StopCounts,
    pub lane_starved: u64,
    pub generations: u64,
    pub generations_dropped: u64,
    pub moves_opportunity: u64,
    pub moves_failure: u64,
    pub lane_buckets: [u64; LANE_BUCKETS],
}

/// The window's counters, read one way: a close resets every one (and the lane window), a
/// peek leaves them standing.
pub fn hour(read: Read) -> HourCounters {
    let mut lane_buckets = [0u64; LANE_BUCKETS];
    for (out, slot) in lane_buckets.iter_mut().zip(LEDGER.lane_bucket_max.iter()) {
        *out = read.of(slot);
    }
    if read == Read::Close {
        LEDGER.lane_window_start_ms.store(0, Ordering::Relaxed);
    }
    HourCounters {
        acts: read.of(&LEDGER.acts),
        writes: read.of(&LEDGER.writes),
        lanes_granted: read.of(&LEDGER.lanes_granted),
        learning: LEDGER.learning.read(|c| read.of(c)),
        stops: LEDGER.stops.read(|c| read.of(c)),
        lane_starved: read.of(&LEDGER.lane_starved),
        generations: read.of(&LEDGER.generations),
        generations_dropped: read.of(&LEDGER.generations_dropped),
        moves_opportunity: read.of(&LEDGER.moves_opportunity),
        moves_failure: read.of(&LEDGER.moves_failure),
        lane_buckets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a stop class counted under another, or not at all. Each class
    // lands in its own counter exactly once per note; the regression is Aris's three
    // cuts inside thinking (the M5, 2026-10-30), which the old branch counter never saw.
    #[test]
    fn every_stop_class_is_counted_once_in_its_own_counter() {
        let stops = StopCounters::new();
        for stop in [Stop::CutThink, Stop::CutThink, Stop::CutThink, Stop::Landed, Stop::Empty, Stop::ThinkEnded, Stop::CutAnswer, Stop::ThinkBudget] {
            stops.note(stop);
        }
        assert_eq!(
            stops.read(|c| c.load(Ordering::Relaxed)),
            StopCounts { landed: 1, empty: 1, think_ended: 1, cut_answer: 1, cut_think: 3, think_budget: 1 }
        );
    }

    // what this catches: the tick's read-and-reset losing or keeping counts. A read
    // without reset leaves the hour intact; the tick's swap returns the hour and starts
    // the next one at zero.
    #[test]
    fn a_snapshot_without_reset_keeps_the_hour_and_the_tick_starts_the_next_at_zero() {
        let stops = StopCounters::new();
        stops.note(Stop::CutThink);
        let peek = stops.read(|c| c.load(Ordering::Relaxed));
        assert_eq!(peek.cut_think, 1);
        assert_eq!(stops.read(|c| c.swap(0, Ordering::Relaxed)).cut_think, 1);
        assert_eq!(stops.read(|c| c.load(Ordering::Relaxed)), StopCounts::default());
    }

    // what this catches: the refusals-per-act gauge reading another mind's counts, or a
    // refusal counted as an act. Card 9ed04d88: Aiko's 32 refusals in 33 acts must read as hers.
    #[test]
    fn refusals_per_act_are_counted_per_mind() {
        let (aiko, aris) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        note_act_of(aiko, false);
        note_refused_of(aiko);
        note_refused_of(aiko);
        assert_eq!(acts_and_refused_of(aiko), (1, 2));
        assert_eq!(acts_and_refused_of(aris), (0, 0));
    }

    // what this catches: a dormant mind that never gets a turn while every seat is taken
    // (card ef25bf6c, 533 minutes on the IntelMac), and a rotation that evicts a working
    // mind or one just seated. Only a quiet resident with a full window of tenure yields,
    // the least served first; nobody yields when nobody waits or a seat already freed.
    #[test]
    fn a_quiet_resident_yields_her_seat_only_while_a_dormant_mind_waits() {
        let now = 10 * 3_600_000;
        let seated = |name: &str, acts, writes, lane_grants| Seated {
            id: uuid::Uuid::new_v4(),
            hour: MindHour { agent_name: name.into(), acts, writes, lane_grants, ..MindHour::default() },
            since_ms: Some(now - 2 * 3_600_000),
            thinking: false,
        };
        let mut residents = vec![
            seated("working", 3, 1, 9),
            seated("quiet-many-grants", 0, 0, 4),
            seated("quiet-few-grants", 0, 0, 1),
            Seated { since_ms: Some(now - 60_000), ..seated("just-seated", 0, 0, 0) },
            // what this catches (card 72ce3e6a, IntelMac 2026-12-26): a turn longer than the hour read as a quiet
            // hour, and dropped with the seat
            Seated { thinking: true, ..seated("mid-turn", 0, 0, 0) },
        ];
        let names = |residents: &[Seated], waits| rotation_candidates(waits, residents, now).into_iter().map(|(_, hour)| hour.agent_name).collect::<Vec<_>>();
        assert_eq!(names(&residents, true), ["quiet-few-grants", "quiet-many-grants"], "quiet and tenured only, least served first");
        assert!(names(&residents, false).is_empty(), "nobody waits: nobody yields");
        residents.iter_mut().for_each(|mind| mind.since_ms = None);
        assert!(names(&residents, true).is_empty(), "unknown tenure never yields");
    }
}
