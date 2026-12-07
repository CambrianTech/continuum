//! Recall's policy: the parameters that decide what she is reminded of, owned in one place with
//! their current defaults (Codex on 5d9a063acc: each one changes a recall decision, so each is a
//! parameter of recall's policy, never a bare constant beside the code that reads it). A recipe, a
//! bench arm or a learned policy sets them through [`super::RecallFaculty::with_policy`].

use std::num::NonZeroUsize;

/// Recall's decision parameters. Lengths are in chars of the text compared.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecallPolicy {
    /// The absolute cosine floor handed to the statistical ranker, for an UNCALIBRATED embedding
    /// space only: never the primary gate, which is significance against the measured null
    /// (live 2026-07-10: under Qwen3-Embedding, unrelated texts scored μ=0.304, so 0.15 filtered
    /// nothing; the significance gate does the work).
    pub relevance_floor: f32,
    /// How many candidates per surfaced memory recall fetches when it re-ranks by relevance, so
    /// a relevant but less salient memory can enter the running; within the retrieval grant.
    pub rerank_breadth: NonZeroUsize,
    /// Two memories are the same thing restated when their normalized texts share a head this
    /// long (or one is a prefix of the other): three restatements of one thought never take
    /// every recall slot (#166). Genuinely distinct memories almost never share it.
    pub near_duplicate_head: NonZeroUsize,
    /// A working-memory entry hides a recalled engram it prefixes only when its body is at least
    /// this long: a trivially short trace is too generic to stand for a distinct memory.
    pub working_memory_body: usize,
}

impl Default for RecallPolicy {
    fn default() -> Self {
        Self {
            relevance_floor: 0.15,
            rerank_breadth: NonZeroUsize::MIN.saturating_add(3),
            near_duplicate_head: NonZeroUsize::MIN.saturating_add(47),
            working_memory_body: 24,
        }
    }
}
