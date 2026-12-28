//! One producer per subscribed camera. It asks the core for its files, fills them, and makes none itself. Wants, frame
//! headers and close share a FIFO so that a resize cannot overtake the last header of an older binding.
mod cadence;
mod layout;
mod luma;
use crate::frame_probe::FrameProbe;
use continuum_bridge_protocol::{BlockAnswer, BlockCause, BlockOpening, BlockWant, BridgeEvent, LumaRing, MediaKind};
use continuum_frame::{
    CaptureSeq, CaptureTime, Generation, LumaGeometry, Matrix, Pixels, Range, Rotation, Siting, SourceId, Stated,
    Yuv,
};
use continuum_frame_block::luma::AnnouncedLuma;
use continuum_frame_block::{header, Announced, Plane, Release, Shot, Skipped, Writer};
use futures_util::StreamExt;
use livekit::{
    prelude::RemoteVideoTrack,
    webrtc::{
        video_frame::{VideoBuffer, VideoRotation},
        video_stream::native::NativeVideoStream,
    },
};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    io,
    num::NonZeroU32,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tracing::warn;

use crate::publication::Outbound;
use layout::Layout;
/// One head, one held by inference, one writable.
const SLOTS: u8 = 3;

/// The running cameras, by channel: where what the core says to one of them goes.
#[derive(Clone, Default)]
pub(crate) struct Cameras {
    workers: Arc<Mutex<HashMap<u16, mpsc::UnboundedSender<Feedback>>>>,
}
enum Feedback {
    Released(Release),
    Answered(BlockAnswer),
}

impl Cameras {
    pub fn answered(&self, channel: u16, payload: &[u8]) {
        match serde_json::from_slice(payload) {
            Ok(answer) => {
                if let Some(tx) = self.workers.lock().get(&channel) {
                    let _ = tx.send(Feedback::Answered(answer));
                }
            }
            Err(e) => warn!(channel, "invalid answer to a camera's want: {e}"),
        }
    }

    pub fn release(&self, channel: u16, payload: &[u8]) {
        match header::parse_release(channel, payload) {
            Ok(r) => {
                if let Some(tx) = self.workers.lock().get(&channel) {
                    let _ = tx.send(Feedback::Released(r));
                }
            }
            Err(e) => warn!(channel, "invalid camera release: {e}"),
        }
    }
}

pub(crate) struct Track {
    pub call_id: String,
    pub speaker_id: String,
    pub speaker_name: String,
    pub track_sid: String,
    /// The width and height its publisher says it captures at. A sender lowers and raises what it sends below this
    /// mid-call. Its word, not a fact: [`Layout::offered`] says how far it is taken.
    pub offered: (u32, u32),
}

/// What one sampled frame is written as: whole into the block, reduced into the luma ring, or both.
#[derive(Clone, Copy)]
enum Sample {
    Full,
    Luma,
    Both,
}
impl Sample {
    fn full(self) -> bool {
        matches!(self, Self::Full | Self::Both)
    }
    fn luma(self) -> bool {
        matches!(self, Self::Luma | Self::Both)
    }
}

/// One frame as its track delivered it: its place in the track's order, when it was captured (µs) and how it
/// is turned.
#[derive(Clone, Copy)]
struct Stamp {
    seq: CaptureSeq,
    at: i64,
    rotation: VideoRotation,
}

/// The files a camera fills, and what its last frame looked like.
struct Files {
    layout: Layout,
    writer: Writer,
    ring: luma::Ring,
}

/// What the camera asked the core for and has not been answered.
struct Asked {
    want: u32,
    layout: Layout,
    slot_len: u64,
    ring: LumaGeometry,
}

struct Camera {
    channel: u16,
    track: Track,
    tx: crate::publication::Channel,
    routes: Cameras,
    demand: continuum_frame::LumaDemand,
    files: Option<Files>,
    asked: Option<Asked>,
    /// How many wants it has made: the number of the last one.
    wants: u32,
    probe: FrameProbe,
}
impl Drop for Camera {
    fn drop(&mut self) {
        self.routes.workers.lock().remove(&self.channel);
    }
}

impl Camera {
    fn feedback(&mut self, reply: Feedback) {
        match reply {
            Feedback::Released(r) => {
                if let Some(files) = &mut self.files {
                    files.writer.release(r);
                }
            }
            // an answer is to the want it names: one to an earlier want is of files this camera no longer asks for
            Feedback::Answered(BlockAnswer::Granted { want, generation, frames, len, luma }) => {
                let Some(asked) = self.asked.take_if(|asked| asked.want == want) else { return };
                let generation = Generation(generation);
                match self.fill(&asked, generation, frames.into(), len, luma.into()) {
                    Ok(files) => self.files = Some(files),
                    Err(e) => warn!(channel = self.channel, generation = generation.0, "camera files not filled: {e}"),
                }
            }
            Feedback::Answered(BlockAnswer::Refused { want, short, why }) => {
                if self.asked.take_if(|asked| asked.want == want).is_some() {
                    warn!(channel = self.channel, want, ?short, "camera files refused: {why}");
                }
            }
        }
    }

    /// The files the core made for `asked`, mapped here to be written.
    fn fill(&self, asked: &Asked, generation: Generation, path: PathBuf, len: u64, luma: PathBuf) -> io::Result<Files> {
        let source = SourceId(self.channel.into());
        let writer = Writer::fill(Announced { path, len, slot_len: asked.slot_len, slots: SLOTS, source, generation })?;
        let ring = luma::Ring::fill(AnnouncedLuma { path: luma, source, generation, geometry: asked.ring }, self.demand, asked.layout)?;
        Ok(Files { layout: asked.layout, writer, ring })
    }

    fn send(&self, item: Outbound) -> io::Result<()> {
        self.tx.send(item)
    }

    /// Ask the core for files that take frames of `layout`. One want at a time.
    fn want(&mut self, layout: Layout) -> io::Result<()> {
        if self.asked.is_some() {
            return Ok(());
        }
        let slot_len = layout.slot_for(self.track.offered)?;
        let ring = luma::shape(self.demand, layout, self.track.offered)?;
        let cause = match (&self.files, self.wants) {
            (Some(_), _) => BlockCause::Outgrown,
            (None, 0) => BlockCause::First,
            (None, _) => BlockCause::Refused,
        };
        let want = self.wants.wrapping_add(1);
        self.send(Outbound::control(BridgeEvent::BlockWanted {
            channel: self.channel,
            call_id: self.track.call_id.clone(),
            speaker_id: self.track.speaker_id.clone(),
            speaker_name: self.track.speaker_name.clone(),
            track_sid: self.track.track_sid.clone(),
            block: BlockWant {
                want,
                slot_len,
                slots: SLOTS,
                ring: LumaRing {
                    width: ring.width.get(),
                    height: ring.height.get(),
                    slots: ring.slots.get(),
                    per_second: self.demand.per_second.get(),
                },
                opened: BlockOpening { cause, layout: layout.told(), was: self.files.as_ref().map(|files| files.layout.told()) },
            },
        })?)?;
        (self.asked, self.wants) = (Some(Asked { want, layout, slot_len, ring }), want);
        Ok(())
    }

    fn capture(&mut self, buffer: &dyn VideoBuffer, stamp: Stamp, sample: Sample) -> io::Result<()> {
        let Stamp { seq, at, rotation } = stamp;
        let captured_at = CaptureTime(at.try_into().map_err(io::Error::other)?);
        let dim = |v| NonZeroU32::new(v).ok_or_else(|| io::Error::other("empty camera frame"));
        let size = (dim(buffer.width())?, dim(buffer.height())?);
        let rotation = match rotation {
            VideoRotation::VideoRotation0 => Rotation::R0,
            VideoRotation::VideoRotation90 => Rotation::R90,
            VideoRotation::VideoRotation180 => Rotation::R180,
            VideoRotation::VideoRotation270 => Rotation::R270,
        };
        let colour = Yuv {
            matrix: Matrix::Bt601,
            range: Range::Limited,
            siting: Siting::Left,
            stated: Stated::CodecDefault,
        };

        let mut deliver = |size, pixels, planes: &[Plane<'_>], read| {
            self.publish(
                Shot {
                    seq,
                    captured_at,
                    size,
                    rotation,
                    pixels,
                    planes,
                },
                sample,
                read,
            )
        };
        if let Some(n) = buffer.as_nv12() {
            let (y, uv) = n.data();
            let (sy, suv) = n.strides();
            return deliver(
                size,
                Pixels::Nv12(colour),
                &[
                    Plane {
                        bytes: y,
                        stride: sy,
                    },
                    Plane {
                        bytes: uv,
                        stride: suv,
                    },
                ],
                Duration::ZERO,
            );
        }
        if let Some(i) = buffer.as_i420() {
            let (y, u, v) = i.data();
            let (sy, su, sv) = i.strides();
            return deliver(
                size,
                Pixels::I420(colour),
                &[
                    Plane {
                        bytes: y,
                        stride: sy,
                    },
                    Plane {
                        bytes: u,
                        stride: su,
                    },
                    Plane {
                        bytes: v,
                        stride: sv,
                    },
                ],
                Duration::ZERO,
            );
        }
        #[cfg(target_os = "macos")]
        if buffer.as_native().is_some() {
            let start = Instant::now();
            return crate::mac_planes::planes(buffer, |p| {
                let size = (dim(p.size.0)?, dim(p.size.1)?);
                let planes = [
                    Plane {
                        bytes: p.y,
                        stride: u32::try_from(p.y_stride).map_err(io::Error::other)?,
                    },
                    Plane {
                        bytes: p.cbcr,
                        stride: u32::try_from(p.cbcr_stride).map_err(io::Error::other)?,
                    },
                ];
                deliver(size, Pixels::Nv12(p.yuv), &planes, start.elapsed())
            })
            .map_err(io::Error::other)?;
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("camera layout {:?}", buffer.buffer_type()),
        ))
    }

    fn publish(&mut self, shot: Shot<'_>, sample: Sample, read: Duration) -> io::Result<()> {
        let layout = Layout::of(&shot);
        if !self.keeps(layout)? {
            // Nothing here takes this frame. The whole-frame samples ask, once a second, so a refusal is asked again
            // with a fresh frame and never at the rate of the small ones.
            if sample.full() {
                self.want(layout)?;
            }
            return Ok(());
        }
        let full_frame = sample.full() && self.write_full(&shot, read)?;
        if sample.luma() {
            self.reduce_into_ring(
                continuum_frame::LumaEntry {
                    seq: shot.seq,
                    captured_at: shot.captured_at,
                    full_frame,
                },
                |plan, slot| {
                    continuum_pass::luma::reduce(plan, shot.planes[0].bytes, slot.luma())
                        .map_err(io::Error::other)
                },
            )?;
        }
        Ok(())
    }

    /// Whether the block and ring that stand take a frame of `layout`, now laid out for it. Every header says its own
    /// frame's size, rotation, format and strides, so only a frame too large for them needs others: a sender that lowers
    /// its resolution mid-call keeps its camera, and whoever chose to look at it keeps the choice.
    fn keeps(&mut self, layout: Layout) -> io::Result<bool> {
        let Some(files) = &mut self.files else { return Ok(false) };
        if files.layout == layout {
            return Ok(true);
        }
        let fits = layout.slot()? <= files.writer.announced().slot_len && files.ring.lay_out(self.demand, layout)?;
        if fits {
            files.layout = layout;
        }
        Ok(fits)
    }

    fn write_full(&mut self, shot: &Shot<'_>, read: Duration) -> io::Result<bool> {
        let writer = self
            .files
            .as_mut()
            .map(|files| &mut files.writer)
            .ok_or_else(|| io::Error::other("camera unbound"))?;
        let start = Instant::now();
        let frame = writer.write(shot);
        let elapsed = start.elapsed();
        match frame {
            Ok(frame) => {
                let mut payload = Vec::new();
                header::encode_frame_into(&mut payload, &frame);
                self.send(Outbound::Payload(
                    MediaKind::VideoBlock,
                    self.channel,
                    payload,
                ))?;
                self.probe.sampled(self.channel, true, elapsed, read);
                Ok(true)
            }
            Err(Skipped::Held) => {
                self.probe.sampled(self.channel, false, elapsed, read);
                Ok(false)
            }
            Err(e) => Err(io::Error::other(e)),
        }
    }
}

/// Forward one subscribed camera until its track ends or its forwarder is stopped. `tx` is the channel its
/// frames are announced and closed on.
pub(crate) async fn forward(
    routes: Cameras,
    tx: crate::publication::Channel,
    video: RemoteVideoTrack,
    track: Track,
) {
    let channel = tx.id();
    let (release, mut released) = mpsc::unbounded_channel();
    match routes.workers.lock().entry(channel) {
        std::collections::hash_map::Entry::Vacant(v) => {
            v.insert(release);
        }
        _ => {
            warn!(channel, "camera channel already bound");
            return;
        }
    }
    let mut camera = Camera {
        channel,
        track,
        tx,
        routes,
        demand: continuum_frame::LumaDemand::default(),
        files: None,
        asked: None,
        wants: 0,
        probe: FrameProbe::default(),
    };
    let mut video = std::pin::pin!(NativeVideoStream::new(video.rtc_track()));
    let mut full = cadence::Cadence::new(Duration::from_secs(1));
    let mut peripheral = cadence::Cadence::new(Duration::from_secs(1) / u32::from(camera.demand.per_second.get()));
    let mut seq = 0;
    loop {
        tokio::select! {
            Some(reply)=released.recv()=>camera.feedback(reply),
            frame=video.next()=>{
                let Some(frame)=frame else{break};
                seq+=1;
                camera.probe.arrived(frame.buffer.buffer_type());
                let now = Instant::now();
                if !peripheral.due(now) {continue}
                let sample = if full.due(now) { Sample::Both } else { Sample::Luma };
                let stamp = Stamp { seq: CaptureSeq(seq), at: frame.timestamp_us, rotation: frame.rotation };
                if let Err(e)=camera.capture(frame.buffer.as_ref(), stamp, sample){
                    warn!(channel,"camera capture: {e}");
                    if e.kind()==io::ErrorKind::BrokenPipe {break}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
