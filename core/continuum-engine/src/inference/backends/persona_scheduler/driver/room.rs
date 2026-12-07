//! Room on the device for the bound mind's next rows (UNIFIED-PAGING, "each mind's storage is her own reserved range,
//! committed on touch"). Her window is her address space; memory decides only which of her rows are resident. When the
//! device has no memory for the rows a bind or a step needs, the coldest parked mind gives back her newest rows (they
//! wait in pinned host memory and come back at her next bind), as many as were asked for (every mind's rows are the
//! same size on one model), doubling while the commit is still refused (granules are released whole), until it fits or
//! no parked mind holds rows there. Never a whole mind by default: the 5090's pair was over the card by 0.3-0.47 GB
//! (Codex, 2026-12-07).

use super::*;

impl Driver<'_, '_> {
    /// Bind `id` (`switch_to`), making room while the device has none for her rows.
    pub(super) fn switch_with_room(&mut self, id: PersonaId, one_off: bool) -> Result<(), TurnError> {
        let mut ask = 1u32; // her rows coming back are hers to count, so the ask grows from one
        loop {
            match self.switch_to(id, one_off) {
                Err(refused) if refused.no_room() => {
                    if !self.give_back_coldest(id, ask)? {
                        return Err(refused);
                    }
                    ask = ask.saturating_mul(2);
                }
                done => return done,
            }
        }
    }

    /// The active mind's first `rows` rows resident before the step that writes its `new` rows, making room while the
    /// device has none (a step then never finds its slot refused for memory).
    pub(super) fn room_for(&mut self, id: PersonaId, rows: usize, new: usize) -> Result<(), TurnError> {
        let rows = u32::try_from(rows).map_err(|_| TurnError::TooLong)?;
        let mut ask = u32::try_from(new).map_err(|_| TurnError::TooLong)?.max(1);
        loop {
            match self.engine.commit_active(rows).map_err(TurnError::from) {
                Err(refused) if refused.no_room() => {
                    if !self.give_back_coldest(id, ask)? {
                        return Err(refused);
                    }
                    ask = ask.saturating_mul(2);
                }
                done => return done,
            }
        }
    }

    /// The parked mind longest away that still holds rows on the device (never `needs`, who wants the room) gives
    /// back her newest `ask` rows (all of hers when she holds fewer). `false`: no parked mind holds any, so nothing more
    /// can be made.
    fn give_back_coldest(&mut self, needs: PersonaId, ask: u32) -> Result<bool, TurnError> {
        let coldest = self
            .parked
            .iter()
            .filter(|(id, her)| **id != needs && her.parts().blocks.storage_held().rows_device > 0)
            .min_by_key(|(_, her)| her.parts().blocks.parked_at())
            .map(|(id, _)| *id);
        let Some(id) = coldest else { return Ok(false) };
        let Some(her) = self.parked.get_mut(&id) else { return Ok(false) };
        let before = her.parts().blocks.storage_held();
        let keep = before.rows_device.saturating_sub(ask);
        let held = self.engine.give_back(her, keep)?;
        continuum_base::probe!(
            class = "persona.engine.gave_back",
            persona = ?id,
            for_persona = ?needs,
            rows_before = before.rows_device,
            asked = ask,
            kept = keep,
            bytes_before = before.device_bytes as u64,
            bytes_after = held as u64,
            "a parked mind gave back her newest rows' device memory so another's could be committed"
        );
        Ok(true)
    }
}
