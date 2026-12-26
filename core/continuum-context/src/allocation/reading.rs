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

#[cfg(test)]
mod tests {
    use super::super::tests::claims;
    use super::super::{allocate, id, Newest, NewestShown};
    use super::*;

    const DELIAS: Newest = Newest::Pageable { whole: 86_000, least: 600 };

    // what this catches (Delia, the IntelMac, 2026-12-26 11:14Z): a result her window holds and her engine needs over
    // two hours to read, shown whole; the page she gets is what she can read; and a fast engine's act changed by it.
    #[test]
    fn a_result_she_cannot_read_in_an_act_is_its_first_page_and_a_fast_engines_is_whole() {
        let at = |reads: Option<u32>| allocate(262_144, super::super::ActClaims { reads, ..claims(DELIAS, Vec::new(), 9) });
        let seconds = 4_500.0;
        let slow = at(Some((9.5 * seconds) as u32));
        let NewestShown::Page { tokens } = slow.newest_shown() else { panic!("test: paged, not {:?}", slow.newest_shown()) };
        // beside it this act reads its input 500, her last move 200, grounding's handles 300 and an unheld head 5,000
        assert_eq!(tokens, 42_750 - 6_000);
        let whole = at(None);
        assert_eq!((whole.newest_shown(), whole.granted(id::NEWEST)), (NewestShown::Whole, 86_000), "unmeasured: the window alone");
        assert_eq!(at(Some((175.0 * seconds) as u32)), whole, "a fast engine's plan is the plan it was");
    }

    // what this catches: tokens the engine has already read charged against her time, so a mind with a long view could
    // read nothing new; or a page below its least when time leaves none.
    #[test]
    fn only_what_is_new_to_the_engine_spends_her_time_and_a_page_keeps_its_least() {
        let mut held = claims(DELIAS, Vec::new(), 9);
        held.view_held = 150_000;
        held.framing.held = Some(vec![0]);
        held.tools.held = Some(vec![0]);
        held.reads = Some(10_000);
        assert_eq!(left_for_newest(&held), TimeLeft::Tokens(9_000), "her view and her held head are read already");
        held.reads = Some(100);
        assert_eq!(allocate(262_144, held).newest_shown(), NewestShown::Page { tokens: 600 });
    }
}
