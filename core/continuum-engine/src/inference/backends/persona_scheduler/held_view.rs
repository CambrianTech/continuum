//! Her stream's tokens, kept from her last act: her next act encodes only what is new (rule 9b: text is
//! tokenized once at the edge where it enters; nothing tokenized is tokenized again).
//!
//! Two ways an act's prompt reaches the engine from here:
//! - **Whole:** a rendered prompt. Within an epoch her view only appends (the codec's law), so it begins
//!   with the view her last act held; the view's text and tokens are kept per stream, and an act whose
//!   prompt begins with them tokenizes only past them. The split is a message boundary, where the template
//!   starts a special token, so the parts tokenize as the whole does.
//! - **Spliced:** her prompt as rendered text with her own generated spans between, her spans sent as her ids.
//!
//! An act that follows a generation of hers sends only its tail, and the engine appends it to the blocks she holds
//! (`History::follows`): her own tokens are kept once, by the engine beside her blocks, never copied back here.
//!
//! The M5, 2026-11-26 00:52 to 01:06Z (build 7140): tokenizing her whole prompt each act took 0.27 to
//! 0.36 s at 61k tokens and 4.2 to 7.1 s at 100k to 233k while the Core was busy, all before her turn
//! reached the Core.
//!
//! "Begins with" is decided by structure (her view appends within an epoch) and checked by one
//! comparison of the kept view's bytes against the new prompt's start (a memcmp, ~25 us for 500 KB,
//! against seconds of tokenizing): a template that does not render a prefix identically must never feed
//! her tokens of text she was not sent.
//! cold: once an act, on the act's own thread; never on the engine thread.

use std::time::Instant;

use llama::Model;

use continuum_context::block::MemoryBlock;
use std::sync::Arc;

use crate::ai::inference_error::InferenceError;
use crate::inference::backends::llamacpp::TurnBlocks;

/// A form of `what` that could not be read, as the request it refused: no place for it is the board's
/// (`NoPlace` when it had no room); any other refusal is the request's fault.
fn form_refused(what: &str, refused: &continuum_context::block::FormRefused) -> InferenceError {
    match refused {
        continuum_context::block::FormRefused::Place(place) => crate::inference::backends::llamacpp::place_refused(place),
        continuum_context::block::FormRefused::Stale(_) | continuum_context::block::FormRefused::Encoder(_) => {
            InferenceError::Transient(format!("{what} has no tokens: {refused:?}"))
        }
    }
}
use crate::ai::RequestId;

/// What her stream held after her last act, kept to encode only what follows it.
#[derive(Debug)]
enum Held {
    /// Her last whole prompt was rendered: the view it began with, its tokens, and where that view ends in them.
    Rendered { text: String, tokens: Vec<i32>, view_len: usize },
    /// Her last prompt was spliced: the rendered pieces it was built from, tokenized once and held here so her next
    /// splice finds them alive on the library and never tokenizes the same head again. Its tokens were never one
    /// rendering, so no whole render is matched against them. Held for its lifetime, never read: owning the pieces is
    /// what keeps them alive.
    Spliced { _alive: Vec<Arc<MemoryBlock>> },
}

/// Why an act asked to follow a generation of hers cannot: it is refused, never prefilled whole in its place;
/// her caller renders her whole prompt once (a start).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContinuationLost {
    #[error("no act of hers is held on this stream")]
    NothingHeld,
    #[error("her stream's last answered generation is {held:?}, not {asked:?}")]
    OtherGeneration { held: RequestId, asked: RequestId },
    /// No mind of hers is on this engine, bound or parked.
    #[error("no mind of hers is on this engine")]
    NotResident,
    /// A matching token prefix can still require a restart under a different basis.
    #[error("continuation needs a restart ({cause:?}): {shared} tokens matched, none reusable through seam {seam}")]
    RestartRequired { shared: usize, seam: usize, cause: crate::inference::engine_turn::Miss },
    /// Only this much history is held or recoverable at a checkpoint.
    #[error("the engine can keep {shared} tokens, short of the continuation seam at {seam}")]
    StreamMoved { shared: usize, seam: usize },
    /// The tail does not open at the end of her turn: its first token is not the template's end-of-turn, so the
    /// seam would hold her turn's end twice or never.
    #[error("the tail does not open with her turn's end")]
    SeamUnmarked,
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
    pub fn prepare(&self, model: &Model, stream: Option<uuid::Uuid>, whole: WholeText<'_>) -> Result<(Vec<i32>, super::Seams), String> {
        let WholeText { prompt, view, settled } = whole;
        let seams = |tokens: &[i32], view: Option<usize>| {
            super::Seams { settled: settled.and_then(|front| settled_seam(model, tokens, prompt, front)), view }.within(tokens.len())
        };
        let held_view = view.filter(|view| view.as_ptr() == prompt.as_ptr() && view.len() <= prompt.len());
        let (Some(stream), Some(view)) = (stream, held_view) else {
            let (tokens, view) = super::prepare(model, prompt, view)?;
            let seams = seams(&tokens, view);
            return Ok((tokens, seams));
        };
        let started = Instant::now();
        let (mut tokens, from) = match self.take(stream) {
            Some(Held::Rendered { text, mut tokens, view_len }) if view.as_bytes().starts_with(text.as_bytes()) => {
                tokens.truncate(view_len);
                (tokens, text.len())
            }
            Some(Held::Rendered { .. } | Held::Spliced { .. }) | None => (Vec::new(), 0),
        };
        let reused = tokens.len();
        // `from` ends a whole str that `view` begins with, and `view` is a slice of `prompt` at its start: both splits
        // land on char boundaries, so a refusal here is a defect in this function, said as one
        let (Some(past_kept), Some(past_view)) = (view.get(from..), prompt.get(view.len()..)) else {
            return Err(format!("her view does not split her prompt at {from} and {} bytes", view.len()));
        };
        tokens.extend(model.tokenize(past_kept, from == 0, true)?);
        let view_len = tokens.len();
        tokens.extend(model.tokenize(past_view, false, true)?);
        self.put(stream, Held::Rendered { text: view.to_owned(), tokens: tokens.clone(), view_len });
        say_tokenized(tokens.len(), reused, started);
        let seams = seams(&tokens, (view_len > 0 && view_len < tokens.len()).then_some(view_len));
        Ok((tokens, seams))
    }

    /// Her prompt as rendered text with her own generated spans between it (`PromptPart`), and the seam after her last
    /// span, where her next act holds her through: the text is tokenized, her spans are her ids as the engine decoded
    /// them, never re-rendered or re-tokenized. Her stream's entry becomes this prompt, so an act that follows it
    /// tokenizes only its tail.
    pub fn spliced(&self, model: &Model, blocks: &TurnBlocks, stream: Option<uuid::Uuid>, parts: &[PromptPart], frame: u64) -> Result<(Vec<i32>, super::Seams), InferenceError> {
        let started = Instant::now();
        // the model's start of sequence, if it opens one, ahead of her first piece (a piece is never a prompt's start)
        let (mut tokens, mut seam, mut settled, mut spanned) = (model.tokenize("", true, true)?, None, None, 0usize);
        let mut pieces = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                PromptPart::Text(text) => {
                    let piece = blocks.rendered(text, frame)?;
                    piece.tokens(frame, |ids| tokens.extend_from_slice(ids)).map_err(|refused| form_refused("a rendered piece", &refused))?;
                    pieces.push(piece);
                }
                PromptPart::Span(span) => {
                    // her ids as the engine decoded them: a held span's block, or a saved span's ids as they are
                    spanned += match span.resident() {
                        crate::ai::generated_span::Resident::Held(block) => {
                            let read = block.tokens(frame, |ids| {
                                tokens.extend_from_slice(ids);
                                ids.len()
                            });
                            pieces.push(std::sync::Arc::clone(block));
                            read.map_err(|refused| form_refused("her generated span", &refused))?
                        }
                        crate::ai::generated_span::Resident::Saved(ids) => {
                            tokens.extend_from_slice(ids);
                            ids.len()
                        }
                    };
                    seam = Some(tokens.len());
                }
                PromptPart::Settled => settled = Some(tokens.len()),
            }
        }
        if let Some(stream) = stream {
            drop(self.take(stream));
            self.put(stream, Held::Spliced { _alive: pieces });
        }
        say_tokenized(tokens.len(), spanned, started);
        let seams = super::Seams { settled, view: seam }.within(tokens.len());
        Ok((tokens, seams))
    }
}

/// Her whole prompt as rendered text, and the heads of it the engine checkpoints her at: her view (her next act holds it
/// unchanged) and her settled front (a collapse keeps it).
#[derive(Debug, Clone, Copy)]
pub struct WholeText<'a> {
    pub prompt: &'a str,
    pub view: Option<&'a str>,
    pub settled: Option<&'a str>,
}

/// Where her settled front ends in her prompt's tokens: its own tokens, when her prompt begins with exactly them (on any
/// model's vocabulary, the comparison is the proof the split tokenizes as the whole). Anywhere else no seam, said.
fn settled_seam(model: &Model, tokens: &[i32], prompt: &str, front: &str) -> Option<usize> {
    let placed = prompt.starts_with(front).then(|| model.tokenize(front, true, true).ok()).flatten()
        .filter(|own| !own.is_empty() && tokens.starts_with(own)).map(|own| own.len());
    if placed.is_none() {
        continuum_base::probe!(class = "inference.submit.settled_unplaced", front_chars = front.len() as u64, prompt_tokens = tokens.len() as u64,
            "her settled front's own tokens do not begin her whole prompt: no seam where a collapse keeps her");
    }
    placed
}

/// A piece of a spliced prompt: rendered text, or a span she generated, sent as her own ids.
#[derive(Debug, Clone, PartialEq)]
pub enum PromptPart {
    Text(String),
    Span(crate::ai::generated_span::GeneratedSpan),
    /// Her settled front ends here (`Seams::settled`): a position between pieces, never text.
    Settled,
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
