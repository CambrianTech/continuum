use super::{sys, MediaError, PreparedVisual, VisualSpan};
use crate::Pos;

/// One native chunk mapping serves both
/// history planning and actual submission. No image token IDs are invented.
#[derive(Default)]
pub(super) struct Offset {
    rows: u32,
    images: u32,
    finish: Pos,
}
struct Extent {
    n: u32,
    advance: usize,
    image: bool,
}

impl Offset {
    pub(super) fn new(start: Pos, cost: super::FrameCost) -> Result<Self, MediaError> {
        Ok(Self {
            finish: start
                .advanced(cost.positions.get() as usize)
                .map_err(|_| MediaError::InvalidPositions)?,
            ..Self::default()
        })
    }
    fn check(&self, end: Pos, last: bool) -> Result<(), MediaError> {
        if end > self.finish || (end == self.finish) != last {
            Err(MediaError::InvalidPositions)
        } else {
            Ok(())
        }
    }
    fn span(&self, index: usize, past: Pos, extent: Extent) -> Result<VisualSpan, MediaError> {
        let Extent { n, advance, image } = extent;
        if n == 0 {
            return Err(MediaError::InvalidRows);
        }
        if advance == 0 || (!image && n as usize != advance) {
            return Err(MediaError::InvalidPositions);
        }
        let end = self.rows.checked_add(n).ok_or(MediaError::InvalidRows)?;
        let image_rows = if image {
            Some(self.images..self.images.checked_add(n).ok_or(MediaError::InvalidRows)?)
        } else {
            None
        };
        Ok(VisualSpan {
            chunk: index,
            frame: None,
            rows: self.rows..end,
            image_rows,
            positions: past..past
                .advanced(advance)
                .map_err(|_| MediaError::InvalidPositions)?,
        })
    }
    pub fn accept(&mut self, span: &VisualSpan) {
        self.rows = span.rows.end;
        if let Some(range) = &span.image_rows {
            self.images = range.end;
        }
    }
}
pub(super) struct Part<'a> {
    pub native: *const sys::mtmd_input_chunk,
    pub span: VisualSpan,
    pub tokens: Option<&'a [i32]>,
}
impl PreparedVisual {
    /// Hand the leading text to the scheduler's ordinary prefill. Only whole
    /// text chunks before the first frame can be detached. No KV is touched.
    /// Wrapper IDs remain in their native order.
    pub fn split_text_prefix(mut self) -> Result<(Vec<i32>, Self), MediaError> {
        let mut ids = Vec::new();
        let mut offset = Offset::new(Pos::ZERO, self.cost)?;
        let mut past = Pos::ZERO;
        while self.remaining() > 0 {
            let part = self.part(self.next, past, &offset, self.remaining() == 1)?;
            let Some(tokens) = part.tokens else { break };
            ids.extend_from_slice(tokens);
            offset.accept(&part.span);
            past = part.span.positions.end;
            self.next += 1;
        }
        self.cost = super::FrameCost::from_counts(
            self.cost.image_rows.get() as usize,
            (self.cost.total_rows.get() as usize)
                .checked_sub(ids.len())
                .ok_or(MediaError::InvalidRows)?,
            i32::try_from(
                (self.cost.positions.get() as usize)
                    .checked_sub(ids.len())
                    .ok_or(MediaError::InvalidPositions)?,
            )
            .map_err(|_| MediaError::InvalidPositions)?,
        )?;
        Ok((ids, self))
    }
    /// Visit text, including model wrapper tokens, and image intervals in
    /// evaluation order. Token slices borrow the native list only during
    /// this visit. Commit history only after successful evaluation.
    pub fn visit_spans(
        &self,
        mut past: Pos,
        mut visit: impl FnMut(VisualSpan, Option<&[i32]>),
    ) -> Result<(), MediaError> {
        let mut offset = Offset::new(past, self.cost)?;
        let count = self.remaining();
        for i in 0..count {
            let part = self.part(self.next + i, past, &offset, i + 1 == count)?;
            offset.accept(&part.span);
            past = part.span.positions.end;
            visit(part.span, part.tokens);
        }
        if count == 0 {
            return Err(MediaError::InvalidPositions);
        }
        Ok(())
    }
    pub(super) fn part(
        &self,
        index: usize,
        past: Pos,
        offset: &Offset,
        last: bool,
    ) -> Result<Part<'_>, MediaError> {
        // SAFETY: the list owns all chunks and their immutable token vectors.
        let native = unsafe { sys::mtmd_input_chunks_get(self.chunks.0.as_ptr(), index) };
        if native.is_null() {
            return Err(MediaError::MissingChunk);
        }
        let (kind, n, advance) = unsafe {
            (
                sys::mtmd_input_chunk_get_type(native),
                sys::mtmd_input_chunk_get_n_tokens(native),
                sys::mtmd_input_chunk_get_n_pos(native),
            )
        };
        let image = match kind {
            sys::mtmd_input_chunk_type_MTMD_INPUT_CHUNK_TYPE_IMAGE => true,
            sys::mtmd_input_chunk_type_MTMD_INPUT_CHUNK_TYPE_TEXT => false,
            _ => return Err(MediaError::InvalidImage),
        };
        let mut span = offset.span(
            index,
            past,
            Extent {
                n: u32::try_from(n).map_err(|_| MediaError::InvalidRows)?,
                advance: usize::try_from(advance).map_err(|_| MediaError::InvalidPositions)?,
                image,
            },
        )?;
        offset.check(span.positions.end, last)?;
        let images = span.image_rows.as_ref().map_or(offset.images, |r| r.end);
        let total = self.cost.total_rows.get();
        let expected = self.cost.image_rows.get();
        if span.rows.end > total
            || images > expected
            || (last && (span.rows.end != total || images != expected))
        {
            return Err(MediaError::InvalidRows);
        }
        let tokens = if image {
            if !self.writers.is_empty() {
                span.frame = Some(
                    self.writers
                        .get(index)
                        .and_then(Option::as_ref)
                        .ok_or(MediaError::MissingChunk)?
                        .view,
                );
            }
            None
        } else {
            let mut len = 0;
            let ptr = unsafe { sys::mtmd_input_chunk_get_tokens_text(native, &mut len) };
            if ptr.is_null() || len != n || len > isize::MAX as usize / std::mem::size_of::<i32>() {
                return Err(MediaError::InvalidRows);
            }
            // SAFETY: this immutable native vector remains valid for the
            // borrow of self. The row count was checked before slicing.
            Some(unsafe { std::slice::from_raw_parts(ptr, len) })
        };
        Ok(Part {
            native,
            span,
            tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_last_chunk_may_reach_the_declared_end() {
        let offset = Offset {
            finish: Pos::at(9),
            ..Default::default()
        };
        assert!(offset.check(Pos::at(9), true).is_ok());
        assert!(offset.check(Pos::at(8), false).is_ok());
        for (end, last) in [(9, false), (10, false), (10, true), (8, true)] {
            assert_eq!(
                offset.check(Pos::at(end), last),
                Err(MediaError::InvalidPositions)
            );
        }
    }
    #[test]
    fn wrappers_and_two_frames_keep_three_distinct_coordinates() {
        let mut offset = Offset::default();
        let mut pos = Pos::at(70);
        for (i, (n, advance, image)) in [
            (3, 3, false),
            (168, 14, true),
            (2, 2, false),
            (84, 7, true),
            (5, 5, false),
        ]
        .into_iter()
        .enumerate()
        {
            let span = offset
                .span(i, pos, Extent { n, advance, image })
                .expect("valid fixture span");
            if i == 3 {
                assert_eq!(span.rows, 173..257);
                assert_eq!(span.image_rows, Some(168..252));
                assert_eq!(span.positions, Pos::at(89)..Pos::at(96));
            }
            pos = span.positions.end;
            offset.accept(&span);
        }
        assert_eq!((offset.rows, offset.images, pos.get()), (262, 252, 101));
    }
    #[test]
    fn invalid_advances_and_overflow_leave_offset_untouched() {
        let offset = Offset {
            rows: u32::MAX - 1,
            images: 1,
            finish: Pos::at(5),
        };
        assert_eq!(
            offset.span(
                0,
                Pos::ZERO,
                Extent {
                    n: 2,
                    advance: 1,
                    image: true
                }
            ),
            Err(MediaError::InvalidRows)
        );
        assert_eq!(
            offset.span(
                0,
                Pos::ZERO,
                Extent {
                    n: 1,
                    advance: 2,
                    image: false
                }
            ),
            Err(MediaError::InvalidPositions)
        );
        assert_eq!(
            offset.span(
                0,
                Pos::ZERO,
                Extent {
                    n: 0,
                    advance: 1,
                    image: true
                }
            ),
            Err(MediaError::InvalidRows)
        );
        assert_eq!(
            offset.span(
                0,
                Pos::try_from(i32::MAX as usize).expect("maximum position"),
                Extent {
                    n: 1,
                    advance: 1,
                    image: true
                }
            ),
            Err(MediaError::InvalidPositions)
        );
    }
}
