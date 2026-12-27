//! The lived prefix a replayed turn is laid onto (IN-PROCESS-LEARNING.md, "One fork verb, three callers": the replay
//! arm), carried from the replay into the engine for one call's lifetime, the way a mind's need is (`inference::need`).
//!
//! A resident's captured call is only its turn's tail: everything before it was her stream. A replay hands that
//! prefix here in her own ids, read back from her capture, so the engine reads the turn she was sent and nothing
//! rendered again. An arm of an experiment cuts whole turns of hers out of it: a cut takes the turn's words and the
//! seam that opened them, so what she was sent before and after the turn meet as two messages. Until the fork verb
//! reads the prefix from her own pages, it is read whole.

use std::future::Future;
use std::ops::Range;
use std::sync::Arc;

/// Her prompt up to a turn, in ids, and the turns of hers to leave out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Onto {
    /// Everything the replayed turn's stream held before its tail: it ends with the last turn she wrote.
    pub tokens: Arc<[i32]>,
    /// The spans of `tokens` to leave out, each one turn she wrote, oldest first.
    pub cut: Vec<Range<usize>>,
    /// The replayed turn's own tail as her capture kept it: what its messages must render to again, id for id.
    pub tail: Arc<[i32]>,
}

/// Why a prefix could not be laid with its cuts.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OntoRefused {
    #[error("the turn written at {at} is not opened by this model's turn seam: its words cannot be cut without guessing where the turn began")]
    NoSeam { at: usize },
    #[error("the cut {start}..{end} is not a span of her {held} tokens after the cut before it")]
    NotASpan { start: usize, end: usize, held: usize },
    #[error("the turn's tail renders to {rendered} tokens now and her capture kept {lived}, first differing at {at}: the template, tokenizer or model is not the one she was served by, so this is not her prompt")]
    TailDrift { at: usize, lived: usize, rendered: usize },
}

impl From<OntoRefused> for crate::ai::inference_error::InferenceError {
    fn from(refused: OntoRefused) -> Self {
        Self::Protocol(refused.to_string()) // cold: a replay arm's refusal, once
    }
}

impl Onto {
    /// The prefix with its cuts. `seam` is what this model's template lays between one message and a turn of hers
    /// (the end of the message, then the generation prompt): every cut turn must be opened by exactly it, and it
    /// is cut with the turn.
    pub fn laid(&self, seam: &[i32]) -> Result<Vec<i32>, OntoRefused> {
        let mut laid = Vec::with_capacity(self.tokens.len());
        let mut from = 0;
        for cut in &self.cut {
            let not_a_span = OntoRefused::NotASpan { start: cut.start, end: cut.end, held: self.tokens.len() };
            let (Some(before), true) = (self.tokens.get(from..cut.start), cut.end <= self.tokens.len() && cut.start <= cut.end) else { return Err(not_a_span) };
            let Some(kept) = before.strip_suffix(seam) else { return Err(OntoRefused::NoSeam { at: cut.start }) };
            laid.extend_from_slice(kept);
            from = cut.end;
        }
        laid.extend_from_slice(self.tokens.get(from..).ok_or(OntoRefused::NotASpan { start: from, end: self.tokens.len(), held: self.tokens.len() })?);
        Ok(laid)
    }

    /// Whether the tail as rendered now is the tail she was sent. Every arm is read after it, the arm with no cut
    /// being the control: a tail that differs by one id makes every arm a prompt she never had.
    pub fn tail_as_lived(&self, rendered: &[i32]) -> Result<(), OntoRefused> {
        let differs = self.tail.iter().zip(rendered).position(|(lived, now)| lived != now);
        match (differs, self.tail.len() == rendered.len()) {
            (None, true) => Ok(()),
            (Some(at), _) => Err(OntoRefused::TailDrift { at, lived: self.tail.len(), rendered: rendered.len() }),
            (None, false) => Err(OntoRefused::TailDrift { at: self.tail.len().min(rendered.len()), lived: self.tail.len(), rendered: rendered.len() }),
        }
    }
}

tokio::task_local! {
    static ONTO: Arc<Onto>;
}

/// Run `call` as a turn laid onto `onto`.
pub async fn with_onto<F: Future>(onto: Arc<Onto>, call: F) -> F::Output {
    ONTO.scope(onto, call).await
}

/// The prefix the calling turn is laid onto: `None` for every turn but a replay's.
pub fn current() -> Option<Arc<Onto>> {
    ONTO.try_with(Arc::clone).ok() // ok: no scope is the answer for every turn that is not a replay arm
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: an arm that cuts a turn of hers and leaves its opening seam (an empty turn she never wrote), or
    // cuts where no seam opens the span (a prompt the template never produced), or reads a cut out of order as one.
    #[test]
    fn a_cut_takes_the_turn_and_the_seam_that_opened_it_or_is_refused() {
        let seam = [7, 8];
        // told, seam, her turn (20 21), told (30), seam, her turn (40)
        let tokens: Arc<[i32]> = [1, 2, 7, 8, 20, 21, 30, 7, 8, 40].into();
        let onto = |cut: Vec<Range<usize>>| Onto { tokens: Arc::clone(&tokens), cut, tail: [50, 51, 52].into() };
        assert_eq!(onto(vec![]).laid(&seam), Ok(tokens.to_vec()), "no cut: as she was sent it");
        assert_eq!(onto(vec![4..6]).laid(&seam), Ok(vec![1, 2, 30, 7, 8, 40]));
        assert_eq!(onto(vec![4..6, 9..10]).laid(&seam), Ok(vec![1, 2, 30]), "the last turn too: the tail's own turn end follows");
        assert_eq!(onto(vec![5..6]).laid(&seam), Err(OntoRefused::NoSeam { at: 5 }));
        assert_eq!(onto(vec![9..10, 4..6]).laid(&seam), Err(OntoRefused::NotASpan { start: 4, end: 6, held: 10 }));
        assert_eq!(onto(vec![4..11]).laid(&seam), Err(OntoRefused::NotASpan { start: 4, end: 11, held: 10 }));
        // what this catches: a control arm read after a tail that drifted (another template, tokenizer or model): one
        // id differing at equal length, or a tail a token longer or shorter, served as if it were her prompt.
        let control = onto(vec![]);
        assert_eq!(control.tail_as_lived(&[50, 51, 52]), Ok(()));
        assert_eq!(control.tail_as_lived(&[50, 99, 52]), Err(OntoRefused::TailDrift { at: 1, lived: 3, rendered: 3 }));
        assert_eq!(control.tail_as_lived(&[50, 51]), Err(OntoRefused::TailDrift { at: 2, lived: 3, rendered: 2 }));
        assert_eq!(control.tail_as_lived(&[50, 51, 52, 53]), Err(OntoRefused::TailDrift { at: 3, lived: 3, rendered: 4 }));
    }
}
