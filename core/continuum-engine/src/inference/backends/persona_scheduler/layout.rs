//! Coordinate conversion at real text boundaries. Image patches have no token id.
//! The caller holds the projector revision with the model basis.
use std::ops::Range;

/// What an image takes of a sequence: rows in memory, and positions, which are fewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    pub rows: usize,
    pub positions: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Boundary {
    pub text: usize,
    pub rows: usize,
    pub positions: usize,
}
#[derive(Debug, PartialEq, Eq)]
struct Image<F> {
    at: usize,
    end: Boundary,
    // A decoded upload has geometry but no reusable surface identity.
    frame: Option<F>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Layout<F>(Vec<Image<F>>);
impl<F> Default for Layout<F> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
impl<F: PartialEq> Layout<F> {
    pub fn first(&self) -> Option<usize> {
        self.0.first().map(|image| image.at)
    }
    pub fn cut_before(&mut self, len: usize) {
        self.0
            .truncate(self.0.partition_point(|image| image.at < len));
    }
    /// Position immediately before the next text token, including every
    /// preceding image. Adjacent images can occupy the same text boundary.
    pub fn before_token(&self, text: usize) -> Option<Boundary> {
        let n = self.0.partition_point(|image| image.at <= text);
        self.after(n, text)
    }
    fn after(&self, n: usize, text: usize) -> Option<Boundary> {
        // Before the first image the boundary is the origin: no text and no rows precede it.
        let end = match n.checked_sub(1) {
            Some(last) => self.0[last].end,
            None => Default::default(),
        };
        let delta = text.checked_sub(end.text)?;
        Some(Boundary {
            text,
            rows: end.rows.checked_add(delta)?,
            positions: end.positions.checked_add(delta)?,
        })
    }
    pub fn append_image(&mut self, at: usize, takes: Extent, frame: Option<F>) -> Option<()> {
        let Extent { rows, positions } = takes;
        if rows == 0 || positions == 0 {
            return None;
        }
        let start = self.after(self.0.len(), at)?;
        let end = Boundary {
            text: at,
            rows: start.rows.checked_add(rows)?,
            positions: start.positions.checked_add(positions)?,
        };
        self.0.push(Image { at, end, frame });
        Some(())
    }
    /// Only text already known equal is passed in. Never reuse across a
    /// different crop, frame generation, ordering or projector geometry.
    pub fn shared(&self, other: &Self, equal_text: usize) -> Option<Boundary> {
        let same = self
            .0
            .iter()
            .zip(&other.0)
            .take_while(|(a, b)| a.at <= equal_text && a.frame.is_some() && a == b)
            .count();
        let mut text = equal_text;
        for image in [self.0.get(same), other.0.get(same)].into_iter().flatten() {
            text = text.min(image.at);
        }
        self.after(same, text)
    }
    /// A predictor range is contiguous only within one run of text.
    pub fn text_rows(&self, range: Range<usize>) -> Option<Range<usize>> {
        if range.is_empty() {
            return None;
        }
        let n = self.0.partition_point(|image| image.at <= range.start);
        if self.0.get(n).is_some_and(|image| image.at < range.end) {
            return None;
        }
        let first = self.after(n, range.start)?.rows;
        Some(first..first.checked_add(range.len())?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn layout(second: u8) -> Layout<u8> {
        let mut m = Layout::default();
        m.append_image(2, Extent { rows: 168, positions: 14 }, Some(1)).unwrap();
        m.append_image(2, Extent { rows: 24, positions: 6 }, Some(second)).unwrap();
        m
    }
    #[test]
    fn unchanged_text_changed_pixels() {
        let m = layout(2);
        assert_eq!(
            m.shared(&layout(3), 5),
            Some(Boundary {
                text: 2,
                rows: 170,
                positions: 16
            })
        );
        assert_eq!(
            m.shared(&Layout::default(), 5),
            Some(Boundary {
                text: 2,
                rows: 2,
                positions: 2
            })
        );
        assert_eq!(
            m.shared(&layout(2), 5),
            Some(Boundary {
                text: 5,
                rows: 197,
                positions: 25
            })
        );
        assert_eq!(
            m.before_token(2),
            Some(Boundary {
                text: 2,
                rows: 194,
                positions: 22
            })
        );
        assert_eq!(m.text_rows(0..2), Some(0..2));
        assert_eq!(m.text_rows(1..3), None);
        assert_eq!(m.text_rows(2..5), Some(194..197));
    }
    #[test]
    fn refusal_never_mutates_layout() {
        let mut m = layout(2);
        assert_eq!(m.append_image(1, Extent { rows: 2, positions: 2 }, Some(3)), None);
        assert_eq!(m.append_image(3, Extent { rows: usize::MAX, positions: 2 }, Some(3)), None);
        assert_eq!(m, layout(2));
    }
}
