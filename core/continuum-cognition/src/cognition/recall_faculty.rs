//! RecallFaculty — the hippocampus as a Workspace faculty.
//!
//! This is the perception-tier faculty that pulls relevant memory into the
//! Global Workspace (§2 of PERSONA-BRAIN-ARCHITECTURE.md) each cognition tick.
//! It bids context that the deliberation faculty then reasons over in phase 2
//! (staged assembly — "pull relevant memory, THEN decide").
//!
//! ## Why this faculty (killing the recall split)
//!
//! Recall lived in two disconnected places: the RAG `EngramSource`
//! (`persona/engram_source.rs`), which ranks by `salience × recency` but does
//! **not** record recall hits, and `AdmissionState::recall_scored`, which ranks
//! AND closes the bidirectional loop (records the hit → uplifts salience →
//! observes persistence). The RAG path was the *one-way* one. `RecallFaculty`
//! routes recall through `recall_scored` — the loop-closing path — so a memory
//! that gets recalled into the workspace this tick is **strengthened for next
//! tick** (Hebbian rehearsal, use-it-keeps-it). That is the "goes both ways"
//! property: retrieval feeds back into encoding.
//!
//! ## ML-derived salience, not a hand-weight
//!
//! The faculty's bid carries the **top recalled memory's post-decay salience**
//! as its workspace salience — how relevant the hippocampus thinks its best hit
//! is. The arbiter integrates that score; it never invents one. There is no
//! caste, no mention test, no `if` — just the recall score competing for
//! attention.
//!
//! ## Future slice: query-conditioned relevance
//!
//! v1 surfaces the most salient + recent memories (the existing Algorithm-4
//! ranking). Conditioning recall on the *current burst* (the workspace
//! `world_state` as a query — topic similarity over engram embeddings) is the
//! next slice, when embeddings flow through. The faculty seam does not change
//! when that lands: the backend behind `contribute` gets smarter, the brain is
//! unchanged.

use continuum_base::time::EpochMs;
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::future::{join, join_all};
use uuid::Uuid;

use crate::ai::embedding::EmbeddingProvider;
use super::working_memory::WorkingMemory;
use super::workspace::{Contribution, Faculty, FacultyId, Workspace};
use crate::cognition::admission_state::AdmissionState;
use crate::cognition::engram::Engram;

mod policy;
pub use policy::RecallPolicy;

/// Recall count budgeted by the served model's capability, proxied by its context
/// window (the metric the registry reliably carries today; param-size feeds in via
/// #74 when the Model row hydrates it). A small model juggles fewer working items,
/// so it gets fewer memories — burying a 4B under a dozen recalls is what collapsed
/// its coding (clean 22/30 → wrapped 4/30, 2026-06-27). `0` = window unknown
/// (harness) → the historical default of 5, unchanged.
fn recall_count_for_window(context_window: u32) -> usize {
    match context_window {
        0 => 5,
        1..=8_191 => 3,        // ~4B served tight (e.g. 4096)
        8_192..=32_767 => 5,   // mid (8–32k)
        32_768..=131_071 => 8, // large local (e.g. 14B @ 32k+)
        _ => 12,               // cloud-class windows
    }
}

/// Default blend weight for relevance (cosine vs the burst) against the memory's
/// salience-decay score: `weight·rel + (1-weight)·salience`. 0.5 = equal voice.
/// Configurable per RecallFaculty via [`RecallFaculty::with_relevance_weight`] so
/// the replay A/B bench can sweep 0.0 (pure salience = old behaviour) → 1.0 (pure
/// relevance) and DIFF the resulting traces — tuning by evidence, not guessing.
pub const DEFAULT_RELEVANCE_WEIGHT: f32 = 0.5;

/// The query recall conditions on — the CURRENT stimulus, not the whole burst.
/// Live, `world_state` is the full room transcript; embedding ALL of it dilutes
/// relevance with unrelated chatter, so a salient memory matching the NOISE beats
/// the memory matching the actual message (observed live 2026-06-22; pinned by
/// `relevance_survives_a_noisy_burst_query`). Focus on the most-recent message: the
/// last non-empty, non-room-header line, with a `[t=...]` timestamp prefix stripped.
/// A single-line `world_state` (a tidy query) returns unchanged. Structural extraction
/// (most-recent line), not content interpretation. `None` when no line was said: every line is
/// an annotation (a wake briefing, a `[room …]` header), so there is nothing she perceived to
/// recall or choose genes for. Searching the briefing's text instead recalled the memories formed
/// under earlier briefings, her past yields ("Yielding — room quiet… my lane"), on every quiet
/// wake (the M5, 2026-12-02 00:37Z on 9fa99a9b60: every resident's recall query was
/// "[wake] You are …, awake on the continuum grid").
///
/// Annotation lines are never the stimulus: the burst carries bracket-tagged
/// STRUCTURAL annotations (`[room …]` headers, the `[pattern]` repetition
/// brick) alongside `[t=…]`-stamped messages. Glass-boxed 2026-07-10: a
/// directed gateway question arrived with the `[pattern]` brick appended
/// after it, the brick became the recall query, and recall surfaced
/// spiral/work memories instead of the asked-about fact (the live-room
/// query-dilution failure; the controlled eval passed because its burst was
/// only the question). The rule is bracket-tag GRAMMAR — a line starting
/// with `[` is an annotation unless it is a `[t=…]` message stamp — never
/// content inspection.
pub fn focused_query(world_state: &str) -> Option<&str> {
    let line = world_state
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && (!l.starts_with('[') || l.starts_with("[t=")))
        .last()?;
    Some(match line.strip_prefix("[t=").and_then(|rest| rest.find("] ").map(|close| &rest[close + 2..])) {
        Some(said) => said.trim(),
        None => line,
    })
}

/// Wall-clock seam — injectable so tests are deterministic. Returns ms since
/// the unix epoch, matching the `EpochMs::now().millis()` convention used across cognition.
pub type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The default wall clock (ms since unix epoch).
fn wall_clock() -> Clock {
    Arc::new(|| {
        EpochMs::now().millis()
    })
}

/// The hippocampus, exposed as a `Faculty`. Persona-scoped: it owns an
/// `Arc<AdmissionState>` (shared with the admission pipeline so encoding and
/// recall see the same store). Perception tier — bids in phase 1.
pub struct RecallFaculty {
    persona_id: Uuid,
    admission_state: Arc<AdmissionState>,
    /// A test's or bench's cap on memories per tick; `None` in a life, where the served model's
    /// capability alone decides ([`recall_count_for_window`]).
    limit: Option<std::num::NonZeroUsize>,
    clock: Clock,
    /// Optional relevance re-ranker. When set, recall surfaces the memory most
    /// RELEVANT to the current burst (cosine, blended with salience), not just
    /// the most salient/recent — the "memory works as designed at scale" path.
    /// `None` → pure salience×recency (the backwards-compatible default). The
    /// backend is swappable (lexical bootstrap now; neural local embedder later).
    embedder: Option<Arc<dyn EmbeddingProvider>>,
    /// Relevance blend weight (0.0 = pure salience×recency, 1.0 = pure cosine
    /// relevance). Only used when `embedder` is set. Configurable so the replay
    /// A/B bench can sweep it; defaults to [`DEFAULT_RELEVANCE_WEIGHT`].
    relevance_weight: f32,
    /// The served model's context window in tokens — the capability metric the
    /// [`RecallBudget`] scales the recall count + token ceiling by (a 4B served
    /// tight gets fewer memories than a cloud-class window). `0` → window unknown
    /// (harness) → the historical default count, no token gate. Threaded from
    /// [`PersonaBrainConfig::context_window`] via `with_context_window`.
    context_window: u32,
    /// The ranking ADAPTER (see [`crate::cognition::recall_ranker`]): which
    /// candidates surface and in what order. `None` → a default
    /// [`SignificanceRanker`] built per tick from `relevance_weight` (impl A,
    /// statistical). A trained ranker (impl B) is injected via
    /// [`with_ranker`](Self::with_ranker) and A/B'd on the replay bench.
    ranker: Option<Arc<dyn crate::cognition::recall_ranker::RecallRanker>>,
    /// The recency channel (working memory), when shared in. Recall is the SEMANTIC
    /// channel for the broader past; the recency channel owns what the persona's
    /// hands JUST did ([[act-results-need-a-recency-channel-not-semantic-recall]]).
    /// When set, recall drops any engram whose content the working-memory head
    /// already carries — so a just-happened act is not shown twice in one prompt
    /// (its head in `[working-memory]`, its full body in `[recall]`), which wasted
    /// prefill on a byte-for-byte-overlapping block. Once the act ages out of the
    /// small working-memory window, recall surfaces the full engram again: a clean
    /// recency→semantic handoff, never both at once. `None` → no dedup (harness /
    /// backward-compatible).
    working_memory: Option<Arc<WorkingMemory>>,
    /// The focus→thresholds junction (docs/cognition/FOCUS-AS-ATTENTION-
    /// TEMPERATURE.md). Default = [`CalibratedConstants`] — a behavioral no-op
    /// until something moves the dial (recipe defaults, `focus/nudge`, or a
    /// learned policy — same seam for all three). The SCALAR it consumes is
    /// read per tick from the persona focus kernel
    /// ([`crate::cognition::focus::registry`]) — one home for focus state.
    focus_policy: Arc<dyn crate::cognition::focus_policy::FocusPolicy>,
    /// Where what it surfaced is published, one frame per room: her view reads the newest as
    /// its recall Collection (`context_streams::recall`).
    frames: Option<parking_lot::Mutex<crate::cognition::context_streams::recall::RecallFrames>>,
    /// What decides what she is reminded of ([`RecallPolicy`]).
    policy: RecallPolicy,
}

impl RecallFaculty {
    /// Construct with the default recall limit and wall clock, no re-ranker.
    pub fn new(persona_id: Uuid, admission_state: Arc<AdmissionState>) -> Self {
        Self {
            persona_id,
            admission_state,
            limit: None,
            clock: wall_clock(),
            embedder: None,
            relevance_weight: DEFAULT_RELEVANCE_WEIGHT,
            context_window: 0,
            ranker: None,
            working_memory: None,
            focus_policy: Arc::new(crate::cognition::focus_policy::CalibratedConstants),
            frames: None,
            policy: RecallPolicy::default(),
        }
    }

    /// Set recall's decision parameters (a recipe, a bench arm, a learned policy).
    pub fn with_policy(mut self, policy: RecallPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Publish what it surfaces to her view's recall Collection (`context_streams::recall::frames`).
    pub(crate) fn with_frames(mut self, frames: crate::cognition::context_streams::recall::RecallFrames) -> Self {
        self.frames = Some(parking_lot::Mutex::new(frames));
        self
    }

    /// Cap the memories surfaced per tick (tests, bench): the served model's capability still picks
    /// the count within it ([`recall_count_for_window`]).
    pub fn with_limit(mut self, limit: std::num::NonZeroUsize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Thread the served model's context window (tokens) so the [`RecallBudget`]
    /// scales the recall count + token ceiling by the model's capability. The
    /// live/eval spawn path sets this from [`PersonaBrainConfig::context_window`]
    /// (single-sourced, task #50). Unset → `0` → historical default count.
    pub fn with_context_window(mut self, context_window: u32) -> Self {
        self.context_window = context_window;
        self
    }

    /// Inject a deterministic clock (tests / replay).
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Install a relevance re-ranker (embedding similarity vs the burst). Recall
    /// then surfaces the most relevant memory, not just the most recent.
    pub fn with_embedder(mut self, embedder: Arc<dyn EmbeddingProvider>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    /// The current relevance blend weight (for the bench / introspection).
    pub fn relevance_weight(&self) -> f32 {
        self.relevance_weight
    }

    /// Share in the recency channel (working memory) so recall can drop an engram the
    /// working-memory head already carries — the just-happened act appears once (its
    /// head, in `[working-memory]`), not twice (also its full body in `[recall]`). See
    /// [`working_memory`](Self::working_memory) for the recency→semantic handoff.
    pub fn with_working_memory(mut self, working_memory: Arc<WorkingMemory>) -> Self {
        self.working_memory = Some(working_memory);
        self
    }

    /// The persona this faculty recalls for.
    pub fn persona_id(&self) -> Uuid {
        self.persona_id
    }
}

/// Recall left `memories` unjudged this tick because the embedder gave no vector (for the query, so
/// none were judged, or for these candidates). Counts and the cause's kind only, never a memory's text.
fn recall_unjudged(persona_id: Uuid, memories: usize, why: &crate::ai::embedding::EmbedUnavailable, no_query: bool) {
    let cause = match why {
        crate::ai::embedding::EmbedUnavailable::Refused { .. } => "embedder_capacity_refused",
        crate::ai::embedding::EmbedUnavailable::Failed(_) => "embedder_failed",
        crate::ai::embedding::EmbedUnavailable::Miscounted { .. } => "embedder_miscounted",
        crate::ai::embedding::EmbedUnavailable::Degenerate => "embedder_degenerate",
        crate::ai::embedding::EmbedUnavailable::OtherSpace { .. } => "embedder_other_space",
    };
    continuum_base::probe!(
        class = "recall.unjudged",
        persona_id = %persona_id,
        memories = memories,
        no_query = no_query,
        cause = cause,
        "recall left memories unjudged: the embedder gave no vector, so their relevance is unknown this tick"
    );
}

/// Strip the monotonic `[action #N] ` recency stamp that `WorkingMemory::record_action`
/// prepends, returning the raw observation head the entry carries. The head is the
/// first `WM_ACTION_HEAD_CHARS` of the SAME observation string whose full form is the
/// admitted engram content (see `act_observe::apply_act`), so the stripped body is an
/// exact PREFIX of that engram's content — which makes the dedup below a `starts_with`
/// test, not a fuzzy match. A non-action reasoning trace (no stamp) is returned
/// unchanged; it won't prefix an act engram, so it never spuriously dedups.
fn strip_action_stamp(entry: &str) -> &str {
    match entry.strip_prefix("[action #").and_then(|rest| rest.find("] ").map(|i| &rest[i + 2..])) {
        Some(body) => body.trim(),
        // No action stamp: the line is its own body.
        None => entry.trim(),
    }
}

/// #166 near-duplicate collapse: are two surfaced memories "the same thing restated"? After
/// collapsing whitespace and lowercasing, they are if one is a prefix of the other or they share
/// an identical head of `head` chars ([`RecallPolicy::near_duplicate_head`]). Compared char by
/// char in place, so no head is copied out.
fn recall_near_duplicate(a: &str, b: &str, head: std::num::NonZeroUsize) -> bool {
    fn norm(s: &str) -> String {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    }
    let (na, nb) = (norm(a), norm(b));
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na.starts_with(&nb) || nb.starts_with(&na) {
        return true;
    }
    na.chars().zip(nb.chars()).take_while(|(x, y)| x == y).count() >= head.get()
}


#[async_trait]
impl Faculty for RecallFaculty {
    fn id(&self) -> FacultyId {
        FacultyId::Recall
    }

    // Perception tier (reacts_to_broadcast() == false, the default): recall
    // reacts to the raw world-state, bidding its memories into phase 1 so the
    // deliberation faculty can condition on them in phase 2.
    async fn contribute(&self, ws: &Workspace) -> Option<Contribution> {
        let now = (self.clock)();

        // The per-tick recall budget, scaled by the served model's capability
        // (context window). Computed BEFORE the fetch so the over-fetch covers the
        // budget's count, not a flat constant — a cloud-class window can surface
        // more than the historical 5, a tight 4B fewer.
        // How many memories, by the served model's capability (its cognitive load, measured);
        // never how many tokens: her view's one allocation prices the block and picks its
        // level (FLOW-IMPLEMENTATION-PLAN §2d), where a window share cut it before.
        let capable = recall_count_for_window(self.context_window);
        let surface_count = match self.limit {
            Some(cap) => capable.min(cap.get()),
            None => capable,
        };

        // Fetch candidates WITHOUT recording hits — we record the hit on what we
        // actually SURFACE (below), not on candidates that lose the re-rank.
        // Over-fetch when re-ranking so a relevant-but-lower-salience memory can
        // still win.
        let fetch_n = if self.embedder.is_some() {
            surface_count
                .saturating_mul(self.policy.rerank_breadth.get())
                .max(surface_count)
        } else {
            surface_count
        };
        // Nothing was said: nothing to recall for (`focused_query`).
        let query = focused_query(&ws.world_state)?;
        let candidates = self.admission_state.recall_candidates(now, fetch_n);
        if candidates.is_empty() {
            return None;
        }

        // Score: (blended_score, engram, salience, relevance). With an embedder,
        // blended_score mixes cosine-relevance-to-the-burst with salience — so
        // recall ORDERS by the RELEVANT memory, not just the salient/recent one —
        // and `relevance` is retained SEPARATELY so the closest-match floor can
        // gate on it (a high-salience but topically-unrelated nag blends well above
        // any sane blended floor, yet its cosine is ~0 and must be dropped).
        // Without an embedder there is no relevance signal: blended_score IS
        // salience (candidates already in that order) and relevance is 1.0 so the
        // floor never fires (pure salience×recency, backward-compatible).
        // The 4th element is `passes_gate`: did this candidate clear the relevance
        // gate? The DECISION lives behind the [`RecallRanker`] adapter seam —
        // implementation A ([`SignificanceRanker`]) gates by significance vs the
        // space's MEASURED unrelated-null and blends for ordering; a trained
        // ranker (learned head over the same features, rustc-graded labels) slots
        // in via [`with_ranker`](Self::with_ranker) and is A/B'd on the replay
        // bench against A before shipping. No embedder → no relevance signal →
        // everything passes (pure salience×recency, unchanged).
        let null = self.embedder.as_ref().and_then(|e| e.unrelated_null());
        let scored: Vec<(f32, Engram, f32, bool, f32)> = match &self.embedder {
            Some(embedder) => {
                // Embed the query AND every candidate CONCURRENTLY. Each embed is an
                // independent IO future on the neural/grid backend; awaiting them in
                // a serial loop stalled the whole tick on N sequential round-trips —
                // a starved-FIFO blocker that grew with the over-fetch multiplier.
                // `join` races the query against the candidate batch as one organic
                // unit; the cache still collapses repeats to a sync hit.
                let query_fut = embedder.embed(query);
                let cand_futs =
                    join_all(candidates.iter().map(|(e, _)| embedder.embed(&e.content)));
                let (query, cand_embeds) = join(query_fut, cand_futs).await;
                // A text the embedder gave no vector for has UNKNOWN relevance: it is not judged this
                // tick, never scored as a cosine of 0 and called irrelevant (the M5, 2026-12-22: 2,205
                // refused recall embeds in 110 minutes, each read as "nothing relevant"). With no
                // query vector nothing is judged; a candidate with none sits this tick out. Both are
                // said by the probe below, by count, and retried on the next tick.
                let query = match query {
                    Ok(query) => query,
                    Err(unavailable) => {
                        recall_unjudged(self.persona_id, candidates.len(), &unavailable, true);
                        return None;
                    }
                };
                let unjudged = cand_embeds.iter().filter_map(|embedded| embedded.as_ref().err()).fold((0usize, None), |(n, _), why| (n + 1, Some(why)));
                if let (n, Some(why)) = unjudged {
                    recall_unjudged(self.persona_id, n, why, false);
                }
                // Rank + gate through the adapter (content never crosses the seam —
                // embeddings and usage signals only, so no ranker CAN regress to
                // string matching).
                let ranker_cands: Vec<crate::cognition::recall_ranker::RecallCandidate<'_>> =
                    cand_embeds
                        .iter()
                        .zip(candidates.iter())
                        .filter_map(|(emb, (_, salience))| {
                            emb.as_ref().ok().map(|emb| crate::cognition::recall_ranker::RecallCandidate {
                                embedding: emb.as_slice(),
                                salience: *salience,
                            })
                        })
                        .collect();
                let ranker: Arc<dyn crate::cognition::recall_ranker::RecallRanker> = match &self.ranker {
                    // An injected ranker (a trained head, a bench arm) decides.
                    Some(ranker) => Arc::clone(ranker),
                    // Otherwise the statistical ranker, its bar from her focus.
                    None => {
                        // The significance bar comes from the focus junction:
                        // σ(focus), anchored so NEUTRAL == the conventional 3σ.
                        let mut r = crate::cognition::recall_ranker::SignificanceRanker::new(
                            self.relevance_weight,
                            self.policy.relevance_floor,
                        );
                        // The scalar comes from HER focus kernel, per tick —
                        // peek only (a persona who never touched focus reads
                        // the resting setpoint; no state is created for her).
                        let scalar = match crate::cognition::focus::registry().get(&self.persona_id) {
                            // A poisoned lock still holds her last focus: read it, never invent one.
                            Some(held) => match held.lock() {
                                Ok(state) => state.focus(),
                                Err(poisoned) => poisoned.into_inner().focus(),
                            },
                            // She never touched focus: her resting setpoint.
                            None => crate::cognition::focus::RESTING_FOCUS,
                        };
                        r.sigma = self.focus_policy.recall_sigma(scalar);
                        Arc::new(r)
                    }
                };
                let verdicts = ranker
                    .rank(
                        &query,
                        &ranker_cands,
                        crate::cognition::recall_ranker::SpaceCalibration {
                            unrelated_null: null,
                        },
                    )
                    .await;
                // the verdicts are for the judged candidates, in order
                let mut s: Vec<(f32, Engram, f32, bool, f32)> = candidates
                    .into_iter()
                    .zip(&cand_embeds)
                    .filter(|(_, embedded)| embedded.is_ok())
                    .map(|(candidate, _)| candidate)
                    .zip(verdicts)
                    .map(|((engram, salience), v)| {
                        (v.score, engram, salience, v.passes, v.attention_bid)
                    })
                    .collect();
                s.sort_by(|a, b| b.0.total_cmp(&a.0));
                s
            }
            None => candidates
                .into_iter()
                .map(|(engram, salience)| (salience, engram, salience, true, salience))
                .collect(),
        };

        // Apply the budget: the relevance gate (standout / small-pool floor,
        // computed above), capability-scaled count, and a context-window token
        // ceiling. Ordered by blended score, so we take the most relevant+salient
        // first; the gate uses `continue` (not `break`) because a low-relevance
        // high-salience nag can rank above a genuinely relevant memory under the
        // blend, and we want to skip the nag and keep scanning for the relevant one.
        let mut surfaced: Vec<(f32, Engram, f32, f32)> = Vec::with_capacity(surface_count);
        for (blended, engram, salience, passes_gate, attention_bid) in scored.into_iter() {
            if surfaced.len() >= surface_count {
                break;
            }
            if !passes_gate {
                continue; // does not stand out from the pool — junk in the prompt
            }
            // A memory of a line this act already carries is that line: it takes no slot and no
            // hit, so a memory she is not shown is never reinforced (my message's own memory rose
            // 0.48 -> 0.88 salience over Aiko's seven steps on 515e425447, never shown once).
            if crate::cognition::context_streams::recall::said(&engram).is_some_and(|line| ws.turns.iter().any(|turn| turn.source.is_some_and(|source| source.event.as_u128() == line))) {
                continue;
            }
            // #166: skip a memory that merely RESTATES one already surfaced this tick.
            // The persona's own near-identical recent turns (e.g. three "I ran
            // `code/tree` to explore the workspace…" with different tails) otherwise
            // take every recall slot with one restated thought, drowning distinct
            // knowledge — and recall-hit uplift then entrenches the restatement. Keep
            // the highest-blend copy (we scan best-first) and `continue` scanning for a
            // genuinely different memory, mirroring the `passes_gate` skip above.
            if surfaced
                .iter()
                .any(|(_, e, _, _)| recall_near_duplicate(&e.content, &engram.content, self.policy.near_duplicate_head))
            {
                continue;
            }
            surfaced.push((blended, engram, salience, attention_bid));
        }

        // Recency→semantic handoff: drop any surfaced engram the recency channel
        // (working memory) ALREADY carries this tick. The persona's own just-happened
        // act lands in BOTH tiers by design — an 800-char head in working memory, the
        // full result-as-memory as an engram (`act_observe::apply_act`). Surfacing
        // both in one prompt shows the act twice (head in `[working-memory]`, full
        // body in `[recall]`) and burns prefill on a byte-overlapping block. The
        // recency channel owns what just happened; recall is for the broader past
        // ([[act-results-need-a-recency-channel-not-semantic-recall]]). The WM head is
        // an exact prefix of the engram content, so `starts_with` is precise — and
        // once the act ages out of the small WM window, recall surfaces the full
        // engram again. Done AFTER budgeting so we never record a recall hit (below)
        // on a memory we drop here.
        if let Some(wm) = &self.working_memory {
            let recent = wm.recent();
            let wm_bodies: Vec<&str> = recent
                .iter()
                .map(|e| strip_action_stamp(e))
                .filter(|b| b.chars().count() >= self.policy.working_memory_body)
                .collect();
            if !wm_bodies.is_empty() {
                surfaced.retain(|(_, engram, _, _)| {
                    !wm_bodies.iter().any(|b| engram.content.starts_with(b))
                });
            }
        }
        let scored = surfaced;

        // Nothing cleared the closest-match floor — surface nothing rather than
        // pad the prompt with irrelevant memory (the bug this fixes: 5 salience-1.0
        // but cosine-~0 nags polluting every turn).
        if scored.is_empty() {
            return None;
        }

        // Close the loop on what we ACTUALLY surface — Hebbian rehearsal on the
        // memories the persona truly used this tick (uplift + persistence).
        let surfaced_ids: Vec<Uuid> = scored.iter().map(|(_, e, _, _)| e.id).collect();
        self.admission_state.record_recall_hits(&surfaced_ids, now);
        crate::cognition::vitals_pulse::record_recall(self.persona_id, surfaced_ids.len() as u64);

        // RTOS probe at the hippocampus seam: WHAT query conditioned recall and
        // WHAT won, with the scores the model never sees. This is how a
        // wrong-memory-surfaced bug is diagnosed from the log (glass-boxed live
        // 2026-07-10: 11 different coding exam tasks each recalled the identical
        // stale room imperative — without this probe the ranking was a black box).
        tracing::info!(
            probe_class = "recall.surface",
            persona_id = %self.persona_id,
            query = %query,
            embedder = self.embedder.is_some(),
            relevance_weight = self.relevance_weight,
            unrelated_null = ?null,
            surfaced = %scored
                .iter()
                .map(|(blended, e, sal, _)| format!(
                    "[blend={blended:.3} sal={sal:.3} | {}]",
                    e.id
                ))
                .collect::<Vec<_>>()
                .join(" "),
            "recall surfaced {} memor{}",
            scored.len(),
            if scored.len() == 1 { "y" } else { "ies" }
        );

        // The faculty's bid salience: max(blended score, intrinsic_salience). The
        // `.max` removes the regression where a lexically-thin burst (cosine ≈ 0)
        // would halve recall's bid to 0.5·salience and silently under-weight it
        // in the arbiter — recall now never bids BELOW the surfaced memory's own
        // salience, and a highly-relevant hit can bid ABOVE it. (`f32::max` also
        // returns the finite operand if the other is NaN — defensive.)
        // The faculty's workspace bid: attention honors EVIDENCE. The ranker maps
        // each surfaced memory's significance to a bid (Φ(z) for the statistical
        // ranker — the probability the similarity is not noise); the block bids at
        // the STRONGEST surfaced evidence, so a 5.5σ memory holds its seat against
        // the 0.9 standing-framing floor instead of being evicted from the prompt
        // (the utilization failure this fixes: she answered "I don't know" about a
        // fact her hippocampus HAD surfaced — glass-boxed live 2026-07-10, #130).
        // Floored by the historical max(blend, salience) so the no-embedder and
        // uncalibrated paths keep their exact prior bids.
        let top_salience = scored
            .iter()
            .map(|(_, _, _, bid)| *bid)
            .fold(scored[0].0.max(scored[0].2), f32::max)
            .clamp(0.0, 1.0);
        // What she recalls reaches her view as a Collection, one item per memory
        // (`context_streams::recall`): published here, read by her view as its newest frame. Most
        // relevant first here; weight is its rank, highest most relevant.
        let count = scored.len();
        let memories: Vec<crate::cognition::context_streams::recall::Recalled> = scored
            .iter()
            .enumerate()
            .map(|(rank, (_, engram, _, _))| crate::cognition::context_streams::recall::Recalled { engram: engram.clone(), weight: (count - rank) as u64 })
            .collect();
        // The broadcast names what she recalled in the lines her view shows, by the one renderer.
        let content = memories
            .iter()
            .map(|memory| crate::cognition::context_streams::recall::line(self.persona_id, &memory.engram))
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(frames) = &self.frames {
            let for_line = ws.turns.iter().rev().find_map(|turn| turn.source.map(|source| source.event));
            let frame = crate::cognition::context_streams::recall::RecalledFrame { room: ws.room_id, for_line, memories };
            frames.lock().publish(frame);
        }
        let reasoning = format!(
            "recalled {} memor{} ({})",
            count,
            if count == 1 { "y" } else { "ies" },
            if self.embedder.is_some() { "relevance-ranked vs the burst" } else { "salience×recency" }
        );
        Some(Contribution::context(FacultyId::Recall, content, top_salience, reasoning).trailing())
    }
}

#[cfg(test)]
mod tests;
