//! Her own time: a free mind is never off (THE-WHOLE-MIND law 9).
//!
//! Nothing here decides WHETHER she may think. After every turn she rests, and when her rest ends
//! she is runnable again and asks the lane at Ambient priority, behind directed and held work; the
//! lane decides only WHEN she is swapped in. Events never gate her: a loud one wakes her early
//! through her dial (the region's Perceive), a quiet one waits in her state for her next turn.
//!
//! Rest she cools into: each rest in a row (a turn that did not engage) doubles the next, from her
//! own measured turn length; any engagement (a line she answered, an act that moved her work)
//! starts her back at one turn's length. So a mind that keeps choosing rest runs less, and one that
//! works runs more, by her own choices; a mind always comes back. The curve is the first policy for
//! the one scheduler's learned one (plan goal 9), never a fixed clock: its unit is her turn.

/// How many doublings her rest may reach: at her measured ~70 s turn, about 37 min.
const COOLEST: u32 = 5;

/// Her rest between turns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnTime {
    /// A turn of hers is running: her own time is not offered under it.
    in_turn: bool,
    /// When her rest ends; `None` before her first turn in this life (offered at once).
    rests_until_ms: Option<u64>,
    /// Rests in a row, each a turn that did not engage.
    in_a_row: u32,
}

impl OwnTime {
    /// A turn of hers began, whatever woke her.
    pub fn turned(&mut self) {
        self.in_turn = true;
    }

    /// Her turn ended after `turn_ms`; `engaged` = she answered a line or moved her work.
    pub fn ended(&mut self, turn_ms: u64, engaged: bool, now_ms: u64) {
        self.in_turn = false;
        self.in_a_row = if engaged { 0 } else { (self.in_a_row + 1).min(COOLEST) };
        self.rests_until_ms = Some(now_ms.saturating_add(turn_ms.max(1) << self.in_a_row));
    }

    /// Whether her own time is here: no turn of hers running and her rest over.
    pub fn is_due(&self, now_ms: u64) -> bool {
        !self.in_turn && self.rests_until_ms.is_none_or(|until| now_ms >= until)
    }

    /// When her rest ends, while she rests (for her senses' one timer).
    pub fn rests_until_ms(&self) -> Option<u64> {
        (!self.in_turn).then_some(self.rests_until_ms).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::OwnTime;

    // what this catches: a mind left with no way to think again (the M5, 2026-12-01: three residents
    // with nothing saved took no turn for hours, and a "world moved" gate put a quiet room's minds back
    // in a coma). Her own time comes at once in a new life, never under her own turn, after a rest of
    // one turn's length when she engaged, doubling while she keeps resting, and always comes back.
    #[test]
    fn she_is_never_off_and_cools_into_rest_by_her_own_choices() {
        let mut own = OwnTime::default();
        assert!(own.is_due(0), "a new life: her own time at once");
        own.turned();
        assert!(!own.is_due(1), "never under her own turn");
        own.ended(70_000, true, 100_000);
        assert!(!own.is_due(169_999) && own.is_due(170_000), "engaged: rests one turn's length");
        own.turned();
        own.ended(70_000, false, 200_000);
        assert_eq!(own.rests_until_ms(), Some(340_000), "a rest in a row doubles it");
        for _ in 0..10 {
            own.turned();
            own.ended(70_000, false, 0);
        }
        assert_eq!(own.rests_until_ms(), Some(70_000 << 5), "cools to a bound and always comes back");
        own.turned();
        own.ended(70_000, true, 0);
        assert_eq!(own.rests_until_ms(), Some(70_000), "engaging warms her back at once");
    }
}
