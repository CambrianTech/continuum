//! What the engine thread is doing and since when, and the part that says so when one piece of work outlasts every
//! piece of its kind before it.
//!
//! The thread that would report a fault is the one that is stuck: a device call that never returns refuses nothing, so
//! the engine's state stays Ready and serving reads a healthy engine (the M5, 2026-12-17 09:22Z: a residency request
//! never returned and every mind was silent for hours with no alarm). So the thread says what it began ([`Work`]), and
//! [`Overrun`], on its own worker, judges it. There is no limit to choose: the measure is the longest this engine has
//! taken over that kind of work. Each time a piece passes it, or doubles what was last said, it is said once; a piece
//! that then ends becomes the new longest. It reports and stops nothing: a second engine beside a stuck one would load
//! the model twice.

use std::time::{Duration, Instant};

use continuum_flow::dataflow::{Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Component, Ctx, Key, Source, State, StateReader, Taken, Wiring};

use super::Submission;

/// What the engine thread is doing.
pub const ENGINE_WORK: TopicName = TopicName("engine/work");

/// The kinds of work the thread does, each judged against its own history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/health/Doing.ts")]
pub enum Doing {
    /// Making its context and resuming minds.
    Starting,
    /// Waiting for a submission: it may wait for ever.
    Waiting,
    /// Taking in a turn, a lesson or a changed need.
    Admitting,
    Learning,
    /// One piece of a prompt, its mind's switch included.
    Prefill,
    /// One token of one or more minds, the switch included.
    Decode,
    /// Ending its turns and keeping its minds: a stop's suspend, or the end of the engine.
    Stopping,
}

impl Doing {
    const KINDS: usize = Self::Stopping as usize + 1;

    /// What taking in `submission` is. A suspend writes every mind to disk, so it is never judged by how long a turn
    /// took to admit, nor leaves its own time as the measure for one (Sahar's review of #6433).
    pub(super) fn taking(submission: &Submission) -> Self {
        match submission {
            Submission::Suspend(_) => Self::Stopping,
            Submission::Turn(_) | Submission::Learning(_) | Submission::NeedsChanged => Self::Admitting,
        }
    }
}

/// One piece of work: what, since when, and the longest any finished piece of its kind took (of any kind, before one of
/// its own finished; `None` before any did).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub doing: Doing,
    pub since: Instant,
    pub longest: Option<Duration>,
}

impl Work {
    /// How long it has run past the longest before it: `None` while it has not, or nothing says what long is.
    pub fn outlasted(&self, now: Instant) -> Option<Duration> {
        if self.doing == Doing::Waiting {
            return None;
        }
        let ran = now.saturating_duration_since(self.since);
        self.longest.filter(|longest| ran > *longest).map(|_| ran)
    }
}

/// The engine thread's own account of its work: said at every change, kept nowhere else.
pub(super) struct Busy {
    state: State<Work>,
    longest: [Option<Duration>; Doing::KINDS],
}

impl Busy {
    pub(super) fn on(bus: &continuum_sage::component::Bus, key: Key) -> Result<Self, Taken> {
        let source = Source::on(bus, ENGINE_WORK, key, "persona-engine-work")?;
        Ok(Self { state: State::of(source, Work { doing: Doing::Starting, since: Instant::now(), longest: None }), longest: [None; Doing::KINDS] })
    }

    pub(super) fn reader(&self) -> StateReader<Work> {
        self.state.reader()
    }

    /// The piece it was on has ended and `doing` begins.
    pub(super) fn begin(&mut self, doing: Doing) {
        self.begin_at(doing, Instant::now());
    }

    fn begin_at(&mut self, doing: Doing, now: Instant) {
        let ended = self.state.now();
        // waiting is no work: how long it lasted says nothing of how long work takes
        if ended.doing != Doing::Waiting {
            let took = now.saturating_duration_since(ended.since);
            let longest = &mut self.longest[ended.doing as usize];
            *longest = (*longest).max(Some(took));
        }
        let longest = self.longest[doing as usize].or_else(|| self.longest.iter().flatten().max().copied());
        self.state.replace(Work { doing, since: now, longest });
    }
}

impl Drop for Busy {
    /// The thread has ended: nothing runs any more.
    fn drop(&mut self) {
        self.begin(Doing::Waiting);
    }
}

/// What wakes it: new work, read from the engine's state where it is judged, or the time one piece was to be judged again.
pub(super) enum Wake {
    Began,
    Judge,
}

impl From<Snapshot<Work>> for Wake {
    fn from(_: Snapshot<Work>) -> Self {
        Wake::Began
    }
}

/// Judges the work the engine thread is on.
pub(super) struct Overrun {
    key: Key,
    work: StateReader<Work>,
    /// Whether a time to judge is set: one at a time, so a step costs it no alarm.
    set: bool,
    /// The piece last said to have outlasted the rest, and how long it had run by then.
    said: Option<(Work, Duration)>,
}

/// What judging the work now comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judged {
    /// Nothing to judge: it waits, or nothing has finished to judge it by.
    Nothing,
    /// Judge again after this long.
    Later(Duration),
    /// It outlasted every one before it, or doubled what was last said of it: say so, and judge again after this long.
    Say { ran: Duration, again: Duration },
}

fn judge(work: &Work, said: Option<(Work, Duration)>, now: Instant) -> Judged {
    let (Some(longest), false) = (work.longest, work.doing == Doing::Waiting) else { return Judged::Nothing };
    let ran = now.saturating_duration_since(work.since);
    let due = match said {
        Some((of, at)) if of == *work => at.saturating_mul(2),
        Some(_) | None => longest,
    };
    match due.checked_sub(ran) {
        Some(left) if !left.is_zero() => Judged::Later(left),
        Some(_) | None => Judged::Say { ran, again: ran },
    }
}

impl Overrun {
    pub(super) fn of(busy: &Busy, key: Key) -> Self {
        Self { key, work: busy.reader(), set: false, said: None }
    }
}

impl Component for Overrun {
    type Input = Wake;
    const NAME: &'static str = "engine-overrun";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Work>(ENGINE_WORK, self.key);
    }

    async fn handle(&mut self, wake: Wake, ctx: &mut Ctx<Self>) {
        match wake {
            Wake::Judge => self.set = false,
            Wake::Began => {
                let now = self.work.now();
                if let Some((of, _)) = self.said.take_if(|(of, _)| *of != *now) {
                    continuum_base::probe!(class = "persona.engine.overrun_ended", doing = ?of.doing,
                        took_ms = now.since.saturating_duration_since(of.since).as_millis() as u64, "the engine's long work ended");
                }
                if self.set {
                    return;
                }
            }
        }
        let work = *self.work.now();
        let again = match judge(&work, self.said, Instant::now()) {
            Judged::Nothing => return,
            Judged::Later(left) => left,
            Judged::Say { ran, again } => {
                self.said = Some((work, ran));
                continuum_base::probe!(class = "persona.engine.overrun", doing = ?work.doing, ran_ms = ran.as_millis() as u64,
                    longest_ms = work.longest.map(|longest| longest.as_millis() as u64),
                    "the engine has been on one piece of work longer than on any of its kind before it");
                again
            }
        };
        self.set = true;
        ctx.after(Key::ONE, again, Wake::Judge);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    // what this catches (the M5, 2026-12-17 09:22Z): a step that never returns, silent because only a returned refusal
    // was heard. It is said once past its kind's longest, then at each doubling, never at every look.
    #[test]
    fn work_that_never_ends_is_said_past_the_longest_before_it_and_at_each_doubling() {
        let began = Instant::now();
        let work = Work { doing: Doing::Prefill, since: began, longest: Some(secs(7)) };
        assert_eq!(judge(&work, None, began + secs(3)), Judged::Later(secs(4)));
        assert_eq!(judge(&work, None, began + secs(7)), Judged::Say { ran: secs(7), again: secs(7) });
        let said = Some((work, secs(7)));
        assert_eq!(judge(&work, said, began + secs(10)), Judged::Later(secs(4)));
        assert_eq!(judge(&work, said, began + secs(14)), Judged::Say { ran: secs(14), again: secs(14) });
        // another piece is judged by its kind, not by what was said of the last
        let next = Work { since: began + secs(20), ..work };
        assert_eq!(judge(&next, said, began + secs(21)), Judged::Later(secs(6)));
    }

    // what this catches: an engine with no turn called stuck, or work judged with nothing finished to judge it by
    #[test]
    fn waiting_is_never_long_and_the_first_work_is_not_judged() {
        let began = Instant::now();
        for work in [Work { doing: Doing::Waiting, since: began, longest: Some(secs(1)) }, Work { doing: Doing::Decode, since: began, longest: None }] {
            assert_eq!(judge(&work, None, began + secs(9_000)), Judged::Nothing);
            assert_eq!(work.outlasted(began + secs(9_000)), None);
        }
    }

    // what this catches: a long wait read as a long step, or one kind judged by another's history once it has its own
    #[test]
    fn each_kind_keeps_its_own_longest_and_a_wait_counts_for_none() {
        let mut busy = Busy::on(&continuum_sage::component::Bus::new(), Key::ONE).expect("test: the first claim");
        let reader = busy.reader();
        let t = reader.now().since;
        busy.begin_at(Doing::Waiting, t + secs(30)); // started in 30 s
        busy.begin_at(Doing::Prefill, t + secs(900));
        assert_eq!(reader.now().longest, Some(secs(30)), "no prefill yet: judged by what did finish");
        busy.begin_at(Doing::Decode, t + secs(906));
        busy.begin_at(Doing::Prefill, t + secs(907));
        assert_eq!(reader.now().longest, Some(secs(6)));
        busy.begin_at(Doing::Decode, t + secs(909));
        assert_eq!(reader.now().longest, Some(secs(1)));
    }

    // what this catches: a stop that saves every mind counted as admitting work, so a slow stop is reported as a slow
    // admission and every later admission is judged by how long a stop takes
    #[test]
    fn a_suspend_is_stopping_and_never_admitting() {
        let (reply, _stopped) = tokio::sync::oneshot::channel();
        assert_eq!(Doing::taking(&Submission::Suspend(reply)), Doing::Stopping);
        assert_eq!(Doing::taking(&Submission::NeedsChanged), Doing::Admitting);
    }

    // what this catches: the part not hearing the thread, so a stuck engine is judged by nobody
    #[tokio::test]
    async fn the_part_sets_its_time_from_the_work_it_hears() {
        let bus = continuum_sage::component::Bus::new();
        let mut busy = Busy::on(&bus, Key::ONE).expect("test: the first claim");
        let mut part = bus.reader::<continuum_sage::component::Telemetry>(continuum_sage::component::TELEMETRY, continuum_sage::component::presence_key(Overrun::NAME));
        let _running = continuum_sage::component::start(Overrun::of(&busy, Key::ONE), &bus, continuum_flow::dataflow::OwnerId(uuid::Uuid::nil()), 0);
        busy.begin(Doing::Decode);
        // the first judged piece (its longest is the start's microseconds) comes due by itself: more inputs than it was told
        part.wait_for(|t| t.handled >= 3).await.expect("test: the part lives");
    }
}
