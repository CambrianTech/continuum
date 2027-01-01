//! The residents hosted on this Core, as its intake holds them (THE-LANE-ON-SAGE, "A resident is always on the
//! horizon"): each a lane candidate at all times, between her turns too. Her mind says her need into the node's
//! registry (`inference::resident_need`); one coalesced `Submission::NeedsChanged` wakes the intake, which folds the
//! latest of each here. A resident is preparing (her mind composes her next turn) or executable (her turn is
//! admitted, named by its answer's number: a stable identity across the turn list's removals). A preparing resident
//! ages from when she became eligible and cannot win a step; her turn, once admitted, inherits that age, so the lane
//! measures her wait from eligibility, composing included (Codex, 14:27Z).
//!
//! She is one resident on many streams, one for each activity of hers (`mind_room::Stream`): her need, her age and
//! her queue are hers, whichever stream a turn continues, and the Core steps a stream. So the horizon said on the
//! node at each change, for the readiness parts, names her streams: every one a turn of this hosting continued, her
//! slack on the one she is on.
//!
//! Which stream she is on is said by her own admitted turn and by nothing else: a mind no hosting was said for is on
//! her turn's stream all the same, so her lessons find her there. Her hosting adds what only her mind can say, her need
//! and since when she waits; without it she is not on the horizon and her turn keeps the request's own need and age.

use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::{node, Bus, Key, Source, Urgency};
use continuum_sage::decide::Slack;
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
    Executable(VecDeque<Hers>),
}

/// One admitted turn of hers: its answer's number, the stream of hers it continues, and when she asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hers {
    pub(super) answer: AnswerSeq,
    pub(super) stream: PersonaId,
    pub(super) submitted: Instant,
}

/// What her mind said of her hosting here.
struct Standing {
    need: Urgency,
    revision: NeedRevision,
    /// Which hosting of hers this is: a rehost is a new one, never a need change of the old one.
    epoch: HostEpoch,
    /// When she last became eligible: hosted, or her previous turn ended.
    eligible_since: Instant,
}

struct Entry {
    /// `None` for a mind only her turns speak for: she is on their streams, and never on the horizon.
    hosting: Option<Standing>,
    stage: Stage,
    /// Every stream of hers a turn of this hosting continued, the one she is on last. Her next turn continues one of
    /// them or starts another, and which is known only when it is admitted.
    streams: Vec<PersonaId>,
}

impl Entry {
    /// A mind whose turn came before any hosting of hers was said.
    fn of_her_turns() -> Self {
        Self { hosting: None, stage: Stage::Preparing, streams: Vec::new() }
    }

    /// The turn she steps continues `stream`: the one she is on. Whether that changes what the horizon says of her.
    fn on(&mut self, stream: PersonaId) -> bool {
        if self.streams.last() == Some(&stream) {
            return false;
        }
        self.streams.retain(|known| *known != stream);
        self.streams.push(stream);
        true
    }

    /// A turn of hers waits on `stream` behind the one she steps: hers, and not the one she is on. Whether the
    /// horizon gains it.
    fn waits_on(&mut self, stream: PersonaId) -> bool {
        if self.streams.contains(&stream) {
            return false;
        }
        self.streams.insert(0, stream);
        true
    }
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
            let need = match hosting {
                Hosting::Hosted { need } => need,
                // a turn in flight ends by its own completion; her entry goes now
                Hosting::Unhosted => {
                    self.entries.remove(&id);
                    continue;
                }
            };
            let entry = self.entries.entry(id).or_insert_with(Entry::of_her_turns);
            match &mut entry.hosting {
                Some(held) if held.epoch == epoch => {
                    if revision > held.revision {
                        held.need = need;
                        held.revision = revision;
                        if let Stage::Executable(turns) = &entry.stage {
                            retuned.extend(turns.iter().map(|hers| (hers.answer, need)));
                        }
                    } // else: a drain never goes back past what is held
                }
                // first hosted, or hosted again (between two drains too): a new hosting; her old turns end as their
                // own, and the streams she continued are still hers
                hosting => {
                    *hosting = Some(Standing { need, revision, epoch, eligible_since: now });
                    entry.stage = Stage::Preparing;
                }
            }
        }
        self.say(now, served);
        retuned
    }

    /// `owner`'s turn `hers` is admitted: hers from now until it ends, whichever stream of hers it continues, and that is
    /// where she is, hosted or not. For a hosted mind, what the lane takes from her hosting: her folded need, and for the
    /// first of her queue her eligibility age (composing included); a later one waits from its submission.
    pub(super) fn admitted(&mut self, owner: PersonaId, hers: Hers, now: Instant, served: &impl Served<PersonaId>) -> Option<Eligible> {
        let entry = self.entries.entry(owner).or_insert_with(Entry::of_her_turns);
        let (first, changed) = match &mut entry.stage {
            Stage::Preparing => {
                entry.stage = Stage::Executable(VecDeque::from([hers]));
                (true, entry.on(hers.stream))
            }
            Stage::Executable(turns) => {
                turns.push_back(hers);
                (false, entry.waits_on(hers.stream))
            }
        };
        let standing = entry.hosting.as_ref()?;
        let eligible = Eligible { since: if first { standing.eligible_since } else { hers.submitted }, need: standing.need };
        if changed {
            self.say(now, served);
        }
        Some(eligible)
    }

    /// The stream of hers `owner` is on: the one her last admitted turn continues. `None` for a mind no turn has come
    /// from here, or whose hosting ended since.
    pub(super) fn on(&self, owner: PersonaId) -> Option<PersonaId> {
        self.entries.get(&owner)?.streams.last().copied()
    }

    /// `owner`'s turn `answer` left the engine, however it ended (answered, refused, cancelled, stopped): it is no
    /// longer hers. The next of her queue is the turn she steps, and she is on its stream; with none left she is
    /// preparing again, eligible from now. A turn of an earlier hosting changes nothing.
    pub(super) fn ended(&mut self, owner: PersonaId, answer: AnswerSeq, now: Instant, served: &impl Served<PersonaId>) {
        let Some(entry) = self.entries.get_mut(&owner) else { return };
        let Stage::Executable(turns) = &mut entry.stage else { return };
        let Some(at) = turns.iter().position(|held| held.answer == answer) else { return };
        turns.remove(at);
        let changed = match turns.front().copied() {
            Some(next) => entry.on(next.stream) && entry.hosting.is_some(),
            None => {
                entry.stage = Stage::Preparing;
                match &mut entry.hosting {
                    Some(standing) => {
                        standing.eligible_since = now;
                        true
                    }
                    None => false, // she was never on the horizon: her turn's end changes nothing it says
                }
            }
        };
        if changed {
            self.say(now, served);
        }
    }

    /// Every stream a hosted resident's turns continued, with its frames unserved on `served`'s clock, most pressed
    /// first. Her bound is on her next turn, which continues the stream she is on unless she moves: that one carries
    /// her slack, and a stream she is not on has no bound, only how long ago it stepped. A resident no turn of this
    /// hosting has come from has no stream to ready yet.
    fn horizon(&self, now: Instant, served: &impl Served<PersonaId>) -> Horizon<PersonaId> {
        let mut minds: Vec<Upcoming<PersonaId>> = Vec::new(); // cold: said at a change of need, hosting, queue or the Core's mind
        for (entry, standing) in self.entries.values().filter_map(|entry| Some((entry, entry.hosting.as_ref()?))) {
            let hers = slack(standing.need, now.saturating_duration_since(standing.eligible_since));
            let on = entry.streams.last();
            minds.extend(entry.streams.iter().map(|stream| Upcoming { mind: *stream, slack: if Some(stream) == on { hers } else { Slack::Unbounded }, unserved: served.unserved(stream) }));
        }
        minds.sort_by_key(|upcoming| upcoming.slack);
        Horizon { now: served.now(), minds }
    }

    /// Say the horizon: when a need, a hosting or a turn's end changes it, and when the Core changes mind (who has
    /// gone unserved changes only as a mind starts or stops stepping, so between those the order by `unserved` holds).
    pub(super) fn say(&self, now: Instant, served: &impl Served<PersonaId>) {
        self.horizon.say(self.horizon(now, served));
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
    /// Streams of theirs: an activity's stream has an id of its own, never its owner's.
    const AIKO_HERE: PersonaId = PersonaId(Uuid::from_u128(11));
    const AIKO_THERE: PersonaId = PersonaId(Uuid::from_u128(12));
    const BENCHY_HERE: PersonaId = PersonaId(Uuid::from_u128(21));

    /// A turn of hers: `answer` on `stream`, asked for at `submitted`.
    fn turn(answer: AnswerSeq, stream: PersonaId, submitted: Instant) -> Hers {
        Hers { answer, stream, submitted }
    }

    /// `owner`'s turn `hers`, admitted when she asked for it.
    fn admit(hosted: &mut Hosted, owner: PersonaId, hers: Hers) -> Option<Eligible> {
        hosted.admitted(owner, hers, hers.submitted, &Unstepped)
    }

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

    /// The horizon as last said: each stream on it, and whether a bound is on it.
    fn said(bus: &Bus) -> Vec<(PersonaId, bool)> {
        let Some(latest) = bus.reader::<Horizon<PersonaId>>(HORIZON, Key::ONE).latest() else { panic!("test: the horizon was said") };
        latest.value.minds.iter().map(|upcoming| (upcoming.mind, upcoming.slack.bounded().is_some())).collect()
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
        let now = Instant::now();
        hosted.fold(now, &Unstepped);
        assert_eq!(said(bus), Vec::new(), "no turn of theirs yet: no stream of theirs to ready");
        for (owner, stream, answer) in [(BENCHY, BENCHY_HERE, AnswerSeq(1)), (AIKO, AIKO_HERE, AnswerSeq(2))] {
            admit(&mut hosted, owner, turn(answer, stream, now));
            hosted.ended(owner, answer, now, &Unstepped);
        }
        assert_eq!(said(bus), vec![(AIKO_HERE, true), (BENCHY_HERE, false)], "a resident with nothing queued is on the horizon by the stream she is on, a bounded need before content");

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
                if *mind == AIKO_HERE { Measured::Value(7) } else { Measured::Unmeasured }
            }
        }
        let registry = leaked(Registry::default());
        let bus = leaked(Bus::new());
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), Box::new(|| true), Instant::now(), &Unstepped);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        registry.say(BENCHY.0, Hosting::Hosted { need: Urgency::Want });
        let now = Instant::now();
        hosted.fold(now, &AikoStepped);
        hosted.admitted(AIKO, turn(AnswerSeq(1), AIKO_HERE, now), now, &AikoStepped);
        hosted.admitted(BENCHY, turn(AnswerSeq(2), BENCHY_HERE, now), now, &AikoStepped);
        let Some(latest) = bus.reader::<Horizon<PersonaId>>(HORIZON, Key::ONE).latest() else { panic!("test: the horizon was said") };
        assert_eq!(latest.value.now, Frame(40));
        let unserved = |id: PersonaId| latest.value.minds.iter().find(|upcoming| upcoming.mind == id).map(|upcoming| upcoming.unserved);
        assert_eq!(unserved(AIKO_HERE), Some(Measured::Value(7)), "the clock is asked for the stream the Core steps, never for its owner");
        assert_eq!(unserved(BENCHY_HERE), Some(Measured::Unmeasured));
    }

    // what this catches: a role's last hold dropped while its admitted turn still drains (a pass cancelled at an
    // await): the turn's late end taken for the next hosting's, or an entry left behind that a later hosting inherits.
    #[test]
    fn a_turn_still_draining_when_her_hosting_ends_finishes_as_its_own_and_the_next_hosting_starts_clean() {
        let registry = leaked(Registry::default());
        let (mut hosted, hosted_at) = host(registry, Urgency::Content);
        let a = AnswerSeq(1);
        assert_eq!(admit(&mut hosted, AIKO, turn(a, AIKO_HERE, hosted_at)), Some(Eligible { since: hosted_at, need: Urgency::Content }));
        registry.say(AIKO.0, Hosting::Unhosted);
        assert_eq!(hosted.fold(hosted_at, &Unstepped), Vec::new(), "the draining turn keeps the need it was admitted at");
        assert_eq!(hosted.on(AIKO), None, "her hosting ended: she is on no stream here");

        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Content });
        let rehosted_at = hosted_at + Duration::from_millis(5);
        hosted.fold(rehosted_at, &Unstepped);
        hosted.ended(AIKO, a, rehosted_at + Duration::from_millis(3), &Unstepped);
        let b = AnswerSeq(2);
        assert_eq!(admit(&mut hosted, AIKO, turn(b, AIKO_HERE, rehosted_at)), Some(Eligible { since: rehosted_at, need: Urgency::Content }), "the old turn's end is not the new hosting's");
    }

    #[test]
    fn her_turn_inherits_her_eligibility_and_a_rehost_before_one_drain_starts_her_afresh() {
        let registry = leaked(Registry::default());
        let (mut hosted, hosted_at) = host(registry, Urgency::Content);
        let a = AnswerSeq(1);
        assert_eq!(admit(&mut hosted, AIKO, turn(a, AIKO_HERE, hosted_at)), Some(Eligible { since: hosted_at, need: Urgency::Content }));
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Urgent });
        assert_eq!(hosted.fold(hosted_at, &Unstepped), vec![(a, Urgency::Urgent)], "her running turn takes her new need");

        registry.say(AIKO.0, Hosting::Unhosted);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        let rehosted_at = hosted_at + Duration::from_millis(5);
        assert_eq!(hosted.fold(rehosted_at, &Unstepped), Vec::new(), "a rehost is a new hosting, never a need change of A");
        hosted.ended(AIKO, a, rehosted_at + Duration::from_millis(5), &Unstepped);
        let b = AnswerSeq(2);
        assert_eq!(admit(&mut hosted, AIKO, turn(b, AIKO_HERE, rehosted_at)), Some(Eligible { since: rehosted_at, need: Urgency::Want }), "A's end is not the new hosting's");

        let ended_at = rehosted_at + Duration::from_millis(9);
        hosted.ended(AIKO, b, ended_at, &Unstepped);
        assert_eq!(admit(&mut hosted, AIKO, turn(AnswerSeq(3), AIKO_HERE, ended_at)).map(|eligible| eligible.since), Some(ended_at), "eligible again from her turn's end");
    }

    // what this catches (card f95fb201; the M5 and the IntelMac, 2026-12-25): where she is read from her hosting, which
    // no mind says in production, so no seat was ever measured and no seated lesson learned from #6574 on. Her admitted
    // turn alone says it; a mind with no hosting keeps the request's own need and age, and is not on the horizon.
    #[test]
    fn her_admitted_turn_says_where_she_is_whether_or_not_her_hosting_was_said() {
        let registry = leaked(Registry::default());
        let bus = leaked(Bus::new());
        let at = Instant::now();
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), Box::new(|| true), at, &Unstepped);
        let (a, b) = (AnswerSeq(1), AnswerSeq(2));
        assert_eq!(hosted.on(AIKO), None, "no turn of hers yet");
        assert_eq!(admit(&mut hosted, AIKO, turn(a, AIKO_HERE, at)), None, "no hosting was said: the lane takes the request's own need and age");
        assert_eq!(hosted.on(AIKO), Some(AIKO_HERE));
        admit(&mut hosted, AIKO, turn(b, AIKO_THERE, at));
        assert_eq!(hosted.on(AIKO), Some(AIKO_HERE), "a turn waiting behind the one she steps does not move her");
        hosted.ended(AIKO, a, at, &Unstepped);
        assert_eq!(hosted.on(AIKO), Some(AIKO_THERE), "she steps the next of her queue");
        hosted.ended(AIKO, b, at, &Unstepped);
        assert_eq!(hosted.on(AIKO), Some(AIKO_THERE), "between her turns she is where her last one was");
        hosted.say(at, &Unstepped);
        assert_eq!(said(bus), Vec::new(), "only a hosted mind is on the horizon");

        // her hosting, said after her turns: aged from it, and still where her turns put her
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        let hosted_at = at + Duration::from_millis(4);
        hosted.fold(hosted_at, &Unstepped);
        assert_eq!(said(bus), vec![(AIKO_THERE, true), (AIKO_HERE, false)]);
        assert_eq!(admit(&mut hosted, AIKO, turn(AnswerSeq(3), AIKO_THERE, hosted_at)), Some(Eligible { since: hosted_at, need: Urgency::Want }));
    }

    // what this catches: a resident's second admitted turn that no entry owns, so A's end makes her Preparing while B
    // waits, a need change misses B, and a later C takes her ahead of B; or a cancelled turn that stays hers.
    #[test]
    fn every_admitted_turn_of_hers_is_owned_in_order_until_it_ends() {
        let registry = leaked(Registry::default());
        let (mut hosted, hosted_at) = host(registry, Urgency::Content);
        let (a, b, c) = (AnswerSeq(1), AnswerSeq(2), AnswerSeq(3));
        let b_at = hosted_at + Duration::from_millis(3);
        admit(&mut hosted, AIKO, turn(a, AIKO_HERE, hosted_at));
        assert_eq!(admit(&mut hosted, AIKO, turn(b, AIKO_HERE, b_at)), Some(Eligible { since: b_at, need: Urgency::Content }), "B waits in her queue from its submission");
        admit(&mut hosted, AIKO, turn(c, AIKO_HERE, b_at));
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        assert_eq!(hosted.fold(b_at, &Unstepped), vec![(a, Urgency::Want), (b, Urgency::Want), (c, Urgency::Want)], "a need change reaches every turn of hers");

        hosted.ended(AIKO, b, b_at, &Unstepped); // cancelled while A runs
        hosted.ended(AIKO, a, b_at, &Unstepped);
        let d = AnswerSeq(4);
        assert_eq!(admit(&mut hosted, AIKO, turn(d, AIKO_HERE, b_at)), Some(Eligible { since: b_at, need: Urgency::Want }), "C is still hers: D queues behind it");
        hosted.ended(AIKO, c, b_at, &Unstepped);
        let preparing_at = b_at + Duration::from_millis(1);
        hosted.ended(AIKO, d, preparing_at, &Unstepped);
        assert_eq!(admit(&mut hosted, AIKO, turn(AnswerSeq(5), AIKO_HERE, preparing_at)).map(|eligible| eligible.since), Some(preparing_at), "with none left, eligible from the last end");
    }

    // what this catches (each activity of hers its own stream, the M5 2026-12-25): a turn on a stream of hers taken for
    // a stranger's because the stream's id is not her own, so it is aged from its submission at the request's own need
    // and she never leaves Preparing; or a horizon naming her id, which no stream has, so the pager holds every stream
    // of hers as off the horizon and lets its pages go first; or her bound left on the stream she moved away from.
    #[test]
    fn a_turn_on_any_stream_of_hers_is_hers_and_the_horizon_names_her_streams() {
        let registry = leaked(Registry::default());
        let bus = leaked(Bus::new());
        let hosted_at = Instant::now();
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), Box::new(|| true), hosted_at, &Unstepped);
        let (a, b) = (AnswerSeq(1), AnswerSeq(2));
        let asked = hosted_at + Duration::from_millis(3);
        assert_eq!(admit(&mut hosted, AIKO, turn(a, AIKO_HERE, asked)), Some(Eligible { since: hosted_at, need: Urgency::Want }), "aged from her eligibility at her need, on a stream whose id is not hers");
        assert_eq!(admit(&mut hosted, AIKO_HERE, turn(AnswerSeq(9), AIKO_HERE, asked)), None, "a stream is nobody's hosting: only its owner is hosted");
        assert_eq!(said(bus), vec![(AIKO_HERE, true)], "the stream she steps, with her bound");

        admit(&mut hosted, AIKO, turn(b, AIKO_THERE, asked));
        assert_eq!(said(bus), vec![(AIKO_HERE, true), (AIKO_THERE, false)], "a turn waiting on another stream of hers: hers, and not the one she is on");
        hosted.ended(AIKO, a, asked, &Unstepped);
        assert_eq!(said(bus), vec![(AIKO_THERE, true), (AIKO_HERE, false)], "she moved: her bound is on the stream she steps now");
        hosted.ended(AIKO, b, asked, &Unstepped);
        assert_eq!(said(bus), vec![(AIKO_THERE, true), (AIKO_HERE, false)], "between her turns every stream of hers stays on the horizon");

        // hosted again before one drain: a new hosting, and the streams she continued are still hers
        registry.say(AIKO.0, Hosting::Unhosted);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        hosted.fold(asked, &Unstepped);
        assert_eq!(said(bus), vec![(AIKO_THERE, true), (AIKO_HERE, false)]);
        registry.say(AIKO.0, Hosting::Unhosted);
        hosted.fold(asked, &Unstepped);
        assert_eq!(said(bus), Vec::new(), "her hosting ended: no stream of hers is coming");
    }
}
