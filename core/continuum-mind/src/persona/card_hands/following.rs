//! A turn's hands follow what she holds (card 982806d3).
//!
//! A turn used to be bound to her held card once, when it began. Kimi's resumed turn on the 5090
//! (2026-12-28) began after her lease on 4ab3fddf had lapsed, so it was bound to nothing; the renewal
//! took the claim again 39 s later (`persona.claim.recovered`), no second wake came, and every relative
//! path of that turn resolved in her home tree while she believed she stood in the card's checkout. A
//! turn that begins holding nothing and claims a card has the same hole.
//!
//! So her holds are read again before a step whenever a write of this node was read back since they were
//! last read ([`HoldsWatch`]), through the SAME binding a turn's start uses ([`bind_held_card`]). What a
//! step is given it keeps: a tool already running never changes hands, and the hands the turn stood in
//! before stay admitted until the turn ends, so nothing closes them under it. Holds that cannot be read
//! move nothing: the turn keeps its hands and reads again at its next step.

use std::sync::Arc;

use uuid::Uuid;

use super::{bind_held_card, stand_in, Bound, CardHands, CardSync, HeldCardTurn};
use crate::cognition::act_observe::TurnHands;
use crate::cognition::workspace_cycle::WorkspaceCycle;
use crate::identity::hands_context::HandsContext;
use crate::persona::held_work::AircWorkReader;
use crate::persona::training_producer::CapturedCredit;
use crate::persona::work_board::holds_watch::HoldsWatch;

/// Whether her holds were read by the last read that tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    Read,
    /// The board did not answer: read again at the next step, whether or not a write landed.
    Unread,
}

/// The hands of one turn, step by step.
pub struct FollowingHands<'t> {
    cycle: &'t WorkspaceCycle,
    peer: Uuid,
    citizen: Option<Arc<dyn AircWorkReader>>,
    since: HoldsWatch,
    holds: Holds,
    turn: HeldCardTurn,
    /// Card claims' hands this turn stood in before her holds moved, still admitted.
    left: Vec<CardHands>,
}

impl<'t> FollowingHands<'t> {
    /// Bind the turn as it begins. `since` is her place in the node's board writes, taken before this read.
    pub async fn begin(cycle: &'t WorkspaceCycle, peer: Uuid, citizen: Option<Arc<dyn AircWorkReader>>, since: HoldsWatch) -> Self {
        let (turn, holds) = match bind_held_card(cycle, peer, citizen.as_deref()).await {
            Bound::Turn(turn) => (turn, Holds::Read),
            Bound::Unread => {
                continuum_base::probe!(class = "persona.work.holds_unread", peer = %peer, at = "turn_start", "her holds could not be read as the turn began: it acts at home and reads them again at each step until the board answers");
                (HeldCardTurn::unheld(), Holds::Unread)
            }
        };
        stand_in(cycle, peer, &turn);
        Self { cycle, peer, citizen, since, holds, turn, left: Vec::new() }
    }

    /// The card the turn began on, for its credit.
    pub(crate) fn credit(&self) -> Option<&CapturedCredit> {
        self.turn.credit.as_ref()
    }

    /// The hands the turn stands in now.
    pub fn turn_hands(&self) -> Option<HandsContext> {
        self.turn.turn_hands()
    }

    /// The turn ended: every card it stood in is carried.
    pub(crate) fn into_sync(mut self, acts: usize) -> CardSync {
        self.left.extend(self.turn.hands);
        CardSync { hands: self.left, acts }
    }

    /// Her holds were read as `now`: stand there when it is not where the turn already stands.
    fn stand(&mut self, now: HeldCardTurn) {
        let (from, to) = (self.turn.turn_hands(), now.turn_hands());
        if from == to && self.turn.hands.is_some() == now.hands.is_some() {
            return; // the same claim's hands: the turn keeps the admission it holds, `now`'s own ends here
        }
        continuum_base::probe!(
            class = "persona.work.hands_followed",
            peer = %self.peer,
            from = ?from.map(|context| context.id()),
            to = ?to.map(|context| context.id()),
            bound = now.hands.is_some(),
            "what she holds moved during her turn: its next step acts in the hands of the claim she holds now"
        );
        self.left.extend(std::mem::replace(&mut self.turn, now).hands);
        stand_in(self.cycle, self.peer, &self.turn);
    }
}

#[async_trait::async_trait]
impl TurnHands for FollowingHands<'_> {
    async fn for_step(&mut self) -> Option<HandsContext> {
        // Where the node's writes stand is taken before the read: one that lands during it is read at the next step.
        let landed = self.since.unread();
        if landed.is_some() || self.holds == Holds::Unread {
            match bind_held_card(self.cycle, self.peer, self.citizen.as_deref()).await {
                Bound::Turn(now) => {
                    if let Some(through) = landed {
                        self.since.read(through);
                    }
                    self.holds = Holds::Read;
                    self.stand(now);
                }
                Bound::Unread => {
                    self.holds = Holds::Unread;
                    continuum_base::probe!(class = "persona.work.holds_unread", peer = %self.peer, at = "step", "her holds could not be read after a board write: the turn keeps its hands and reads again at its next step");
                }
            }
        }
        self.turn.turn_hands()
    }
}
