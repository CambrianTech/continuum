//! A camera view that leaves this node: the frame a consumer here would have read where it lies, written once into
//! the message that asks a peer to look, and read there from memory that peer claimed for it.
//!
//! The sender acquires as any consumer does ([`FrameSource::acquire`]: the newest frame, its audience checked then),
//! writes the held range as it lies, and keeps nothing. The receiver's [`Arrived`] is a [`FrameSource`] like a camera
//! of its own, so nothing past it knows the frame crossed a wire. Bytes only: no JSON, no image encoding.
//!
//! Everything read here came from another node: the header is parsed by name (`header::parse_frame`), the planes are
//! proven inside the bytes that arrived (`HostPlanes::new`), and no memory is claimed before both.

use continuum_blocks::{Region as Memory, RegionRefusal, Regions};
use continuum_frame::{Edges, FrameView, HostPlanes, PlaneSpan, PlanesError, Region, RegionError, SourceId};
use continuum_pass::{fit::Framed, Addressed, Hold, Kept, OpeningOwner};
use std::num::NonZeroU32;
use std::sync::Arc;
use uuid::Uuid;

use crate::{delivery::Binding, header, hold, Acquired, BlockError, BlockFrame, CameraViews, FrameSource, Slot, Unacquired};

/// Why a frame was not written for a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Uncarried {
    #[error("the viewer may no longer see this camera")]
    Withdrawn,
    #[error("the frame's planes are not the ones its layout has")]
    Planes,
}

/// Why bytes from a peer are not a frame, or could not be held here.
#[derive(Debug, thiserror::Error)]
pub enum Unarrived {
    #[error("the message ends inside a frame")]
    Short,
    #[error(transparent)]
    Header(#[from] BlockError),
    #[error(transparent)]
    Planes(#[from] PlanesError),
    #[error(transparent)]
    Part(#[from] RegionError),
    #[error("a view has no zero dimension")]
    Empty,
    #[error("no memory for the frame: {0}")]
    Memory(#[from] RegionRefusal),
}

impl Acquired {
    /// Append this frame to `out`. The permit is read here, last: a frame withdrawn since it was acquired stays here.
    pub fn carry_into(&self, out: &mut Vec<u8>) -> Result<(), Uncarried> {
        let surface = self.view.surface;
        let size = (surface.size.0.get(), surface.size.1.get());
        let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
        let planes = self.framed.planes();
        for (index, (span, plane)) in spans.iter_mut().zip(planes.iter().flatten()).enumerate() {
            let shape = surface.pixels.plane_shape(index, size).ok_or(Uncarried::Planes)?;
            *span = PlaneSpan { offset: u64::from(plane.offset), stride: plane.stride.get(), rows: shape.rows };
        }
        let spans = spans.get(..surface.pixels.planes()).ok_or(Uncarried::Planes)?;
        let frame = BlockFrame::new(surface, Slot(0), spans).ok_or(Uncarried::Planes)?;
        let mut head = Vec::new();
        header::encode_frame_into(&mut head, &frame);
        let held = self.hold.view();
        let (bytes, edges) = (held.bytes(), self.view.region.edges());
        if !self.permit.current() {
            return Err(Uncarried::Withdrawn);
        }
        out.reserve(FIXED + head.len() + bytes.len());
        out.push(head.len() as u8); // a header is under 100 bytes: `header::FRAME_HEAD` and three spans
        out.extend_from_slice(&head);
        out.extend_from_slice(&surface.id.source.0.to_le_bytes());
        for edge in [edges.left, edges.top, edges.right, edges.bottom] {
            out.extend_from_slice(&edge.to_le_bytes());
        }
        out.extend_from_slice(&self.view.size.0.get().to_le_bytes());
        out.extend_from_slice(&self.view.size.1.get().to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
        Ok(())
    }
}

/// What a carried frame has besides its header and its planes.
const FIXED: usize = 1 + 4 + 4 * 4 + 2 * 4 + 8;

/// A frame a peer sent, in this node's own memory.
pub struct Arrived {
    view: FrameView,
    framed: Framed,
    memory: Arc<Addressed<Memory>>,
    bytes: usize,
}

impl Arrived {
    /// The next frame of `rest`, which is left at what follows it. Its memory is claimed on `regions`.
    pub fn read(rest: &mut &[u8], regions: &dyn Regions) -> Result<Self, Unarrived> {
        let [head] = take(rest)?;
        let head = split(rest, usize::from(head))?;
        let sent = header::parse_frame(0, head)?;
        let mut surface = sent.desc;
        surface.id.source = SourceId(u32::from_le_bytes(take(rest)?));
        let mut edge = || take(rest).map(f32::from_le_bytes);
        let region = Region::new(Edges { left: edge()?, top: edge()?, right: edge()?, bottom: edge()? })?;
        let mut side = || NonZeroU32::new(u32::from_le_bytes(take(rest)?)).ok_or(Unarrived::Empty);
        let size = (side()?, side()?);
        let bytes = usize::try_from(u64::from_le_bytes(take(rest)?)).map_err(|_| Unarrived::Short)?;
        let bytes = split(rest, bytes)?;
        let planes = HostPlanes::new(&surface, sent.spans(), bytes.len() as u64)?;
        let framed = hold::framed(&surface, planes.spans(), 0, region).map_err(|_| Unarrived::Short)?;
        let mut memory = regions.working(bytes.len())?;
        memory.as_mut_slice().get_mut(..bytes.len()).ok_or(Unarrived::Short)?.copy_from_slice(bytes);
        Ok(Self { view: FrameView { surface, region, size }, framed, memory: Arc::new(Addressed::new(memory)), bytes: bytes.len() })
    }
}

/// Frames a peer sent for one viewer in one room, as the views of that viewer's turn here. Its permits hold while a
/// clone of what this returns does: a turn that ends, or is cancelled, ends them.
pub fn arrived(viewer: Uuid, room: Uuid, frames: Vec<Arrived>) -> CameraViews {
    let audience = Arc::new(Binding::new((viewer, room)));
    let shown = |frame| Box::new(Shown { frame, audience: Arc::clone(&audience) }) as Box<dyn FrameSource>;
    CameraViews::new(viewer, room, frames.into_iter().map(shown).collect())
}

struct Shown {
    frame: Arrived,
    audience: Arc<Binding<(Uuid, Uuid)>>,
}

impl FrameSource for Shown {
    fn acquire(&self, viewer: Uuid, room: Uuid) -> Result<Acquired, Unacquired> {
        let permit = self.audience.permit(&(viewer, room)).ok_or(Unacquired::Audience)?;
        let Arrived { view, framed, memory, bytes } = &self.frame;
        // SAFETY: the opening is the region this keeper holds, at one address for its life, and nobody writes it:
        // `Arrived::read` filled it before it was shared, and an `Arc` lends no exclusive borrow.
        let kept = unsafe { Kept::addressed(Holder(Arc::clone(memory)), 0..*bytes) }.map_err(|_| Unacquired::Unfit)?;
        Ok(Acquired { view: *view, framed: *framed, hold: Box::new(kept), permit })
    }
}

struct Holder(Arc<Addressed<Memory>>);

impl OpeningOwner for Holder {
    type Memory = Memory;
    fn addressed(&self) -> &Addressed<Memory> {
        &self.0
    }
}

fn split<'a>(rest: &mut &'a [u8], len: usize) -> Result<&'a [u8], Unarrived> {
    let (taken, left) = rest.split_at_checked(len).ok_or(Unarrived::Short)?;
    *rest = left;
    Ok(taken)
}

fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N], Unarrived> {
    split(rest, N)?.try_into().map_err(|_| Unarrived::Short)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Camera;
    use continuum_blocks::{fixtures::Pages, TierKind};

    const VIEWER: Uuid = Uuid::from_u128(5);
    const ROOM: Uuid = Uuid::from_u128(9);

    fn seen(luma: u8, audience: &Binding<()>) -> Acquired {
        let side = |pixels| NonZeroU32::new(pixels).expect("test: a size");
        let mut camera = Camera::new(SourceId(7), (side(231), side(183)), 2).expect("test: a camera");
        let lease = camera.shoot(3, luma).expect("test: a frame");
        let surface = lease.frame().desc;
        let region = Region::new(Edges { left: 0.25, top: 0.0, right: 1.0, bottom: 0.5 }).expect("test: a part");
        let (hold, framed) = lease.for_fit(region).expect("test: it fits");
        let view = FrameView { surface, region, size: (side(200), side(90)) };
        Acquired { view, framed, hold: Box::new(hold), permit: audience.permit(&()).expect("test: allowed") }
    }

    // what this catches: a peer shown another picture than the one she chose: other bytes, planes, part or size, or a
    // second view read from where the first did not end.
    #[test]
    fn a_view_arrives_as_it_was_sent_and_is_acquired_like_a_camera() {
        let audience = Binding::new(());
        let sent = [seen(40, &audience), seen(200, &audience)];
        let mut wire = Vec::new();
        sent.iter().for_each(|frame| frame.carry_into(&mut wire).expect("test: it is carried"));
        let mut rest = wire.as_slice();
        let frames = sent.iter().map(|_| Arrived::read(&mut rest, &Pages(TierKind::Ram)).expect("test: it arrives")).collect();
        assert!(rest.is_empty());
        let views = arrived(VIEWER, ROOM, frames);
        for (sent, shown) in sent.iter().zip(views.views().iter()) {
            let got = shown.acquire(VIEWER, ROOM).expect("test: she sees it");
            assert_eq!((got.view, got.framed), (sent.view, sent.framed));
            assert!(got.hold.view().bytes() == sent.hold.view().bytes(), "other pixels arrived");
        }
    }

    // what this catches: a picture sent for one mind in one room read by another, or read after her turn ended.
    #[test]
    fn it_is_hers_in_that_room_while_her_turn_lasts() {
        let audience = Binding::new(());
        let mut wire = Vec::new();
        seen(40, &audience).carry_into(&mut wire).expect("test: it is carried");
        let frame = Arrived::read(&mut wire.as_slice(), &Pages(TierKind::Ram)).expect("test: it arrives");
        let views = arrived(VIEWER, ROOM, vec![frame]);
        let shown = &views.views()[0];
        assert_eq!(shown.acquire(ROOM, ROOM).err(), Some(Unacquired::Audience));
        assert_eq!(shown.acquire(VIEWER, VIEWER).err(), Some(Unacquired::Audience));
        let permit = shown.acquire(VIEWER, ROOM).expect("test: she sees it").permit;
        assert!(permit.current());
        drop(views);
        assert!(!permit.current());
    }

    // what this catches: a camera closed between the choice and the send whose frame leaves anyway.
    #[test]
    fn a_withdrawn_frame_is_never_written() {
        let audience = Binding::new(());
        let frame = seen(40, &audience);
        drop(audience);
        let mut wire = Vec::new();
        assert_eq!(frame.carry_into(&mut wire), Err(Uncarried::Withdrawn));
        assert!(wire.is_empty());
    }

    // what this catches: a peer's bytes that end early, or name planes outside what arrived, read past their end.
    #[test]
    fn bytes_that_are_not_a_whole_frame_are_refused() {
        let audience = Binding::new(());
        let mut wire = Vec::new();
        seen(40, &audience).carry_into(&mut wire).expect("test: it is carried");
        for cut in 0..wire.len() {
            assert!(Arrived::read(&mut &wire[..cut], &Pages(TierKind::Ram)).is_err(), "{cut} bytes were a frame");
        }
        let head = usize::from(wire[0]);
        wire[head - 7..head - 3].fill(0xff); // the last plane's stride
        assert!(matches!(Arrived::read(&mut wire.as_slice(), &Pages(TierKind::Ram)), Err(Unarrived::Planes(_))));
    }
}
