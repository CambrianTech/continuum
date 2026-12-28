//! The fast observation of a camera shares the full frame's publication and
//! capture clock. The reducer writes directly into the ring under a write hold.
use super::{Camera, Form, Layout, Outbound};
use continuum_bridge_protocol::{BridgeEvent, LumaRing, MediaKind};
use continuum_frame::{LumaDemand, LumaEntry, LumaGeometry, Rotation, SourceId};
use continuum_frame_block::{
    header,
    luma::{LumaOpen, LumaWriter, NewLumaRing},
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

impl Ring {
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
    pub(super) fn open_luma(&mut self) -> io::Result<()> {
        let (layout, block) = self
            .block
            .as_ref()
            .ok_or_else(|| io::Error::other("luma before camera"))?;
        let (plan, own) = reduction(self.demand, *layout)?;
        // one ring for the camera's life: as large as an entry of the publisher's full size, when it can raise to it
        let full = layout.offered(self.track.offered).and_then(|(w, h)| self.demand.fit(w.get(), h.get(), Rotation::R0));
        let geometry = full.map(|full| full.geometry).filter(|full| full.holds((own.width, own.height))).unwrap_or(own); // unwrap_or: no larger size is known, so the ring is this frame's
        let generation = block.generation();
        let name = tempfile::tempdir_in(self.routes.dir())?;
        let writer = LumaWriter::create(NewLumaRing {
            path: name.path().join(generation.0.to_string()),
            source: SourceId(self.channel.into()),
            generation,
            geometry,
        })
        .map_err(io::Error::other)?;
        let ring = LumaRing {
            path: writer
                .path()
                .to_str()
                .ok_or_else(|| io::Error::other("luma path is not UTF-8"))?
                .to_owned(),
            generation: generation.0,
            width: geometry.width.get(),
            height: geometry.height.get(),
            slots: geometry.slots.get(),
            per_second: self.demand.per_second.get(),
        };
        self.announce(
            Form::Luma,
            generation,
            name,
            BridgeEvent::LumaRingOpened {
                channel: self.channel,
                ring,
            },
        )?;
        self.luma = Some(Ring { writer, plan, size: (own.width, own.height) });
        Ok(())
    }

    /// A failed reduction must leave neither a published note nor a writer hold.
    pub(super) fn reduce_into_ring(
        &mut self,
        entry: LumaEntry,
        reduce: impl FnOnce(&mut LumaPlan, &mut LumaOpen<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(Ring { writer, plan, size }) = self.luma.as_mut() else {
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
