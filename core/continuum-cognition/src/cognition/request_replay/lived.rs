//! A replay laid onto her lived tokens (IN-PROCESS-LEARNING.md, "One fork verb, three callers": the replay arm).
//!
//! A resident's captured call holds only its turn's tail. Her capture kept the ids of every turn before it
//! (`continuum_capture::lived`), so the whole prompt is read back exactly, and an arm of an experiment names the
//! turns of hers to leave out of it. Nothing here reads her text: a turn is named by its id, and what comes back is
//! lengths.

use std::sync::Arc;

use continuum_capture::lived::LivedTurns;
use continuum_engine::inference::onto::Onto;
use serde::Serialize;
use ts_rs::TS;

use crate::ai::RequestId;
use crate::cognition::prompt_capture::Playback;
use crate::sdk_codegen::CommandError;

/// What a lived replay was laid onto, in lengths.
#[derive(Debug, Serialize, TS)]
pub struct LivedReplay {
    /// The experiment this arm belongs to: give it to the next arm of the same source turn, and the engine reads
    /// that arm on this one's stream and keeps what the two prompts share.
    #[ts(type = "string")]
    pub experiment: uuid::Uuid,
    /// The whole prompt the source turn was served from, in tokens: what an arm with no cut is sent.
    #[ts(type = "number")]
    pub source_prompt_tokens: u64,
    /// Of those, the turn's own tail: what its captured messages render to.
    #[ts(type = "number")]
    pub tail_tokens: u64,
    /// The turns of hers before it, oldest first.
    pub turns: Vec<LivedSpan>,
}

/// One earlier turn of hers in a lived replay's prompt.
#[derive(Debug, Serialize, TS)]
pub struct LivedSpan {
    pub request_id: RequestId,
    /// What she wrote of which her stream held: her reasoning and her answer.
    #[ts(type = "number")]
    pub wrote_tokens: u64,
    /// Whether this arm leaves it out (the seam that opened it goes with it, counted by the engine, not here).
    pub cut: bool,
}

/// Why a replay could not be laid onto her lived tokens.
#[derive(Debug, thiserror::Error)]
pub(super) enum LivedRefused {
    #[error(transparent)]
    NotLived(#[from] continuum_capture::lived::NotLived),
    #[error("turn {0} was sent whole: it follows no turn of hers, replay it isolated")]
    SentWhole(RequestId),
    #[error("turn {cut} is not one her prompt for {of} holds: its turns are in the result of a replay with no cut")]
    NotHeld { cut: RequestId, of: RequestId },
}

impl From<LivedRefused> for CommandError {
    fn from(refused: LivedRefused) -> Self {
        Self::Invalid(refused.to_string()) // cold: a replay's refusal, once
    }
}

/// The mind an experiment's arms on one source turn are served as. It is derived, never given: no id a caller can
/// name (a resident's, another experiment's mind) is one, so an arm cannot be read on a stream that is not its own.
pub(super) fn replay_mind(persona: uuid::Uuid, experiment: uuid::Uuid, source: RequestId) -> uuid::Uuid {
    let mut of = [0u8; 32];
    let (handle, turn) = of.split_at_mut(16);
    handle.copy_from_slice(experiment.as_bytes());
    turn.copy_from_slice(source.as_uuid().as_bytes());
    uuid::Uuid::new_v5(&persona, &of)
}

/// The prefix `source`'s tail is laid onto, with `cut` left out, and its lengths.
pub(super) fn onto(playback: Playback, experiment: uuid::Uuid, source: RequestId, cut: &[RequestId]) -> Result<(Arc<Onto>, LivedReplay), LivedRefused> {
    let turns = LivedTurns::of(playback)?;
    let laid = turns.laid(&turns.turn(source)?)?;
    let Some((_, last)) = laid.wrote.last() else { return Err(LivedRefused::SentWhole(source)) };
    if let Some(unknown) = cut.iter().find(|turn| !laid.wrote.iter().any(|(wrote, _)| wrote == *turn)) {
        return Err(LivedRefused::NotHeld { cut: *unknown, of: source });
    }
    let spans = laid.wrote.iter().map(|(turn, at)| LivedSpan { request_id: *turn, wrote_tokens: at.len() as u64, cut: cut.contains(turn) });
    // `last` is a span of these tokens (`LivedTurns::laid`), so the split is inside them
    let (prefix, tail) = laid.tokens.split_at(last.end);
    let lived = LivedReplay { experiment, source_prompt_tokens: laid.tokens.len() as u64, tail_tokens: tail.len() as u64, turns: Vec::from_iter(spans) };
    let cuts = laid.wrote.iter().filter(|(turn, _)| cut.contains(turn)).map(|(_, at)| at.start..at.end);
    Ok((Arc::new(Onto { tokens: Arc::from(prefix), cut: Vec::from_iter(cuts), tail: Arc::from(tail) }), lived))
}
