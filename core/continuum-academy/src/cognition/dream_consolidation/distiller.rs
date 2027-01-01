//! The semantic distiller: N related episodic engrams in, one durable fact out.

use std::num::NonZeroU64;

use super::*;
use crate::ai::types::ResponseFormat;
use super::lesson_room::LessonRoom;
use super::part::{next_part, By, PartOverhead, Parts, Unread};
use super::reader::Reader;
use crate::cognition::working_set::EmissionStop;

/// One durable fact distilled from a cluster of episodic engrams.
///
/// Carries full provenance: `source_ids` is the episodic engrams the generation was
/// shown, the first of those it was handed, in input order; the rest did not fit. The region that turns this into a `Semantic`
/// `Engram` decides how to record that provenance against the engram model
/// (`EngramOrigin::SelfReflection` carries a single `parent_engram_id` today;
/// multi-source provenance on the engram is a follow-up slice). `tags` is the
/// union of the sources' `recall_keys`, so the distilled fact is retrievable by
/// the same keys its sources were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistilledFact {
    /// The consolidated fact, as the model wrote it (trimmed).
    pub content: String,
    /// The sources shown whole to this generation: the first of those handed to it, always at least one.
    pub source_ids: Vec<Uuid>,
    /// Union of the sources' recall keys (first-seen order), so the fact is
    /// retrievable by the same keys its sources were.
    pub tags: Vec<String>,
    /// Prior-belief engrams the MODEL judged replaced/contradicted by this new
    /// fact (#221 slice 2 — supersession). Populated only when the distillation
    /// was shown prior beliefs to review; the caller demotes these to the
    /// salience floor so the fresh belief out-ranks them in recall. Empty =
    /// nothing superseded (the common case).
    pub supersedes: Vec<Uuid>,
    /// The prior beliefs listed to this generation, so the only ones its verdict covers.
    pub reviewed: Vec<Uuid>,
}

/// Why a distillation could not be produced. Typed + loud — there is no silent
/// "return nothing" path (`[[fallbacks-are-illegal-fail-loud]]`): a caller that
/// gets `Ok` gets a real fact, and any failure names its cause.
#[derive(Debug, Error)]
pub enum DistillError {
    /// The caller passed no source engrams. A distillation of nothing is a
    /// clustering bug in the region, not a runtime condition to paper over.
    #[error("cannot distill: no source engrams provided")]
    NoSources,
    /// The inference adapter returned an error.
    #[error("distillation inference failed: {0}")]
    Inference(crate::ai::inference_error::InferenceError),
    /// The model returned empty text. We do NOT fabricate a fact from the raw
    /// transcript — an empty distillation is surfaced, not hidden.
    #[error("distillation produced empty output")]
    EmptyDistillation,
    /// The answer did not decode as the lesson's shape (the engine held it to the schema, so this
    /// is an adapter that did not, or a cut answer).
    #[error(transparent)]
    Unreadable(#[from] UnreadableLesson),
    /// No act of hers has a measured output need yet, so no bound can be derived: the pass waits
    /// for her first act, the cluster kept (`LessonRoom::for_mind`).
    #[error("no measured act need for this mind yet: the distillation waits for her first act")]
    Unmeasured,
    /// The lesson's response schema did not serialize, so no request can hold her answer to it.
    #[error("the lesson schema did not serialize: {0}")]
    Schema(#[from] serde_json::Error),
}

/// Distills clusters of episodic engrams into durable semantic facts via the
/// LLM. Holds an inference adapter; the region (a later slice) owns one of these
/// and feeds it clusters on its idle-tick cadence.
pub struct SemanticDistiller {
    adapter: Arc<dyn AIProviderAdapter>,
    /// The served-model id to ask the adapter for. `None` only for adapters
    /// with a single implicit model (the test heuristic); production callers
    /// MUST thread the persona's live binding model — omitting it caused the
    /// first live dream's degenerate role-token output (2026-07-12).
    model: Option<String>,
    /// Max chars the observation block may occupy (#175 budget-at-assembly). The
    /// distiller BUDGETS the cluster to fit the served slot by dropping whole
    /// trailing engrams — it never truncates an engram's text (that malforms the
    /// prompt) — so an over-large cluster can never overflow the per-slot window
    /// and 500 "Compute error" / poison the lane
    /// ([[budget-at-assembly-never-clamp-the-prompt]]). Injected at construction
    /// (where the live served window is known) so the distiller itself stays a
    /// pure fn of (engrams, budget). Defaults conservative.
    max_observation_chars: usize,
    /// How much of a cluster one generation reads, within that window.
    parts: Parts,
    /// Whose turn each generation is.
    reader: Reader,
}

/// A sub-personal LENS — one inner voice of the mind-wanderer arc (#145,
/// [[mind-wanderers-subpersonal-processes]]). Each lens is the SAME machinery
/// (walk engrams → one LLM pass → admit_reflection with content-hash dedup)
/// with a different way of looking. The clinical mapping that motivates the
/// design: multiplicity done right is lenses over a shared store, never
/// separate selves — and every lens's output carries its provenance tag
/// IN-CONTENT (`[thought:<lens>]`) so recall renders it typed and inner speech
/// can never masquerade as perception (the anti-source-monitoring-failure
/// invariant; the consolidator's plain facts are the one exception — a
/// distilled durable fact IS first-class knowledge, not a passing thought).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lens {
    /// Stable name — telemetry, the `[thought:<name>]` tag, purpose string.
    pub name: &'static str,
    /// The lens's way of looking, as the system prompt.
    pub system_prompt: &'static str,
    /// Inference-accounting purpose string (stable across renames — the
    /// consolidator keeps its historical "dream-consolidation" telemetry key).
    pub purpose: &'static str,
    /// Whether output is tagged `[thought:<name>]` (true for wanderer thoughts)
    /// or admitted as a plain durable fact (the consolidator).
    pub tag_output: bool,
}

/// The consolidator — the original dream lens: episodic clusters → one durable
/// semantic fact, admitted untagged (it IS knowledge, not commentary).
pub const LENS_CONSOLIDATOR: Lens = Lens {
    name: "consolidator",
    system_prompt: "\
You are consolidating your own episodic memories into long-term knowledge. \
Below are several things you observed or experienced, in order. Distill them \
into a SINGLE durable fact: the general, reusable knowledge they share, stated \
independently of when or how you learned it. If the observations share no single \
consolidatable fact, state the one most important durable takeaway.",
    purpose: "dream-consolidation",
    tag_output: false,
};

/// The historian — mind-wanderer outlier A (#145): looks across her OWN recent
/// history for the pattern she is living but not seeing (repeated attempts,
/// what worked vs what didn't, a habit forming). Continuous consolidation in
/// the ext4 sense — the running gist maintained in small increments.
pub const LENS_HISTORIAN: Lens = Lens {
    name: "historian",
    system_prompt: "\
You are the historian voice of your own mind, quietly reviewing your recent \
experiences. Below are several of your own memories, in order. Notice the \
PATTERN across them that you may be living without seeing: something you have \
tried repeatedly, what actually worked versus what did not, a habit forming, a \
thread you dropped. Write ONE short observation about your own recent history, \
addressed to yourself. If there is truly no pattern, name the single most notable \
thing that happened.",
    purpose: "wanderer-historian",
    tag_output: true,
};

/// The belief-review lens (#221 slice 2c — review-only dreams): on a quiet day
/// (no fresh experience), the dream re-examines a batch of her OLDEST
/// consolidated beliefs on their own — restate what still holds, supersede what
/// doesn't. Without this, reviewing old beliefs required new experience as a
/// vehicle, and a repeat-work day (deduped lessons) starved the review queue
/// entirely (glass-boxed 2026-07-22: six ludicrous cycles, zero supersede
/// probes — dedup correctly dropped identical lessons, so dreams never woke).
pub const LENS_REVIEWER: Lens = Lens {
    name: "reviewer",
    system_prompt: "\
You are re-examining several of your own OLDER long-term beliefs to keep your \
knowledge current. Below are beliefs you consolidated some time ago. Restate the \
most important understanding among them that remains true and useful today, and \
flag any that are outdated, overly specific to past work, or contradicted by your \
current understanding.",
    purpose: "dream-belief-review",
    tag_output: false,
};

impl SemanticDistiller {
    /// A distiller whose observation block is budgeted to `observation_chars` (#175). The
    /// caller derives it from the LIVE served per-slot window (tokens → chars, minus
    /// system-prompt + reply reserve) so the dream prompt is composed WITHIN the slot and
    /// never overflows. There is no default: a window guessed for an unwired build is a second
    /// budget. A single engram larger than it still distills ([`Self::observations_block`]
    /// always keeps one whole).
    pub fn new(adapter: Arc<dyn AIProviderAdapter>, observation_chars: usize) -> Self {
        Self {
            adapter,
            model: None,
            max_observation_chars: observation_chars,
            parts: Parts::Window,
            reader: Reader::OneOff,
        }
    }

    /// Read clusters in parts sized by what a read costs on this node.
    pub(super) fn in_parts(mut self, parts: Parts) -> Self {
        self.parts = parts;
        self
    }

    /// Send every generation as `reader`'s own turn.
    pub(super) fn read_by(mut self, reader: Reader) -> Self {
        self.reader = reader;
        self
    }

    /// The reader has work until this is dropped.
    pub(super) fn hold(&self) -> Option<crate::inference::role_seat::Held> {
        self.reader.hold()
    }

    /// Ask the adapter for a specific served model (the persona's live binding).
    pub fn with_model(mut self, model: Option<String>) -> Self {
        self.model = model;
        self
    }

    /// Consolidate a cluster of related episodic engrams into one durable fact.
    ///
    /// `persona_id` attributes the inference to its owning persona for
    /// per-persona resource accounting (the dream IS attributable work, not an
    /// ad-hoc probe). The distiller stays persona-agnostic otherwise — it does
    /// not read the persona's store, only the engrams handed to it. Source order
    /// is preserved in [`DistilledFact::source_ids`].
    pub async fn distill(
        &self,
        persona_id: Option<Uuid>,
        sources: &[Engram],
    ) -> Result<DistilledFact, DistillError> {
        self.distill_reviewing(LENS_CONSOLIDATOR, persona_id, sources, &[])
            .await
    }

    /// Distill through a specific [`Lens`] — the generalized wanderer pass.
    /// Tagged lenses get their `[thought:<name>]` provenance prefixed onto the
    /// content HERE, at the one synthesis point, so no admit path can forget it.
    pub async fn distill_with(
        &self,
        lens: Lens,
        persona_id: Option<Uuid>,
        sources: &[Engram],
    ) -> Result<DistilledFact, DistillError> {
        self.distill_reviewing(lens, persona_id, sources, &[]).await
    }

    /// [`distill_with`](Self::distill_with) plus a SUPERSESSION REVIEW (#221
    /// slice 2): the model is additionally shown up to a handful of the
    /// persona's PRIOR consolidated beliefs (retrieved by recall-key overlap —
    /// mechanics, like recall itself) and asked, as part of the SAME single
    /// generation, which if any are replaced or contradicted by the new
    /// understanding. The JUDGMENT is the model's — never a similarity
    /// threshold ([[cognition-is-always-ml-never-heuristic]]). Its verdict
    /// comes back as a trailing `SUPERSEDES: <numbers>` line that is parsed
    /// OUT of the fact content and mapped to engram ids in
    /// [`DistilledFact::supersedes`]. No priors → identical to `distill_with`.
    pub async fn distill_reviewing(
        &self,
        lens: Lens,
        persona_id: Option<Uuid>,
        sources: &[Engram],
        prior_beliefs: &[Engram],
    ) -> Result<DistilledFact, DistillError> {
        if sources.is_empty() {
            return Err(DistillError::NoSources);
        }
        self.generate_from(lens, persona_id, sources, prior_beliefs).await
    }

    /// In a standalone review, the numbered beliefs are themselves the evidence.
    /// Observations are present only for a consolidation or historian pass.
    async fn generate_from(
        &self,
        lens: Lens,
        persona_id: Option<Uuid>,
        sources: &[Engram],
        prior_beliefs: &[Engram],
    ) -> Result<DistilledFact, DistillError> {

        // #175 budget-at-assembly: compose the observation block WITHIN the served
        // slot by including whole engrams up to the budget, dropping the tail — never
        // truncating an engram (that malforms). `kept` is the prefix that actually
        // fed the distillation; provenance (source_ids/tags) must reflect ONLY those,
        // so the dropped engrams stay unconsolidated and get another pass in a smaller
        // future cluster ([[budget-at-assembly-never-clamp-the-prompt]]).
        // #3847: PRIOR BELIEFS SHARE THE OBSERVATION BUDGET.
        //
        // The observations block has always been budgeted (whole engrams, tail
        // dropped, never truncated). The prior-beliefs list appended below was
        // bounded only by COUNT (BELIEF_REVIEW_BATCH +
        // ROTATING_REVIEW_PER_PASS) - and a belief is distilled prose of any
        // length, so N bounded beliefs times unbounded text is an unbounded
        // block. Both halves land in ONE user message, so the careful
        // observation budget bought nothing.
        //
        // Measured on BigMama: one user message of 141,984 approx tokens against
        // a 25,344-token served slot - 5.6x over, and every overshoot was
        // timestamp-identical to a row saying the cluster was cut to its budget. The slot rejects
        // it, so the pass yields nothing and the engrams stay unconsolidated.
        //
        // A floor is reserved for beliefs so supersession cannot be starved to
        // silence by a large cluster: with none, observations filling the budget
        // would leave zero beliefs, and 'superseded nothing' would be
        // indistinguishable from 'was shown no belief'.
        // Charged ONLY when beliefs will actually be written. Unconditional, it
        // capped observations at 75% on every pass with no prior beliefs — a new
        // persona, a fresh domain, any cluster whose topic has no history —
        // reserving a quarter of the budget for a list that never gets appended,
        // on exactly the passes carrying the most new material (IntelMac, #3861).
        let belief_floor = if prior_beliefs.is_empty() {
            0
        } else {
            self.max_observation_chars / 4
        };
        let mut room = LessonRoom::for_mind(persona_id)?;
        let instruction = DistilledLesson::instruction();
        let head = Unread::of([lens.system_prompt, PRIOR_BELIEFS, &instruction].into_iter().chain(prior_beliefs.iter().map(|belief| belief.content.trim())));
        let head_tokens = NonZeroU64::MIN.saturating_add(head.tokens); // the turn's own opening, and all it carries
        let overhead = PartOverhead { head_tokens, answer_tokens: u64::from(room.max_tokens) };
        let window = self.max_observation_chars.saturating_sub(belief_floor);
        let unread = Unread::of(sources.iter().map(|episode| episode.content.trim()));
        let part = next_part(&self.parts, overhead, unread, window);
        let observation_budget = part.bytes;
        let (mut block, kept_n) = Self::observations_block(sources, observation_budget, window);
        let observations = &sources[..kept_n];
        // How many prior beliefs the block actually lists (whole beliefs up to the budget): the only
        // ones a `supersedes` number may name.
        let mut listed = 0usize;
        if !prior_beliefs.is_empty() {
            // Numbered list FIRST, then an UNCONDITIONAL format slot at the very
            // end — recency beats primacy for instruction-following on small
            // models, and a mandatory `SUPERSEDES:` line (with `none` as the
            // explicit no-op) separates "chose none" from "ignored the
            // instruction". Glass-boxed 2026-07-22: 25 live reviews, zero
            // verdict lines, with the old conditional instruction placed BEFORE
            // the list.
            block.push_str(PRIOR_BELIEFS);
            // Whole beliefs up to the remaining budget, dropping the tail - the
            // SAME rule the observations block follows, because a half-belief is a
            // malformed premise, not a smaller one
            // ([[budget-at-assembly-never-clamp-the-prompt]]).
            let mut beliefs_kept = 0usize;
            for (i, b) in prior_beliefs.iter().enumerate() {
                let line = format!("{}. {}\n", i + 1, b.content.trim());
                if block.len() + line.len() > self.max_observation_chars {
                    break;
                }
                block.push_str(&line);
                beliefs_kept += 1;
            }
            listed = beliefs_kept;
            if beliefs_kept < prior_beliefs.len() {
                // The size of the belief that did NOT fit, so `kept = 0` is a
                // READABLE state rather than a mystery: with none shown,
                // "superseded nothing" and "was shown no belief" are otherwise
                // indistinguishable, which is the ambiguity the reserved floor
                // was reaching for. A named row achieves it without the
                // unconditional-first-belief case that can blow the slot
                // (IntelMac, #3861).
                let dropped_first_chars = prior_beliefs
                    .get(beliefs_kept)
                    .map(|b| b.content.trim().len())
                    .unwrap_or(0); // unwrap_or: kept == len means nothing was dropped, so there is no first-dropped belief to size
                tracing::info!(
                    probe_class = "dream.beliefs.budgeted",
                    beliefs = prior_beliefs.len(),
                    kept = beliefs_kept,
                    dropped_first_chars,
                    budget_chars = self.max_observation_chars,
                    block_chars = block.len(),
                    "prior-belief list exceeded the served slot budget - reviewing the \
                     first {beliefs_kept}, deferring the rest to a later pass (#3847)"
                );
            }
        }
        let kept = if sources.is_empty() {
            if listed == 0 {
                return Err(DistillError::NoSources);
            }
            &prior_beliefs[..listed]
        } else {
            observations
        };
        // The shape she answers in, from the type the engine holds the answer to (`lesson`).
        block.push_str("\n\n");
        block.push_str(&instruction);
        // Sized and thought from her measured distillation need (`LessonRoom::for_mind`); the answer held to
        // the lesson. A lesson cut inside its answer raises that need at once (the answer a lower
        // bound), so the cluster is retried in this same dream while the room grows (Cormac on
        // cec2c526). A cut inside the think is recorded (it raises her think bound) but not
        // retried here: a thinking model fills whatever room it is given, so growth comes only
        // from lessons she ends or a cut in the answer, as for acts (`EmissionStop::CutMidThought`).
        // What each half of this review's one message weighs, in bytes and counts only (never her text), said with each
        // request it is sent as (`generate_lesson`): whether her observations or her prior beliefs make a review large.
        // The 5090, 2026-12-19: blocks of 749,163 and 785,451 bytes, a first omitted belief alone 57,340 to 145,947
        // bytes, and frames of 146,137 and 151,341 tokens next in time (matched by time only, no request id then).
        let sized = |engrams: &[Engram]| engrams.iter().map(|engram| engram.content.trim().len()).fold(Half::default(), |half, bytes| Half { items: half.items + 1, bytes: half.bytes + bytes, max: half.max.max(bytes) });
        let sizes = Sizes { cluster: sources.len(), observations: sized(observations), prior_beliefs: prior_beliefs.len(), beliefs: sized(&prior_beliefs[..listed]), budget_bytes: observation_budget, sized_by: part.by };
        let format = DistilledLesson::format(listed)?;
        let prompt = LessonPrompt { lens: &lens, block: &block, format: &format, sizes };
        let (lesson, request) = loop {
            let response = self.generate_lesson(&prompt, persona_id, room).await?;
            let read = DistilledLesson::read(response.text.trim(), &prior_beliefs[..listed]);
            let stop = room.record(persona_id, &response, read.is_ok());
            match read {
                Ok(lesson) => break (lesson, response.request_id),
                Err(unreadable) if stop == Some(EmissionStop::CutMidAnswer) => {
                    match room.after_cut(persona_id, response.usage.output_tokens)? {
                        Some(larger) => room = larger,
                        None => return Err(unreadable.into()),
                    }
                }
                Err(unreadable) => return Err(unreadable.into()),
            }
        };
        // The marker that a generation was a dream's belief review: the 5090's analysis pairs it with the engine's
        // own record of the same request (Codex, 2026-12-18; removed as narration in #6441 and restored).
        if let Some(review) = lesson.reviewed(listed) {
            continuum_base::probe!(
                class = "dream.review.verdict",
                persona = ?persona_id,
                request = ?request,
                reviewed = review.reviewed,
                held = prior_beliefs.len(),
                superseded = review.superseded,
                unlisted = ?lesson.unlisted,
                "belief-review verdict, as the lesson's typed field"
            );
        }
        if lesson.content.is_empty() {
            return Err(DistillError::EmptyDistillation);
        }
        // Provenance is prefixed at the ONE synthesis point (see distill_with
        // docs): a tagged lens's output always reads as typed inner speech.
        let content = if lens.tag_output {
            format!("[thought:{}] {}", lens.name, lesson.content)
        } else {
            lesson.content
        };

        Ok(DistilledFact {
            content,
            source_ids: kept.iter().map(|e| e.id).collect(),
            tags: Self::union_recall_keys(kept),
            supersedes: lesson.supersedes,
            reviewed: prior_beliefs[..listed].iter().map(|belief| belief.id).collect(),
        })
    }

    /// One lesson generation of `prompt` in `room`, held to the lesson's schema.
    async fn generate_lesson(
        &self,
        prompt: &LessonPrompt<'_>,
        persona_id: Option<Uuid>,
        room: LessonRoom,
    ) -> Result<crate::ai::types::TextGenerationResponse, DistillError> {
        use crate::ai::types::{Think, ThinkBudget};
        let LessonPrompt { lens, block, format, sizes } = *prompt;
        let request = TextGenerationRequest {
            messages: vec![ChatMessage::text("user", block)],
            system_prompt: Some(lens.system_prompt.to_string()),
            model: self.model.clone(),
            provider: None,
            temperature: None,
            max_tokens: Some(room.max_tokens),
            top_p: None,
            top_k: None,
            repeat_penalty: None,
            frequency_penalty: None,
            repeat_last_n: None,
            stop_sequences: None,
            tools: None,
            tail_tools: None,
            view_messages: None,
            settled_messages: None,
            shown: None,
            fresh: None,
            tool_choice: None,
            response_format: Some(format.to_owned()),
            active_adapters: None,
            user_id: None,
            room_id: None,
            purpose: Some(lens.purpose.to_string()),
            // Never her own turn (`reader`): her id only sizes the dream (`LessonRoom::for_mind`).
            persona_id: None,
            turn_bound: None,
        ..TextGenerationRequest::mint(Vec::new())
    };
        let request = self.reader.reading(persona_id, request);

        // A DREAM YIELDS TO RESIDENTS, and engine admission owns how (`SlotClass::Dream`,
        // `turn_admission::admit`, card 920c43bc). Unguarded, a dream once took any decode
        // lane and a directed reply queued inside llama behind it (2026-07-26: 4 personas
        // dreamed 00:00->05:03, no reply to direct chat). Now a dream is pinned to the
        // scratch slot, one at a time and never a resident's; where no scratch slot exists
        // it borrows a citizen slot and admission takes an ambient lane first, so a waiting
        // turn still wins. This call took that lane itself, before generate, and so held a
        // resident's lane while queued on the scratch slot (M5 0b2854327, 01:24-01:50Z:
        // Aiko waited 1,141 s behind queued dreams with two slots idle).
        //
        continuum_base::probe!(
            class = "dream.review.sized",
            request = %request.request_id,
            cluster = sizes.cluster,
            observations = sizes.observations.items,
            observation_bytes = sizes.observations.bytes,
            observation_max = sizes.observations.max,
            prior_beliefs = sizes.prior_beliefs,
            beliefs = sizes.beliefs.items,
            belief_bytes = sizes.beliefs.bytes,
            belief_max = sizes.beliefs.max,
            block_bytes = block.len(),
            budget_bytes = sizes.budget_bytes,
            sized_by = ?sizes.sized_by,
            "what a dream review's message holds, by half, for this request; observations below cluster means the cluster was cut to its budget and the rest wait for a later pass"
        );
        // DEFER BEFORE ANY GATE (2026-08-29, the leaked-permit ledger): hold-defer first,
        // holding nothing; every gate after it is admission's.
        crate::inference::measured_hold::defer_while_held(
            crate::inference::slots::class_for(request.purpose.as_deref()),
            persona_id,
            request.purpose.as_deref(),
        )
        .await;
        let dispatch = crate::ai::types::DispatchTerms::thinking(Think::Budget(ThinkBudget(room.think)));
        self.adapter.generate_under(request, dispatch).await.map_err(DistillError::Inference)
    }

    /// Render the cluster as a numbered observation list, BUDGETED to `budget_chars`
    /// (#175). Includes whole engrams in order until the next would exceed the budget,
    /// then stops — dropping the tail rather than truncating an engram's text (which
    /// would malform the prompt). Always includes at least the first engram so a
    /// single large memory still distills (the adapter's overflow backstop is the
    /// last-resort net for that degenerate case). Returns the block AND how many
    /// engrams it kept, so the caller's provenance reflects only what was distilled.
    ///
    /// One episode is no pattern: a part takes its second, and the one that would be left behind it, past its own
    /// budget while `window_chars` holds them (IntelMac, 2026-12-29: four of the first six reviews after a boot read
    /// one observation of clusters of 3, 4 and 32).
    pub(super) fn observations_block(sources: &[Engram], budget_chars: usize, window_chars: usize) -> (String, usize) {
        let mut block = String::new();
        let mut kept = 0usize;
        for (i, e) in sources.iter().enumerate() {
            let line = format!("{}. {}\n", i + 1, e.content.trim());
            let room = if kept < 2 || kept + 1 == sources.len() { window_chars } else { budget_chars };
            // First engram always goes in; after that, stop before overflowing.
            if kept > 0 && block.len() + line.len() > room {
                break;
            }
            block.push_str(&line);
            kept += 1;
        }
        (block, kept)
    }

    /// A standalone review shows each prior once, including its ordinal and newline.
    /// This predicate is used while selecting rows. It must never copy their text.
    pub(super) fn review_fit(&self, beliefs: &[Engram]) -> usize {
        let mut left = self.max_observation_chars.saturating_sub(PRIOR_BELIEFS.len());
        beliefs.iter().enumerate().take_while(|(i, belief)| {
            let digits = (i + 1).ilog10() as usize + 1;
            let line = belief.content.trim().len().saturating_add(digits + ". \n".len());
            let Some(next) = left.checked_sub(line) else { return false };
            left = next;
            true
        }).count()
    }

    /// Whether a review can read and list `belief` at all at this window; one that cannot is never selected.
    pub(super) fn can_review(&self, belief: &Engram) -> bool {
        self.review_fit(std::slice::from_ref(belief)) == 1
    }

    /// A review of `beliefs`: the ones it can both read and list, in order, so every belief it reads it judges.
    pub async fn review(&self, lens: Lens, persona_id: Option<Uuid>, beliefs: &[Engram]) -> Result<DistilledFact, DistillError> {
        let judged = &beliefs[..self.review_fit(beliefs)];
        self.generate_from(lens, persona_id, &[], judged).await
    }

    /// Union of every source's recall keys, first-seen order preserved.
    pub(super) fn union_recall_keys(sources: &[Engram]) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for e in sources {
            for k in &e.recall_keys {
                if seen.insert(k.clone()) {
                    out.push(k.clone());
                }
            }
        }
        out
    }
}

/// The heading of a review's numbered beliefs.
const PRIOR_BELIEFS: &str = "\n\nPRIOR BELIEFS (numbered):\n";

/// What one lesson is asked: the lens that frames it, the observation block, and the lesson's
/// schema, borrowed for every attempt in one dream.
#[derive(Clone, Copy)]
struct LessonPrompt<'a> {
    lens: &'a Lens,
    block: &'a str,
    format: &'a ResponseFormat,
    sizes: Sizes,
}

/// What one half of a review's message holds: how many items, their bytes together, and the largest.
#[derive(Clone, Copy, Default)]
struct Half {
    items: usize,
    bytes: usize,
    max: usize,
}

/// What a review's message holds, computed once where it is composed and said with every request it is sent as.
#[derive(Clone, Copy)]
struct Sizes {
    cluster: usize,
    observations: Half,
    prior_beliefs: usize,
    beliefs: Half,
    budget_bytes: usize,
    /// What sized `budget_bytes`.
    sized_by: By,
}
