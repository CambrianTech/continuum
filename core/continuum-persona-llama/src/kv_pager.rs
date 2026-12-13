//! The KV pager: the memory owner of minds' KV pages on a device that views their storage, a leaf of SAGE readiness on
//! its own worker (UNIFIED-PAGING.md, "The pager"; THE-LANE-ON-SAGE.md, "Readiness"). It hears the lane's horizon, so
//! it knows who steps soonest; the driver only tells it facts (she parked, she is bound, the bound minds grew).
//!
//! Its law, once:
//! - relief: the parked minds keep their reached pages resident in the horizon's order while the device's own working
//!   set holds them (less everything resident regardless: weights, compute, the bound minds), and short of the host's
//!   own free target, less the shortfall; the latest-needed are let go first, so the OS may page them out to their
//!   files. Nothing is deleted; nothing is a constant.
//! - readiness: a mind within room whose pages were let go is brought back on this worker, soonest first, while the
//!   Core decodes another, and the table says when she is ready. One not back by her bind is brought back by the bind
//!   itself: the owner's miss, counted by the tier.
//! - a bound mind is never let go: her residency handle refuses it under the lock her moves hold.
//!
//! Its first cut keeps a mind's reached pages as one unit (every attention layer reads all of them each step); the
//! chapter's next steps (a page's own worth, shared pages held once, the next activity's subtree) refine the unit, and
//! a discrete device's leaf moves the same decisions by DMA.

use std::collections::{HashMap, HashSet};

use continuum_flow::dataflow::TopicName;
use continuum_flow::Qos;
use continuum_host::host_memory::{HostMemoryReading, OsMemoryPressure};
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::Measured;
use continuum_sage::readiness::{Advanced, Horizon, Needs, Readies};
use llama::{DeviceMemory, Residency, ResidencyHandle, ResidencyRefused};

/// Where the KV pager's readiness table is published, state keyed `Key::ONE`.
pub const KV_READINESS: TopicName = TopicName("persona/kv-readiness");

/// What the driver tells the KV pager: facts, never decisions.
pub enum KvAct {
    /// She parked: her residency and her reached pages' bytes as she parked.
    Parked { mind: PersonaId, residency: ResidencyHandle, reached: u64 },
    /// She is bound: a step reads her, and her pages are resident whatever the pager decides.
    Bound(PersonaId),
    /// The bound minds' pages grew (a prefill landed): the room is read again.
    Grew,
}

/// The KV pager never refuses a mind: one it cannot bring back now waits for room, and her bind brings her back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KvRefusal {}

struct Held {
    residency: ResidencyHandle,
    reached: u64,
    bound: bool,
}

/// The leaf: every mind it was told of, the horizon's order, and who relief keeps.
#[derive(Default)]
pub struct KvPager {
    held: HashMap<PersonaId, Held>,
    /// The horizon's minds, soonest needed first.
    order: Vec<PersonaId>,
    /// The parked minds relief keeps resident now.
    keep: HashSet<PersonaId>,
    /// The host as the last pass read it: whether the OS displaced pages since is read against it.
    last_host: Option<HostMemoryReading>,
}

impl KvPager {
    /// Every mind it holds, soonest needed first: the horizon's order, then any off it (her hosting ended) after.
    fn by_need(&self) -> Vec<PersonaId> {
        let on: HashSet<PersonaId> = self.order.iter().copied().collect();
        let mut minds: Vec<PersonaId> = self.order.iter().copied().filter(|mind| self.held.contains_key(mind)).collect();
        minds.extend(self.held.keys().copied().filter(|mind| !on.contains(mind)));
        minds
    }

    /// Relief: keep the soonest-needed parked minds within room, let the rest go.
    fn relieve(&mut self) {
        self.held.retain(|_, held| held.residency.resident().is_some()); // her blocks were freed: nothing of hers is held
        let Some(device) = self.held.values().find_map(|held| held.residency.device_memory()) else {
            self.keep = self.held.keys().copied().collect(); // no device here holds pages resident by a view
            return;
        };
        let parked: u64 = self.held.values().filter(|held| !held.bound).map(|held| held.reached).sum();
        let resident: u64 = self.held.values().filter(|held| !held.bound && held.residency.resident() == Some(true)).map(|held| held.reached).sum();
        let host = continuum_host::host_memory::read();
        let room = match host_room(host, self.last_host, resident) {
            Some(host) => room(device, parked).min(host),
            None => room(device, parked),
        };
        self.last_host = host;
        // the resident keep their places before any comes back: minds take the Core in turn, so trading a resident
        // mind for a sooner-needed one misses at every bind (the M5, 2026-12-12 21:50Z: 77 let go and 77 missed a
        // minute at a steady room, each miss's step 93 ms against 33)
        let order: Vec<(PersonaId, u64, bool)> = self.by_need().into_iter()
            .filter_map(|mind| self.held.get(&mind).filter(|held| !held.bound).map(|held| (mind, held.reached, held.residency.resident() == Some(true))))
            .collect();
        let (keep, kept) = keep_within(&order, room);
        self.keep = keep;
        let (mut ended, mut away) = (0u32, 0u64);
        for (mind, reached, _) in order {
            let Some(held) = self.held.get(&mind).filter(|_| !self.keep.contains(&mind)) else { continue };
            away += reached;
            match held.residency.set_resident(false) {
                Ok(Residency::Changed) => ended += 1,
                Ok(Residency::Unchanged) => {}
                // bound since she parked (her bind told us after): her pages stay, and the next fact says so
                Err(ResidencyRefused::Bound | ResidencyRefused::Gone) => {}
            }
        }
        if ended > 0 {
            continuum_base::probe!(
                class = "persona.kv_pager.relieved",
                room = room,
                kept = kept,
                away = away,
                ended = ended,
                working_set = device.working_set as u64,
                allocated = device.allocated as u64,
                host_pressure = ?host.and_then(|reading| reading.pressure),
                host_shortfall = ?host.map(|reading| reading.shortfall_bytes()),
                "the KV pager let the latest-needed parked minds' pages go, keeping the soonest within the working set"
            );
        }
    }
}

impl Readies for KvPager {
    const NAME: &'static str = "persona-kv-pager";
    const QOS: Qos = Qos::Interactive;
    const TOPIC: TopicName = KV_READINESS;
    type Mind = PersonaId;
    type Work = u64;
    type Refusal = KvRefusal;
    type Act = KvAct;

    fn heard(&mut self, horizon: &Horizon<PersonaId>) {
        // least slack first; among equal slack the most recently served, whose next turn is the nearest
        let mut minds: Vec<_> = horizon.minds.iter().map(|upcoming| (upcoming.slack, unserved(upcoming.unserved), upcoming.mind)).collect();
        minds.sort_by_key(|&(slack, unserved, _)| (slack, unserved));
        self.order = minds.into_iter().map(|(_, _, mind)| mind).collect();
        self.relieve();
    }

    /// Her pages to bring back: she is parked within room and they were let go.
    fn needs(&mut self, mind: PersonaId) -> Needs<u64> {
        match self.held.get(&mind) {
            Some(held) if !held.bound && self.keep.contains(&mind) && held.residency.resident() == Some(false) => Needs::Work(held.reached),
            _ => Needs::Nothing,
        }
    }

    fn left(work: &u64) -> u64 {
        *work
    }

    /// Her pages made resident ahead of her bind, on this worker while the Core decodes another.
    async fn advance(&mut self, mind: PersonaId, work: u64) -> Advanced<u64, KvRefusal> {
        let Some(held) = self.held.get(&mind) else { return Advanced::Done };
        let brought = std::time::Instant::now();
        if let Ok(Residency::Changed) = held.residency.set_resident(true) {
            continuum_base::probe!(class = "persona.kv_pager.brought", key = ?mind, bytes = work, took = ?brought.elapsed(),
                "the KV pager brought a parked mind's pages back ahead of her bind");
        }
        Advanced::Done
    }

    fn act(&mut self, act: KvAct) -> Option<(PersonaId, Advanced<u64, KvRefusal>)> {
        match act {
            KvAct::Parked { mind, residency, reached } => {
                self.held.insert(mind, Held { residency, reached, bound: false });
            }
            KvAct::Bound(mind) => {
                if let Some(held) = self.held.get_mut(&mind) {
                    held.bound = true;
                }
            }
            KvAct::Grew => {}
        }
        self.relieve();
        None // nothing of its is ever in flight: a residency change returns when it is done
    }

    /// She left the horizon: her pages stay in its custody, after every mind on it.
    fn release(&mut self, _mind: PersonaId) {}
}

/// Frames since she last stepped, ordered fewest first and a mind never measured after every measured one (the variants'
/// order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unserved {
    Frames(u64),
    Unmeasured,
}

fn unserved(unserved: Measured<u64>) -> Unserved {
    match unserved {
        Measured::Value(frames) => Unserved::Frames(frames),
        Measured::Unmeasured => Unserved::Unmeasured,
    }
}

/// The parked minds kept within `room`, soonest needed first among the resident and then among the rest, with the
/// bytes they hold. `order` is (mind, reached bytes, resident), soonest needed first.
fn keep_within(order: &[(PersonaId, u64, bool)], room: u64) -> (HashSet<PersonaId>, u64) {
    let (mut keep, mut kept) = (HashSet::new(), 0u64);
    for &(mind, reached, _) in order.iter().filter(|(_, _, resident)| *resident).chain(order.iter().filter(|(_, _, resident)| !*resident)) {
        if kept + reached <= room {
            kept += reached;
            keep.insert(mind);
        }
    }
    (keep, kept)
}

/// What the working set leaves the parked minds: everything else the device has allocated (weights, compute, bound
/// minds' pages) is resident whatever this decides, and parked pages are allocated whether resident or not.
fn room(device: DeviceMemory, parked: u64) -> u64 {
    let others = (device.allocated as u64).saturating_sub(parked);
    (device.working_set as u64).saturating_sub(others)
}

/// What the host leaves them. On unified memory a parked mind's wired pages are taken from the host and are its
/// cheapest memory to give back (file-backed, brought back ahead of her bind). The OS's own verdict and what it did
/// since the last pass decide, both ways:
/// - critical: the parked resident bytes less the shortfall and at least one byte, so each pass lets the latest-needed
///   mind go until it is not;
/// - warn: the same while the OS displaced pages since the last pass (swapped or compressed more); with nothing
///   displaced, what is resident holds and nothing more comes back. The M5, 2026-12-12: warn is this 64 GiB host's
///   steady state with four minds, and giving back at every warn pass let a mind go each pass and paged one back in
///   at nearly every bind;
/// - normal, or no verdict: short of the OS's free target, less the shortfall; otherwise unbounded, so they come back.
/// `None`: the host bounds nothing (no reading, or a calm host short of nothing); the device's own working set still does.
fn host_room(host: Option<HostMemoryReading>, last: Option<HostMemoryReading>, resident: u64) -> Option<u64> {
    let reading = host?;
    let shortfall = reading.shortfall_bytes();
    let displaced = last.is_some_and(|last| reading.swapped_out_bytes > last.swapped_out_bytes || reading.compressed_bytes > last.compressed_bytes);
    match reading.pressure {
        Some(OsMemoryPressure::Critical) => Some(resident.saturating_sub(shortfall.max(1))),
        Some(OsMemoryPressure::Warn) if displaced => Some(resident.saturating_sub(shortfall.max(1))),
        Some(OsMemoryPressure::Warn) => Some(resident),
        Some(OsMemoryPressure::Normal) | None if shortfall > 0 => Some(resident.saturating_sub(shortfall)),
        Some(OsMemoryPressure::Normal) | None => None,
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
    // working set read from a clamped free (0 past the working set), so every parked mind stayed resident
    #[test]
    fn the_room_is_the_working_set_less_everything_resident_regardless() {
        let device = DeviceMemory { working_set: 55 * GB, allocated: 70 * GB };
        assert_eq!(room(device, 40 * GB as u64), 25 * GB as u64);
        assert_eq!(room(device, 10 * GB as u64), 0);
    }

    // what this catches: a calm host bounding the parked minds (it never does), or a host the OS reads under pressure
    // left unrelieved because its free target is met
    #[test]
    fn the_host_bounds_the_room_only_when_short() {
        let resident = 20 * GB as u64;
        assert_eq!(host_room(Some(reading(10, 5, OsMemoryPressure::Normal)), None, resident), None);
        assert_eq!(host_room(Some(reading(2 * GB as u64, 5 * GB as u64, OsMemoryPressure::Normal)), None, resident), Some(17 * GB as u64));
        assert_eq!(host_room(Some(reading(10, 5, OsMemoryPressure::Critical)), None, resident), Some(resident - 1));
        assert_eq!(host_room(None, None, resident), None);
    }

    // what this catches (the M5 2026-12-12): a host steady at warn letting a parked mind go every pass and paging one
    // back at nearly every bind, or a host displacing pages at warn left unrelieved
    #[test]
    fn warn_gives_back_only_while_the_os_displaces_pages() {
        let resident = 20 * GB as u64;
        let calm = reading(10, 5, OsMemoryPressure::Warn);
        assert_eq!(host_room(Some(calm), Some(calm), resident), Some(resident), "nothing displaced: what is resident holds");
        let swapping = HostMemoryReading { swapped_out_bytes: calm.swapped_out_bytes + 1, ..calm };
        assert_eq!(host_room(Some(swapping), Some(calm), resident), Some(resident - 1), "swapping: a mind goes");
        let compressing = HostMemoryReading { compressed_bytes: calm.compressed_bytes + 1, ..calm };
        assert_eq!(host_room(Some(compressing), Some(calm), resident), Some(resident - 1), "compressing: a mind goes");
    }

    // what this catches (the M5, 2026-12-12 21:50Z): a steady room refilled soonest-first traded a resident mind for a
    // sooner-needed one each pass, so with minds taking the Core in turn every bind missed (77 a minute)
    #[test]
    fn the_resident_keep_their_places_and_a_parked_mind_comes_back_only_into_free_room() {
        let (soon, later, last) = (PersonaId(uuid::Uuid::now_v7()), PersonaId(uuid::Uuid::now_v7()), PersonaId(uuid::Uuid::now_v7()));
        let order = [(soon, 4, false), (later, 4, true), (last, 4, true)];
        assert_eq!(keep_within(&order, 8), ([later, last].into_iter().collect(), 8), "full: the resident hold");
        assert_eq!(keep_within(&order, 12), ([soon, later, last].into_iter().collect(), 12), "room for her: she comes back");
        assert_eq!(keep_within(&order, 4), ([later].into_iter().collect(), 4), "shrunk: the latest-needed resident goes");
    }
}
