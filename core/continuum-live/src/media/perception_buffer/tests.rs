#![cfg(test)]
    use super::*;

    fn source(name: &str) -> VideoSource {
        VideoSource { room: uuid::Uuid::from_u128(11), call: uuid::Uuid::from_u128(12),
            participant: name.into(), track: "camera".into() }
    }

    use async_trait::async_trait;
    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                Rgba([255, 0, 0, 255])
            } else {
                Rgba([0, 0, 255, 255])
            }
        });
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    struct StubDescriber;
    #[async_trait]
    impl FrameDescriber for StubDescriber {
        async fn describe(&self, source: &[u8], mime: &str) -> Result<String, String> {
            Ok(format!("{mime} image, {} bytes", source.len()))
        }
    }

    const AMBIENT: DestSize = DestSize {
        width: 32,
        height: 24,
    };

    // what this catches: COALESCE — a newer frame for the same participant REPLACES the old
    // (room-as-now, no backlog). Two observes of the same participant leave ONE percept,
    // carrying the LATEST content hash.
    #[tokio::test]
    async fn observe_coalesces_to_the_latest_frame_per_participant() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let describer: Arc<dyn FrameDescriber> = Arc::new(StubDescriber);

        let old = MediaFrame::from_bytes(png(40, 40));
        let new = MediaFrame::from_bytes(png(60, 40)); // different bytes → different hash
        buffer.observe(
            source("alice"),
            old.clone(),
            compute.clone(),
            Some(describer.clone()),
            "image/png",
            0,
        );
        buffer.observe(
            source("alice"),
            new.clone(),
            compute.clone(),
            Some(describer.clone()),
            "image/png",
            1,
        );
        buffer.observe(
            source("bob"),
            MediaFrame::from_bytes(png(20, 20)),
            compute.clone(),
            Some(describer.clone()),
            "image/png",
            2,
        );

        assert_eq!(
            buffer.len(),
            2,
            "alice coalesced, bob separate → 2 participants"
        );
        let percepts = buffer.current_percepts(uuid::Uuid::from_u128(11), &compute);
        let alice = percepts.iter().find(|p| p.source.participant.as_ref() == "alice").unwrap();
        assert_eq!(
            alice.content_hash,
            new.content_hash(),
            "alice holds the LATEST frame"
        );
    }

    // what this catches: NON-BLOCKING read semantics — before a cell is warmed the percept
    // carries None (perception takes what's ready, doesn't wait); once the same content-hash
    // cell is resolved on the shared compute, current_percepts surfaces it as Some. Proves the
    // buffer reads via the _if_ready twins, not a blocking recompute.
    #[tokio::test]
    async fn current_percepts_surface_cells_only_once_resolved() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let frame = MediaFrame::from_bytes(png(50, 40));

        // Push onto the ring WITHOUT warming (bypass observe's spawn): read the percept from
        // the head before any cell resolves → all None.
        buffer
            .rings
            .lock()
            .entry(source("alice"))
            .or_insert_with(|| FrameRing::with_capacity(buffer.ring_capacity))
            .push(frame.clone());
        let before = &buffer.current_percepts(uuid::Uuid::from_u128(11), &compute)[0];
        assert!(
            before.thumbnail.is_none() && before.description.is_none(),
            "cold → nothing rendered"
        );
        assert!(!before.has_any());

        // Resolve the cells on the SHARED compute (deterministic; in prod the observe spawn
        // does this async). Now the non-blocking read surfaces them.
        frame.scaled(&compute, None, AMBIENT).await;
        frame
            .description(&compute, &StubDescriber, "image/png")
            .await;
        let after = &buffer.current_percepts(uuid::Uuid::from_u128(11), &compute)[0];
        assert!(after.thumbnail.is_some(), "thumbnail now ready");
        assert!(after.description.is_some(), "description now ready");
        assert_eq!(
            image::load_from_memory(after.thumbnail.as_ref().unwrap().as_ref().as_ref().unwrap())
                .unwrap()
                .width(),
            AMBIENT.width,
            "the ready thumbnail is the ambient size"
        );
    }

    // what this catches: the ring is a bounded sliding window — newest-first, an identical
    // re-send of the head coalesces (no dup), and past capacity the oldest is evicted. This is
    // the "pre-warmed sliding-window cache" the grouped + windowed reads sit on.
    #[test]
    fn frame_ring_windows_newest_first_coalesces_head_and_bounds_capacity() {
        let mut ring = FrameRing::with_capacity(3);
        assert!(ring.head().is_none(), "empty ring has no head");

        let a = MediaFrame::from_bytes(png(11, 11));
        let b = MediaFrame::from_bytes(png(12, 12));
        let c = MediaFrame::from_bytes(png(13, 13));
        let d = MediaFrame::from_bytes(png(14, 14));

        ring.push(a.clone());
        ring.push(a.clone()); // identical head → coalesced no-op
        assert_eq!(
            ring.window(9).count(),
            1,
            "re-send of the same head coalesces"
        );

        ring.push(b.clone());
        ring.push(c.clone());
        ring.push(d.clone()); // capacity 3 → 'a' evicted

        let hashes: Vec<_> = ring
            .window(9)
            .map(|f| f.content_hash().to_string())
            .collect();
        assert_eq!(
            hashes,
            vec![
                d.content_hash().to_string(),
                c.content_hash().to_string(),
                b.content_hash().to_string()
            ],
            "newest-first, capacity-bounded, oldest ('a') evicted"
        );
        assert_eq!(
            ring.head().unwrap().content_hash(),
            d.content_hash(),
            "head = most current"
        );
        assert_eq!(ring.window(2).count(), 2, "window respects k");
    }

    // what this catches: the two serving shapes off the ONE shared store — GROUPED (all ring
    // heads = the human-widget gallery, everyone at a glance) and WINDOWED (one source's recent
    // history, newest-first). An unknown participant windows to empty.
    #[tokio::test]
    async fn grouped_read_is_all_heads_windowed_read_is_one_sources_history() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());

        // alice gets a short history (3 distinct frames), bob one — pushed WITHOUT warming so
        // the read exercises structure (heads/window), not cell resolution.
        {
            let mut rings = buffer.rings.lock();
            let alice = rings
                .entry(source("alice"))
                .or_insert_with(|| FrameRing::with_capacity(buffer.ring_capacity));
            for (w, h) in [(11, 11), (12, 12), (13, 13)] {
                alice.push(MediaFrame::from_bytes(png(w, h)));
            }
            rings
                .entry(source("bob"))
                .or_insert_with(|| FrameRing::with_capacity(buffer.ring_capacity))
                .push(MediaFrame::from_bytes(png(20, 20)));
        }

        // GROUPED: one head per source — the gallery of everyone at a glance.
        let grouped = buffer.current_percepts(uuid::Uuid::from_u128(11), &compute);
        assert_eq!(grouped.len(), 2, "gallery = one head per participant");

        // WINDOWED: the last k of ONE source, newest-first.
        let win = buffer.window_percepts(&source("alice"), 2, &compute);
        assert_eq!(win.len(), 2, "windowed read = last k of one source");
        assert!(
            win.iter().all(|p| p.source.participant.as_ref() == "alice"),
            "windowed read is source-scoped"
        );

        // Unknown participant → empty (never a fabricated look).
        assert!(buffer.window_percepts(&source("nobody"), 5, &compute).is_empty());
    }

    // what this catches: the à la carte PULL — a persona requests images of a SOURCE or the
    // GROUP, at THUMBNAIL / higher-RES / FULL, satisfied ASAP. Higher-res is a distinct cache
    // key on the same content-hash; a repeat pull is compute-once/shared (same Arc); FULL is
    // the raw bytes; an unknown source pulls empty.
    #[tokio::test]
    async fn look_serves_source_or_group_at_requested_fidelity_asap_and_shared() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let describer: Arc<dyn FrameDescriber> = Arc::new(StubDescriber);

        let original = MediaFrame::from_bytes(png(120, 90));
        let encoded = Arc::clone(original.encoded().expect("encoded fixture"));
        // Two sources present (via the ingest path — the head is what a look reads).
        buffer.observe(
            source("alice"),
            original,
            compute.clone(),
            Some(describer.clone()),
            "image/png",
            0,
        );
        buffer.observe(
            source("bob"),
            MediaFrame::from_bytes(png(64, 64)),
            compute.clone(),
            Some(describer.clone()),
            "image/png",
            0,
        );

        // SOURCE + THUMBNAIL: one image, at the ambient size, satisfied ASAP (awaited).
        let a = buffer
            .look(uuid::Uuid::nil(), uuid::Uuid::from_u128(11),
                LookScope::Source("alice".into()),
                LookFidelity::Thumbnail,
                &compute,
            )
            .await;
        assert_eq!(a.len(), 1, "source scope → just that source");
        assert_eq!(a[0].source.participant.as_ref(), "alice");
        let bytes = a[0].bytes().expect("thumbnail resolved");
        assert_eq!(
            image::load_from_memory(bytes).unwrap().width(),
            AMBIENT.width,
            "ambient thumbnail size"
        );

        // PREFER-WARM / compute-once: a second identical pull returns the SAME shared Arc.
        let a2 = buffer
            .look(uuid::Uuid::nil(), uuid::Uuid::from_u128(11),
                LookScope::Source("alice".into()),
                LookFidelity::Thumbnail,
                &compute,
            )
            .await;
        assert!(
            std::ptr::eq(bytes, a2[0].bytes().unwrap()),
            "repeat pull is compute-once/shared, not recomputed"
        );

        // Higher-RES: a distinct size → a distinct derivative (bigger than the thumbnail).
        let hi = DestSize {
            width: 96,
            height: 72,
        };
        let r = buffer
            .look(uuid::Uuid::nil(), uuid::Uuid::from_u128(11),
                LookScope::Source("alice".into()),
                LookFidelity::Res(hi),
                &compute,
            )
            .await;
        assert_eq!(
            image::load_from_memory(r[0].bytes().unwrap())
                .unwrap()
                .width(),
            hi.width,
            "higher-res honored"
        );
        assert!(
            !std::ptr::eq(bytes, r[0].bytes().unwrap()),
            "different fidelity → different cell"
        );

        // FULL: the raw source bytes (original 120×90).
        let f = buffer
            .look(uuid::Uuid::nil(), uuid::Uuid::from_u128(11),
                LookScope::Source("alice".into()),
                LookFidelity::Full,
                &compute,
            )
            .await;
        assert!(std::ptr::eq(encoded.as_slice(), f[0].bytes().unwrap()),
            "a full look must borrow the original allocation");
        assert_eq!(
            image::load_from_memory(f[0].bytes().unwrap())
                .unwrap()
                .width(),
            120,
            "full = raw frame"
        );

        // GROUP (Everyone) + THUMBNAIL: the contact-sheet — one image per source.
        let group = buffer
            .look(uuid::Uuid::nil(), uuid::Uuid::from_u128(11), LookScope::Everyone, LookFidelity::Thumbnail, &compute)
            .await;
        assert_eq!(
            group.len(),
            2,
            "group scope → every source's current frame (the gallery)"
        );

        // Unknown source → empty (never a fabricated look).
        assert!(buffer
            .look(uuid::Uuid::nil(), uuid::Uuid::from_u128(11),
                LookScope::Source("nobody".into()),
                LookFidelity::Thumbnail,
                &compute
            )
            .await
            .is_empty());
    }

    // what this catches: the change MONITOR — `scene_recently_changed` diffs the two most
    // recent WARMED luma signatures. Same scene (same pattern, different frame) → NOT changed
    // (decays to the floor); a visually different frame → changed (escalates). Unknown source
    // or unwarmed signatures → true (assume changed, ride the ceiling until we can tell).
    #[tokio::test]
    async fn scene_recently_changed_reads_warmed_signatures() {
        fn solid_png(w: u32, h: u32) -> Vec<u8> {
            let img = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 255]));
            let mut out = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(img)
                .write_to(&mut out, ImageFormat::Png)
                .unwrap();
            out.into_inner()
        }

        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let src = &source("alice");

        // Unknown source → assume changed.
        assert!(buffer.scene_recently_changed(src, &compute));

        // Two visually-IDENTICAL frames (same red|blue pattern, different dims → different
        // content hash, so both are kept in the ring). Warm their signatures.
        let f1 = MediaFrame::from_bytes(png(80, 60));
        let f2 = MediaFrame::from_bytes(png(120, 90));
        f1.signature(&compute).await;
        f2.signature(&compute).await;
        {
            let mut rings = buffer.rings.lock();
            let r = rings
                .entry(src.clone())
                .or_insert_with(|| FrameRing::with_capacity(buffer.ring_capacity));
            r.push(f1.clone());
            r.push(f2.clone());
        }
        assert!(
            !buffer.scene_recently_changed(src, &compute),
            "same scene across frames → not changed → decays to the slow floor"
        );

        // A visually DIFFERENT frame on top → changed.
        let solid = MediaFrame::from_bytes(solid_png(50, 50));
        solid.signature(&compute).await;
        buffer
            .rings
            .lock()
            .get_mut(src)
            .unwrap()
            .push(solid.clone());
        assert!(
            buffer.scene_recently_changed(src, &compute),
            "a different scene → changed → escalate to the ceiling"
        );
    }

    #[test]
    fn cancelled_warm_cannot_strand_or_release_another_publication() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut old = FrameRing::with_capacity(1);
        let first = buffer.should_warm(&mut old.gate, 0, true).unwrap();
        let pending = async move {
            let _lease = first;
            std::future::pending::<()>().await;
        };
        let mut new = FrameRing::with_capacity(1);
        let active = buffer.should_warm(&mut new.gate, 1, true).unwrap();
        drop(pending);
        let later = AMBIENT_WARM_BASELINE_INTERVAL_MS * 2;
        assert!(buffer.should_warm(&mut old.gate, later, true).is_some());
        assert!(buffer.should_warm(&mut new.gate, later, true).is_none());
        drop(active);
        assert!(buffer.should_warm(&mut new.gate, later, true).is_some());
    }

    #[tokio::test]
    async fn independent_tracks_and_rooms_for_the_same_viewer() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let camera = source("alice");
        let screen = VideoSource { track: "share".into(), ..camera.clone() };
        let other = VideoSource { room: uuid::Uuid::from_u128(13), call: uuid::Uuid::from_u128(14), ..camera.clone() };
        for (i, id) in [&camera, &screen, &other].into_iter().enumerate() {
            buffer.observe(id.clone(), MediaFrame::from_bytes(png(10 + i as u32, 10)),
                compute.clone(), Some(Arc::new(StubDescriber)), "image/png", 0);
        }
        assert_eq!(buffer.current_percepts(camera.room, &compute).len(), 2);
        assert_eq!(buffer.current_percepts(other.room, &compute).len(), 1);
        let views = buffer.look(uuid::Uuid::nil(), camera.room, LookScope::Source("alice".into()), LookFidelity::Full, &compute).await;
        assert_eq!(views.len(), 2);
        assert!(views.iter().all(|v| v.source == screen || v.source == camera));
        buffer.remove(&screen);
        assert_eq!(buffer.current_percepts(camera.room, &compute)[0].source, camera);
        assert_eq!(buffer.current_percepts(other.room, &compute)[0].source, other);
    }

    // what this catches: a mind handed the look with nothing to look at: no camera, one in another room, or one whose
    // call she has left; or kept from it while a camera of her room is before her.
    #[test]
    fn something_is_before_her_only_while_the_look_would_show_it() {
        use crate::media::perception_registry::audience;
        let (buffer, her) = (PerceptionBuffer::new(AMBIENT), uuid::Uuid::new_v4());
        let room = source("alice").room;
        assert!(!buffer.shows(her, room), "no camera yet");
        buffer.seed_frame_for_test(source("alice"), MediaFrame::from_bytes(png(10, 10)));
        assert!(buffer.shows(her, room) && !buffer.shows(her, uuid::Uuid::from_u128(13)), "of this room and no other");
        buffer.remove(&source("alice"));
        assert!(!buffer.shows(her, room));
        let call = uuid::Uuid::new_v4();
        let frame = MediaFrame::from_planes(camera(2).shoot(1, 128).unwrap(), call, "camera");
        buffer.seed_frame_for_test(VideoSource { call, ..source("alice") }, frame);
        assert!(!buffer.shows(her, room), "she is not in that call");
        audience::enters(call, her);
        assert!(buffer.shows(her, room));
        audience::leaves(call, her);
        assert!(!buffer.shows(her, room), "she left it, the frame still there");
    }

    // what this catches: remove drops a participant who left the call.
    #[tokio::test]
    async fn remove_drops_a_participant() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let describer: Arc<dyn FrameDescriber> = Arc::new(StubDescriber);
        buffer.observe(
            source("alice"),
            MediaFrame::from_bytes(png(10, 10)),
            compute,
            Some(describer),
            "image/png",
            0,
        );
        assert_eq!(buffer.len(), 1);
        buffer.remove(&source("alice"));
        assert!(buffer.is_empty());
    }

    // what this catches: the 30fps SAFETY guarantee, as a pure decision (no timing/spawn).
    // The first frame warms; further frames WITHIN the interval are gated even though they
    // are distinct content (the frame rate outruns the perception sample rate); once the
    // interval elapses the next warm is due again. This is what keeps a 30fps stream from
    // triggering 30 LLM describes/sec.
    #[test]
    fn warm_cadence_gates_within_the_interval_and_reopens_after() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut gate = WarmGate::default();

        // First ever frame → warms immediately; holds the in-flight flag.
        let flag = buffer.should_warm(&mut gate, 0, true).expect("first frame warms");
        // Simulate the warm completing so the in-flight guard is not what's under test.
        drop(flag);

        // A CHANGED frame 10ms later (30fps ≈ 33ms apart) → GATED by the MIN ceiling.
        assert!(
            buffer.should_warm(&mut gate, 10, true).is_none(),
            "a changed frame within the min ceiling is gated — perception samples, not mirrors, 30fps"
        );
        assert!(
            buffer
                .should_warm(&mut gate, AMBIENT_WARM_MIN_INTERVAL_MS - 1, true)
                .is_none(),
            "still within the min ceiling → still gated"
        );

        // Once the min ceiling elapses, a changed frame warms again.
        let flag2 = buffer
            .should_warm(&mut gate, AMBIENT_WARM_MIN_INTERVAL_MS, true)
            .expect("min ceiling elapsed + changed → warm is due");
        drop(flag2);
    }

    // what this catches: the BAND — "slow cadence, not NO cadence". Absent a change signal a
    // participant is NOT starved: it decays to the slow BASELINE floor (still warms every few
    // seconds), while a relevant change escalates it to the fast MIN ceiling.
    #[test]
    fn warm_cadence_is_a_band_change_escalates_static_decays_to_floor() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut gate = WarmGate::default();

        // First look happens regardless.
        buffer
            .should_warm(&mut gate, 0, false)
            .expect("first look");

        // STATIC (changed=false): gated until the SLOW baseline floor — but NOT forever.
        assert!(
            buffer
                .should_warm(&mut gate, AMBIENT_WARM_MIN_INTERVAL_MS, false)
                .is_none(),
            "static past the min ceiling is still gated — no change, don't spend a describe"
        );
        assert!(
            buffer
                .should_warm(&mut gate, AMBIENT_WARM_BASELINE_INTERVAL_MS - 1, false)
                .is_none(),
            "static within the baseline floor → still gated"
        );
        buffer
            .should_warm(&mut gate, AMBIENT_WARM_BASELINE_INTERVAL_MS, false)
            .expect("static past the baseline floor → STILL warms (slow cadence, not none)");

        // CHANGE escalates: a relevant change warms as soon as the MIN ceiling allows,
        // long before the baseline floor.
        let t = AMBIENT_WARM_BASELINE_INTERVAL_MS + AMBIENT_WARM_MIN_INTERVAL_MS;
        buffer
            .should_warm(&mut gate, t, true)
            .expect("change past the min ceiling → escalates, no need to wait for the floor");
    }

    // what this catches: never STACK a warm — while one is in flight, later observes are
    // gated even if the interval has elapsed, so a describe slower than the interval under
    // a fast stream cannot pile up concurrent inferences.
    #[test]
    fn warm_gate_never_stacks_an_in_flight_warm() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut gate = WarmGate::default();

        // Launch a warm and DON'T release it (simulates a describe still running).
        let _held = buffer.should_warm(&mut gate, 0, true).expect("first warms");

        // Even far past the interval, a second warm is refused while one is in flight.
        assert!(
            buffer
                .should_warm(&mut gate, AMBIENT_WARM_BASELINE_INTERVAL_MS * 100, true)
                .is_none(),
            "in-flight guard blocks stacking regardless of elapsed time"
        );

        // Once it completes, the next due tick warms again.
        drop(_held);
        assert!(
            buffer
                .should_warm(&mut gate, AMBIENT_WARM_BASELINE_INTERVAL_MS * 100, true)
                .is_some(),
            "warm reopens after the in-flight one finishes"
        );
    }

    fn camera(slots: u8) -> crate::media::frame_block::Camera {
        let size = std::num::NonZeroU32::new(16).zip(std::num::NonZeroU32::new(12)).unwrap();
        crate::media::frame_block::camera(continuum_frame::SourceId(1), size, slots).unwrap()
    }

    fn shot(camera: &mut crate::media::frame_block::Camera, seq: u64, luma: u8) -> MediaFrame {
        MediaFrame::from_planes(camera.shoot(seq, luma).unwrap(), uuid::Uuid::from_u128(12), "camera")
    }

    // what this catches: a window of history pinning the producer's slots. Only a source's newest frame
    // holds its planes; the frame it replaces keeps the thumbnail it warmed and gives its hold back, so a
    // two-slot camera keeps writing while the buffer's ring fills; and a cold cell of a frame whose planes
    // are gone is an error by name, never an empty image.
    #[tokio::test]
    async fn only_the_newest_frame_holds_planes_and_a_superseded_one_keeps_what_it_warmed() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = SharedCompute::new();
        let mut camera = camera(2);
        let first = shot(&mut camera, 1, 235);
        assert!(first.scaled(&compute, None, AMBIENT).await.is_ok());
        buffer.seed_frame_for_test(source("alice"), first);
        let selected = buffer.observations(source("alice").room, &LookScope::Everyone).pop().unwrap();
        assert!(buffer.head_planes(&selected, crate::media::CameraMoment::Exact).is_some());

        let second = shot(&mut camera, 2, 16);
        buffer.seed_frame_for_test(source("alice"), second);
        assert!(buffer.head_planes(&selected, crate::media::CameraMoment::Exact).is_none(), "a superseded frame's id is not a hold");
        let history: Vec<MediaFrame> = buffer.rings.lock()[&source("alice")].window(2).cloned().collect();
        let (head, superseded) = (&history[0], &history[1]);
        assert!(head.planes().is_some() && superseded.planes().is_none());
        assert!(superseded.scaled_if_ready(&compute, None, AMBIENT).is_some(), "the warmed thumbnail remains");
        let cold = superseded.scaled(&compute, None, DestSize { width: 4, height: 3 }).await;
        assert!(matches!(&*cold, Err(why) if why.contains("given back")), "{cold:?}");
        drop(history);

        for seq in 3..9 {
            let next = shot(&mut camera, seq, 16);
            buffer.seed_frame_for_test(source("alice"), next);
        }
        assert_eq!(camera.skipped_held(), 0, "every superseded frame gave its slot back");
    }

    // what this catches: a call frame shown in the wrong colours. Limited-range luma 235 with neutral chroma
    // is white and 16 is black through continuum-frame's matrix; the path this replaced wrote the samples
    // as if they were full range (235 stayed grey 235). The change fingerprint is the luma itself.
    #[tokio::test]
    async fn a_frame_held_as_planes_is_seen_in_its_own_colours() {
        let compute = SharedCompute::new();
        let mut camera = camera(2);
        for (seq, luma, rgb) in [(1, 235u8, [255u8, 255, 255]), (2, 16, [0, 0, 0])] {
            let frame = shot(&mut camera, seq, luma);
            let thumbnail = frame.scaled(&compute, None, AMBIENT).await;
            let picture = image::load_from_memory(thumbnail.as_ref().as_ref().unwrap()).unwrap().to_rgb8();
            assert_eq!((picture.width(), picture.height()), (AMBIENT.width, AMBIENT.height));
            assert!(picture.pixels().all(|pixel| pixel.0 == rgb), "luma {luma}");
            let signature = frame.signature(&compute).await;
            assert!(signature.as_ref().as_ref().unwrap().iter().all(|sample| *sample == luma));
        }
    }

    // what this catches: a track close that ends whatever its publication shows (regression for Fable's review
    // of #6560, d09e2844). A replaced forwarder's close, or an old connection's, arrives after its
    // replacement's first frame: the ring that already shows the next opening stays and the close is answered
    // as stale; the close of the opening shown ends that ring and no other track's. The two cameras are one
    // wire binding (source 1, generation 1), so only the opening tells them apart.
    #[test]
    fn a_track_close_ends_only_a_ring_that_shows_the_opening_it_names() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let (mut replaced, mut now) = (camera(2), camera(2));
        let track = source("alice");
        let share = || VideoSource { track: "share".into(), ..source("alice") };
        buffer.seed_frame_for_test(source("alice"), shot(&mut replaced, 1, 16));
        buffer.seed_frame_for_test(share(), MediaFrame::from_planes(replaced.shoot(2, 16).unwrap(), track.call, "share"));
        buffer.seed_frame_for_test(source("alice"), shot(&mut now, 1, 235));

        assert_eq!(buffer.close_track(track.call, &track.track, replaced.opening()), Close::Stale);
        assert_eq!(buffer.len(), 2, "the late close of the replaced opening ends nothing");
        assert_eq!(buffer.close_track(track.call, &track.track, now.opening()), Close::Ended);
        assert_eq!(buffer.rings.lock().keys().collect::<Vec<_>>(), [&share()], "only the closed track's ring went");
        assert_eq!(buffer.close_track(track.call, &track.track, now.opening()), Close::Unshown);
    }

    // What this catches: a valid camera observation reused from a different activity.
    #[test]
    fn another_activity_cannot_open_an_observed_camera() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut cam = camera(2);
        let track = source("alice");
        let room = track.room;
        buffer.seed_frame_for_test(track, shot(&mut cam, 1, 99));
        let view = buffer.observations(room, &LookScope::Everyone).pop().unwrap();
        assert!(matches!(
            view.watch_luma(uuid::Uuid::from_u128(2), uuid::Uuid::from_u128(99)),
            Err(crate::media::rings::RingRefused::WrongRoom)
        ));
    }

    // Normal ingest, with no async runtime. A native head must not launch
    // a thumbnail, signature or caption job just to make this frame addressable.
    #[test]
    fn native_heads_are_available_without_encoding_or_pinning_history() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let compute = Arc::new(SharedCompute::new());
        let mut camera = camera(2);
        let track = source("alice");
        let mut previous = None;
        for seq in 1..=9 {
            let y = if seq % 2 == 0 { 235 } else { 16 };
            let frame = shot(&mut camera, seq, y);
            let kept = track.clone();
            let shared = compute.clone();
            buffer.observe(kept, frame, shared, None, "", seq * 1000);
            let mut heads = buffer.current_percepts(track.room, &compute);
            assert_eq!(heads.len(), 1);
            let head = heads.pop().unwrap();
            assert!(head.has_any());
            assert!(head.thumbnail.is_none() && head.description.is_none());
            let observation = head.observation.unwrap();
            assert_eq!(observation.source(), &track);
            assert_eq!(buffer.head_planes(&observation, crate::media::CameraMoment::Exact).unwrap().0.plane(0).unwrap()[0], y);
            if let Some(old) = previous.replace(observation) {
                assert!(buffer.head_planes(&old, crate::media::CameraMoment::Exact).is_none());
            }
        }
        assert_eq!(camera.skipped_held(), 0);
    }

    #[test]
    fn select_one_publication_across_calls_without_holding_a_slot() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut camera = camera(5);
        let main = source("alice");
        let screen = VideoSource { track: "screen".into(), ..main.clone() };
        let other = VideoSource { call: uuid::Uuid::from_u128(41), ..main.clone() };
        let bob = source("bob");
        for (i, track) in [&other, &screen, &main, &bob].into_iter().enumerate() {
            let frame = MediaFrame::from_planes(
                camera.shoot(i as u64 + 1, 100).unwrap(), track.call, &track.track,
            );
            let kept = track.clone();
            buffer.seed_frame_for_test(kept, frame);
        }
        let room = main.room;
        let selected = buffer.observations(room, &LookScope::Track(screen.clone()));
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].source(), &screen);
        assert!(buffer.observations(uuid::Uuid::nil(), &LookScope::Track(main.clone())).is_empty());
        let alice = buffer.observations(room, &LookScope::Source("alice".into()));
        let sources: Vec<_> = alice.iter().map(Observation::source).collect();
        assert_eq!(sources, [&main, &screen, &other]);
        assert_eq!(buffer.observations(room, &LookScope::Everyone).len(), 4);
        buffer.remove(&screen);
        assert!(buffer.head_planes(&selected[0], crate::media::CameraMoment::Exact).is_none());
        assert!(buffer.observations(room, &LookScope::Track(screen)).is_empty());
    }

    #[tokio::test]
    async fn wire_look_cannot_expose_a_native_camera_outside_its_audience() {
        let buffer = PerceptionBuffer::new(AMBIENT);
        let mut camera = camera(2);
        let track = source("alice");
        let room = track.room;
        buffer.seed_frame_for_test(track, shot(&mut camera, 1, 120));
        let images = buffer.look(uuid::Uuid::nil(), room, LookScope::Everyone,
            LookFidelity::Full, &SharedCompute::new()).await;
        assert!(images.is_empty());
    }

    #[test]
    fn latest_cannot_rewind_while_a_mind_waits_for_dispatch() {
        use crate::media::CameraMoment::Latest;
        let buffer = PerceptionBuffer::new(AMBIENT);
        let track = source("alice");
        let mut cam = camera(3);
        let delayed = shot(&mut cam, 3, 16);
        buffer.seed_frame_for_test(track.clone(), shot(&mut cam, 4, 80));
        let view = buffer.observations(track.room, &LookScope::Everyone).pop().unwrap();
        assert!(buffer.head_planes(&view, Latest).is_some());
        buffer.seed_frame_for_test(track.clone(), delayed);
        assert!(buffer.head_planes(&view, Latest).is_none());
        buffer.seed_frame_for_test(track, shot(&mut cam, 5, 99));
        assert!(buffer.head_planes(&view, Latest).is_some());
    }

    #[test]
    fn a_notice_can_prompt_a_later_glance_but_cannot_substitute_it_for_evidence() {
        use crate::media::{CameraMoment::{Exact, Latest}, rings::Publication, noticing::SampleRef};
        let buffer = PerceptionBuffer::new(AMBIENT);
        let track = source("alice");
        let mut cam = camera(2);
        buffer.seed_frame_for_test(track.clone(), shot(&mut cam, 3, 16));
        let view = buffer.observations(track.room, &LookScope::Everyone).pop().unwrap();
        let id = view.surface.id;
        let mut sample = SampleRef {
            of: Publication { activity: track.call, channel: Arc::clone(&track.track) },
            opening: cam.opening(),
            source: id.source, generation: id.generation, seq: id.seq,
            captured_at: view.surface.captured_at, full_frame: true,
        };
        assert!(view.matches_sample(&sample, Exact));
        assert_eq!(buffer.matching_head(&sample, Exact).unwrap().surface.id, id);
        sample.full_frame = false;
        assert!(!view.matches_sample(&sample, Exact));
        sample.full_frame = true;
        buffer.seed_frame_for_test(track.clone(), shot(&mut cam, 4, 80));
        let next = buffer.observations(track.room, &LookScope::Everyone).pop().unwrap();
        assert!(next.matches_sample(&sample, Latest));
        assert!(buffer.matching_head(&sample, Exact).is_none());
        assert_eq!(buffer.matching_head(&sample, Latest).unwrap().surface.id, next.surface.id);
        assert!(!next.matches_sample(&sample, Exact));
        sample.seq = continuum_frame::CaptureSeq(next.surface.id.seq.0 + 1);
        assert!(!next.matches_sample(&sample, Latest));
        sample.seq = id.seq;
        let mut replacement = camera(2);
        buffer.seed_frame_for_test(track.clone(), shot(&mut replacement, 5, 99));
        let after = buffer.observations(track.room, &LookScope::Everyone).pop().unwrap();
        assert!(!after.matches_sample(&sample, Latest));
        assert!(buffer.matching_head(&sample, Latest).is_none());
    }

/// What a mind may look at: only what she has open now, whatever her buffer still holds.
mod granted {
    use super::*;
    use crate::media::openings::{Attendance, ChannelKind, Offered, Wanted, Wants, OPENED};
    use crate::media::perception_registry::{attendance, audience};
    use crate::media::rings::Publication;
    use continuum_flow::dataflow::{state, OwnerId, Provenance, Publisher, RunId, StageId, StageIncarnation};
    use uuid::Uuid;

    /// A mind in the call of `desk`, who says what she has open as her senses do.
    struct Mind {
        id: Uuid,
        wants: Wants,
        said: Publisher<Openings>,
        times: u64,
        buffer: PerceptionBuffer,
        desk: VideoSource,
    }

    impl Mind {
        fn in_a_call() -> Self {
            let id = Uuid::new_v4();
            let desk = VideoSource { room: Uuid::new_v4(), call: Uuid::new_v4(), ..source("joel") };
            audience::enters_call(desk.call, id, desk.room);
            let mut wants = Wants::of_mind("viewer".into());
            wants.members(&[desk.room]);
            let (said, opened) = state(OPENED);
            let buffer = PerceptionBuffer::new(AMBIENT);
            buffer.opens_by(opened);
            Self { id, wants, said, times: 0, buffer, desk }
        }

        /// Her senses say what is open to her of the desk's camera, as `camera` offers it, its newest frame `newest`.
        fn says(&mut self, camera: Opening, newest: Option<continuum_frame::CaptureTime>) {
            let of = Publication { activity: self.desk.call, channel: Arc::clone(&self.desk.track) };
            let offered = Offered { of, kind: ChannelKind::Camera, opening: camera, newest };
            let id = self.id;
            let open = self.wants.of(|call| attendance(call, id), [&offered]);
            self.times += 1;
            let incarnation = StageIncarnation { stage: StageId::named("openings"), owner: OwnerId(id), epoch: 1 };
            self.said.publish(open, Provenance { by: RunId { incarnation, seq: self.times }, from: Vec::new() });
        }

        /// How many pictures a look at everyone in the desk's room gives her, and how many cameras she is told of.
        async fn sees(&self) -> (usize, usize) {
            let looked = self.buffer.look(self.id, self.desk.room, LookScope::Everyone, LookFidelity::Full, &SharedCompute::new()).await;
            (looked.len(), self.buffer.sources_for(self.id).len())
        }

        fn shows(&self, frame: MediaFrame) {
            self.buffer.seed_frame_for_test(self.desk.to_owned(), frame);
        }

        fn camera_is(&mut self, open: bool) {
            let desk = Wanted::One(ChannelKind::Camera, Arc::clone(&self.desk.track));
            let chose = if open { self.wants.open(self.desk.room, desk) } else { self.wants.close(self.desk.room, &desk) };
            chose.expect("test: she is in the room");
        }
    }

    // what this catches (Codex on #6676): being in the call and still holding the bytes taken for the camera being open.
    // Closed, its last frame is held and not shown; opened again, only what was captured since is hers.
    #[tokio::test]
    async fn a_camera_she_closed_is_not_seen_though_its_frame_is_held() {
        let (mut mind, mut cam) = (Mind::in_a_call(), camera(4));
        mind.says(cam.opening(), None);
        let first = shot(&mut cam, 1, 80);
        let at = first.planes().expect("test: a camera's frame").frame().desc.captured_at;
        mind.shows(first);
        assert_eq!(mind.sees().await, (1, 1), "open: she sees it");
        mind.camera_is(false);
        mind.says(cam.opening(), Some(at));
        assert_eq!((mind.sees().await, mind.buffer.len()), ((0, 0), 1), "closed: held, and not hers");
        mind.camera_is(true);
        mind.says(cam.opening(), Some(at));
        assert_eq!(mind.sees().await, (0, 0), "opened again: the frame from before is still not hers");
        mind.shows(shot(&mut cam, 2, 90));
        assert_eq!(mind.sees().await, (1, 1), "the next one is");
    }

    // what this catches: a camera that took a closed one's name shown under the grant to the first, or the first's last
    // frame shown under the grant to the second.
    #[tokio::test]
    async fn a_frame_is_seen_only_under_the_opening_it_came_from() {
        let (mut mind, mut first, mut second) = (Mind::in_a_call(), camera(3), camera(3));
        mind.says(first.opening(), None);
        mind.shows(shot(&mut first, 1, 80));
        mind.says(second.opening(), None);
        assert_eq!(mind.sees().await, (0, 0), "the first one's frame, the second's grant");
        mind.shows(shot(&mut second, 1, 90));
        assert_eq!(mind.sees().await, (1, 1));
    }

    // what this catches: a grant that outlives her place in the call, or the senses that said it.
    #[tokio::test]
    async fn leaving_the_call_or_stopping_ends_every_grant() {
        let (mut mind, mut cam) = (Mind::in_a_call(), camera(3));
        assert!(Attendance::room_only(mind.desk.room) != attendance(mind.desk.call, mind.id), "a call's place, not a room's");
        mind.shows(shot(&mut cam, 1, 80));
        assert_eq!(mind.sees().await, (0, 0), "nothing said yet: nothing is open");
        mind.says(cam.opening(), None);
        assert_eq!(mind.sees().await, (1, 1));
        audience::leaves(mind.desk.call, mind.id);
        assert_eq!(mind.sees().await, (0, 0), "she left");
        audience::enters_call(mind.desk.call, mind.id, mind.desk.room);
        assert_eq!(mind.sees().await, (0, 0), "back, and what was open was open to her last visit");
        mind.says(cam.opening(), None);
        assert_eq!(mind.sees().await, (1, 1));
        let Mind { said, buffer, id, .. } = mind;
        drop(said);
        assert!(buffer.sources_for(id).is_empty(), "her senses stopped");
    }
}
