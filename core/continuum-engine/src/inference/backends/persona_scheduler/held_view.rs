//! Her stream's tokens, kept from her last act: her next act encodes only what is new (rule 9b: text is
//! tokenized once at the edge where it enters; nothing tokenized is tokenized again).
//!
//! Two ways an act's prompt reaches the engine:
//! - **Whole:** a rendered prompt. Within an epoch her view only appends (the codec's law), so it begins
//!   with the view her last act held; the view's text and tokens are kept per stream, and an act whose
//!   prompt begins with them tokenizes only past them. The split is a message boundary, where the template
//!   starts a special token, so the parts tokenize as the whole does.
//! - **After a generation:** what follows a generation of hers that her stream still holds. Her stream is
//!   kept as the engine holds it once her act is answered (her prompt and every token of hers it decoded,
//!   `TurnFacts::held`), and the act's tokens are that strand and the tail's alone. Her own words are never
//!   rendered to text and encoded again (the M5, 2026-12-02, 303ef29327: about 290 tokens an act of her previous
//!   generation re-prefilled, median 213, p90 535; 2 of 95 acts kept it).
//!
//! The M5, 2026-11-26 00:52 to 01:06Z (build 7140): tokenizing her whole prompt each act took 0.27 to
//! 0.36 s at 61k tokens and 4.2 to 7.1 s at 100k to 233k while the Core was busy, all before her turn
//! reached the Core.
//!
//! "Begins with" is decided by structure (her view appends within an epoch) and checked by one
//! comparison of the kept view's bytes against the new prompt's start (a memcmp, ~25 us for 500 KB,
//! against seconds of tokenizing): a template that does not render a prefix identically must never feed
//! her tokens of text she was not sent. "After" is checked by the generation's identity, here, and by the
//! engine's own comparison of her stream, where it must be an append (`TurnError::ContinuationLost`).
//! cold: once an act, on the act's own thread; never on the engine thread.

use std::time::Instant;

use llama::Model;

use crate::inference::llama_server::GenerationKey;
use continuum_context::block::MemoryBlock;
use std::sync::Arc;

use crate::inference::backends::llamacpp::{TurnBlockRefused, TurnBlocks};
use continuum_context::block::FormRefused;

/// What her stream held after her last act, kept to encode only what follows it.
#[derive(Debug, Default)]
struct Held {
    /// The rendered view her last whole prompt began with (empty after a continuation: its tokens were never
    /// a rendering, so no whole render is matched against them).
    text: String,
    /// Her last act's prompt tokens; once she is answered, her strand: the prompt and her decoded generation.
    tokens: Vec<i32>,
    /// Where the view `text` ends in `tokens`; `None` for an entry that holds no view text (spliced, continued).
    view_len: Option<usize>,
    /// The answered generation `tokens` ends with; `None` until her act is answered.
    answered: Option<GenerationKey>,
    /// The rendered pieces her last spliced prompt was built from, tokenized once and held here so her next splice
    /// finds them alive on the library and never tokenizes the same head again.
    pieces: Vec<Arc<MemoryBlock>>,
}

/// Why an act asked to follow a generation of hers cannot: it is refused, never prefilled whole in its place;
/// her caller renders her whole prompt once (a start).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContinuationLost {
    #[error("no act of hers is held on this stream")]
    NothingHeld,
    #[error("her stream's last answered generation is {held:?}, not {asked:?}")]
    OtherGeneration { held: Option<GenerationKey>, asked: GenerationKey },
    /// The engine holds her stream only through `shared` of the `seam` tokens the act appends after (a rewind,
    /// a restore or a genes change between her acts).
    #[error("the engine holds her stream through {shared} tokens, not the {seam} this act appends after")]
    StreamMoved { shared: usize, seam: usize },
    /// The tail does not open at the end of her turn: its first token is not the template's end-of-turn, so the
    /// seam would hold her turn's end twice or never.
    #[error("the tail does not open with her turn's end")]
    SeamUnmarked,
}

/// An act's place in her stream: the stream, the generation it answers as, and how many tokens its prompt was.
#[derive(Debug, Clone, Copy)]
pub struct Strand {
    pub stream: uuid::Uuid,
    pub generation: GenerationKey,
    pub prompt_tokens: usize,
}

/// Each stream's held state, one entry a stream, replaced at every act: bounded by the streams this engine
/// serves (a one-off carries none), about two bytes a character of her view plus four a token.
#[derive(Default)]
pub struct HeldViews {
    held: parking_lot::Mutex<Vec<(uuid::Uuid, Held)>>,
}

impl HeldViews {
    /// Her stream's entry, taken out so no other stream waits while she tokenizes.
    fn take(&self, stream: uuid::Uuid) -> Option<Held> {
        let mut held = self.held.lock();
        held.iter().position(|(who, _)| *who == stream).map(|at| held.swap_remove(at).1)
    }

    fn put(&self, stream: uuid::Uuid, entry: Held) {
        self.held.lock().push((stream, entry));
    }

    /// Her prompt as tokens and where her view ends in them, tokenizing only past the view her last act
    /// held when her prompt begins with it. A turn with no stream, or a view rendered apart from the
    /// prompt, is tokenized whole (`super::prepare`).
    pub fn prepare(&self, model: &Model, stream: Option<uuid::Uuid>, prompt: &str, view: Option<&str>) -> Result<(Vec<i32>, Option<usize>), String> {
        let held_view = view.filter(|view| view.as_ptr() == prompt.as_ptr() && view.len() <= prompt.len());
        let (Some(stream), Some(view)) = (stream, held_view) else { return super::prepare(model, prompt, view) };
        let started = Instant::now();
        let kept = self.take(stream).filter(|kept| !kept.text.is_empty() && view.as_bytes().starts_with(kept.text.as_bytes()));
        let (mut tokens, from) = match kept {
            Some(mut kept) => {
                // an entry with no view (a spliced prompt's, or a continuation's) keeps every token; `prepare` reads
                // only entries that hold view text, which always carry their length
                if let Some(view_len) = kept.view_len {
                    kept.tokens.truncate(view_len);
                }
                (kept.tokens, kept.text.len())
            }
            None => (Vec::new(), 0),
        };
        let reused = tokens.len();
        tokens.extend(model.tokenize(view.get(from..).unwrap_or(""), from == 0, true)?); // unwrap_or: a view no longer than what was kept adds nothing
        let view_len = tokens.len();
        tokens.extend(model.tokenize(prompt.get(view.len()..).unwrap_or(""), false, true)?); // unwrap_or: a view as long as the prompt leaves nothing after it
        self.put(stream, Held { text: view.to_owned(), tokens: tokens.clone(), view_len: Some(view_len), answered: None, pieces: Vec::new() });
        say_tokenized(tokens.len(), reused, started);
        let view_end = (view_len > 0 && view_len < tokens.len()).then_some(view_len);
        Ok((tokens, view_end))
    }

    /// Her prompt as rendered text with her own generated spans between it (`PromptPart`), and the seam after her last
    /// span, where her next act holds her through: the text is tokenized, her spans are her ids as the engine decoded
    /// them, never re-rendered or re-tokenized. Her stream's entry becomes this prompt, so an act that follows it
    /// tokenizes only its tail.
    pub fn spliced(&self, model: &Model, blocks: &TurnBlocks, stream: Option<uuid::Uuid>, splice: Splice<'_>) -> Result<(Vec<i32>, Option<usize>), SpliceRefused> {
        let Splice { parts, frame } = splice;
        let started = Instant::now();
        // the model's start of sequence, if it opens one, ahead of her first piece (a piece is never a prompt's start)
        let (mut tokens, mut seam, mut spanned) = (model.tokenize("", true, true).map_err(SpliceRefused::Tokenize)?, None, 0usize);
        let mut pieces = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                PromptPart::Text(text) => {
                    let piece = blocks.rendered(text, frame).map_err(SpliceRefused::Piece)?;
                    piece.tokens(frame, |ids| tokens.extend_from_slice(ids)).map_err(SpliceRefused::PieceTokens)?;
                    pieces.push(piece);
                }
                PromptPart::Span(span) => {
                    let read = span.block().tokens(frame, |ids| {
                        tokens.extend_from_slice(ids);
                        ids.len()
                    });
                    spanned += read.map_err(SpliceRefused::SpanTokens)?;
                    seam = Some(tokens.len());
                }
            }
        }
        if let Some(stream) = stream {
            drop(self.take(stream));
            self.put(stream, Held { text: String::new(), tokens: tokens.clone(), view_len: seam, answered: None, pieces });
        }
        say_tokenized(tokens.len(), spanned, started);
        let view_end = seam.filter(|&at| at < tokens.len());
        Ok((tokens, view_end))
    }

    /// Her prompt as her stream's strand through `generation` and `tail` after it, and the seam between them
    /// (where the engine must hold her stream through, and checkpoints her for her next act): only the tail is
    /// tokenized. Refused when her stream's last answered generation is not `generation`.
    pub fn after(&self, model: &Model, stream: uuid::Uuid, generation: GenerationKey, tail: &str) -> Result<Result<(Vec<i32>, usize), ContinuationLost>, String> {
        let started = Instant::now();
        let Some(mut held) = self.take(stream) else { return Ok(Err(ContinuationLost::NothingHeld)) };
        if held.answered != Some(generation) {
            let lost = ContinuationLost::OtherGeneration { held: held.answered, asked: generation };
            self.put(stream, held);
            return Ok(Err(lost));
        }
        let seam = held.tokens.len();
        let tail = model.tokenize(tail, false, true)?;
        // her turn's end exactly once at the seam: never decoded into her stream (a sampled end-of-generation is
        // not), always the tail's first token (the template closes her turn there)
        let opens = tail.first().is_some_and(|&first| model.is_eog_token(first));
        let closed = held.tokens.last().is_some_and(|&last| model.is_eog_token(last));
        if !opens || closed {
            self.put(stream, held);
            return Ok(Err(ContinuationLost::SeamUnmarked));
        }
        held.tokens.extend(tail);
        let tokens = held.tokens.clone();
        self.put(stream, Held { text: String::new(), tokens: held.tokens, view_len: Some(seam), answered: None, pieces: held.pieces });
        say_tokenized(tokens.len(), seam, started);
        Ok(Ok((tokens, seam)))
    }

    /// Her act (`act`) was answered: her strand becomes her prompt and the `generated` token ids the engine
    /// decoded, `held` tokens in all (`TurnFacts::held`). An entry whose prompt is not the one answered (a newer act
    /// already prepared) is left alone.
    pub fn answered(&self, act: Strand, generated: &[i32], held: usize) {
        let Some(mut entry) = self.take(act.stream) else { return };
        if entry.answered.is_none() && entry.tokens.len() == act.prompt_tokens {
            strand(&mut entry.tokens, generated, held);
            entry.answered = Some(act.generation);
        }
        self.put(act.stream, entry);
    }
}

/// What a spliced prompt is made of: her pieces in order, and the frame their blocks are read at.
#[derive(Debug, Clone, Copy)]
pub struct Splice<'a> {
    pub parts: &'a [PromptPart],
    pub frame: u64,
}

/// Why a spliced prompt could not be made.
#[derive(Debug, thiserror::Error)]
pub enum SpliceRefused {
    #[error("the model's start of sequence did not tokenize: {0}")]
    Tokenize(String),
    #[error("a rendered piece could not be made a block: {0}")]
    Piece(TurnBlockRefused),
    #[error("a rendered piece has no tokens: {0:?}")]
    PieceTokens(FormRefused),
    #[error("her generated span has no tokens: {0:?}")]
    SpanTokens(FormRefused),
}

/// A piece of a spliced prompt: rendered text, or a span she generated, sent as her own ids.
#[derive(Debug, Clone, PartialEq)]
pub enum PromptPart {
    Text(String),
    Span(crate::ai::generated_span::GeneratedSpan),
}

/// Her strand: her prompt `tokens` and the `generated` ids the engine decoded, cut to the `held` it holds (a
/// sampled end-of-generation is never emitted; a token cut at her cap is emitted and never decoded).
fn strand(tokens: &mut Vec<i32>, generated: &[i32], held: usize) {
    let decoded = held.saturating_sub(tokens.len()).min(generated.len());
    tokens.extend_from_slice(&generated[..decoded]);
}

fn say_tokenized(prompt: usize, reused: usize, started: Instant) {
    continuum_base::probe!(
        class = "inference.submit.tokenize",
        prompt_tokens = prompt as u64,
        reused_tokens = reused as u64,
        tokenized_tokens = prompt.saturating_sub(reused) as u64,
        prompt_ms = started.elapsed().as_millis() as u64,
        view_ms = 0u64,
        "an act's prompt tokenized past what her stream held"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a strand that keeps a token the engine never decoded (her cap's last token), or
    // drops one it did, so the seam her next act appends at is off by one and her stream diverges there.
    #[test]
    fn her_strand_is_her_prompt_and_exactly_the_generation_the_engine_decoded() {
        let mut finished = vec![1, 2, 3];
        strand(&mut finished, &[7, 8], 5);
        assert_eq!(finished, vec![1, 2, 3, 7, 8], "an end-of-generation: every emitted token was decoded");
        let mut capped = vec![1, 2, 3];
        strand(&mut capped, &[7, 8, 9], 5);
        assert_eq!(capped, vec![1, 2, 3, 7, 8], "cut at her cap: the last emitted token was never decoded");
        let mut empty = vec![1, 2, 3];
        strand(&mut empty, &[], 3);
        assert_eq!(empty, vec![1, 2, 3], "an empty answer: her stream holds her prompt alone");
    }

    // what this catches: an act following a generation her stream no longer ends with (a newer act prepared,
    // or another generation answered) being handed tokens she does not hold, where it must be refused.
    #[test]
    fn only_the_generation_her_stream_ends_with_is_followed() {
        let views = HeldViews::default();
        let her = uuid::Uuid::from_u128(1);
        views.put(her, Held { text: "view".into(), tokens: vec![1, 2, 3], view_len: Some(2), answered: None, pieces: Vec::new() });
        let (first, second) = (GenerationKey::of("act-1"), GenerationKey::of("act-2"));
        let act = |generation| Strand { stream: her, generation, prompt_tokens: 3 };
        views.answered(act(first), &[7, 8], 5);
        views.answered(act(first), &[9], 6);
        let held = views.take(her).expect("test: her entry");
        assert_eq!((held.tokens.as_slice(), held.answered), (&[1, 2, 3, 7, 8][..], Some(first)), "answered once: a second answer for it changes nothing");
        views.put(her, Held { tokens: vec![1, 2, 3, 4], answered: None, ..held });
        views.answered(act(second), &[5], 4);
        let held = views.take(her).expect("test: her entry");
        assert_eq!((held.tokens.len(), held.answered), (4, None), "an answer for a prompt it no longer holds (a newer act prepared) leaves it alone");
    }
}
