//! What one decoded frame looks like, and the room it needs in a camera's block.
use continuum_bridge_protocol::FrameLayout;
use continuum_frame::{Pixels, Rotation};
use continuum_frame_block::{slot_bytes, Shot};
use std::{io, num::NonZeroU32};

/// How far a publisher's word on its own size is taken: LiveKit's smallest simulcast layer is a quarter of each edge
/// (livekit 0.7 `options.rs`), so a frame that arrived may be a sixteenth of the picture its sender can go back to. A
/// size past that is not one this track was seen to scale from, and is no reason to reserve memory.
const LOWERED: u64 = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub size: (NonZeroU32, NonZeroU32),
    pub rotation: Rotation,
    pub pixels: Pixels,
    pub strides: [u32; 3],
}

impl Layout {
    pub fn of(shot: &Shot<'_>) -> Self {
        let mut strides = [0; 3];
        for (stride, plane) in strides.iter_mut().zip(shot.planes) {
            *stride = plane.stride;
        }
        Self { size: shot.size, rotation: shot.rotation, pixels: shot.pixels, strides }
    }

    pub fn told(&self) -> FrameLayout {
        FrameLayout { width: self.size.0.get(), height: self.size.1.get(), strides: self.strides }
    }

    /// The bytes this frame takes in a slot.
    pub fn slot(&self) -> io::Result<u64> {
        slot_bytes(self.pixels, self.size, &self.strides[..self.pixels.planes()])
            .ok_or_else(|| io::Error::other("camera layout overflow"))
    }

    /// A slot for this frame, and for the publisher's full size when it can still raise to it.
    pub fn slot_for(&self, offered: (u32, u32)) -> io::Result<u64> {
        let full = self.offered(offered).and_then(|size| {
            let mut strides = [0; 3];
            for (plane, stride) in strides.iter_mut().enumerate().take(self.pixels.planes()) {
                let row = |(w, h): (NonZeroU32, NonZeroU32)| Some(self.pixels.plane_shape(plane, (w.get(), h.get()))?.row_bytes);
                // the decoder pads a longer row as it pads this one
                let pad = u64::from(self.strides[plane]).checked_sub(row(self.size)?)?;
                *stride = u32::try_from(row(size)? + pad).ok()?;
            }
            slot_bytes(self.pixels, size, &strides[..self.pixels.planes()])
        });
        let own = self.slot()?;
        Ok(full.map_or(own, |full| full.max(own))) // map_or: a publisher that states no larger size gives nothing to add
    }

    /// The publisher's full size, when it is larger than this frame and near enough to be the same track lowered.
    pub fn offered(&self, (width, height): (u32, u32)) -> Option<(NonZeroU32, NonZeroU32)> {
        let pixels = |w: u32, h: u32| u64::from(w) * u64::from(h);
        let (own, full) = (pixels(self.size.0.get(), self.size.1.get()), pixels(width, height));
        let near = full > own && full <= own.saturating_mul(LOWERED);
        near.then_some((NonZeroU32::new(width)?, NonZeroU32::new(height)?))
    }
}
