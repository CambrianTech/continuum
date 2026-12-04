//! A call: work a mind asked for that runs while she does other things (MIND-PARTS.md §8b, Hands; Joel, 2026-11-29:
//! "Prevents the horrible loops and lockups via better encapsulation of tool calls", "If it hangs her mind moves on").
//!
//! [`Call`] is the parent: a leaf declares only its difference (its verb, what it reports as it runs, what it lands or
//! fails with, and `run`). [`Hands`] is the one SAGE component that runs her calls: each call's future runs off its
//! worker ([`Ctx::run`]), so calls run in parallel and a hung or panicking one holds nothing but itself, and every
//! call says one lifecycle, [`CallEvent`], on its leaf's topic. A hang is a fact the call reports, never a timeout
//! that kills it: a call quiet for longer than its verb has ever been quiet in its recent history says `Stalled`
//! (the history is the node's, [`history`]); a deadline she gives says `PastDeadline`. Deciding what to do about
//! either is hers (Settle), never this part's.

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use continuum_flow::dataflow::{Emitter, TopicName};
use continuum_flow::Qos;
use parking_lot::Mutex;

use crate::component::{Bus, Component, Ctx, Inbox, Key, Panicked, Taken, Wiring};
use crate::decide::{Fraction, Measured, Window};
use crate::mind::{Family, MindPart, Says};

/// One call, unique on this node for its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Handle(pub u64);

impl Handle {
    /// A handle no other call on this node holds.
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// The timer that says she has been quiet too long, and the one that says her deadline passed: two keys per call.
    fn quiet(self) -> Key {
        Key(u128::from(self.0) << 1)
    }
    fn deadline(self) -> Key {
        Key((u128::from(self.0) << 1) | 1)
    }
}

/// What a call does, as its history is kept: a command's path, a job's name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Verb(pub Arc<str>);

/// One call's lifecycle. The names are the machine workspace's job lifecycle too (airc MACHINE-WORKSPACE.md §7), so a
/// call she makes and a job on a shared machine read the same.
#[derive(Debug, Clone, PartialEq)]
pub enum CallEvent<P, L, E> {
    /// Waiting for the resource it runs on, at this place in its queue.
    Queued { position: u32 },
    Started,
    Progress(P),
    Landed(L),
    Failed(E),
    /// Quiet for longer than its verb has been quiet in its recent history. Said once per quiet stretch.
    Stalled { quiet_for: Duration },
    /// Past the deadline she gave it. It keeps running: what to do is hers.
    PastDeadline,
    /// She asked for an act that is already running as `to`: nothing new runs, and this ask ends with `to`'s end
    /// (MIND-PARTS §8b: the same call again while one is pending is Repetition's fact, not a second run).
    Joined { to: Handle },
}

/// An act's identity, as its asker keys it: the same act asked twice while the first runs is one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActKey(pub [u8; 32]);

/// One event of one call, as [`Hands`] says it.
#[derive(Debug, Clone)]
pub struct Called<C: Call> {
    pub handle: Handle,
    pub verb: Verb,
    pub event: CallEvent<C::Progress, C::Landed, C::Error>,
}

/// The parent of every call: a leaf declares its verb, its progress, what it lands, how it fails, and `run`.
pub trait Call: Send + Sized + 'static {
    type Progress: Send + Sync + 'static;
    type Landed: Send + Sync + 'static;
    type Error: Send + Sync + 'static;
    /// The stream every call of this kind is said on.
    const TOPIC: TopicName;

    fn verb(&self) -> Verb;

    /// The call's work. What it reports as it goes, it says through `progress`.
    fn run(self, progress: Progress<Self>) -> impl Future<Output = Result<Self::Landed, Self::Error>> + Send + 'static;

    /// The typed failure a panic inside `run` reads as.
    fn panicked(verb: &Verb) -> Self::Error;
}

/// Where a running call says what it has so far.
pub struct Progress<C: Call> {
    handle: Handle,
    hands: Inbox<HandsInput<C>>,
}

impl<C: Call> Progress<C> {
    /// Say `progress`; false once her hands have stopped (the call's events have nowhere to go).
    pub async fn say(&self, progress: C::Progress) -> bool {
        self.hands.send(HandsInput::Progressed(self.handle, progress)).await
    }
}

/// A call she asks for, with the deadline she gives it, if any, and the act it is, if its asker keys it.
pub struct Asked<C: Call> {
    pub handle: Handle,
    pub call: C,
    pub deadline: Option<Duration>,
    pub act: Option<ActKey>,
}

/// What reaches [`Hands`]: a call she asks for, and each running call's own events.
pub enum HandsInput<C: Call> {
    Ask(Asked<C>),
    Progressed(Handle, C::Progress),
    Ended(Handle, Result<C::Landed, C::Error>),
    Quiet(Handle),
    Deadline(Handle),
}

/// A call while it runs: its verb, and when it started and last said something.
struct Running {
    verb: Verb,
    started: Instant,
    last: Instant,
    /// Whether this quiet stretch has been said as a stall already.
    stalled: bool,
    /// The act it runs, when its asker keyed it.
    act: Option<ActKey>,
}

/// The part that runs her calls of one kind and says their lifecycles.
pub struct Hands<C: Call> {
    said: Emitter<Called<C>>,
    running: HashMap<Handle, Running>,
    /// Each keyed act while it runs, and the call running it: removed when that call ends.
    acts: HashMap<ActKey, Handle>,
}

impl<C: Call> Hands<C> {
    /// Her hands for `C` on `bus`; refused when another writer holds `C::TOPIC`.
    pub fn new(bus: &Bus) -> Result<Self, Taken> {
        Ok(Self { said: bus.emitter::<Called<C>>(C::TOPIC)?, running: HashMap::new(), acts: HashMap::new() })
    }

    fn say(&mut self, handle: Handle, verb: Verb, event: CallEvent<C::Progress, C::Landed, C::Error>) {
        self.said.emit(Called { handle, verb, event });
    }

    /// Arm `handle`'s quiet timer past the longest quiet stretch its verb has had; none while it has no history.
    fn watch_quiet(verb: &Verb, handle: Handle, ctx: &mut Ctx<Self>) {
        if let Some(longest) = history().longest_quiet(verb) {
            ctx.after(handle.quiet(), longest, HandsInput::Quiet(handle));
        }
    }
}

impl<C: Call> Component for Hands<C> {
    type Input = HandsInput<C>;
    const NAME: &'static str = "hands";
    const QOS: Qos = Qos::Work;

    fn wire(&self, _wiring: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, input: HandsInput<C>, ctx: &mut Ctx<Self>) {
        let now = Instant::now();
        match input {
            HandsInput::Ask(Asked { handle, call, deadline, act }) => {
                let verb = call.verb();
                if let Some(&to) = act.as_ref().and_then(|act| self.acts.get(act)) {
                    self.say(handle, verb, CallEvent::Joined { to });
                    return;
                }
                let Some(hands) = ctx.inbox() else { return };
                let panicked = verb.clone();
                ctx.run(call.run(Progress { handle, hands }), move |ran| match ran {
                    Ok(result) => HandsInput::Ended(handle, result),
                    Err(Panicked) => HandsInput::Ended(handle, Err(C::panicked(&panicked))),
                });
                Self::watch_quiet(&verb, handle, ctx);
                if let Some(deadline) = deadline {
                    ctx.after(handle.deadline(), deadline, HandsInput::Deadline(handle));
                }
                let said = verb.clone();
                if let Some(act) = act {
                    self.acts.insert(act, handle);
                }
                self.running.insert(handle, Running { verb, started: now, last: now, stalled: false, act });
                self.say(handle, said, CallEvent::Started);
            }
            HandsInput::Progressed(handle, progress) => {
                let Some(running) = self.running.get_mut(&handle) else { return };
                history().quiet(&running.verb, now.duration_since(running.last));
                running.last = now;
                running.stalled = false;
                let verb = running.verb.clone();
                Self::watch_quiet(&verb, handle, ctx);
                self.say(handle, verb, CallEvent::Progress(progress));
            }
            HandsInput::Ended(handle, result) => {
                let Some(running) = self.running.remove(&handle) else { return };
                if let Some(act) = running.act {
                    self.acts.remove(&act);
                }
                ctx.cancel(handle.quiet());
                ctx.cancel(handle.deadline());
                history().quiet(&running.verb, now.duration_since(running.last));
                history().ran(&running.verb, now.duration_since(running.started));
                let took = now.duration_since(running.started);
                continuum_base::probe!(
                    class = "sage.call.ended",
                    topic = %C::TOPIC.0,
                    verb = %running.verb.0,
                    handle = handle.0,
                    landed = result.is_ok(),
                    took_ms = took.as_millis() as u64,
                    "a call on her hands ended"
                );
                let event = match result {
                    Ok(landed) => CallEvent::Landed(landed),
                    Err(error) => CallEvent::Failed(error),
                };
                self.say(handle, running.verb, event);
            }
            HandsInput::Quiet(handle) => {
                let Some(running) = self.running.get_mut(&handle).filter(|running| !running.stalled) else { return };
                running.stalled = true;
                let verb = running.verb.clone();
                let quiet_for = now.duration_since(running.last);
                self.say(handle, verb, CallEvent::Stalled { quiet_for });
            }
            HandsInput::Deadline(handle) => {
                let Some(running) = self.running.get(&handle) else { return };
                let verb = running.verb.clone();
                self.say(handle, verb, CallEvent::PastDeadline);
            }
        }
    }
}

/// Her hands are a part of her, an Actor: what they say is the room's the call acts in (MIND-PARTS §7).
impl<C: Call> MindPart for Hands<C> {
    const FAMILY: Family = Family::Actor;
    const SAYS: &'static [Says] = &[Says::room(C::TOPIC)];
}

/// Each verb's recent durations and quiet stretches on this node (Codex on §8b: one history per node, keyed by verb;
/// her waiting decisions stay hers). Time executing only: a queued call's wait is not its verb's.
pub struct History {
    verbs: Mutex<HashMap<Verb, Kept>>,
}

struct Kept {
    ran: Window,
    quiet: Window,
}

impl Kept {
    fn new() -> Self {
        // the recent runs a verb's history keeps: enough that one slow run is seen against its peers
        let recent = NonZeroUsize::MIN.saturating_add(31);
        Self { ran: Window::new(recent), quiet: Window::new(recent) }
    }
}

/// The node's call history.
pub fn history() -> &'static History {
    static HISTORY: OnceLock<History> = OnceLock::new();
    HISTORY.get_or_init(|| History { verbs: Mutex::new(HashMap::new()) })
}

impl History {
    fn with(&self, verb: &Verb, change: impl FnOnce(&mut Kept)) {
        let mut verbs = self.verbs.lock();
        match verbs.get_mut(verb) {
            Some(kept) => change(kept),
            None => {
                let mut kept = Kept::new();
                change(&mut kept);
                let key = verb.clone();
                verbs.insert(key, kept);
            }
        }
    }

    /// A call of `verb` was quiet for `stretch` (start to first word, between words, or last word to its end).
    pub fn quiet(&self, verb: &Verb, stretch: Duration) {
        self.with(verb, |kept| kept.quiet.observe(stretch.as_secs_f64()));
    }

    /// A call of `verb` ran for `took`, start to end.
    pub fn ran(&self, verb: &Verb, took: Duration) {
        self.with(verb, |kept| kept.ran.observe(took.as_secs_f64()));
    }

    /// The longest quiet stretch `verb` has had in its recent history; `None` before it has one.
    pub fn longest_quiet(&self, verb: &Verb) -> Option<Duration> {
        self.quantile(verb, |kept| &kept.quiet)
    }

    /// The longest `verb` has run in its recent history; `None` before it has one.
    pub fn longest_run(&self, verb: &Verb) -> Option<Duration> {
        self.quantile(verb, |kept| &kept.ran)
    }

    fn quantile(&self, verb: &Verb, of: impl FnOnce(&Kept) -> &Window) -> Option<Duration> {
        let whole = Fraction::of(1.0)?;
        let verbs = self.verbs.lock();
        match of(verbs.get(verb)?).quantile(whole) {
            Measured::Value(secs) => Duration::try_from_secs_f64(secs).ok(),
            Measured::Unmeasured => None,
        }
    }
}

#[cfg(test)]
mod tests;
