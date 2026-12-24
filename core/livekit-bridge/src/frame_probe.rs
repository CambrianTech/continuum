//! NATIVE-FRAME-TRANSPORT.md, probes 1 and 2: which buffer a subscribed video track hands the bridge, and what each
//! stage of today's sampled path costs. Counters only; one report line per window, nothing per frame.
//!
//! One owner: every update and the window's hand-off happen under one lock, so a report is exactly the frames it
//! counts. The line is written after the lock is released. Stage times are elapsed wall time, not CPU time.

use livekit::webrtc::video_frame::VideoBufferType;
use parking_lot::Mutex;
use std::time::Duration;
use tracing::info;

/// Sampled frames per report line. The track is sampled once a second, so this is the report period in seconds.
const WINDOW: u64 = 30;

/// What one sampled frame cost before it left the bridge.
#[derive(Clone, Copy)]
pub struct Sampled {
    pub width: u32,
    pub height: u32,
    pub to_i420: Duration,
    pub plane_copy: Duration,
    pub convert: Duration,
    pub encode: Duration,
    pub plane_bytes: u64,
    pub jpeg_bytes: u64,
}

/// One window of one track: totals, never means, so nothing is lost before the report divides.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Window {
    pub native: u64,
    pub i420: u64,
    pub nv12: u64,
    pub other: u64,
    pub sampled: u64,
    pub pixels: u64,
    pub to_i420_us: u64,
    pub plane_copy_us: u64,
    pub convert_us: u64,
    pub encode_us: u64,
    pub plane_bytes: u64,
    pub jpeg_bytes: u64,
}

impl Window {
    fn arrived(&mut self, kind: VideoBufferType) {
        match kind {
            VideoBufferType::Native => self.native += 1,
            VideoBufferType::I420 => self.i420 += 1,
            VideoBufferType::NV12 => self.nv12 += 1,
            _ => self.other += 1,
        }
    }

    /// Adds one sampled frame. Returns the finished window, leaving an empty one, when this frame fills it.
    fn sampled(&mut self, cost: Sampled) -> Option<Window> {
        self.sampled += 1;
        self.pixels += u64::from(cost.width) * u64::from(cost.height);
        self.to_i420_us += cost.to_i420.as_micros() as u64;
        self.plane_copy_us += cost.plane_copy.as_micros() as u64;
        self.convert_us += cost.convert.as_micros() as u64;
        self.encode_us += cost.encode.as_micros() as u64;
        self.plane_bytes += cost.plane_bytes;
        self.jpeg_bytes += cost.jpeg_bytes;
        (self.sampled == WINDOW).then(|| std::mem::take(self))
    }
}

/// One track's probe, shared by the stream loop and the blocking conversions it spawns.
#[derive(Default)]
pub struct FrameProbe(Mutex<Window>);

impl FrameProbe {
    /// Every frame the track delivers, sampled or not: the buffer the SDK handed us.
    pub fn arrived(&self, kind: VideoBufferType) {
        self.0.lock().arrived(kind);
    }

    /// One sampled frame's stage costs; writes the window's line when this frame completes it.
    pub fn sampled(&self, channel: u16, cost: Sampled) {
        let done = self.0.lock().sampled(cost);
        let Some(w) = done else { return };
        info!(
            channel,
            frames = w.sampled,
            native = w.native,
            i420 = w.i420,
            nv12 = w.nv12,
            other = w.other,
            mean_pixels = w.pixels / w.sampled,
            to_i420_us = w.to_i420_us / w.sampled,
            plane_copy_us = w.plane_copy_us / w.sampled,
            convert_us = w.convert_us / w.sampled,
            encode_us = w.encode_us / w.sampled,
            plane_bytes = w.plane_bytes / w.sampled,
            jpeg_bytes = w.jpeg_bytes / w.sampled,
            "video frame probe: buffer kinds arrived, mean elapsed stage time per sampled frame"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn frame(width: u32, height: u32, bytes: u64) -> Sampled {
        Sampled {
            width,
            height,
            to_i420: Duration::from_micros(10),
            plane_copy: Duration::from_micros(20),
            convert: Duration::from_micros(30),
            encode: Duration::from_micros(40),
            plane_bytes: bytes,
            jpeg_bytes: bytes / 10,
        }
    }

    // what this catches: the review of #6551 d74823e9c7. Two conversions finishing together both saw a full window
    // and one divided by zero; here every frame lands in exactly one window of exactly WINDOW frames.
    #[test]
    fn concurrent_completions_each_land_in_exactly_one_full_window() {
        let probe = Arc::new(FrameProbe::default());
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let probe = probe.clone();
                std::thread::spawn(move || {
                    let mut finished = Vec::new();
                    for _ in 0..WINDOW * 25 {
                        finished.extend(probe.0.lock().sampled(frame(4, 2, 100)));
                    }
                    finished
                })
            })
            .collect();
        let mut finished = Vec::new();
        for thread in threads {
            finished.extend(thread.join().expect("probe thread"));
        }
        assert_eq!(finished.len() as u64, 8 * 25);
        for window in &finished {
            assert_eq!(window.sampled, WINDOW);
            assert_eq!(window.plane_bytes, WINDOW * 100);
            assert_eq!(window.pixels, WINDOW * 8);
        }
        assert_eq!(*probe.0.lock(), Window::default());
    }

    // what this catches: a window boundary that drops or double counts the 30th or 31st frame, with mixed frame
    // sizes: bytes and pixels in equal bytes and pixels out.
    #[test]
    fn the_boundary_conserves_bytes_and_pixels_across_mixed_sizes() {
        let mut window = Window::default();
        let mut reported = Window::default();
        let (mut bytes_in, mut pixels_in) = (0, 0);
        for n in 0..WINDOW + 1 {
            let (width, height) = if n % 2 == 0 { (640, 360) } else { (1280, 720) };
            let bytes = u64::from(width * height) * 3 / 2;
            bytes_in += bytes;
            pixels_in += u64::from(width) * u64::from(height);
            if let Some(done) = window.sampled(frame(width, height, bytes)) {
                assert_eq!(n, WINDOW - 1);
                reported = done;
            }
        }
        assert_eq!(reported.sampled, WINDOW);
        assert_eq!(window.sampled, 1);
        assert_eq!(reported.plane_bytes + window.plane_bytes, bytes_in);
        assert_eq!(reported.pixels + window.pixels, pixels_in);
    }
}
