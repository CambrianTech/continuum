//! The residents hosted on this Core, as its intake holds them (THE-LANE-ON-SAGE, "A resident is always on the
//! horizon"): each a lane candidate at all times, between her turns too. Her mind says her need into the node's
//! registry (`inference::resident_need`); one coalesced `Submission::NeedsChanged` wakes the intake, which folds the
//! latest of each here. A resident is preparing (her mind composes her next turn) or executable (her turn is
//! admitted, named by its answer's number: a stable identity across the turn list's removals). A preparing resident
//! ages from when she became eligible and cannot win a step; her turn, once admitted, inherits that age, so the lane
//! measures her wait from eligibility, composing included (Codex, 14:27Z). The horizon (every hosted resident with
//! her slack) is said on the node at each change, for the readiness parts.

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::{node, Bus, Key, Source, Urgency};
use continuum_sage::decide::{Measured, Slack};
use continuum_sage::readiness::{Horizon, Served, Upcoming, HORIZON};
use parking_lot::Mutex;

use super::emit::AnswerSeq;
use crate::inference::resident_need::{Changed, HostEpoch, Hosting, NeedRevision, Registration, Residents as Registry, Wake};

/// Where a resident is between eligibility and her step.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// Her mind composes her next turn: she ages, and cannot win a step.
    Preparing,
    /// Her turns admitted, in her queue's order: the first is the one she steps; each is hers until it ends.
    Executable(VecDeque<AnswerSeq>),
}

struct Entry {
    need: Urgency,
    revision: NeedRevision,
    /// Which hosting of hers this entry is: a rehost is a new entry, never a need change of the old one.
    epoch: HostEpoch,
    /// When she last became eligible: hosted, or her previous turn ended.
    eligible_since: Instant,
    stage: Stage,
}

/// What admission takes from a resident's entry for her turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Eligible {
    /// Her turn's age starts here, not at its submission.
    pub(super) since: Instant,
    /// Her folded need: the lane reads it, never the request's own guess.
    pub(super) need: Urgency,
}

/// This engine incarnation's residents: registered for the node's need changes while it lives.
pub(super) struct Hosted {
    entries: HashMap<PersonaId, Entry>,
    registry: &'static Registry,
    horizon: &'static HorizonSayer,
    _registration: Registration<'static>,
}

impl Hosted {
    /// Register this incarnation's `wake` and take every resident's latest need, atomically.
    pub(super) fn register(registry: &'static Registry, horizon: &'static HorizonSayer, wake: Wake, now: Instant, served: &impl Served<PersonaId>) -> Self {
        let (registration, snapshot) = registry.register(wake);
        let mut hosted = Self { entries: HashMap::new(), registry, horizon, _registration: registration };
        hosted.fold_changes(snapshot, now, served);
        hosted
    }

    /// The intake's wake: what changed since the last drain, folded. Returns each executable turn whose need changed,
    /// with its new need (an urgency change never voids work: her turn keeps its place and progress).
    pub(super) fn fold(&mut self, now: Instant, served: &impl Served<PersonaId>) -> Vec<(AnswerSeq, Urgency)> {
        let changes = self.registry.drain();
        self.fold_changes(changes, now, served)
    }

    fn fold_changes(&mut self, changes: Vec<Changed>, now: Instant, served: &impl Served<PersonaId>) -> Vec<(AnswerSeq, Urgency)> {
        let mut retuned = Vec::new();
        for Changed { persona, hosting, revision, epoch } in changes {
            let id = PersonaId(persona);
            match (hosting, self.entries.get_mut(&id)) {
                // a turn in flight ends by its own completion; her entry goes now
                (Hosting::Unhosted, _) => {
                    self.entries.remove(&id);
                }
                (Hosting::Hosted { need }, Some(entry)) if entry.epoch == epoch => {
                    if revision > entry.revision {
                        entry.need = need;
                        entry.revision = revision;
                        if let Stage::Executable(answers) = &entry.stage {
                            retuned.extend(answers.iter().map(|answer| (*answer, need)));
                        }
                    } // else: a drain never goes back past what is held
                }
                // first hosted, or hosted again (between two drains too): a new entry; her old turns end as their own
                (Hosting::Hosted { need }, _) => {
                    self.entries.insert(id, Entry { need, revision, epoch, eligible_since: now, stage: Stage::Preparing });
                }
            }
        }
        self.say(now, served);
        retuned
    }

    /// Her turn `answer` is admitted, at `submitted`: hers from now until it ends, at her folded need. The first of her
    /// queue takes her eligibility age (composing included); a later one waits in her queue from its submission.
    /// `None` for a mind not hosted here.
    pub(super) fn admitted(&mut self, id: PersonaId, answer: AnswerSeq, submitted: Instant) -> Option<Eligible> {
        let entry = self.entries.get_mut(&id)?;
        let since = match &mut entry.stage {
            Stage::Preparing => {
                entry.stage = Stage::Executable(VecDeque::from([answer]));
                entry.eligible_since
            }
            Stage::Executable(answers) => {
                answers.push_back(answer);
                submitted
            }
        };
        Some(Eligible { since, need: entry.need })
    }

    /// Her turn `answer` left the engine, however it ended (answered, refused, cancelled, stopped): it is no longer
    /// hers. With none left she is preparing again, eligible from now. A turn of an earlier hosting changes nothing.
    pub(super) fn ended(&mut self, id: PersonaId, answer: AnswerSeq, now: Instant, served: &impl Served<PersonaId>) {
        let Some(entry) = self.entries.get_mut(&id) else { return };
        let Stage::Executable(answers) = &mut entry.stage else { return };
        let Some(at) = answers.iter().position(|held| *held == answer) else { return };
        answers.remove(at);
        if answers.is_empty() {
            entry.stage = Stage::Preparing;
            entry.eligible_since = now;
            self.say(now, served);
        }
    }

    /// Every hosted resident with her slack and her frames unserved on `served`'s clock, most pressed first.
    fn horizon(&self, now: Instant, served: &impl Served<PersonaId>) -> Horizon<PersonaId> {
        let mut minds: Vec<Upcoming<PersonaId>> = self
            .entries
            .iter()
            .map(|(id, entry)| Upcoming { mind: *id, slack: slack(entry.need, now.saturating_duration_since(entry.eligible_since)), unserved: served.unserved(id) })
            .collect();
        minds.sort_by_key(|upcoming| upcoming.slack);
        Horizon { now: served.now(), minds }
    }

    /// The hosted residents, soonest needed first: the horizon's order (least slack first), and among equal slack the
    /// most recently served first, whose next turn is the nearest (the memory owner's order, unified_tier/residency.rs).
    pub(super) fn soonest(&self, now: Instant, served: &impl Served<PersonaId>) -> Vec<PersonaId> {
        let mut minds = self.horizon(now, served).minds;
        minds.sort_by_key(|upcoming| (upcoming.slack, unserved_order(upcoming.unserved)));
        minds.into_iter().map(|upcoming| upcoming.mind).collect()
    }

    /// Say the horizon: when a need, a hosting or a turn's end changes it, and when the Core changes mind (who has
    /// gone unserved changes only as a mind starts or stops stepping, so between those the order by `unserved` holds).
    pub(super) fn say(&self, now: Instant, served: &impl Served<PersonaId>) {
        self.horizon.say(self.horizon(now, served));
    }
}

/// Frames since she last stepped, fewest first; a mind never measured last.
fn unserved_order(unserved: Measured<u64>) -> u64 {
    match unserved {
        Measured::Value(frames) => frames,
        Measured::Unmeasured => u64::MAX,
    }
}

/// How long until stepping her later carries her past her need's bound; a need with none (`Content`) is unbounded.
fn slack(need: Urgency, waited: Duration) -> Slack {
    match need.wait_bound() {
        Some(bound) => Slack::Within(bound.saturating_sub(waited)),
        None => Slack::Unbounded,
    }
}

/// The horizon's one writer on a bus: the node's for the process, so a driver that starts again says on the same
/// sequence (a bus never hands a topic's writer back), or a test's own.
pub(super) struct HorizonSayer {
    bus: &'static Bus,
    source: Mutex<Option<Source<Horizon<PersonaId>>>>,
}

impl HorizonSayer {
    /// The node's: what every driver says and the readiness parts hear.
    pub(super) fn node() -> &'static HorizonSayer {
        static NODE: OnceLock<HorizonSayer> = OnceLock::new();
        NODE.get_or_init(|| HorizonSayer::on(node()))
    }

    pub(super) fn on(bus: &'static Bus) -> Self {
        Self { bus, source: Mutex::new(None) }
    }

    fn say(&self, horizon: Horizon<PersonaId>) {
        let mut source = self.source.lock();
        if source.is_none() {
            match Source::on(self.bus, HORIZON, Key::ONE, "engine.horizon") {
                Ok(claimed) => *source = Some(claimed),
                // only this sayer claims the topic, under the lock above: a claim it did not make is a second writer
                Err(taken) => {
                    continuum_base::probe!(class = "engine.horizon.taken", topic = taken.0 .0, "another writer holds the Core's horizon; the engine's is not said");
                    return;
                }
            }
        }
        if let Some(source) = source.as_mut() {
            source.say(horizon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::backends::persona_scheduler::Submission;
    use uuid::Uuid;

    const AIKO: PersonaId = PersonaId(Uuid::from_u128(1));
    const BENCHY: PersonaId = PersonaId(Uuid::from_u128(2));

    /// A Core that has stepped nobody: frame zero, every mind unmeasured.
    struct Unstepped;

    impl Served<PersonaId> for Unstepped {
        fn now(&self) -> continuum_sage::readiness::Frame {
            continuum_sage::readiness::Frame(0)
        }

        fn unserved(&self, _: &PersonaId) -> continuum_sage::decide::Measured<u64> {
            continuum_sage::decide::Measured::Unmeasured
        }
    }

    fn leaked<T>(value: T) -> &'static T {
        Box::leak(Box::new(value))
    }

    fn said(bus: &Bus) -> Vec<PersonaId> {
        let latest = bus.reader::<Horizon<PersonaId>>(HORIZON, Key::ONE).latest();
        latest.map(|snapshot| snapshot.value.minds.iter().map(|upcoming| upcoming.mind).collect()).unwrap_or_default()
    }

    // what this catches: a need change that never reaches a parked or learning engine (the M5, 2026-12-01: residents
    // with nothing queued parked for hours; a wake outside the request queue misses learning's `requests.is_empty()`
    // check), or a wake that keeps the engine's queue open after its last handle drops.
    #[test]
    fn a_need_change_wakes_the_engine_through_its_own_queue_once_and_never_holds_it_open() {
        let registry = leaked(Registry::default());
        let bus = leaked(Bus::new());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Submission>();
        let weak = tx.downgrade();
        let wake: Wake = Box::new(move || weak.upgrade().is_some_and(|tx| tx.send(Submission::NeedsChanged).is_ok()));
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), wake, Instant::now(), &Unstepped);

        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        registry.say(BENCHY.0, Hosting::Hosted { need: Urgency::Content });
        assert!(!rx.is_empty(), "parked or between learning chunks, the engine's queue is not empty");
        assert!(matches!(rx.try_recv(), Ok(Submission::NeedsChanged)));
        assert!(rx.try_recv().is_err(), "two changes before a drain: one wake");
        hosted.fold(Instant::now(), &Unstepped);
        let horizon = said(bus);
        assert_eq!(horizon.first(), Some(&AIKO), "a bounded need is more pressed than content: {horizon:?}");
        assert_eq!(horizon.len(), 2, "a resident with nothing queued is on the horizon");

        drop(tx);
        assert!(rx.blocking_recv().is_none(), "the registry's wake never keeps the engine's queue open");
    }

    fn host(registry: &'static Registry, need: Urgency) -> (Hosted, Instant) {
        let at = Instant::now();
        registry.say(AIKO.0, Hosting::Hosted { need });
        (Hosted::register(registry, leaked(HorizonSayer::on(leaked(Bus::new()))), Box::new(|| true), at, &Unstepped), at)
    }

    // what this catches: a resident whose age restarts at her turn's submission (composing time hidden from the lane),
    // an executable turn whose need change is lost, or an unhost and rehost between two drains folded as a need change
    // of the old hosting, so the old turn keeps the new entry and its end resets her new eligibility (Codex, d050a6b2a8).
    // what this catches: a horizon said without the lane's clock, so a readiness part (the pager) would age minds on
    // a count of its own. The frame and each mind's frames unserved are the served clock's, and a mind it never
    // stepped is unmeasured, never zero.
    #[test]
    fn the_horizon_carries_the_lanes_frame_and_each_minds_frames_unserved() {
        use continuum_sage::decide::Measured;
        use continuum_sage::readiness::Frame;
        struct AikoStepped;
        impl Served<PersonaId> for AikoStepped {
            fn now(&self) -> Frame {
                Frame(40)
            }
            fn unserved(&self, mind: &PersonaId) -> Measured<u64> {
                if *mind == AIKO { Measured::Value(7) } else { Measured::Unmeasured }
            }
        }
        let registry = leaked(Registry::default());
        let bus = leaked(Bus::new());
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), Box::new(|| true), Instant::now(), &Unstepped);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        registry.say(BENCHY.0, Hosting::Hosted { need: Urgency::Want });
        hosted.fold(Instant::now(), &AikoStepped);
        let Some(latest) = bus.reader::<Horizon<PersonaId>>(HORIZON, Key::ONE).latest() else { panic!("test: the horizon was said") };
        assert_eq!(latest.value.now, Frame(40));
        let unserved = |id: PersonaId| latest.value.minds.iter().find(|upcoming| upcoming.mind == id).map(|upcoming| upcoming.unserved);
        assert_eq!(unserved(AIKO), Some(Measured::Value(7)));
        assert_eq!(unserved(BENCHY), Some(Measured::Unmeasured));
    }

    #[test]
    fn her_turn_inherits_her_eligibility_and_a_rehost_before_one_drain_starts_her_afresh() {
        let registry = leaked(Registry::default());
        let (mut hosted, hosted_at) = host(registry, Urgency::Content);
        let a = AnswerSeq(1);
        assert_eq!(hosted.admitted(AIKO, a, hosted_at), Some(Eligible { since: hosted_at, need: Urgency::Content }));
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Urgent });
        assert_eq!(hosted.fold(hosted_at, &Unstepped), vec![(a, Urgency::Urgent)], "her running turn takes her new need");

        registry.say(AIKO.0, Hosting::Unhosted);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        let rehosted_at = hosted_at + Duration::from_millis(5);
        assert_eq!(hosted.fold(rehosted_at, &Unstepped), Vec::new(), "a rehost is a new hosting, never a need change of A");
        hosted.ended(AIKO, a, rehosted_at + Duration::from_millis(5), &Unstepped);
        let b = AnswerSeq(2);
        assert_eq!(hosted.admitted(AIKO, b, rehosted_at), Some(Eligible { since: rehosted_at, need: Urgency::Want }), "A's end is not the new hosting's");

        let ended_at = rehosted_at + Duration::from_millis(9);
        hosted.ended(AIKO, b, ended_at, &Unstepped);
        assert_eq!(hosted.admitted(AIKO, AnswerSeq(3), ended_at).map(|eligible| eligible.since), Some(ended_at), "eligible again from her turn's end");
    }

    // what this catches: a resident's second admitted turn that no entry owns, so A's end makes her Preparing while B
    // waits, a need change misses B, and a later C takes her ahead of B; or a cancelled turn that stays hers.
    #[test]
    fn every_admitted_turn_of_hers_is_owned_in_order_until_it_ends() {
        let registry = leaked(Registry::default());
        let (mut hosted, hosted_at) = host(registry, Urgency::Content);
        let (a, b, c) = (AnswerSeq(1), AnswerSeq(2), AnswerSeq(3));
        let b_at = hosted_at + Duration::from_millis(3);
        hosted.admitted(AIKO, a, hosted_at);
        assert_eq!(hosted.admitted(AIKO, b, b_at), Some(Eligible { since: b_at, need: Urgency::Content }), "B waits in her queue from its submission");
        hosted.admitted(AIKO, c, b_at);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        assert_eq!(hosted.fold(b_at, &Unstepped), vec![(a, Urgency::Want), (b, Urgency::Want), (c, Urgency::Want)], "a need change reaches every turn of hers");

        hosted.ended(AIKO, b, b_at, &Unstepped); // cancelled while A runs
        hosted.ended(AIKO, a, b_at, &Unstepped);
        let d = AnswerSeq(4);
        assert_eq!(hosted.admitted(AIKO, d, b_at), Some(Eligible { since: b_at, need: Urgency::Want }), "C is still hers: D queues behind it");
        hosted.ended(AIKO, c, b_at, &Unstepped);
        let preparing_at = b_at + Duration::from_millis(1);
        hosted.ended(AIKO, d, preparing_at, &Unstepped);
        assert_eq!(hosted.admitted(AIKO, AnswerSeq(5), preparing_at).map(|eligible| eligible.since), Some(preparing_at), "with none left, eligible from the last end");
    }
}
