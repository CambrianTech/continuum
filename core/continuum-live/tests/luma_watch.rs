//! Separate process because the live audience belongs to the node and installs once.
use continuum_blocks::{fixtures::Pages, TierKind};
use continuum_frame::{CaptureSeq, CaptureTime, Generation, LumaEntry, LumaGeometry, SourceId};
use continuum_frame_block::{
    fixture::Camera,
    luma::{AnnouncedLuma, LumaWriter, NewLumaRing},
};
use continuum_live::media::{
    frame_block::open_luma,
    install_audience,
    luma_ring::{LumaRings, LumaWindow},
    rings::{Ask, OpenedRing, Publication, RingRefused},
};
use std::{
    future::Future,
    num::{NonZeroU16, NonZeroU32},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context, Poll, Waker},
    time::Duration,
};
use uuid::Uuid;

#[tokio::test]
async fn one_camera_two_clocks_and_a_withdrawn_listener() {
    let call = Uuid::from_u128(1);
    let fast = Uuid::from_u128(2);
    let slow = Uuid::from_u128(3);
    let admitted = Arc::new(AtomicBool::new(true));
    let member = admitted.clone();
    assert!(install_audience(move |room, viewer| {
        room == call && (viewer == fast || (viewer == slow && member.load(Ordering::Acquire)))
    }));
    let of = Publication {
        activity: call,
        channel: "door".into(),
    };
    let ask = |viewer| Ask {
        reader: viewer,
        of: of.clone(),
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
        of.clone(),
        OpenedRing {
            reader,
            per_second: 5,
            opened_by: opening,
        },
    );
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
    admitted.store(false, Ordering::Release);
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
}
