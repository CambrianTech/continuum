//! Her newest result is sized by time as well as by the window (goal 7's one exception, card 82beca9b).
//!
//! A result that fits her window whole can still be one she cannot read within an act: on the IntelMac (2026-12-26
//! 11:14Z) a 226,698-char command output fit Delia's 262,144 window, about 86,000 tokens new to an engine that reads
//! 9.5 a second: over two hours, and her act was dropped at 4,007 s with nothing written. Such a result arrives as the
//! first page one too large for the window arrives as, with the call that reads on: nothing is dropped or summarized.
//!
//! What she can read is measured (`ActClaims::reads`): her engine's own prefill rate over the time an act may take.
//! Only tokens NEW to the engine spend it: her view as sent and a head her epoch holds are read already.
//!
//! A ceiling is a wall, and this is not the last shape of it: reading time belongs in the one price of context
//! ([`super::priced`]), so that a result worth two hours to her can still be read whole.

use super::{ActClaims, Head};

/// What of her newest result she has time to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TimeLeft {
    /// Her engine's reading rate is not measured: time sizes nothing.
    Unmeasured,
    Tokens(u32),
}

impl TimeLeft {
    /// `room` as time leaves it.
    pub(super) fn within(self, room: u32) -> u32 {
        match self {
            Self::Unmeasured => room,
            Self::Tokens(tokens) => room.min(tokens),
        }
    }
}

/// What she can read, less what this act reads anew beside her newest result whatever it is shown at.
pub(super) fn left_for_newest(claims: &ActClaims) -> TimeLeft {
    let Some(reads) = claims.reads else { return TimeLeft::Unmeasured };
    // a head no epoch holds is new to the engine; a held one it has read
    let head = |head: &Head| match head.held {
        Some(_) => 0,
        None => head.leveled.hard_limit(),
    };
    let beside = [claims.required.hard_limit(), claims.last_move.hard_limit(), claims.grounding.hard_limit(), head(&claims.framing), head(&claims.tools)]
        .into_iter()
        .chain(claims.view.iter().map(|view| view.arrived))
        .fold(0u32, u32::saturating_add);
    TimeLeft::Tokens(reads.saturating_sub(beside))
}
