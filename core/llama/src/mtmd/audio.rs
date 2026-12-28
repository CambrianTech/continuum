//! Sound through the engine's own multimodal models: speech out and sound in, each a typed handle on the fork's
//! pipeline. What a loaded projector can do with sound is read from it once, here.
mod hearing;
mod speech;
use super::MtmdContext;
use crate::sys;
pub use hearing::{AudioStream, Heard, HearingRefused, Pause, Rows as AudioRows};
pub use speech::{voice_name, Frame as SpeechFrame, Read as SpeechRead, Reading, Saying, Speaker, Speaking, Spoken, SpeechFormat, SpeechRefused, Voice};

/// How a projector takes sound in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hears {
    /// No audio encoder.
    Nothing,
    /// Whole clips only.
    Clips,
    /// Sound as it arrives, encoder state kept between pushes.
    Stream,
}

/// What the loaded projector does with sound, both ways.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sound {
    pub hears: Hears,
    pub speaks: Result<SpeechFormat, SpeechRefused>,
}

impl MtmdContext {
    /// Read once at load and published with the projector's other facts.
    pub fn sound(&self) -> Sound {
        let (clips, stream) = unsafe {
            (sys::mtmd_support_audio(self.ptr.as_ptr()), sys::mtmd_support_audio_stream(self.ptr.as_ptr()))
        };
        let hears = match (clips, stream) {
            (_, true) => Hears::Stream,
            (true, false) => Hears::Clips,
            (false, false) => Hears::Nothing,
        };
        Sound { hears, speaks: self.speech() }
    }
}
