//! The node's journal of its minds' turns: one component, told each turn as it ends, writing each mind's book off every
//! worker. Who tells it never waits; a mind's turns are written in the order they ended, and no mind waits on another's.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use continuum_flow::Qos;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use continuum_sage::component::{Component, Ctx, Wiring};
use continuum_saved_state::Seal;
use uuid::Uuid;

use crate::keeper::{Ended, Keeper, NotKept};
use crate::{Book, BookError};

mod backlog;
use backlog::{Backlog, Gauge};

/// A mind's seal on this node, when she has one: her own runtime seats it, replaces it and takes it away, so it is asked for at
/// every write, and what was written under another is not gone on with (Codex, on e07617a5f4).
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
    Wrote { mind: Uuid, under: Option<Under> },
}

/// Her keeper, and the seal it writes under.
pub struct Under {
    keeper: Keeper,
    seal: Arc<dyn Seal>,
}

/// One mind's writing.
enum Hers {
    Idle(Under),
    /// Her keeper is away writing; these wait, in order.
    Writing(Backlog),
}

/// The one writer of every book on this node.
pub struct Journal {
    class: ClassWriter,
    seals: Seals,
    minds: HashMap<Uuid, Hers>,
    /// Who is told a mind's backlog as it changes: the probe.
    behind: Box<dyn Fn(Uuid, Gauge) + Send + Sync>,
}

impl Journal {
    pub fn new(class: ClassWriter, seals: Seals) -> Self {
        Self { class, seals, minds: HashMap::new(), behind: Box::new(say_backlog) }
    }

    fn told(&mut self, mind: Uuid, told: Told, ctx: &Ctx<Self>) {
        let (under, mut backlog) = match self.minds.remove(&mind) {
            Some(Hers::Writing(mut backlog)) => {
                backlog.push(told, Instant::now());
                self.is_behind(mind, &backlog);
                self.minds.insert(mind, Hers::Writing(backlog));
                return;
            }
            Some(Hers::Idle(under)) => (Some(under), Backlog::default()),
            None => (None, Backlog::default()),
        };
        backlog.push(told, Instant::now());
        self.go_on(mind, under, backlog, ctx);
    }

    fn wrote(&mut self, mind: Uuid, under: Option<Under>, ctx: &Ctx<Self>) {
        let mut backlog = match self.minds.remove(&mind) {
            Some(Hers::Writing(backlog)) => backlog,
            Some(Hers::Idle(_)) | None => Backlog::default(),
        };
        backlog.wrote();
        if under.is_none() {
            say(mind, &Outcome::Panicked); // her chains went with it: what waited begins again at her next whole prompt
        }
        self.go_on(mind, under, backlog, ctx);
    }

    fn is_behind(&self, mind: Uuid, backlog: &Backlog) {
        if let Some(now) = backlog.gauge(Instant::now()) {
            (self.behind)(mind, now);
        }
    }

    /// Write the next of what waits of `mind`, under the seal she has now.
    fn go_on(&mut self, mind: Uuid, mut under: Option<Under>, mut backlog: Backlog, ctx: &Ctx<Self>) {
        while let Some(told) = backlog.next(Instant::now()) {
            let Some(seal) = (self.seals)(mind) else {
                // never written plain, nor under a seal she no longer has: her chains end with the keeper that held them
                under = None;
                backlog.wrote();
                say(mind, &Outcome::Unsealed);
                continue;
            };
            let hers = match under.take() {
                Some(hers) if Arc::ptr_eq(&hers.seal, &seal) => hers,
                Some(_) | None => Under { keeper: Keeper::new(Book::of(&self.class, mind, Arc::clone(&seal))), seal },
            };
            self.is_behind(mind, &backlog);
            self.minds.insert(mind, Hers::Writing(backlog));
            write(mind, hers, told, ctx);
            return;
        }
        self.is_behind(mind, &backlog); // drained
        if let Some(under) = under {
            self.minds.insert(mind, Hers::Idle(under));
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

fn say_backlog(mind: Uuid, now: Gauge) {
    continuum_base::probe!(class = "lived.journal.backlog", persona = %mind, waiting = now.waiting, waiting_id_bytes = now.waiting_id_bytes, oldest = ?now.oldest, writing_id_bytes = now.writing_id_bytes, writing_for = ?now.writing_for, "turns of hers waiting on the one being written");
}

/// Write one thing told of `mind` off every worker, and bring her keeper back.
fn write(mind: Uuid, mut under: Under, told: Told, ctx: &Ctx<Journal>) {
    // the keeper goes in and only comes back whole: one a panic was in the middle of is dropped with it
    let work = move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        keep(mind, &mut under.keeper, &told);
        under
    }));
    ctx.off(work, move |ended| Arrived::Wrote { mind, under: ended.ok() });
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
            Arrived::Wrote { mind, under } => self.wrote(mind, under, ctx),
        }
    }
}

#[cfg(test)]
mod tests;
