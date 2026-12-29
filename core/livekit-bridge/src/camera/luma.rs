//! The fast observation of a camera shares the full frame's publication and
//! capture clock. The reducer writes directly into the ring under a write hold.
use super::{Camera, Layout, Outbound};
use continuum_bridge_protocol::MediaKind;
use continuum_frame::{LumaDemand, LumaEntry, LumaGeometry, Rotation};
use continuum_frame_block::{
    header,
    luma::{AnnouncedLuma, LumaOpen, LumaWriter},
};
use std::{io, num::{NonZeroU16, NonZeroU32}};

use continuum_pass::luma::{LumaFrom, LumaPlan};
pub(super) struct Ring {
    pub(super) writer: LumaWriter,
    plan: LumaPlan,
    /// What the plan writes: the size of every entry until the layout changes.
    size: (NonZeroU16, NonZeroU16),
}

/// How a frame of `layout` is reduced, and to what size: never more than the frame has.
fn reduction(demand: LumaDemand, layout: Layout) -> io::Result<(LumaPlan, LumaGeometry)> {
    let to = demand
        .fit(layout.size.0.get(), layout.size.1.get(), layout.rotation)
        .ok_or_else(|| io::Error::other("invalid luma geometry"))?
        .geometry;
    let plan = LumaPlan::new(
        LumaFrom {
            size: layout.size,
            stride: NonZeroU32::new(layout.strides[0]).ok_or_else(|| io::Error::other("empty camera plane"))?,
            turn: layout.rotation,
            range: layout.pixels.yuv().ok_or_else(|| io::Error::other("missing luma plane"))?.range,
        },
        (to.width.into(), to.height.into()),
    )
    .map_err(io::Error::other)?;
    Ok((plan, to))
}

/// The ring a camera of `layout` needs for its life: as large as an entry of its publisher's full size, when it can raise
/// to it.
pub(super) fn shape(demand: LumaDemand, layout: Layout, offered: (u32, u32)) -> io::Result<LumaGeometry> {
    let (_, own) = reduction(demand, layout)?;
    let full = layout.offered(offered).and_then(|(w, h)| demand.fit(w.get(), h.get(), Rotation::R0));
    Ok(full.map(|full| full.geometry).filter(|full| full.holds((own.width, own.height))).unwrap_or(own)) // unwrap_or: no larger size is known, so the ring is this frame's
}

impl Ring {
    /// The ring the core made, to be written with frames of `layout`.
    pub(super) fn fill(made: AnnouncedLuma, demand: LumaDemand, layout: Layout) -> io::Result<Self> {
        let (plan, own) = reduction(demand, layout)?;
        Ok(Self { writer: LumaWriter::fill(made).map_err(io::Error::other)?, plan, size: (own.width, own.height) })
    }

    /// Reduce frames of `layout` from now on. `false`, and unchanged, when what it writes does not fit this ring.
    pub(super) fn lay_out(&mut self, demand: LumaDemand, layout: Layout) -> io::Result<bool> {
        let (plan, to) = reduction(demand, layout)?;
        let size = (to.width, to.height);
        let fits = self.writer.layout().geometry().holds(size);
        if fits {
            (self.plan, self.size) = (plan, size);
        }
        Ok(fits)
    }
}
impl Camera {
    /// A failed reduction must leave neither a published note nor a writer hold.
    pub(super) fn reduce_into_ring(
        &mut self,
        entry: LumaEntry,
        reduce: impl FnOnce(&mut LumaPlan, &mut LumaOpen<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(Ring { writer, plan, size }) = self.files.as_mut().map(|files| &mut files.ring) else {
            return Ok(());
        };

        let Ok(mut slot) = writer.open() else {
            return Ok(());
        };
        if !slot.sized(*size) {
            return Err(io::Error::other("a luma entry larger than its ring")); // `lay_out` admits none
        }
        reduce(plan, &mut slot)?;
        let note = slot.commit(entry);
        let mut payload = Vec::new();
        header::encode_luma_note_into(&mut payload, note);
        self.send(Outbound::Payload(
            MediaKind::VideoLuma,
            self.channel,
            payload,
        ))
    }
}
