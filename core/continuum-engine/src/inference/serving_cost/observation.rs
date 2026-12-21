//! One batch step, as its cost is measured: admitted only when it was a successful decode-only step
//! that moved rows in a nonzero time. Every other step is refused by name, never counted as a zero
//! nor given a made-up rate.

use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};

use crate::inference::stream_cost::Geometry;

/// What one step did, as the engine says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkMix {
    /// Every participant decoded one row.
    DecodeOnly,
    /// A prefill chunk rode with the decoded rows: its cost is not a decode width's.
    Mixed,
    /// Only participants ending their turn, no row decoded.
    TerminalOnly,
}

/// Whether the step completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
}

/// The participants' held depth, as a span: the shallowest and deepest held rows among the minds
/// in the step, each bucketed to its power of two (a step's cost grows with depth, so steps are
/// compared only within one span).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DepthSpan {
    pub shallowest: u8,
    pub deepest: u8,
}

impl DepthSpan {
    /// The span of `held` rows across a step's participants and how many there were; `None` for a
    /// step with none.
    pub fn of(held: impl IntoIterator<Item = u32>) -> Option<(Self, usize)> {
        held.into_iter().map(bucket).fold(None, |span, b| match span {
            None => Some((Self { shallowest: b, deepest: b }, 1)),
            Some((Self { shallowest, deepest }, n)) => Some((Self { shallowest: shallowest.min(b), deepest: deepest.max(b) }, n + 1)),
        })
    }
}

/// Rows to their power-of-two bucket: 0 for none, else one more than the highest set bit.
fn bucket(rows: u32) -> u8 {
    (u32::BITS - rows.leading_zeros()) as u8 // at most 32: fits a u8
}

/// Whether an adapter rode the step: an adapted step does more work per row. Only a step whose
/// participants all ran alike has one kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActiveKind {
    Plain,
    Adapted,
}

/// The participants' adapters, as the engine says them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMix {
    /// Every participant ran with this kind.
    All(ActiveKind),
    /// Some ran adapted and some plain: a cost no single kind owns.
    Mixed,
}

/// What a step's cost is compared within: steps are compared only at an equal stratum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Stratum {
    pub depth: DepthSpan,
    pub active: ActiveKind,
}

/// Why a step is not a decode width's cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationRefused {
    /// It carried a prefill chunk.
    Mixed,
    /// It decoded no row.
    TerminalOnly,
    /// It did not complete.
    Unsuccessful,
    /// Its measured service time was zero.
    ZeroDuration,
    /// Its participants held no rows to bucket.
    NoParticipants,
    /// Its participants ran with different adapter kinds.
    MixedActive,
    /// Its participants or decoded rows do not equal its width: a decode-only step decodes one row
    /// for each of its `width` participants.
    WidthMismatch { width: u16, participants: usize, decoded: u32 },
    /// Its physical batch id is below `floor`, the next id the profile accepts: each batch folds
    /// once, in order, from the profile's start.
    OutOfOrder { floor: u64, batch: u64 },
    /// It ran under another geometry than the profile measures.
    UnmatchedGeometry { measured: Geometry, stepped: Geometry },
}

/// One admitted step: `width` minds decoded `decoded` rows in `service_ns`. `Copy`, no heap: the
/// record worker builds it per step without allocating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchObservation {
    pub width: NonZeroU16,
    pub stratum: Stratum,
    pub geometry: Geometry,
    pub decoded: NonZeroU32,
    pub service_ns: NonZeroU64,
}

/// A step as the engine reports it, before admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stepped<H> {
    pub width: NonZeroU16,
    pub mix: WorkMix,
    pub outcome: Outcome,
    pub geometry: Geometry,
    pub active: ActiveMix,
    /// The participants' held rows.
    pub held: H,
    pub decoded: u32,
    pub service_ns: u64,
}

impl BatchObservation {
    /// Admit `step` as a decode width's cost, or say why it is not one.
    pub fn try_new<H: IntoIterator<Item = u32>>(step: Stepped<H>) -> Result<Self, ObservationRefused> {
        match (step.outcome, step.mix) {
            (Outcome::Failed, _) => return Err(ObservationRefused::Unsuccessful),
            (Outcome::Succeeded, WorkMix::Mixed) => return Err(ObservationRefused::Mixed),
            (Outcome::Succeeded, WorkMix::TerminalOnly) => return Err(ObservationRefused::TerminalOnly),
            (Outcome::Succeeded, WorkMix::DecodeOnly) => {}
        }
        let decoded = NonZeroU32::new(step.decoded).ok_or(ObservationRefused::TerminalOnly)?;
        let service_ns = NonZeroU64::new(step.service_ns).ok_or(ObservationRefused::ZeroDuration)?;
        let active = match step.active {
            ActiveMix::All(kind) => kind,
            ActiveMix::Mixed => return Err(ObservationRefused::MixedActive),
        };
        let (depth, participants) = DepthSpan::of(step.held).ok_or(ObservationRefused::NoParticipants)?;
        if participants != usize::from(step.width.get()) || decoded.get() != u32::from(step.width.get()) {
            return Err(ObservationRefused::WidthMismatch { width: step.width.get(), participants, decoded: decoded.get() });
        }
        Ok(Self { width: step.width, stratum: Stratum { depth, active }, geometry: step.geometry, decoded, service_ns })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEOMETRY: Geometry = Geometry { n_ubatch: 512, window: 1_048_576 };

    fn step(mix: WorkMix, outcome: Outcome, decoded: u32, service_ns: u64, held: Vec<u32>) -> Stepped<Vec<u32>> {
        Stepped { width: NonZeroU16::MIN.saturating_add(1), mix, outcome, geometry: GEOMETRY, active: ActiveMix::All(ActiveKind::Plain), held, decoded, service_ns }
    }

    // what this catches: a step that is not a decode width's cost entering the profile as one (a
    // prefill chunk's time read as decode, a terminal-only visit read as a zero-rate step, a failed
    // or zero-length step given a rate), each refused by its own name.
    #[test]
    fn only_a_successful_decode_only_step_with_rows_and_time_is_admitted() {
        assert_eq!(BatchObservation::try_new(step(WorkMix::Mixed, Outcome::Succeeded, 2, 9, vec![1, 2])), Err(ObservationRefused::Mixed));
        assert_eq!(BatchObservation::try_new(step(WorkMix::TerminalOnly, Outcome::Succeeded, 0, 9, vec![1])), Err(ObservationRefused::TerminalOnly));
        assert_eq!(BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Succeeded, 0, 9, vec![1])), Err(ObservationRefused::TerminalOnly));
        assert_eq!(BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Failed, 2, 9, vec![1, 2])), Err(ObservationRefused::Unsuccessful));
        assert_eq!(BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Succeeded, 2, 0, vec![1, 2])), Err(ObservationRefused::ZeroDuration));
        assert_eq!(BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Succeeded, 2, 9, vec![])), Err(ObservationRefused::NoParticipants));
        assert_eq!(
            BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Succeeded, 2, 9, vec![1000])),
            Err(ObservationRefused::WidthMismatch { width: 2, participants: 1, decoded: 2 }),
            "a two-wide step needs two participants"
        );
        assert_eq!(
            BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Succeeded, 3, 9, vec![1, 2])),
            Err(ObservationRefused::WidthMismatch { width: 2, participants: 2, decoded: 3 }),
            "a two-wide decode step decodes two rows"
        );
        let mut mixed = step(WorkMix::DecodeOnly, Outcome::Succeeded, 2, 9, vec![1, 2]);
        mixed.active = ActiveMix::Mixed;
        assert_eq!(BatchObservation::try_new(mixed), Err(ObservationRefused::MixedActive));
        let admitted = BatchObservation::try_new(step(WorkMix::DecodeOnly, Outcome::Succeeded, 2, 9, vec![300, 70_000]));
        assert_eq!(admitted.map(|o| (o.decoded.get(), o.service_ns.get(), o.stratum.depth)), Ok((2, 9, DepthSpan { shallowest: 9, deepest: 17 })));
    }
}
