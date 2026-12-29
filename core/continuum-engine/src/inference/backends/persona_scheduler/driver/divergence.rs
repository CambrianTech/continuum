//! Where her new prompt left what she holds, in words. A context is a FIFO (CONTINUUM-ENGINE.md, "the
//! governing law"): the head never changes, the middle only appends, only the tail may change. When a
//! prompt diverges inside what she holds, everything after that point is prefilled again (the M5,
//! 2026-11-25 22:00 to 22:10Z: 137k of 493k resident prompt tokens, 27% of the Core, rewritten 3 to 12k
//! tokens before the previous act's end). One probe a turn names what changed there, so the codec's
//! act-boundary rewrite (plan S1) is read from the live node, never guessed.
//! cold: once a turn, at her bind, never per step.

use continuum_persona_engine::persona::PersonaId;
use llama::Model;

use super::super::TurnStream;

/// The words read on each side of the divergence: enough to name the item that changed.
const AROUND: usize = 96;

/// Probe a divergence inside what she holds; a prompt that extends all of it (an append) is silent. `model` puts
/// the divergence in words, and is `None` for a private stream (her mind room): its counts are said and its text never
/// reaches the probe log (Cormac, 2026-12-29; the M5 held 15 such rows of two minds' mind rooms).
pub(super) fn probe(model: Option<&Model>, persona: PersonaId, held: &[i32], prompt: &[i32], shared: usize) {
    if shared >= held.len() {
        return;
    }
    let around = model.map(|model| Words::around(model, held, prompt, shared));
    use crate::inference::engine_turn::{say_diverged, Around, EngineDiverged};
    say_diverged(
        EngineDiverged { persona: persona.0, held_tokens: held.len() as u64, prompt_tokens: prompt.len() as u64, shared_tokens: shared as u64 },
        around.as_ref().map(|words| Around { before: &words.before, held_after: &words.held_after, prompt_after: &words.prompt_after }),
    );
}

/// Whether a divergence on `stream` may be put in words: never on a private stream, whose text is hers alone.
pub(super) fn worded(stream: TurnStream) -> bool {
    !stream.resident().is_some_and(|stream| stream.is_private())
}

/// The words on each side of a divergence.
struct Words {
    before: String,
    held_after: String,
    prompt_after: String,
}

impl Words {
    fn around(model: &Model, held: &[i32], prompt: &[i32], shared: usize) -> Self {
        // the tokens of `of` between `from` and `to`, as far as it reaches: a window, never past its end
        let words = |of: &[i32], from: usize, to: usize| {
            let to = to.min(of.len());
            of[from.min(to)..to].iter().map(|&token| model.token_to_piece(token)).collect::<String>()
        };
        Self { before: words(held, shared.saturating_sub(AROUND), shared), held_after: words(held, shared, shared + AROUND), prompt_after: words(prompt, shared, shared + AROUND) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_base::mind_room::{mind_room_id, Stream};
    use uuid::Uuid;

    // what this catches (Cormac, 2026-12-29; the M5 held 15 such rows): a divergence in her mind room written to the
    // probe log with the text on each side of it. An open room's and a one-off's stay worded: that is what names the
    // item that changed.
    #[test]
    fn a_private_streams_divergence_is_never_put_in_words() {
        let (her, room) = (Uuid::from_u128(31), Uuid::from_u128(32));
        assert!(!worded(TurnStream::Resident(Stream::of(her, mind_room_id(her)))));
        assert!(worded(TurnStream::Resident(Stream::of(her, room))));
        assert!(worded(TurnStream::OneOff));
    }
}
