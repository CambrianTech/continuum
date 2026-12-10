use super::*;
use crate::link::{Completion, LinkRefusal};
use crate::{Block, Region, TierKind};
use continuum_sage::component::{start, Bus, Key, Running};
use continuum_flow::dataflow::{OwnerId, Provenance, Publisher, Reader, RunId, StageId, StageIncarnation};
use continuum_sage::decide::Measured;
use continuum_sage::readiness::{Horizon, Readiness, ReadinessIn, Ready, Table, Upcoming, HORIZON};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const VRAM: Placement = Placement::Resident(TierKind::Vram);
const PINNED: Placement = Placement::Resident(TierKind::Pinned);

/// The fence a test fires by hand, as a device's completion would.
struct Fence(Arc<AtomicBool>);

impl Completion for Fence {
    fn landed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    fn settle(&self) {
        self.0.store(true, Ordering::Release); // the test is the device: asked to finish, it does
    }
}

type Fences = Arc<Mutex<Vec<(char, Arc<AtomicBool>)>>>;

/// A DMA-shaped link: reserves the destination, starts, and lands on its fence.
struct Dma {
    /// Each move it starts, said as it starts: what a test awaits, never polls for.
    starts: tokio::sync::mpsc::UnboundedSender<char>,
    fences: Fences,
}

impl Link<char> for Dma {
    fn name(&self) -> &'static str {
        "dma"
    }
    fn start(&self, block: &Block<char>, to: Placement) -> Result<Transfer, LinkRefusal> {
        let Ok(into) = Region::host(TierKind::Vram, block.region().len(), 64) else { panic!("test: the destination") };
        let fence = Arc::new(AtomicBool::new(false));
        let Ok(mut fences) = self.fences.lock() else { panic!("test: the record") };
        fences.push((*block.key(), Arc::clone(&fence)));
        assert!(self.starts.send(*block.key()).is_ok(), "the test hears every move");
        Ok(Transfer::into_region(Instant::now(), to, Box::new(Fence(fence)), into))
    }
}

struct Card(Dma);

impl Links<char> for Card {
    fn between(&self, from: Placement, to: Placement) -> Option<&dyn Link<char>> {
        (from == PINNED && to == VRAM).then_some(&self.0 as &dyn Link<char>)
    }
}

type Paged = Table<char, PageRefusal>;

/// A pager on a card with one DMA link, its table, the lane's horizon, and every fence it started.
struct Rig {
    pager: Running<Readiness<Pager<char, Card>>>,
    table: Reader<Paged>,
    lane: Publisher<Horizon<char>>,
    starts: tokio::sync::mpsc::UnboundedReceiver<char>,
    fences: Fences,
}

fn card(bus: &'static Bus) -> Rig {
    let fences: Fences = Arc::new(Mutex::new(Vec::new()));
    let (said, starts) = tokio::sync::mpsc::unbounded_channel();
    let Ok(part) = Readiness::new(Pager::new(Card(Dma { starts: said, fences: Arc::clone(&fences) }), VRAM), bus) else { panic!("test: the topic is free") };
    let pager = start(part, bus, OwnerId(uuid::Uuid::from_u128(9)), 1);
    let table = bus.reader::<Paged>(PAGED, Key::ONE);
    let Ok(lane) = bus.publisher::<Horizon<char>>(HORIZON, Key::ONE) else { panic!("test: the horizon is free") };
    Rig { pager, table, lane, starts, fences }
}

fn started(fences: &Fences) -> Vec<char> {
    let Ok(all) = fences.lock() else { panic!("test: the record") };
    all.iter().map(|(key, _)| *key).collect()
}

fn fire(fences: &Fences, i: usize) {
    let Ok(all) = fences.lock() else { panic!("test: the record") };
    all[i].1.store(true, Ordering::Release);
}

fn by() -> Provenance {
    Provenance { by: RunId { incarnation: StageIncarnation { stage: StageId::named("lane"), owner: OwnerId(uuid::Uuid::from_u128(9)), epoch: 1 }, seq: 1 }, from: Vec::new() }
}

fn horizon(minds: &[(char, u64)]) -> Horizon<char> {
    Horizon { now: continuum_sage::readiness::Frame::default(), minds: minds.iter().map(|&(mind, slack_ms)| Upcoming { mind, slack: continuum_sage::readiness::Slack::Within(Duration::from_millis(slack_ms)), unserved: continuum_sage::decide::Measured::Unmeasured }).collect() }
}

/// A mind's subtree of one region: her KV, parked.
struct One(Arc<Slab<char>>);

impl Subtree<char> for One {
    fn key(&self) -> char {
        self.0.key()
    }
    fn ranked(&self) -> Vec<Ranked<char>> {
        vec![Ranked { slab: Arc::clone(&self.0), worth: 1.0 }]
    }
}

fn parked_slab(key: char, byte: u8) -> Arc<Slab<char>> {
    let Ok(mut region) = Region::host(TierKind::Pinned, 4096, 64) else { panic!("test: a parked block") };
    region.as_mut_slice().fill(byte);
    let slab = Slab::new(key, region);
    slab.block_mut(|block| block.set_placement(PINNED));
    slab
}

fn parked(key: char, byte: u8) -> Arc<dyn Subtree<char>> {
    Arc::new(One(parked_slab(key, byte)))
}

fn ready(table: &Paged, mind: char) -> bool {
    table.of(&mind) == Some(&Ready::Ready)
}

fn preparing(table: &Paged, mind: char) -> bool {
    matches!(table.of(&mind), Some(Ready::Preparing { .. }))
}

async fn until(table: &mut Reader<Paged>, done: impl Fn(&Paged) -> bool) -> Paged {
    loop {
        if let Some(now) = table.latest().filter(|now| done(&now.value)) {
            return (*now.value).clone();
        }
        assert!(table.changed().await.is_ok(), "the pager keeps saying its table");
    }
}

// what this catches (Joel: "All cache transfers done correctly", one object on its own worker): a consumer moving
// its own bytes, two moves on one link, a block called ready before its fence, a source let go before its copy lands,
// or a landing that does not start the next. The pager moves the most pressed mind's block first through its pair's
// link, one at a time, and once one move is measured says when the next mind will be ready.
#[tokio::test]
async fn the_pager_moves_the_most_pressed_minds_block_first_one_dma_at_a_time() {
    let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
    let Rig { pager, mut table, mut lane, mut starts, fences } = card(bus);
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('b', 0xb)))).await);
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('c', 0xc)))).await);
    lane.publish(horizon(&[('b', 900), ('c', 100)]), by());
    until(&mut table, |t| preparing(t, 'c') && preparing(t, 'b')).await;
    assert_eq!(starts.recv().await, Some('c'), "the most pressed mind's move starts first");
    assert_eq!(started(&fences), ['c'], "one move per link, the most pressed first");
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
    let early = until(&mut table, |t| preparing(t, 'c')).await; // told before its fence fired: still moving
    assert!(preparing(&early, 'c'));
    assert_eq!(started(&fences), ['c'], "nothing starts behind a move its device has not finished");
    fire(&fences, 0);
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
    let after = until(&mut table, |t| ready(t, 'c') && matches!(t.of(&'b'), Some(Ready::Preparing { eta: Measured::Value(_) }))).await;
    assert!(ready(&after, 'c'));
    assert_eq!(starts.recv().await, Some('b'), "her landing starts the next mind's move");
    assert_eq!(started(&fences), ['c', 'b'], "her landing starts the next mind's move");
}

// what this catches (Codex, 2026-11-26, review of 15fcba918c): a block held again for a key whose DMA is in flight
// dropping the source the device still reads, and the old move's destination installed into the newer block when its
// fence fires. The moving block stays leased to its transfer; the newer one keeps its own bytes and gets its own move
// once the old one settles.
#[tokio::test]
async fn a_block_held_again_mid_move_never_takes_the_old_moves_landing() {
    let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
    let Rig { pager, mut table, mut lane, mut starts, fences } = card(bus);
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('c', 0xa)))).await);
    lane.publish(horizon(&[('c', 100)]), by());
    assert_eq!(starts.recv().await, Some('c'), "the most pressed mind's move starts first");
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('c', 0xb)))).await);
    fire(&fences, 0);
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
    assert_eq!(starts.recv().await, Some('c'), "the newer block starts its own move");
    assert_eq!(started(&fences), ['c', 'c'], "the newer block moves by its own DMA: it never took the old landing");
    fire(&fences, 1);
    assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
    until(&mut table, |t| ready(t, 'c')).await;
}

/// A subtree that counts how often it is ranked.
struct Counted(One, std::sync::atomic::AtomicU64);

impl Subtree<char> for Counted {
    fn key(&self) -> char {
        self.0.key()
    }
    fn ranked(&self) -> Vec<Ranked<char>> {
        self.1.fetch_add(1, Ordering::AcqRel);
        self.0.ranked()
    }
}

// what this catches: a pager that walks and sorts a mind's whole subtree on every needs call (the readiness part asks
// on every horizon). Her plan is ranked once and read until a placement changes: here, a thousand asks rank her at
// most once more than the page table moved meanwhile (other tests in this process move blocks too), and a placement
// change makes the next ask rank her again.
#[test]
fn the_pager_ranks_a_mind_once_per_placement_change_never_per_ask() {
    let (starts, _) = tokio::sync::mpsc::unbounded_channel();
    let mut pager = Pager::new(Card(Dma { starts, fences: Fences::default() }), VRAM);
    let Ok(mut region) = Region::host(TierKind::Pinned, 4096, 64) else { panic!("test: a parked block") };
    region.as_mut_slice().fill(1);
    let slab = Slab::new('a', region);
    slab.block_mut(|block| block.set_placement(PINNED));
    let counted = Arc::new(Counted(One(Arc::clone(&slab)), std::sync::atomic::AtomicU64::new(0)));
    assert!(pager.act(PagerAct::Hold(counted.clone())).is_none(), "holding a subtree starts no move");
    let before = crate::block::placements();
    for _ in 0..1000 {
        assert!(matches!(pager.needs('a'), Needs::Work(Move { bytes: 4096 })));
    }
    let moved = crate::block::placements() - before;
    let ranks = counted.1.load(Ordering::Acquire);
    assert!(ranks <= 1 + moved, "{ranks} ranks over {moved} placement changes");
    slab.block_mut(|block| block.set_placement(Placement::Paged));
    let at = counted.1.load(Ordering::Acquire);
    assert!(matches!(pager.needs('a'), Needs::Work(_)), "her slab is away again, so there is a move to rank");
    assert_eq!(counted.1.load(Ordering::Acquire), at + 1, "a placement change ranks her again at the next ask");
}

/// Minds as regions of one KV pool (card f3f7b030, slice b2): the device tier holds fewer cells than every mind's rows.
mod pool {
    use super::*;
    use std::sync::atomic::AtomicU64;

    /// The pool's link: the fork's page-in. It reserves her rows' cells or, when the pool has too few free, refuses
    /// and changes nothing (the fork's `no_free_cell`).
    struct Pool {
        dma: Dma,
        cells: u64,
        used: Arc<AtomicU64>,
    }

    impl Link<char> for Pool {
        fn name(&self) -> &'static str {
            "pool"
        }
        fn start(&self, block: &Block<char>, to: Placement) -> Result<Transfer, LinkRefusal> {
            let rows = block.region().len() as u64;
            if self.used.load(Ordering::Acquire) + rows > self.cells {
                return Err(LinkRefusal::Unclaimed(to));
            }
            self.used.fetch_add(rows, Ordering::AcqRel);
            self.dma.start(block, to)
        }
    }

    struct Tight(Pool);

    impl Links<char> for Tight {
        fn between(&self, from: Placement, to: Placement) -> Option<&dyn Link<char>> {
            (from == PINNED && to == VRAM).then_some(&self.0 as &dyn Link<char>)
        }
    }

    /// A pager over a pool of `cells` bytes of rows, with the pool's own count of what is in it.
    struct Tightly {
        pager: Running<Readiness<Pager<char, Tight>>>,
        table: Reader<Paged>,
        lane: Publisher<Horizon<char>>,
        starts: tokio::sync::mpsc::UnboundedReceiver<char>,
        fences: Fences,
        used: Arc<AtomicU64>,
    }

    fn tight(bus: &'static Bus, cells: u64) -> Tightly {
        let fences: Fences = Arc::new(Mutex::new(Vec::new()));
        let (said, starts) = tokio::sync::mpsc::unbounded_channel();
        let used = Arc::new(AtomicU64::new(0));
        let pool = Pool { dma: Dma { starts: said, fences: Arc::clone(&fences) }, cells, used: Arc::clone(&used) };
        let Ok(part) = Readiness::new(Pager::new(Tight(pool), VRAM), bus) else { panic!("test: the topic is free") };
        let pager = start(part, bus, OwnerId(uuid::Uuid::from_u128(9)), 1);
        let table = bus.reader::<Paged>(PAGED, Key::ONE);
        let Ok(lane) = bus.publisher::<Horizon<char>>(HORIZON, Key::ONE) else { panic!("test: the horizon is free") };
        Tightly { pager, table, lane, starts, fences, used }
    }

    // what this catches (Joel 12-07 "consumers never manage memory"; Fable's objection to slice b1): a full pool
    // answered by the consumer, a mind bound by a synchronous handoff, or a step that waits on a move while another
    // mind is ready. With three minds over a pool of two minds' rows: the third is Refused(Unclaimed) and the two
    // resident stay Ready, so the lane always has a mind to step; the pager starts no move out, it never chooses who
    // leaves; once the residency owner gives room and the horizon changes, her move starts and she is Ready, and
    // the mind that left is refused in her turn, never moved back over a more pressed one.
    #[tokio::test]
    async fn a_full_pool_refuses_the_next_mind_and_the_ready_minds_stay_ready() {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let Tightly { pager, mut table, mut lane, mut starts, fences, used } = tight(bus, 2 * 4096);
        let a = parked_slab('a', 0xa);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(Arc::new(One(Arc::clone(&a)))))).await);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('b', 0xb)))).await);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('c', 0xc)))).await);
        lane.publish(horizon(&[('a', 100), ('b', 200), ('c', 900)]), by());
        for (at, mind) in ['a', 'b'].into_iter().enumerate() {
            assert_eq!(starts.recv().await, Some(mind), "the more pressed mind comes in first");
            fire(&fences, at);
            assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed(mind))).await);
        }
        let full = until(&mut table, |t| ready(t, 'a') && ready(t, 'b') && matches!(t.of(&'c'), Some(Ready::Refused(_)))).await;
        assert_eq!(full.of(&'c'), Some(&Ready::Refused(PageRefusal::Unclaimed(VRAM))), "the pool had no room: she stays where she was");
        assert_eq!(started(&fences), ['a', 'b'], "no move started for her, and none to put a resident mind out");
        // the residency owner gives room: the mind stepping latest leaves the pool (relief's move, never the pager's)
        a.block_mut(|block| block.set_placement(PINNED));
        used.fetch_sub(4096, Ordering::AcqRel);
        lane.publish(horizon(&[('c', 100), ('b', 200), ('a', 900)]), by());
        assert_eq!(starts.recv().await, Some('c'), "room given and the horizon changed: her move starts");
        fire(&fences, 2);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
        let after = until(&mut table, |t| ready(t, 'c') && matches!(t.of(&'a'), Some(Ready::Refused(_)))).await;
        assert!(ready(&after, 'b'), "a mind that never left stays ready throughout");
        assert_eq!(after.of(&'a'), Some(&Ready::Refused(PageRefusal::Unclaimed(VRAM))), "the mind that left waits for room in her turn");
        assert_eq!(started(&fences), ['a', 'b', 'c'], "three moves in, none out, none repeated");
    }

    // what this catches (Codex, 2026-12-10: "retry on relief readiness even with no Ready"): a mind refused for want
    // of room left waiting for the lane's next horizon after room was given. The pool holds one mind's rows, taken by
    // a mind no longer on the horizon; the only mind on it is refused, so nobody is ready and the horizon does not
    // change. Relief puts out the mind stepping latest (the one off the horizon) and its Room act alone brings her in.
    #[tokio::test]
    async fn room_given_brings_a_refused_mind_in_with_no_horizon_change() {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let Tightly { pager, mut table, mut lane, mut starts, fences, used } = tight(bus, 4096);
        let earlier = parked_slab('z', 0xe);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(Arc::new(One(Arc::clone(&earlier)))))).await);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(parked('c', 0xc)))).await);
        lane.publish(horizon(&[('z', 100)]), by());
        assert_eq!(starts.recv().await, Some('z'));
        fire(&fences, 0);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('z'))).await);
        until(&mut table, |t| ready(t, 'z')).await;
        lane.publish(horizon(&[('c', 100)]), by());
        until(&mut table, |t| t.of(&'c') == Some(&Ready::Refused(PageRefusal::Unclaimed(VRAM)))).await;
        earlier.block_mut(|block| block.set_placement(PINNED));
        used.fetch_sub(4096, Ordering::AcqRel);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Room)).await);
        assert_eq!(starts.recv().await, Some('c'), "room given: her move starts with no new horizon");
        fire(&fences, 1);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
        until(&mut table, |t| ready(t, 'c')).await;
        assert_eq!(started(&fences), ['z', 'c'], "the mind off the horizon is never brought back over her");
    }
}
