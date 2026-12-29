//! Relief for blocks' regions (UNIFIED-PAGING.md, "Given less at any tier, at any time"; Joel, 2026-12-02: "Deal with
//! being given less at any tier at any time, always measured, not assumed or only at launch. Monitored. Someone could
//! start or stop a game"). A SAGE component that watches the board. When memory is over its ceiling (something
//! outside took it), the regions in memory worth the least go to flash until the excess is covered; when memory has
//! room again, the region on flash worth the most comes back, one per board, so every step is measured before the
//! next. Nothing is recomputed and nothing held is lost: a region moves whole by the OS's paging, its forms with it,
//! and its lease follows it. The subtrees say what each region is worth; relief never decides worth itself.

use std::sync::{Arc, Weak};

use continuum_blocks::link::{Link, Mapping};
use continuum_blocks::pager::{PageRefusal, Ranked, Subtree};
use continuum_blocks::slab::{Slab, Started};
use continuum_blocks::{Placement, TierKind};
use continuum_flow::dataflow::{Publisher, Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Owner, Source, Urgency, Wiring};
use parking_lot::Mutex;

use crate::resources::daemon::ResourceDaemon;
use crate::resources::lease::ResourceKind;
use crate::resources::ledger::{KindLedger, LeaseBoard};

/// The board, said on the node's bus at every tick of the one authority.
pub const BOARD: TopicName = TopicName("resources/board");
/// What each relief pass moved.
pub const RELIEVED: TopicName = TopicName("blocks/relief");

/// Say the daemon's board on `bus` at every tick, for components to watch. One writer: a second call is refused.
pub fn say_board(daemon: &ResourceDaemon, bus: &Bus) -> Result<(), continuum_sage::component::Taken> {
    let source = Mutex::new(Source::on(bus, BOARD, Key::ONE, "resource-daemon")?);
    daemon.on_tick(Arc::new(move |board: &LeaseBoard| {
        // the bus owns what it says: the tick's live board is copied once, here
        let snapshot = board.clone();
        source.lock().say(snapshot);
    }));
    Ok(())
}

/// The subtrees relief may move: every mind's, held weakly (a subtree lives by its mind, never by relief).
pub struct Held<K> {
    subtrees: Mutex<Vec<Weak<dyn Subtree<K>>>>,
}

impl<K> Default for Held<K> {
    fn default() -> Self {
        Self { subtrees: Mutex::new(Vec::new()) }
    }
}

impl<K> Held<K> {
    pub fn hold(&self, subtree: Weak<dyn Subtree<K>>) {
        self.subtrees.lock().push(subtree);
    }

    /// Every live subtree's regions with their worth; a subtree whose mind let go is forgotten.
    fn ranked(&self) -> Vec<Ranked<K>> {
        let mut subtrees = self.subtrees.lock();
        subtrees.retain(|subtree| subtree.strong_count() > 0);
        subtrees.iter().filter_map(Weak::upgrade).flat_map(|subtree| subtree.ranked()).collect()
    }
}

/// One region relief moved, or could not.
#[derive(Debug, Clone, PartialEq)]
pub struct Moved {
    pub to: Placement,
    pub bytes: u64,
    pub worth: f64,
    /// Why the link refused, if it did (the region stays where it was).
    pub refused: Option<PageRefusal>,
}

/// What one board asks of the regions: the least worth in memory to flash until memory's excess is covered, or
/// else the most worth on flash back to memory if it fits what memory has free.
pub fn plan<K>(memory: &KindLedger, ranked: &[Ranked<K>], memory_tier: TierKind) -> Vec<(Ranked<K>, Placement)> {
    let in_memory = Placement::Resident(memory_tier);
    let over = memory.granted_bytes.max(memory.physical_used_bytes).saturating_sub(memory.capacity_bytes);
    // the plan outlives the ranking (it goes to relief's worker): each step holds the region by its handle
    let step = |region: &Ranked<K>, to: Placement| (Ranked { slab: Arc::clone(&region.slab), worth: region.worth }, to);
    if over > 0 {
        let mut candidates: Vec<&Ranked<K>> = ranked.iter().filter(|region| region.slab.placement() == in_memory).collect();
        candidates.sort_by(|a, b| a.worth.total_cmp(&b.worth));
        let mut freed = 0u64;
        return candidates
            .into_iter()
            .take_while(|region| {
                let more = freed < over;
                freed += region.slab.capacity() as u64;
                more
            })
            .map(|region| step(region, Placement::Paged))
            .collect();
    }
    let back = ranked
        .iter()
        .filter(|region| region.slab.placement() != in_memory && region.worth > 0.0)
        .find(|region| region.slab.capacity() as u64 <= memory.available_bytes);
    match back {
        Some(region) => vec![step(region, in_memory)],
        None => Vec::new(), // nothing on flash worth bringing back that fits
    }
}

/// Move each planned region through the OS's paging; a region a reader holds pinned stays and says why.
pub fn relieve<K>(steps: &[(Ranked<K>, Placement)]) -> Vec<Moved> {
    steps
        .iter()
        .map(|(Ranked { slab, worth }, to)| {
            let bytes = slab.capacity() as u64;
            let refused = move_region(slab, *to).err();
            Moved { to: *to, bytes, worth: *worth, refused }
        })
        .collect()
}

/// Move one region through the OS's paging, on relief's own worker: readers read on meanwhile. A move still in flight
/// is waited for here, where nothing else waits on relief, then landed.
fn move_region<K>(slab: &Slab<K>, to: Placement) -> Result<(), PageRefusal> {
    match slab.start(&Mapping as &dyn Link<K>, to).map_err(PageRefusal::from)? {
        Started::Landed(_) => Ok(()),
        Started::Flying(transfer) => {
            transfer.settle();
            slab.land(transfer, std::time::Instant::now()).map(|_moved| ()).map_err(|_unlanded| PageRefusal::Unlanded)
        }
    }
}

/// What wakes relief: a board, or a pass it handed off coming back.
pub enum Frame {
    Board(Arc<LeaseBoard>),
    Relieved(Vec<Moved>),
}

impl From<Snapshot<LeaseBoard>> for Frame {
    fn from(snapshot: Snapshot<LeaseBoard>) -> Self {
        Frame::Board(snapshot.value)
    }
}

pub struct Relief<K> {
    held: Arc<Held<K>>,
    memory_tier: TierKind,
    said: Publisher<Vec<Moved>>,
    /// A pass is running off its worker; boards meanwhile coalesce to the newest.
    relieving: bool,
}

impl<K: Send + Sync + 'static> Component for Relief<K> {
    type Input = Frame;
    const NAME: &'static str = "blocks-relief";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<LeaseBoard>(BOARD, Key::ONE);
    }

    async fn handle(&mut self, frame: Frame, ctx: &mut Ctx<Self>) {
        match frame {
            Frame::Board(board) => self.board(&board, ctx),
            Frame::Relieved(moved) => {
                self.relieving = false;
                for region in &moved {
                    continuum_base::probe!(class = "blocks.relief.moved", to = ?region.to, bytes = region.bytes, worth = region.worth, refused = ?region.refused, "relief moved a region of forms");
                }
                ctx.publish(&mut self.said, moved);
                ctx.need(Urgency::Content);
            }
        }
    }
}

impl<K: Send + Sync + 'static> Relief<K> {
    fn board(&mut self, board: &LeaseBoard, ctx: &mut Ctx<Self>) {
        if self.relieving {
            return;
        }
        let Some(memory) = board.kinds.iter().find(|kind| kind.kind == ResourceKind::Ram) else { return };
        let steps = plan(memory, &self.held.ranked(), self.memory_tier);
        if steps.is_empty() {
            ctx.need(Urgency::Content);
            return;
        }
        ctx.need(Urgency::Urgent);
        self.relieving = true;
        ctx.off(move || relieve(&steps), Frame::Relieved);
    }
}

/// Start relief as one of the node's parts, at boot, over the subtrees `held` (SAGE.md: its lifetime is its node's).
pub fn start_on<K: Send + Sync + 'static>(node: &mut Owner, held: Arc<Held<K>>, memory_tier: TierKind) {
    match node.bus().publisher::<Vec<Moved>>(RELIEVED, Key::ONE) {
        Ok(said) => {
            node.start(Relief { held, memory_tier, said, relieving: false });
        }
        Err(taken) => continuum_base::probe!(class = "blocks.relief.not_started", topic = taken.0 .0, "blocks relief's topic is claimed elsewhere; it does not run"),
    }
}

#[cfg(test)]
mod tests;
