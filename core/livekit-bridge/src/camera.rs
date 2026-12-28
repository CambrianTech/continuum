//! One producer per subscribed camera. Open, frame headers and close share a
//! FIFO so that a resize cannot overtake the last header of an older binding.
mod cadence;
mod layout;
mod luma;
use crate::frame_probe::FrameProbe;
use continuum_blocks::{Instance, Reclaimed};
use continuum_bridge_protocol::{BlockCause, BlockOpening, BridgeEvent, MappedBlock, MediaKind};
use continuum_frame::{
    CaptureSeq, CaptureTime, Generation, Matrix, Pixels, Range, Rotation, Siting, SourceId, Stated,
    Yuv,
};
use continuum_frame_block::{header, NewBlock, Plane, Release, Shot, Skipped, Writer};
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
    path::Path,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::mpsc;
use tracing::warn;

use crate::publication::Outbound;
use layout::Layout;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Form {
    Full,
    Luma,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct MappingKey {
    channel: u16,
    generation: Generation,
    form: Form,
}

#[derive(Clone)]
pub(crate) struct Cameras {
    workers: Arc<Mutex<HashMap<u16, mpsc::UnboundedSender<Feedback>>>>,
    pending: Arc<Mutex<HashMap<MappingKey, tempfile::TempDir>>>,
    /// This bridge's own directory under the frames root, held by an OS lease for as long as it runs. Every
    /// name is made there, so the names of a bridge that died before the core answered are the next bridge's
    /// to remove, and a running bridge's are never another's.
    place: Arc<Instance>,
}
enum Feedback {
    Released(Release),
    Refused(Generation, Form),
}

impl Cameras {
    /// This run of the bridge joins `root` under a lease of its own, and removes what bridges that are gone
    /// left there: the names they announced and the core never answered (`pending` died with them).
    pub fn join(root: &Path) -> io::Result<(Self, Reclaimed)> {
        let (place, gone) = Instance::join(root, &uuid::Uuid::new_v4().simple().to_string())?;
        let cameras = Self {
            workers: Arc::default(),
            pending: Arc::default(),
            place: Arc::new(place),
        };
        Ok((cameras, gone))
    }

    fn dir(&self) -> &Path {
        self.place.dir()
    }

    // A track can disappear before core even sees Open. Keep the name alive
    // independently of its writer until that particular mapping is resolved.
    pub fn mapped(&self, form: Form, channel: u16, payload: &[u8]) {
        let answer = match header::parse_mapped(channel, payload) {
            Ok(answer) => answer,
            Err(e) => {
                warn!(channel, "invalid camera acknowledgement: {e}");
                return;
            }
        };
        let dir = self.pending.lock().remove(&MappingKey {
            channel,
            generation: answer.generation,
            form,
        });
        let Some(dir) = dir else { return };
        if !answer.mapped {
            warn!(
                channel,
                generation = answer.generation.0,
                "camera mapping refused"
            );
            if let Some(tx) = self.workers.lock().get(&channel) {
                let _ = tx.send(Feedback::Refused(answer.generation, form));
            }
        }
        if let Err(e) = dir.close() {
            warn!(channel, "retiring camera name: {e}")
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

struct Camera {
    channel: u16,
    track: Track,
    tx: crate::publication::Channel,
    routes: Cameras,
    demand: continuum_frame::LumaDemand,
    luma: Option<luma::Ring>,
    block: Option<(Layout, Writer)>,
    /// What the last frame written looked like, whether or not its block still stands.
    last: Option<Layout>,
    probe: FrameProbe,
}
impl Drop for Camera {
    fn drop(&mut self) {
        self.routes.workers.lock().remove(&self.channel);
        self.retire();
    }
}

impl Camera {
    fn feedback(&mut self, reply: Feedback) {
        let Some((_, w)) = &mut self.block else {
            return;
        };
        match reply {
            Feedback::Released(r) => {
                w.release(r);
            }
            Feedback::Refused(g, form) if g == w.generation() => match form {
                Form::Full => self.retire(),
                Form::Luma => self.luma = None,
            },
            Feedback::Refused(..) => {}
        }
    }
    fn retire(&mut self) {
        self.luma = None;
        if let Some((_, w)) = self.block.take() {
            tracing::info!(channel=self.channel,counts=?w.counts(),window=?self.probe,"camera block retired");
            drop(w);
        }
    }
    fn send(&self, item: Outbound) -> io::Result<()> {
        self.tx.send(item)
    }
    fn bind(&mut self, layout: Layout) -> io::Result<()> {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        let epoch = u32::try_from(now).map_err(io::Error::other)?;
        let last = LAST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(1).map(|v| v.max(epoch))
            })
            .map_err(|_| io::Error::other("camera generation exhausted"))?;
        let generation = (last + 1).max(epoch);
        // One head, one held by inference, one writable.
        let name = tempfile::tempdir_in(self.routes.dir())?;
        let w = Writer::create(NewBlock {
            path: name.path().join(generation.to_string()),
            source: SourceId(self.channel.into()),
            generation: Generation(generation),
            slots: 3,
            slot_len: layout.slot_for(self.track.offered)?,
        })?;
        let path = w
            .path()
            .to_str()
            .ok_or_else(|| io::Error::other("camera path is not UTF-8"))?
            .to_owned();
        let told = w.announced();
        let opened = BlockOpening {
            cause: match (&self.block, &self.last) {
                (Some(_), _) => BlockCause::Outgrown,
                (None, Some(_)) => BlockCause::Refused,
                (None, None) => BlockCause::First,
            },
            layout: layout.told(),
            was: self.last.map(|last| last.told()),
        };
        tracing::info!(channel = self.channel, generation, slot_len = told.slot_len, ?opened, "camera block opened");
        let open = BridgeEvent::MediaChannelOpened {
            channel: self.channel,
            kind: MediaKind::VideoBlock,
            call_id: self.track.call_id.clone(),
            speaker_id: self.track.speaker_id.clone(),
            speaker_name: self.track.speaker_name.clone(),
            track_sid: self.track.track_sid.clone(),
            block: Some(MappedBlock {
                path,
                len: told.len,
                slot_len: told.slot_len,
                slots: told.slots,
                generation,
                opened,
            }),
        };
        self.announce(Form::Full, w.generation(), name, open)?;
        self.retire();
        self.block = Some((layout, w));
        Ok(())
    }

    fn announce(
        &self,
        form: Form,
        generation: Generation,
        name: tempfile::TempDir,
        open: BridgeEvent,
    ) -> io::Result<()> {
        let control = Outbound::control(open)?;
        let key = MappingKey {
            channel: self.channel,
            generation,
            form,
        };
        self.routes.pending.lock().insert(key, name);
        if let Err(e) = self.send(control) {
            self.routes.pending.lock().remove(&key);
            return Err(e);
        }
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
            self.bind(layout)?;
            if sample.luma() {
                if let Err(e) = self.open_luma() {
                    if e.kind() == io::ErrorKind::BrokenPipe {
                        return Err(e);
                    }
                    warn!(channel = self.channel, "camera luma mapping: {e}");
                }
            }
        }
        self.last = Some(layout);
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
        let Some((prior, writer)) = &mut self.block else { return Ok(false) };
        if *prior == layout {
            return Ok(true);
        }
        if layout.slot()? > writer.announced().slot_len {
            return Ok(false);
        }
        if let Some(ring) = &mut self.luma {
            if !ring.lay_out(self.demand, layout)? {
                return Ok(false);
            }
        }
        tracing::info!(channel = self.channel, was = ?prior, now = ?layout, "camera layout changed, its block stands");
        *prior = layout;
        Ok(true)
    }

    fn write_full(&mut self, shot: &Shot<'_>, read: Duration) -> io::Result<bool> {
        let (_, writer) = self
            .block
            .as_mut()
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
        luma: None,
        block: None,
        last: None,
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
