//! The pager: the readiness part that brings each mind's blocks to the tier her consumer uses them on (UNIFIED-PAGING.md,
//! "Streamer"; THE-LANE-ON-SAGE.md, "Readiness"). Joel, 2026-11-26: "in a sage component too, so it's in its own
//! thread"; "this transfer logic needs its own object done right so you reuse and do it correctly. All cache
//! transfers done correctly."
//!
//! A consumer never moves its own bytes. It holds its blocks here ([`PagerAct::Hold`]); the lane's horizon says who
//! steps soonest; the pager, a leaf of [`Readiness`](continuum_sage::readiness::Readiness), moves each mind's block
//! through the one [`Link`] its pair of tiers has: a pointer, the OS's paging, or one DMA of one block with a fence.
//! Never a copy loop, a staging copy or an encoding: those are not links. One move at a time, the most pressed mind
//! first; a block's source stays where it is, valid, until its move lands. Her readiness, and when she will be ready
//! at the measured rate of the bytes it moves, is the parent's table.
//!
//! A full tier is never an answer (Joel, 2026-12-10: "An os doesn't give up it pages in and out what's needed. That's
//! why I said keep handles to all consumers. You don't have to reject. You don't wait."). The pager holds every
//! mind's subtree, so when her consumer's tier has no room it puts out the region there worth the least, through that
//! pair's link, as a unit of her own move, then brings hers in.
//!
//! Nobody waits outside for ever (Joel, 2026-12-10: "RTOS uses priority x wait time to fit all. It doesn't just not
//! run a process"). Who leaves is decided by [`Standing`]: what her region is worth, raised smoothly by the engine
//! frames she has gone unserved (the lane's own count, on its horizon), and between equals the one unserved longer
//! comes first. A mind outside rises every frame she is not stepped; a mind stepped falls back to her plain worth.
//! Worth times age alone starves a mind worth nothing (zero aged is zero) and nearly starves one beside a mind worth
//! far more (Astra, 2026-12-10), so one rule stands above it: a mind unserved for more frames than the horizon has
//! minds has missed a whole round, and outranks every mind that has not, the longest unserved first.

use std::collections::{HashMap, VecDeque};
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::Arc;
use std::time::Instant;

use continuum_flow::dataflow::TopicName;
use continuum_sage::decide::Measured;
use continuum_sage::readiness::{Advanced, Horizon, Needs, Readies};
use continuum_flow::Qos;

use crate::link::{Link, LinkRefusal, Transfer};
use crate::slab::{Slab, Started};
use crate::Placement;

/// Where the pager's readiness table is published, state keyed `Key::ONE`.
pub const PAGED: TopicName = TopicName("blocks/readiness");

/// The links a node has, one per pair of tiers. A pair with no link is one no block on this node moves across.
pub trait Links<K>: Send + 'static {
    fn between(&self, from: Placement, to: Placement) -> Option<&dyn Link<K>>;
}

/// What a tier has free now, as its owner counts it (the pool's free cells in bytes; the board's free bytes): read
/// at each move, never remembered, since a tier is given less or more at any time. The pager reads it before it
/// issues a move in, so a move into a full tier is never issued.
pub trait Room: Send + Sync {
    fn free(&self, at: Placement) -> u64;
}

/// What the pager and relief move for a mind: a subtree of blocks (UNIFIED-PAGING.md, "Blocks of blocks: a tree"),
/// as the regions its forms are packed in. Her KV is a subtree of one region; an activity is the regions of every
/// block under it. The subtree says what keeping each region fast is worth, so the pager brings the most worth first,
/// relief lets the least go first, and neither decides worth itself.
pub trait Subtree<K>: Send + Sync {
    /// The mind it is moved for.
    fn key(&self) -> K;
    /// Its regions with their worth, most worth first.
    fn ranked(&self) -> Vec<Ranked<K>>;
}

/// A region and what keeping it on a fast tier is worth (seconds saved per byte held), as its subtree says.
pub struct Ranked<K> {
    pub slab: Arc<Slab<K>>,
    pub worth: f64,
}

/// Who leaves a tier first: the regions on `at`, least worth first. The one ordering the pager (making room for a
/// mind) and relief (given less memory) both take from, so the same region is the next to go whoever asks.
pub fn leaving<K>(ranked: impl IntoIterator<Item = Ranked<K>>, at: Placement) -> Vec<Ranked<K>> {
    let mut on: Vec<Ranked<K>> = ranked.into_iter().filter(|region| region.slab.placement() == at).collect();
    on.sort_by(|a, b| a.worth.total_cmp(&b.worth));
    on
}

/// Where a mind stands when room is short. Ordered least first: the least standing leaves, and only a strictly
/// greater one displaces it.
/// - A mind who has missed a round (unserved for more frames than the horizon has minds) stands above every mind who
///   has not, and among those the longest unserved stands highest (unserved alike, the worthier). This is what bounds every mind's wait, whatever
///   anyone's worth; its measure is the horizon's own size, no number of ours.
/// - Inside a round: her region's worth aged smoothly by her frames unserved (a logarithm, so no count is a wall and
///   worth still decides between minds served alike), then the frames themselves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Standing {
    pub overdue: bool,
    pub aged: f64,
    pub unserved: u64,
}

impl Standing {
    /// `unserved` unmeasured is a mind not stepped in this incarnation: she has waited longest. `round` is the minds
    /// on the horizon: the frames in which each could have stepped once.
    pub fn of(worth: f64, unserved: Measured<u64>, round: u64) -> Self {
        let frames = match unserved {
            Measured::Value(frames) => frames,
            Measured::Unmeasured => u64::MAX,
        };
        Self { overdue: frames > round, aged: worth * (1.0 + (1.0 + frames as f64).ln()), unserved: frames }
    }
}

impl PartialOrd for Standing {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self.overdue, other.overdue) {
            // unserved alike (at a start nobody has stepped): worth decides, as it does inside a round
            (true, true) => match self.unserved.cmp(&other.unserved) {
                std::cmp::Ordering::Equal => self.aged.partial_cmp(&other.aged),
                order => Some(order),
            },
            (false, false) => match self.aged.partial_cmp(&other.aged) {
                Some(std::cmp::Ordering::Equal) => Some(self.unserved.cmp(&other.unserved)),
                order => order,
            },
            (mine, theirs) => Some(mine.cmp(&theirs)),
        }
    }
}

/// What only the pager is handed.
pub enum PagerAct<K> {
    /// A mind's subtree to hold (seated, parked or resident). One held again for a key replaces the older; a region
    /// of the older still in flight lands into its own slab, never into the newer subtree.
    Hold(Arc<dyn Subtree<K>>),
    /// A move's fence fired: its device's completion says so, never a poll on the engine thread.
    Landed(K),
    /// A region left the consumer's tier by other hands (relief, a mind retired). Nothing of the pager's changes; as
    /// after every act, each mind left out is asked again, so she comes in at once, never only at the lane's next
    /// horizon.
    Room,
}

/// Why the pager cannot bring a mind's block to its consumer's tier. The block stays where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRefusal {
    /// No link between these tiers on this node.
    NoLink { from: Placement, to: Placement },
    /// Device work still reads it where it is.
    Pinned,
    /// It is not backed by a file mapping, so the paging link cannot move it.
    NotMapped,
    /// The link says it is already on that tier: the block it was asked about is not the one this pager holds.
    AlreadyThere(Placement),
    /// The OS refused the move.
    Io(std::io::ErrorKind),
    /// The grant owner had no room where a region was being put (relief's move, or a region put out of the
    /// consumer's tier); it stays where it was. Never said of the consumer's tier: there the pager makes room.
    Unclaimed(Placement),
    /// Its device said it finished, then its transfer said it had not landed: it stays where it was.
    Unlanded,
}

impl From<LinkRefusal> for PageRefusal {
    fn from(refusal: LinkRefusal) -> Self {
        match refusal {
            LinkRefusal::Pinned => Self::Pinned,
            LinkRefusal::NotMapped => Self::NotMapped,

            LinkRefusal::AlreadyThere(at) => Self::AlreadyThere(at),
            LinkRefusal::Io(error) => Self::Io(error.kind()),
            LinkRefusal::Unclaimed(at) => Self::Unclaimed(at),
        }
    }
}

/// One mind's move: the bytes of her regions not yet on the consumer's tier, what its cost is measured by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub bytes: u64,
}

/// One region in flight: readers keep reading its source until the fence, and its slab takes the destination only
/// when it lands.
struct InFlight<K> {
    transfer: Transfer,
    key: K,
    slab: Arc<Slab<K>>,
}

/// A mind's move, ranked once: her regions still away, most worth first, and their bytes. It stays true while no
/// placement changed but the pager's own (the page table's generation it was made at), so needs and advance read it
/// instead of walking her subtree.
struct Plan<K> {
    away: VecDeque<Arc<Slab<K>>>,
    bytes: u64,
    at: u64,
}

/// The pager's own state: its links, the tier its consumer uses blocks on, every mind's subtree and plan, and the
/// region moving.
pub struct Pager<K, L> {
    /// First, so at shutdown a move in flight settles before anything else of the pager's goes.
    moving: Option<InFlight<K>>,
    links: L,
    /// Where a mind's regions must be for her consumer to use them (the device's own tier on this node).
    use_at: Placement,
    /// Where a region put out of `use_at` goes (the pool's rows: her mapped file).
    rest_at: Placement,
    room: Arc<dyn Room>,
    /// Every mind's subtree, by key: the newest held for its key.
    held: HashMap<K, Arc<dyn Subtree<K>>>,
    plans: HashMap<K, Plan<K>>,
    /// Frames each mind of the newest horizon has gone unserved, as the lane counted them.
    unserved: HashMap<K, Measured<u64>>,
    /// The minds on that horizon: the frames of one round.
    round: u64,
}

impl<K: Copy + Eq + Hash + Debug + Send + Sync + 'static, L: Links<K>> Pager<K, L> {
    pub fn new(links: L, use_at: Placement, rest_at: Placement, room: Arc<dyn Room>) -> Self {
        Self { moving: None, links, use_at, rest_at, room, held: HashMap::new(), plans: HashMap::new(), unserved: HashMap::new(), round: 0 }
    }

    /// Her plan, ranked again only if a placement changed since it was made (relief, another link) or she was held
    /// anew.
    fn plan(&mut self, mind: K) -> Option<&mut Plan<K>> {
        let now = crate::block::placements();
        if self.plans.get(&mind).is_none_or(|plan| plan.at != now) {
            let subtree = self.held.get(&mind)?;
            let use_at = self.use_at;
            let away: VecDeque<Arc<Slab<K>>> = subtree.ranked().into_iter().map(|ranked| ranked.slab).filter(|slab| slab.placement() != use_at).collect();
            let bytes = away.iter().map(|slab| slab.capacity() as u64).sum();
            self.plans.insert(mind, Plan { away, bytes, at: now });
        }
        self.plans.get_mut(&mind)
    }

    /// What is left of her move.
    fn left_for(&mut self, mind: K) -> Needs<Move> {
        match self.plan(mind).map(|plan| plan.bytes) {
            Some(0) | None => Needs::Nothing, // everything landed, or she holds no plan
            Some(bytes) => Needs::Work(Move { bytes }),
        }
    }

    /// Her region landed: it leaves her plan, and the plan stays current if the only placement change since `before`
    /// was this landing; any other change leaves it stale, ranked again at its next read.
    fn landed(&mut self, mind: K, slab: &Arc<Slab<K>>, before: u64) {
        let now = crate::block::placements();
        if let Some(plan) = self.plans.get_mut(&mind) {
            if let Some(at) = plan.away.iter().position(|away| Arc::ptr_eq(away, slab)) {
                plan.away.remove(at);
                plan.bytes -= slab.capacity() as u64;
            }
            if plan.at == before && now == before + 1 {
                plan.at = now;
            }
        }
    }

    /// How long `mind` has gone unserved: a mind the horizon does not name is not about to step, so she has not waited.
    fn waited(&self, mind: &K) -> Measured<u64> {
        self.unserved.get(mind).copied().unwrap_or(Measured::Value(0)) // unwrap_or: off the horizon is no wait, a fact
    }

    /// Where a mind stands: by her most-worth region and her frames unserved. A mind is ready only with every region
    /// of hers in, so her last region in is worth what her first is; a region's own worth orders only which of HER
    /// regions leaves first. (Standing each region on its own worth had every mind's newest rows displace every
    /// mind's oldest: six minds each partly in and none ready, the tiles validator's first run, 2026-12-10.)
    fn stands(&self, mind: &K) -> Option<Standing> {
        let most = self.held.get(mind)?.ranked().into_iter().map(|ranked| ranked.worth).max_by(f64::total_cmp)?;
        Some(Standing::of(most, self.waited(mind), self.round))
    }

    /// Her consumer's tier had no room for `hers`: put out a region there of another mind standing strictly below
    /// her (equals stay, so two minds never trade places for nothing): the least standing mind's first, and of hers
    /// the region worth least (her oldest rows). Only if what stands below her, with what is free, holds ALL of
    /// hers still away: a mind brought partly in steps no sooner and keeps out a mind who would. The move out is a
    /// unit of her work: in flight it lands on her key, and her own region is tried again after it.
    fn make_room(&mut self, mind: K, work: Move) -> Advanced<Move, PageRefusal> {
        let (use_at, rest_at) = (self.use_at, self.rest_at);
        let Some(hers_stands) = self.stands(&mind) else { return Advanced::Done }; // let go meanwhile
        let mut inside: Vec<(Standing, Ranked<K>)> = self
            .held
            .iter()
            .filter(|(key, _)| **key != mind)
            .filter_map(|(key, subtree)| self.stands(key).filter(|stands| *stands < hers_stands).map(|stands| (stands, subtree)))
            .flat_map(|(stands, subtree)| leaving(subtree.ranked(), use_at).into_iter().map(move |ranked| (stands, ranked)))
            .collect();
        // unwrap_or: a NaN worth orders with its equals
        inside.sort_by(|(a, x), (b, y)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal).then(x.worth.total_cmp(&y.worth)));
        let below: u64 = inside.iter().map(|(_, ranked)| ranked.slab.capacity() as u64).sum();
        if self.room.free(use_at).saturating_add(below) < work.bytes {
            return Advanced::Out; // not all of her fits yet: nothing moves for a part of her
        }
        let Some(link) = self.links.between(use_at, rest_at) else { return Advanced::Refused(PageRefusal::NoLink { from: use_at, to: rest_at }) };
        for (_, Ranked { slab, worth: least }) in inside {
            match slab.start(link, rest_at) {
                Ok(Started::Landed(moved)) => {
                    continuum_base::probe!(class = "blocks.page.made_room", key = ?mind, out = ?slab.key(), link = link.name(), bytes = moved.bytes, worth = least, "the region worth least left her consumer's tier as it started");
                    return Advanced::More(work);
                }
                Ok(Started::Flying(transfer)) => {
                    continuum_base::probe!(class = "blocks.page.making_room", key = ?mind, out = ?slab.key(), link = link.name(), bytes = transfer.bytes, worth = least, "the region worth least began leaving her consumer's tier");
                    self.moving = Some(InFlight { transfer, key: mind, slab });
                    return Advanced::Started;
                }
                Err(LinkRefusal::Pinned) => continue, // device work reads it: the next least goes
                Err(refusal) => return Advanced::Refused(refusal.into()),
            }
        }
        Advanced::Out // everything there is needed at least as soon as hers: she is not brought, and nothing is pending
    }

    /// Whether the room `hers` would take is owed to another mind of the horizon: one with a region still away who
    /// stands strictly higher, where the room does not hold both. Room made for a mind (or left by one) goes to the
    /// highest standing, never to whoever asks first: without this the mind just put out takes her place back and
    /// the two trade places for ever.
    fn owed_to_another(&self, mind: K, hers: &Arc<Slab<K>>, free: u64) -> bool {
        let use_at = self.use_at;
        let Some(mine) = self.stands(&mind) else { return false };
        self.held.iter().filter(|(key, _)| **key != mind && self.unserved.contains_key(*key)).any(|(key, subtree)| {
            self.stands(key).is_some_and(|theirs| theirs > mine)
                && subtree.ranked().into_iter().any(|ranked| ranked.slab.placement() != use_at && free < hers.capacity() as u64 + ranked.slab.capacity() as u64)
        })
    }

    /// Land the region in flight if its fence fired: its slab takes the destination (waiting for its readers), and
    /// the mind is ready if nothing of hers is left away, else what is left is her next move.
    fn land(&mut self, key: K, now: Instant) -> Option<(K, Advanced<Move, PageRefusal>)> {
        let InFlight { transfer, key: moving, slab } = self.moving.take()?;
        if moving != key {
            self.moving = Some(InFlight { transfer, key: moving, slab });
            return None;
        }
        let before = crate::block::placements();
        match slab.land(transfer, now) {
            Ok(_) => {
                self.landed(key, &slab, before);
                let next = match self.left_for(key) {
                    Needs::Nothing => Advanced::Done,
                    Needs::Work(left) => Advanced::More(left),
                };
                Some((key, next))
            }
            Err(unlanded) => {
                self.moving = Some(InFlight { transfer: unlanded, key, slab }); // told early: still in flight
                None
            }
        }
    }
}

impl<K: Copy + Eq + Hash + Debug + Send + Sync + 'static, L: Links<K>> Readies for Pager<K, L> {
    const NAME: &'static str = "blocks-pager";
    const QOS: Qos = Qos::Interactive;
    const TOPIC: TopicName = PAGED;
    type Mind = K;
    type Work = Move;
    type Refusal = PageRefusal;
    type Act = PagerAct<K>;

    /// Her regions not where her consumer uses them: their bytes are the move.
    fn needs(&mut self, mind: K) -> Needs<Move> {
        self.left_for(mind)
    }

    fn left(work: &Move) -> u64 {
        work.bytes
    }

    /// Start the move of her first region still away, through its pair's link. A link that moves when it starts
    /// (paging, a retag) lands at once; a DMA is in flight until its fence.
    async fn advance(&mut self, mind: K, work: Move) -> Advanced<Move, PageRefusal> {
        let use_at = self.use_at;
        let Some(slab) = self.plan(mind).and_then(|plan| plan.away.front().cloned()) else { return Advanced::Done }; // let go or landed meanwhile
        let from = slab.placement();
        let free = self.room.free(use_at);
        if free < slab.capacity() as u64 {
            return self.make_room(mind, work); // known before anything moves: the least standing leaves first
        }
        if self.owed_to_another(mind, &slab, free) {
            return Advanced::Out; // the room is hers who stands higher: taking it would put her out again next frame
        }
        let Some(link) = self.links.between(from, use_at) else { return Advanced::Refused(PageRefusal::NoLink { from, to: use_at }) };
        let before = crate::block::placements();
        match slab.start(link, use_at) {
            Ok(Started::Landed(moved)) => {
                continuum_base::probe!(class = "blocks.page.landed", key = ?mind, link = link.name(), bytes = moved.bytes, left = work.bytes, "a mind's region moved to her consumer's tier as it started");
                self.landed(mind, &slab, before);
                match self.left_for(mind) {
                    Needs::Nothing => Advanced::Done,
                    Needs::Work(left) => Advanced::More(left),
                }
            }
            Ok(Started::Flying(transfer)) => {
                continuum_base::probe!(class = "blocks.page.started", key = ?mind, link = link.name(), bytes = transfer.bytes, left = work.bytes, "a mind's region began its move to her consumer's tier");
                self.moving = Some(InFlight { transfer, key: mind, slab });
                Advanced::Started
            }
            Err(LinkRefusal::Unclaimed(at)) if at == use_at => {
                // the tier's owner said free, its link said full: a defect in the occupancy picture, said loudly; she
                // is still accommodated
                continuum_base::probe!(class = "blocks.page.occupancy_defect", key = ?mind, link = link.name(), bytes = slab.capacity(), free = self.room.free(use_at), "a move in was issued into a full tier");
                self.make_room(mind, work)
            }
            Err(refusal) => Advanced::Refused(refusal.into()),
        }
    }

    fn heard(&mut self, horizon: &Horizon<K>) {
        self.unserved = horizon.minds.iter().map(|upcoming| (upcoming.mind, upcoming.unserved)).collect();
        self.round = horizon.minds.len() as u64;
    }

    fn act(&mut self, act: PagerAct<K>) -> Option<(K, Advanced<Move, PageRefusal>)> {
        match act {
            PagerAct::Hold(subtree) => {
                self.plans.remove(&subtree.key());
                self.held.insert(subtree.key(), subtree);
                None
            }
            PagerAct::Landed(key) => self.land(key, Instant::now()),
            PagerAct::Room => None,
        }
    }

    /// The pager keeps custody of her subtree: she is only no longer put first.
    fn release(&mut self, _mind: K) {}
}

#[cfg(test)]
mod tests;
