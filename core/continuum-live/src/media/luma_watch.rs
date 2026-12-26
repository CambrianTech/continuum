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
