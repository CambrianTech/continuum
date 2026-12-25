//! An image may cost several lane visits. Keep the physical cursor in the
//! walk. Advance logical positions and publish history only on its last visit.
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Slice {
    /// Row in the device allocation, shared across readers.
    pub source: Range<i32>,
    /// Row in the current image for mtmd's positional axes.
    pub local: Range<usize>,
    /// A batch-local output index. Only the final row of a terminal image
    /// may request logits. Text wrappers supply their own logits.
    pub logits: Option<i32>,
    pub complete: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Output {
    Last,
    None,
}

impl Slice {
    /// Physical rows charged this visit, relative to the request. The source
    /// allocation omits text, so a device range cannot substitute for this.
    pub fn physical(&self, span: &Range<u32>) -> Option<Range<u32>> {
        let first = span.start.checked_add(self.local.start.try_into().ok()?)?;
        let end = span.start.checked_add(self.local.end.try_into().ok()?)?;
        (first < end && end <= span.end && self.complete == (end == span.end)).then_some(first..end)
    }

    pub fn next(image: Range<u32>, consumed: u32, budget: u32, output: Output) -> Option<Self> {
        let total = image.end.checked_sub(image.start)?;
        let available = total.checked_sub(consumed)?;
        let count = available.min(budget);
        if count == 0 || image.end > i32::MAX as u32 {
            return None;
        }
        let end = consumed + count;
        let complete = end == total;
        let start = image.start + consumed;
        Some(Self {
            source: i32::try_from(start).ok()?..i32::try_from(start + count).ok()?,
            local: usize::try_from(consumed).ok()?..usize::try_from(end).ok()?,
            logits: if complete && matches!(output, Output::Last) {
                Some(i32::try_from(count - 1).ok()?)
            } else {
                None
            },
            complete,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_image_can_yield_and_only_its_last_step_asks_for_logits() {
        for budget in [1, 2, 3, 7, 8, 9, u32::MAX] {
            let mut at = 0;
            let mut outputs = Vec::new();
            while at < 8 {
                let part = Slice::next(21..29, at, budget, Output::Last).expect("valid subrange");
                assert_eq!(part.local.start, at as usize);
                assert_eq!(part.source.len(), part.local.len());
                assert_eq!(part.source.start as usize, 21 + part.local.start);
                assert_eq!(part.complete, part.local.end == 8);
                if let Some(i) = part.logits {
                    assert!(part.complete);
                    outputs.push(part.source.start + i);
                }
                let wrapped = Slice::next(21..29, at, budget, Output::None).expect("wrapped image");
                assert_eq!(wrapped.logits, None);
                at = part.local.end as u32;
            }
            assert_eq!(outputs, [28]);
        }
    }

    #[test]
    fn a_changed_grant_charges_each_row_once_even_on_the_final_visit() {
        let mut consumed = 0;
        let mut landed = Vec::new();
        for (grant, expected) in [(3, 42..45), (1, 45..46), (18, 46..50)] {
            let slice = Slice::next(21..29, consumed, grant, Output::Last).unwrap();
            let visit = slice.physical(&(42..50)).unwrap();
            assert_eq!(visit, expected);
            assert_eq!(slice.logits, (visit.end == 50).then_some(3));
            landed.extend(visit);
            consumed = slice.local.end as u32;
        }
        assert_eq!(landed, (42..50).collect::<Vec<_>>());
        let last = Slice::next(21..29, 4, 4, Output::Last).unwrap();
        assert!(last.physical(&(42..51)).is_none());
        assert!(last.physical(&(42..49)).is_none());
        assert!(last.physical(&(u32::MAX - 2..u32::MAX)).is_none());
    }

    #[test]
    fn invalid_spans_or_empty_service_never_advance() {
        for (image, at, budget) in [
            (0..0, 0, 1),
            (0..2, 2, 1),
            (0..2, 3, 1),
            (2..4, 0, 0),
            (0..u32::MAX, 0, 1),
        ] {
            assert!(Slice::next(image, at, budget, Output::Last).is_none());
        }
    }
}
