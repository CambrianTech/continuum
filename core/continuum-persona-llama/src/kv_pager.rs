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
//! Its unit is a page (relief.rs): one run of a mind's rows in every layer's K and V, kept or let go together, so
//! relief gives back what is lacking and no more, the least-reused minds' pages first. The chapter's next steps (shared
//! pages held once, the next activity's subtree) refine it, and a discrete device's leaf moves the same decisions by DMA.

mod arrival;
mod limit;
mod relief;
#[cfg(feature = "test-fixtures")]
pub use limit::Relieved;
pub(crate) use arrival::{pages_reached, resident_of};
pub use arrival::{Answer, Coming, KvRoom, Price, Reached, KV_ROOM};
use relief::{Seen, Slot, Stamp};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use continuum_flow::dataflow::TopicName;
use continuum_flow::Qos;
use continuum_host::host_memory::{HostMemoryReading, OsMemoryPressure};
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::Measured;
use continuum_sage::readiness::{Advanced, Horizon, Needs, Readies};
use llama::{DeviceMemory, Page, PageRun, ResidencyHandle, ResidencyRefused};

/// Where the KV pager's readiness table is published, state keyed `Key::ONE`.
pub const KV_READINESS: TopicName = TopicName("persona/kv-readiness");

/// Idle external contexts relinquish pages before an idle resident.
/// Demand on the horizon and announced arrivals retain their normal protection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    Resident,
    External,
}

/// What the driver tells the KV pager: facts, never decisions.
pub enum KvAct {
    /// She parked: her residency and her reached pages' bytes as she parked.
    Parked { mind: PersonaId, standing: Standing, residency: ResidencyHandle, reached: u64 },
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
    /// A test caps the room relief plans the parked minds into, and hears what each capped pass gave back (limit.rs);
    /// `None` removes the cap.
    #[cfg(feature = "test-fixtures")]
    LimitParkedRoom(Option<(u64, tokio::sync::mpsc::UnboundedSender<Relieved>)>),
}

impl KvAct {
    /// Whether this fact only asks for the room to be read again, so it need not be said while another fact still waits
    /// to be heard. The pager owns the answer: its teller never lists the variants.
    pub fn only_reads_the_room(&self) -> bool {
        matches!(self, Self::Grew)
    }
}

/// The KV pager never refuses a mind: one it cannot bring back now waits for room, and her bind brings her back. A unit
/// it does not finish says why, so readiness asks again at the next act and never counts it as moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KvRefusal {
    /// Planned in an older pass, or before she was bound and parked again: the newer plan is asked for.
    Superseded,
    /// The fork brought back less than planned (`None`: her pages could not be read back after).
    Short { brought: Option<u64>, planned: u64 },
}

struct Held {
    standing: Standing,
    residency: ResidencyHandle,
    reached: u64,
    bound: bool,
    /// Which parking this is (the pager's count of departures when she parked): a plan for an older one is stale.
    parked: u64,
}

/// An arrival as the pager heard it.
struct Announced {
    coming: Coming,
    /// The device she is coming to; `None`: her first bind, she has no blocks yet.
    residency: Option<ResidencyHandle>,
}

/// The leaf: every mind it was told of, the horizon's order, and who relief keeps.
#[derive(Default)]
pub struct KvPager {
    held: HashMap<PersonaId, Held>,
    /// The horizon's minds, soonest needed first: who leaves the Core for an arrival (arrival.rs).
    order: Vec<PersonaId>,
    /// How soon each mind on the horizon steps again: the order relief keeps pages in (relief.rs).
    seen: HashMap<PersonaId, Seen>,
    /// The let-go pages relief brings back, each mind's as runs, with the pass and parking they were planned in.
    bring: HashMap<PersonaId, (Stamp, Arc<[PageRun]>)>,
    /// Relief's passes: what a bring-back's stamp names.
    pass: u64,
    /// Pages the fork could not read or change since relief last said so, and the last refusal: carried by the next
    /// `relieved` row, so no refusal passes unsaid.
    unread: Unread,
    /// What the OS has displaced and relief has not yet answered.
    displaced: Displaced,
    /// Every mind bound now, parked before or not: who could leave for an arrival.
    bound: HashSet<PersonaId>,
    /// The arrival being answered.
    coming: Option<Announced>,
    /// The minds heard to park or leave: what each answer is after.
    gone: u64,
    /// Its own state as last decided: the answer to that arrival.
    room: Arc<KvRoom>,
    /// The parked and bound-idle counts last said for a pass that gave nothing while the host was short: said again only
    /// when they change.
    nothing: Option<(u64, u64)>,
    /// A test's cap on the parked minds' room (limit.rs); nothing without the feature.
    limit: limit::Limit,
}

impl KvPager {
    /// Every mind it holds, soonest needed first: the horizon's order, then any off it (her hosting ended) after.
    fn by_need(&self) -> impl Iterator<Item = PersonaId> + '_ {
        self.order.iter().copied().filter(|mind| self.held.contains_key(mind)).chain(self.held.keys().copied().filter(|mind| !self.order.contains(mind)))
    }

    /// Relief: keep the parked minds' most-reused pages within room, let the rest go a page at a time.
    fn relieve(&mut self) {
        // the arriving mind's pages, read once a pass: what she holds among the parked and what she still needs come from
        // this one reading, or a page moving between two would be counted in both or in neither (Codex on 91913897b4)
        let mut hers = self.coming.as_ref().and_then(|said| said.residency.as_ref().map(|hers| (said.coming.mind, hers.pages())));
        if matches!(hers, Some((_, Err(ResidencyRefused::Gone)))) {
            self.coming = None; // her blocks were freed before her bind: nobody is coming
        }
        let arriving = self.coming.as_ref().map(|said| {
            let parked = self.held.get(&said.coming.mind).is_some_and(|held| !held.bound);
            Arriving::read(said.coming.price, hers.as_ref().and_then(|(_, read)| read.as_ref().ok()).map(Vec::as_slice), parked) // ok: a refusal is said below
        });
        // each parked mind's pages, read once a pass; a mind whose blocks were freed is held no longer
        let mut pages: HashMap<PersonaId, Vec<Page>> = HashMap::new();
        let (mut gone, mut unread) = (Vec::new(), Vec::new());
        for (mind, held) in &self.held {
            let read = match hers.take_if(|(arriving, _)| *arriving == *mind) {
                Some((_, read)) => read,
                None => held.residency.pages(),
            };
            match read {
                Ok(read) => {
                    if !held.bound {
                        pages.insert(*mind, read);
                    }
                }
                Err(ResidencyRefused::Gone) => gone.push(*mind),
                Err(refused) => unread.push((*mind, refused)), // neither kept nor let go this pass
            }
        }
        if let Some((arriving, Err(refused))) = hers {
            if refused != ResidencyRefused::Gone {
                self.unread.saw(arriving, refused); // held by nobody here: no other line says it
            }
        }
        for mind in gone {
            self.held.remove(&mind);
        }
        // an unread parked mind's reach is held as resident and never planned: her bytes are still in `parked`, so the
        // room would otherwise count them as free for another mind's return (Codex on 4a8178191c). The arriving mind's need
        // is already all her prompt reaches when she could not be read: only what she parked beyond that is held here
        let coming = self.coming.as_ref().map(|said| said.coming);
        let unread_reach: u64 = unread.iter().filter_map(|(mind, _)| self.held.get(mind).map(|held| (mind, held.reached)))
            .map(|(mind, reached)| match coming {
                Some(coming) if coming.mind == *mind => coming.price.beyond(reached),
                Some(_) | None => reached,
            })
            .sum();
        for (mind, refused) in unread {
            self.unread.saw(mind, refused);
        }
        let device = self.held.values().find_map(|held| held.residency.device_memory()).or_else(|| self.coming.as_ref().and_then(|said| said.residency.as_ref()?.device_memory()));
        let Some(device) = device else {
            self.limit.unsupported();
            self.bring.clear(); // no device here holds pages resident by a view
            self.answer(coming.map(|coming| Answer { coming, short: 0, leave: Vec::new(), after: self.gone })); // nor bounds a bind
            return;
        };
        let parked: u64 = self.held.values().filter(|held| !held.bound).map(|held| held.reached).sum();
        let resident: u64 = pages.values().map(|pages| resident_of(pages)).sum();
        // the arriving mind keeps what she has resident, and her need comes out of the room before any parked mind's
        let weighed: HashMap<PersonaId, Seen> = pages.keys().filter(|mind| coming.is_none_or(|coming| coming.mind != **mind))
            .map(|mind| (*mind, Seen::parked(self.seen.get(mind).copied(), self.held[mind].standing))).collect(); // cold: once a relief pass
        let slots = relief::slots(&relief::ranked(&weighed), &pages);
        let host = continuum_host::host_memory::read();
        let asked = host.map(|reading| (reading, self.displaced.unanswered(reading)));
        let room = relief::plannable(ParkedPages { resident, slots: &slots }.room_left(room(device, parked), asked, arriving), unread_reach);
        let room = self.limit.cap(room);
        let plan = relief::plan(&slots, room);
        let (mut ended, mut given, mut refusals) = (0u32, 0u64, Vec::new());
        for (mind, runs) in &plan.let_go {
            let (Some(held), Some(before)) = (self.held.get(mind), pages.get(mind)) else { continue };
            for run in runs {
                match held.residency.set_pages(*run, false) {
                    Ok(changed) => ended += changed,
                    // bound since she parked (her bind told us after): her pages stay, and the next fact says so
                    Err(ResidencyRefused::Bound | ResidencyRefused::Gone) => {}
                    Err(refused) => refusals.push((*mind, refused)), // they stay resident
                }
            }
            // what was given is read back, never planned: a refused or partial release opened less room. It is residency the
            // device no longer requests, never a proof the memory was physically released: the host's next reading says that
            match held.residency.pages() {
                Ok(after) => {
                    let gave = relief::changed_bytes(before, &after, runs, false);
                    given += gave;
                    self.limit.gave(*mind, gave);
                }
                Err(ResidencyRefused::Gone) => {}
                Err(refused) => refusals.push((*mind, refused)), // unknown: counted as nothing given
            }
        }
        self.limit.passed();
        self.pass += 1;
        let pass = self.pass;
        // an unchanged return keeps its stamp, so a unit already preparing it is still this plan's
        let before = std::mem::take(&mut self.bring);
        for (mind, runs) in relief::admitted(plan.bring, plan.given, given) {
            let Some(held) = self.held.get(&mind) else { continue };
            let stamp = match before.get(&mind) {
                Some((was, same)) if **same == *runs && was.parked == held.parked => *was,
                _ => Stamp { pass, parked: held.parked },
            };
            self.bring.insert(mind, (stamp, Arc::from(runs)));
        }
        for (mind, refused) in refusals {
            self.unread.saw(mind, refused);
        }
        // the host is short and relief gave nothing: who holds the pages says why (everyone parked already let go, or
        // the minds left are bound, and a bound mind off the horizon is idle with her pages held). Said when it changes,
        // never every pass
        let bound_idle = self.bound.iter().filter(|mind| !matches!(self.seen.get(*mind), Some(Seen::Waiting { .. }))).count() as u64;
        let nothing = (ended == 0 && host.is_some_and(|reading| reading.shortfall_bytes() > 0)).then_some((pages.len() as u64, bound_idle));
        let nothing_new = nothing.is_some() && nothing != self.nothing;
        self.nothing = nothing;
        if ended > 0 || self.unread.count > 0 {
            self.displaced.answered(given);
        }
        if ended > 0 || self.unread.count > 0 || nothing_new {
            let unread = std::mem::take(&mut self.unread);
            continuum_base::probe!(
                class = "persona.kv_pager.relieved",
                room = room,
                kept = plan.kept,
                planned = plan.given,
                given = given,
                unread_reach = unread_reach,
                ended = ended,
                minds = plan.let_go.len() as u64,
                parked = pages.len() as u64,
                bound = self.bound.len() as u64,
                bound_idle = bound_idle,
                working_set = device.working_set as u64,
                allocated = device.allocated as u64,
                host_pressure = ?host.and_then(|reading| reading.pressure),
                host_shortfall = ?host.map(|reading| reading.shortfall_bytes()),
                unread = unread.count,
                last_unread = ?unread.last,
                "the KV pager let the least-reused parked pages go, keeping the rest within the working set"
            );
        }
        // her answer credits only what was given back: the device's account and each parked mind's residency, read now
        let answer = coming.zip(arriving).map(|(coming, arriving)| {
            let device = self.coming.as_ref().and_then(|said| said.residency.as_ref()?.device_memory()).unwrap_or(device); // unwrap_or: her blocks freed since, the reading above stands
            let others = (device.allocated as u64).saturating_sub(parked);
            let still = resident.saturating_sub(given).saturating_add(unread_reach);
            let short = arrival::Fit { working_set: device.working_set as u64, others, parked_resident: still, need: arriving.need }.short();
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
                continuum_base::probe!(class = "persona.kv_pager.short", key = ?coming.mind, need = coming.price.need(), short = *short, leave = leave.len() as u64,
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
    type Work = Bring;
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
        self.seen.clear();
        self.seen.extend(horizon.minds.iter().map(|upcoming| (upcoming.mind, Seen::Waiting { unserved: upcoming.unserved, slack: upcoming.slack })));
        self.relieve();
    }

    /// Her let-go pages to bring back: she is parked and relief found room for them.
    fn needs(&mut self, mind: PersonaId) -> Needs<Bring> {
        let Some(held) = self.held.get(&mind).filter(|held| !held.bound) else { return Needs::Nothing };
        let Some((stamp, runs)) = self.bring.get(&mind).filter(|(_, runs)| !runs.is_empty()) else { return Needs::Nothing };
        match held.residency.pages() {
            Ok(pages) => Needs::Work(Bring { stamp: *stamp, runs: Arc::clone(runs), bytes: runs.iter().map(|run| run_bytes(&pages, *run)).sum() }),
            Err(ResidencyRefused::Gone) => Needs::Nothing, // freed: nothing of hers to bring
            Err(refused) => {
                self.unread.saw(mind, refused); // her bind requests every page
                Needs::Nothing
            }
        }
    }

    fn left(work: &Bring) -> u64 {
        work.bytes
    }

    /// Her pages made resident ahead of her bind, a run at a time, on this worker while the Core decodes another. A unit
    /// planned in an older pass or parking is not done: readiness keeps a preparing unit across acts, so it may arrive
    /// after a newer plan, a bind or another parking (Codex on 233668f02d). What came back is read back from the fork.
    /// `request_took` is the request's own time; her first use after it (the step that reads her) is the bind's
    /// `blocks.moved` and her first `step_split`, so the two are never one number.
    async fn advance(&mut self, mind: PersonaId, work: Bring) -> Advanced<Bring, KvRefusal> {
        let planned = self.bring.get(&mind).map(|(stamp, _)| *stamp);
        let Some(held) = self.held.get(&mind).filter(|held| relief::current(work.stamp, held.parked, held.bound, planned)) else {
            return Advanced::Refused(KvRefusal::Superseded);
        };
        let requested = std::time::Instant::now();
        let before = held.residency.pages();
        let mut changed = 0u32;
        for run in work.runs.iter() {
            match held.residency.set_pages(*run, true) {
                Ok(n) => changed += n,
                Err(ResidencyRefused::Bound | ResidencyRefused::Gone) => return Advanced::Refused(KvRefusal::Superseded), // her bind brought her
                Err(refused) => self.unread.saw(mind, refused), // her bind requests them
            }
        }
        let request_took = requested.elapsed();
        let brought = match (before, held.residency.pages()) {
            (Ok(before), Ok(after)) => Some(relief::changed_bytes(&before, &after, &work.runs, true)),
            (Err(refused), _) | (_, Err(refused)) => {
                self.unread.saw(mind, refused);
                None
            }
        };
        self.bring.remove(&mind); // this plan's, as checked above
        if changed > 0 {
            continuum_base::probe!(class = "persona.kv_pager.brought", key = ?mind, planned = work.bytes, brought = ?brought, pages = changed,
                runs = work.runs.len() as u64, request_took = ?request_took, "the KV pager brought a parked mind's pages back ahead of her bind");
        }
        match brought {
            Some(bytes) if bytes >= work.bytes => Advanced::Done,
            brought => Advanced::Refused(KvRefusal::Short { brought, planned: work.bytes }),
        }
    }

    fn act(&mut self, act: KvAct) -> Option<(PersonaId, Advanced<Bring, KvRefusal>)> {
        match act {
            KvAct::Parked { mind, standing, residency, reached } => {
                self.gone += 1;
                self.held.insert(mind, Held { standing, residency, reached, bound: false, parked: self.gone });
                self.bound.remove(&mind);
            }
            KvAct::Bound(mind) => {
                if let Some(held) = self.held.get_mut(&mind) {
                    held.bound = true;
                }
                self.bound.insert(mind);
                if self.coming.as_ref().is_some_and(|said| said.coming.mind == mind) {
                    self.coming = None; // she arrived
                }
            }
            KvAct::Grew => {}
            KvAct::Coming { coming, residency } => {
                if self.coming.as_ref().is_some_and(|said| said.coming == coming) {
                    return None; // the same arrival said again: its answer stands
                }
                self.coming = Some(Announced { coming, residency });
            }
            KvAct::Withdrawn { mind, attempt } => {
                if !self.coming.as_ref().is_some_and(|said| said.coming.mind == mind && said.coming.attempt == attempt) {
                    return None; // an arrival already superseded or bound
                }
                self.coming = None;
            }
            KvAct::Left(mind) => {
                self.bound.remove(&mind);
                self.gone += 1;
            }
            #[cfg(feature = "test-fixtures")]
            KvAct::LimitParkedRoom(set) => self.limit.set(set),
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

/// The fork's refusals to read or change pages since relief last said so: how many, and the last.
#[derive(Debug, Default)]
struct Unread {
    count: u64,
    last: Option<(PersonaId, ResidencyRefused)>,
}

impl Unread {
    fn saw(&mut self, mind: PersonaId, refused: ResidencyRefused) {
        self.count += 1;
        self.last = Some((mind, refused));
    }
}

/// What a parked mind's let-go pages bring back: her runs, and their bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bring {
    stamp: Stamp,
    runs: Arc<[PageRun]>,
    bytes: u64,
}

/// The bytes of `run` of her pages.
fn run_bytes(pages: &[Page], run: PageRun) -> u64 {
    // u32 to usize: lossless on every target we build
    pages.iter().skip(run.first as usize).take(run.count as usize).map(|page| page.bytes).sum()
}

/// What the working set leaves the parked minds: everything else the device has allocated (weights, compute, bound
/// minds' pages) is resident whatever this decides, and parked pages are allocated whether resident or not.
fn room(device: DeviceMemory, parked: u64) -> u64 {
    let others = (device.allocated as u64).saturating_sub(parked);
    (device.working_set as u64).saturating_sub(others)
}

/// The arriving mind, as the parked minds' room sees her: the bytes her bind adds, and those of hers among the parked.
#[derive(Debug, Clone, Copy)]
struct Arriving {
    need: u64,
    resident: u64,
}

impl Arriving {
    /// Her bind at `price`, by one reading of her `pages` (`None`: no blocks, or a read refused): she needs her reach's
    /// cold pages, and holds among the parked every resident page of hers, inside her reach or past it, so each byte is
    /// counted once. She holds nothing among the parked unless she is `parked`.
    fn read(price: Price, pages: Option<&[Page]>, parked: bool) -> Self {
        let held = match pages {
            Some(pages) if parked => resident_of(pages),
            Some(_) | None => 0,
        };
        let read = match (pages, price.read) {
            (Some(pages), Some(priced)) => Some(Reached::of(pages, priced.pages)),
            (None, _) | (_, None) => None, // unread now, or never priced by her pages: all she reaches
        };
        Self { need: Price { read, ..price }.need(), resident: held }
    }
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

/// The parked minds' pages as one relief pass reads them.
struct ParkedPages<'a> {
    /// Every parked mind's resident bytes, the arriving mind's among them.
    resident: u64,
    /// The pages relief may keep or let go, most worth keeping first: never the arriving mind's.
    slots: &'a [Slot],
}

impl ParkedPages<'_> {
    /// What `device_room` and the host leave them beside `arriving`. Her resident pages are hers under either bound. Her
    /// need is the device's to fit. The host's bound is what it asked back, so her need is no part of it, except at
    /// critical, where nothing may grow: charged at warn, every bind let go what the last had brought (the M5, 2026-12-21
    /// 18:06Z: 76.4 GB let go and 72.7 GB requested back in 110 s, 42 GB allocated of 55.7, the host asking nothing).
    fn room_left(&self, device_room: u64, asked: Option<(HostMemoryReading, u64)>, arriving: Option<Arriving>) -> u64 {
        let (need, hers) = match arriving {
            Some(arriving) => (arriving.need, arriving.resident),
            None => (0, 0), // nobody coming takes nothing
        };
        let device_room = device_room.saturating_sub(need);
        let host = asked.and_then(|(reading, unanswered)| {
            let bound = self.host_room(reading, unanswered)?;
            Some(if reading.pressure == Some(OsMemoryPressure::Critical) { bound.saturating_sub(need) } else { bound })
        });
        let room = match host {
            Some(host) => device_room.min(host),
            None => device_room,
        };
        room.saturating_sub(hers)
    }

    /// What the host leaves them. On unified memory a parked mind's wired pages are taken from the host and are
    /// file-backed, so they are cheap to give back, a page at a time (relief.rs):
    /// - critical: the parked resident bytes less the shortfall and at least one byte, so each pass lets the least-reused
    ///   page go until it is not;
    /// - warn, or short of the OS's free target: the least-reused pages the host's ask covers whole, which is its
    ///   shortfall and what it displaced unanswered. A smaller ask waits until it has grown to a page;
    /// - otherwise unbounded, so they come back.
    ///
    /// `None`: the host bounds nothing; the device's own working set still does.
    fn host_room(&self, reading: HostMemoryReading, unanswered: u64) -> Option<u64> {
        let shortfall = reading.shortfall_bytes();
        let answered = || Some(self.resident.saturating_sub(relief::whole_pages(self.slots, shortfall.saturating_add(unanswered))));
        match reading.pressure {
            Some(OsMemoryPressure::Critical) => Some(self.resident.saturating_sub(shortfall.max(1))),
            Some(OsMemoryPressure::Warn) => answered(),
            Some(OsMemoryPressure::Normal) | None if shortfall > 0 => answered(),
            Some(OsMemoryPressure::Normal) | None => None,
        }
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

    /// One resident page per entry, each its own mind, most worth keeping first.
    fn minds(bytes: &[u64]) -> Vec<Slot> {
        bytes.iter().map(|&bytes| Slot { mind: PersonaId(uuid::Uuid::now_v7()), page: 0, bytes, resident: true }).collect()
    }

    // what this catches: a calm host bounding the parked minds (it never does), or a critical host left unrelieved
    // because its free target is met
    #[test]
    fn the_host_bounds_the_room_only_when_it_asks() {
        let order = minds(&[4, 4]);
        assert_eq!(ParkedPages { resident: 8, slots: &order }.host_room(reading(10, 5, OsMemoryPressure::Normal), 9), None);
        assert_eq!(ParkedPages { resident: 8, slots: &order }.host_room(reading(10, 5, OsMemoryPressure::Critical), 0), Some(7));
        assert_eq!(ParkedPages { resident: 8, slots: &order }.host_room(reading(1, 5, OsMemoryPressure::Normal), 0), Some(4), "short of a whole page: it goes");
    }

    // what this catches (the M5, 2026-12-17 16:02Z and 09:22Z): a host at warn and short of nothing, or short 62 MB, let a
    // whole 0.9-3.3 GB mind go for one displaced byte; now a page goes only once the host asked for all of it
    #[test]
    fn a_page_goes_only_once_the_host_asked_for_all_of_it() {
        let order = minds(&[943, 3_303]);
        let warn = reading(10, 5, OsMemoryPressure::Warn);
        assert_eq!(ParkedPages { resident: 4_246, slots: &order }.host_room(warn, 1), Some(4_246), "one byte: nothing goes");
        assert_eq!(ParkedPages { resident: 4_246, slots: &order }.host_room(warn, 3_302), Some(4_246), "a more-reused, smaller page never goes in its place");
        assert_eq!(ParkedPages { resident: 4_246, slots: &order }.host_room(warn, 3_303), Some(943), "asked for all of it: the least-reused page goes");
    }

    const PAGE: u64 = 471_859_200;

    // what this catches (the M5, 2026-12-21 18:06:40Z, its own bytes): an arrival's need charged to a host at warn that
    // asked for nothing, or left out of the device's room or of a critical host's
    #[test]
    fn an_arrival_takes_the_devices_room_and_the_hosts_only_at_critical() {
        let slots = minds(&[PAGE; 15]);
        let resident = 15 * PAGE;
        let parked = ParkedPages { resident, slots: &slots };
        let need = 1_903_984_640;
        let arriving = Some(Arriving { need, resident: 0 });
        let ample = 20 * GB as u64;
        let warn = reading(10, 5, OsMemoryPressure::Warn);
        assert_eq!(parked.room_left(ample, Some((warn, 0)), arriving), resident, "the host asked for nothing: nothing goes");
        assert_eq!(parked.room_left(ample, Some((warn, PAGE)), arriving), resident - PAGE, "what it displaced is answered");
        let short = reading(5, 5 + 2 * PAGE, OsMemoryPressure::Warn);
        assert_eq!(parked.room_left(ample, Some((short, 0)), arriving), resident - 2 * PAGE, "its shortfall is answered, her need not added");
        assert_eq!(parked.room_left(resident, Some((warn, 0)), arriving), resident - need, "a full device makes room for her");
        let critical = reading(10, 5, OsMemoryPressure::Critical);
        assert_eq!(parked.room_left(ample, Some((critical, 0)), arriving), resident - 1 - need, "at critical nothing grows");
        let hers = Some(Arriving { need: 0, resident: PAGE });
        assert_eq!(ParkedPages { resident: resident + PAGE, slots: &slots }.room_left(ample, Some((warn, 0)), hers), resident, "her resident pages stay hers");
    }

    // what this catches (the same minute): three minds of 15, 4 and 3 pages taking turns on a device that holds them all,
    // each let go for the next. Every turn is planned twice, as the pager hears it: she is announced, then the leaver is
    // heard to park before her bind is, her pages resident and her need read again. The second device holds
    // the three and not a byte more, where charging what is already resident lets another's pages go (Codex on 2e13bef158)
    #[test]
    fn minds_that_fit_take_turns_without_letting_each_other_go() {
        let sizes = [15usize, 4, 3];
        let who = minds(&sizes.map(|_| PAGE));
        let all = 22 * PAGE as usize;
        for device in [DeviceMemory { working_set: 55_662_788_608, allocated: 41_962_766_336 }, DeviceMemory { working_set: all, allocated: all }] {
            let mut resident = sizes.map(|pages| vec![Page { bytes: PAGE, resident: false }; pages]);
            let warn = Some((reading(10, 5, OsMemoryPressure::Warn), 0));
            let mut bound = 2;
            for turn in 0..9 {
                let coming = turn % 3;
                for heard_parked in [false, true] {
                    if heard_parked {
                        resident[coming].iter_mut().for_each(|page| page.resident = true); // her bind requested every page, and the pager has not heard it yet
                    }
                    let parked: Vec<usize> = (0..3).filter(|mind| heard_parked || *mind != bound).collect();
                    let slots: Vec<Slot> = parked.iter().filter(|mind| **mind != coming)
                        .flat_map(|&mind| resident[mind].iter().zip(0u32..).map(move |(held, page)| (mind, held.resident, page)))
                        .map(|(mind, resident, page)| Slot { mind: who[mind].mind, page, bytes: PAGE, resident }).collect();
                    let reached: u64 = parked.iter().map(|&mind| sizes[mind] as u64 * PAGE).sum();
                    let pages = ParkedPages { resident: parked.iter().map(|&mind| resident_of(&resident[mind])).sum(), slots: &slots };
                    let hers = &resident[coming];
                    let reach = sizes[coming] as u64 * PAGE;
                    let price = Price { reach, read: Some(Reached::of(hers, sizes[coming])) };
                    let arriving = Arriving::read(price, Some(hers), true);
                    let plan = relief::plan(&slots, pages.room_left(room(device, reached), warn, Some(arriving)));
                    assert_eq!(plan.given, 0, "turn {turn}: {} let go for an arrival the device holds", plan.given);
                }
                bound = coming;
            }
            assert!(resident.iter().flatten().all(|page| page.resident), "every page is resident once each mind has had a turn");
        }
    }

    /// The M5's three minds, 2026-12-21 18:23:39-18:24:34Z (build 487587251b, host at warn and short of nothing): their
    /// pages, the bytes each bind asked past them, and the order they took turns in, 37 times over.
    const REACHED: [usize; 3] = [15, 4, 3];
    const BESIDE: [u64; 3] = [62_054_400, 16_547_840, 12_410_880];
    const ORDER: [usize; 4] = [1, 0, 2, 0];
    /// Pages let go and pages missed at each of those turns, as the ledger recorded them: 148 of 148.
    const RECORDED: [(u64, u64); 4] = [(5, 4), (4, 5), (4, 3), (3, 4)];

    fn as_recorded(turns: &[(u64, u64)]) -> bool {
        turns.len() == 148 && turns.chunks(4).all(|round| round == RECORDED)
    }

    #[derive(Clone, Copy)]
    enum Room {
        /// The build that thrashed: an arrival's need charged to the host's bound at any pressure.
        Charged,
        /// `ParkedPages::room_left`.
        Left,
    }

    struct Turns {
        who: [PersonaId; 3],
        pages: HashMap<PersonaId, Vec<Page>>,
        stepped: [u64; 3],
        now: u64,
        host: HostMemoryReading,
        displaced: Displaced,
    }

    impl Turns {
        /// The first mind bound with every page of hers, the others with none.
        fn under(pressure: OsMemoryPressure) -> Self {
            let who = [(); 3].map(|()| PersonaId(uuid::Uuid::now_v7()));
            let held = |mind: usize| (who[mind], vec![Page { bytes: PAGE, resident: mind == 0 }; REACHED[mind]]);
            Self { who, pages: HashMap::from([held(0), held(1), held(2)]), stepped: [10, 7, 8], now: 10, host: reading(10, 5, pressure), displaced: Displaced::default() }
        }

        /// She is bound and steps: every page of hers resident. The pages she missed.
        fn step(&mut self, mind: usize) -> u64 {
            let hers = self.pages.get_mut(&self.who[mind]).expect("test: one of the three");
            let missed = hers.iter().filter(|page| !page.resident).count() as u64;
            hers.fill(Page { bytes: PAGE, resident: true });
            self.now += 1;
            self.stepped[mind] = self.now;
            missed
        }

        /// One relief pass with `coming` announced, through relief's own ranking and plan: the pages `by` lets go. On
        /// the same pages and the same host, the pager never lets go more than the build that thrashed.
        fn pass(&mut self, coming: usize, by: Room) -> u64 {
            let mut seen = HashMap::new();
            for mind in (0..3).filter(|mind| *mind != coming) {
                seen.insert(self.who[mind], Seen::Waiting { unserved: Measured::Value(self.now - self.stepped[mind]), slack: continuum_sage::decide::Slack::Unbounded });
            }
            let slots = relief::slots(&relief::ranked(&seen), &self.pages); // hers are not ranked, so never weighed
            let parked = ParkedPages { resident: self.pages.values().map(|pages| resident_of(pages)).sum(), slots: &slots };
            let hers = &self.pages[&self.who[coming]];
            let reach = REACHED[coming] as u64 * PAGE + BESIDE[coming];
            let arriving = Arriving::read(Price { reach, read: Some(Reached::of(hers, REACHED[coming])) }, Some(hers), true);
            let device = room(DeviceMemory { working_set: 55_662_788_608, allocated: 42_671_063_040 }, 22 * PAGE);
            let unanswered = self.displaced.unanswered(self.host);
            let left = relief::plan(&slots, parked.room_left(device, Some((self.host, unanswered)), Some(arriving)));
            let bound = parked.host_room(self.host, unanswered).map_or(device, |host| device.min(host));
            let charged = relief::plan(&slots, bound.saturating_sub(arriving.need).saturating_sub(arriving.resident));
            assert!(left.given <= charged.given, "{} let go where charging her need let {} go", left.given, charged.given);
            if self.host.pressure == Some(OsMemoryPressure::Critical) {
                assert_eq!(left, charged, "at critical her need is charged as it was");
            }
            let plan = match by {
                Room::Charged => charged,
                Room::Left => left,
            };
            assert!(plan.bring.is_empty(), "nothing comes back ahead of a bind here, so the binds alone bring pages back");
            for (mind, runs) in &plan.let_go {
                let pages = self.pages.get_mut(mind).expect("test: one of the three");
                for run in runs {
                    pages[run.first as usize..(run.first + run.count) as usize].fill(Page { bytes: PAGE, resident: false });
                }
            }
            self.displaced.answered(plan.given);
            plan.given / PAGE
        }

        /// The recorded turns: pages let go and missed at each. `ahead`: the mind after her is announced first, a
        /// request from the horizon's forecast. `displaces`: each byte a bind brings back displaces one of the host's.
        fn replay(mut self, by: Room, ahead: bool, displaces: bool) -> Vec<(u64, u64)> {
            let mut turns = Vec::with_capacity(148);
            for turn in 0..148 {
                let coming = ORDER[turn % 4];
                let mut given = if ahead { self.pass(ORDER[(turn + 1) % 4], by) } else { 0 };
                given += self.pass(coming, by);
                let missed = self.step(coming);
                if displaces {
                    self.host.compressed_bytes += missed * PAGE;
                }
                turns.push((given, missed));
            }
            turns
        }
    }

    // what this catches (the M5, 2026-12-21 18:06-18:24Z: 432 GB let go and requested back in its last 77 s): relief
    // answering an arrival, announced or only forecast, as if the host had asked. The build that thrashed is replayed
    // beside it and gives back the ledger's own pages at every turn, so the replay is that episode.
    #[test]
    fn the_recorded_thrash_ends_once_every_mind_is_back() {
        assert!(as_recorded(&Turns::under(OsMemoryPressure::Warn).replay(Room::Charged, false, false)), "the episode");
        for ahead in [false, true] {
            let turns = Turns::under(OsMemoryPressure::Warn).replay(Room::Left, ahead, false);
            assert_eq!(turns[..3], [(0, 4), (0, 0), (0, 3)], "each comes back once");
            assert!(turns[3..].iter().all(|turn| *turn == (0, 0)), "and stays: {turns:?}");
        }
    }

    // the control: what the change leaves as it was. A host at critical has every arrival's need charged, and trades as
    // the recording did. And a host that displaces a byte for each one brought back is asking: relief answers it, less
    // than before, and that trade does not end by itself.
    #[test]
    fn a_host_that_asks_is_answered_still() {
        assert!(as_recorded(&Turns::under(OsMemoryPressure::Critical).replay(Room::Left, false, false)));
        let given = |by| Turns::under(OsMemoryPressure::Warn).replay(by, false, true).iter().map(|(given, _)| given).sum::<u64>();
        assert_eq!((given(Room::Left), given(Room::Charged)), (259, 1_309));
    }

    // what this catches (Codex on 91913897b4): what she holds and what she needs taken from two readings, so a page that
    // moved between them was charged twice or not at all; and a mind the pager does not hold parked taken off its bytes
    #[test]
    fn an_arrivals_need_and_holding_are_one_reading() {
        let price = Price { reach: 12, read: Some(Reached { pages: 3, resident: 4 }) };
        let pages = |mask: [bool; 4]| mask.map(|resident| Page { bytes: 4, resident });
        let parts = |mask: Option<[bool; 4]>, parked| { let read = mask.map(pages); let hers = Arriving::read(price, read.as_ref().map(|p| p.as_slice()), parked); (hers.need, hers.resident) };
        // her reach is her first three pages; the fourth is past it
        assert_eq!(parts(Some([true, false, false, false]), true), (8, 4));
        assert_eq!(parts(Some([true, true, false, false]), true), (4, 8));
        assert_eq!(parts(Some([false; 4]), true), (12, 0));
        // what this catches (Codex on 3dbf8506b9): a resident page past her reach lowered her need for a cold one inside it,
        // and is still held among the parked, once
        assert_eq!(parts(Some([false, true, true, true]), true), (4, 12), "her cold first page is needed; all three resident are held");
        assert_eq!(parts(None, true), (12, 0), "unreadable: all she reaches, and nothing taken as held");
        assert_eq!(parts(Some([true, true, false, false]), false), (4, 0), "bound or never parked: none of the parked bytes are hers");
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

    // what this catches: a stale answer read as the newest arrival's (a superseded attempt's "fits" binding the next
    // mind), a withdrawal of an old attempt cancelling the current one, an arrival left pending after she bound or
    // withdrew (every later bind priced against a mind who is not coming), and a departure that leaves the room's
    // state unchanged (the driver that made a mind leave would wait on it for ever)
    // what this catches (Codex on #6544 at 31ab5b58): a capped pass that ends before any page is read (no device views
    // pages here) says nothing, so the test that set the cap waits for ever; or says an empty measurement, which reads
    // as "measured, nothing to let go"
    #[cfg(feature = "test-fixtures")]
    #[test]
    fn a_capped_pass_with_no_device_says_unsupported_and_never_a_measurement() {
        let (said, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let mut pager = KvPager::default();
        pager.act(KvAct::LimitParkedRoom(Some((0, said))));
        assert_eq!(heard.try_recv().ok(), Some(Relieved::Unsupported)); // ok: an empty channel is the failure asserted
        pager.act(KvAct::Grew);
        assert_eq!(heard.try_recv().ok(), Some(Relieved::Unsupported), "every capped pass says one"); // ok: as above
        pager.act(KvAct::LimitParkedRoom(None));
        assert!(heard.try_recv().is_err(), "the cap is gone: nothing more is said");
    }

    #[test]
    fn the_room_answers_the_newest_arrival_and_changes_with_every_departure() {
        let (first, second, other) = (PersonaId(uuid::Uuid::now_v7()), PersonaId(uuid::Uuid::now_v7()), PersonaId(uuid::Uuid::now_v7()));
        let coming = |mind, attempt| Coming { mind, attempt, price: Price { reach: 4, read: None } };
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
