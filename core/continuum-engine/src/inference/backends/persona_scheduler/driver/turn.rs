//! A turn in flight and where its time went.

use super::*;

/// A turn in flight: what she asked, its token ids, and how far it has come. The frame loop
/// advances it a step at a time; between steps another mind may be bound, and her blocks hold
/// exactly what her turn has computed so far.
pub(super) struct Turn {
    pub(super) req: TurnRequest,
    pub(super) id: PersonaId,
    pub(super) one_off: bool,
    pub(super) prompt: std::sync::Arc<[i32]>,
    /// Where her blocks ended when this act followed a generation of hers: she must still hold through it when bound.
    pub(super) seam: Option<usize>,
    pub(super) basis: Basis,
    pub(super) genes: Genes,
    pub(super) phase: Phase,
    pub(super) submitted: Instant,
    pub(super) ready_since: Instant,
    pub(super) spent: Spent,
    /// Where her view ends in `prompt` (CONTINUUM-ENGINE 4.15): a prefill chunk ends exactly there
    /// and she is checkpointed, so her next act resumes from it. `None` for a turn with no view.
    pub(super) boundaries: Boundaries,
    /// Her answer, as Emit numbers it.
    pub(super) answer: emit::AnswerSeq,
    /// Raised by Emit when her answer has ended on a stop sequence or her caller hung up; read at
    /// each step without a lock.
    pub(super) halt: Arc<emit::Halt>,
    /// Tokens of her answer emitted before a device failure rewound her (driver/recover.rs): her prompt now ends with
    /// them, and her generated count resumes from here, so nothing is emitted twice and her cap still holds.
    pub(super) emitted_before: usize,
}

impl Turn {
    /// Whether this turn's prefill rows are hers to learn from (`Driver::in_work_learns`): see [`learns`].
    pub(super) fn learns(&self) -> bool {
        learns(self.req.stream, self.spent.start)
    }
}

/// Whether a turn's prefill rows may learn: only a resident's own stream, and only what she newly lived (an appended
/// tail). Asked before her shadow is grown, attached or stepped, so a turn that may not learn costs and keeps nothing.
fn learns(stream: Option<continuum_base::mind_room::Stream>, start: Option<crate::inference::engine_turn::Start>) -> bool {
    stream.is_some_and(|stream| !stream.is_private()) && matches!(start, Some(crate::inference::engine_turn::Start::Append))
}

/// Where a turn stands.
#[derive(Clone, Copy)]
pub(super) enum Phase {
    /// Not bound yet: what her prefill starts from is decided against her blocks when she is.
    Waiting,
    /// Her prompt from `pos` is still to prefill.
    Prefilling { pos: usize },
    /// `token` is sampled and not yet emitted; it is decoded at `pos` if she goes on.
    Decoding { token: i32, pos: Pos, generated: usize },
}

/// Where a turn's time went, for its one probe row.
#[derive(Default)]
pub(super) struct Spent {
    /// Her once-only transitions: first frame started, first native progress.
    pub(super) milestones: transition::Milestones,
    pub(super) reused: usize,
    /// This turn checkpointed a view end past her previous one: unanswered, it takes it back (`Driver::withdraw_view`).
    pub(super) advanced_view: bool,
    pub(super) shared_prefix_tokens: usize,
    /// How her prefill started; `None` until her bind decides it.
    pub(super) start: Option<crate::inference::engine_turn::Start>,
    pub(super) checkpoint_ms: u64,
    /// Her prefill time when this turn last kept a checkpoint: what a rung on her ladder is spaced by.
    pub(super) kept_at: std::time::Duration,
    /// A rung this turn tried was refused: it takes no more, so a failing capture is not retried at every step.
    pub(super) rungs: Rungs,
    pub(super) first_step: Option<std::time::Duration>,
    pub(super) longest_gap: std::time::Duration,
    pub(super) switch: std::time::Duration,
    pub(super) prefill: std::time::Duration,
    pub(super) decode: std::time::Duration,
    /// Of `decode`: the forward pass to its landed result (decode and sync), and the sampler. What
    /// is left of `decode` is the frame's own work around them (CONTINUUM-ENGINE 4.16: the M5 at
    /// 7f67dc28d0 decoded ~10 ms/token slower than llama-bench on the same GGUF and KV type).
    pub(super) forward: std::time::Duration,
    /// Of `decode`: waiting for the forward pass to land on the GPU.
    pub(super) gpu: std::time::Duration,
    pub(super) sample: std::time::Duration,
    /// Of her decoded tokens, how many reused a built graph instead of rebuilding it on the CPU.
    pub(super) graphs_reused: u64,
    /// Of her decoded tokens' command buffers, how the device encoded them (`None` where it has no encoder replay).
    pub(super) encodes: Option<llama::EncodeCounts>,
    pub(super) switches: u64,
}

/// Whether this turn may still capture a rung on her ladder.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rungs {
    #[default]
    Open,
    /// A rung was refused: the turn takes no more.
    Refused,
}

impl Rungs {
    pub(super) fn refused(self) -> bool {
        self == Rungs::Refused
    }
}

/// What a step did to its turn.
pub(super) enum Advanced {
    Continues,
    /// She answered: what her `TokenEvent::Done` will say.
    /// `held`: the tokens her stream holds as it ends, read where it ended (the position her undecoded last token
    /// would have taken): her prompt and every token of hers the engine decoded, never a count inferred from `end`.
    Done { tokens_generated: usize, end: super::super::TurnEnd, held: usize },
}


#[cfg(test)]
mod tests {
    use super::learns;
    use crate::inference::engine_turn::Start;
    use continuum_base::mind_room::Stream;

    // what this catches: her private thinking training a shadow (PRIVACY-OF-THOUGHT §5; the M5 to 2026-12-19: three
    // minds' mind-room streams grew and committed one each), a one-off's rows learning, or history she re-prefills
    // after a rewind learned a second time.
    #[test]
    fn only_a_residents_own_appended_rows_learn() {
        let her = uuid::Uuid::from_u128(7);
        let (own, private) = (Stream::of(her, uuid::Uuid::from_u128(9)), Stream::of(her, continuum_base::mind_room::mind_room_id(her)));
        assert!(learns(Some(own), Some(Start::Append)), "her own stream, appending");
        assert!(!learns(Some(private), Some(Start::Append)), "her private stream never learns");
        assert!(!learns(None, Some(Start::Append)), "a one-off is not hers");
        assert!(!learns(Some(own), Some(Start::Rewind)), "re-prefilled history is not newly lived");
        assert!(!learns(Some(own), None), "a start not decided yet");
    }
}
