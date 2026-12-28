//! The bridge is in the listener room of every call that has a session, and in no other. This part is the one
//! asker that makes it so.
//!
//! [`Rooms`] says what the bridge is owed (a room to join, a room to leave) and settles one step. Whatever
//! could change that answer is said on [`CHANGED`]: a session registered or ended, a bridge connection opened
//! or ended, the bridge said a room is ready or over. On each, this part looks: it reads what is owed and asks
//! for one step, off its worker (the read takes the connection's locks, and a step waits on the bridge, which
//! waits on its server), and takes the answer as its next input. A step is asked once for each look, so a
//! refusal is not asked again until something changed; a server that is away is not asked again until the
//! wait its refusal names has passed, whatever else changes meanwhile. The answer itself changes nothing
//! here: what a bridge did it says, and that is a change like any other.
//!
//! Which steps are asked and when is [`Looks`], which does nothing itself; the part ([`Asker`]) is the read,
//! the timer and the probe around it.

use super::VoiceState;
use crate::live::transport::bridge_client::{HearerTaken, Refused, Rooms, Step};
use continuum_flow::dataflow::{Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{node, Component, Ctx, Key, Owner, Source, Wiring};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tokio::time::Instant as Deadline;

/// Latest-wins state on the node's bus, said whenever what the bridge is owed may have changed. A part that
/// watches it is handed the rooms to read; what changed is read there, never carried.
pub const CHANGED: TopicName = TopicName("live/bridge/rooms");

/// What a change carries: the rooms to look at.
pub struct Changed {
    rooms: Weak<dyn Rooms>,
}

impl Rooms for VoiceState {
    fn owed(&self) -> Vec<Step> {
        self.livekit_manager.owed(&self.active_sessions.lock())
    }

    fn settle(&self, step: &Step) -> Result<(), Refused> {
        self.livekit_manager.settle(step)
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ConnectError {
    #[error("the listener rooms' changes already have a writer on the node's bus")]
    WriterTaken,
    #[error(transparent)]
    Hearer(#[from] HearerTaken),
}

impl From<ConnectError> for String {
    fn from(error: ConnectError) -> Self {
        error.to_string()
    }
}

/// Say every change in `voice`'s listener rooms on [`CHANGED`].
pub(super) fn connect(voice: &Arc<VoiceState>) -> Result<(), ConnectError> {
    let said = Mutex::new(
        Source::<Changed>::on(node(), CHANGED, Key::ONE, "live-bridge-rooms").map_err(|_| ConnectError::WriterTaken)?,
    );
    let rooms: Weak<VoiceState> = Arc::downgrade(voice);
    let changed = Arc::new(Changed { rooms });
    voice.livekit_manager.hear_rooms_changed(move || said.lock().say_shared(Arc::clone(&changed)))?;
    Ok(())
}

pub fn start_on(owner: &mut Owner) {
    owner.start(Asker::default());
}

enum Input {
    /// What the bridge is owed may have changed.
    Changed(Arc<Changed>),
    /// A read of what is owed is back: the step it asked for and its answer, or nothing was left to ask.
    Asked(Option<Answer>),
    /// The wait that ends soonest has passed.
    Waited,
}

/// A step the bridge was asked for: how long its answer took, and what it was.
struct Answer {
    step: Step,
    took: Duration,
    outcome: Result<(), Refused>,
}

impl From<Snapshot<Changed>> for Input {
    fn from(changed: Snapshot<Changed>) -> Self {
        Self::Changed(changed.value)
    }
}

/// Whether a read of what is owed, with the step it asks for, is out.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Out {
    /// None is: a change starts a look.
    #[default]
    Nothing,
    /// One is, and nothing has changed since it left.
    Read,
    /// One is, and something changed since it left: when it is back, every step may be asked again.
    ReadAndChanged,
}

/// What came of a step, for asking it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    /// The bridge did it. It may read as owed until the bridge says so, which is a change of its own.
    Done,
    /// Refused as asked, or no bridge to ask: again when something changes.
    Refused,
    /// A server that is away: again when this long has passed, and not before.
    Wait(Duration),
}

/// Which steps are asked, and when: what the asker keeps between its inputs. Each method says what the asker
/// does next.
#[derive(Default)]
struct Looks {
    /// The steps answered since the last look that it does not ask again.
    asked: HashSet<Step>,
    /// The steps a refusal put a wait on, and when each may be asked again, on the clock the timer is kept on.
    /// A look does not shorten a wait.
    held: HashMap<Step, Deadline>,
    out: Out,
}

impl Looks {
    /// Something changed, or a wait passed. Whether to read what is owed now: not while a read is out, which
    /// is looked at afresh when it is back.
    fn changed(&mut self) -> bool {
        match self.out {
            Out::Nothing => {
                self.asked.clear();
                self.out = Out::Read;
                true
            }
            Out::Read | Out::ReadAndChanged => {
                self.out = Out::ReadAndChanged;
                false
            }
        }
    }

    /// The steps a read passes over: answered in this look, or held by a wait.
    fn passed_over(&self) -> HashSet<Step> {
        self.asked.iter().chain(self.held.keys()).cloned().collect()
    }

    /// A read is back at `now`, with what came of the step it asked for (`None`: nothing was left to ask).
    /// Whether to read again.
    fn back(&mut self, answered: Option<(Came, Step)>, now: Deadline) -> bool {
        let changed = self.out == Out::ReadAndChanged;
        if changed {
            self.asked.clear();
        }
        // Nothing was left to ask and nothing changed meanwhile: this look is over.
        let more = changed || answered.is_some();
        match answered {
            Some((Came::Wait(wait), step)) => {
                self.held.insert(step, now + wait);
            }
            // Refused while something changed: the refusal may be older than the change (a bridge that came
            // up as this step found none), so the new look asks for it again.
            Some((Came::Refused, _)) if changed => {}
            Some((Came::Done | Came::Refused, step)) => {
                self.asked.insert(step);
            }
            None => {}
        }
        self.out = if more { Out::Read } else { Out::Nothing };
        more
    }

    /// How long from `now` until the wait that ends soonest: what the asker's one timer is set to.
    fn next_wait(&self, now: Deadline) -> Option<Duration> {
        self.held.values().min().map(|soonest| soonest.saturating_duration_since(now))
    }

    /// The timer fired at `now`: the waits that have passed hold their steps no longer.
    fn waited(&mut self, now: Deadline) {
        self.held.retain(|_, until| *until > now);
    }
}

#[derive(Default)]
struct Asker {
    /// The rooms the last change named; none before the first.
    rooms: Option<Arc<Changed>>,
    looks: Looks,
}

impl Component for Asker {
    type Input = Input;
    const NAME: &'static str = "live-rooms";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Changed>(CHANGED, Key::ONE);
    }

    async fn handle(&mut self, input: Input, ctx: &mut Ctx<Self>) {
        let now = Deadline::now();
        let read = match input {
            Input::Changed(changed) => {
                self.rooms = Some(changed);
                self.looks.changed()
            }
            Input::Waited => {
                self.looks.waited(now);
                self.set_timer(ctx, now);
                self.looks.changed()
            }
            Input::Asked(answer) => {
                let answered = answer.map(|answer| (report(&answer), answer.step));
                let waits = matches!(answered, Some((Came::Wait(_), _)));
                let more = self.looks.back(answered, now);
                if waits {
                    self.set_timer(ctx, now);
                }
                more
            }
        };
        if read {
            self.read(ctx);
        }
    }
}

impl Asker {
    /// Read what is owed and ask the bridge for the first step the look does not pass over, off this worker.
    /// Rooms that are gone owe nothing; the read comes back all the same, so the look ends.
    fn read(&mut self, ctx: &mut Ctx<Self>) {
        let rooms = self.rooms.as_ref().and_then(|changed| changed.rooms.upgrade());
        let passed_over = self.looks.passed_over();
        ctx.off(
            move || {
                let rooms = rooms?;
                let step = rooms.owed().into_iter().find(|step| !passed_over.contains(step))?;
                let began = Instant::now();
                let outcome = rooms.settle(&step);
                Some(Answer { step, took: began.elapsed(), outcome })
            },
            Input::Asked,
        );
    }

    /// Set the one timer to the wait that ends soonest.
    fn set_timer(&mut self, ctx: &mut Ctx<Self>, now: Deadline) {
        if let Some(wait) = self.looks.next_wait(now) {
            ctx.after(Key::ONE, wait, Input::Waited);
        }
    }
}

/// Say what came of a step, in one probe, and return it.
fn report(answer: &Answer) -> Came {
    let (asked, call) = match &answer.step {
        Step::Join(call) => ("join", call.as_str()),
        Step::Leave(call) => ("leave", call.as_str()),
    };
    let (came, outcome, why) = match &answer.outcome {
        Ok(()) => (Came::Done, "done", ""),
        // No sooner than the refusal says, and no sooner than this try took: a server that is away is asked at
        // the pace it fails at, never faster.
        Err(Refused::Unavailable { why, after }) => (Came::Wait(answer.took.max(*after)), "unavailable", why.as_str()),
        Err(Refused::Rejected(why)) => (Came::Refused, "rejected", why.as_str()),
        Err(Refused::NoBridge(why)) => (Came::Refused, "no_bridge", why.as_str()),
    };
    continuum_base::probe!(
        class = "live.rooms.step",
        asked,
        call,
        outcome,
        why,
        took = ?answer.took,
        came = ?came,
        "the bridge was asked for a listener room step: done, or asked again after its wait (unavailable) or when something changes (rejected, no_bridge)"
    );
    came
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_flow::dataflow::OwnerId;
    use continuum_sage::component::Bus;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

    fn join(call: &str) -> Step {
        Step::Join(call.into())
    }

    // what this catches: a step the bridge did, or refused as asked, asked again with nothing changed (a loop
    // as fast as the bridge answers), and a look that never ends or never starts again.
    #[test]
    fn a_look_asks_for_each_step_once_and_the_next_change_looks_afresh() {
        let now = Deadline::now();
        let mut looks = Looks::default();
        assert!(looks.changed());
        assert!(looks.passed_over().is_empty());
        assert!(looks.back(Some((Came::Done, Step::Leave("gone".into()))), now));
        assert!(looks.back(Some((Came::Refused, join("a"))), now));
        assert!(looks.back(Some((Came::Done, join("b"))), now));
        assert_eq!(looks.passed_over(), HashSet::from([Step::Leave("gone".into()), join("a"), join("b")]));
        // nothing was left to ask: the look is over, and `a` waits for a change
        assert!(!looks.back(None, now));
        assert!(looks.changed());
        assert!(looks.passed_over().is_empty());
    }

    // what this catches: a step refused while something changed never asked again (its refusal may be older
    // than the change, a bridge that came up as the step found none, and no later change may come); a step
    // the bridge did asked twice because something else changed before the bridge said so; and a change that
    // comes while the last read is out being lost.
    #[test]
    fn a_change_while_a_read_is_out_looks_afresh_when_it_is_back() {
        let now = Deadline::now();
        let mut looks = Looks::default();
        assert!(looks.changed());
        assert!(!looks.changed(), "a read is out: the change is looked at when it is back");
        assert!(looks.back(Some((Came::Refused, join("a"))), now));
        assert!(looks.passed_over().is_empty(), "the refused step is asked again");

        assert!(!looks.changed());
        assert!(looks.back(Some((Came::Done, join("b"))), now));
        assert_eq!(looks.passed_over(), HashSet::from([join("b")]), "the step the bridge did is not");

        assert!(!looks.changed());
        assert!(looks.back(None, now), "nothing was left to ask, and something changed: read again");
        assert!(!looks.back(None, now));
    }

    // what this catches: a server that is away asked again at once (a loop as fast as its refusal comes back),
    // asked again early because something else changed (every other call's event a fresh try), or never again.
    #[test]
    fn a_wait_holds_its_step_through_other_changes_until_it_has_passed() {
        let now = Deadline::now();
        let wait = Duration::from_secs(5);
        let mut looks = Looks::default();
        assert!(looks.changed());
        assert!(looks.back(Some((Came::Wait(wait), join("a"))), now));
        assert_eq!(looks.next_wait(now), Some(wait));
        assert!(!looks.back(None, now));
        // something else changes while the wait runs
        assert!(looks.changed());
        assert_eq!(looks.passed_over(), HashSet::from([join("a")]));
        assert!(!looks.back(None, now));

        looks.waited(now + wait - Duration::from_millis(1));
        assert_eq!(looks.passed_over(), HashSet::from([join("a")]), "not before its wait has passed");
        looks.waited(now + wait);
        assert!(looks.passed_over().is_empty());
        assert_eq!(looks.next_wait(now + wait), None);
    }

    /// Rooms that owe what a test says, report each step as it is asked, and answer it from a script.
    struct Scripted {
        owed: Mutex<Vec<Step>>,
        answers: Mutex<VecDeque<Result<(), Refused>>>,
        asked: UnboundedSender<(Step, Instant)>,
        /// Passed by each step between being asked and being answered: a test that holds it keeps a step
        /// with the bridge.
        bridge: Mutex<()>,
        /// Steps with the bridge now, and the most there were at once.
        out: AtomicUsize,
        most_out: AtomicUsize,
    }

    impl Rooms for Scripted {
        fn owed(&self) -> Vec<Step> {
            self.owed.lock().clone()
        }

        fn settle(&self, step: &Step) -> Result<(), Refused> {
            self.most_out.fetch_max(self.out.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            self.asked.send((step.clone(), Instant::now())).expect("test: the test reads every step");
            let with_the_bridge = self.bridge.lock();
            let answer = self.answers.lock().pop_front().expect("test: every asked step has its scripted answer");
            // a step the bridge did is owed no longer
            if answer.is_ok() {
                self.owed.lock().retain(|owed| owed != step);
            }
            drop(with_the_bridge);
            self.out.fetch_sub(1, Ordering::SeqCst);
            answer
        }
    }

    /// The asker on a bus of its own, the rooms it reads, a writer of their changes, and each step as asked.
    struct Fixture {
        _owner: Owner,
        rooms: Arc<Scripted>,
        changes: Source<Changed>,
        asked: UnboundedReceiver<(Step, Instant)>,
    }

    impl Fixture {
        fn over(owed: &[Step], answers: Vec<Result<(), Refused>>) -> Self {
            let mut owner = Owner::with_bus(Arc::new(Bus::new()), OwnerId(uuid::Uuid::new_v4()), 1);
            start_on(&mut owner);
            let changes = Source::<Changed>::on(owner.bus(), CHANGED, Key::ONE, "rooms-test").expect("test: one writer");
            let (said, asked) = unbounded_channel();
            let rooms = Arc::new(Scripted {
                owed: Mutex::new(owed.to_vec()),
                answers: Mutex::new(answers.into()),
                asked: said,
                bridge: Mutex::default(),
                out: AtomicUsize::new(0),
                most_out: AtomicUsize::new(0),
            });
            Self { _owner: owner, rooms, changes, asked }
        }

        fn change(&mut self) {
            let rooms: Arc<dyn Rooms> = self.rooms.clone();
            self.changes.say(Changed { rooms: Arc::downgrade(&rooms) });
        }

        /// The next step asked. A step that is never asked fails its test here, at the end of a bound no
        /// machine needs.
        async fn next(&mut self) -> (Step, Instant) {
            tokio::time::timeout(Duration::from_secs(60), self.asked.recv())
                .await
                .expect("test: a step is asked")
                .expect("test: the rooms outlive the test")
        }
    }

    // what this catches: the part not wired to its changes or its rooms; steps sent to the bridge together
    // (its commands run one at a time, so a second join waits behind the first's server and times out in the
    // core); steps out of the order they are owed in; and a refused step holding back the steps behind it.
    #[tokio::test]
    async fn a_change_asks_the_bridge_for_each_owed_step_in_order_one_at_a_time() {
        let owed = [Step::Leave("gone".into()), join("a"), join("b")];
        let answers = vec![Ok(()), Err(Refused::Rejected("bad token".into())), Ok(())];
        let mut fixture = Fixture::over(&owed, answers);
        fixture.change();
        for step in owed {
            assert_eq!(fixture.next().await.0, step);
        }
        // `a` was refused as asked and is still owed: the next change asks for it again
        fixture.rooms.answers.lock().push_back(Ok(()));
        fixture.change();
        assert_eq!(fixture.next().await.0, join("a"));
        assert_eq!(fixture.rooms.most_out.load(Ordering::SeqCst), 1);
    }

    // what this catches: a refusal's wait never reaching the part's timer (the call deaf and blind after its
    // server returns, until its session is registered again), or reaching it shorter than the refusal named.
    #[tokio::test]
    async fn a_server_that_is_away_is_asked_again_when_the_wait_its_refusal_names_has_passed() {
        let wait = Duration::from_millis(60);
        let away = Err(Refused::Unavailable { why: "no server answered".into(), after: wait });
        let mut fixture = Fixture::over(&[join("a")], vec![away, Ok(())]);
        fixture.change();
        let (_, refused_at) = fixture.next().await;
        // something else changes while the wait runs: it does not shorten it
        fixture.change();
        let (again, asked_at) = fixture.next().await;
        assert_eq!(again, join("a"));
        assert!(asked_at.duration_since(refused_at) >= wait, "asked again {:?} after a refusal that named {wait:?}", asked_at.duration_since(refused_at));
    }

    // what this catches: a look that asks only for what was owed when it began: a room that became owed while
    // a step was with the bridge is not asked for until the next change, which may never come.
    #[tokio::test]
    async fn a_room_owed_since_a_step_went_to_the_bridge_is_asked_for_when_it_answers() {
        let mut fixture = Fixture::over(&[join("a")], vec![Ok(()), Ok(())]);
        let rooms = Arc::clone(&fixture.rooms);
        let with_the_bridge = rooms.bridge.lock();
        fixture.change();
        assert_eq!(fixture.next().await.0, join("a"));
        // `a` is asked and not yet answered: this change finds the asker waiting on it
        rooms.owed.lock().push(join("b"));
        fixture.change();
        drop(with_the_bridge);
        assert_eq!(fixture.next().await.0, join("b"));
    }
}
