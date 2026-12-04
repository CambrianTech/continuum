//! Emit: an answer's tokens are streamed and watched on their own worker, never on the engine thread
//! (CONTINUUM-ENGINE 4.16). The engine pushes what it decoded and goes straight on to its next step;
//! this stage streams each token id to the answer's caller (who decodes the whole answer once) and watches for
//! the answer's stop sequences and for an answer that only repeats itself. A stop it sees, a caller
//! that hung up or a runaway repeat raises the answer's halt
//! flag, which the engine reads at its next step without a lock or a wait; tokens decoded after
//! that are not shown. Everything for one answer arrives in order on one queue, so its end is
//! always delivered after its last piece.
//!
//! Stops are sorted once when the answer opens. A stop that is one control token (`<|im_end|>`)
//! is watched by its id: its piece is no text, so it could never be seen as text. Every other stop
//! is watched as bytes on the answer's tail, kept only as long as the longest stop, so an answer
//! never grows a copy of itself to be watched (Joel via Fable, 2026-11-25). A text stop is never
//! turned into token ids: what precedes it changes how it tokenizes, so an id match would miss it.

use std::collections::HashMap;
use std::sync::Arc;

use continuum_flow::{Qos, Stage};
use llama::Model;
use tokio::sync::mpsc::UnboundedSender;

use super::TokenEvent;

mod halt;
mod repeats;
pub(super) use halt::{Halt, Why};
use repeats::{Cycle, Repeats};

/// The longest cycle an answer is watched for, in tokens: a looping paragraph of reasoning fits; one
/// comparison per period per token (1,024 at ~25 tok/s is microseconds on Emit's worker). It is also
/// the least exact repetition that ends an answer ([`Repeats::runaway`]): the longest legitimate
/// repeat measured is 6 tokens (107 ended answers, the M5, 2026-12-03/04).
const WATCHED_PERIOD: usize = 1024;

/// One answer being emitted, by the engine's count of answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct AnswerSeq(pub u64);

/// What the engine hands Emit.
pub(super) enum Out {
    /// An answer starts: where its pieces go, the sequences that end it, and the flag that tells
    /// the engine to stop decoding for it.
    Open { answer: AnswerSeq, persona: uuid::Uuid, sink: UnboundedSender<TokenEvent>, stops: Arc<[String]>, halt: Arc<Halt> },
    /// The next token the engine decoded for it.
    Token { answer: AnswerSeq, token: i32 },
    /// The answer ended (done or refused), after its last token.
    End { answer: AnswerSeq, event: TokenEvent },
}

/// An answer's stops, sorted when it opens.
#[derive(Debug, Default)]
struct Stops {
    /// Stops that are exactly one control token, watched by id.
    tokens: Box<[i32]>,
    /// The other stops, watched on the answer's tail bytes.
    texts: Box<[Box<[u8]>]>,
}

impl Stops {
    /// Sort `stops`: `control` names the one control token a stop is, or `None` for any other.
    fn of(stops: &[String], control: impl Fn(&str) -> Option<i32>) -> Self {
        let (mut tokens, mut texts) = (Vec::new(), Vec::new());
        for stop in stops.iter().filter(|stop| !stop.is_empty()) {
            match control(stop) {
                Some(token) => tokens.push(token),
                None => texts.push(stop.as_bytes().into()),
            }
        }
        Self { tokens: tokens.into(), texts: texts.into() }
    }

    /// The bytes of the longest text stop: all of the tail that can ever end with one.
    fn longest(&self) -> usize {
        self.texts.iter().map(|stop| stop.len()).max().unwrap_or(0) // unwrap_or: no text stop needs no tail
    }
}

/// The last bytes of an answer, held in one buffer sized when it opens.
#[derive(Debug)]
struct Tail {
    bytes: Box<[u8]>,
    len: usize,
}

impl Tail {
    fn with_capacity(capacity: usize) -> Self {
        Self { bytes: vec![0; capacity].into(), len: 0 }
    }

    /// Append `piece`, keeping only the newest bytes the buffer holds.
    fn push(&mut self, piece: &[u8]) {
        let capacity = self.bytes.len();
        if piece.len() >= capacity {
            self.bytes.copy_from_slice(&piece[piece.len() - capacity..]);
            self.len = capacity;
            return;
        }
        let keep = self.len.min(capacity - piece.len());
        self.bytes.copy_within(self.len - keep..self.len, 0);
        self.bytes[keep..keep + piece.len()].copy_from_slice(piece);
        self.len = keep + piece.len();
    }

    fn ends_with(&self, stop: &[u8]) -> bool {
        self.bytes[..self.len].ends_with(stop)
    }
}

/// An answer being emitted: where it goes, what ends it, its tail, and the buffer each token's
/// bytes are rendered into (only when a text stop needs them; it grows only to the longest piece).
struct Open {
    persona: uuid::Uuid,
    repeats: Repeats,
    sink: UnboundedSender<TokenEvent>,
    stops: Stops,
    halt: Arc<Halt>,
    tail: Tail,
    piece: Vec<u8>,
}

impl Open {
    /// Whether `token`, whose piece was just added to the tail, ends the answer.
    fn stopped_by(&self, token: i32) -> bool {
        self.stops.tokens.contains(&token) || self.stops.texts.iter().any(|stop| self.tail.ends_with(stop))
    }
}

pub(super) struct Emit {
    model: Arc<Model>,
    open: HashMap<AnswerSeq, Open>,
}

impl Emit {
    pub(super) fn new(model: Arc<Model>) -> Self {
        Self { model, open: HashMap::new() }
    }

    /// The one control token `stop` is, if it is one.
    fn control_token(&self, stop: &str) -> Option<i32> {
        match self.model.tokenize(stop, false, true).as_deref() {
            Ok([token]) if self.model.is_control_token(*token) => Some(*token),
            _ => None,
        }
    }
}

impl Stage for Emit {
    type Input = Out;
    const QOS: Qos = Qos::Interactive;

    async fn handle(&mut self, out: Out) {
        match out {
            Out::Open { answer, persona, sink, stops, halt } => {
                let stops = Stops::of(&stops, |stop| self.control_token(stop));
                let tail = Tail::with_capacity(stops.longest());
                let repeats = Repeats::new(WATCHED_PERIOD);
                self.open.insert(answer, Open { persona, repeats, sink, stops, halt, tail, piece: Vec::new() });
            }
            Out::Token { answer, token } => {
                let Some(open) = self.open.get_mut(&answer) else { return };
                if open.halt.raised().is_some() {
                    return; // stopped: tokens the engine decoded before it saw the flag are not shown
                }
                if let Some(cycle) = open.repeats.push(token) {
                    let first = open.repeats.first_shown(cycle);
                    repeating(&self.model, open, cycle, first);
                }
                // only an answer with a text stop renders its bytes, into its own buffer
                if !open.stops.texts.is_empty() {
                    match self.model.piece_into(token, &mut open.piece) {
                        Ok(piece) => open.tail.push(piece),
                        Err(refused) => continuum_base::probe!(class = "persona.engine.piece_refused", token, reason = %refused,
                            "a token's bytes were not rendered: its text stops are not checked on it"),
                    }
                }
                let hung_up = open.sink.send(TokenEvent::Token(token)).is_err();
                if let Some(cycle) = open.repeats.runaway() {
                    ran_away(open, cycle);
                    open.halt.raise(Why::Repeating);
                }
                if hung_up || open.stopped_by(token) {
                    open.halt.raise(Why::Stopped);
                }
            }
            Out::End { answer, event } => {
                let ended = self.open.remove(&answer).map(|open| {
                    ended_repeating(&open);
                    open.sink.send(event).is_ok()
                });
                if ended == Some(false) {
                    continuum_base::probe!(class = "persona.engine.caller_gone", "a turn's caller hung up before its end");
                }
            }
        }
    }
}

/// A repeat in her answer doubled: its numbers, and at its period's first report the cycle's text,
/// so the loop can be read and replayed.
fn repeating(model: &Model, open: &Open, cycle: Cycle, first: bool) {
    let text = match first {
        true => match model.pieces_text(&open.repeats.last(cycle.period)) {
            Ok(pieces) => pieces.text,
            Err(refused) => format!("<not rendered: {refused}>"),
        },
        false => String::new(),
    };
    continuum_base::probe!(
        class = "persona.engine.answer_repeats",
        persona = %open.persona,
        period = cycle.period,
        copies = cycle.copies(),
        run = cycle.run,
        generated = open.repeats.seen() as u64,
        cycle = %text,
        "her answer repeats itself: the latest run of tokens each equal to the one a period before"
    );
}

/// Her answer is halted as a runaway repeat: the cycle that ended it and where.
fn ran_away(open: &Open, cycle: Cycle) {
    continuum_base::probe!(
        class = "persona.engine.answer_ran_away",
        persona = %open.persona,
        period = cycle.period,
        copies = cycle.copies(),
        run = cycle.run,
        generated = open.repeats.seen() as u64,
        "her answer is one exact cycle repeated past everything she wrote before it: halted, her turn ends interrupted"
    );
}

/// An answer ended: its longest repeat, the distribution a stop on loops is set from (legitimate
/// repetition included).
fn ended_repeating(open: &Open) {
    if let Some(cycle) = open.repeats.longest() {
        continuum_base::probe!(
            class = "persona.engine.answer_repeats_ended",
            persona = %open.persona,
            period = cycle.period,
            copies = cycle.copies(),
            run = cycle.run,
            generated = open.repeats.seen() as u64,
            "an answer ended: its longest repeat"
        );
    }
}

#[cfg(test)]
mod tests;
