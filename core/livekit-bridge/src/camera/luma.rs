//! The fast observation of a camera shares the full frame's publication and
//! capture clock. The reducer writes directly into the ring under a write hold.
use super::{Camera, Form, Outbound};
use continuum_bridge_protocol::{BridgeEvent, LumaRing, MediaKind};
use continuum_frame::{LumaEntry, SourceId};
use continuum_frame_block::{
    header,
    luma::{LumaOpen, LumaWriter, NewLumaRing},
};
use std::io;

use continuum_pass::luma::{LumaFrom, LumaPlan};
pub(super) struct Ring {
    pub(super) writer: LumaWriter,
    plan: LumaPlan,
}
impl Camera {
    pub(super) fn open_luma(&mut self) -> io::Result<()> {
        let (layout, block) = self
            .block
            .as_ref()
            .ok_or_else(|| io::Error::other("luma before camera"))?;
        let output = self.demand.fit(layout.width, layout.height, layout.rotation)
            .ok_or_else(|| io::Error::other("invalid luma geometry"))?;
        let geometry = output.geometry;
        let nz =
            |v| std::num::NonZeroU32::new(v).ok_or_else(|| io::Error::other("empty camera plane"));
        let plan = LumaPlan::new(
            LumaFrom {
                size: (nz(layout.width)?, nz(layout.height)?),
                stride: nz(layout.strides[0])?,
                turn: layout.rotation,
                range: layout
                    .pixels
                    .yuv()
                    .ok_or_else(|| io::Error::other("missing luma plane"))?
                    .range,
            },
            (geometry.width.into(), geometry.height.into()),
        )
        .map_err(io::Error::other)?;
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
            per_second: output.per_second.get(),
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
        self.luma = Some(Ring { writer, plan });
        Ok(())
    }

    /// A failed reduction must leave neither a published note nor a writer hold.
    pub(super) fn reduce_into_ring(
        &mut self,
        entry: LumaEntry,
        reduce: impl FnOnce(&mut LumaPlan, &mut LumaOpen<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(Ring { writer, plan }) = self.luma.as_mut() else {
            return Ok(());
        };

        let Ok(mut slot) = writer.open() else {
            return Ok(());
        };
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
