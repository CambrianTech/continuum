//! The frame's first entries, each a [`Units`] leaf declaring only its difference: how its work divides, what a
//! unit costs on the device, what drawing one does. A frame composes them; the parent chooses each one's unit.

use std::time::Duration;

use super::units::{Cost, Did, Lever, Tail, Units};
use crate::dataflow::InputRevision;
use crate::place::{Bytes, Slots, Tokens};
use super::device::{Device, Prefill};

/// A chunk of one mind's prompt: her fresh tokens, prefilled at the device's measured rate. Its unit is tokens, up to
/// the engine's chunk; the whole prompt is a unit of `fresh`, never a mode.
pub struct PrefillChunk<'d> {
    /// Fresh tokens of her prompt still to prefill.
    pub fresh: u64,
    /// The most one run takes (the engine's ubatch).
    pub most: u64,
    pub device: &'d dyn Device,
}

impl Units for PrefillChunk<'_> {
    type Unit = Tokens;

    fn lever(&self) -> Lever<Tokens> {
        Lever { least: Tokens(1), most: Tokens(self.most), left: Tokens(self.fresh), tail: Tail::Runs }
    }

    /// Its time at the device's rate. Its scratch is the frame's arena, which the placer sizes for the frame that
    /// composes it (cutover step 2); until that arena is a block, no entry carries scratch of its own.
    fn cost(&self, _: &[InputRevision], unit: Tokens) -> Cost {
        Cost { time: self.device.prefill(Prefill { tokens: unit.0 }), scratch: Bytes(0) }
    }

    fn draw(&mut self, unit: Tokens) -> Did<Tokens> {
        let did = unit.0.min(self.fresh);
        self.fresh -= did;
        Did { did: Tokens(did) }
    }
}

/// One decode row for each of several minds, composed into one dispatch: the weights are read once for every row.
/// Its unit is rows (one per mind), up to the streams the engine binds; the minds are in the order the frame takes
/// them (the lead first, then the longest waiting), so a unit of `n` is the first `n` of them.
pub struct DecodeRows<'d> {
    /// Each ready mind's own measured step, in the order the frame takes them.
    pub steps: Vec<Duration>,
    /// The most rows one dispatch holds: the streams the engine binds.
    pub width: u64,
    pub device: &'d dyn Device,
}

impl Units for DecodeRows<'_> {
    type Unit = Slots;

    fn lever(&self) -> Lever<Slots> {
        Lever { least: Slots(1), most: Slots(self.width), left: Slots(self.steps.len() as u64), tail: Tail::Runs }
    }

    /// Its time from the device's measured gain for composing rows; its scratch is the frame's arena (as above).
    fn cost(&self, _: &[InputRevision], unit: Slots) -> Cost {
        Cost { time: self.device.decode(self.first(unit)), scratch: Bytes(0) }
    }

    fn draw(&mut self, unit: Slots) -> Did<Slots> {
        Did { did: Slots(self.first(unit).len() as u64) }
    }
}

impl DecodeRows<'_> {
    /// The steps of the first `unit` minds (every one there is, when the unit is past them).
    fn first(&self, unit: Slots) -> &[Duration] {
        let rows = self.steps.len().min(usize::try_from(unit.0).map_or(self.steps.len(), |rows| rows)); // map_or: a unit past usize is past every row
        &self.steps[..rows]
    }
}
