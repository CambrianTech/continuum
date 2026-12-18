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

mod arrival;
pub use arrival::{Answer, Coming, KvRoom, KV_ROOM};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    /// She is about to be bound (kv_pager/arrival.rs): her residency says which device, and the room is made for her
    /// need before her bind. The newest arrival is the one answered; the same arrival said again changes nothing.
    Coming { coming: Coming, residency: Option<ResidencyHandle> },
    /// That arrival is not coming after all (her turn ended, or another mind took the step): nothing is held for it.
    Withdrawn { mind: PersonaId, attempt: u64 },
    /// She left the engine with nothing parked (a one-off dropped): she is bound no longer.
    Left(PersonaId),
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
    /// What the OS has displaced and relief has not yet answered.
    displaced: Displaced,
    /// Every mind bound now, parked before or not: who could leave for an arrival.
    bound: HashSet<PersonaId>,
    /// The arrival being answered, and her residency (the device she is coming to; `None`: her first bind, she has
    /// no blocks yet).
    coming: Option<(Coming, Option<ResidencyHandle>)>,
    /// The minds heard to park or leave: what each answer is after.
    gone: u64,
    /// Its own state as last decided: the answer to that arrival.
    room: Arc<KvRoom>,
}

impl KvPager {
    /// Every mind it holds, soonest needed first: the horizon's order, then any off it (her hosting ended) after.
    fn by_need(&self) -> impl Iterator<Item = PersonaId> + '_ {
        self.order.iter().copied().filter(|mind| self.held.contains_key(mind)).chain(self.held.keys().copied().filter(|mind| !self.order.contains(mind)))
    }

    /// Relief: keep the soonest-needed parked minds within room, let the rest go.
    fn relieve(&mut self) {
        self.held.retain(|_, held| held.residency.resident().is_some()); // her blocks were freed: nothing of hers is held
        if self.coming.as_ref().is_some_and(|(_, residency)| residency.as_ref().is_some_and(|hers| hers.resident().is_none())) {
            self.coming = None; // her blocks were freed before her bind: nobody is coming
        }
        let coming = self.coming.as_ref().map(|(coming, _)| *coming);
        let device = self.held.values().find_map(|held| held.residency.device_memory()).or_else(|| self.coming.as_ref().and_then(|(_, residency)| residency.as_ref()?.device_memory()));
        let Some(device) = device else {
            self.keep.clear();
            self.keep.extend(self.held.keys().copied()); // no device here holds pages resident by a view
            self.answer(coming.map(|coming| Answer { coming, short: 0, leave: Vec::new(), after: self.gone })); // nor bounds a bind
            return;
        };
        let parked: u64 = self.held.values().filter(|held| !held.bound).map(|held| held.reached).sum();
        let resident: u64 = self.held.values().filter(|held| !held.bound && held.residency.resident() == Some(true)).map(|held| held.reached).sum();
        // the arriving mind keeps what she has resident, and her need comes out of the room before any parked mind's
        let taken = match coming {
            Some(coming) => {
                let hers = self.held.get(&coming.mind).filter(|held| !held.bound && held.residency.resident() == Some(true));
                match hers {
                    Some(held) => coming.need.saturating_add(held.reached),
                    None => coming.need,
                }
            }
            None => 0, // nobody coming takes nothing
        };
        let host = continuum_host::host_memory::read();
        // the resident keep their places before any comes back: minds take the Core in turn, so trading a resident
        // mind for a sooner-needed one misses at every bind (the M5, 2026-12-12 21:50Z: 77 let go and 77 missed a
        // minute at a steady room, each miss's step 93 ms against 33)
        let order: Vec<(PersonaId, u64, bool)> = self.by_need()
            .filter(|mind| coming.is_none_or(|coming| coming.mind != *mind))
            .filter_map(|mind| self.held.get(&mind).filter(|held| !held.bound).map(|held| (mind, held.reached, held.residency.resident() == Some(true))))
            .collect();
        let room = match host.and_then(|reading| host_room(reading, self.displaced.unanswered(reading), resident, &order)) {
            Some(host) => room(device, parked).min(host),
            None => room(device, parked),
        };
        let room = room.saturating_sub(taken);
        let (mut keep, kept) = keep_within(&order, room);
        keep.extend(coming.map(|coming| coming.mind));
        self.keep = keep;
        let (mut ended, mut away, mut given) = (0u32, 0u64, 0u64);
        for (mind, reached, _) in order {
            let Some(held) = self.held.get(&mind).filter(|_| !self.keep.contains(&mind)) else { continue };
            away += reached;
            match held.residency.set_resident(false) {
                Ok(Residency::Changed) => {
                    ended += 1;
                    given += reached;
                }
                Ok(Residency::Unchanged) => {}
                // bound since she parked (her bind told us after): her pages stay, and the next fact says so
                Err(ResidencyRefused::Bound | ResidencyRefused::Gone) => {}
            }
        }
        if ended > 0 {
            self.displaced.answered(given);
            continuum_base::probe!(
                class = "persona.kv_pager.relieved",
                room = room,
                kept = kept,
                away = away,
                given = given,
                ended = ended,
                working_set = device.working_set as u64,
                allocated = device.allocated as u64,
                host_pressure = ?host.and_then(|reading| reading.pressure),
                host_shortfall = ?host.map(|reading| reading.shortfall_bytes()),
                "the KV pager let the latest-needed parked minds' pages go, keeping the soonest within the working set"
            );
        }
        // her answer credits only what was given back: the device's account and each parked mind's residency, read now
        let answer = coming.map(|coming| {
            let device = self.coming.as_ref().and_then(|(_, residency)| residency.as_ref()?.device_memory()).unwrap_or(device); // unwrap_or: her blocks freed since, the reading above stands
            let others = (device.allocated as u64).saturating_sub(parked);
            let still: u64 = self.held.values().filter(|held| !held.bound && held.residency.resident() == Some(true)).map(|held| held.reached).sum();
            let short = arrival::Fit { working_set: device.working_set as u64, others, parked_resident: still, need: coming.need }.short();
            let leave = if short > 0 {
                let by_need: Vec<PersonaId> = self.by_need().collect(); // cold: once per arrival that does not fit
                arrival::leave_order(&self.bound, &by_need, coming.mind)
            } else {
                Vec::new()
            };
            Answer { coming, short, leave, after: self.gone }
        });
        self.answer(answer);
    }

    /// Its state says `answer`; a new value only when it differs, so an unchanged room wakes nobody.
    fn answer(&mut self, answer: Option<Answer>) {
        if self.room.answer != answer {
            if let Some(Answer { coming, short, leave, .. }) = answer.as_ref().filter(|answer| answer.short > 0) {
                continuum_base::probe!(class = "persona.kv_pager.short", key = ?coming.mind, need = coming.need, short = *short, leave = leave.len() as u64,
                    "a mind about to be bound does not fit after every parked mind that could go has gone");
            }
            self.room = Arc::new(KvRoom { answer });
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
    type Says = KvRoom;
    const SAYS: Option<TopicName> = Some(KV_ROOM);

    fn says(&self) -> Option<Arc<KvRoom>> {
        Some(Arc::clone(&self.room))
    }

    fn heard(&mut self, horizon: &Horizon<PersonaId>) {
        // least slack first; among equal slack the most recently served, whose next turn is the nearest
        let mut minds: Vec<_> = horizon.minds.iter().map(|upcoming| (upcoming.slack, unserved(upcoming.unserved), upcoming.mind)).collect();
        minds.sort_by_key(|&(slack, unserved, _)| (slack, unserved));
        self.order.clear();
        self.order.extend(minds.into_iter().map(|(_, _, mind)| mind));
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
                self.bound.remove(&mind);
                self.gone += 1;
            }
            KvAct::Bound(mind) => {
                if let Some(held) = self.held.get_mut(&mind) {
                    held.bound = true;
                }
                self.bound.insert(mind);
                if self.coming.as_ref().is_some_and(|(coming, _)| coming.mind == mind) {
                    self.coming = None; // she arrived
                }
            }
            KvAct::Grew => {}
            KvAct::Coming { coming, residency } => {
                if self.coming.as_ref().is_some_and(|(held, _)| *held == coming) {
                    return None; // the same arrival said again: its answer stands
                }
                self.coming = Some((coming, residency));
            }
            KvAct::Withdrawn { mind, attempt } => {
                if !self.coming.as_ref().is_some_and(|(coming, _)| coming.mind == mind && coming.attempt == attempt) {
                    return None; // an arrival already superseded or bound
                }
                self.coming = None;
            }
            KvAct::Left(mind) => {
                self.bound.remove(&mind);
                self.gone += 1;
            }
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

/// What the OS displaced (compressed, or swapped out and not back in) that relief has not answered with pages of its own.
#[derive(Debug, Default)]
struct Displaced {
    /// The displaced bytes relief has answered for, never more than are displaced now. `None` before the first reading.
    answered_for: Option<u64>,
}

impl Displaced {
    /// The bytes displaced beyond what relief answered for. What was displaced before the first reading is not ours to
    /// answer, and what the OS brought back is no longer asked for.
    fn unanswered(&mut self, reading: HostMemoryReading) -> u64 {
        let now = reading.compressed_bytes.saturating_add(reading.swapped_out_bytes.saturating_sub(reading.swapped_in_bytes));
        let answered_for = match self.answered_for {
            Some(before) => before.min(now),
            None => now,
        };
        self.answered_for = Some(answered_for);
        now - answered_for
    }

    /// Relief gave `bytes` back.
    fn answered(&mut self, bytes: u64) {
        self.answered_for = self.answered_for.map(|before| before.saturating_add(bytes));
    }
}

/// What the host leaves them. On unified memory a parked mind's wired pages are taken from the host and are file-backed,
/// so they are cheap to give back, but a mind goes and comes back whole: her next bind asks the device for all of her.
/// - critical: the parked resident bytes less the shortfall and at least one byte, so each pass lets the latest-needed
///   mind go until it is not;
/// - warn, or short of the OS's free target: the latest-needed minds whose whole bytes the host asked for, which is its
///   shortfall and what it displaced unanswered. A smaller ask waits until it has grown to a mind;
/// - otherwise unbounded, so they come back.
///
/// `None`: the host bounds nothing; the device's own working set still does. `order` is soonest needed first.
fn host_room(reading: HostMemoryReading, unanswered: u64, resident: u64, order: &[(PersonaId, u64, bool)]) -> Option<u64> {
    let shortfall = reading.shortfall_bytes();
    match reading.pressure {
        Some(OsMemoryPressure::Critical) => Some(resident.saturating_sub(shortfall.max(1))),
        Some(OsMemoryPressure::Warn) => Some(resident.saturating_sub(whole_minds(order, shortfall.saturating_add(unanswered)))),
        Some(OsMemoryPressure::Normal) | None if shortfall > 0 => {
            Some(resident.saturating_sub(whole_minds(order, shortfall.saturating_add(unanswered))))
        }
        Some(OsMemoryPressure::Normal) | None => None,
    }
}

/// The bytes of the latest-needed resident minds that `asked` covers whole.
fn whole_minds(order: &[(PersonaId, u64, bool)], asked: u64) -> u64 {
    let mut given = 0u64;
    for &(_, reached, _) in order.iter().rev().filter(|(_, _, resident)| *resident) {
        if given + reached > asked {
            break;
        }
        given += reached;
    }
    given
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

    fn minds(reached: &[u64]) -> Vec<(PersonaId, u64, bool)> {
        reached.iter().map(|&bytes| (PersonaId(uuid::Uuid::now_v7()), bytes, true)).collect()
    }

    // what this catches: a calm host bounding the parked minds (it never does), or a critical host left unrelieved
    // because its free target is met
    #[test]
    fn the_host_bounds_the_room_only_when_it_asks() {
        let order = minds(&[4, 4]);
        assert_eq!(host_room(reading(10, 5, OsMemoryPressure::Normal), 9, 8, &order), None);
        assert_eq!(host_room(reading(10, 5, OsMemoryPressure::Critical), 0, 8, &order), Some(7));
        assert_eq!(host_room(reading(1, 5, OsMemoryPressure::Normal), 0, 8, &order), Some(4), "short of a whole mind: she goes");
    }

    // what this catches (the M5, 2026-12-17 16:02Z and 09:22Z): a host at warn and short of nothing, or short 62 MB, let a
    // whole 0.9-3.3 GB mind go for one displaced byte; her next bind asked for all of her 8 s later, 19 times of 19, and
    // twice that request never returned
    #[test]
    fn a_mind_goes_only_once_the_host_asked_for_all_of_her() {
        let order = minds(&[943, 3_303]);
        let warn = reading(10, 5, OsMemoryPressure::Warn);
        assert_eq!(host_room(warn, 1, 4_246, &order), Some(4_246), "one byte: nobody goes");
        assert_eq!(host_room(warn, 3_302, 4_246, &order), Some(4_246), "a sooner, smaller mind never goes in her place");
        assert_eq!(host_room(warn, 3_303, 4_246, &order), Some(943), "asked for all of her: the latest-needed goes");
    }

    // what this catches: an ask answered twice (every pass letting another mind go for the same displaced bytes), and one
    // kept after the OS brought the pages back
    #[test]
    fn displaced_bytes_are_answered_once_and_forgotten_when_they_come_back() {
        let at = |compressed, out, back| HostMemoryReading { compressed_bytes: compressed, swapped_out_bytes: out, swapped_in_bytes: back, ..reading(10, 5, OsMemoryPressure::Warn) };
        let mut displaced = Displaced::default();
        assert_eq!(displaced.unanswered(at(100, 50, 20)), 0, "displaced before we looked");
        assert_eq!(displaced.unanswered(at(130, 60, 20)), 40);
        displaced.answered(40);
        assert_eq!(displaced.unanswered(at(130, 60, 20)), 0);
        assert_eq!(displaced.unanswered(at(110, 60, 60)), 0, "brought back");
        assert_eq!(displaced.unanswered(at(125, 60, 60)), 15, "displaced again since");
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

    // what this catches: a stale answer read as the newest arrival's (a superseded attempt's "fits" binding the next
    // mind), a withdrawal of an old attempt cancelling the current one, an arrival left pending after she bound or
    // withdrew (every later bind priced against a mind who is not coming), and a departure that leaves the room's
    // state unchanged (the driver that made a mind leave would wait on it for ever)
    #[test]
    fn the_room_answers_the_newest_arrival_and_changes_with_every_departure() {
        let (first, second, other) = (PersonaId(uuid::Uuid::now_v7()), PersonaId(uuid::Uuid::now_v7()), PersonaId(uuid::Uuid::now_v7()));
        let coming = |mind, attempt| Coming { mind, attempt, need: 4 };
        let say = |pager: &mut KvPager, coming| pager.act(KvAct::Coming { coming, residency: None });
        let answered = |pager: &KvPager| pager.says().and_then(|room| room.answer.as_ref().map(|answer| (answer.coming, answer.after)));
        let mut pager = KvPager::default();
        assert_eq!(answered(&pager), None, "nobody coming");
        say(&mut pager, coming(first, 1));
        assert_eq!(answered(&pager), Some((coming(first, 1), 0)));
        let before = pager.says();
        say(&mut pager, coming(first, 1));
        assert!(before.zip(pager.says()).is_some_and(|(was, now)| Arc::ptr_eq(&was, &now)), "said again: the same state, nothing republished");
        say(&mut pager, coming(second, 2));
        assert_eq!(answered(&pager), Some((coming(second, 2), 0)), "two arrivals: the newest is answered");
        pager.act(KvAct::Withdrawn { mind: first, attempt: 1 });
        assert_eq!(answered(&pager), Some((coming(second, 2), 0)), "a superseded attempt's withdrawal cancels nothing");
        pager.act(KvAct::Left(other));
        assert_eq!(answered(&pager), Some((coming(second, 2), 1)), "a departure is a new answer");
        pager.act(KvAct::Withdrawn { mind: second, attempt: 2 });
        assert_eq!(answered(&pager), None, "cancelled");
        say(&mut pager, coming(second, 3));
        pager.act(KvAct::Bound(second));
        assert_eq!(answered(&pager), None, "she arrived");
        say(&mut pager, coming(second, 4));
        assert_eq!(answered(&pager), Some((coming(second, 4), 1)), "she comes again after a restore: a new attempt, a new answer");
    }
}
