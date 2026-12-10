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

/// A tier nothing fills.
struct Open;

impl Room for Open {
    fn free(&self, _at: Placement) -> u64 {
        u64::MAX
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
    let Ok(part) = Readiness::new(Pager::new(Card(Dma { starts: said, fences: Arc::clone(&fences) }), VRAM, PINNED, Arc::new(Open)), bus) else { panic!("test: the topic is free") };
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

/// A horizon with each mind's frames unserved said: (mind, frames since her last step).
fn served(minds: &[(char, u64)]) -> Horizon<char> {
    use continuum_sage::{decide::Measured, readiness::{Frame, Slack}};
    Horizon { now: Frame::default(), minds: minds.iter().map(|&(mind, unserved)| Upcoming { mind, slack: Slack::Within(Duration::from_millis(100)), unserved: Measured::Value(unserved) }).collect() }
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
    let mut pager = Pager::new(Card(Dma { starts, fences: Fences::default() }), VRAM, PINNED, Arc::new(Open));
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
    use crate::pager::Standing;
    use std::sync::atomic::AtomicU64;
    use std::collections::HashMap;

    /// The pool's link in: the fork's page-in, taking her rows' cells. The fork answers a full pool with
    /// `no_free_cell`; here that is a failed test, since the pager reads the pool's room first.
    struct In {
        dma: Dma,
        cells: u64,
        used: Arc<AtomicU64>,
    }

    impl Link<char> for In {
        fn name(&self) -> &'static str {
            "pool-in"
        }
        fn start(&self, block: &Block<char>, to: Placement) -> Result<Transfer, LinkRefusal> {
            let rows = block.region().len() as u64;
            assert!(self.used.fetch_add(rows, Ordering::AcqRel) + rows <= self.cells, "a move in is never issued into a full pool");
            self.dma.start(block, to)
        }
    }

    /// The pool's link out: the fork's page-out to her file. Her cells are free once it starts; it lands on a fence.
    struct Out {
        starts: tokio::sync::mpsc::UnboundedSender<char>,
        fences: Fences,
        used: Arc<AtomicU64>,
    }

    impl Link<char> for Out {
        fn name(&self) -> &'static str {
            "pool-out"
        }
        fn start(&self, block: &Block<char>, to: Placement) -> Result<Transfer, LinkRefusal> {
            let Ok(into) = Region::host(TierKind::Pinned, block.region().len(), 64) else { panic!("test: the destination") };
            self.used.fetch_sub(block.region().len() as u64, Ordering::AcqRel);
            let fence = Arc::new(AtomicBool::new(false));
            let Ok(mut fences) = self.fences.lock() else { panic!("test: the record") };
            fences.push((block.key().to_ascii_uppercase(), Arc::clone(&fence)));
            assert!(self.starts.send(block.key().to_ascii_uppercase()).is_ok(), "the test hears every move");
            Ok(Transfer::into_region(Instant::now(), to, Box::new(Fence(fence)), into))
        }
    }

    /// The pool's own count of its free cells.
    struct Cells {
        cells: u64,
        used: Arc<AtomicU64>,
    }

    impl Room for Cells {
        fn free(&self, _at: Placement) -> u64 {
            self.cells.saturating_sub(self.used.load(Ordering::Acquire))
        }
    }

    struct Tight(In, Out);

    impl Links<char> for Tight {
        fn between(&self, from: Placement, to: Placement) -> Option<&dyn Link<char>> {
            match (from, to) {
                (PINNED, VRAM) => Some(&self.0 as &dyn Link<char>),
                (VRAM, PINNED) => Some(&self.1 as &dyn Link<char>),
                _ => None,
            }
        }
    }

    /// A mind's KV with the worth the test gives it (the lane's expected-read frame, in the real subtree).
    struct Worth(Arc<Slab<char>>, Arc<AtomicU64>);

    impl Subtree<char> for Worth {
        fn key(&self) -> char {
            self.0.key()
        }
        fn ranked(&self) -> Vec<Ranked<char>> {
            vec![Ranked { slab: Arc::clone(&self.0), worth: self.1.load(Ordering::Acquire) as f64 }]
        }
    }

    fn worth(key: char, byte: u8, worth: u64) -> (Arc<dyn Subtree<char>>, Arc<AtomicU64>, Arc<Slab<char>>) {
        let (slab, worth) = (parked_slab(key, byte), Arc::new(AtomicU64::new(worth)));
        (Arc::new(Worth(Arc::clone(&slab), Arc::clone(&worth))), worth, slab)
    }

    /// A pager over a pool of `cells` bytes of rows, with the pool's own count of what is in it. A move in is said by
    /// her key, a move out by her key in capitals.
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
        let into = In { dma: Dma { starts: said.clone(), fences: Arc::clone(&fences) }, cells, used: Arc::clone(&used) };
        let out = Out { starts: said, fences: Arc::clone(&fences), used: Arc::clone(&used) };
        let Ok(part) = Readiness::new(Pager::new(Tight(into, out), VRAM, PINNED, Arc::new(Cells { cells, used: Arc::clone(&used) })), bus) else { panic!("test: the topic is free") };
        let pager = start(part, bus, OwnerId(uuid::Uuid::from_u128(9)), 1);
        let table = bus.reader::<Paged>(PAGED, Key::ONE);
        let Ok(lane) = bus.publisher::<Horizon<char>>(HORIZON, Key::ONE) else { panic!("test: the horizon is free") };
        Tightly { pager, table, lane, starts, fences, used }
    }

    // what this catches (Joel, 2026-12-10: "Rejections are painful and should not ever happen ... An os doesn't give
    // up it pages in and out what's needed ... You don't have to reject. You don't wait."): a full pool answered with
    // a refusal, by the consumer, or by waiting for someone else to make room. Three minds over a pool of two minds'
    // rows. The mind worth the least is the one outside, and no resident mind is put out for her. When she becomes
    // worth more than a resident (her step nears), the pager itself puts out the least worth resident and brings her
    // in, with no act from anyone; the mind that never left stays ready throughout, and the mind put out is not
    // brought back over her.
    #[tokio::test]
    async fn a_full_pool_makes_room_by_putting_out_the_mind_worth_least() {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let Tightly { pager, mut table, mut lane, mut starts, fences, used } = tight(bus, 2 * 4096);
        let (a, a_worth, a_slab) = worth('a', 0xa, 30);
        let (b, _, _) = worth('b', 0xb, 20);
        let (c, c_worth, c_slab) = worth('c', 0xc, 10);
        for subtree in [a, b, c] {
            assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(subtree))).await);
        }
        lane.publish(horizon(&[('a', 100), ('b', 200), ('c', 900)]), by());
        for (at, mind) in ['a', 'b'].into_iter().enumerate() {
            assert_eq!(starts.recv().await, Some(mind), "the more pressed mind comes in first");
            fire(&fences, at);
            assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed(mind))).await);
        }
        let full = until(&mut table, |t| ready(t, 'a') && ready(t, 'b') && t.of(&'c') == Some(&Ready::Out)).await;
        assert!(!full.minds.iter().any(|(_, state)| matches!(state, Ready::Refused(_))), "no mind is ever told a refusal for want of room");
        assert_eq!(started(&fences), ['a', 'b'], "no resident mind is put out for a mind worth less");
        // her step nears and a's recedes: the horizon says so, and their worth with it
        c_worth.store(30, Ordering::Release);
        a_worth.store(10, Ordering::Release);
        lane.publish(horizon(&[('c', 100), ('b', 200), ('a', 900)]), by());
        assert_eq!(starts.recv().await, Some('A'), "the pager puts out the mind worth least, itself");
        fire(&fences, 2);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
        assert_eq!(starts.recv().await, Some('c'), "then her own rows come in: one motion, hers");
        fire(&fences, 3);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
        let after = until(&mut table, |t| ready(t, 'c') && t.of(&'a') == Some(&Ready::Out)).await;
        assert!(ready(&after, 'b'), "a mind that never left stays ready throughout");
        assert_eq!((a_slab.placement(), c_slab.placement()), (PINNED, VRAM));
        assert_eq!(used.load(Ordering::Acquire), 2 * 4096, "the pool is exactly full, never over");
        assert_eq!(started(&fences), ['a', 'b', 'A', 'c'], "one out and one in, and the mind put out is not brought back");
    }

    // what this catches (Codex, 2026-12-10: equal ties, and "retry on relief readiness even with no Ready"): two
    // minds worth the same trading places for nothing, and an outranked mind left waiting for the lane's next horizon
    // after a region left. The pool holds one mind's rows, taken by a mind off the horizon worth the same as the only
    // mind on it: on the tie the one inside stays. Nobody is ready and the horizon does not change; when the resident
    // leaves by other hands, the Room act alone brings her in.
    #[tokio::test]
    async fn a_tie_moves_nobody_and_a_region_leaving_brings_the_outranked_mind_in_with_no_horizon_change() {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let Tightly { pager, mut table, mut lane, mut starts, fences, used } = tight(bus, 4096);
        let (z, _, earlier) = worth('z', 0xe, 10);
        let (c, _, _) = worth('c', 0xc, 10);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(z))).await);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(c))).await);
        lane.publish(horizon(&[('z', 100)]), by());
        assert_eq!(starts.recv().await, Some('z'));
        fire(&fences, 0);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('z'))).await);
        until(&mut table, |t| ready(t, 'z')).await;
        lane.publish(horizon(&[('c', 100), ('z', 200)]), by());
        until(&mut table, |t| t.of(&'c') == Some(&Ready::Out)).await;
        assert_eq!(started(&fences), ['z'], "worth the same: the one inside stays");
        earlier.block_mut(|block| block.set_placement(PINNED));
        used.fetch_sub(4096, Ordering::AcqRel);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Room)).await);
        assert_eq!(starts.recv().await, Some('c'), "a region left: her move starts with no new horizon");
        fire(&fences, 1);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('c'))).await);
        until(&mut table, |t| ready(t, 'c')).await;
        assert_eq!(started(&fences), ['z', 'c']);
    }

    // what this catches: worth times age starving a mind. One region fits; 'p' (worth 1,000,000) holds it and is
    // stepped every frame, 'w' (worth 0) waits. While 'w' has not missed a round she stays out and nothing moves; the
    // frame she has (unserved past the horizon's two minds) 'p' is put out and she is brought in, whatever the worths
    // (Astra's counterexample, 2026-12-10: zero times any age is zero, and the tie-break never met a positive worth).
    #[tokio::test]
    async fn a_mind_worth_nothing_is_brought_in_once_she_has_missed_a_round() {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let Tightly { pager, mut table, mut lane, mut starts, fences, used: _ } = tight(bus, 4096);
        let (p, _, _) = worth('p', 0xe, 1_000_000);
        let (w, _, _) = worth('w', 0xc, 0);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(p))).await);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(w))).await);
        lane.publish(served(&[('p', 0)]), by());
        assert_eq!(starts.recv().await, Some('p'));
        fire(&fences, 0);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('p'))).await);
        until(&mut table, |t| ready(t, 'p')).await;
        for waited in 0..=2 {
            lane.publish(served(&[('p', 0), ('w', waited)]), by());
            until(&mut table, |t| t.of(&'w') == Some(&Ready::Out)).await;
        }
        assert_eq!(started(&fences), ['p'], "inside her round she waits: nothing moved");
        lane.publish(served(&[('p', 0), ('w', 3)]), by());
        assert_eq!(starts.recv().await, Some('P'), "she missed a round: the mind worth a million is put out for her");
        fire(&fences, 1);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('w'))).await);
        assert_eq!(starts.recv().await, Some('w'));
        fire(&fences, 2);
        assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed('w'))).await);
        until(&mut table, |t| ready(t, 'w')).await;
    }

    /// A link that keeps the fork's tile contract and counts what it moves: a mind's rows leave oldest first and
    /// return newest-out first (`llama_persona_pool_save_below` / `load_from`), so a move of any other tile is a
    /// failed test. A tile is known by its length, which no other tile of its mind has.
    struct Ordered<L> {
        inner: L,
        coming_in: bool,
        tiles: Arc<Mutex<HashMap<char, Vec<(usize, bool)>>>>,
        moved: Arc<AtomicU64>,
    }

    impl<L: Link<char>> Link<char> for Ordered<L> {
        fn name(&self) -> &'static str {
            self.inner.name()
        }
        fn start(&self, block: &Block<char>, to: Placement) -> Result<Transfer, LinkRefusal> {
            let len = block.region().len();
            {
                let Ok(mut tiles) = self.tiles.lock() else { panic!("test: the tiles") };
                let Some(hers) = tiles.get_mut(block.key()) else { panic!("test: a mind with tiles") };
                let next = if self.coming_in { hers.iter().rposition(|(_, inside)| !inside) } else { hers.iter().position(|(_, inside)| *inside) };
                let Some(next) = next else { panic!("test: a tile to move") };
                assert_eq!(hers[next].0, len, "{}: her rows leave oldest first and return newest-out first", block.key());
                hers[next].1 = self.coming_in;
            }
            self.moved.fetch_add(len as u64, Ordering::AcqRel);
            self.inner.start(block, to)
        }
    }

    struct Checked(Ordered<In>, Ordered<Out>);

    impl Links<char> for Checked {
        fn between(&self, from: Placement, to: Placement) -> Option<&dyn Link<char>> {
            match (from, to) {
                (PINNED, VRAM) => Some(&self.0 as &dyn Link<char>),
                (VRAM, PINNED) => Some(&self.1 as &dyn Link<char>),
                _ => None,
            }
        }
    }

    /// A mind's pool KV in tiles, oldest first: a newer tile is worth more, so her oldest leaves first.
    struct Tiled(char, Vec<Arc<Slab<char>>>);

    impl Subtree<char> for Tiled {
        fn key(&self) -> char {
            self.0
        }
        fn ranked(&self) -> Vec<Ranked<char>> {
            let n = self.1.len() as f64;
            self.1.iter().enumerate().rev().map(|(at, slab)| Ranked { slab: Arc::clone(slab), worth: 10.0 * (at + 1) as f64 / n }).collect()
        }
    }

    const ROWS: usize = 4096;
    /// Six minds of unequal size, in tiles of rows: fifteen tiles in all.
    const MINDS: [(char, usize); 6] = [('a', 1), ('b', 2), ('c', 3), ('d', 4), ('e', 2), ('f', 3)];

    struct Ran {
        moves: usize,
        bytes: u64,
        longest: u64,
        steps: Vec<char>,
    }

    /// The lane's part, with no engine: every frame it says its horizon (longest unserved first, with each mind's
    /// frames unserved), lets the pager settle, and steps the first mind of it who is ready. `tiled`: each mind in
    /// tiles; else each mind as one region (a mind leaves whole or not at all, the live trial of 2026-12-10).
    async fn round_robin(tiled: bool, pool: usize, frames: u64) -> Ran {
        use continuum_sage::readiness::{Frame, Slack};
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let fences: Fences = Arc::new(Mutex::new(Vec::new()));
        let (said, mut starts) = tokio::sync::mpsc::unbounded_channel();
        let (used, moved) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let tile = |at: usize| ROWS + 64 * at;
        let cells = (pool * (ROWS + 64 * 3)) as u64; // `pool` tiles of any size a mind has
        let mut tiles = HashMap::new();
        let mut held: Vec<Arc<dyn Subtree<char>>> = Vec::new();
        for (mind, n) in MINDS {
            let lens: Vec<usize> = if tiled { (0..n).map(tile).collect() } else { vec![(0..n).map(tile).sum()] };
            let slabs = lens.iter().map(|&len| {
                let Ok(region) = Region::host(TierKind::Pinned, len, 64) else { panic!("test: a parked tile") };
                let slab = Slab::new(mind, region);
                slab.block_mut(|block| block.set_placement(PINNED));
                slab
            });
            held.push(Arc::new(Tiled(mind, slabs.collect())));
            tiles.insert(mind, lens.into_iter().map(|len| (len, false)).collect());
        }
        let tiles = Arc::new(Mutex::new(tiles));
        let into = In { dma: Dma { starts: said.clone(), fences: Arc::clone(&fences) }, cells, used: Arc::clone(&used) };
        let out = Out { starts: said, fences: Arc::clone(&fences), used: Arc::clone(&used) };
        let links = Checked(
            Ordered { inner: into, coming_in: true, tiles: Arc::clone(&tiles), moved: Arc::clone(&moved) },
            Ordered { inner: out, coming_in: false, tiles, moved: Arc::clone(&moved) },
        );
        let Ok(part) = Readiness::new(Pager::new(links, VRAM, PINNED, Arc::new(Cells { cells, used })), bus) else { panic!("test: the topic is free") };
        let pager = start(part, bus, OwnerId(uuid::Uuid::from_u128(9)), 1);
        let mut table = bus.reader::<Paged>(PAGED, Key::ONE);
        let Ok(mut lane) = bus.publisher::<Horizon<char>>(HORIZON, Key::ONE) else { panic!("test: the horizon is free") };
        for subtree in held {
            assert!(pager.tell(ReadinessIn::Act(PagerAct::Hold(subtree))).await);
        }
        // nobody has stepped and nothing is in the pool: every mind faults at the start (Codex, 2026-12-10)
        let mut unserved: Vec<(char, Measured<u64>)> = MINDS.iter().map(|&(mind, _)| (mind, Measured::Unmeasured)).collect();
        let mut ran = Ran { moves: 0, bytes: 0, longest: 0, steps: Vec::new() };
        for frame in 0..frames {
            let frames_of = |waited: &Measured<u64>| match waited {
                Measured::Value(frames) => *frames,
                Measured::Unmeasured => u64::MAX,
            };
            unserved.sort_by_key(|(_, waited)| std::cmp::Reverse(frames_of(waited))); // stable: ties keep their order
            let order: Vec<char> = unserved.iter().map(|(mind, _)| *mind).collect();
            let minds = unserved.iter().enumerate().map(|(at, &(mind, unserved))| Upcoming { mind, slack: Slack::Within(Duration::from_millis(100 * (at as u64 + 1))), unserved });
            lane.publish(Horizon { now: Frame(frame), minds: minds.collect() }, by());
            let settled = loop {
                let said = |t: &Paged| t.minds.iter().map(|(mind, _)| *mind).eq(order.iter().copied()) && !t.minds.iter().any(|(_, ready)| matches!(ready, Ready::Preparing { .. }));
                tokio::select! {
                    biased;
                    moving = starts.recv() => {
                        assert!(moving.is_some(), "the links live as long as the pager");
                        fire(&fences, started(&fences).len() - 1);
                        for (mind, _) in MINDS {
                            assert!(pager.tell(ReadinessIn::Act(PagerAct::Landed(mind))).await);
                        }
                    }
                    table = until(&mut table, said) => break table,
                }
            };
            assert!(!settled.minds.iter().any(|(_, ready)| matches!(ready, Ready::Refused(_))), "frame {frame}: no mind is ever refused for want of room");
            let Some(stepped) = order.iter().copied().find(|mind| ready(&settled, *mind)) else { panic!("frame {frame}: the Core idles with every mind out: {settled:?}") };
            for (mind, waited) in &mut unserved {
                if *mind == stepped {
                    if let Measured::Value(frames) = waited {
                        ran.longest = ran.longest.max(*frames);
                    }
                    *waited = Measured::Value(0);
                } else if let Measured::Value(frames) = waited {
                    *frames += 1;
                }
            }
            ran.steps.push(stepped);
        }
        ran.moves = started(&fences).len();
        ran.bytes = moved.load(Ordering::Acquire);
        ran
    }

    // what this catches (card f3f7b030, tiles; the M5's live trial, 2026-12-10 18:26Z: 334 whole copies of minds in
    // ten minutes): a pool that seats fewer rows than its minds hold answering with a refusal, an idle Core, a mind
    // left waiting without bound, minds each partly in and none ready, or tiles costing more than whole minds. Six
    // minds of 15 tiles, nobody in at the start, 240 frames, over a pool of 6 tiles (the largest mind and little
    // else) and of 12 (short by one mind). In tiles and whole: no refusal, a mind steps every frame, each mind steps
    // within two rounds, and the links only ever see her oldest rows leave and her newest-out return. Tiles never
    // move more bytes than whole minds, and fewer where a mind put out keeps rows nobody needed.
    #[tokio::test]
    async fn minds_larger_than_the_pool_all_step_and_tiles_never_move_more_than_whole_minds() {
        const FRAMES: u64 = 240;
        let round = MINDS.len() as u64;
        for (pool, fewer) in [(6, false), (12, true)] {
            let Ok((tiles, whole)) = tokio::time::timeout(Duration::from_secs(120), async { (round_robin(true, pool, FRAMES).await, round_robin(false, pool, FRAMES).await) }).await else {
                panic!("pool of {pool}: the pager did not settle: minds trading places, or a move nobody landed")
            };
            for (name, ran) in [("tiles", &tiles), ("whole", &whole)] {
                let stepped = |mind: char| ran.steps.iter().filter(|stepped| **stepped == mind).count();
                println!(
                    "pool of {pool} tiles, 6 minds of 15, {FRAMES} frames, {name}: {} moves, {} bytes ({} a frame), longest unserved {} frames (a round is {round}), steps a..f {:?}",
                    ran.moves, ran.bytes, ran.bytes / FRAMES, ran.longest, MINDS.map(|(mind, _)| stepped(mind)),
                );
                assert!(ran.longest <= 2 * round, "pool of {pool}, {name}: a mind went {} frames unserved, past two rounds", ran.longest);
                assert!(MINDS.iter().all(|&(mind, _)| stepped(mind) > 0), "pool of {pool}, {name}: every mind steps");
            }
            assert!(tiles.bytes <= whole.bytes, "pool of {pool}: tiles moved {} bytes, whole minds {}", tiles.bytes, whole.bytes);
            assert!(!fewer || tiles.bytes < whole.bytes, "pool of {pool}: tiles moved {} bytes, whole minds {}", tiles.bytes, whole.bytes);
        }
    }

    // what this catches: the order itself, on the cases that break a single product: mixed zero and positive worth,
    // highly skewed positive worths, and minds served alike.
    #[test]
    fn standing_orders_overdue_first_then_worth_aged_then_frames() {
        use continuum_sage::decide::Measured::{Unmeasured, Value};
        let round = 4;
        let of = |worth: f64, unserved| Standing::of(worth, unserved, round);
        assert!(of(0.0, Value(5)) > of(1e12, Value(4)), "missed a round beats any worth that has not");
        assert!(of(1.0, Value(9)) > of(1e12, Value(5)), "among the overdue the longest unserved, not the worthiest");
        assert!(of(0.0, Unmeasured) > of(1e12, Value(1_000_000)), "never stepped has waited longest");
        assert!(of(2.0, Unmeasured) > of(1.0, Unmeasured), "at a start nobody has stepped: worth decides");
        assert!(of(2.0, Value(1)) > of(1.0, Value(1)), "inside a round, served alike: worth decides");
        assert!(of(1.0, Value(4)) > of(1.0, Value(0)), "inside a round, worth alike: the longer unserved");
        assert!(of(0.0, Value(3)) > of(0.0, Value(1)), "worth nothing on both sides: frames alone");
        assert!(of(1.0, Value(2)).partial_cmp(&of(1.0, Value(2))) == Some(std::cmp::Ordering::Equal), "equals stay");
    }
}
