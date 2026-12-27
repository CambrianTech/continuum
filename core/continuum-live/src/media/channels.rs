//! The channels of this node's activities: every voice and camera published here, whoever publishes it. One table of each
//! kind, for the producers that open rings and the minds that read them.

use std::sync::LazyLock;

use super::luma_ring::LumaRings;
use super::openings::Offered;
use super::voice_ring::VoiceRings;

#[derive(Default)]
pub struct Channels {
    pub voices: VoiceRings,
    pub cameras: LumaRings,
}

impl Channels {
    /// Every channel offered now.
    pub fn offered(&self) -> Vec<Offered> {
        let mut offered = self.voices.channels();
        offered.extend(self.cameras.channels());
        offered
    }
}

/// This node's.
pub fn node() -> &'static Channels {
    static NODE: LazyLock<Channels> = LazyLock::new(Channels::default);
    &NODE
}
