//! A resident submission owns its prepared native input until the lane binds
//! it. Only text and frame descriptors can survive the projection fence.
use continuum_frame::FrameView;
use llama::{MediaError, Pos, PreparedVisual, VisualSpan};
#[path = "layout.rs"]
pub(super) mod layout;
use layout::Layout;
use std::ops::Range;

/// CPU metadata is proportional to chunk count. A span owns no pixel data.
#[derive(Debug, PartialEq)]
struct Segment {
    span: VisualSpan,
    text: Range<usize>,
}

/// Coordinates are relative to the start of the submission. Resident history
/// indexes real text IDs, the allocator counts rows, RoPE counts positions.
pub struct VisualInput<T = PreparedVisual> {
    prepared: T,
    rows: usize,
    images: Layout<FrameView>,
    plan: VisualPlan,
}

pub struct VisualPlan {
    permits: Vec<continuum_frame_block::delivery::Delivery>,
    segments: Vec<Segment>,
    text: Vec<i32>,
}

impl Layout<FrameView> {
    /// Both admission and the settled history use the projector's row map.
    /// Only device-backed input has a reusable surface descriptor.
    pub(super) fn accept_span(
        &mut self,
        span: &VisualSpan,
        text: Range<usize>,
    ) -> Result<(), MediaError> {
        let start = self
            .before_token(text.start)
            .ok_or(MediaError::InvalidRows)?;
        if start.positions != usize::from(span.positions.start) {
            return Err(MediaError::InvalidPositions);
        }
        let advance = usize::from(span.positions.end)
            .checked_sub(start.positions)
            .ok_or(MediaError::InvalidPositions)?;
        match &span.image_rows {
            Some(interval) if text.is_empty() && interval.len() == span.rows.len() => {
                self.append_image(text.start, layout::Extent { rows: interval.len(), positions: advance }, span.frame)
                    .ok_or(MediaError::InvalidRows)?;
            }
            None if span.frame.is_none()
                && !text.is_empty()
                && text.len() == span.rows.len()
                && advance == text.len() => {}
            _ => return Err(MediaError::InvalidRows),
        }
        Ok(())
    }
}
impl VisualPlan {
    /// A camera publication may retire while a resident waits for her prompt.
    /// Only a wanted turn borrows urgency, and only until the visual walk ends.
    /// No permit callback or device access belongs in the scheduler's hot path.
    pub(super) fn service_need(&self, need: continuum_sage::component::Urgency) -> continuum_sage::component::Urgency {
        use continuum_sage::component::Urgency;
        match need {
            Urgency::Want if !self.permits.is_empty() => Urgency::Urgent,
            other => other,
        }
    }

    fn validate(&self) -> Result<(), MediaError> {
        if self.permits.iter().all(|permit| permit.current()) {
            Ok(())
        } else {
            Err(MediaError::DeliveryRetired)
        }
    }

    fn images(&self) -> Result<Layout<FrameView>, MediaError> {
        let mut images = Layout::default();
        for Segment { span, text } in &self.segments {
            let start = images
                .before_token(text.start)
                .ok_or(MediaError::InvalidRows)?;
            if start.rows != span.rows.start as usize {
                return Err(MediaError::InvalidRows);
            }
            images.accept_span(span, text.start..text.end)?;
        }
        Ok(images)
    }
}
/// Prepared views and the permits that guard them, one for each native frame: they move together.
pub struct Selection {
    pub prepared: PreparedVisual,
    pub permits: Vec<continuum_frame_block::delivery::Delivery>,
}

impl VisualInput {
    /// Run on the submission worker, before admission or any KV mutation.
    pub fn new(selection: Selection) -> Result<Self, MediaError> {
        let Selection { prepared, permits } = selection;
        let cost = prepared.cost();
        let mut plan = VisualPlan {
            permits,
            segments: Vec::with_capacity(prepared.remaining()),
            text: Vec::with_capacity((cost.total_rows.get() - cost.image_rows.get()) as usize),
        };
        prepared.visit_spans(Pos::ZERO, |span, ids| {
            let start = plan.text.len();
            if let Some(tokens) = ids {
                plan.text.extend_from_slice(tokens);
            }
            plan.segments.push(Segment {
                span,
                text: start..plan.text.len(),
            });
        })?;

        let native = plan.segments.iter().filter(|s| s.span.frame.is_some()).count();
        if native != plan.permits.len() {
            return Err(MediaError::SpanMismatch);
        }
        plan.validate()?;
        let images = plan.images()?;
        Ok(Self {
            rows: cost.total_rows.get() as usize,
            prepared,
            plan,
            images,
        })
    }
    pub fn project(
        self,
        eye: &mut llama::VisualProjector,
        layout: &llama::RowLayout,
        regions: &dyn continuum_blocks::Regions,
    ) -> Result<VisualInput<llama::ProjectedVisual>, crate::ai::inference_error::InferenceError> {
        use super::projection::Unprojected;
        self.plan.validate().map_err(Unprojected::Media)?;
        let bytes = layout.bytes(&self.prepared).map_err(Unprojected::Media)?;
        let hold = regions.held(bytes).map_err(projection_refusal)?;
        let prepared = eye.project(self.prepared, layout, hold).map_err(Unprojected::Media)?;
        self.plan.validate().map_err(Unprojected::Media)?;
        Ok(VisualInput {
            prepared,
            rows: self.rows,
            images: self.images,
            plan: self.plan,
        })
    }
}

impl<T> VisualInput<T> {
    pub(super) fn plan(&self) -> &VisualPlan { &self.plan }

    pub fn images(&self) -> &Layout<FrameView> {
        &self.images
    }

    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn tokens(&self) -> &[i32] {
        &self.plan.text
    }
}
impl VisualInput<llama::ProjectedVisual> {
    pub fn bind(self, start: Pos) -> Result<(llama::ProjectedVisual, VisualCursor), MediaError> {
        start
            .advanced(self.prepared.cost().positions.get() as usize)
            .map_err(|_| MediaError::InvalidPositions)?;
        Ok((
            self.prepared,
            VisualCursor {
                plan: self.plan,
                start,
                next: 0,
            },
        ))
    }
}

/// Kept by the turn across lane yields. A stale, duplicate or out-of-order
/// completion must go through the same recovery path as a failed decode.
pub struct VisualCursor {
    plan: VisualPlan,
    start: Pos,
    next: usize,
}

impl VisualCursor {
    pub(super) fn plan(&self) -> &VisualPlan { &self.plan }

    /// The driver calls this after the last span has landed on the active stream.
    pub(super) fn consumed(&self) -> Result<(), MediaError> {
        if self.next == 0 || self.next != self.plan.segments.len() {
            return Err(MediaError::InvalidRows);
        }
        self.validate()?;
        for permit in &self.plan.permits {
            permit.consumed();
        }
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), MediaError> { self.plan.validate() }
    /// Only called after the engine settles the corresponding submission.
    /// Empty text is a real frame boundary, never a synthetic token.
    pub fn accept(&mut self, actual: &VisualSpan, complete: bool) -> Result<&[i32], MediaError> {
        let segment = self
            .plan
            .segments
            .get(self.next)
            .ok_or(MediaError::MissingChunk)?;
        let expected = &segment.span;
        if actual.chunk != self.plan.segments[0].span.chunk + self.next
            || expected.chunk != actual.chunk
            || expected.frame != actual.frame
            || expected.rows != actual.rows
            || expected.image_rows != actual.image_rows
            || complete != (self.next + 1 == self.plan.segments.len())
        {
            return Err(MediaError::SpanMismatch);
        }
        let at = |p: Pos| {
            self.start
                .advanced(p.get() as usize)
                .map_err(|_| MediaError::InvalidPositions)
        };
        if actual.positions != (at(expected.positions.start)?..at(expected.positions.end)?) {
            return Err(MediaError::InvalidPositions);
        }
        self.next += 1;
        Ok(&self.plan.text[segment.text.start..segment.text.end])
    }
}

#[cfg(test)]
mod tests {
    use super::layout::Boundary;
    use super::*;
    fn span(
        chunk: usize,
        rows: Range<u32>,
        image_rows: Option<Range<u32>>,
        pos: Range<u16>,
    ) -> VisualSpan {
        VisualSpan {
            chunk,
            rows,
            image_rows,
            positions: Pos::at(pos.start)..Pos::at(pos.end),
            frame: None,
        }
    }
    #[test]
    fn a_retired_camera_cannot_complete_or_claim_the_model_changed() {
        use continuum_frame_block::delivery::{Binding, Consumption};
        let mut binding = Binding::new(1);
        let receipt = Consumption::default();
        let plan = VisualPlan {
            permits: vec![binding.permit(&1).unwrap().tracked(&receipt)],
            segments: Vec::new(),
            text: Vec::new(),
        };
        use continuum_sage::component::Urgency;
        assert_eq!(plan.service_need(Urgency::Want), Urgency::Urgent);
        assert_eq!(plan.service_need(Urgency::Content), Urgency::Content);
        assert_eq!(plan.service_need(Urgency::Urgent), Urgency::Urgent);
        assert_eq!(plan.validate(), Ok(()));
        binding.replace(2);
        assert_eq!(plan.validate(), Err(MediaError::DeliveryRetired));
        assert!(!receipt.observed());
    }

    #[test]
    fn an_attachment_without_a_publication_keeps_its_priority() {
        use continuum_sage::component::Urgency;
        let plan = VisualPlan { permits: Vec::new(), segments: Vec::new(), text: Vec::new() };
        assert_eq!(plan.service_need(Urgency::Want), Urgency::Want);
    }

    #[test]
    fn mixed_rows_do_not_shift_labels_after_a_frame() {
        let segments = vec![
            Segment {
                span: span(0, 0..2, None, 0..2),
                text: 0..2,
            },
            Segment {
                span: span(1, 2..170, Some(0..168), 2..16),
                text: 2..2,
            },
            Segment {
                span: span(2, 170..173, None, 16..19),
                text: 2..5,
            },
        ];
        let mut cursor = VisualCursor {
            plan: VisualPlan {
                permits: Vec::new(),
                segments,
                text: vec![50, 51, 60, 61, 62],
            },
            start: Pos::at(40),
            next: 0,
        };
        use continuum_frame_block::delivery::{Binding, Consumption};
        let binding = Binding::new(1);
        let receipt = Consumption::default();
        cursor.plan.permits.push(binding.permit(&1).unwrap().tracked(&receipt));
        let first = span(0, 0..2, None, 40..42);
        let frame = span(1, 2..170, Some(0..168), 42..56);
        let last = span(2, 170..173, None, 56..59);
        assert!(cursor.accept(&frame, false).is_err());
        assert_eq!(cursor.accept(&first, false).unwrap(), &[50, 51]);
        assert!(cursor.accept(&first, false).is_err());
        assert_eq!(cursor.accept(&frame, true), Err(MediaError::SpanMismatch));
        assert!(cursor.consumed().is_err());
        assert!(!receipt.observed());
        let mut stale = frame.clone(); // cold: a test alters its own copy
        stale.positions.end = Pos::at(210);
        assert_eq!(
            cursor.accept(&stale, false),
            Err(MediaError::InvalidPositions)
        );
        assert!(cursor.accept(&frame, false).unwrap().is_empty());
        assert!(cursor.accept(&last, false).is_err());
        assert_eq!(cursor.accept(&last, true).unwrap(), &[60, 61, 62]);
        assert!(!receipt.observed());
        cursor.consumed().unwrap();
        assert!(receipt.observed());
        assert!(cursor.accept(&last, true).is_err());
    }

    #[test]
    fn decoded_images_use_real_rows_but_never_share_by_shape() {
        let plan = VisualPlan {
            permits: Vec::new(),
            segments: vec![
                Segment {
                    span: span(0, 0..2, None, 0..2),
                    text: 0..2,
                },
                Segment {
                    span: span(1, 2..170, Some(0..168), 2..16),
                    text: 2..2,
                },
                Segment {
                    span: span(2, 170..173, None, 16..19),
                    text: 2..5,
                },
            ],
            text: vec![50, 51, 60, 61, 62],
        };
        let images = plan.images().unwrap();
        assert_eq!(
            images.before_token(5),
            Some(Boundary {
                text: 5,
                rows: 173,
                positions: 19
            })
        );
        assert_eq!(
            images.shared(&plan.images().unwrap(), 5),
            Some(Boundary {
                text: 2,
                rows: 2,
                positions: 2
            })
        );
    }
}

// Reuse the prompt block's placement contract. The caller waits for this tier
// to change rather than regenerating the same observation on a transient retry.
fn projection_refusal(refused: continuum_blocks::RegionRefusal) -> crate::ai::inference_error::InferenceError {
    let place = continuum_context::block::PlaceRefused::Region(std::sync::Arc::new(refused));
    crate::inference::backends::llamacpp::place_refused(&place)
}

#[test]
fn projection_keeps_the_refused_tier_through_the_reply() {
    use crate::ai::inference_error::{InferenceError, TierKind};
    use continuum_blocks::RegionRefusal;
    let refused = RegionRefusal::NoRoom { bytes: 3_440_640, tier: TierKind::Vram };
    let event = super::TokenEvent::Error(projection_refusal(refused));
    assert!(matches!(event, super::TokenEvent::Error(InferenceError::NoPlace {
        bytes: 3_440_640, tier: TierKind::Vram, consumer: continuum_kernel::resources::topology::BLOCKS_CONSUMER_ID,
    })));
    assert!(matches!(projection_refusal(RegionRefusal::Empty), InferenceError::Transient(_)));
}
