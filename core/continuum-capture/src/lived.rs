//! Her turns in tokens read back: one turn as it was kept, and the whole prompt it was served from (card 28306011).
//!
//! A turn that followed a generation of hers kept only what was new, so its prompt is read by walking back to a turn
//! sent whole and laying each one's tokens after the last. Every step must be the same stream, model and vocabulary, and
//! come to exactly the count the engine reported. One that does not, one retention removed and one whose tokens were
//! withheld are each refused by name: never a shorter prompt, and never one rendered from text in its place.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use continuum_engine::ai::RequestId;
use continuum_engine::inference::lived::{Lived, Sent};

use crate::call_frames::CallFrame;
use crate::call_index::Placed;
use crate::call_playback::{Playback, PlaybackError};

/// Why a turn of hers, or the prompt it was served from, cannot be read in tokens.
#[derive(Debug, thiserror::Error)]
pub enum NotLived {
    #[error("turn {0} is not in her capture: not written yet, never captured, or removed by retention")]
    Missing(RequestId),
    #[error("turn {0} kept no tokens: a remote model or an image served it, it was no stream's, or it is from before they were kept")]
    NoTokens(RequestId),
    #[error("turn {0} carried what only she may keep: what it was sent is not in the capture")]
    Withheld(RequestId),
    #[error("turn {step} was served on another stream, model or vocabulary than turn {of}, which follows it")]
    Elsewhere { step: RequestId, of: RequestId },
    #[error("turn {step} comes to {read} tokens where the engine counted {counted}")]
    Counts { step: RequestId, read: u64, counted: u64 },
    #[error("turn {0} follows itself")]
    Circular(RequestId),
    #[error(transparent)]
    Unread(#[from] PlaybackError),
}

/// The whole prompt a turn was served from, and where each earlier turn's own words lie in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Laid {
    pub tokens: Arc<[i32]>,
    /// What each turn before it wrote of which the engine decoded, oldest first: the turn, and its span in `tokens`.
    /// Everything between two spans is what the later turn was sent.
    pub wrote: Vec<(RequestId, std::ops::Range<usize>)>,
}

/// One mind's turns in tokens. The places are read once, as it is made.
pub struct LivedTurns {
    playback: Playback,
    /// By the turn alone: a turn can follow one captured before a restart, in another session.
    ends: HashMap<RequestId, Placed>,
}

impl LivedTurns {
    pub fn of(playback: Playback) -> Result<Self, NotLived> {
        let index = playback.index()?;
        let ends = index.lock().oldest_first().into_iter().filter_map(|(key, places)| Some((key.request_id, places.terminal?))).collect();
        Ok(Self { playback, ends })
    }

    /// Turn `generation` as it was kept: where it was served, its lengths and what she wrote are there without any
    /// other turn being read.
    pub fn turn(&self, generation: RequestId) -> Result<Lived, NotLived> {
        let placed = *self.ends.get(&generation).ok_or(NotLived::Missing(generation))?;
        match self.playback.frame(placed)? {
            CallFrame::Terminal { lived: Some(lived), .. } if lived.served.generation == generation => Ok(lived),
            CallFrame::Terminal { .. } => Err(NotLived::NoTokens(generation)),
            CallFrame::Submitted { .. } | CallFrame::Incomplete(_) => Err(NotLived::Missing(generation)),
        }
    }

    /// The whole prompt `turn` was served from, as one block.
    pub fn prompt(&self, turn: &Lived) -> Result<Arc<[i32]>, NotLived> {
        self.laid(turn).map(|laid| laid.tokens)
    }

    /// The whole prompt `turn` was served from, with the span each earlier turn of hers wrote.
    pub fn laid(&self, turn: &Lived) -> Result<Laid, NotLived> {
        // from this turn back to the one sent whole: the newest last to be laid
        let mut later: Vec<(RequestId, Arc<[i32]>, u64)> = Vec::new(); // each follower: itself, its tail, its prompt's count
        let mut seen = HashSet::from([turn.served.generation]);
        let mut at = turn.clone();
        let mut prompt = loop {
            let served = &at.served;
            match &at.sent {
                Sent::Withheld => return Err(NotLived::Withheld(served.generation)),
                Sent::Whole(ids) => break ids.to_vec(),
                Sent::After { generation, tail } => {
                    if !seen.insert(*generation) {
                        return Err(NotLived::Circular(*generation));
                    }
                    let before = self.turn(*generation)?;
                    let (one, other) = (&before.served, served);
                    if (one.stream, &one.model, one.vocabulary) != (other.stream, &other.model, other.vocabulary) {
                        return Err(NotLived::Elsewhere { step: *generation, of: other.generation });
                    }
                    later.push((served.generation, Arc::clone(tail), served.prompt_tokens));
                    at = before;
                }
            }
        };
        let counts = |step, read: usize, counted: u64| if read as u64 == counted { Ok(()) } else { Err(NotLived::Counts { step, read: read as u64, counted }) };
        counts(at.served.generation, prompt.len(), at.served.prompt_tokens)?;
        // forward again: what each turn wrote of which the engine decoded, then what the next was sent
        let mut wrote = Vec::with_capacity(later.len());
        while let Some((generation, tail, counted)) = later.pop() {
            let held = at.decoded().ok_or(NotLived::Counts { step: at.served.generation, read: prompt.len() as u64 + at.wrote.len() as u64, counted: at.served.held })?;
            wrote.push((at.served.generation, prompt.len()..prompt.len() + held.len()));
            prompt.extend_from_slice(held);
            prompt.extend_from_slice(&tail);
            counts(generation, prompt.len(), counted)?;
            at = if later.is_empty() { break } else { self.turn(generation)? };
        }
        Ok(Laid { tokens: prompt.into(), wrote })
    }
}

#[cfg(test)]
mod tests {
    use continuum_base::time::EpochMs;
    use continuum_engine::inference::lived::Served;
    use uuid::Uuid;

    use super::*;
    use crate::call_frames::{CallKey, CallStatus, Ending, TerminalHead};
    use crate::capture_log::CaptureLog;

    const STREAM: Uuid = Uuid::from_u128(7);

    fn served(generation: RequestId, prompt_tokens: u64, held: u64) -> Served {
        Served { stream: STREAM, generation, model: "qwen4".into(), vocabulary: 3, genes: String::new(), prompt_tokens, held }
    }

    /// `lived` in `mind`'s capture under `dir`, each in a session of its own (a restart between every two).
    fn kept(dir: &std::path::Path, mind: Uuid, lived: &[&Lived]) -> LivedTurns {
        let class = crate::capture::fixture_class(dir);
        let mut log = CaptureLog::open(class.owned_by(mind)).expect("test: a log");
        for turn in lived {
            let head = TerminalHead { key: CallKey { session_id: Uuid::new_v4(), request_id: turn.served.generation }, status: CallStatus::Completed, elapsed_ms: 1, error: None };
            let record = Ending { head, response: None, wire: None, lived: Some(turn) }.record(mind, crate::origin::Origin::Node, EpochMs::now().millis()).expect("test: a record");
            let runs: Vec<&[u8]> = record.runs.iter().map(AsRef::as_ref).collect();
            log.append_parts(crate::frame::Parts { kind: record.kind, header: &record.header, runs: &runs }, record.captured_at_ms).expect("test: appended");
        }
        LivedTurns::of(Playback::at(dir, mind)).expect("test: read")
    }

    /// Three turns of one stream: sent whole, then two that each follow the last. The first ended on a token she
    /// sampled and the engine never decoded.
    fn three() -> [Lived; 3] {
        let [a, b, c] = [(); 3].map(|()| RequestId::mint());
        [
            Lived { served: served(a, 3, 5), sent: Sent::Whole([1, 2, 3].into()), wrote: [10, 11, 99].into() },
            Lived { served: served(b, 7, 8), sent: Sent::After { generation: a, tail: [99, 20].into() }, wrote: [21].into() },
            Lived { served: served(c, 9, 10), sent: Sent::After { generation: b, tail: [30].into() }, wrote: [-1].into() },
        ]
    }

    // what this catches: a lesson's context that is not what she was sent: a token she sampled and the engine never held
    // counted in it, a turn's tail missing, a turn before a restart not found.
    #[test]
    fn a_prompt_is_every_token_her_stream_was_sent_through_the_turns_it_followed() {
        let (dir, mind) = (tempfile::tempdir().expect("test: a dir"), Uuid::new_v4());
        let turns = three();
        let read = kept(dir.path(), mind, &turns.each_ref());
        for turn in &turns {
            assert_eq!(&read.turn(turn.served.generation).expect("test: kept"), turn, "as it was kept, ids and all");
        }
        let last = read.turn(turns[2].served.generation).expect("test: kept");
        assert_eq!(read.prompt(&last).expect("test: whole").as_ref(), [1, 2, 3, 10, 11, 99, 20, 21, 30]);
        assert_eq!(read.prompt(&turns[0]).expect("test: whole").as_ref(), [1, 2, 3]);
        // each earlier turn's own words, where an arm of a replay cuts them: never the token the engine did not hold
        let spans = read.laid(&last).expect("test: whole").wrote;
        assert_eq!(spans, [(turns[0].served.generation, 3..5), (turns[1].served.generation, 7..8)]);
    }

    // what this catches: a turn whose context is missing, withheld, another's or miscounted answered with a shorter
    // one (a lesson on a conversation she did not have), or a walk that never ends.
    #[test]
    fn a_prompt_that_cannot_be_read_whole_is_refused_by_name() {
        let mind = Uuid::new_v4();
        let refused = |change: &dyn Fn(&mut [Lived; 3]), keep: std::ops::Range<usize>| {
            let dir = tempfile::tempdir().expect("test: a dir");
            let mut turns = three();
            change(&mut turns);
            let read = kept(dir.path(), mind, &turns.each_ref()[keep]);
            read.prompt(&turns[2]).expect_err("test: refused")
        };
        assert!(matches!(refused(&|_| {}, 1..3), NotLived::Missing(_)), "the whole one is gone");
        assert!(matches!(refused(&|turns| turns[0].sent = Sent::Withheld, 0..3), NotLived::Withheld(_)));
        assert!(matches!(refused(&|turns| turns[0].served.vocabulary = 4, 0..3), NotLived::Elsewhere { .. }), "another vocabulary");
        assert!(matches!(refused(&|turns| turns[1].served.stream = Uuid::from_u128(8), 0..3), NotLived::Elsewhere { .. }), "another activity");
        assert!(matches!(refused(&|turns| turns[1].served.prompt_tokens = 6, 0..3), NotLived::Counts { read: 7, counted: 6, .. }));
        assert!(matches!(refused(&|turns| turns[1].served.held = 90, 0..3), NotLived::Counts { .. }), "more held than she wrote");
        let turning = |turns: &mut [Lived; 3]| turns[0].sent = Sent::After { generation: turns[2].served.generation, tail: [1].into() };
        assert!(matches!(refused(&turning, 0..3), NotLived::Circular(_)));
    }
}
