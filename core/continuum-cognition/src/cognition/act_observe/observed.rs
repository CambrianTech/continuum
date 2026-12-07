//! What came of each call she made, said on her bus as `mind/observed`: the outcome her hands reported, per verb.
//! `mind/acted` says what she did; this says how it went, so her parts can tell where she is getting better
//! (Curiosity, MIND-PARTS §7) without reading her prompt or a probe.

use super::observation::Observation;

/// The topic each act batch's outcomes are said on (Public: her tools and the desktop may hear it).
pub const MIND_OBSERVED: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("mind/observed");

/// How one call went, as the command itself reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
    /// Accepted and still running: not yet an outcome.
    Running,
    /// No claim either way (the command declared no verdict, or its result did not decode).
    Unknown,
}

impl Outcome {
    fn of(obs: &Observation) -> Self {
        let verdict = obs.output.verdict;
        if verdict.failed() || (verdict == crate::sdk_codegen::ActVerdict::Unprojected && obs.output.result.is_error == Some(true)) {
            Self::Failed
        } else if verdict.succeeded() {
            Self::Succeeded
        } else if verdict.running() {
            Self::Running
        } else {
            Self::Unknown
        }
    }
}

/// One call of hers and how it went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallOutcome {
    pub verb: String,
    pub outcome: Outcome,
}

/// One act batch's outcomes, reported notes left out (they are not calls she made).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observed {
    pub calls: Vec<CallOutcome>,
}

impl Observed {
    pub fn of(acts: &[Observation]) -> Self {
        let calls = acts
            .iter()
            .filter(|obs| !crate::cognition::tool_executor::command_executor::is_reported_sentinel(&obs.call.name))
            .map(|obs| CallOutcome { verb: obs.call.name.clone(), outcome: Outcome::of(obs) })
            .collect();
        Self { calls }
    }
}

/// Say `acts`' outcomes on `persona`'s bus; nothing when the batch made no call.
pub fn say(persona: uuid::Uuid, acts: &[Observation]) {
    let observed = Observed::of(acts);
    if !observed.calls.is_empty() {
        super::say::say(persona, MIND_OBSERVED, observed);
    }
}
