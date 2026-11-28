use std::time::Duration;

use super::*;
use crate::dataflow::InputRevision;
use crate::frame::device::Unified;
use crate::place::{Bytes, Slots, Tokens};

const M5: Unified = Unified::M5_AT_64K;

// what this catches: a unit chosen past what the frame granted, or below what the leaf is correct at. The parent
// takes the largest unit the grant holds (304 tokens of prefill in one second at the M5's 304 tok/s), the whole of
// the work when the grant is whole, and nothing when even the least does not fit.
#[test]
fn the_parent_takes_the_largest_unit_the_grant_holds_and_never_below_the_least() {
    let chunk = PrefillChunk { fresh: 1_000, most: 2_048, device: &M5 };
    let second = Grant { time: Duration::from_secs(1), scratch: Bytes(0) };
    assert_eq!(chunk.unit_within(&[], second), Some(Tokens(304)), "one second holds 304 tokens at 304 tok/s");
    assert_eq!(chunk.unit_within(&[], Grant::WHOLE), Some(Tokens(1_000)), "the whole grant takes the whole prompt: a unit, never a mode");
    let instant = Grant { time: Duration::from_micros(1), scratch: Bytes(0) };
    assert_eq!(chunk.unit_within(&[], instant), None, "a grant below one token's time holds nothing: the entry waits, it is not refused");
}

// what this catches: a leaf that does more than its unit, taken as if it had not.
#[test]
fn a_draw_past_its_unit_is_refused() {
    struct Greedy;
    impl Units for Greedy {
        type Unit = Slots;
        fn lever(&self) -> Lever<Slots> {
            Lever { least: Slots(1), most: Slots(4), left: Slots(4) }
        }
        fn cost(&self, _: &[InputRevision], _: Slots) -> Cost {
            Cost::default()
        }
        fn draw(&mut self, unit: Slots) -> Did<Slots> {
            Did { did: Slots(unit.0 + 1) }
        }
    }
    assert_eq!(Greedy.run(&[], Grant::WHOLE), Err(Overdrawn { unit: 4, did: 5 }));
}
