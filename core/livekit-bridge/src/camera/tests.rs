use super::*;
use continuum_bridge_protocol::Short;
use continuum_frame::{ArrivalTime, LumaEntry};
use continuum_frame_block::luma::{LumaNote, LumaReader};
use continuum_frame_block::{Lease, NewBlock, Reader};
use continuum_host::mapped_region::MappedRegion;
use livekit::webrtc::video_frame::{I420Buffer, NV12Buffer};

type Checked = Result<(), Box<dyn std::error::Error>>;

/// What the core made of one message.
enum Heard {
    Wanted(BlockWant),
    Frame(Lease),
    Note(LumaNote),
    Closed,
}

/// The core's half: it makes the files a camera wants, reads what is written in them, and gives frames back.
struct Core {
    dir: tempfile::TempDir,
    room: bool,
    generation: u32,
    routes: Cameras,
    files: Vec<(Reader, LumaReader)>,
}

impl Core {
    fn new(routes: &Cameras) -> io::Result<Self> {
        Ok(Self { dir: tempfile::tempdir()?, room: true, generation: 40, routes: routes.clone(), files: Vec::new() })
    }

    fn answer(&mut self, want: &BlockWant) -> Result<BlockAnswer, Box<dyn std::error::Error>> {
        if !self.room {
            return Ok(BlockAnswer::Refused { want: want.want, short: Some(Short::Drive { bytes: want.slot_len }) });
        }
        self.generation += 1;
        let (source, generation) = (SourceId(7), Generation(self.generation));
        let new = NewBlock { path: self.dir.path().join(format!("{}.frames", self.generation)), source, generation, slot_len: want.slot_len, slots: want.slots };
        let len = new.len()?;
        let block = Announced { path: new.path, len: len as u64, slot_len: want.slot_len, slots: want.slots, source, generation };
        let side = |n| std::num::NonZeroU16::new(n).ok_or("a size");
        let geometry = LumaGeometry { width: side(want.ring.width)?, height: side(want.ring.height)?, slots: side(want.ring.slots)? };
        let ring = AnnouncedLuma { path: self.dir.path().join(format!("{}.luma", self.generation)), source, generation, geometry };
        let routes = self.routes.clone();
        let reader = Reader::over(MappedRegion::create_new(&block.path, len)?, &block, move |release| {
            let mut payload = vec![];
            header::encode_release_into(&mut payload, release);
            routes.release(7, &payload)
        });
        let luma = LumaReader::over(MappedRegion::create_new(&ring.path, ring.len()?)?, &ring)?;
        self.files.push((reader, luma));
        let path = |path: &std::path::Path| path.to_str().map(str::to_owned).ok_or("a UTF-8 path");
        Ok(BlockAnswer::Granted { want: want.want, files: GrantedFiles { generation: generation.0, frames: path(&block.path)?, len: block.len, luma: path(&ring.path)? } })
    }

    /// Everything the camera said, each want answered as it is read.
    fn hears(&mut self, rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Result<Vec<Heard>, Box<dyn std::error::Error>> {
        let mut heard = Vec::new();
        while let Ok(said) = rx.try_recv() {
            let mut wire = vec![];
            said.encode_into(&mut wire);
            let wire = &wire[4..];
            if let Some((kind, channel, payload)) = continuum_bridge_protocol::parse_media_frame(wire) {
                assert!(wire.len() < 128, "no pixels on the socket");
                let (reader, _) = self.files.last().ok_or("a frame before its files")?;
                heard.push(match kind {
                    MediaKind::VideoBlock => Heard::Frame(reader.admit(header::parse_frame(channel, payload)?, ArrivalTime(140))?),
                    MediaKind::VideoLuma => Heard::Note(header::parse_luma_note(channel, payload)?),
                    other => panic!("test: unexpected {other:?}"),
                });
                continue;
            }
            match serde_json::from_slice(wire)? {
                BridgeEvent::BlockWanted { channel: 7, block, .. } => {
                    let answer = self.answer(&block)?;
                    self.routes.answered(7, &serde_json::to_vec(&answer)?);
                    heard.push(Heard::Wanted(block));
                }
                BridgeEvent::MediaChannelClosed { channel: 7 } => heard.push(Heard::Closed),
                other => panic!("test: unexpected {other:?}"),
            }
        }
        Ok(heard)
    }

    fn luma(&self, note: LumaNote) -> Result<continuum_frame_block::luma::LumaHeld, &'static str> {
        self.files.last().and_then(|(_, luma)| luma.hold(note)).ok_or("the entry the note names")
    }
}

/// A camera on channel 7, what it says, what it is told, and the core.
struct Call {
    camera: Camera,
    said: mpsc::UnboundedReceiver<Outbound>,
    told: mpsc::UnboundedReceiver<Feedback>,
    core: Core,
}

impl Call {
    fn new(offered: (u32, u32)) -> io::Result<Self> {
        let (tx, said) = mpsc::unbounded_channel();
        let (worker, told) = mpsc::unbounded_channel();
        let routes = Cameras::default();
        routes.workers.lock().insert(7, worker);
        let track = Track { call_id: "a".into(), speaker_id: "b".into(), speaker_name: "c".into(), track_sid: "d".into(), offered };
        let camera = Camera {
            channel: 7,
            track,
            tx: crate::publication::Channel::new(7, tx),
            routes: routes.clone(),
            demand: continuum_frame::LumaDemand::default(),
            files: None,
            asked: None,
            wants: 0,
            probe: FrameProbe::default(),
        };
        Ok(Self { camera, said, told, core: Core::new(&routes)? })
    }

    /// One sample, what the core heard of it, and the camera told what the core answered.
    fn sample(&mut self, image: &dyn VideoBuffer, seq: u64, sample: Sample) -> Result<Vec<Heard>, Box<dyn std::error::Error>> {
        let stamp = Stamp { seq: CaptureSeq(seq), at: 123, rotation: VideoRotation::VideoRotation0 };
        self.camera.capture(image, stamp, sample)?;
        let heard = self.core.hears(&mut self.said)?;
        self.told();
        Ok(heard)
    }

    fn told(&mut self) {
        while let Ok(reply) = self.told.try_recv() {
            self.camera.feedback(reply);
        }
    }

    fn frame(&mut self, image: &dyn VideoBuffer, seq: u64) -> Result<Lease, Box<dyn std::error::Error>> {
        match self.sample(image, seq, Sample::Full)?.pop() {
            Some(Heard::Frame(lease)) => Ok(lease),
            _ => Err("the frame was not sent".into()),
        }
    }
}

// what this catches: a plane that is not the decoder's own bytes and stride, a slot written while a reader holds it, a
// frame of the files before it lost when a camera outgrows them, or a release of those freeing a slot of the new ones.
#[test]
fn a_camera_writes_its_planes_whole_and_never_over_a_frame_a_reader_holds() -> Checked {
    let mut call = Call::new((0, 0))?;
    let mut image = I420Buffer::with_strides(65, 33, 80, 40, 40);
    let (y, u, v) = image.data_mut();
    y.fill(71);
    u.fill(23);
    v.fill(121);
    assert!(matches!(call.sample(&image, 1, Sample::Full)?[..], [Heard::Wanted(BlockWant { want: 1, .. })]), "nothing is written before the core made its files");
    let first = call.frame(&image, 2)?;
    assert_eq!(first.plane(0).map(<[u8]>::len), Some(80 * 32 + 65));
    assert_eq!((first.plane(1).ok_or("u")?[40], first.plane(2).ok_or("v")?[40]), (23, 121));
    let held = first.clone();
    drop(first);
    image.data_mut().0.fill(92);
    let (second, third) = (call.frame(&image, 3)?, call.frame(&image, 4)?);
    assert!(call.sample(&image, 5, Sample::Full)?.is_empty(), "every slot is held");
    assert_eq!(held.plane(0).ok_or("y")?[0], 71);
    drop(held);
    call.told();
    let fourth = call.frame(&image, 6)?;
    assert_eq!(fourth.plane(0).ok_or("y")?[0], 92);

    // Only a frame too large for the slots needs other files.
    let mut nv = NV12Buffer::new(128, 64);
    nv.data_mut().1.fill(38);
    let [Heard::Wanted(larger)] = &call.sample(&nv, 7, Sample::Full)?[..] else { return Err("a want".into()) };
    assert_eq!((larger.want, larger.opened.cause), (2, BlockCause::Outgrown));
    let next = call.frame(&nv, 8)?;
    assert_eq!(next.plane(1).ok_or("uv")?[31], 38);
    assert!(next.plane(2).is_none());
    drop(second);
    call.told();
    let writer = &call.camera.files.as_ref().ok_or("files")?.writer;
    assert_eq!(writer.counts().stale_releases, 1, "a release of the last files frees nothing in these");

    let Call { camera, mut said, mut core, .. } = call;
    drop(camera);
    assert!(matches!(core.hears(&mut said)?[..], [Heard::Closed]));
    assert!(core.routes.workers.lock().is_empty());
    assert_eq!((third.plane(0).ok_or("y")?[0], next.plane(1).ok_or("uv")?[31]), (92, 38), "what is held outlives its camera");
    Ok(())
}

// what this catches (eac427a2): a camera that asks at the rate of its small samples while the core has no room, asks twice
// at once, gives up after a refusal, or stops writing the frames its files still take because larger ones were refused.
#[test]
fn a_refused_camera_goes_on_in_the_files_it_has_and_asks_again_with_a_whole_frame() -> Checked {
    let mut call = Call::new((0, 0))?;
    let (small, large) = (I420Buffer::new(64, 32), I420Buffer::new(256, 128));
    call.core.room = false;
    assert!(call.sample(&small, 1, Sample::Luma)?.is_empty(), "a small sample asks for nothing");
    assert!(matches!(&call.sample(&small, 2, Sample::Both)?[..], [Heard::Wanted(want)] if want.opened.cause == BlockCause::First));
    assert!(call.camera.files.is_none() && call.sample(&small, 3, Sample::Luma)?.is_empty());
    call.core.room = true;
    assert!(matches!(&call.sample(&small, 4, Sample::Both)?[..], [Heard::Wanted(want)] if want.opened.cause == BlockCause::Refused && want.want == 2));
    assert!(matches!(call.sample(&small, 5, Sample::Both)?[..], [Heard::Frame(_), Heard::Note(_)]));

    call.core.room = false;
    assert!(matches!(&call.sample(&large, 6, Sample::Both)?[..], [Heard::Wanted(want)] if want.opened.cause == BlockCause::Outgrown));
    assert!(matches!(call.sample(&small, 7, Sample::Both)?[..], [Heard::Frame(_), Heard::Note(_)]), "the files it has still take this one");

    // a want not yet answered is not asked twice
    let stamp = |seq| Stamp { seq: CaptureSeq(seq), at: 1, rotation: VideoRotation::VideoRotation0 };
    call.camera.capture(&large, stamp(8), Sample::Both)?;
    call.camera.capture(&large, stamp(9), Sample::Both)?;
    call.core.room = true;
    assert!(matches!(call.core.hears(&mut call.said)?[..], [Heard::Wanted(_)]));
    call.told();
    assert!(matches!(call.sample(&large, 10, Sample::Both)?[..], [Heard::Frame(_), Heard::Note(_)]));
    Ok(())
}

// what this catches (Codex on eac427a2): an answer to an earlier want taken for the one now asked, so a camera writes files
// the core has let go of; an answer nobody waits for; files that are not there taken as granted.
#[test]
fn only_the_answer_to_the_want_now_asked_is_taken() -> Checked {
    let mut call = Call::new((0, 0))?;
    let image = I420Buffer::new(64, 32);
    let stamp = |seq| Stamp { seq: CaptureSeq(seq), at: 1, rotation: VideoRotation::VideoRotation0 };
    let missing = |want| Feedback::Answered(BlockAnswer::Granted { want, files: GrantedFiles { generation: 9, frames: "/nowhere/frames".into(), len: 1 << 20, luma: "/nowhere/luma".into() } });
    call.camera.capture(&image, stamp(1), Sample::Full)?;
    call.camera.feedback(missing(7));
    call.camera.feedback(Feedback::Answered(BlockAnswer::Refused { want: 0, short: None }));
    assert!(call.camera.files.is_none() && call.camera.asked.is_some(), "it still waits for its own");
    call.camera.feedback(missing(1));
    assert!(call.camera.files.is_none() && call.camera.asked.is_none(), "files it could not map: it asks again");
    call.core.hears(&mut call.said)?; // the core's own answer to want 1 is late now
    call.told();
    assert!(call.camera.files.is_none());
    assert!(matches!(&call.sample(&image, 2, Sample::Full)?[..], [Heard::Wanted(want)] if want.want == 2));
    let generation = call.camera.files.as_ref().ok_or("files")?.writer.generation();
    call.camera.feedback(missing(2));
    assert_eq!(call.camera.files.as_ref().map(|files| files.writer.generation()), Some(generation), "answered once");
    assert_eq!(call.frame(&image, 3)?.frame().desc.id.generation, generation);
    Ok(())
}

// what this catches (Fable on #6696): larger files granted and not mapped, and the camera going on for good in the smaller
// ones the core had closed for them, every frame refused and nothing asked.
#[test]
fn a_camera_that_cannot_fill_what_it_was_granted_leaves_the_files_before_it_and_asks_again() -> Checked {
    let mut call = Call::new((0, 0))?;
    let (small, large) = (I420Buffer::new(64, 32), I420Buffer::new(256, 128));
    call.sample(&small, 1, Sample::Full)?;
    call.frame(&small, 2)?;
    let stamp = Stamp { seq: CaptureSeq(3), at: 1, rotation: VideoRotation::VideoRotation0 };
    call.camera.capture(&large, stamp, Sample::Full)?;
    call.camera.feedback(Feedback::Answered(BlockAnswer::Granted {
        want: 2,
        files: GrantedFiles { generation: 9, frames: "/nowhere/frames".into(), len: 1 << 20, luma: "/nowhere/luma".into() },
    }));
    assert!(call.camera.files.is_none(), "the core reads the new files, not the old");
    call.core.hears(&mut call.said)?; // the real answer to want 2 comes after it was taken
    call.told();
    assert!(matches!(&call.sample(&small, 4, Sample::Full)?[..], [Heard::Wanted(want)] if want.want == 3 && want.opened.cause == BlockCause::Refused));
    call.frame(&small, 5)?;
    Ok(())
}

// what this catches: an entry whose reduction failed told to the core, or its slot lost.
#[test]
fn a_failed_reduction_never_publishes_an_entry() -> Checked {
    let mut call = Call::new((0, 0))?;
    let image = I420Buffer::with_strides(320, 180, 352, 176, 176);
    call.sample(&image, 1, Sample::Full)?;
    let entry = LumaEntry { seq: CaptureSeq(2), captured_at: CaptureTime(200123), full_frame: false };
    let failed = call.camera.reduce_into_ring(entry, |_, slot| {
        slot.luma().fill(31);
        Err(io::Error::other("interrupted"))
    });
    assert!(failed.is_err() && call.said.try_recv().is_err());
    call.camera.reduce_into_ring(entry, |_, slot| {
        slot.luma().fill(192);
        Ok(())
    })?;
    let [Heard::Note(note)] = call.core.hears(&mut call.said)?[..] else { return Err("a note".into()) };
    let held = call.core.luma(note)?;
    assert_eq!(held.entry(), entry);
    drop(call.camera);
    assert_eq!(held.luma(), &[192; 144 * 256], "what is held outlives its camera");
    Ok(())
}

#[test]
fn full_slots_held_do_not_stop_luma_or_mark_an_unsent_frame_sent() -> Checked {
    let mut call = Call::new((0, 0))?;
    let mut image = I420Buffer::with_strides(320, 180, 352, 176, 176);
    call.sample(&image, 0, Sample::Full)?;
    let mut held = Vec::new();
    for n in 1..=5 {
        let y = image.data_mut().0;
        y.fill(235);
        for row in y.chunks_exact_mut(352) {
            row[..320].fill(if n % 2 == 0 { 235 } else { 16 });
        }
        let full = n != 2;
        let mut heard = call.sample(&image, n, if full { Sample::Both } else { Sample::Luma })?;
        let Some(Heard::Note(note)) = heard.pop() else { return Err("a note for every sample".into()) };
        let sent = full && n < 5;
        assert_eq!((heard.len(), note.entry.seq, note.entry.full_frame), (usize::from(sent), CaptureSeq(n), sent));
        held.append(&mut heard);
        assert_eq!(call.core.luma(note)?.luma(), &[if n % 2 == 0 { 255 } else { 0 }; 256 * 144]);
    }
    Ok(())
}

/// What a camera asked for and sent.
#[derive(Debug, Default)]
struct Sent {
    blocks: Vec<(BlockCause, u64)>,
    frames: Vec<(u32, u32)>,
    entries: Vec<(u16, u16)>,
}

/// The camera of a publisher that says it captures at `offered`, given frames of `sizes` in turn, each released. One that
/// asked for files is given the frame again once it has them.
fn sends(offered: (u32, u32), sizes: &[(u32, u32)]) -> Result<Sent, Box<dyn std::error::Error>> {
    let mut call = Call::new(offered)?;
    let mut sent = Sent::default();
    for (n, &(width, height)) in (1..).zip(sizes) {
        let image = I420Buffer::new(width, height);
        let mut heard = call.sample(&image, 2 * n, Sample::Both)?;
        if matches!(heard[..], [Heard::Wanted(_)]) {
            heard.append(&mut call.sample(&image, 2 * n + 1, Sample::Both)?);
        }
        for heard in heard {
            match heard {
                Heard::Wanted(want) => sent.blocks.push((want.opened.cause, want.slot_len)),
                Heard::Frame(lease) => sent.frames.push((lease.frame().desc.size.0.get(), lease.frame().desc.size.1.get())),
                Heard::Note(note) => sent.entries.push((note.size.0.get(), note.size.1.get())),
                Heard::Closed => return Err("it runs".into()),
            }
        }
        call.told();
    }
    Ok(sent)
}

// what this catches (card 092d95f5): a sender's change of resolution taken for another camera. On the 5090, 2026-12-28,
// four tracks were each rebound at capture 60 and 121, once between a mind's choice of a view and its delivery.
#[test]
fn a_camera_whose_sender_changes_resolution_keeps_its_block_and_its_ring() -> Checked {
    let (full, lower, lowest) = ((464, 370), (360, 286), (278, 222));
    for sizes in [[full, lower, lowest, full], [lowest, lower, full, lowest]] {
        let sent = sends(full, &sizes)?;
        assert!(matches!(sent.blocks[..], [(BlockCause::First, _)]), "{sizes:?}: {sent:?}");
        assert_eq!(&sent.frames[..], &sizes[..], "each frame says its own size");
        let previews = sizes.map(|size| if size == lower { (256, 203) } else { (256, 204) });
        assert_eq!(sent.entries, previews, "each preview follows its own aspect ratio");
    }
    Ok(())
}

// what this catches: a publisher that states no size, whose growth must still be followed; and one whose stated size is
// absurd, reserving memory in the core on a stranger's word.
#[test]
fn a_publishers_word_on_its_size_is_taken_only_as_far_as_its_frames_bear_out() -> Checked {
    let grows = sends((0, 0), &[(278, 222), (464, 370), (278, 222)])?;
    assert!(matches!(grows.blocks[..], [(BlockCause::First, _), (BlockCause::Outgrown, _)]), "{grows:?}");
    let slot = |offered| sends(offered, &[(64, 64)]).map(|sent| sent.blocks[0].1);
    let own = slot((0, 0))?;
    for absurd in [(u32::MAX, u32::MAX), (1 << 20, 64), (257, 257)] {
        assert_eq!(slot(absurd)?, own, "{absurd:?}");
    }
    assert!(slot((256, 256))? > own, "a quarter of each edge is LiveKit's smallest layer");
    Ok(())
}
