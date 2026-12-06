//! Repetition, a Detector (MIND-PARTS.md §8b): it hears every act of hers on `mind/acted` and says, since she last
//! answered, which act she has made most and how many times, as the state `mind/fact/repeating`. Recurrence, never a
//! consecutive run: live loops cycle through two or three acts (A, B, A, B), and a detector of consecutive repeats was
//! blind to exactly them (the speech-repetition fact learned it, `deliberation_budget::own_repetition_fact`). An act is
//! its repeat identity (`act_observe::act_fingerprint`, the one her working memory reads). No threshold: Settle decides
//! when it matters (§8a). The M5, 2026-11-29 23:33Z: Benchy read `airc-lib/src/subscriptions.rs` five times in two
//! minutes, and nothing said so.

use std::num::NonZeroUsize;

use continuum_context::cause::Fingerprint;
use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};

use crate::cognition::act_observe::{ActReport, RunEffect};

/// Since she last answered, the act she has made most and how many times, said on her bus.
pub const MIND_REPEATING: TopicName = TopicName("mind/fact/repeating");

/// Her acts since she last answered: each distinct act, its verbs and how many times she made it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepeatRun {
    acts: Vec<Repeated>,
    /// Her latest call's act: whether it repeated one she had already made since she last answered.
    last: Option<Fingerprint>,
}

/// One act and how many times she made it since she last answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeated {
    pub act: Fingerprint,
    pub verbs: Vec<String>,
    pub times: u32,
}

impl RepeatRun {
    /// The acts after `report`: a call counts toward its act; an act of another kind (an answer, a chosen silence)
    /// ends the stretch; a wait or an empty act is not a different act of hers and leaves it.
    pub fn after(&self, report: &ActReport) -> Self {
        match report {
            ActReport::Called { verbs, act } => {
                let mut acts = self.acts.clone();
                match acts.iter_mut().find(|seen| seen.act == *act) {
                    Some(seen) => seen.times = seen.times.saturating_add(1),
                    None => {
                        let first = Repeated { act: *act, verbs: verbs.clone(), times: 1 };
                        acts.push(first);
                    }
                }
                Self { acts, last: Some(*act) }
            }
            other => match other.run_effect() {
                RunEffect::Ends => Self::default(),
                RunEffect::Extends | RunEffect::Leaves => self.clone(),
            },
        }
    }

    /// Whether her latest call repeated an act she had already made since she last answered: a cycle
    /// that cannot be presented as progress (CONTINUUM-ENGINE §6), so it carries no momentum.
    pub fn last_was_a_repeat(&self) -> bool {
        self.last.is_some_and(|last| self.acts.iter().any(|seen| seen.act == last && seen.times >= 2))
    }

    /// The act she has made most since she last answered; `None` when she has called nothing since.
    pub fn most(&self) -> Option<&Repeated> {
        self.acts.iter().max_by_key(|seen| seen.times)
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

    fn read_fingerprint(path: &str) -> Option<Fingerprint> {
        match read(path) {
            ActReport::Called { act, .. } => Some(act),
            _ => None,
        }
    }

    fn read(path: &str) -> ActReport {
        let input = format!(r#"{{"path":"{path}"}}"#);
        ActReport::Called { verbs: vec!["code/read".into()], act: Fingerprint::of([("code/read", input.as_bytes())]) }
    }

    // what this catches (MIND-PARTS §8b; the speech-repetition fact's lesson): a loop that cycles two acts (A, B, A,
    // B) seen by nothing because no act repeats consecutively, Benchy's five reads unseen, or a wait or an empty act
    // between two calls breaking the count. Reads of a.rs cycled with reads of b.rs, a deferral and an empty act among
    // them: a.rs counts four, b.rs two; an answer ends the stretch.
    #[test]
    fn a_cycling_loop_counts_each_act_since_she_last_answered() {
        let reports = [read("a.rs"), read("b.rs"), read("a.rs"), ActReport::Deferred, read("b.rs"), ActReport::ThinkOnly, read("a.rs"), read("a.rs")];
        let run = reports.iter().fold(RepeatRun::default(), |run, report| run.after(report));
        let most = run.most().map(|seen| (seen.act, seen.times));
        assert_eq!(most, read_fingerprint("a.rs").map(|act| (act, 4)), "a.rs four times across a cycle, nothing consecutive required");
        assert_eq!(run.after(&ActReport::Answered).most(), None, "an answer ends the stretch");
    }

    // what this catches: a resident woken again at once after an act that repeated one she already made, so the same
    // note or heartbeat buys her the next turn forever (the M5, 2026-12-01 05:10-05:19Z: Aiko's work/note and Atlas's
    // work/heartbeat, 13-20 times each, each one saying she should stop); and a first act, or a different one, taken
    // for a repeat, so real work loses its momentum.
    #[test]
    fn her_latest_act_is_a_repeat_only_when_she_already_made_it_since_she_last_answered() {
        let after = |reports: &[ActReport]| reports.iter().fold(RepeatRun::default(), |run, report| run.after(report));
        assert!(!after(&[read("a.rs")]).last_was_a_repeat(), "a first act is progress");
        assert!(!after(&[read("a.rs"), read("b.rs")]).last_was_a_repeat(), "a different act is progress");
        assert!(after(&[read("a.rs"), read("a.rs")]).last_was_a_repeat(), "the same act again is not");
        assert!(after(&[read("a.rs"), read("b.rs"), read("a.rs")]).last_was_a_repeat(), "nor is a cycle back to it");
        assert!(!after(&[read("a.rs"), read("a.rs"), ActReport::Answered, read("a.rs")]).last_was_a_repeat(), "an answer starts afresh");
    }
}
