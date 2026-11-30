//! EmptyAct, a Detector (MIND-PARTS.md §8b): it hears every act of hers on `mind/acted` and says how many acts in a
//! row have said and done nothing she chose, as the state `mind/fact/empty_acts`. It names no threshold: whether a run
//! matters is Settle's policy (§8a), so a run of empty acts is a fact she and her parts perceive, never a loop the
//! substrate hides (the M5, 2026-11-29 18:25Z: 18 of Atlas's 19 turns stopped empty and nothing saw it).

use std::num::NonZeroUsize;

use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};

use crate::cognition::act_observe::{ActReport, RunEffect};

/// Her current run of empty acts, said on her bus.
pub const MIND_EMPTY_RUN: TopicName = TopicName("mind/fact/empty_acts");

/// How many of her acts in a row have said and done nothing she chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmptyRun {
    pub acts: u32,
}

impl EmptyRun {
    /// The run after `report`: an empty act extends it, an act of hers ends it, and a wait (a deferral, a withheld
    /// act, a refusal, a failed model call) leaves it as it was, so waiting on a seat never counts (Codex on §8b).
    pub fn after(self, report: &ActReport) -> Self {
        match report.run_effect() {
            RunEffect::Extends => Self { acts: self.acts.saturating_add(1) },
            RunEffect::Ends => Self::default(),
            RunEffect::Leaves => self,
        }
    }
}

/// The detector: her run so far, and where it says it.
pub struct EmptyAct {
    run: EmptyRun,
    said: Publisher<EmptyRun>,
}

impl EmptyAct {
    /// EmptyAct on her `bus`; refused when another writer holds her run's topic.
    pub fn new(bus: &Bus) -> Result<Self, Taken> {
        Ok(Self { run: EmptyRun::default(), said: bus.publisher::<EmptyRun>(MIND_EMPTY_RUN, Key::ONE)? })
    }
}

/// One of her acts, as heard on `mind/acted`.
pub struct Heard(Event<ActReport>);

impl From<Event<ActReport>> for Heard {
    fn from(event: Event<ActReport>) -> Self {
        Self(event)
    }
}

impl Component for EmptyAct {
    type Input = Heard;
    const NAME: &'static str = "empty-act";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        // the acts it has not taken yet; one act at a time arrives from her one deliberation
        wiring.hear::<ActReport>(crate::cognition::act_observe::MIND_ACTED, NonZeroUsize::MIN.saturating_add(15));
    }

    async fn handle(&mut self, Heard(event): Heard, ctx: &mut Ctx<Self>) {
        let next = self.run.after(&event.value);
        if next != self.run {
            self.run = next;
            ctx.publish(&mut self.said, next);
        }
    }
}

impl MindPart for EmptyAct {
    const FAMILY: Family = Family::Detector;
    const SAYS: &'static [Says] = &[Says::public(MIND_EMPTY_RUN)];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::act_observe::CutIn;

    // what this catches (MIND-PARTS §8b; Codex on it): a run of empty acts that nothing counts (Atlas's 18 of 19), a
    // wait that counts as one, or an act of hers that fails to end the run. Atlas's shape: empty acts extend the run,
    // a deferral and a failed model call in the middle leave it, a call she made ends it.
    #[test]
    fn empty_acts_extend_her_run_waits_leave_it_and_her_act_ends_it() {
        let run = [ActReport::ThinkOnly, ActReport::Cut(CutIn::Thought), ActReport::Deferred, ActReport::InferenceFailed, ActReport::Nameless]
            .iter()
            .fold(EmptyRun::default(), |run, report| run.after(report));
        assert_eq!(run, EmptyRun { acts: 3 }, "three empty acts; the deferral and the failed call are not hers");
        assert_eq!(run.after(&ActReport::Withheld), run, "a withheld act leaves it");
        assert_eq!(run.after(&ActReport::CapacityRefused), run, "a capacity refusal leaves it");
        let called = ActReport::Called { verbs: vec!["code/read".into()], act: continuum_context::cause::Fingerprint::of([("code/read", br#"{"path":"a.rs"}"#.as_slice())]) };
        assert_eq!(run.after(&called), EmptyRun::default(), "a call she made ends it");
        assert_eq!(run.after(&ActReport::Answered), EmptyRun::default(), "an answer ends it");
        assert_eq!(run.after(&ActReport::Cut(CutIn::Answer)), EmptyRun::default(), "a cut inside her answer was saying something");
    }
}
