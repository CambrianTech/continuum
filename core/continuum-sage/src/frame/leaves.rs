//! The frame's first entries, each a [`Units`] leaf declaring only its difference: how its work divides, what a
//! unit costs on the device, what drawing one does. A frame composes them; the parent chooses each one's unit.

use std::time::Duration;

use super::units::{Cost, Did, Lever, Offers, Tail, Units};
use continuum_flow::dataflow::InputRevision;
use crate::place::{Bytes, Slots, Tokens};
use super::device::{Composed, Device, Prefill};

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

/// One kind of row a dispatch composes: its own step, and how a composed dispatch of such rows is priced on the device.
/// A leaf of [`Rows`] declares only this.
pub trait Row {
    fn step(&self) -> Duration;
    fn priced(device: &dyn Device, composed: Composed) -> Duration;
}

/// One mind's decode row: her own measured step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeRow {
    pub step: Duration,
}

impl Row for DecodeRow {
    fn step(&self) -> Duration {
        self.step
    }
    fn priced(device: &dyn Device, composed: Composed) -> Duration {
        device.decode(composed)
    }
}

/// The intermediate for work made of independent rows composed into one dispatch, the weights read once for every
/// row: decode rows (one per mind) now, labelled rows at step 4. Its unit is rows, up to the streams the engine binds;
/// the rows are in the order the frame takes them (the lead first), so a unit of `n` is the first `n` of them.
pub struct Rows<'d, R> {
    pub rows: Vec<R>,
    /// The most rows one dispatch holds: the streams the engine binds.
    pub width: u64,
    pub device: &'d dyn Device,
}

impl<R: Row> Units for Rows<'_, R> {
    type Unit = Slots;

    fn lever(&self) -> Lever<Slots> {
        Lever { least: Slots(1), most: Slots(self.width), left: Slots(self.rows.len() as u64), tail: Tail::Runs }
    }

    /// The composed dispatch's time from the row kind's pricing; its scratch is the frame's arena (as above).
    fn cost(&self, _: &[InputRevision], unit: Slots) -> Cost {
        Cost { time: R::priced(self.device, Composed::of(self.first(unit).iter().map(Row::step))), scratch: Bytes(0) }
    }

    fn draw(&mut self, unit: Slots) -> Did<Slots> {
        Did { did: Slots(self.first(unit).len() as u64) }
    }
}

impl<R> Rows<'_, R> {
    /// The first `unit` rows (every one there is, when the unit is past them).
    pub fn first(&self, unit: Slots) -> &[R] {
        let rows = self.rows.len().min(usize::try_from(unit.0).map_or(self.rows.len(), |rows| rows)); // map_or: a unit past usize is past every row
        &self.rows[..rows]
    }
}

impl Offers for PrefillChunk<'_> {}
impl<R: Row> Offers for Rows<'_, R> {}
