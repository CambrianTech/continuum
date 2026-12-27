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

/// The prefix `source`'s tail is laid onto, with `cut` left out, and its lengths.
pub(super) fn onto(playback: Playback, source: RequestId, cut: &[RequestId]) -> Result<(Arc<Onto>, LivedReplay), LivedRefused> {
    let turns = LivedTurns::of(playback)?;
    let laid = turns.laid(&turns.turn(source)?)?;
    let Some((_, last)) = laid.wrote.last() else { return Err(LivedRefused::SentWhole(source)) };
    if let Some(unknown) = cut.iter().find(|turn| !laid.wrote.iter().any(|(wrote, _)| wrote == *turn)) {
        return Err(LivedRefused::NotHeld { cut: *unknown, of: source });
    }
    let spans = laid.wrote.iter().map(|(turn, at)| LivedSpan { request_id: *turn, wrote_tokens: at.len() as u64, cut: cut.contains(turn) });
    // `last` is a span of these tokens (`LivedTurns::laid`), so the split is inside them
    let (prefix, tail) = laid.tokens.split_at(last.end);
    let lived = LivedReplay { source_prompt_tokens: laid.tokens.len() as u64, tail_tokens: tail.len() as u64, turns: Vec::from_iter(spans) };
    let cuts = laid.wrote.iter().filter(|(turn, _)| cut.contains(turn)).map(|(_, at)| at.start..at.end);
    Ok((Arc::new(Onto { tokens: Arc::from(prefix), cut: Vec::from_iter(cuts) }), lived))
}
