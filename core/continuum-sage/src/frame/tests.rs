use std::time::Duration;

use super::*;
use crate::dataflow::InputRevision;
use crate::frame::device::Unified;
use crate::place::{Bytes, Slots, Tokens};

const M5: Unified = Unified::M5_AT_64K;

/// A leaf whose units all cost nothing, with the lever it is given, and whose draw does `extra` more than its unit.
struct Free {
    lever: Lever<Slots>,
    extra: u64,
}

impl Units for Free {
    type Unit = Slots;
    fn lever(&self) -> Lever<Slots> {
        self.lever
    }
    fn cost(&self, _: &[InputRevision], _: Slots) -> Cost {
        Cost::default()
    }
    fn draw(&mut self, unit: Slots) -> Did<Slots> {
        Did { did: Slots(unit.0 + self.extra) }
    }
}

fn free(lever: Lever<Slots>) -> Free {
    Free { lever, extra: 0 }
}

// what this catches: a unit chosen past what the frame granted, or below what the leaf is correct at. The parent
// takes the largest unit the grant holds (304 tokens of prefill in one second at the M5's 304 tok/s), the whole of
// the work when the grant is whole, and nothing when even the least does not fit.
#[test]
fn the_parent_takes_the_largest_unit_the_grant_holds_and_never_below_the_least() {
    let chunk = PrefillChunk { fresh: 1_000, most: 2_048, device: &M5 };
    let second = Grant { time: Duration::from_secs(1), scratch: Bytes(0) };
    assert_eq!(chunk.unit_within(&[], second), Ok(Some(Tokens(304))), "one second holds 304 tokens at 304 tok/s");
    assert_eq!(chunk.unit_within(&[], Grant::WHOLE), Ok(Some(Tokens(1_000))), "the whole grant takes the whole prompt: a unit, never a mode");
    let instant = Grant { time: Duration::from_micros(1), scratch: Bytes(0) };
    assert_eq!(chunk.unit_within(&[], instant), Ok(None), "a grant below one token's time holds nothing: the entry waits, it is not refused");
}

// what this catches: the parent lowering a floor the leaf declared (Codex on #6310: least.min(top) drew below least).
// A remainder below the least is a unit only when the leaf's tail runs; when it waits, nothing is drawn.
#[test]
fn a_remainder_below_the_least_runs_only_when_the_leaf_says_its_tail_runs() {
    assert_eq!(free(Lever { least: Slots(4), most: Slots(8), left: Slots(3), tail: Tail::Runs }).unit_within(&[], Grant::WHOLE), Ok(Some(Slots(3))), "the leaf runs its 3-row tail");
    assert_eq!(free(Lever { least: Slots(4), most: Slots(8), left: Slots(3), tail: Tail::Waits }).unit_within(&[], Grant::WHOLE), Ok(None), "the leaf waits for a least's worth");
    assert_eq!(free(Lever { least: Slots(4), most: Slots(8), left: Slots(6), tail: Tail::Waits }).unit_within(&[], Grant::WHOLE), Ok(Some(Slots(6))), "past the least, the largest that fits");
    assert_eq!(free(Lever { least: Slots(4), most: Slots(2), left: Slots(6), tail: Tail::Runs }).unit_within(&[], Grant::WHOLE), Err(Broken::Misdeclared { least: 4, most: 2 }), "a most below the least is no unit at all");
}

// what this catches: the search overflowing at the top of the quantity (Codex: top + 1 at u64::MAX).
#[test]
fn the_search_reaches_the_top_of_the_quantity_without_overflow() {
    assert_eq!(free(Lever { least: Slots(1), most: Slots(u64::MAX), left: Slots(u64::MAX), tail: Tail::Runs }).unit_within(&[], Grant::WHOLE), Ok(Some(Slots(u64::MAX))));
}

// what this catches: a leaf that does more than its unit, taken as if it had not.
#[test]
fn a_draw_past_its_unit_is_refused() {
    let mut greedy = Free { extra: 1, ..free(Lever { least: Slots(1), most: Slots(4), left: Slots(4), tail: Tail::Runs }) };
    assert_eq!(greedy.run(&[], Grant::WHOLE), Err(Broken::Overdrawn { unit: 4, did: 5 }));
}
