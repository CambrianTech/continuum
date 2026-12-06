//! The parts of a mind that hear her own acts (MIND-PARTS.md §3, §8b): Detectors that turn what she did into facts
//! her other parts hear. Each is a `MindPart` on her bus, started by her `Mind` owner with her senses.

mod empty_act;
pub use empty_act::{EmptyAct, EmptyRun, MIND_EMPTY_RUN};

mod repetition;
pub use repetition::{RepeatRun, Repeated, Repetition, MIND_REPEATING};

mod curiosity;
pub use curiosity::{in_her_words, AreaProgress, Curiosity, Curious, Tally, MIND_CURIOUS};

/// What her detectors said last, read once from her bus where her prompt's facts are gathered, so the facts that
/// render them stay pure over this snapshot (PERCEPTION-FACTS.md: replayable, no I/O in a fact).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HerRuns {
    /// `None` until EmptyAct has said anything (no act of hers heard since she started).
    pub empty: Option<EmptyRun>,
    /// `None` until Repetition has said anything.
    pub repeating: Option<std::sync::Arc<RepeatRun>>,
    /// `None` until Curiosity has said anything (no call of hers observed since she started).
    pub curious: Option<std::sync::Arc<Curious>>,
}

impl HerRuns {
    /// Her detectors' newest state; `None` when no owner of her runs here (an eval mind, a replay).
    pub fn read(persona: uuid::Uuid) -> Option<Self> {
        let bus = continuum_sage::mind::bus_of(continuum_flow::dataflow::OwnerId(persona))?;
        let key = continuum_sage::component::Key::ONE;
        let empty = bus.reader::<EmptyRun>(MIND_EMPTY_RUN, key).latest().map(|said| *said.value);
        let repeating = bus.reader::<RepeatRun>(MIND_REPEATING, key).latest().map(|said| said.value);
        let curious = bus.reader::<Curious>(MIND_CURIOUS, key).latest().map(|said| said.value);
        Some(Self { empty, repeating, curious })
    }
}

mod hands;
/// Her hands' call history, kept across restarts with the node's learned state (MIND-PARTS §8d slice 1).
pub mod call_history;
pub use hands::{link as link_hands, of as hands_of, CommandCall, HandsLink, Linked as LinkedHands, MIND_TASK};

mod settle;
pub use settle::{settle_log, settle_owner, Settle, SettleAction, SettleOutcome, SettlePart, SettleSituation, MIND_SETTLE_ACT};
