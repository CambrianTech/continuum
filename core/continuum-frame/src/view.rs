//! Which part of a surface a consumer is shown, and at what size. A descriptor and nothing else: it can outlive the
//! lease it was made from, and it names no device, no projector and no pixel.

use crate::{Region, SurfaceDesc};
use std::num::NonZeroU32;

/// One view of a frame. `size` is the input asked for, before a consumer's model applies its own fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameView {
    pub surface: SurfaceDesc,
    pub region: Region,
    pub size: (NonZeroU32, NonZeroU32),
}
