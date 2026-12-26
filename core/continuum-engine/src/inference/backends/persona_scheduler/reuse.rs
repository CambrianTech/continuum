//! What a turn's prefill starts from (CONTINUUM-ENGINE 4.15). Her prompt is append-only up to her
//! view's end; past it (the clock, the ask, her newest act) it changes every act. The engine reuses
//! what she holds as far as the new prompt still matches it, and the hybrid's recurrent state can
//! only go back to a checkpoint, so the furthest legal start is her checkpoint at her last view's
//! end, when the new prompt still holds her tokens through it under the same genes. Before this a
//! changed trailer re-prefilled her whole prompt every act (the M5, 2026-11-18, b762170061: reused
//! 0 of 11,834-30,588 tokens on every act).

pub(super) use continuum_persona_engine::turn::History;

/// Where a turn's prefill starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reuse {
    /// The prompt extends what she holds: prefill from `from` (`turn::plan`).
    Append { from: usize },
    /// Rewind her to her checkpoint and prefill from `from`, its end.
    Rewind { from: usize },
    /// Prefill her whole prompt, for the reason named.
    Restart(Miss),
}

impl Reuse {
    /// Whether her prefill starts at or past `seam`, so everything she wrote through it is kept: an append after it, or
    /// a rewind to her checkpoint at or past it (the turn that followed it before her and went unanswered left its tail
    /// past the seam). A restart, or a rewind below the seam, prefills what she wrote again.
    pub(super) fn keeps(self, seam: usize) -> bool {
        match self {
            Self::Append { from } | Self::Rewind { from } => from >= seam,
            Self::Restart(_) => false,
        }
    }
}

/// Why nothing she holds could be reused: the engine's public cause, said on `engine/turn`.
pub(super) use crate::inference::engine_turn::Miss;

/// The tokens two sequences share from their start.
pub(super) use continuum_persona_engine::turn::common_prefix;

/// One of her checkpoints as reuse sees it: the tokens it holds through (exclusive end) and its basis.
#[derive(Clone, Copy)]
pub(super) struct Kept<'a, B> {
    pub end: usize,
    pub basis: &'a B,
}

/// Where `prompt` (under `basis`) starts, given what she holds and her checkpoints, in any order:
/// the furthest one both histories hold unchanged under the same genes. Her head's checkpoint
/// serves a turnover, which changes her view but not her head (the M5, 2026-11-19, 48a1dc80cd: 17
/// of 30 turns re-prefilled from 0 behind an unchanged head, ~180k of 422,847 tokens).
pub(super) struct Decision {
    pub shared: usize,
    pub action: Reuse,
}

pub(super) fn choose<'a, B: PartialEq + 'a>(held: History<'_, B>, kept: impl IntoIterator<Item = Kept<'a, B>>, next: History<'_, B>) -> Decision {
    let comparison = held.compare(&next);
    let shared = comparison.shared;
    let decide = |action| Decision { shared, action };
    let (held, prompt, basis) = (held.tokens, next.tokens, next.basis);
    if let continuum_persona_engine::turn::Prefill::Append { from } = comparison.prefill {
        return decide(Reuse::Append { from });
    }
    let mut kept = kept.into_iter().peekable();
    if kept.peek().is_none() {
        return decide(Reuse::Restart(if held.is_empty() { Miss::Cold } else { Miss::NoCheckpoint }));
    }
    let mut same_genes = kept.filter(|kept| kept.basis == basis).peekable();
    if same_genes.peek().is_none() {
        return decide(Reuse::Restart(Miss::Basis));
    }
    // A checkpoint's end must be held unchanged by both, and leave a token to sample from.
    let rewind = same_genes.map(|kept| kept.end).filter(|end| *end > 0 && *end < prompt.len() && *end <= shared).max();
    decide(match rewind {
        Some(from) => Reuse::Rewind { from },
        None => Reuse::Restart(Miss::Diverged),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h<'a, B>(tokens: &'a [i32], basis: &'a B) -> History<'a, B> {
        History { basis, tokens }
    }

    // what this catches (the M5, 2026-11-18, b762170061): every act re-prefilling her whole prompt
    // because the clock trailer or her own generated tokens no longer matched. A new prompt that
    // keeps her view and changes only what follows it rewinds to her checkpoint; one that diverges
    // before it, or runs under other genes, restarts with its reason; a prompt that extends what she
    // holds still appends (no rewind needed).
    #[test]
    fn a_changed_trailer_rewinds_to_her_checkpoint_and_nothing_else_does() {
        let genes = "base";
        let held: Vec<i32> = (0..100).collect(); // her view (0..80), the old trailer, her generated tokens
        let mut next: Vec<i32> = (0..80).collect();
        next.extend([900, 901, 902]); // a new trailer and her call, rendered differently
        let kept = [Kept { end: 80, basis: &genes }];
        assert_eq!(choose(h(&held, &genes), kept, h(&next, &genes)).action, Reuse::Rewind { from: 80 });

        let mut early: Vec<i32> = (0..40).collect();
        early.push(777); // her view itself changed (a new epoch): before her checkpoint
        early.extend(41..90);
        assert_eq!(choose(h(&held, &genes), kept, h(&early, &genes)).action, Reuse::Restart(Miss::Diverged));

        assert_eq!(choose(h(&held, &genes), kept, h(&next, &"tuned")).action, Reuse::Restart(Miss::Basis));
        assert_eq!(choose(h(&held, &genes), [], h(&next, &genes)).action, Reuse::Restart(Miss::NoCheckpoint));
        assert_eq!(choose(h(&[], &genes), [], h(&next, &genes)).action, Reuse::Restart(Miss::Cold));

        let mut extends = held.clone();
        extends.extend([5, 6]);
        assert_eq!(choose(h(&held, &genes), kept, h(&extends, &genes)).action, Reuse::Append { from: 100 });
    }

    // what this catches (the M5, 2026-11-19, 48a1dc80cd: 17 of 30 turns re-prefilled from 0 behind
    // an unchanged head): a turnover changes her view after her head, so the prompt diverges
    // before her view's checkpoint but after her head's, and it rewinds to her head instead of
    // starting over. The furthest checkpoint both hold wins, whatever order they are kept in.
    #[test]
    fn a_turnover_rewinds_to_her_head_and_the_furthest_held_checkpoint_wins() {
        let genes = "base";
        let held: Vec<i32> = (0..100).collect(); // her head (0..20), her view (20..80), the trailer
        let kept = [Kept { end: 80, basis: &genes }, Kept { end: 20, basis: &genes }];
        let mut turned: Vec<i32> = (0..20).collect();
        turned.extend(500..560); // a new epoch: her view re-rendered behind the same head
        assert_eq!(choose(h(&held, &genes), kept, h(&turned, &genes)).action, Reuse::Rewind { from: 20 });

        let mut trailer: Vec<i32> = (0..80).collect();
        trailer.push(900);
        assert_eq!(choose(h(&held, &genes), kept, h(&trailer, &genes)).action, Reuse::Rewind { from: 80 });

        let mut head_changed: Vec<i32> = vec![777];
        head_changed.extend(1..90);
        assert_eq!(choose(h(&held, &genes), kept, h(&head_changed, &genes)).action, Reuse::Restart(Miss::Diverged));

        let mixed = [Kept { end: 80, basis: &"tuned" }, Kept { end: 20, basis: &genes }];
        assert_eq!(choose(h(&held, &genes), mixed, h(&trailer, &genes)).action, Reuse::Rewind { from: 20 }, "only her checkpoints under these genes count");
    }

    // what this catches (the M5, 2026-12-09 23:36Z, 2aee58fb18): after a restart three minds held an unanswered turn's
    // tail past the generation their next act followed (77, 89 and 446 tokens), reuse rewound to the checkpoint at that
    // seam, and resume refused anything but an append, so 116k to 211k tokens were sent whole. A rewind at the seam
    // keeps her work; one below it, or a restart, does not.
    #[test]
    fn a_follow_keeps_her_work_by_an_append_or_a_rewind_at_its_seam() {
        let genes = "base";
        let held: Vec<i32> = (0..103).collect(); // through her answered generation (100), then an unanswered turn's tail
        let mut next: Vec<i32> = (0..100).collect();
        next.extend([900, 901]); // her next act follows the same generation with its own tail
        let at_seam = [Kept { end: 100, basis: &genes }];
        let decided = choose(h(&held, &genes), at_seam, h(&next, &genes)).action;
        assert_eq!(decided, Reuse::Rewind { from: 100 });
        assert!(decided.keeps(100), "a rewind to the checkpoint at her seam keeps what she wrote");
        assert!(Reuse::Append { from: 103 }.keeps(100));
        assert!(!Reuse::Rewind { from: 80 }.keeps(100), "below the seam she would prefill what she wrote");
        assert!(!Reuse::Restart(Miss::Diverged).keeps(100));
    }
}
