use super::*;
use crate::keeper::Sent;
use crate::Origin;
use continuum_flow::dataflow::OwnerId;
use continuum_kernel::system_resources::disk_reporters::TrackedDir;
use continuum_sage::component::{start, Bus, Running};
use continuum_saved_state::SealError;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

type Done = Result<(), Box<dyn std::error::Error>>;
const SLOW: Uuid = Uuid::from_u128(1);
const QUICK: Uuid = Uuid::from_u128(2);
const UNSEALED: Uuid = Uuid::from_u128(3);
/// The id whose sealing panics.
const POISON: i32 = 13;

/// Says whose turn it seals and the turn's first id; the slow mind's waits to be let through each time.
struct Said {
    mind: Uuid,
    to: UnboundedSender<(Uuid, i32)>,
    gate: Option<parking_lot::Mutex<std::sync::mpsc::Receiver<()>>>,
}

impl Seal for Said {
    fn seal(&self, _binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, SealError> {
        if let Some(gate) = &self.gate {
            gate.lock().recv().map_err(SealError::of)?;
        }
        let first = i32::from(plain[0]); // the test's ids fit one byte, the first of four
        assert_ne!(first, POISON, "test: this turn's sealing panics");
        self.to.send((self.mind, first)).map_err(SealError::of)?;
        Ok(plain.to_vec())
    }
    fn open(&self, _binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(sealed.to_vec())
    }
}

/// The slow and the quick mind's seals, as their runtimes have them now.
type Now = Arc<parking_lot::Mutex<HashMap<Uuid, Arc<dyn Seal>>>>;

struct Node {
    _root: tempfile::TempDir,
    now: Now,
    to: UnboundedSender<(Uuid, i32)>,
    journal: Running<Journal>,
    sealed: UnboundedReceiver<(Uuid, i32)>,
    behind: UnboundedReceiver<(Uuid, Gauge)>,
    through: std::sync::mpsc::Sender<()>,
}

fn node() -> std::io::Result<Node> {
    let root = tempfile::tempdir()?;
    let class = TrackedDir::new("lived", root.path().join("lived")).writer();
    let ((to, sealed), (through, gate)) = (unbounded_channel(), std::sync::mpsc::channel());
    let slow: Arc<dyn Seal> = Arc::new(Said { mind: SLOW, to: to.clone(), gate: Some(parking_lot::Mutex::new(gate)) });
    let quick: Arc<dyn Seal> = Arc::new(Said { mind: QUICK, to: to.clone(), gate: None });
    let now: Now = Arc::new(parking_lot::Mutex::new(HashMap::from([(SLOW, slow), (QUICK, quick)])));
    let asked = Arc::clone(&now);
    let seals: Seals = Arc::new(move |mind| asked.lock().get(&mind).map(Arc::clone));
    let (seen, behind) = unbounded_channel();
    let mut journal = Journal::new(class, seals);
    journal.behind = Box::new(move |mind, now| {
        if seen.send((mind, now)).is_err() {
            assert_eq!(now.waiting, 0, "a test ends when what it told is written");
        }
    });
    let journal = start(journal, &Bus::new(), OwnerId(Uuid::nil()), 0);
    Ok(Node { _root: root, now, to, journal, sealed, behind, through })
}

fn turn(mind: Uuid, generation: u128, sent: Sent, prompt_tokens: u64) -> Arrived {
    let ended = Ended { stream: mind, generation: Uuid::from_u128(generation), sent, wrote: [9].into(), prompt_tokens, held: prompt_tokens + 1, origin: Origin::Open };
    Arrived::Told { mind, told: Told::Ended(ended) }
}

fn whole(mind: Uuid, generation: u128, first: i32) -> Arrived {
    turn(mind, generation, Sent::Whole([first].into()), 1)
}

fn after(mind: Uuid, generation: u128, held: u64, first: i32) -> Arrived {
    turn(mind, generation, Sent::After { generation: Uuid::from_u128(generation - 1), tail: [first].into() }, held + 1)
}

/// The slow mind's backlog as it was said, until it was said to be drained: how many waited, and whether one was being written.
async fn backlog(node: &mut Node) -> Result<Vec<(usize, bool)>, Box<dyn std::error::Error>> {
    let mut said = Vec::new();
    loop {
        let (mind, now) = tokio::time::timeout(std::time::Duration::from_secs(10), node.behind.recv()).await?.ok_or("the journal is gone")?;
        assert_eq!(mind, SLOW, "nobody else was behind");
        assert_eq!((now.waiting > 0, now.waiting > 0), (now.waiting_id_bytes > 0, now.oldest.is_some()));
        assert!(now.writing.is_none_or(|writing| writing.id_bytes > 0));
        said.push((now.waiting, now.writing.is_some()));
        if said.last() == Some(&(0, false)) {
            return Ok(said);
        }
    }
}

// what this catches (Codex, d52887c9b6): a backlog said to stand for good after the writes it waited on were refused.
#[tokio::test]
async fn a_backlog_whose_writes_are_refused_is_said_to_drain() -> Done {
    let mut node = node()?;
    for told in [whole(SLOW, 1, 1), whole(SLOW, 2, 2), whole(SLOW, 3, 3)] {
        assert!(node.journal.tell(told).await);
    }
    node.through.send(())?;
    drop(std::mem::replace(&mut node.through, std::sync::mpsc::channel().0)); // her first is let through, and no other seals again
    assert_eq!(backlog(&mut node).await?, [(1, true), (2, true), (1, true), (0, true), (0, false)]);
    assert_eq!(node.sealed.try_recv(), Ok((SLOW, 1)));
    assert!(node.sealed.try_recv().is_err(), "the other two were refused");
    Ok(())
}

// what this catches: a mind whose disk is slow holding up another's turns, or who tells the journal; and her own turns
// written out of order, which ends her chain.
#[tokio::test]
async fn a_slow_mind_holds_up_nobody_and_her_turns_keep_their_order() -> Done {
    let mut node = node()?;
    for told in [whole(SLOW, 1, 1), after(SLOW, 2, 2, 2), after(SLOW, 3, 4, 3), whole(QUICK, 1, 7)] {
        assert!(node.journal.tell(told).await);
    }
    assert_eq!(node.sealed.recv().await, Some((QUICK, 7)), "the slow one is still at her first");
    for first in [1, 2, 3] {
        node.through.send(())?;
        assert_eq!(node.sealed.recv().await, Some((SLOW, first)));
    }
    assert_eq!(backlog(&mut node).await?, [(1, true), (2, true), (1, true), (0, true), (0, false)], "seen as it grew, and drained");
    Ok(())
}

// what this catches: a mind whose journal is dead for good after one panic, or goes on over the turn it lost; and a turn of
// a mind with no seal written plain.
#[tokio::test]
async fn after_a_panic_her_book_goes_on_from_her_next_whole_prompt() -> Done {
    let mut node = node()?;
    for told in [whole(UNSEALED, 1, 5), whole(QUICK, 1, 1), after(QUICK, 2, 2, POISON), after(QUICK, 3, 4, 3), whole(QUICK, 4, 4), after(QUICK, 5, 2, 6)] {
        assert!(node.journal.tell(told).await);
    }
    for first in [1, 4, 6] {
        assert_eq!(node.sealed.recv().await, Some((QUICK, first)), "and nothing of the turn after the one it lost");
    }
    Ok(())
}

// what this catches (Codex, e07617a5f4): a turn written under a seal her runtime replaced or took away, by a keeper that had
// asked once, whether she was idle or her turns were waiting; and another mind's book disturbed by it.
#[tokio::test]
async fn a_turn_is_written_under_the_seal_she_has_now_or_not_at_all() -> Done {
    const ANEW: Uuid = Uuid::from_u128(4);
    const AGAIN: Uuid = Uuid::from_u128(5);
    let mut node = node()?;
    let anew: Arc<dyn Seal> = Arc::new(Said { mind: ANEW, to: node.to.clone(), gate: None });
    // waiting: her first is being written as her seal is replaced
    for told in [whole(SLOW, 1, 1), after(SLOW, 2, 2, 2), whole(SLOW, 3, 3)] {
        assert!(node.journal.tell(told).await);
    }
    assert!(node.journal.tell(whole(QUICK, 1, 5)).await);
    assert_eq!(node.sealed.recv().await, Some((QUICK, 5)), "everything before it has been taken in");
    node.now.lock().insert(SLOW, anew);
    for _ in 0..3 {
        node.through.send(())?; // all three let through: one written under the old seal is seen, not waited for
    }
    assert_eq!(node.sealed.recv().await, Some((SLOW, 1)));
    assert_eq!(node.sealed.recv().await, Some((ANEW, 3)), "the turn after the old seal's follows nothing");
    // taken away, then another: nothing is written under the one taken, whenever her turn is come to
    node.now.lock().remove(&SLOW);
    for told in [after(SLOW, 4, 2, 4), after(QUICK, 2, 2, 7)] {
        assert!(node.journal.tell(told).await);
    }
    assert_eq!(node.sealed.recv().await, Some((QUICK, 7)), "nothing of hers, and the other's chain goes on");
    node.now.lock().insert(SLOW, Arc::new(Said { mind: AGAIN, to: node.to.clone(), gate: None }));
    for told in [after(SLOW, 5, 4, 8), whole(SLOW, 6, 9)] {
        assert!(node.journal.tell(told).await);
    }
    assert_eq!(node.sealed.recv().await, Some((AGAIN, 9)), "her chains went with the seal");
    Ok(())
}
