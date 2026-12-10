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

use std::collections::{HashMap, VecDeque};
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::Arc;
use std::time::Instant;

use continuum_flow::dataflow::TopicName;
use continuum_sage::readiness::{Advanced, Needs, Readies};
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

/// What only the pager is handed.
pub enum PagerAct<K> {
    /// A mind's subtree to hold (seated, parked or resident). One held again for a key replaces the older; a region
    /// of the older still in flight lands into its own slab, never into the newer subtree.
    Hold(Arc<dyn Subtree<K>>),
    /// A move's fence fired: its device's completion says so, never a poll on the engine thread.
    Landed(K),
    /// The residency owner gave room at the consumer's tier (relief moved a region off it). Nothing of the pager's
    /// changes; as after every act, each mind refused for want of room is asked again, so she comes in at once, never
    /// only at the lane's next horizon.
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
    /// The grant owner had no room at the destination; it stays where it was.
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
    /// Every mind's subtree, by key: the newest held for its key.
    held: HashMap<K, Arc<dyn Subtree<K>>>,
    plans: HashMap<K, Plan<K>>,
}

impl<K: Copy + Eq + Hash + Debug + Send + Sync + 'static, L: Links<K>> Pager<K, L> {
    pub fn new(links: L, use_at: Placement) -> Self {
        Self { moving: None, links, use_at, held: HashMap::new(), plans: HashMap::new() }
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
            Err(refusal) => Advanced::Refused(refusal.into()),
        }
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
