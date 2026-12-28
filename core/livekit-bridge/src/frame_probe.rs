//! Track-local counters. Sampling happens before any plane materialization.
use livekit::webrtc::video_frame::VideoBufferType;
use std::time::Duration;
#[derive(Default, Debug)]
pub(crate) struct FrameProbe {
    native: u64,
    i420: u64,
    nv12: u64,
    other: u64,
    sent: u64,
    held: u64,
    copy_us: u128,
    native_read_us: u128,
}
impl FrameProbe {
    pub fn arrived(&mut self, kind: VideoBufferType) {
        match kind {
            VideoBufferType::Native => self.native += 1,
            VideoBufferType::I420 => self.i420 += 1,
            VideoBufferType::NV12 => self.nv12 += 1,
            _ => self.other += 1,
        }
    }
    pub fn sampled(&mut self, channel: u16, sent: bool, copy: Duration, read: Duration) {
        if sent {
            self.sent += 1;
            self.copy_us += copy.as_micros()
        } else {
            self.held += 1
        }
        self.native_read_us += read.as_micros();
        if self.sent + self.held == 30 {
            tracing::info!(channel, window=?self,"camera samples");
            *self = Self::default();
        }
    }
}
