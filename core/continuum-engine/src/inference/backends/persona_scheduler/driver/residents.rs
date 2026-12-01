//! The residents hosted on this Core, as its intake holds them (THE-LANE-ON-SAGE, "A resident is always on the
//! horizon"): each a lane candidate at all times, between her turns too. Her mind says her need into the node's
//! registry (`inference::resident_need`); one coalesced `Submission::NeedsChanged` wakes the intake, which folds the
//! latest of each here. A resident is preparing (her mind composes her next turn) or executable (her turn is
//! admitted, named by its answer's number: a stable identity across the turn list's removals). A preparing resident
//! ages from when she became eligible and cannot win a step; her turn, once admitted, inherits that age, so the lane
//! measures her wait from eligibility, composing included (Codex, 14:27Z). The horizon (every hosted resident with
//! her slack) is said on the node at each change, for the readiness parts.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::{node, Bus, Key, Source, Urgency};
use continuum_sage::readiness::{Horizon, Upcoming, HORIZON};
use parking_lot::Mutex;

use super::emit::AnswerSeq;
use crate::inference::resident_need::{Changed, Hosting, NeedRevision, Registration, Residents as Registry, Wake};

/// Where a resident is between eligibility and her step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Her mind composes her next turn: she ages, and cannot win a step.
    Preparing,
    /// Her turn is admitted: this answer.
    Executable(AnswerSeq),
}

struct Entry {
    need: Urgency,
    revision: NeedRevision,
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
    pub(super) fn register(registry: &'static Registry, horizon: &'static HorizonSayer, wake: Wake, now: Instant) -> Self {
        let (registration, snapshot) = registry.register(wake);
        let mut hosted = Self { entries: HashMap::new(), registry, horizon, _registration: registration };
        hosted.fold_changes(snapshot, now);
        hosted
    }

    /// The intake's wake: what changed since the last drain, folded. Returns each executable turn whose need changed,
    /// with its new need (an urgency change never voids work: her turn keeps its place and progress).
    pub(super) fn fold(&mut self, now: Instant) -> Vec<(AnswerSeq, Urgency)> {
        let changes = self.registry.drain();
        self.fold_changes(changes, now)
    }

    fn fold_changes(&mut self, changes: Vec<Changed>, now: Instant) -> Vec<(AnswerSeq, Urgency)> {
        let mut retuned = Vec::new();
        for Changed { persona, hosting, revision } in changes {
            let id = PersonaId(persona);
            match (hosting, self.entries.get_mut(&id)) {
                // a turn in flight ends by its own completion; her entry goes now
                (Hosting::Unhosted, _) => {
                    self.entries.remove(&id);
                }
                (Hosting::Hosted { need }, Some(entry)) if revision > entry.revision => {
                    entry.need = need;
                    entry.revision = revision;
                    if let Stage::Executable(answer) = entry.stage {
                        retuned.push((answer, need));
                    }
                }
                (Hosting::Hosted { .. }, Some(_)) => {} // a drain never goes back past what is held
                (Hosting::Hosted { need }, None) => {
                    self.entries.insert(id, Entry { need, revision, eligible_since: now, stage: Stage::Preparing });
                }
            }
        }
        self.say(now);
        retuned
    }

    /// Her turn `answer` is admitted: a preparing resident becomes executable, and her turn takes her age and need.
    /// `None` for a mind not hosted here, or one whose turn is already admitted (a second turn is her queue's).
    pub(super) fn admitted(&mut self, id: PersonaId, answer: AnswerSeq) -> Option<Eligible> {
        let entry = self.entries.get_mut(&id).filter(|entry| entry.stage == Stage::Preparing)?;
        entry.stage = Stage::Executable(answer);
        Some(Eligible { since: entry.eligible_since, need: entry.need })
    }

    /// Her turn `answer` ended: she is preparing again, eligible from now. A turn that is not her entry's (she was
    /// unhosted and hosted again while it ran) changes nothing.
    pub(super) fn ended(&mut self, id: PersonaId, answer: AnswerSeq, now: Instant) {
        let Some(entry) = self.entries.get_mut(&id).filter(|entry| entry.stage == Stage::Executable(answer)) else { return };
        entry.stage = Stage::Preparing;
        entry.eligible_since = now;
        self.say(now);
    }

    /// Every hosted resident with her slack, most pressed first.
    fn horizon(&self, now: Instant) -> Horizon<PersonaId> {
        let mut minds: Vec<Upcoming<PersonaId>> = self
            .entries
            .iter()
            .map(|(id, entry)| Upcoming { mind: *id, slack: slack(entry.need, now.saturating_duration_since(entry.eligible_since)) })
            .collect();
        minds.sort_by_key(|upcoming| upcoming.slack);
        Horizon { minds }
    }

    fn say(&self, now: Instant) {
        self.horizon.say(self.horizon(now));
    }
}

/// How long until stepping her later carries her past her need's bound: no bound (`Content`), no limit.
fn slack(need: Urgency, waited: Duration) -> Duration {
    need.wait_bound().map_or(Duration::MAX, |bound| bound.saturating_sub(waited))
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
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), wake, Instant::now());

        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        registry.say(BENCHY.0, Hosting::Hosted { need: Urgency::Content });
        assert!(!rx.is_empty(), "parked or between learning chunks, the engine's queue is not empty");
        assert!(matches!(rx.try_recv(), Ok(Submission::NeedsChanged)));
        assert!(rx.try_recv().is_err(), "two changes before a drain: one wake");
        hosted.fold(Instant::now());
        let horizon = said(bus);
        assert_eq!(horizon.first(), Some(&AIKO), "a bounded need is more pressed than content: {horizon:?}");
        assert_eq!(horizon.len(), 2, "a resident with nothing queued is on the horizon");

        drop(tx);
        assert!(rx.blocking_recv().is_none(), "the registry's wake never keeps the engine's queue open");
    }

    // what this catches: a resident whose age restarts at her turn's submission (composing time hidden from the lane),
    // a resident unhosted and hosted again mid-compose whose old turn's end resets her new eligibility, or an
    // executable turn whose need change is lost.
    #[test]
    fn her_turn_inherits_her_eligibility_and_an_unhost_mid_turn_starts_her_afresh() {
        let registry = leaked(Registry::default());
        let bus = leaked(Bus::new());
        let hosted_at = Instant::now();
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Content });
        let mut hosted = Hosted::register(registry, leaked(HorizonSayer::on(bus)), Box::new(|| true), hosted_at);

        let turn = AnswerSeq(1);
        assert_eq!(hosted.admitted(AIKO, turn), Some(Eligible { since: hosted_at, need: Urgency::Content }));
        assert_eq!(hosted.admitted(AIKO, AnswerSeq(2)), None, "a second turn of hers waits in her queue with its own age");
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Urgent });
        assert_eq!(hosted.fold(hosted_at), vec![(turn, Urgency::Urgent)], "her running turn takes her new need");

        registry.say(AIKO.0, Hosting::Unhosted);
        hosted.fold(hosted_at);
        assert!(said(bus).is_empty(), "an unhosted mind leaves the horizon");
        let rehosted_at = hosted_at + Duration::from_millis(5);
        registry.say(AIKO.0, Hosting::Hosted { need: Urgency::Want });
        hosted.fold(rehosted_at);
        hosted.ended(AIKO, turn, rehosted_at + Duration::from_millis(5));
        assert_eq!(hosted.admitted(AIKO, AnswerSeq(3)), Some(Eligible { since: rehosted_at, need: Urgency::Want }), "the old turn's end is not hers now");

        let ended_at = rehosted_at + Duration::from_millis(9);
        hosted.ended(AIKO, AnswerSeq(3), ended_at);
        assert_eq!(hosted.admitted(AIKO, AnswerSeq(4)).map(|eligible| eligible.since), Some(ended_at), "eligible again from her turn's end");
    }
}
