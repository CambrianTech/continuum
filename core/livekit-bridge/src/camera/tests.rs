use super::*;
use continuum_frame::ArrivalTime;
use continuum_frame_block::{Announced, Reader};
use livekit::webrtc::video_frame::{I420Buffer, NV12Buffer};

fn receive(rx: &mut mpsc::UnboundedReceiver<Outbound>) -> Vec<u8> {
    let mut wire = vec![];
    rx.try_recv().unwrap().encode_into(&mut wire);
    assert_eq!(
        u32::from_le_bytes(wire[..4].try_into().unwrap()) as usize,
        wire.len() - 4
    );
    wire.split_off(4)
}

#[test]
fn camera_preserves_native_planes_until_last_reader_releases() {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (ack, mut replies) = mpsc::unbounded_channel();
    let dir = tempfile::tempdir().unwrap();
    let (routes, _) = Cameras::join(dir.path()).unwrap();
    routes.workers.lock().insert(7, ack);
    let mut camera = fixture(tx, &routes);
    let mut image = I420Buffer::with_strides(65, 33, 80, 40, 40);
    let (y, u, v) = image.data_mut();
    y.fill(71);
    u.fill(23);
    v.fill(121);
    let send = |cam: &mut Camera, b: &dyn VideoBuffer, n: u64| {
        let stamp = Stamp {
            seq: CaptureSeq(n),
            at: 123,
            rotation: VideoRotation::VideoRotation90,
        };
        cam.capture(b, stamp, Sample::Full).unwrap()
    };
    // A negative answer only voids the exact publication it names.
    send(&mut camera, &image, 0);
    let old = camera.block.as_ref().unwrap().1.generation();
    let mut rejected = vec![];
    header::encode_mapped_into(
        &mut rejected,
        header::Mapped {
            source: SourceId(7),
            generation: old,
            mapped: false,
        },
    );
    routes.mapped(Form::Full, 7, &rejected);
    camera.feedback(replies.try_recv().unwrap());
    assert!(camera.block.is_none());
    receive(&mut rx);
    receive(&mut rx);
    send(&mut camera, &image, 1);
    assert_ne!(camera.block.as_ref().unwrap().1.generation(), old);
    routes.mapped(Form::Full, 7, &rejected);
    assert!(replies.try_recv().is_err());
    let open = |rx: &mut mpsc::UnboundedReceiver<Outbound>| {
        let event: BridgeEvent = serde_json::from_slice(&receive(rx)).unwrap();
        let BridgeEvent::MediaChannelOpened {
            channel: 7,
            kind: MediaKind::VideoBlock,
            block: Some(block),
            ..
        } = event
        else {
            panic!("missing binding")
        };
        let route = routes.clone();
        let reader = Reader::open(
            Announced {
                path: block.path.into(),
                source: SourceId(7),
                len: block.len,
                slot_len: block.slot_len,
                slots: block.slots,
                generation: Generation(block.generation),
            },
            move |r| {
                let mut buf = vec![];
                header::encode_release_into(&mut buf, r);
                route.release(7, &buf)
            },
        )
        .unwrap();
        let mut answer = vec![];
        header::encode_mapped_into(
            &mut answer,
            header::Mapped {
                source: SourceId(7),
                generation: Generation(block.generation),
                mapped: true,
            },
        );
        routes.mapped(Form::Full, 8, &answer);
        assert_eq!(routes.pending.lock().len(), 1);
        routes.mapped(Form::Full, 7, &answer);
        assert!(routes.pending.lock().is_empty());
        reader
    };
    let read = |rx: &mut mpsc::UnboundedReceiver<Outbound>, reader: &Reader| {
        let wire = receive(rx);
        assert!(wire.len() < 128);
        let (kind, channel, payload) = continuum_bridge_protocol::parse_media_frame(&wire).unwrap();
        assert_eq!((kind, channel), (MediaKind::VideoBlock, 7));
        let frame = header::parse_frame(channel, payload).unwrap();
        assert_eq!(frame.desc.captured_at, CaptureTime(123));
        assert_eq!(frame.desc.rotation, Rotation::R90);
        reader.admit(frame, ArrivalTime(140)).unwrap()
    };
    let reader = open(&mut rx);
    let first = read(&mut rx, &reader);
    assert_eq!(first.plane(0).unwrap().len(), 80 * 32 + 65);
    assert_eq!(first.plane(1).unwrap()[40], 23);
    assert_eq!(first.plane(2).unwrap()[40], 121);
    let held = first.clone();
    drop(first);
    assert!(replies.try_recv().is_err());
    image.data_mut().0.fill(92);
    send(&mut camera, &image, 2);
    let second = read(&mut rx, &reader);
    send(&mut camera, &image, 3);
    let third = read(&mut rx, &reader);
    send(&mut camera, &image, 4);
    assert!(rx.try_recv().is_err());
    assert_eq!(held.plane(0).unwrap()[0], 71);
    drop(held);
    let r = replies.try_recv().unwrap();
    camera.feedback(r);
    send(&mut camera, &image, 5);
    let fifth = read(&mut rx, &reader);
    assert_eq!(fifth.plane(0).unwrap()[0], 92);
    let mut nv = NV12Buffer::new(64, 32);
    nv.data_mut().1.fill(38);
    send(&mut camera, &nv, 6);
    let next = open(&mut rx);
    let sixth = read(&mut rx, &next);
    assert_eq!(sixth.plane(1).unwrap()[31], 38);
    assert!(sixth.plane(2).is_none());
    drop(second);
    camera.feedback(replies.try_recv().unwrap());
    assert_eq!(camera.block.as_ref().unwrap().1.counts().stale_releases, 1);
    send(&mut camera, &image, 7);
    drop(camera);
    // The consumer maps the last generation even if the source has already gone.
    let last = open(&mut rx);
    let seventh = read(&mut rx, &last);
    assert_eq!(seventh.plane(0).unwrap()[0], 92);
    assert!(matches!(
        serde_json::from_slice::<BridgeEvent>(&receive(&mut rx)).unwrap(),
        BridgeEvent::MediaChannelClosed { channel: 7 }
    ));
    assert!(routes.workers.lock().is_empty());
    assert_eq!(third.plane(0).unwrap()[0], 92);
    assert_eq!(sixth.plane(1).unwrap()[31], 38);
    drop((reader, next, last, third, fifth, sixth, seventh));
    assert_eq!(std::fs::read_dir(routes.dir()).unwrap().count(), 0);
}

fn fixture(tx: mpsc::UnboundedSender<Outbound>, routes: &Cameras) -> Camera {
    Camera {
        channel: 7,
        track: Track {
            call_id: "a".into(),
            speaker_id: "b".into(),
            speaker_name: "c".into(),
            track_sid: "d".into(),
        },
        tx: crate::publication::Channel::new(7, tx),
        routes: routes.clone(),
        demand: continuum_frame::LumaDemand::default(),
        luma: None,
        block: None,
        probe: FrameProbe::default(),
    }
}

#[test]
fn independent_ack_and_failed_reduction_never_publish_stale_luma() {
    use continuum_frame::LumaEntry;
    use continuum_frame_block::luma::{AnnouncedLuma, LumaReader};
    let (tx, mut rx) = mpsc::unbounded_channel();
    let dir = tempfile::tempdir().unwrap();
    let (routes, _) = Cameras::join(dir.path()).unwrap();
    let mut camera = fixture(tx, &routes);
    let image = I420Buffer::with_strides(320, 180, 352, 176, 176);
    let stamp = Stamp {
        seq: CaptureSeq(1),
        at: 123,
        rotation: VideoRotation::VideoRotation90,
    };
    camera.capture(&image, stamp, Sample::Full).unwrap();
    receive(&mut rx);
    receive(&mut rx);
    camera.open_luma().unwrap();
    let BridgeEvent::LumaRingOpened { channel, ring } =
        serde_json::from_slice(&receive(&mut rx)).unwrap()
    else {
        panic!("expected ring")
    };
    assert_eq!(
        (channel, ring.width, ring.height, ring.per_second),
        (7, 180, 320, 5)
    );
    let generation = camera.block.as_ref().unwrap().1.generation();
    assert_eq!(ring.generation, generation.0);
    let source = SourceId(7);
    let geometry = camera.luma.as_ref().unwrap().writer.layout().geometry();
    let reader = LumaReader::open(AnnouncedLuma {
        source,
        generation,
        path: ring.path.into(),
        geometry,
    })
    .unwrap();
    let mut answer = vec![];
    header::encode_mapped_into(
        &mut answer,
        header::Mapped {
            source,
            generation,
            mapped: true,
        },
    );
    routes.mapped(Form::Luma, 7, &answer);
    assert!(routes.pending.lock().contains_key(&MappingKey {
        channel: 7,
        generation,
        form: Form::Full
    }));
    routes.mapped(Form::Full, 7, &answer);
    assert!(routes.pending.lock().is_empty());
    let entry = LumaEntry {
        seq: CaptureSeq(2),
        captured_at: CaptureTime(200123),
        full_frame: false,
    };
    assert!(camera
        .reduce_into_ring(entry, |_, slot| {
            slot.luma().fill(31);
            Err(io::Error::other("interrupted"))
        })
        .is_err());
    assert!(rx.try_recv().is_err());
    camera
        .reduce_into_ring(entry, |_, slot| {
            slot.luma().fill(192);
            Ok(())
        })
        .unwrap();
    let wire = receive(&mut rx);
    assert!(wire.len() < 64);
    let (kind, channel, payload) = continuum_bridge_protocol::parse_media_frame(&wire).unwrap();
    assert_eq!(kind, MediaKind::VideoLuma);
    let note = header::parse_luma_note(channel, payload).unwrap();
    let held = reader.hold(note).unwrap();
    assert_eq!(held.entry(), entry);
    drop(camera);
    assert_eq!(held.luma(), &[192; 180 * 320]);
}

#[test]
fn full_slots_held_do_not_stop_luma_or_mark_an_unsent_frame_sent() {
    use continuum_frame_block::luma::{AnnouncedLuma, LumaReader};
    let (tx, mut rx) = mpsc::unbounded_channel();
    let dir = tempfile::tempdir().unwrap();
    let (routes, _) = Cameras::join(dir.path()).unwrap();
    let mut camera = fixture(tx, &routes);
    let mut image = I420Buffer::with_strides(320, 180, 352, 176, 176);
    let mut reader = None;
    for n in 1..=5 {
        let y = image.data_mut().0;
        y.fill(235);
        for row in y.chunks_exact_mut(352) {
            row[..320].fill(if n % 2 == 0 { 235 } else { 16 });
        }
        let full = n != 2;
        let sample = if full { Sample::Both } else { Sample::Luma };
        let stamp = Stamp {
            seq: CaptureSeq(n),
            at: n as i64 * 200000,
            rotation: VideoRotation::VideoRotation0,
        };
        camera.capture(&image, stamp, sample).unwrap();
        if n == 1 {
            receive(&mut rx);
            let BridgeEvent::LumaRingOpened { channel, ring } =
                serde_json::from_slice(&receive(&mut rx)).unwrap()
            else {
                panic!("missing luma")
            };
            reader = Some(
                LumaReader::open(AnnouncedLuma {
                    path: ring.path.into(),
                    source: SourceId(channel.into()),
                    generation: Generation(ring.generation),
                    geometry: camera.luma.as_ref().unwrap().writer.layout().geometry(),
                })
                .unwrap(),
            );
        }
        let sent = full && n < 5;
        if sent {
            let frame = receive(&mut rx);
            assert_eq!(
                continuum_bridge_protocol::parse_media_frame(&frame)
                    .unwrap()
                    .0,
                MediaKind::VideoBlock
            );
        }
        let wire = receive(&mut rx);
        let (kind, channel, payload) = continuum_bridge_protocol::parse_media_frame(&wire).unwrap();
        assert_eq!(kind, MediaKind::VideoLuma);
        let note = header::parse_luma_note(channel, payload).unwrap();
        assert_eq!(note.entry.seq, CaptureSeq(n));
        assert_eq!(note.entry.full_frame, sent);
        let hold = reader.as_ref().unwrap().hold(note).unwrap();
        assert_eq!(hold.luma(), &[if n % 2 == 0 { 255 } else { 0 }; 320 * 180]);
        assert!(rx.try_recv().is_err());
    }
}

// what this catches (Fable's review of #6560, note 4): a bridge that died between announcing a name and the
// core's answer leaving that name in sockets/frames for good (nothing removed it: `pending` died with the
// bridge), or a starting bridge removing the names of one that still runs beside it.
#[test]
fn a_gone_bridges_names_go_with_the_next_to_start_and_a_running_bridges_stay() {
    // two bridges are two processes: each has its own connection to the core
    let (tx, _core) = mpsc::unbounded_channel();
    let (gone_tx, _gone_core) = mpsc::unbounded_channel();
    let root = tempfile::tempdir().unwrap();
    let (running, _) = Cameras::join(root.path()).unwrap();
    let (gone, _) = Cameras::join(root.path()).unwrap();
    // each announces a block the core has not answered
    let image = I420Buffer::with_strides(64, 32, 64, 32, 32);
    let stamp = Stamp {
        seq: CaptureSeq(1),
        at: 1,
        rotation: VideoRotation::VideoRotation0,
    };
    let mut theirs = fixture(tx, &running);
    theirs.capture(&image, stamp, Sample::Full).unwrap();
    let mut left = fixture(gone_tx, &gone);
    left.capture(&image, stamp, Sample::Full).unwrap();
    let names = |of: &Cameras| std::fs::read_dir(of.dir()).map(|names| names.count()).unwrap_or(0);
    assert_eq!((names(&running), names(&gone)), (1, 1));
    // it dies: no destructor runs, so its lease is released and its name stays
    let dead = gone.dir().to_owned();
    for (_, name) in gone.pending.lock().drain() {
        let _ = name.keep();
    }
    drop((left, gone));
    assert_eq!(std::fs::read_dir(&dead).unwrap().count(), 1, "the dead bridge's name is still there");
    let (_next, found) = Cameras::join(root.path()).unwrap();
    assert_eq!((found.instances, found.skipped), (1, 0));
    assert!(found.bytes > 0, "what it held is counted: {found:?}");
    assert!(!dead.exists(), "the next bridge to start removed it");
    assert_eq!(names(&running), 1, "the bridge that still runs keeps its name");
    drop(theirs);
}
