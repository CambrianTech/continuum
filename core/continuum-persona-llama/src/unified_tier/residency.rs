//! The memory owner of minds' KV on a device that views their storage (UNIFIED-PAGING.md, "The pager"). A swap only
//! rewrites table entries, so a parked mind's reached pages stay resident until this lets them go; with nothing letting
//! them go, every parked mind's pages stayed wired until the M5's working set was spent and a command buffer failed out
//! of memory (2026-12-12 16:41Z: wired 47.7 GB, the engine faulted).
//!
//! Its law, once: the parked minds the lane needs soonest keep their pages resident while the device's measured working
//! set holds them, and the rest are let go, so the OS may page them out to their files. A mind brought back within the
//! working set is requested ahead of her bind, while the Core decodes another; one not brought back in time is
//! requested at her bind, the owner's miss. Nothing is a constant: the working set and what the device has allocated
//! are the device's own numbers, and the host's own free target bounds it when the host is short. Never a bound mind:
//! a step reads her.

use continuum_host::host_memory::{HostMemoryReading, OsMemoryPressure};
use continuum_persona_engine::persona::MindId;
use llama::{DeviceMemory, Residency};

use super::{Blocks, UnifiedTier};

/// What one pass kept and let go, in bytes of reached pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kept {
    /// Parked bytes the device's working set and the host allow resident.
    pub room: u64,
    /// Parked bytes resident after the pass.
    pub resident: u64,
    /// Parked bytes let go after the pass.
    pub away: u64,
    /// Minds whose residency this pass ended.
    pub ended: u32,
    /// Minds whose residency this pass requested ahead of their bind.
    pub requested: u32,
}

impl Blocks {
    /// Her reached pages' bytes as she parked: unchanged while she is parked (only a bound mind's rows reach pages).
    pub(super) fn reached(&self) -> u64 {
        self.reached
    }
}

impl UnifiedTier<'_, '_> {
    /// Keep the parked minds resident in the order given (the lane's, soonest needed first) while the working set
    /// holds them, and let the rest go. `None` where no parked mind's storage is paged on a device that says (copied
    /// storage, CUDA, the CPU): nothing here is held resident by a view.
    pub fn keep_resident(&self, parked: &mut [(MindId, &mut Blocks)], host: Option<HostMemoryReading>) -> Option<Kept> {
        let device = parked.iter().find_map(|(_, blocks)| blocks.native.device_memory())?;
        let reached: u64 = parked.iter().map(|(_, blocks)| blocks.reached()).sum();
        let resident_now: u64 = parked.iter().filter(|(_, blocks)| blocks.native.resident()).map(|(_, blocks)| blocks.reached()).sum();
        let room = room(device, reached).min(host_room(host, resident_now));
        let mut kept = Kept { room, resident: 0, away: 0, ended: 0, requested: 0 };
        for (mind, blocks) in parked.iter_mut() {
            let bytes = blocks.reached();
            let keep = kept.resident + bytes <= room;
            match blocks.native.set_resident(keep) {
                Ok(Residency::Changed) if keep => kept.requested += 1,
                Ok(Residency::Changed) => kept.ended += 1,
                Ok(Residency::Unchanged) => {}
                Err(refused) => {
                    // a parked mind is never bound: one that is was handed here by mistake, and keeps her pages
                    continuum_base::probe!(class = "persona.residency.refused", key = ?mind.persona, why = %refused, "the memory owner was handed a bound mind as parked");
                    kept.resident += bytes;
                    continue;
                }
            }
            if keep {
                kept.resident += bytes;
            } else {
                kept.away += bytes;
            }
        }
        if kept.ended + kept.requested > 0 {
            continuum_base::probe!(
                class = "persona.residency.kept",
                room = kept.room,
                resident = kept.resident,
                away = kept.away,
                ended = kept.ended,
                requested = kept.requested,
                working_set = device.working_set as u64,
                allocated = device.allocated as u64,
                host_pressure = ?host.and_then(|reading| reading.pressure),
                host_shortfall = host.map_or(0, |reading| reading.shortfall_bytes()),
                "the memory owner kept the parked minds the lane needs soonest resident and let the rest go"
            );
        }
        Some(kept)
    }
}

/// What the working set leaves the parked minds: everything else the device has allocated (weights, compute, bound
/// minds' pages) is resident whatever this decides, and parked pages are allocated whether resident or not.
fn room(device: DeviceMemory, parked: u64) -> u64 {
    let others = (device.allocated as u64).saturating_sub(parked);
    (device.working_set as u64).saturating_sub(others)
}

/// What the host leaves them: unbounded while the OS is at its free target; short of it, the parked resident bytes
/// less the shortfall; starved, at least one mind's less each pass until it is not. No reading bounds nothing here:
/// the device's own working set still does.
fn host_room(host: Option<HostMemoryReading>, resident: u64) -> u64 {
    let Some(reading) = host else { return u64::MAX };
    let shortfall = reading.shortfall_bytes();
    match reading.pressure {
        Some(OsMemoryPressure::Critical) => resident.saturating_sub(shortfall.max(1)),
        _ if shortfall > 0 => resident.saturating_sub(shortfall),
        _ => u64::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: usize = 1 << 30;

    fn reading(free: u64, target: u64, pressure: OsMemoryPressure) -> HostMemoryReading {
        HostMemoryReading { free_bytes: free, reclaimable_bytes: 0, compressed_bytes: 0, swapped_in_bytes: 0, swapped_out_bytes: 0, free_target_bytes: target, pressure: Some(pressure) }
    }

    // what this catches (the M5, 2026-12-12 16:41Z): parked pages counted as room because they are allocated, or the
    // working set read from a clamped free (0 past the working set), so the owner kept every parked mind resident
    #[test]
    fn the_room_is_the_working_set_less_everything_resident_regardless() {
        let device = DeviceMemory { working_set: 55 * GB, allocated: 70 * GB };
        // 30 GB of weights, compute and bound pages are resident regardless; 40 GB parked: 25 GB of it may stay
        assert_eq!(room(device, 40 * GB as u64), 25 * GB as u64);
        // more resident regardless than the working set: no parked page may stay
        assert_eq!(room(device, 10 * GB as u64), 0);
    }

    // what this catches: a host at its free target bounding the parked minds (it never does), or a starved host
    // with no shortfall left unrelieved
    #[test]
    fn the_host_bounds_the_room_only_when_short() {
        let resident = 20 * GB as u64;
        assert_eq!(host_room(Some(reading(10, 5, OsMemoryPressure::Warn)), resident), u64::MAX);
        assert_eq!(host_room(Some(reading(2 * GB as u64, 5 * GB as u64, OsMemoryPressure::Warn)), resident), 17 * GB as u64);
        assert_eq!(host_room(Some(reading(10, 5, OsMemoryPressure::Critical)), resident), resident - 1);
        assert_eq!(host_room(None, resident), u64::MAX);
    }
}
