#![cfg(test)]

use crate::media::{
    frame_block::open_luma,
    luma_ring::{LumaRings, LumaWindow},
    perception_registry::audience,
    rings::{Ask, OpenedRing, Publication, RingRefused},
};
use continuum_blocks::{fixtures::Pages, TierKind};
use continuum_frame::{CaptureSeq, CaptureTime, Generation, LumaEntry, LumaGeometry, SourceId};
use continuum_frame_block::{
    fixture::Camera,
    luma::{AnnouncedLuma, LumaWriter, NewLumaRing},
};
use std::{
    future::Future,
    num::{NonZeroU16, NonZeroU32},
    task::{Context, Poll, Waker},
    time::Duration,
};
use uuid::Uuid;

// What this catches: one viewer advances another's cursor, pins history, or gets pixels after leaving.
#[tokio::test]
async fn one_camera_two_clocks_and_a_withdrawn_listener() {
    let (call, fast, slow) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    audience::enters(call, fast);
    audience::enters(call, slow);
    let publication = || Publication {
        activity: call,
        channel: "door".into(),
    };
    let ask = |viewer| Ask {
        reader: viewer,
        of: publication(),
    };
    let geometry = LumaGeometry {
        width: NonZeroU16::new(4).unwrap(),
        height: NonZeroU16::new(2).unwrap(),
        slots: NonZeroU16::new(2).unwrap(),
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shared");
    let source = SourceId(7);
    let generation = Generation(1);
    let mut writer = LumaWriter::create(NewLumaRing {
        path: path.clone(),
        source,
        generation,
        geometry,
    })
    .unwrap();
    let reader = open_luma(
        &Pages(TierKind::Ram),
        &AnnouncedLuma {
            path,
            source,
            generation,
            geometry,
        },
    )
    .unwrap();
    let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).unwrap();
    let camera = Camera::new(source, size, 1).unwrap();
    let opening = camera.opening();
    let rings = LumaRings::default();
    rings.open(
        publication(),
        OpenedRing {
            reader,
            per_second: 5,
            opened_by: opening,
            clock: (),
        },
    );
    let of = publication();
    let mut send = |seq| {
        let entry = LumaEntry {
            seq: CaptureSeq(seq),
            captured_at: CaptureTime(seq * 200_000),
            full_frame: false,
        };
        let note = writer.push(entry, |y| y.fill(seq as u8)).unwrap();
        assert!(rings.note(&of, opening, note));
    };
    let mut a = rings.watch(ask(fast), opening).unwrap();
    let mut b = rings.watch(ask(slow), opening).unwrap();
    let every = Duration::ZERO;
    let sparse = Duration::from_millis(400);
    send(1);
    {
        let left = a.next(every).await.unwrap();
        let right = b.next(sparse).await.unwrap();
        assert!(std::ptr::eq(left.luma(), right.luma()));
    }
    send(2);
    assert_eq!(a.next(every).await.unwrap().entry().seq, CaptureSeq(2));
    {
        let mut waiting = std::pin::pin!(b.next(sparse));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(waiting.as_mut().poll(&mut cx).is_pending());
        send(3);
        send(4);
        let Poll::Ready(Ok(latest)) = waiting.as_mut().poll(&mut cx) else {
            panic!("the delayed reader should coalesce to the newest capture");
        };
        assert_eq!(latest.entry().seq, CaptureSeq(4));
    }
    let history = LumaWindow {
        interval: CaptureTime(0)..=CaptureTime(800_000),
        spacing: every,
        most: 2,
    };
    let mut glance = rings.glance(ask(slow), &history).unwrap();
    assert_eq!(
        rings.sample(&mut glance).unwrap().unwrap().entry().seq,
        CaptureSeq(3)
    );
    audience::leaves(call, slow);
    assert!(matches!(
        rings.sample(&mut glance),
        Err(RingRefused::NotInAudience)
    ));
    send(5);
    assert!(matches!(
        b.next(sparse).await,
        Err(RingRefused::NotInAudience)
    ));
    assert_eq!(a.next(every).await.unwrap().entry().seq, CaptureSeq(5));
    rings.close(&of, opening);
    assert!(matches!(a.next(every).await, Err(RingRefused::NoRing)));
    audience::leaves(call, fast);
}

// What this catches: 196 subscriptions must not become 196 surfaces, a slow reader
// holding one slot must not stall production and revoking one viewer must leave the rest running.
#[tokio::test]
async fn fourteen_cameras_each_produce_once_for_fourteen_independent_viewers() {
    let call = Uuid::new_v4();
    let viewers = [(); 14].map(|_| Uuid::new_v4());
    for viewer in viewers {
        audience::enters(call, viewer);
    }
    let rings = LumaRings::default();
    let dir = tempfile::tempdir().unwrap();
    let geometry = LumaGeometry {
        width: NonZeroU16::new(160).unwrap(),
        height: NonZeroU16::new(90).unwrap(),
        slots: NonZeroU16::new(3).unwrap(),
    };
    let size = NonZeroU32::new(160).zip(NonZeroU32::new(90)).unwrap();
    let mut channels = Vec::new();
    let mut mapped = 0;
    for index in 0..14u32 {
        let source = SourceId(index + 1);
        let generation = Generation(1);
        let path = dir.path().join(index.to_string());
        let writer = LumaWriter::create(NewLumaRing {
            path: path.clone(),
            source,
            generation,
            geometry,
        })
        .unwrap();
        mapped += path.metadata().unwrap().len();
        let reader = open_luma(
            &Pages(TierKind::Ram),
            &AnnouncedLuma {
                path,
                source,
                generation,
                geometry,
            },
        )
        .unwrap();
        let camera = Camera::new(source, size, 1).unwrap();
        let opening = camera.opening();
        let of = || Publication {
            activity: call,
            channel: index.to_string().into(),
        };
        rings.open(
            of(),
            OpenedRing {
                reader,
                per_second: 5,
                opened_by: opening,
                clock: (),
            },
        );
        let watches =
            viewers.map(|viewer| rings.watch(Ask { reader: viewer, of: of() }, opening).unwrap());
        channels.push((camera, of(), writer, watches));
    }
    let mut produced = 0;
    let mut delivered = [0; 14];
    let mut revoked = 0;
    let mut changed = 0;
    let mut oldest = None;
    let mut cx = Context::from_waker(Waker::noop());
    for seq in 1..=30u64 {
        if seq == 16 {
            audience::leaves(call, viewers[12]);
        }
        for (i, (camera, of, writer, watches)) in channels.iter_mut().enumerate() {
            let entry = LumaEntry {
                seq: CaptureSeq(seq),
                captured_at: CaptureTime(seq * 200_000),
                full_frame: false,
            };
            let note = writer
                .push(entry, |y| {
                    produced += 1;
                    y.fill(i as u8);
                    if i == 4 && seq >= 16 {
                        y[321..329].fill(200);
                    }
                })
                .unwrap();
            assert!(rings.note(of, camera.opening(), note));
            let Poll::Ready(Ok(reference)) =
                std::pin::pin!(watches[0].next(Duration::ZERO)).poll(&mut cx)
            else {
                panic!("published capture unavailable")
            };
            assert_eq!(reference.entry().seq, entry.seq);
            delivered[0] += 1;
            for (j, watch) in watches.iter_mut().enumerate().skip(1) {
                let stride = if j == 13 { 29 } else { 1 + j as u64 % 3 };
                if (seq - 1) % stride != 0 {
                    continue;
                }
                let Poll::Ready(seen) =
                    std::pin::pin!(watch.next(Duration::from_millis(200 * stride))).poll(&mut cx)
                else {
                    panic!("eligible capture lost for reader {j} at {seq}")
                };
                if j == 12 && seq >= 16 {
                    assert!(matches!(seen, Err(RingRefused::NotInAudience)));
                    revoked += 1;
                    continue;
                }
                let seen = seen.unwrap();
                assert_eq!(seen.entry().seq, entry.seq);
                assert!(std::ptr::eq(reference.luma(), seen.luma()));
                assert_eq!(seen.luma()[320], i as u8);
                if i == 4 && seq >= 16 {
                    assert_eq!(seen.luma()[321], 200);
                    changed += 1;
                } else {
                    assert_eq!(seen.luma()[321], i as u8);
                }
                delivered[j] += 1;
                if (i, j, seq) == (4, 13, 1) {
                    oldest = Some(seen);
                }
            }
        }
    }
    assert_eq!(produced, 420);
    assert_eq!(revoked, 210);
    assert_eq!(
        delivered,
        [420, 210, 140, 420, 210, 140, 420, 210, 140, 420, 210, 140, 210, 28]
    );
    let oldest = oldest.unwrap();
    assert_eq!(oldest.entry().seq, CaptureSeq(1));
    assert!(oldest.luma().iter().all(|&y| y == 4));
    assert_eq!(channels[4].2.skipped_held(), 0);
    let layout =
        continuum_frame::LumaLayout::new(geometry, continuum_host::page::size().unwrap()).unwrap();
    assert_eq!(mapped, 14 * layout.slots().len() as u64);
    assert_eq!(changed, 94);

    for viewer in viewers {
        audience::leaves(call, viewer);
    }
}
