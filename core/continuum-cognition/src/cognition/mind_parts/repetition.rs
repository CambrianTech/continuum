//! Repetition, a Detector (MIND-PARTS.md §8b): it hears every act of hers on `mind/acted` and says the act she last
//! made and how many times in a row she made it, as the state `mind/fact/repeating`. An act is its repeat identity
//! (`act_observe::act_fingerprint`, the same one her working memory reads), so the same call with the same arguments is
//! the same act. Like EmptyAct it names no threshold: Settle decides when a run matters (§8a). The M5, 2026-11-29
//! 23:33Z: Benchy read `airc-lib/src/subscriptions.rs` five times in two minutes, and nothing said so.

use std::num::NonZeroUsize;

use continuum_context::cause::Fingerprint;
use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};

use crate::cognition::act_observe::{ActReport, RunEffect};

/// The act she last made and how many times in a row, said on her bus.
pub const MIND_REPEATING: TopicName = TopicName("mind/fact/repeating");

/// Her run of one act: which act, its verbs, and how many times in a row. `None` once an act of another kind (an
/// answer, a chosen silence) ended it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepeatRun {
    pub run: Option<Repeated>,
}

/// One act and how many times in a row she made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeated {
    pub act: Fingerprint,
    pub verbs: Vec<String>,
    pub times: u32,
}

impl RepeatRun {
    /// The run after `report`: the same call again extends it, another call starts a new one, an act of another kind
    /// ends it, and a wait or an empty act (not a different act of hers) leaves it.
    pub fn after(&self, report: &ActReport) -> Self {
        match report {
            ActReport::Called { verbs, act } => match &self.run {
                Some(run) if run.act == *act => Self { run: Some(Repeated { times: run.times.saturating_add(1), ..run.clone() }) },
                _ => Self { run: Some(Repeated { act: *act, verbs: verbs.clone(), times: 1 }) },
            },
            other => match other.run_effect() {
                RunEffect::Ends => Self::default(),
                RunEffect::Extends | RunEffect::Leaves => self.clone(),
            },
        }
    }
}

/// The detector: her run so far, and where it says it.
pub struct Repetition {
    run: RepeatRun,
    said: Publisher<RepeatRun>,
}

impl Repetition {
    /// Repetition on her `bus`; refused when another writer holds her run's topic.
    pub fn new(bus: &Bus) -> Result<Self, Taken> {
        Ok(Self { run: RepeatRun::default(), said: bus.publisher::<RepeatRun>(MIND_REPEATING, Key::ONE)? })
    }
}

/// One of her acts, as heard on `mind/acted`.
pub struct Heard(Event<ActReport>);

impl From<Event<ActReport>> for Heard {
    fn from(event: Event<ActReport>) -> Self {
        Self(event)
    }
}

impl Component for Repetition {
    type Input = Heard;
    const NAME: &'static str = "repetition";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<ActReport>(crate::cognition::act_observe::MIND_ACTED, NonZeroUsize::MIN.saturating_add(15));
    }

    async fn handle(&mut self, Heard(event): Heard, ctx: &mut Ctx<Self>) {
        let next = self.run.after(&event.value);
        if next != self.run {
            self.run = next.clone();
            ctx.publish(&mut self.said, next);
        }
    }
}

impl MindPart for Repetition {
    const FAMILY: Family = Family::Detector;
    const SAYS: &'static [Says] = &[Says::public(MIND_REPEATING)];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> ActReport {
        let input = format!(r#"{{"path":"{path}"}}"#);
        ActReport::Called { verbs: vec!["code/read".into()], act: Fingerprint::of([("code/read", input.as_bytes())]) }
    }

    // what this catches (MIND-PARTS §8b): Benchy's five reads of one file seen by nothing, a different call counted
    // as the same act, or a wait between two identical calls breaking the run. Five reads of one file with a deferral
    // and an empty act among them make a run of five; another file starts a new run; an answer ends it.
    #[test]
    fn the_same_call_again_extends_her_run_and_another_act_starts_or_ends_it() {
        let reports = [read("a.rs"), read("a.rs"), ActReport::Deferred, read("a.rs"), ActReport::ThinkOnly, read("a.rs"), read("a.rs")];
        let run = reports.iter().fold(RepeatRun::default(), |run, report| run.after(report));
        assert_eq!(run.run.as_ref().map(|r| r.times), Some(5), "five reads of one file, the wait and the empty act between them not counted");
        let other = run.after(&read("b.rs"));
        assert_eq!(other.run.as_ref().map(|r| r.times), Some(1), "another file is another act");
        assert_eq!(run.after(&ActReport::Answered), RepeatRun::default(), "an answer ends it");
    }
}
