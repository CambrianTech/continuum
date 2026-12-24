//! NATIVE-FRAME-TRANSPORT.md, probes 1 and 2: which buffer a subscribed video track hands the bridge, and what each
//! stage of today's sampled path costs. Counters only; one report line per window, nothing per frame.

use livekit::webrtc::video_frame::VideoBufferType;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;
use tracing::info;

/// Sampled frames per report line. The track is sampled once a second, so this is the report period in seconds.
const WINDOW: u64 = 30;

/// One track's counters. Shared by the stream loop and the blocking conversion it spawns.
#[derive(Default)]
pub struct FrameProbe {
    native: AtomicU64,
    i420: AtomicU64,
    nv12: AtomicU64,
    other: AtomicU64,
    sampled: AtomicU64,
    to_i420_us: AtomicU64,
    plane_copy_us: AtomicU64,
    convert_us: AtomicU64,
    encode_us: AtomicU64,
    plane_bytes: AtomicU64,
    jpeg_bytes: AtomicU64,
}

/// What one sampled frame cost before it left the bridge.
pub struct Sampled {
    pub to_i420: Duration,
    pub plane_copy: Duration,
    pub convert: Duration,
    pub encode: Duration,
    pub plane_bytes: usize,
    pub jpeg_bytes: usize,
}

impl FrameProbe {
    /// Every frame the track delivers, sampled or not: the buffer the SDK handed us.
    pub fn arrived(&self, kind: VideoBufferType) {
        let counter = match kind {
            VideoBufferType::Native => &self.native,
            VideoBufferType::I420 => &self.i420,
            VideoBufferType::NV12 => &self.nv12,
            _ => &self.other,
        };
        counter.fetch_add(1, Relaxed);
    }

    /// One sampled frame's stage costs; reports and clears the window when it fills.
    pub fn sampled(&self, channel: u16, width: u32, height: u32, cost: Sampled) {
        self.to_i420_us.fetch_add(cost.to_i420.as_micros() as u64, Relaxed);
        self.plane_copy_us.fetch_add(cost.plane_copy.as_micros() as u64, Relaxed);
        self.convert_us.fetch_add(cost.convert.as_micros() as u64, Relaxed);
        self.encode_us.fetch_add(cost.encode.as_micros() as u64, Relaxed);
        self.plane_bytes.fetch_add(cost.plane_bytes as u64, Relaxed);
        self.jpeg_bytes.fetch_add(cost.jpeg_bytes as u64, Relaxed);
        if self.sampled.fetch_add(1, Relaxed) + 1 < WINDOW {
            return;
        }
        let frames = self.sampled.swap(0, Relaxed);
        info!(
            channel,
            width,
            height,
            frames,
            native = self.native.swap(0, Relaxed),
            i420 = self.i420.swap(0, Relaxed),
            nv12 = self.nv12.swap(0, Relaxed),
            other = self.other.swap(0, Relaxed),
            to_i420_us = self.to_i420_us.swap(0, Relaxed) / frames,
            plane_copy_us = self.plane_copy_us.swap(0, Relaxed) / frames,
            convert_us = self.convert_us.swap(0, Relaxed) / frames,
            encode_us = self.encode_us.swap(0, Relaxed) / frames,
            plane_bytes = self.plane_bytes.swap(0, Relaxed) / frames,
            jpeg_bytes = self.jpeg_bytes.swap(0, Relaxed) / frames,
            "video frame probe: buffer kinds arrived, mean stage cost per sampled frame"
        );
    }
}
