//! Visual prefill on an already bound sequence. A yielded cursor belongs to
//! one revision of that sequence. Clear or rewind invalidates it even if the
//! next occupant has the same identity and reaches the same position.
use super::{refused, Decoded, Execute, Genes, MindId, Rc, Stream, TierRefusal, UnifiedTier};
use llama::{
    FrameCost, MediaError, MtmdEvalParams, Pos, ProjectedVisual, VisualProgress, VisualSpan,
    VisualWalk,
};

impl UnifiedTier<'_, '_> {
    /// Where `eye`'s rows go in this tier's context: asked while minds are bound, changing nothing of theirs.
    pub fn row_layout(&self, eye: &llama::VisualProjector) -> Result<llama::RowLayout, MediaError> {
        eye.row_layout(self.ctx)
    }
}

#[derive(Default)]
pub(super) struct Boundary(Option<Rc<()>>);

impl Boundary {
    pub(super) fn durable(&self) -> Result<(), super::HandOverRefusal> {
        if self.0.is_some() {
            Err(super::HandOverRefusal::PartialView)
        } else {
            Ok(())
        }
    }

    fn begin(&mut self) -> Rc<()> {
        let key = Rc::new(());
        self.0 = Some(Rc::clone(&key));
        key
    }

    fn owns(&self, key: &Rc<()>) -> bool {
        self.0
            .as_ref()
            .is_some_and(|current| Rc::ptr_eq(current, key))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SightError {
    #[error(transparent)]
    Decode(#[from] continuum_persona_engine::engine::DecodeError),
    #[error(transparent)]
    Tier(#[from] TierRefusal),
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error("visual rows exceed sequence capacity")]
    Capacity,
    #[error("the visual cursor no longer owns this sequence")]
    Stale,
}

/// The driver keeps this with the turn across yields. On cancellation or
/// failure the existing checkpoint owner must rewind or clear the sequence.
#[must_use]
pub struct Sight {
    mind: MindId,
    key: Rc<()>,
    genes: Genes,
    walk: VisualWalk,
    cost: FrameCost,
}

#[must_use]
pub enum SightStep {
    Partial(Sight),
    Yield(Sight, VisualSpan),
    /// Settle the fence and sample the last row before reusing the logits.
    Complete {
        span: VisualSpan,
        next: Pos,
        cost: FrameCost,
    },
}

/// The rows a view needs of a stream: what the stream holds already, and what the view adds.
#[derive(Clone, Copy)]
struct Needs {
    held: u32,
    adds: u32,
}

impl Needs {
    fn fit(self, capacity: u32) -> bool {
        self.held.checked_add(self.adds).is_some_and(|total| total <= capacity)
    }
}

impl UnifiedTier<'_, '_> {
    pub(super) fn check_boundary(&self, mind: MindId, stream: Stream) -> Result<(), TierRefusal> {
        if self.sight[stream.seq() as usize].0.is_some() {
            return Err(refused(
                mind,
                "partial visual prefill requires completion or rewind",
            ));
        }
        Ok(())
    }

    pub(super) fn reset_boundary(&mut self, stream: Stream) {
        self.sight[stream.seq() as usize] = Boundary::default();
    }

    /// held_rows is physical occupancy from the placement owner. Image
    /// positions alone can substantially understate the space consumed.
    fn begin_sight(
        &mut self,
        mind: MindId,
        genes: Genes,
        input: ProjectedVisual,
        held_rows: u32,
    ) -> Result<Sight, SightError> {
        let stream = self
            .stream_of(mind)
            .ok_or_else(|| refused(mind, "not bound"))?;
        self.check_boundary(mind, stream)?;
        let cost = input.cost();
        let past = self.holds(mind)?;
        if held_rows < past || !(Needs { held: held_rows, adds: cost.total_rows.get() }).fit(self.ctx.n_ctx_seq()) {
            return Err(SightError::Capacity);
        }
        let walk = input.bind(MtmdEvalParams {
            n_past: Pos::try_from(past as usize).map_err(|_| MediaError::InvalidPositions)?,
            n_batch: i32::try_from(self.ctx.n_batch()).map_err(|_| MediaError::InvalidBatch)?,
            seq_id: stream.seq(),
            logits_last: true,
        })?;
        let key = self.sight[stream.seq() as usize].begin();
        Ok(Sight {
            mind,
            key,
            genes,
            walk,
            cost,
        })
    }

    /// Submit one chunk through the ordinary completion owner. Other streams
    /// can run between chunks without borrowing the projector or this tier.
    fn step_sight(
        &mut self,
        sight: Sight,
        grant: std::num::NonZeroU32,
    ) -> Result<(Decoded, (std::ops::Range<u32>, SightStep)), SightError> {
        let Sight {
            mind,
            key,
            genes,
            mut walk,
            cost,
        } = sight;
        let stream = self.stream_of(mind).ok_or(SightError::Stale)?;
        if !self.sight[stream.seq() as usize].owns(&key) {
            return Err(SightError::Stale);
        }
        if self.in_flight.is_some() {
            self.settle()?;
        }
        self.wear(mind, stream, &genes)?;
        walk.rebind(stream.seq())?;
        self.order.native_order();
        let visit = walk.step(self.ctx, grant)?;
        self.stepped(stream);
        let resume = |walk| Sight {
            mind,
            key,
            genes,
            walk,
            cost,
        };
        let next = match visit.progress {
            VisualProgress::Partial(walk) => SightStep::Partial(resume(walk)),
            VisualProgress::Yield(walk, span) => SightStep::Yield(resume(walk), span),
            VisualProgress::Complete(next, span) => {
                self.reset_boundary(stream);
                SightStep::Complete { next, cost, span }
            }
        };
        Ok((self.submitted(mind, None), (visit.rows, next)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_prefix_moves_without_becoming_durable() {
        let mut first = Boundary::default();
        let key = first.begin();
        let mut parked = std::mem::take(&mut first);
        assert!(first.durable().is_ok());
        assert!(parked.durable().is_err());
        let other = first.begin();
        let second = std::mem::take(&mut parked);
        assert!(second.owns(&key));
        assert!(!first.owns(&key));
        assert!(!second.owns(&other));
        assert!(second.durable().is_err());
    }

    #[test]
    fn unrelated_stream_progress_and_same_owner_rebind() {
        let mut streams = [Boundary::default(), Boundary::default()];
        let a = streams[0].begin();
        let b = streams[1].begin();
        assert!(!streams[1].owns(&a));
        streams[1] = Boundary::default();
        let again = streams[1].begin();
        assert!(streams[0].owns(&a));
        assert!(!streams[1].owns(&b));
        assert!(streams[1].owns(&again));
    }

    #[test]
    fn physical_rows_not_logical_positions_consume_capacity() {
        assert!(Needs { held: 1, adds: 207 }.fit(208));
        assert!(!Needs { held: 2, adds: 207 }.fit(208));
        assert!(!Needs { held: u32::MAX, adds: 1 }.fit(u32::MAX));
    }
}

/// A prepared view enters once. A continuation owns the same genes and prefix.
pub enum ViewInput {
    Begin {
        genes: Genes,
        input: ProjectedVisual,
        held_rows: u32,
    },
    Continue(Sight),
}

impl continuum_persona_engine::residency::Perceive for UnifiedTier<'_, '_> {
    type Input = (ViewInput, std::num::NonZeroU32);
    type Progress = (std::ops::Range<u32>, SightStep);
    type Failure = SightError;

    fn perceive(
        &mut self,
        mind: MindId,
        (input, grant): Self::Input,
    ) -> Result<(Decoded, Self::Progress), SightError> {
        let sight = match input {
            ViewInput::Begin {
                genes,
                input,
                held_rows,
            } => self.begin_sight(mind, genes, input, held_rows)?,
            ViewInput::Continue(cursor) if cursor.mind == mind => cursor,
            ViewInput::Continue(_) => return Err(SightError::Stale),
        };
        self.step_sight(sight, grant)
    }
}
