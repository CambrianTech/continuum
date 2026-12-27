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

struct Node {
    _root: tempfile::TempDir,
    journal: Running<Journal>,
    sealed: UnboundedReceiver<(Uuid, i32)>,
    through: std::sync::mpsc::Sender<()>,
}

fn node() -> std::io::Result<Node> {
    let root = tempfile::tempdir()?;
    let class = TrackedDir::new("lived", root.path().join("lived")).writer();
    let ((to, sealed), (through, gate)) = (unbounded_channel(), std::sync::mpsc::channel());
    let slow: Arc<dyn Seal> = Arc::new(Said { mind: SLOW, to: to.clone(), gate: Some(parking_lot::Mutex::new(gate)) });
    let quick: Arc<dyn Seal> = Arc::new(Said { mind: QUICK, to, gate: None });
    let seals: Seals = Arc::new(move |mind| match mind {
        SLOW => Some(Arc::clone(&slow)),
        QUICK => Some(Arc::clone(&quick)),
        _ => None,
    });
    let journal = start(Journal::new(class, seals), &Bus::new(), OwnerId(Uuid::nil()), 0);
    Ok(Node { _root: root, journal, sealed, through })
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
