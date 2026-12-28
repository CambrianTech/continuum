//! A voice this process writes: its ring's file, claimed and offered under one publication for as long as this is held.

use std::num::{NonZeroU16, NonZeroU32};
use std::sync::atomic::{AtomicU32, Ordering};

use continuum_frame::{ClockMap, Generation, SourceId, VoiceGeometry};
use continuum_frame_block::voice::{VoiceNote, VoiceWriter};

use super::camera_files::Unmade;
use super::frame_block::{Node, Opening, Unheld};
use super::rings::{OpenedRing, Publication};
use super::voice_ring::VoiceRings;
use super::voice_ring_file::{make, Place, VoiceRingFile, Wanted};

/// Spans a second: 20 ms each, the frame a call's audio is cut in, so a voice and a call are cut alike.
pub(crate) const SPANS_A_SECOND: u8 = 50;
/// The spans a ring keeps: 2 s of speech, what a listener may fall behind before it is told that it missed some.
const KEPT: NonZeroU16 = NonZeroU16::MIN.saturating_add(99);

/// How a mono voice at `rate` samples a second is cut; `None` for a rate that cannot be.
pub(crate) fn cut(rate: u32) -> Option<VoiceGeometry> {
    let span = NonZeroU16::new(u16::try_from(rate / u32::from(SPANS_A_SECOND)).ok()?)?;
    Some(VoiceGeometry { rate: NonZeroU32::new(rate)?, channels: NonZeroU16::MIN, span, slots: KEPT })
}

/// Why a voice was not offered.
#[derive(Debug, thiserror::Error)]
pub enum Unoffered {
    #[error(transparent)]
    Unheld(#[from] Unheld),
    #[error(transparent)]
    Unmade(#[from] Unmade),
}

/// How many spans a voice ring of `a_second` spans a second keeps: as long as her own does.
pub(crate) fn kept(a_second: u32) -> Option<NonZeroU16> {
    u16::try_from(a_second * u32::from(KEPT.get()) / u32::from(SPANS_A_SECOND)).ok().and_then(NonZeroU16::new)
}

/// Where a voice is offered, and as what.
#[derive(Clone)]
pub(crate) struct Offers {
    pub of: Publication,
    pub rings: &'static VoiceRings,
    pub regions: Node,
    pub place: Place,
}

pub(crate) struct VoiceFile {
    of: Publication,
    opening: Opening,
    rings: &'static VoiceRings,
}

impl VoiceFile {
    /// Make the ring and offer it. What is written goes through the writer, and is told by [`Self::note`].
    pub(crate) fn open(offers: Offers, geometry: VoiceGeometry, clock: ClockMap) -> Result<(VoiceWriter, Self), Unoffered> {
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let Offers { of, rings, regions, place } = offers;
        let source = SourceId(OPENED.fetch_add(1, Ordering::Relaxed)); // names the opening's file only: a listener asks by publication
        let wanted = Wanted { source, generation: Generation(1), geometry };
        let regions = regions().map_err(Unheld::Node)?;
        // the name goes once the writer has the file mapped: readers and writer keep it without one
        let VoiceRingFile { reader, ring, names: _names } = make(place().map_err(Unmade::File)?, regions.as_ref(), wanted)?;
        let writer = VoiceWriter::fill(ring).map_err(Unheld::from)?;
        let opening = reader.opening();
        let file = Self { of: of.clone(), opening, rings };
        rings.open(of, OpenedRing { reader, per_second: SPANS_A_SECOND, opened_by: opening, clock });
        Ok((writer, file))
    }

    pub(crate) fn of(&self) -> &Publication {
        &self.of
    }

    pub(crate) fn opening(&self) -> Opening {
        self.opening
    }

    /// A span was written.
    pub(crate) fn note(&self, note: VoiceNote) {
        self.rings.note(&self.of, self.opening, note); // false once another replaced it here: nobody is left to tell
    }
}

impl Drop for VoiceFile {
    /// Its listeners are told; what one holds of it stays mapped until it lets go.
    fn drop(&mut self) {
        self.rings.close(&self.of, self.opening);
    }
}
