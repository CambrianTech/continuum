//! Settle (MIND-PARTS.md §8, §8a, §8b): the part that decides her next step from what her other parts say. A SAGE
//! decide use case: its situation is her runs (empty acts, the act she repeats most since she last answered), its
//! actions are act again, rest, or say she is stuck, and its outcome is whether her next act landed. Its first policy is
//! `Baseline`, which takes the first admissible action, and the envelope lists today's choice (act again) first, so it
//! reproduces today's loop exactly.
//!
//! SHADOW MODE: it hears every act on `mind/acted`, closes the decision before it with that act's outcome, decides on
//! the new situation and says its choice on `mind/settle/act`. Nothing acts on that choice yet: the settle loop runs as
//! it does, and the decisions and their outcomes are the corpus a learned policy is replayed on before it may act
//! (Codex on §8b: a trace proves parity; a changed policy is proven in a live window).

use std::num::NonZeroUsize;

use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::decide::{Baseline, Decided, Decider, DecisionId, Gate, UseCase};
use continuum_sage::mind::{Family, MindPart, Says};

use super::{EmptyRun, RepeatRun};
use crate::cognition::act_observe::{ActReport, RunEffect};

/// What Settle chose for her next step, said on her bus.
pub const MIND_SETTLE_ACT: TopicName = TopicName("mind/settle/act");

/// What Settle sees when she has just acted: her runs, as her detectors count them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettleSituation {
    /// Her acts in a row that said and did nothing.
    pub empty_acts: u32,
    /// How many times she has made the act she repeats most since she last answered.
    pub repeats: u32,
}

/// Her next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleAction {
    /// Act again (today's loop).
    Act,
    /// Rest until something new reaches her.
    Rest,
    /// Say to the room she is in that she is stuck.
    SayStuck,
}

/// Whether the act after a decision landed: a call or an answer of hers, against an empty act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleOutcome {
    pub landed: bool,
}

/// The use case.
pub struct Settle;

impl UseCase for Settle {
    type Situation = SettleSituation;
    type Action = SettleAction;
    type Outcome = SettleOutcome;
    const NAME: &'static str = "settle";

    /// Today's choice first, so `Baseline` is today's loop; every action is open to a learned policy.
    fn envelope(_: &SettleSituation, admissible: &mut Vec<SettleAction>) -> Gate<SettleAction> {
        admissible.extend([SettleAction::Act, SettleAction::Rest, SettleAction::SayStuck]);
        Gate::Choose
    }

    fn retain(slot: &mut SettleSituation, from: &SettleSituation) {
        *slot = *from;
    }

    fn empty() -> SettleSituation {
        SettleSituation::default()
    }
}

/// The part: her runs, the open decision, and where it says its choice.
pub struct SettlePart {
    empty: EmptyRun,
    repeating: RepeatRun,
    decider: Decider<Settle>,
    open: Option<DecisionId>,
    said: Publisher<SettleAction>,
}

impl SettlePart {
    /// Settle on her `bus` with the baseline policy; refused when another writer holds its topic.
    pub fn new(bus: &Bus) -> Result<Self, Taken> {
        // the decisions it keeps for its policy to learn from: one per act of hers since the oldest still open
        let memory = NonZeroUsize::MIN.saturating_add(63);
        Ok(Self {
            empty: EmptyRun::default(),
            repeating: RepeatRun::default(),
            decider: Decider::new(Box::new(Baseline), memory),
            open: None,
            said: bus.publisher::<SettleAction>(MIND_SETTLE_ACT, Key::ONE)?,
        })
    }

    /// The situation her runs make now.
    fn situation(&self) -> SettleSituation {
        // no call since she last answered is no repeat: a count of zero, not an unknown
        let repeats = match self.repeating.most() {
            Some(most) => most.times,
            None => 0,
        };
        SettleSituation { empty_acts: self.empty.acts, repeats }
    }
}

/// The outcome `report` is for the decision before it; `None` for a wait, which is not an act of hers.
fn outcome_of(report: &ActReport) -> Option<SettleOutcome> {
    match report.run_effect() {
        RunEffect::Ends => Some(SettleOutcome { landed: true }),
        RunEffect::Extends => Some(SettleOutcome { landed: false }),
        RunEffect::Leaves => None,
    }
}

/// One of her acts, as heard on `mind/acted`.
pub struct Heard(Event<ActReport>);

impl From<Event<ActReport>> for Heard {
    fn from(event: Event<ActReport>) -> Self {
        Self(event)
    }
}

impl Component for SettlePart {
    type Input = Heard;
    const NAME: &'static str = "settle";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<ActReport>(crate::cognition::act_observe::MIND_ACTED, NonZeroUsize::MIN.saturating_add(15));
    }

    async fn handle(&mut self, Heard(event): Heard, ctx: &mut Ctx<Self>) {
        let report = event.value.as_ref();
        let Some(outcome) = outcome_of(report) else { return };
        if let Some(open) = self.open.take() {
            self.decider.outcome(open, outcome);
        }
        self.empty = self.empty.after(report);
        self.repeating = self.repeating.after(report);
        match self.decider.decide(&self.situation(), &[event.revision]) {
            Decided::Act(id, action) => {
                self.open = Some(id);
                ctx.publish(&mut self.said, action);
            }
            // its envelope never defers
            Decided::Defer(..) => {}
            // one decision is open at a time, closed by her next act: a full ring is a defect, said
            Decided::Full { open } => continuum_base::probe!(class = "mind.settle.full", open = ?open, "every Settle record holds an open decision: her acts are not closing them"),
        }
    }
}

impl MindPart for SettlePart {
    const FAMILY: Family = Family::Settle;
    const SAYS: &'static [Says] = &[Says::public(MIND_SETTLE_ACT)];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::act_observe::CutIn;

    // what this catches (MIND-PARTS §8a, Codex on §8b): a shadow Settle that changes behaviour (its baseline must be
    // today's choice, act again, whatever the runs), a wait that closes a decision as if she acted, or an outcome
    // read the wrong way round. Baseline acts again on any situation; an empty act is a decision that did not land,
    // a call one that did; a deferral is no outcome.
    #[test]
    fn baseline_is_todays_loop_and_her_next_act_is_the_outcome() {
        let mut decider = Decider::<Settle>::new(Box::new(Baseline), NonZeroUsize::MIN.saturating_add(7));
        for situation in [SettleSituation::default(), SettleSituation { empty_acts: 18, repeats: 5 }] {
            assert!(matches!(decider.decide(&situation, &[]), Decided::Act(_, SettleAction::Act)), "{situation:?}: today's loop acts again");
        }
        assert_eq!(outcome_of(&ActReport::ThinkOnly), Some(SettleOutcome { landed: false }));
        assert_eq!(outcome_of(&ActReport::Cut(CutIn::Answer)), Some(SettleOutcome { landed: true }));
        assert_eq!(outcome_of(&ActReport::Answered), Some(SettleOutcome { landed: true }));
        assert_eq!(outcome_of(&ActReport::Deferred), None, "a wait is not her act: no outcome");
    }
}
