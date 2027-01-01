//! `engine/turn` and `engine/diverged`: a finished turn and a prompt that diverged inside what she held, said on the
//! node's bus as typed values (MIND-PARTS §7, as `engine/swap`; OBSERVABILITY-AS-SUBSTRATE.md, "A run's account").
//! Each was a probe line only, so a window of turns (the plan's rule 3: exact 15-minute windows before and after a
//! change) could be read only by parsing probe text by hand (Joel, 2026-11-30: "the hand calculation is the issue").
//! The value is the topic; the probe stays as narration.

pub use llama::EncodeCounts;
use std::sync::OnceLock;

use continuum_flow::dataflow::{Emitter, TopicName};
use continuum_sage::component::{node, Taken};
use parking_lot::Mutex;
use uuid::Uuid;

use super::backends::persona_scheduler::RequestId;
use continuum_types::ai::refusals::Miss;

/// The node topic every engine's finished turns are said on.
pub const ENGINE_TURN: TopicName = TopicName("engine/turn");

/// The node topic every prompt that diverged inside what its mind held is said on.
pub const ENGINE_DIVERGED: TopicName = TopicName("engine/diverged");

/// Every fact here is said with its moment: the one envelope, below every producer.
pub use continuum_base::time::Stamped;

/// How her prefill started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Start {
    /// Her prompt extends what she holds: only the new tail is prefilled.
    Append,
    /// Rewound to her checkpoint, then the rest prefilled.
    Rewind,
    /// The rewind to her checkpoint failed natively: everything prefilled.
    RewindRefused,
    /// Nothing she held was reused, for this cause.
    Restart(Miss),
}

impl Start {
    /// Whether what this start prefills is what she newly lived: only a tail appended to a generation of hers
    /// (`follows_generation`: the act named her last generated turn and she still held through it). A rewind or a
    /// restart prefills history again; so does a whole prompt that extends what she holds, which is a re-read a stop
    /// interrupted and her checkpoint continues.
    pub fn lived(self, follows_generation: bool) -> bool {
        follows_generation && self == Self::Append
    }
}

/// One finished turn: the request it served, so its completion joins its transitions by identity, and what serving
/// it cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineTurn {
    /// Cumulative unassigned physical members through this answered turn. A lane with only failures emits no sample.
    pub unassigned_members: u64,
    pub request: RequestId,
    pub served: Served,
}

/// What serving one turn cost: where her seconds went, from the engine's own counters. A record of it is kept under its
/// own key (vitals), so it carries no identity of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub persona: Uuid,
    /// A one-off turn (a probe, a measure) rather than a resident's act.
    pub one_off: bool,
    /// The model this turn was served on — the registry id, the same key the render budget reads its
    /// measured prefill rate under (`crate::inference::prefill_rate`). Card de235c12: without it a finished
    /// in-process turn cannot name whose lane it measured.
    pub model: String,
    pub prompt_tokens: u64,
    pub reused_tokens: u64,
    pub shared_prefix_tokens: u64,
    /// How her prefill started; `None` when the turn ended before her bind decided it.
    pub start: Option<Start>,
    pub boundary: Option<u64>,
    pub learned_boundary: Option<u64>,
    pub checkpoint_ms: u64,
    /// From submission to her first step; `None` when she never stepped.
    pub wait_ms: Option<u64>,
    pub longest_service_gap_ms: u64,
    pub switches: u64,
    pub switch_ms: u64,
    pub prefill_ms: u64,
    pub decode_ms: u64,
    pub forward_ms: u64,
    pub graphs_reused: u64,
    /// How the device encoded her decoded tokens' command buffers; `None` where it has no encoder replay.
    pub encodes: Option<EncodeCounts>,
    pub gpu_ms: u64,
    pub sample_ms: u64,
    pub generated: u64,
    pub total_ms: u64,
}

impl Served {
    /// Prompt tokens she prefilled fresh this turn.
    pub fn fresh_tokens(&self) -> u64 {
        self.prompt_tokens.saturating_sub(self.reused_tokens)
    }

    /// The prefill rate this turn measured on the lane: her fresh tokens over the engine's own prefill time
    /// (the device time of her prefill steps — queue waits and switches are not in it). `None` when there is
    /// nothing to measure: every token reused, or no prefill step ran. Whether a sample COUNTS (too short,
    /// inside our own transient) is [`crate::inference::prefill_rate::observe`]'s rule, applied there alone.
    pub fn measured_prefill_tps(&self) -> Option<f64> {
        let fresh = self.fresh_tokens();
        if fresh == 0 || self.prefill_ms == 0 {
            return None;
        }
        Some(fresh as f64 / (self.prefill_ms as f64 / 1000.0))
    }

    /// Whether this turn measures what an act of hers reads: her own act (a one-off turn, a dream or a probe, is none
    /// of hers), whose prefill started, and not the first read after a restart dropped her (`Restart(Cold)` reads her
    /// whole history once, which no act of hers costs again). A rewind is an act's cost and counts.
    pub fn measures_an_act(&self) -> bool {
        !self.one_off && self.start.is_some_and(|start| start != Start::Restart(Miss::Cold))
    }
}

/// The node topic a mind's reading per act is kept on: one value per mind (keyed by her), replaced as her acts finish.
pub const ENGINE_MIND_READING: TopicName = TopicName("engine/mind_reading");

/// What a mind's own acts read fresh over the account's window: the size an act of hers is, measured. Counted by the
/// node's account from `engine/turn` ([`Served::measures_an_act`]) and kept on [`ENGINE_MIND_READING`], so a part that
/// sizes work by her own acts (a dream review's budget) reads it there and names no accounting type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MindReading {
    pub persona: Uuid,
    pub acts: u64,
    pub prompt_tokens: u64,
    pub fresh_tokens: u64,
}

impl MindReading {
    /// No act of `persona`'s counted yet.
    pub fn none(persona: Uuid) -> Self {
        Self { persona, acts: 0, prompt_tokens: 0, fresh_tokens: 0 }
    }

    /// Count `served` when it is hers and measures an act; whether it was counted.
    pub fn count(&mut self, served: &Served) -> bool {
        let counted = served.persona == self.persona && served.measures_an_act();
        if counted {
            self.acts += 1;
            self.prompt_tokens += served.prompt_tokens;
            self.fresh_tokens += served.fresh_tokens();
        }
        counted
    }

    /// Fresh tokens one act of hers reads, as the mean over the acts counted. `None` with no act counted: she is
    /// unmeasured, which is never zero.
    pub fn fresh_per_act(&self) -> Option<u64> {
        self.fresh_tokens.checked_div(self.acts)
    }
}

/// Her new prompt left what she held at `shared`: everything after it is prefilled again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineDiverged {
    pub persona: Uuid,
    pub held_tokens: u64,
    pub prompt_tokens: u64,
    pub shared_tokens: u64,
}

impl EngineDiverged {
    /// What she held past the divergence: prefilled again.
    pub fn rewritten_tokens(&self) -> u64 {
        self.held_tokens.saturating_sub(self.shared_tokens)
    }
}

/// The node's one emitter of a topic: every driver this process starts says on it, so a driver that starts again keeps
/// the same stream.
fn emitter<T: Send + Sync + 'static>(slot: &'static OnceLock<Result<Mutex<Emitter<T>>, Taken>>, topic: TopicName) -> &'static Result<Mutex<Emitter<T>>, Taken> {
    slot.get_or_init(|| node().emitter::<T>(topic).map(Mutex::new))
}

fn emit<T: Send + Sync + 'static>(slot: &'static OnceLock<Result<Mutex<Emitter<T>>, Taken>>, topic: TopicName, value: T) {
    match emitter(slot, topic) {
        Ok(emitter) => {
            emitter.lock().emit(value);
        }
        Err(taken) => continuum_base::probe!(
            class = "engine.topic.unsaid",
            topic = taken.0 .0,
            "another writer holds this topic on the node's bus: the value is in the probe line only"
        ),
    }
}

/// Say a finished `turn` on the node's bus, with its probe.
pub fn say_turn(turn: EngineTurn) {
    static NODE: OnceLock<Result<Mutex<Emitter<Stamped<EngineTurn>>>, Taken>> = OnceLock::new();
    let served = &turn.served;
    continuum_base::probe!(
        class = "persona.engine.turn",
        unassigned_members = turn.unassigned_members,
        request = %turn.request,
        persona = %served.persona,
        model = %served.model,
        one_off = served.one_off,
        prompt_tokens = served.prompt_tokens,
        reused_tokens = served.reused_tokens,
        shared_prefix_tokens = served.shared_prefix_tokens,
        start = ?served.start,
        boundary = ?served.boundary,
        learned_boundary = ?served.learned_boundary,
        checkpoint_ms = served.checkpoint_ms,
        wait_ms = ?served.wait_ms,
        longest_service_gap_ms = served.longest_service_gap_ms,
        switches = served.switches,
        switch_ms = served.switch_ms,
        prefill_ms = served.prefill_ms,
        decode_ms = served.decode_ms,
        forward_ms = served.forward_ms,
        graphs_reused = served.graphs_reused,
        encodes_replayed = ?served.encodes.map(|e| e.replayed),
        encodes_unrecorded = ?served.encodes.map(|e| e.unrecorded),
        encodes_other_graph = ?served.encodes.map(|e| e.other_graph),
        encodes_buffers_freed = ?served.encodes.map(|e| e.buffers_freed),
        buffer_frees = ?served.encodes.map(|e| e.frees),
        gpu_ms = served.gpu_ms,
        sample_ms = served.sample_ms,
        generated = served.generated,
        total_ms = served.total_ms,
        "persona engine turn"
    );
    emit(&NODE, ENGINE_TURN, Stamped::now(turn));
}

/// The node topic a turn's admission to the engine is said on: her demand begins.
pub const ENGINE_TURN_BEGAN: TopicName = TopicName("engine/turn/began");

/// The node topic a turn that ended without an answer (refused, failed, or her caller hung up) is said on. Every admitted
/// turn ends on this or on `engine/turn`.
pub const ENGINE_TURN_UNANSWERED: TopicName = TopicName("engine/turn/unanswered");

/// Which turn, whose: what joins a turn's admission to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineBegan {
    pub request: RequestId,
    pub persona: Uuid,
    pub one_off: bool,
}

/// Say a turn's admission on the node's bus (its probe is the transition's own).
pub fn say_began(began: EngineBegan) {
    static NODE: OnceLock<Result<Mutex<Emitter<Stamped<EngineBegan>>>, Taken>> = OnceLock::new();
    emit(&NODE, ENGINE_TURN_BEGAN, Stamped::now(began));
}

/// A turn that ended without an answer: its own type, so a listener of both topics tells them apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineUnanswered(pub EngineBegan);

/// Say a turn's end without an answer on the node's bus (its probe is the transition's own).
pub fn say_unanswered(ended: EngineBegan) {
    static NODE: OnceLock<Result<Mutex<Emitter<Stamped<EngineUnanswered>>>, Taken>> = OnceLock::new();
    emit(&NODE, ENGINE_TURN_UNANSWERED, Stamped::now(EngineUnanswered(ended)));
}

/// Say a divergence on the node's bus, in counts only. A context is a FIFO (CONTINUUM-ENGINE.md, "the governing
/// law"): when a prompt diverges inside what she holds, everything after that point is prefilled again (the M5,
/// 2026-11-25 22:00 to 22:10Z: 137k of 493k resident prompt tokens rewritten 3 to 12k tokens before the previous
/// act's end). The probe never carries the text on either side: a prompt holds material from every activity of
/// hers, so no room can say whose words they are (Codex and Cormac, 2026-12-29; the M5 held 15 rows of two minds'
/// mind rooms with up to 96 tokens a side). What changed is named by the codec's items, never by her words.
pub fn say_diverged(diverged: EngineDiverged) {
    static NODE: OnceLock<Result<Mutex<Emitter<Stamped<EngineDiverged>>>, Taken>> = OnceLock::new();
    continuum_base::probe!(
        class = "persona.engine.diverged",
        persona = %diverged.persona,
        held_tokens = diverged.held_tokens,
        prompt_tokens = diverged.prompt_tokens,
        shared_tokens = diverged.shared_tokens,
        rewritten_tokens = diverged.rewritten_tokens(),
        "her prompt diverged inside what she holds: everything after this point is prefilled again"
    );
    emit(&NODE, ENGINE_DIVERGED, Stamped::now(diverged));
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: history learned as if she had just lived it. The M5, 2026-12-19 04:29-04:46Z, build
    // 1178bd3bf1: a re-read a stop interrupted resumed as an append of a whole prompt and learned 365 updates
    // while no other turn ended. A whole prompt that extends her blocks does not learn, whether it is that re-read
    // or new text (the cost stated: such an act's new tail waits for her next follow); a follow of her own
    // generation does; no rewind or restart does, followed or not.
    #[test]
    fn only_an_append_that_follows_her_generation_is_lived() {
        assert!(Start::Append.lived(true), "her act's tail after her own generation");
        assert!(!Start::Append.lived(false), "a whole prompt extending what she holds: an interrupted re-read, or new text sent whole");
        for start in [Start::Rewind, Start::RewindRefused, Start::Restart(Miss::Cold), Start::Restart(Miss::Diverged), Start::Restart(Miss::Basis), Start::Restart(Miss::NoCheckpoint)] {
            assert!(!start.lived(true) && !start.lived(false), "{start:?} prefills history");
        }
    }

    // The prefill takes a Duration so its unit is in the type: three bare u64s are swappable at every call site
    // (contract_shape), and a swapped prompt/reused/prefill would silently measure nothing.
    fn served(prompt_tokens: u64, reused_tokens: u64, prefill: std::time::Duration) -> Served {
        Served {
            persona: Uuid::nil(),
            one_off: false,
            model: "fixture".to_string(),
            prompt_tokens,
            reused_tokens,
            shared_prefix_tokens: 0,
            start: Some(Start::Append),
            boundary: None,
            learned_boundary: None,
            checkpoint_ms: 0,
            wait_ms: None,
            longest_service_gap_ms: 0,
            switches: 0,
            switch_ms: 0,
            prefill_ms: u64::try_from(prefill.as_millis()).expect("a fixture duration fits a u64"),
            decode_ms: 0,
            forward_ms: 0,
            graphs_reused: 0,
            encodes: None,
            gpu_ms: 0,
            sample_ms: 0,
            generated: 0,
            total_ms: 0,
        }
    }

    // what this catches (card de235c12): minds served IN PROCESS left the render budget reading a rate nobody
    // wrote — `prefill_rate::observe` had one caller, in the HTTP adapter, so on the IntelMac the persisted point
    // was last written 2026-11-22 (56.6 t/s) while the live engine ran at 9 to 26. A finished turn measures its
    // own lane: fresh tokens over the engine's prefill time; nothing measured when every token was reused or no
    // step ran.
    #[test]
    fn a_finished_turn_measures_its_lanes_prefill_rate() {
        let tps = served(1000, 200, std::time::Duration::from_millis(2_000)).measured_prefill_tps().expect("a fresh prefill measures");
        assert!((tps - 400.0).abs() < 1e-9, "800 fresh tokens over 2 s: {tps} t/s");
        assert_eq!(served(1000, 1000, std::time::Duration::from_millis(2_000)).measured_prefill_tps(), None, "every token reused: nothing was prefilled");
        assert_eq!(served(1000, 0, std::time::Duration::ZERO).measured_prefill_tps(), None, "no prefill step ran");
    }
}
