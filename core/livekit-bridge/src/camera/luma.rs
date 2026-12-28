//! The fast observation of a camera shares the full frame's publication and
//! capture clock. The reducer writes directly into the ring under a write hold.
use super::{Camera, Form, Outbound};
use continuum_bridge_protocol::{BridgeEvent, LumaRing, MediaKind};
use continuum_frame::{LumaEntry, LumaGeometry, Rotation, SourceId};
use continuum_frame_block::{
    header,
    luma::{LumaOpen, LumaWriter, NewLumaRing},
};
use std::{io, num::NonZeroU16};

pub(super) const HZ: u8 = 5;

fn geometry(width: u32, height: u32, rotation: Rotation) -> io::Result<LumaGeometry> {
    let (w, h) = match rotation {
        Rotation::R0 | Rotation::R180 => (width, height),
        Rotation::R90 | Rotation::R270 => (height, width),
    };
    let longest = u64::from(w.max(h));
    if w == 0 || h == 0 {
        return Err(io::Error::other("empty luma source"));
    }
    // Preserve aspect, including portrait sources. Never upscale small inputs.
    let extent = longest.min(80);
    let dimension = |n: u32| {
        let scaled = ((u64::from(n) * extent + longest / 2) / longest).max(1);
        u16::try_from(scaled)
            .ok()
            .and_then(NonZeroU16::new)
            .ok_or_else(|| io::Error::other("invalid luma geometry"))
    };
    Ok(LumaGeometry {
        width: dimension(w)?,
        height: dimension(h)?,
        slots: NonZeroU16::new(32).ok_or_else(|| io::Error::other("empty ring"))?,
    })
}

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
        let geometry = geometry(layout.width, layout.height, layout.rotation)?;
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
            per_second: HZ,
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
