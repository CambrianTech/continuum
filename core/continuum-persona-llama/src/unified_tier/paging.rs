//! Each mind's paging record (continuum-blocks `Paging`, UNIFIED-PAGING "Every block carries its life"): every bind and
//! retire the tier performs lands in her own record, which way, whether her rows were reused in place or copied, host
//! and device time, and how many decode steps read her between moves. A hot handoff on a device that views her storage
//! (the M5: her mapped file is the stream) records a reused move of 0 bytes; a device that copies (CUDA on the 5090)
//! records an eviction and a restore by their bytes. The scheduler owns who runs; this records what each transition
//! actually did, so the controller reads residency churn apart from decode stalls (Codex, 2026-12-05).

use std::time::Duration;

use continuum_blocks::{Carried, Moving, Placement, TierKind, Way};
use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{By, Direction, Landed, Traffic};
use llama::ResidencyRefused;

use super::{Blocks, Stream, UnifiedTier};
use crate::kv_pager::{pages_reached, Price, Reached};

/// What a mind holds of her own beside her KV, charged to her: her lived routing while she is not bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub routing_bytes: usize,
}

impl UnifiedTier<'_, '_> {
    /// The price of binding her for a prompt of `rows` tokens (the KV pager's arrival, kv_pager/arrival.rs): her storage
    /// through the pages `rows` reach, and the pages she holds resident. A mind restored from her file has reached
    /// nothing this start, so all of it is asked for; `None` prices a mind with no blocks yet (her first bind). It
    /// reaches 0 where the device does not view her storage (its memory is the context's own, already allocated).
    pub fn arriving(&self, blocks: Option<&Blocks>, rows: usize) -> Price {
        // a device that does not view her storage copies her rows into the stream it already holds: nothing of hers
        // pages there, whatever her storage reports of its own pages (Codex on #6508)
        if !self.views {
            return Price { reach: 0, read: None };
        }
        let reach = reach_bytes(self.storage, self.ctx.n_ctx_seq(), self.page_rows, rows);
        let Some(blocks) = blocks else { return Price { reach, read: None } }; // her first bind: nothing of hers is resident
        match blocks.native.residency().pages() {
            // her reach in her own pages' bytes, the same account her residency is read in
            Ok(pages) => {
                let reached = self.page_rows.map_or(pages.len(), |page_rows| pages_reached(page_rows, rows, pages.len())); // wrapped whole: all of it
                Price { reach: reach_in_pages(&pages, reached, reach), read: Some(Reached::of(&pages, reached)) }
            }
            // freed: nothing of hers is resident. Unreadable: her bind requests every page, so her reach is her arrival,
            // and that bind's `missed` row carries the refusal.
            Err(ResidencyRefused::Gone | ResidencyRefused::Bound | ResidencyRefused::Mismatched | ResidencyRefused::Range | ResidencyRefused::Unknown(_)) => Price { reach, read: None },
        }
    }
}

/// The bytes of the pages `rows` reach as the fork measures each (`Page::bytes`): a page not measured yet costs the
/// largest page she has; where none is measured, `estimate` whole (split per page it lost its remainder, Codex on #6508). Pricing a reached page from the
/// whole storage's proportion counted her unpaged state in every page: on the M5 (2026-12-21) every resident read
/// short 4,136,960 bytes a page she already held, so each of 2,700 binds in 25 minutes waited on the pager's answer
/// (p50 268 ms) for nothing.
fn reach_in_pages(pages: &[llama::Page], reached: usize, estimate: u64) -> u64 {
    match pages.iter().map(|page| page.bytes).max() {
        Some(largest) if largest > 0 => pages.iter().take(reached).map(|page| if page.bytes > 0 { page.bytes } else { largest }).sum(),
        Some(_) | None => estimate, // no page of hers measured: her storage's own estimate
    }
}

/// The bytes of a `window`-row storage of `storage` bytes that `rows` rows reach: whole pages where it is paged, and at
/// least one (a bind wraps the page her first row lands in); all of it where it is wrapped whole.
fn reach_bytes(storage: u64, window: u32, page_rows: Option<std::num::NonZeroU32>, rows: usize) -> u64 {
    let Some(page) = page_rows else { return storage };
    let (window, page) = (u64::from(window), u64::from(page.get()));
    let pages = (rows as u64).div_ceil(page).max(1); // usize to u64: lossless
    let reached = pages.saturating_mul(page).min(window);
    // u128: storage x rows passes u64 at a 1,048,576-row window
    (u128::from(storage) * u128::from(reached)).checked_div(u128::from(window)).and_then(|bytes| u64::try_from(bytes).ok()).unwrap_or(storage) // unwrap_or: a context with no rows reaches all it has
}

impl Blocks {
    /// Her moves on this tier, with their cost per direction.
    pub fn paging(&self) -> &continuum_blocks::Paging {
        &self.paging
    }

    /// Her storage's residency, for the memory owner's worker (kv_pager.rs), and her reached pages' bytes as she
    /// last parked: what that residency pins while she is parked.
    pub fn residency(&self) -> (llama::ResidencyHandle, u64) {
        (self.native.residency(), self.reached)
    }

    /// What she holds of her own beside her KV.
    pub fn held(&self) -> Held {
        Held { routing_bytes: self.native.routing_bytes() }
    }
}

impl UnifiedTier<'_, '_> {
    /// A decode step read the mind bound on `stream`.
    pub(super) fn stepped(&mut self, stream: Stream) {
        if let Some(steps) = usize::try_from(stream.seq()).ok().and_then(|at| self.stream_steps.get_mut(at)) {
            *steps += 1;
        }
    }

    /// The steps that read `stream`'s mind since her last move, counted from zero again.
    pub(super) fn steps_since_move(&mut self, stream: Stream) -> u64 {
        usize::try_from(stream.seq()).ok().and_then(|at| self.stream_steps.get_mut(at)).map_or(0, std::mem::take)
    }

    /// Where her rows lie while bound: the memory the device reads, which on a unified device is the same memory as
    /// her storage.
    fn device(&mut self) -> TierKind {
        if llama::PersonaBlocks::storage_viewable(self.ctx) { TierKind::Unified } else { TierKind::Vram }
    }

    /// Record one move the tier just made in her record.
    pub(super) fn record_move(&mut self, mind: MindId, blocks: &Blocks, direction: Direction, by: By, traffic: Traffic, landed: &Landed, took: Duration, reads: u64) {
        let device = Placement::Resident(self.device());
        // moved by pointer her rows never leave the memory the device reads; copied they go to the fork's host rows
        let parked = match by {
            By::Pointer => device,
            By::Copy => Placement::Resident(TierKind::Ram),
        };
        let (from, to, way) = match direction {
            Direction::In => (parked, device, Way::In),
            Direction::Out => (device, parked, Way::Out),
        };
        let (carried, bytes) = match by {
            By::Pointer => (Carried::Reused, 0),
            By::Copy => (Carried::Copied, traffic.kv_bytes.saturating_add(traffic.rs_bytes)),
        };
        let paging = &blocks.paging;
        paging.reads(reads);
        paging.moved(Moving { from, to, way, carried, bytes, took });
        for time in landed.iter().flatten() {
            let way = match time.direction {
                Direction::In => Way::In,
                Direction::Out => Way::Out,
            };
            paging.device_landed(way, time.device);
        }
        let total = paging.total();
        // its running totals ride the next row, so a pointer bind without one loses no count
        if worth_a_row(took, bytes) {
        continuum_base::probe!(
            class = "persona.blocks.moved",
            key = ?mind.persona,
            way = ?way,
            carried = ?carried,
            bytes = bytes,
            kept_rows = traffic.kept_rows,
            rebind = ?matches!(direction, Direction::In).then_some(self.last_rebind).flatten(),
            took = ?took,
            reads = reads,
            into_moves = total.into.moves,
            into_reused = total.into.reused,
            into_bytes = total.into.bytes,
            into_device = ?total.into.device,
            out_moves = total.out.moves,
            out_reused = total.out.reused,
            out_bytes = total.out.bytes,
            out_device = ?total.out.device,
            unread = total.unread,
            thrashes = total.thrashes,
            routing_bytes = blocks.held().routing_bytes,
            "a mind's blocks moved: a hot handoff reuses her rows, an eviction or restore copies them"
        );
        }
    }
}

/// A move worth its own probe row: one that copied bytes, or took longer than a pointer bind does. Every move still
/// reaches the bus and the run's account (`vitals/window`); a row for each pointer bind (~2 a second a mind, p50 98 us
/// on the M5 2026-12-12) filled the size-capped probe file in ~9 minutes, so a turnover 30 minutes back could not be read.
pub fn worth_a_row(took: std::time::Duration, copied_bytes: u64) -> bool {
    copied_bytes > 0 || took > SLOWER_THAN_A_BIND
}

/// Ten times the pointer bind's measured median (98 us, 6,407 swaps on the M5, 2026-12-12): a bind slower than this
/// paged her in or waited, the swaps the account's total hides (p90 72 ms, max 11.6 s, all zero-byte binds).
const SLOWER_THAN_A_BIND: std::time::Duration = std::time::Duration::from_millis(1);

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (the M5, 2026-12-18): a 23-token one-off priced at 23 rows (150 KB) when her bind wrapped a
    // whole 65,536-row page, 1.678 GB of a 6.71 GB window; and a product past u64 at a 1,048,576-row window
    #[test]
    fn a_bind_is_priced_at_the_whole_pages_her_rows_reach() {
        let page = std::num::NonZeroU32::new(65_536);
        let storage = 6_712_000_000u64;
        assert_eq!(reach_bytes(storage, 262_144, page, 23), storage / 4);
        assert_eq!(reach_bytes(storage, 262_144, page, 0), storage / 4, "her first row will land in a page");
        assert_eq!(reach_bytes(storage, 262_144, page, 65_537), storage / 2);
        assert_eq!(reach_bytes(storage, 262_144, page, 900_000), storage, "never past her window");
        assert_eq!(reach_bytes(storage, 262_144, None, 23), storage, "wrapped whole");
        assert_eq!(reach_bytes(30_000_000_000, 1_048_576, page, 649_436), 30_000_000_000 / 16 * 10);
    }

    // what this catches (the M5, 2026-12-21): a resident whose six reached pages are all resident read as needing 24.8 MB,
    // because her reach was her storage's proportion (her unpaged recurrent state spread over every page), so every
    // switch to her waited on the KV pager's answer; and (Codex on 3dbf8506b9) a resident page past her reach taken as
    // covering a cold one inside it
    #[test]
    fn her_need_is_her_reached_pages_not_resident() {
        let one = 471_859_200u64; // the M5's Qwen4 page, as the fork measured it
        let page = std::num::NonZeroU32::new(65_536);
        let estimate = reach_bytes(7_615_938_560, 1_048_576, page, 331_635);
        let need = |mask: &[bool], rows: usize| {
            let pages: [llama::Page; 16] = std::array::from_fn(|p| llama::Page { bytes: if p < mask.len() { one } else { 0 }, resident: mask.get(p) == Some(&true) });
            let reached = page.map_or(pages.len(), |page| pages_reached(page, rows, pages.len()));
            Price { reach: reach_in_pages(&pages, reached, estimate), read: Some(Reached::of(&pages, reached)) }.need()
        };
        assert_eq!(need(&[true; 6], 331_635), 0, "every page she reaches is resident");
        assert_eq!(need(&[true; 6], 400_000), one, "a page not reached yet costs one of hers");
        assert_eq!(need(&[false; 6], 331_635), 6 * one);
        assert_eq!(need(&[false, true], 50_000), one, "a shorter prompt: her cold first page, whatever is resident past it");
        // what this catches (Codex on #6508): with no page measured the estimate split per page lost its remainder
        let unmeasured = [llama::Page { bytes: 0, resident: false }; 3];
        assert_eq!(reach_in_pages(&unmeasured, 3, 10), 10, "nothing measured: the estimate whole, never 3 x (10 / 3)");
        for mask in 0u8..8 {
            let held: [bool; 3] = std::array::from_fn(|p| mask & (1 << p) != 0);
            let cold = held.iter().filter(|resident| !**resident).count() as u64;
            assert_eq!(need(&held, 3 * 65_536), cold * one, "pages {held:?}: each cold reached page, once");
        }
    }
}
