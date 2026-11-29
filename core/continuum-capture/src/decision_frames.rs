//! A decider's decisions as frames in its own capture log (docs/architecture/SELECTION.md; Codex, 2026-11-29:
//! continuum-capture owns the durable decision record; issuance and completion are recorded at their boundaries, under
//! one decision id; readers share a typed descriptor of the recorded interval).
//!
//! - [`DecisionFrames`] is the decider's capture sink (`continuum_sage::decide::capture::Sink`): each `Issued` and
//!   `Terminal` event is a frame (a MessagePack header, the bulk as byte runs) delivered through the capture writer,
//!   its slot reserved first so it cannot be displaced. [`DecisionFrames::seal`] closes a recorded window with a window
//!   frame: its bounds on the capture's clock and how many events it lost.
//! - [`read`] scans the log, across its generations (a rotation is a new generation), into [`RecordedWindow`]s: the
//!   events between two seals. A window is replayable only when nothing in it was lost; events after the last seal are
//!   unsealed (no boundary) and never replayable.
//! - A recorded event is a `Boundary`, so `continuum_sage::decide::capture::at_cutoff` replays a recorded window exactly
//!   as it replays live events: one rule.

use std::time::{Duration, Instant};

use continuum_base::capture::{At, CaptureSink};
use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use continuum_sage::decide::capture::{Boundary, DecisionEvent, Side};
use continuum_sage::decide::{DecisionId, UseCase, Verdict};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

use crate::capture_log::{self, CaptureRecord, LogError};
use crate::capture_writer::Delivery;
use crate::frame::{FrameError, FrameKind};

/// A verdict as recorded: the hot type's static strings held as owned ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RecordedVerdict<A> {
    Vacant,
    Forced(A),
    Chosen { action: A, expected: Option<f64> },
    Refused { action: A, index: usize },
    Deferred { condition: String, have: f64, need: f64 },
}

impl<A: Copy> RecordedVerdict<A> {
    fn of(verdict: Verdict<A>) -> Self {
        match verdict {
            Verdict::Vacant => Self::Vacant,
            Verdict::Forced(action) => Self::Forced(action),
            Verdict::Chosen { action, expected } => Self::Chosen { action, expected },
            Verdict::Refused { action, index } => Self::Refused { action, index },
            Verdict::Deferred(why) => Self::Deferred { condition: why.condition.to_owned(), have: why.have, need: why.need },
        }
    }
}

/// An issued decision as recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedIssue<S, A> {
    pub decision: u64,
    pub situation: S,
    pub verdict: RecordedVerdict<A>,
    pub policy: String,
    pub parameters: u64,
    /// Each input the decision read, at its revision.
    pub read: Vec<(String, u64)>,
}

/// One recorded boundary of one decision.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedEvent<S, A, O> {
    Issued(RecordedIssue<S, A>),
    Terminal { decision: u64, outcome: O },
}

impl<S, A, O> Boundary for RecordedEvent<S, A, O> {
    type Issue = RecordedIssue<S, A>;
    type Outcome = O;
    fn decision(&self) -> DecisionId {
        match self {
            Self::Issued(issue) => DecisionId(issue.decision),
            Self::Terminal { decision, .. } => DecisionId(*decision),
        }
    }
    fn boundary(&self) -> Side<'_, RecordedIssue<S, A>, O> {
        match self {
            Self::Issued(issue) => Side::Issued(issue),
            Self::Terminal { outcome, .. } => Side::Terminal(outcome),
        }
    }
}

/// A decision frame's header: when the event happened on the capture's clock, since it began.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Stamp {
    at: Duration,
}

/// A window frame: the recorded window's index, its bounds on the capture's clock and the events it lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowHead {
    pub index: u64,
    pub from: Duration,
    pub to: Duration,
    pub dropped: u64,
}

/// The window being recorded.
#[derive(Debug, Clone, Copy)]
struct Open {
    index: u64,
    from: Duration,
    dropped: u64,
}

/// The lane's decision log's owner: one fixed id, so its log is found across restarts.
pub const LANE_OWNER: Uuid = Uuid::from_u128(0x6c61_6e65_2d64_6563_6973_696f_6e73_0001); // "lane-decisions" + 1, fixed

/// A recorded window's length: the plan's measurement window (CLAUDE.md, rule 3: exact 15-minute windows).
pub const WINDOW: std::num::NonZeroU64 = std::num::NonZeroU64::MIN.saturating_add(899); // 900 s

/// A decider's capture sink that writes frames to its owner's decision log, in windows of a fixed length on its clock:
/// the first event past a window's end seals it at that end, so every sealed window is exactly one length long (the
/// plan's measurement rule: exact 15-minute windows), with no timer.
pub struct DecisionFrames {
    delivery: Delivery,
    owner: Uuid,
    origin: Instant,
    window: std::num::NonZeroU64,
    open: parking_lot::Mutex<Open>,
}

fn since(origin: Instant, happened: Instant) -> Duration {
    happened.saturating_duration_since(origin)
}

impl DecisionFrames {
    /// A sink delivering to `owner`'s decision log in windows of `window` seconds, its clock beginning now.
    pub fn new(delivery: Delivery, owner: Uuid, window: std::num::NonZeroU64) -> Self {
        Self { delivery, owner, origin: Instant::now(), window, open: parking_lot::Mutex::new(Open { index: 0, from: Duration::ZERO, dropped: 0 }) }
    }

    fn deliver(&self, kind: FrameKind, header: Vec<u8>, runs: Vec<std::sync::Arc<[u8]>>) {
        let record = CaptureRecord { owner: self.owner, kind, header, runs, captured_at_ms: 0 };
        match self.delivery.reserve::<1>() {
            Ok([slot]) => self.delivery.deliver(record, slot),
            Err(_) => self.open.lock().dropped += 1, // no room in the writer's window: lost, and counted against this window
        }
    }

    fn event(&self, happened: Instant, kind: FrameKind, body: Result<Vec<u8>, rmp_serde::encode::Error>) {
        let at = since(self.origin, happened);
        self.roll(at);
        match (rmp_serde::to_vec(&Stamp { at }), body) {
            (Ok(header), Ok(body)) => self.deliver(kind, header, vec![body.into()]),
            _ => self.open.lock().dropped += 1, // an event that did not encode is lost, and counted against its window
        }
    }

    /// An event at `at` past the open window's end seals it at that end; the next window is the one holding `at`
    /// (windows with no events in a quiet stretch are not written: nothing happened in them).
    fn roll(&self, at: Duration) {
        let length = Duration::from_secs(self.window.get());
        let mut open = self.open.lock();
        let end = open.from + length;
        if at < end {
            return;
        }
        let into = Duration::from_nanos((at.as_nanos() % length.as_nanos()) as u64); // cold: once a window; under one window's nanoseconds
        let head = WindowHead { index: open.index, from: open.from, to: end, dropped: open.dropped };
        *open = Open { index: open.index + 1, from: at - into, dropped: 0 };
        drop(open);
        self.write_seal(head);
    }

    /// Close the window being recorded at `now`, early (a stop): a window frame with its bounds and what it lost; the
    /// next begins here. A window sealed early is shorter than the length; a reader comparing windows sees its bounds.
    pub fn seal(&self, now: Instant) {
        let to = since(self.origin, now);
        let mut open = self.open.lock();
        let head = WindowHead { index: open.index, from: open.from, to, dropped: open.dropped };
        *open = Open { index: open.index + 1, from: to, dropped: 0 };
        drop(open);
        self.write_seal(head);
    }

    fn write_seal(&self, head: WindowHead) {
        match rmp_serde::to_vec(&head) {
            Ok(header) => self.deliver(FrameKind::DecisionWindow, header, Vec::new()),
            Err(_) => {
                // a window frame that did not encode leaves its window unsealed: never replayable, as it must be
                continuum_base::probe!(class = "capture.decision.window_unsealed", owner = %self.owner, index = head.index, "a recorded window's seal did not encode");
            }
        }
    }
}

impl<U> CaptureSink<DecisionEvent<U>> for DecisionFrames
where
    U: UseCase,
    U::Situation: Serialize,
    U::Action: Serialize,
    U::Outcome: Serialize,
{
    fn record(&self, happened: Instant, event: DecisionEvent<U>) {
        match event {
            DecisionEvent::Issued(issue) => {
                let recorded = RecordedIssue {
                    decision: issue.id.0,
                    situation: issue.situation,
                    verdict: RecordedVerdict::of(issue.verdict),
                    policy: issue.policy.name.to_owned(),
                    parameters: issue.policy.parameters,
                    read: issue.read.iter().map(|read| (read.topic.0.to_owned(), read.through)).collect(),
                };
                self.event(happened, FrameKind::DecisionIssued, rmp_serde::to_vec(&recorded));
            }
            DecisionEvent::Terminal { id, outcome } => {
                self.event(happened, FrameKind::DecisionTerminal, rmp_serde::to_vec(&(id.0, outcome)));
            }
        }
    }

    fn missed(&self, count: u64) {
        self.open.lock().dropped += count;
    }
}

/// The events between two seals: the typed descriptor of one recorded interval.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedWindow<S, A, O> {
    pub head: WindowHead,
    pub events: Vec<(At, RecordedEvent<S, A, O>)>,
}

impl<S, A, O> RecordedWindow<S, A, O> {
    /// Replayable only when nothing in it was lost.
    pub fn replayable(&self) -> bool {
        self.head.dropped == 0
    }

    /// Its cutoff: the moment it was sealed.
    pub fn cutoff(&self) -> At {
        At::from_origin(self.head.to)
    }
}

/// A decision log read back: its sealed windows in order, and the events after the last seal (no boundary: never
/// replayable).
#[derive(Debug, Clone, PartialEq)]
pub struct Recording<S, A, O> {
    pub windows: Vec<RecordedWindow<S, A, O>>,
    pub unsealed: Vec<(At, RecordedEvent<S, A, O>)>,
}

/// Why a decision log could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Log(#[from] LogError),
    #[error(transparent)]
    Frame(#[from] FrameError),
}

fn body<T: DeserializeOwned>(runs: &[&[u8]]) -> Result<T, FrameError> {
    let bytes = runs.first().ok_or(FrameError::Short { needed: 1, available: 0 })?;
    Ok(rmp_serde::from_slice(bytes)?)
}

/// `owner`'s decision log under `class`, every generation, as recorded windows.
pub fn read<S: DeserializeOwned, A: DeserializeOwned, O: DeserializeOwned>(class: &ClassWriter, owner: Uuid) -> Result<Recording<S, A, O>, ReadError> {
    let mut recording = Recording { windows: Vec::new(), unsealed: Vec::new() };
    let mut failed: Option<FrameError> = None;
    capture_log::scan(&class.owned_by(owner), |_, frame| {
        if failed.is_some() {
            return;
        }
        let decoded = (|| -> Result<(), FrameError> {
            match frame.kind {
                FrameKind::DecisionIssued => {
                    let stamp: Stamp = frame.header()?;
                    recording.unsealed.push((At::from_origin(stamp.at), RecordedEvent::Issued(body(&frame.runs)?)));
                }
                FrameKind::DecisionTerminal => {
                    let stamp: Stamp = frame.header()?;
                    let (decision, outcome): (u64, O) = body(&frame.runs)?;
                    recording.unsealed.push((At::from_origin(stamp.at), RecordedEvent::Terminal { decision, outcome }));
                }
                FrameKind::DecisionWindow => {
                    let head: WindowHead = frame.header()?;
                    let events = std::mem::take(&mut recording.unsealed);
                    recording.windows.push(RecordedWindow { head, events });
                }
                kind @ (FrameKind::Submitted | FrameKind::Terminal | FrameKind::Incomplete) => return Err(FrameError::UnknownKind(kind as u8)),
            }
            Ok(())
        })();
        if let Err(error) = decoded {
            failed = Some(error);
        }
    })?;
    match failed {
        Some(error) => Err(error.into()),
        None => Ok(recording),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use continuum_sage::decide::capture::{at_cutoff, Sink, Standing};
    use continuum_sage::decide::{DecisionId, Decided, Decider, Measured};
    use continuum_sage::frame::fit::{self, Action, Fit, Offer, Outcome, Situation};
    use continuum_sage::place::Bytes;

    use super::*;

    type Window = RecordedWindow<Situation, Action, Outcome>;

    fn situation() -> Situation {
        let offer = Offer { level: 0, unit: 64, time: Duration::from_millis(10), scratch: Bytes(800), loss: Measured::Value(0.0) };
        Situation { offers: vec![offer], time: Duration::from_millis(20), room: Bytes(400), freeable: Bytes(500), moves: Measured::Value(Duration::from_millis(5)), ours: std::num::NonZeroU64::new(4_000).expect("test: not zero"), bound: Duration::from_secs(1), revision: 7 } // expect: a literal
    }

    fn served(loss: Measured<f64>) -> Outcome {
        Outcome { waited: Duration::from_millis(100), loss, redecided: 0, bound: Duration::from_secs(1) }
    }

    // what this catches: a window sealed by a timer or by whoever calls next, so windows differ in length and a
    // comparison of two windows compares unequal spans; or a quiet stretch that writes empty windows. Events at 10 s,
    // 70 s and 250 s with 60 s windows: the second event seals [0, 60) exactly at 60, the third seals [60, 120) at 120
    // and opens [240, 300); the quiet [120, 240) writes nothing.
    #[test]
    fn windows_seal_at_exact_boundaries_on_the_first_event_past_them() {
        let dir = tempfile::tempdir().expect("test: dir"); // expect: a temp dir
        let class = crate::capture::fixture_class(dir.path());
        let owner = Uuid::new_v4();
        let frames = DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, std::num::NonZeroU64::new(60).expect("test: not zero")); // expect: a literal
        let terminal = |decision| DecisionEvent::<Fit>::Terminal { id: DecisionId(decision), outcome: served(Measured::Value(0.0)) };
        for (decision, seconds) in [(1, 10), (2, 70), (3, 250)] {
            frames.record(frames.origin + Duration::from_secs(seconds), terminal(decision));
        }
        let recording = read::<Situation, Action, Outcome>(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let bounds: Vec<(u64, Duration, Duration)> = recording.windows.iter().map(|w| (w.head.index, w.head.from, w.head.to)).collect();
        assert_eq!(bounds, vec![(0, Duration::ZERO, Duration::from_secs(60)), (1, Duration::from_secs(60), Duration::from_secs(120))]);
        assert_eq!(recording.windows.iter().map(|w| w.events.len()).collect::<Vec<_>>(), vec![1, 1]);
        assert_eq!(recording.unsealed.len(), 1, "the event at 250 s is in the open [240, 300) window");
    }

    // what this catches (Codex, 2026-11-29): a durable decision capture that loses a decision still running at a
    // window's end, leaks a later outcome into that window, cannot be read back across a file rotation, or lets a window
    // with a lost event or no seal pass for replayable. Issue A, issue B, close B unmeasured, seal; close A, rotate the
    // log, seal; a window that lost an event, sealed; one more event, unsealed. Read back from disk: the first window at
    // its cutoff shows A pending and B terminal-unmeasured; the second, after the rotation, carries A in; the third is
    // not replayable; the last event is unsealed.
    #[test]
    fn a_recorded_decision_log_reads_back_each_window_as_the_decider_saw_it() {
        let dir = tempfile::tempdir().expect("test: dir"); // expect: a temp dir
        let class = crate::capture::fixture_class(dir.path());
        let owner = Uuid::new_v4();
        let frames = Arc::new(DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, std::num::NonZeroU64::new(3_600).expect("test: not zero"))); // expect: a literal; an hour: no window ends during the test
        let sink: Sink<Fit> = Arc::clone(&frames) as Sink<Fit>;
        let mut decider = Decider::new(fit::algorithms().and_then(|a| a.create("baseline")).expect("test: registered"), fit::DECISIONS).capturing(sink); // expect: the registry's own name
        let s = situation();
        let (Decided::Act(a, _), Decided::Act(b, _)) = (decider.decide(&s, &[]), decider.decide(&s, &[])) else { return };
        assert!(decider.outcome(b, served(Measured::Unmeasured)).is_some());
        frames.seal(Instant::now());
        assert!(decider.outcome(a, served(Measured::Value(0.0))).is_some(), "A closes after the first window ended");
        assert!(crate::capture_log::roll_open() >= 1, "the log rotates to a new generation mid-recording");
        frames.seal(Instant::now());
        let Decided::Act(c, _) = decider.decide(&s, &[]) else { return };
        <DecisionFrames as CaptureSink<DecisionEvent<Fit>>>::missed(&frames, 1);
        assert!(decider.outcome(c, served(Measured::Value(0.0))).is_some());
        frames.seal(Instant::now());
        let Decided::Act(_, _) = decider.decide(&s, &[]) else { return };

        let recording = read::<Situation, Action, Outcome>(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let windows: &[Window] = &recording.windows;
        assert_eq!(windows.len(), 3, "three sealed windows, across the rotation");
        fn at(window: &Window) -> Vec<(continuum_sage::decide::DecisionId, Standing<'_, RecordedIssue<Situation, Action>, Outcome>)> {
            at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff())
        }

        let first = at(&windows[0]);
        assert!(windows[0].replayable());
        assert!(matches!(first.as_slice(), [(ia, Standing::Pending(_)), (ib, Standing::Terminal(_, outcome))] if *ia == a && *ib == b && outcome.loss == Measured::Unmeasured), "A pending, B terminal-unmeasured: {first:?}");
        let second = at(&windows[1]);
        assert!(windows[1].replayable());
        assert!(matches!(second.as_slice(), [(ia, Standing::CarriedIn(_))] if *ia == a), "the second window carries A in: {second:?}");
        assert!(!windows[2].replayable(), "a window that lost an event is not replayable");
        assert_eq!(recording.unsealed.len(), 1, "an event after the last seal has no boundary: unsealed");
    }
}
