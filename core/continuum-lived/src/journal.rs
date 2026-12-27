//! The node's journal of its minds' turns: one component, told each turn as it ends, writing each mind's book off every
//! worker. Who tells it never waits; a mind's turns are written in the order they ended, and no mind waits on another's.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use continuum_flow::Qos;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use continuum_sage::component::{Component, Ctx, Wiring};
use continuum_saved_state::Seal;
use uuid::Uuid;

use crate::keeper::{Ended, Keeper, NotKept};
use crate::{Book, BookError};

/// A mind's seal on this node, when she has one: seated and replaced by her own runtime, so it is asked for and never held.
pub type Seals = Arc<dyn Fn(Uuid) -> Option<Arc<dyn Seal>> + Send + Sync>;

/// What the journal is told of one mind.
#[derive(Debug, Clone)]
pub enum Told {
    Ended(Ended),
    /// Her stream was restored holding `ids`, the last of them of `generation`: said before its first turn since.
    Restored { stream: Uuid, generation: Uuid, ids: Arc<[i32]> },
}

pub enum Arrived {
    Told { mind: Uuid, told: Told },
    /// What was being written of `mind`'s is, and her keeper is back; `None` when the writing panicked.
    Wrote { mind: Uuid, keeper: Option<Keeper> },
}

/// One mind's writing.
enum Hers {
    Idle(Keeper),
    /// Her keeper is away writing; these wait, in order.
    Writing(VecDeque<Told>),
}

/// The one writer of every book on this node.
pub struct Journal {
    class: ClassWriter,
    seals: Seals,
    minds: HashMap<Uuid, Hers>,
}

impl Journal {
    pub fn new(class: ClassWriter, seals: Seals) -> Self {
        Self { class, seals, minds: HashMap::new() }
    }

    fn told(&mut self, mind: Uuid, told: Told, ctx: &Ctx<Self>) {
        let keeper = match self.minds.remove(&mind) {
            Some(Hers::Writing(mut waiting)) => {
                waiting.push_back(told);
                self.minds.insert(mind, Hers::Writing(waiting));
                return;
            }
            Some(Hers::Idle(keeper)) => keeper,
            None => match (self.seals)(mind) {
                Some(seal) => Keeper::new(Book::of(&self.class, mind, seal)),
                // never written plain: her next turn asks again, and her book begins at a whole prompt
                None => return say(mind, &Outcome::Unsealed),
            },
        };
        self.minds.insert(mind, Hers::Writing(VecDeque::new()));
        write(mind, keeper, told, ctx);
    }

    fn wrote(&mut self, mind: Uuid, keeper: Option<Keeper>, ctx: &Ctx<Self>) {
        let waiting = match self.minds.remove(&mind) {
            Some(Hers::Writing(waiting)) => waiting,
            Some(Hers::Idle(_)) | None => VecDeque::new(),
        };
        let Some(keeper) = keeper else {
            // her chains went with it: what waited follows them, and begins again at her next whole prompt
            say(mind, &Outcome::Panicked);
            for told in waiting {
                self.told(mind, told, ctx);
            }
            return;
        };
        let mut waiting = waiting;
        match waiting.pop_front() {
            Some(told) => {
                self.minds.insert(mind, Hers::Writing(waiting));
                write(mind, keeper, told, ctx);
            }
            None => {
                self.minds.insert(mind, Hers::Idle(keeper));
            }
        }
    }
}

/// What became of one thing told of a mind.
#[derive(Debug, thiserror::Error)]
enum Outcome {
    #[error("kept: turn {turn} of its chain, {end} tokens, hers alone: {alone}")]
    Kept { turn: u64, end: u64, alone: bool },
    #[error("not kept: {0}")]
    NotKept(NotKept),
    #[error("restored: her book goes on where it was")]
    GoesOn,
    #[error("restored: her book waits for a whole prompt")]
    Waits,
    #[error("her book of that stream could not be read back: {0}")]
    Unread(BookError),
    #[error("she has no seal on this node: in no journal")]
    Unsealed,
    #[error("DEFECT: writing it panicked: her book goes on from her next whole prompt")]
    Panicked,
    #[error("chains nothing needs stay on disk until her next turn: {0}")]
    Held(BookError),
}

fn say(mind: Uuid, outcome: &Outcome) {
    continuum_base::probe!(class = "lived.journal", persona = %mind, outcome = %outcome, "what became of a turn of hers in her book");
}

/// Write one thing told of `mind` off every worker, and bring her keeper back.
fn write(mind: Uuid, mut keeper: Keeper, told: Told, ctx: &Ctx<Journal>) {
    // the keeper goes in and only comes back whole: one a panic was in the middle of is dropped with it
    let work = move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        keep(mind, &mut keeper, &told);
        keeper
    }));
    ctx.off(work, move |ended| Arrived::Wrote { mind, keeper: ended.ok() });
}

fn keep(mind: Uuid, keeper: &mut Keeper, told: &Told) {
    let outcome = match told {
        Told::Restored { stream, generation, ids } => match keeper.restored(*stream, *generation, ids) {
            Ok(true) => Outcome::GoesOn,
            Ok(false) => Outcome::Waits,
            Err(why) => Outcome::Unread(why),
        },
        Told::Ended(turn) => match keeper.ended(turn) {
            Ok(kept) => Outcome::Kept { turn: kept.passage.turn, end: kept.passage.end, alone: kept.alone },
            Err(why) => Outcome::NotKept(why),
        },
    };
    say(mind, &outcome);
    // no lesson names a turn yet: what is let go is what no next turn of hers can follow
    if let Err(why) = keeper.let_go(&HashSet::new()) {
        say(mind, &Outcome::Held(why));
    }
}

impl Component for Journal {
    type Input = Arrived;
    const NAME: &'static str = "her-journal";
    const QOS: Qos = Qos::Background;

    /// It hears no topic: her ids are on no bus. Who seats it tells it.
    fn wire(&self, _wiring: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, input: Arrived, ctx: &mut Ctx<Self>) {
        match input {
            Arrived::Told { mind, told } => self.told(mind, told, ctx),
            Arrived::Wrote { mind, keeper } => self.wrote(mind, keeper, ctx),
        }
    }
}

#[cfg(test)]
mod tests;
