#![cfg(test)]
//! A camera with one frame in it, and whether views that crossed a wire are its pictures: for the lane that sends them.

use super::{carried::Arriving, Inputs};
use continuum_frame::{FrameView, Region, SourceId};
use continuum_frame_block::{delivery::{Binding, Consumption}, fixture::Camera, Acquired, CameraViews, FrameSource, Lease, Unacquired};
use continuum_host::mapped_region::MappedRegion;
use std::num::NonZeroU32;
use uuid::Uuid;

struct Held {
    lease: Lease<MappedRegion>,
    audience: Binding<(Uuid, Uuid)>,
    noticed: Consumption,
}

impl FrameSource for Held {
    fn opening_live(&self) -> bool { true }

    fn acquire(&self, viewer: Uuid, room: Uuid) -> Result<Acquired, Unacquired> {
        let permit = self.audience.permit(&(viewer, room)).ok_or(Unacquired::Audience)?.tracked(&self.noticed);
        let surface = self.lease.frame().desc;
        let (hold, framed) = self.lease.clone().for_fit(Region::WHOLE) // cold: a test's lease, a handle each look
           .map_err(|_| Unacquired::Unfit)?;
        let view = FrameView { surface, region: Region::WHOLE, size: surface.size };
        Ok(Acquired { view, framed, hold: Box::new(hold), permit })
    }
}

/// A camera `viewer` may see in `room`, and her notice of its frame.
pub(crate) fn seen_camera(viewer: Uuid, room: Uuid) -> (CameraViews, Consumption) {
    let side = |pixels| NonZeroU32::new(pixels).expect("test: a size");
    let mut camera = Camera::new(SourceId(7), (side(64), side(48)), 2).expect("test: a camera");
    let lease = camera.shoot(3, 200).expect("test: a frame");
    let noticed = Consumption::default();
    let held = Held { lease, audience: Binding::new((viewer, room)), noticed: noticed.clone() }; // cold: the test's own hold of the notice
    (CameraViews::new(viewer, room, vec![Box::new(held) as Box<dyn FrameSource>].into()), noticed)
}

/// `arrived` shows `(viewer, room)` the pictures of `camera`, at the message she looked from; its turn then reads them
/// when `reads`. That the pixels are the same is the wire's own proof (`continuum_frame_block::carried`).
pub(crate) fn shown(camera: &CameraViews, arrived: &Arriving, (viewer, room): (Uuid, Uuid), reads: bool) {
    let Inputs::Camera { scope, views } = &arrived.frames.inputs else { panic!("test: a camera's views arrive as a camera's") };
    assert_eq!((scope.viewer, scope.room, arrived.frames.message, arrived.frames.blank), (viewer, room, 0, false));
    assert_eq!(views.len(), camera.views().len());
    for (sent, shown) in camera.views().iter().zip(views.iter()) {
        let sent = sent.acquire(viewer, room).expect("test: her camera");
        let shown = shown.acquire(viewer, room).expect("test: her view");
        assert_eq!((shown.view.surface, shown.view.size), (sent.view.surface, sent.view.size));
        if reads {
            shown.permit.consumed();
        }
    }
}
