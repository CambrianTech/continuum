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
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_capture::capture_writer::Delivery;
use continuum_capture::decision_frames::{DecisionFrames, PackedFrames, WINDOW};
use continuum_sage::decide::capture::Sink;
use continuum_sage::decide::packed::{put_u64, Bytes, Packed, Unpackable};
use uuid::Uuid;

use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::decide::{Baseline, Decided, Decider, DecisionId, Fraction, Gate, Measured, UseCase, Window};
use continuum_sage::mind::{Family, MindPart, Says};

use super::{EmptyRun, RepeatRun};
use crate::cognition::act_observe::{ActReport, RunEffect};

/// What Settle chose for her next step, said on her bus.
pub const MIND_SETTLE_ACT: TopicName = TopicName("mind/settle/act");

/// What Settle sees when she has just acted: her runs, as her detectors count them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SettleSituation {
    /// Her acts in a row that said and did nothing.
    pub empty_acts: u32,
    /// How many times she has made the act she repeats most since she last answered.
    pub repeats: u32,
    /// Nothing reached her for longer than her longest recent gap between acts: the quiet tick (Joel: "you can
    /// easily add a clock or tick if no other stimuli exists").
    pub quiet: bool,
}

/// Her next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SettleAction {
    /// Act again (today's loop).
    Act,
    /// Rest until something new reaches her.
    Rest,
    /// Say to the room she is in that she is stuck.
    SayStuck,
}

/// Whether the act after a decision landed: a call or an answer of hers, against an empty act.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

    /// Today's choice first, so `Baseline` is today's loop: after an act she acts again, and on a quiet tick she waits.
    /// Every action is open to a learned policy.
    fn envelope(situation: &SettleSituation, admissible: &mut Vec<SettleAction>) -> Gate<SettleAction> {
        match situation.quiet {
            false => admissible.extend([SettleAction::Act, SettleAction::Rest, SettleAction::SayStuck]),
            true => admissible.extend([SettleAction::Rest, SettleAction::Act, SettleAction::SayStuck]),
        }
        Gate::Choose
    }

    fn retain(slot: &mut SettleSituation, from: &SettleSituation) {
        *slot = *from;
    }

    fn empty() -> SettleSituation {
        SettleSituation::default()
    }
}

/// Her Settle decisions as a fixed layout (decide::packed): three counts and a flag in, one flag out, so a captured
/// decision is the shared issue fields plus 24 bytes and its outcome 8, nothing walked or named per record.
impl Packed for Settle {
    const VERSION: u16 = 1;
    /// empty acts, repeats, quiet (8 bytes each)
    const SITUATION: usize = 3 * 8;
    /// landed
    const OUTCOME: usize = 8;
    const POLICIES: &'static [&'static str] = &["baseline"];
    const CONDITIONS: &'static [&'static str] = &[];

    fn pack_situation(s: &SettleSituation, out: &mut Vec<u8>) -> Result<(), Unpackable> {
        put_u64(out, u64::from(s.empty_acts));
        put_u64(out, u64::from(s.repeats));
        put_u64(out, u64::from(s.quiet));
        Ok(())
    }

    fn pack_action(action: SettleAction) -> (u8, u64) {
        match action {
            SettleAction::Act => (0, 0),
            SettleAction::Rest => (1, 0),
            SettleAction::SayStuck => (2, 0),
        }
    }

    fn pack_outcome(o: &SettleOutcome, out: &mut Vec<u8>) -> Result<(), Unpackable> {
        put_u64(out, u64::from(o.landed));
        Ok(())
    }

    fn unpack_situation(b: &mut Bytes<'_>) -> Result<SettleSituation, Unpackable> {
        Ok(SettleSituation { empty_acts: count(b.u64()?)?, repeats: count(b.u64()?)?, quiet: flag(b.u64()?)? })
    }

    fn unpack_action(tag: u8, _payload: u64) -> Result<SettleAction, Unpackable> {
        match tag {
            0 => Ok(SettleAction::Act),
            1 => Ok(SettleAction::Rest),
            2 => Ok(SettleAction::SayStuck),
            _ => Err(Unpackable::Malformed),
        }
    }

    fn unpack_outcome(b: &mut Bytes<'_>) -> Result<SettleOutcome, Unpackable> {
        Ok(SettleOutcome { landed: flag(b.u64()?)? })
    }
}

/// A packed count: past `u32` is a malformed record.
fn count(v: u64) -> Result<u32, Unpackable> {
    u32::try_from(v).map_err(|_| Unpackable::Malformed)
}

/// A packed flag: 0 or 1, anything else a malformed record.
fn flag(v: u64) -> Result<bool, Unpackable> {
    match v {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Unpackable::Malformed),
    }
}

/// The namespace her Settle logs' owners are derived in ("settle-decisions"), fixed so her log is found across restarts.
const SETTLE_LOGS: Uuid = Uuid::from_u128(0x7365_7474_6c65_2d64_6563_6973_696f_6e73);

/// Her Settle log's owner: derived from her id, so her decisions are her own log and a replay of one mind's run (Atlas's
/// 19 turns) reads that mind's log.
pub fn settle_owner(persona: Uuid) -> Uuid {
    Uuid::new_v5(&SETTLE_LOGS, persona.as_bytes())
}

/// Her Settle decisions' sink on this node: packed frames handed to the node's capture writer, so an act never waits on
/// the disk. Her decisions and their outcomes are the corpus a learned policy is replayed on before it may act (§8b).
pub fn settle_log(persona: Uuid) -> Sink<Settle> {
    Arc::new(PackedFrames(DecisionFrames::new(Delivery::Node, settle_owner(persona), WINDOW)))
}

/// The part: her runs, her pace, the open decision, and where it says its choice.
pub struct SettlePart {
    empty: EmptyRun,
    repeating: RepeatRun,
    /// Her recent gaps between acts, in seconds: the quiet tick fires past the longest of them.
    gaps: Window,
    last_act: Option<Instant>,
    decider: Decider<Settle>,
    open: Option<DecisionId>,
    said: Publisher<SettleAction>,
}

impl SettlePart {
    /// Settle on her `bus` with the baseline policy, every decision and outcome captured to `log` (her `settle_log`);
    /// refused when another writer holds its topic.
    pub fn new(bus: &Bus, log: &Sink<Settle>) -> Result<Self, Taken> {
        // the decisions it keeps for its policy to learn from, and the gaps it measures her pace on
        let memory = NonZeroUsize::MIN.saturating_add(63);
        let pace = NonZeroUsize::MIN.saturating_add(31);
        Ok(Self {
            empty: EmptyRun::default(),
            repeating: RepeatRun::default(),
            gaps: Window::new(pace),
            last_act: None,
            decider: Decider::new(Box::new(Baseline), memory).capturing(log),
            open: None,
            said: bus.publisher::<SettleAction>(MIND_SETTLE_ACT, Key::ONE)?,
        })
    }

    /// The situation her runs make now.
    fn situation(&self, quiet: bool) -> SettleSituation {
        // no call since she last answered is no repeat: a count of zero, not an unknown
        let repeats = match self.repeating.most() {
            Some(most) => most.times,
            None => 0,
        };
        SettleSituation { empty_acts: self.empty.acts, repeats, quiet }
    }

    /// Decide on `situation` and say the choice; the decision stays open until her next act closes it.
    fn decide(&mut self, situation: &SettleSituation, read: &[continuum_flow::dataflow::InputRevision], ctx: &mut Ctx<Self>) {
        match self.decider.decide(situation, read) {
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

    /// An act of hers just landed: measure the gap since the last, and arm the quiet tick past her longest recent gap
    /// (replacing the last one). Before she has a gap to measure there is no tick.
    fn paced(&mut self, now: Instant, ctx: &mut Ctx<Self>) {
        if let Some(last) = self.last_act.replace(now) {
            self.gaps.observe(now.duration_since(last).as_secs_f64());
        }
        // the longest gap in her recent window: the whole distribution (fraction one), never a fraction tuned by hand
        let longest = Fraction::of(1.0).map(|whole| self.gaps.quantile(whole));
        if let Some(Measured::Value(secs)) = longest {
            ctx.after(Key::ONE, Duration::from_secs_f64(secs), Settling::Quiet);
        }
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

/// What wakes Settle: one of her acts as heard on `mind/acted`, or the quiet tick when nothing reached her for longer
/// than her longest recent gap.
pub enum Settling {
    Heard(Event<ActReport>),
    Quiet,
}

impl From<Event<ActReport>> for Settling {
    fn from(event: Event<ActReport>) -> Self {
        Self::Heard(event)
    }
}

impl Component for SettlePart {
    type Input = Settling;
    const NAME: &'static str = "settle";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<ActReport>(crate::cognition::act_observe::MIND_ACTED, NonZeroUsize::MIN.saturating_add(15));
    }

    async fn handle(&mut self, input: Settling, ctx: &mut Ctx<Self>) {
        match input {
            Settling::Heard(event) => {
                let report = event.value.as_ref();
                let Some(outcome) = outcome_of(report) else { return };
                if let Some(open) = self.open.take() {
                    self.decider.outcome(open, outcome);
                }
                self.empty = self.empty.after(report);
                self.repeating = self.repeating.after(report);
                self.paced(Instant::now(), ctx);
                let situation = self.situation(false);
                self.decide(&situation, &[event.revision], ctx);
            }
            // nothing reached her: decide on the quiet; the open decision, if any, waits for her next act
            Settling::Quiet if self.open.is_none() => {
                let situation = self.situation(true);
                self.decide(&situation, &[], ctx);
            }
            Settling::Quiet => {}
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
    // today's choice: act again after an act, wait on a quiet tick), a wait that closes a decision as if she acted, or an outcome
    // read the wrong way round. Baseline acts again on any situation; an empty act is a decision that did not land,
    // a call one that did; a deferral is no outcome.
    #[test]
    fn baseline_is_todays_loop_and_her_next_act_is_the_outcome() {
        let mut decider = Decider::<Settle>::new(Box::new(Baseline), NonZeroUsize::MIN.saturating_add(7));
        for situation in [SettleSituation::default(), SettleSituation { empty_acts: 18, repeats: 5, quiet: false }] {
            assert!(matches!(decider.decide(&situation, &[]), Decided::Act(_, SettleAction::Act)), "{situation:?}: today's loop acts again");
        }
        let quiet = SettleSituation { empty_acts: 0, repeats: 0, quiet: true };
        assert!(matches!(decider.decide(&quiet, &[]), Decided::Act(_, SettleAction::Rest)), "on a quiet tick today she waits");
        assert_eq!(outcome_of(&ActReport::ThinkOnly), Some(SettleOutcome { landed: false }));
        assert_eq!(outcome_of(&ActReport::Cut(CutIn::Answer)), Some(SettleOutcome { landed: true }));
        assert_eq!(outcome_of(&ActReport::Answered), Some(SettleOutcome { landed: true }));
        assert_eq!(outcome_of(&ActReport::Deferred), None, "a wait is not her act: no outcome");
    }

    // what this catches (MIND-PARTS §9, the Settle replay corpus): a Settle decision that is not captured, or that reads
    // back as another decision. Two decisions in her own log, the first closed by a landed act and the second still
    // open, read back as written; another mind's log is another owner.
    #[test]
    fn her_settle_decisions_are_captured_to_her_own_log_and_read_back_as_written() {
        use continuum_capture::capture::fixture_class;
        use continuum_capture::decision_frames::read_packed;
        use continuum_sage::decide::capture::{at_cutoff, Standing};

        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: a temp dir
        let class = fixture_class(dir.path());
        let (her, other) = (Uuid::from_u128(0xa71a5), Uuid::from_u128(0xa1c0));
        assert_ne!(settle_owner(her), settle_owner(other), "each mind's decisions are her own log");
        let frames = Arc::new(PackedFrames(DecisionFrames::new(Delivery::inline(fixture_class(dir.path())), settle_owner(her), WINDOW)));
        let sink: Sink<Settle> = Arc::clone(&frames) as Sink<Settle>;
        let mut decider = Decider::<Settle>::new(Box::new(Baseline), NonZeroUsize::MIN.saturating_add(7)).capturing(&sink);

        let stuck = SettleSituation { empty_acts: 3, repeats: 2, quiet: false };
        let quiet = SettleSituation { empty_acts: 0, repeats: 0, quiet: true };
        let Decided::Act(first, SettleAction::Act) = decider.decide(&stuck, &[]) else { panic!("after an act, today's loop acts again") };
        assert!(decider.outcome(first, SettleOutcome { landed: true }).is_some());
        let Decided::Act(_, SettleAction::Rest) = decider.decide(&quiet, &[]) else { panic!("on a quiet tick, today she waits") };
        frames.0.seal(Instant::now());

        let recording = read_packed::<Settle>(&class, settle_owner(her)).expect("test: her log reads back"); // expect: written above
        let [session] = recording.sessions.as_slice() else { panic!("one session") };
        let [window] = session.windows.as_slice() else { panic!("one window") };
        assert!(window.replayable());
        let standings = at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff());
        assert!(
            matches!(standings.as_slice(), [(_, Standing::Terminal(a, landed)), (_, Standing::Pending(b))]
                if a.situation == stuck && **landed == SettleOutcome { landed: true } && b.situation == quiet && a.policy.name == "baseline"),
            "{standings:?}"
        );
    }
}
