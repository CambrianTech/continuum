//! The size a camera's full pictures come at. A stream may open small and grow into the block it was given, or stay
//! small for its whole life; the block's opening carries only the first size (the 5090, 2026-12-29: eight cameras sent
//! at 464x370 opened at 232x184, and nothing said what followed).

use std::num::NonZeroU32;

/// Width and height of a picture as it is stored, before rotation.
type Size = (NonZeroU32, NonZeroU32);

/// The last size a camera's pictures came at; `None` before the first.
#[derive(Default)]
pub(super) struct Pictures(Option<Size>);

impl Pictures {
    /// A picture of `size` came. Said once for each change of size, the first included, never for each picture.
    pub(super) fn came(&mut self, call: uuid::Uuid, track_sid: &str, size: Size) {
        let Some(was) = self.changes_to(size) else { return };
        continuum_base::probe!(
            class = "live.camera.picture_size",
            call = %call,
            track_sid,
            width = u64::from(size.0.get()),
            height = u64::from(size.1.get()),
            was = ?was,
            "a camera's pictures come at this size from here on"
        );
    }

    /// What the size was, when `size` is another.
    fn changes_to(&mut self, size: Size) -> Option<Option<Size>> {
        let was = self.0.replace(size);
        (was != Some(size)).then_some(was)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a row for every picture, or a camera that grew or shrank with nothing said.
    #[test]
    fn a_size_is_said_when_it_changes_and_not_while_it_stays() {
        let size = |w: u32, h: u32| NonZeroU32::new(w).zip(NonZeroU32::new(h)).expect("test: a size");
        let (small, full) = (size(232, 184), size(464, 370));
        let mut pictures = Pictures::default();
        assert_eq!(pictures.changes_to(small), Some(None));
        assert_eq!(pictures.changes_to(small), None);
        assert_eq!(pictures.changes_to(full), Some(Some(small)));
        assert_eq!(pictures.changes_to(full), None);
        assert_eq!(pictures.changes_to(small), Some(Some(full)));
    }
}
