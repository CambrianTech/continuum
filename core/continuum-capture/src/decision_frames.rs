//! A decider's decisions as frames in its own capture log (docs/architecture/SELECTION.md; Codex, 2026-11-29:
//! continuum-capture owns the durable decision record; issuance and completion are recorded at their boundaries, under
//! one decision key; readers share a typed descriptor of the recorded interval).
//!
//! - [`DecisionFrames`] is a decider's `DecisionSink`: each issue and each outcome is a frame (a MessagePack header, the
//!   body as one byte run) delivered through the capture writer. It writes straight from the decider's borrowed record:
//!   static names are written as the borrowed strings they are, the revisions read as the record's own slice; nothing is
//!   copied or converted to be written (Joel, 2026-11-29). Its place in the writer's window is reserved before anything
//!   is encoded, and a refused place is counted against the window holding the event.
//! - One writer orders a sink's frames: the roll to a new window, the reservation, the encoding and the delivery happen
//!   under one lock, so no event lands on the wrong side of a seal (Codex on c79ed4ffaf).
//! - Every frame's header names the sink's session (a process's sink) and its time on that session's clock; a decision's
//!   key within the session is its decider's run and its id, so a rebuilt decider and a restarted process never
//!   collide (Codex on c79ed4ffaf).
//! - [`read`] scans the log, across its generations (a rotation is a new generation), into each session's sealed
//!   [`RecordedWindow`]s and its unsealed tail. A window is replayable only when it lost nothing and every event in it
//!   lies inside its bounds (a seal that was itself lost merges two windows; this refuses the merge).
//! - A recorded event is a `Boundary`, so `continuum_sage::decide::capture::at_cutoff` replays a recorded window by the
//!   one rule.

use std::time::{Duration, Instant};

use continuum_base::capture::At;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;
use continuum_sage::decide::capture::{Boundary, DecisionSink, Key, Run, Side};
use continuum_sage::decide::{DecisionId, Record, UseCase};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use uuid::Uuid;

use crate::capture_log::{self, CaptureRecord, LogError};
use crate::capture_writer::Delivery;
use crate::frame::{FrameError, FrameKind};

/// The lane's decision log's owner: one fixed id, so its log is found across restarts.
pub const LANE_OWNER: Uuid = Uuid::from_u128(0x6c61_6e65_2d64_6563_6973_696f_6e73_0001); // "lane-decisions" + 1, fixed

/// A decider's log's horizon: the history its retention keeps whatever the pressure, two records (an issue and an
/// outcome) for each of the `decisions` the decider is judged over (its own declared count: a replay's and a race's window),
/// the window seals among them counted too (Joel, 2026-11-29: a log takes care of its own disk, so it fits any hardware).
pub fn horizon(owner: Uuid, decisions: std::num::NonZeroUsize) -> crate::capture_pool::Horizon {
    crate::capture_pool::Horizon { owner, need: crate::capture_pool::Need::Records(2 * decisions.get() as u64) }
}

/// A recorded window's length: the plan's measurement window (CLAUDE.md, rule 3: exact 15-minute windows).
pub const WINDOW: std::num::NonZeroU64 = std::num::NonZeroU64::MIN.saturating_add(899); // 900 s

/// An issue as written: borrowed from the decider's record.
#[derive(Serialize)]
struct IssueOut<'r, S, V, P, R> {
    run: u64,
    decision: u64,
    situation: &'r S,
    verdict: &'r V,
    policy: &'r P,
    read: &'r [R],
}

/// Why a decision was deferred, as read back.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecordedDeferred {
    pub condition: String,
    pub have: f64,
    pub need: f64,
}

/// A verdict as read back (written as `continuum_sage::decide::Verdict` is: same variants, same order).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub enum RecordedVerdict<A> {
    Vacant,
    Forced(A),
    Chosen { action: A, expected: Option<f64> },
    Refused { action: A, index: usize },
    Deferred(RecordedDeferred),
}

/// The chooser as read back (written as `PolicyId`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecordedPolicy {
    pub name: String,
    pub parameters: u64,
}

/// An input the decision read, as read back (written as `InputRevision`: its topic's name and the revision).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecordedRead {
    pub topic: String,
    pub through: u64,
}

/// An issued decision as read back.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecordedIssue<S, A> {
    pub run: u64,
    pub decision: u64,
    pub situation: S,
    pub verdict: RecordedVerdict<A>,
    pub policy: RecordedPolicy,
    pub read: Vec<RecordedRead>,
}

/// One recorded boundary of one decision.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedEvent<S, A, O> {
    Issued(RecordedIssue<S, A>),
    Terminal { run: u64, decision: u64, outcome: O },
}

impl<S, A, O> Boundary for RecordedEvent<S, A, O> {
    type Issue = RecordedIssue<S, A>;
    type Outcome = O;
    fn key(&self) -> Key {
        match self {
            Self::Issued(issue) => Key { run: Run(issue.run), id: DecisionId(issue.decision) },
            Self::Terminal { run, decision, .. } => Key { run: Run(*run), id: DecisionId(*decision) },
        }
    }
    fn boundary(&self) -> Side<'_, RecordedIssue<S, A>, O> {
        match self {
            Self::Issued(issue) => Side::Issued(issue),
            Self::Terminal { outcome, .. } => Side::Terminal(outcome),
        }
    }
}

/// A decision frame's header: the session that wrote it and when the event happened on its clock.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Stamp {
    session: u64,
    at: Duration,
}

/// A window frame: its session, its index there, its bounds on that session's clock and the events it lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowHead {
    pub session: u64,
    pub index: u64,
    pub from: Duration,
    pub to: Duration,
    pub dropped: u64,
}

/// The window being recorded, and the runs handed out.
#[derive(Debug, Clone, Copy)]
struct Open {
    index: u64,
    from: Duration,
    dropped: u64,
    runs: u64,
}

/// A decider's sink that writes frames to its owner's decision log, in windows of a fixed length on its clock:
/// the first event past a window's end seals it at that end, so every sealed window is exactly one length long (the
/// plan's measurement rule: exact 15-minute windows), with no timer.
pub struct DecisionFrames {
    delivery: Delivery,
    owner: Uuid,
    session: u64,
    origin: Instant,
    window: std::num::NonZeroU64,
    /// Its clock: `Instant::now`, or a test's.
    now: fn() -> Instant,
    /// The one writer: held from the roll through the delivery, so frames reach the log in the order they happened.
    open: parking_lot::Mutex<Open>,
}

fn since(origin: Instant, happened: Instant) -> Duration {
    happened.saturating_duration_since(origin)
}

/// A frame's encoded header and body, written into the record's own buffers, or why it was not.
type Encoded = Result<(Vec<u8>, Vec<u8>), Unwritten>;

/// Why a decision frame was not written: it is lost, and counted against its window.
#[derive(Debug, thiserror::Error)]
enum Unwritten {
    #[error("its header did not encode: {0}")]
    Encode(rmp_serde::encode::Error),
    #[error("it did not pack: {0:?}")]
    Pack(continuum_sage::decide::packed::Unpackable),
}

impl From<rmp_serde::encode::Error> for Unwritten {
    fn from(error: rmp_serde::encode::Error) -> Self {
        Self::Encode(error)
    }
}

impl From<continuum_sage::decide::packed::Unpackable> for Unwritten {
    fn from(refused: continuum_sage::decide::packed::Unpackable) -> Self {
        Self::Pack(refused)
    }
}

impl DecisionFrames {
    /// A sink delivering to `owner`'s decision log in windows of `window` seconds: a new session, its clock beginning now.
    pub fn new(delivery: Delivery, owner: Uuid, window: std::num::NonZeroU64) -> Self {
        Self::clocked(delivery, owner, window, Instant::now)
    }

    /// The same on clock `now` (a test's); its session begins at `now()`.
    fn clocked(delivery: Delivery, owner: Uuid, window: std::num::NonZeroU64, now: fn() -> Instant) -> Self {
        let session = Uuid::new_v4().as_u64_pair().0;
        Self { delivery, owner, session, origin: now(), window, now, open: parking_lot::Mutex::new(Open { index: 0, from: Duration::ZERO, dropped: 0, runs: 0 }) }
    }

    /// A new decider attaches: its run, unique in this session.
    fn next_run(&self) -> Run {
        let mut open = self.open.lock();
        open.runs += 1;
        Run(open.runs - 1)
    }

    /// Write one frame now: stamp it, roll, reserve, then encode, then deliver, all under the one writer, so the log's
    /// order is the order events happened, whoever produced them.
    fn write(&self, kind: FrameKind, encode: impl FnOnce(Stamp) -> Encoded) {
        let mut open = self.open.lock();
        let at = since(self.origin, (self.now)());
        self.roll(&mut open, at);
        let Ok([slot]) = self.delivery.reserve::<1>() else {
            open.dropped += 1; // no room in the writer's window: lost, counted against the window holding the event
            return;
        };
        match encode(Stamp { session: self.session, at }) {
            Ok((header, body)) => self.delivery.deliver(CaptureRecord { owner: self.owner, origin: crate::origin::Origin::Node, kind, header, runs: vec![body.into()], captured_at_ms: 0 }, slot),
            Err(unwritten) => {
                open.dropped += 1; // did not encode: lost, and counted; the unspent slot frees its place
                continuum_base::probe!(class = "capture.decision.unwritten", owner = %self.owner, why = %unwritten, "a decision frame was not written: lost, and counted against its window");
            }
        }
    }

    /// An event at `at` past the open window's end seals it at that end; the next window is the one holding `at`
    /// (windows with no events in a quiet stretch are not written: nothing happened in them).
    fn roll(&self, open: &mut Open, at: Duration) {
        let length = Duration::from_secs(self.window.get());
        let end = open.from + length;
        if at < end {
            return;
        }
        // whole windows since the open one began, anchored to its start (an early seal moves the grid; never the origin's)
        let windows = (at - open.from).as_nanos() / length.as_nanos(); // cold: once a window
        let next = open.from + Duration::from_nanos((windows * length.as_nanos()) as u64); // at most `at - from`, itself a Duration's nanoseconds
        debug_assert!(next <= at && at < next + length);
        let head = WindowHead { session: self.session, index: open.index, from: open.from, to: end, dropped: open.dropped };
        *open = Open { index: open.index + 1, from: next, dropped: 0, runs: open.runs };
        self.write_seal(head);
    }

    /// Close the window being recorded at `now`, early (a stop): a window frame with its bounds and what it lost; the
    /// next begins here. A window sealed early is shorter than the length; a reader comparing windows sees its bounds.
    pub fn seal(&self, now: Instant) {
        let to = since(self.origin, now);
        let mut open = self.open.lock();
        let head = WindowHead { session: self.session, index: open.index, from: open.from, to, dropped: open.dropped };
        *open = Open { index: open.index + 1, from: to, dropped: 0, runs: open.runs };
        self.write_seal(head);
    }

    /// Write a window frame; called with the writer held. A seal that cannot be written leaves its window to merge with
    /// the next, which the reader refuses (an event outside the merged window's bounds).
    fn write_seal(&self, head: WindowHead) {
        let Ok([slot]) = self.delivery.reserve::<1>() else {
            continuum_base::probe!(class = "capture.decision.window_unsealed", owner = %self.owner, index = head.index, "a recorded window's seal had no room");
            return;
        };
        match rmp_serde::to_vec(&head) {
            Ok(header) => self.delivery.deliver(CaptureRecord { owner: self.owner, origin: crate::origin::Origin::Node, kind: FrameKind::DecisionWindow, header, runs: Vec::new(), captured_at_ms: 0 }, slot),
            Err(_) => continuum_base::probe!(class = "capture.decision.window_unsealed", owner = %self.owner, index = head.index, "a recorded window's seal did not encode"),
        }
    }
}

impl<U> DecisionSink<U> for DecisionFrames
where
    U: UseCase,
    U::Situation: Serialize,
    U::Action: Serialize,
    U::Outcome: Serialize,
{
    fn begin(&self) -> Run {
        self.next_run()
    }

    fn issued(&self, run: Run, record: &Record<U>, situation: &U::Situation) {
        self.write(FrameKind::DecisionIssued, |stamp| {
            let issue = IssueOut { run: run.0, decision: record.id.0, situation, verdict: &record.verdict, policy: &record.policy, read: &record.read };
            Ok((rmp_serde::to_vec(&stamp)?, rmp_serde::to_vec(&issue)?))
        });
    }

    fn terminal(&self, run: Run, id: DecisionId, outcome: &U::Outcome) {
        self.write(FrameKind::DecisionTerminal, |stamp| Ok((rmp_serde::to_vec(&stamp)?, rmp_serde::to_vec(&(run.0, id.0, outcome))?)));
    }
}

/// A packed frame's header: the layout's version, the session that wrote it and when, little-endian, 18 bytes.
const PACKED_HEADER: usize = 2 + 8 + 8;

fn packed_header(version: u16, stamp: Stamp) -> Result<Vec<u8>, Unwritten> {
    let mut header = Vec::with_capacity(PACKED_HEADER);
    header.extend_from_slice(&version.to_le_bytes());
    header.extend_from_slice(&stamp.session.to_le_bytes());
    header.extend_from_slice(&u64::try_from(stamp.at.as_nanos()).map_err(|_| continuum_sage::decide::packed::Unpackable::Duration)?.to_le_bytes());
    Ok(header)
}

/// A packed header read back: (version, session, at).
fn packed_stamp(header: &[u8]) -> Result<(u16, u64, Duration), FrameError> {
    let short = || FrameError::Short { needed: PACKED_HEADER, available: header.len() };
    let version = header.get(0..2).and_then(|b| b.try_into().ok()).map(u16::from_le_bytes).ok_or_else(short)?;
    let session = header.get(2..10).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).ok_or_else(short)?;
    let at = header.get(10..18).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).ok_or_else(short)?;
    Ok((version, session, Duration::from_nanos(at)))
}

/// A decider's sink in its use case's fixed layout (decide::packed): each issue and outcome is written as the use case's
/// fixed little-endian fields at their declared sizes, under the same writer, windows and sessions as [`DecisionFrames`],
/// with nothing walked or encoded field by field (Joel, 2026-11-29).
pub struct PackedFrames(pub DecisionFrames);

impl<U: continuum_sage::decide::packed::Packed> DecisionSink<U> for PackedFrames {
    fn begin(&self) -> Run {
        self.0.next_run()
    }

    fn issued(&self, run: Run, record: &Record<U>, situation: &U::Situation) {
        use continuum_sage::decide::packed::{issue_bytes, pack_issue};
        self.0.write(FrameKind::PackedIssued, |stamp| {
            let mut body = Vec::with_capacity(issue_bytes::<U>());
            pack_issue(run, record, situation, &mut body)?;
            Ok((packed_header(U::VERSION, stamp)?, body))
        });
    }

    fn terminal(&self, run: Run, id: DecisionId, outcome: &U::Outcome) {
        use continuum_sage::decide::packed::{pack_terminal, terminal_bytes};
        self.0.write(FrameKind::PackedTerminal, |stamp| {
            let mut body = Vec::with_capacity(terminal_bytes::<U>());
            pack_terminal::<U>(run, id, outcome, &mut body)?;
            Ok((packed_header(U::VERSION, stamp)?, body))
        });
    }
}

/// The events between two seals of one session: the typed descriptor of one recorded interval.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedWindow<S, A, O> {
    pub head: WindowHead,
    pub events: Vec<(At, RecordedEvent<S, A, O>)>,
}

impl<S, A, O> RecordedWindow<S, A, O> {
    /// Replayable only when it lost nothing and every event lies inside its half-open bounds `[from, to)` (an event at `to`
    /// belongs to the next window; one before `from` means the
    /// seal before this one was lost, and two windows merged).
    pub fn replayable(&self) -> bool {
        let (from, to) = (At::from_origin(self.head.from), At::from_origin(self.head.to));
        self.head.dropped == 0 && self.events.iter().all(|(at, _)| *at >= from && *at < to)
    }

    /// Its cutoff: the moment it was sealed.
    pub fn cutoff(&self) -> At {
        At::from_origin(self.head.to)
    }
}

/// One session's recording: its sealed windows in order, and the events after its last seal (no boundary: never
/// replayable; a session that ended without sealing leaves them here, never in the next session's windows).
#[derive(Debug, Clone, PartialEq)]
pub struct Session<S, A, O> {
    pub id: u64,
    pub windows: Vec<RecordedWindow<S, A, O>>,
    pub unsealed: Vec<(At, RecordedEvent<S, A, O>)>,
}

/// A session whose packed decisions cannot be decoded by this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExcludedSession {
    pub id: u64,
    pub layout: u16,
    pub expected: u16,
}

/// A decision log read back in first-write order, with incompatible sessions reported separately.
#[derive(Debug, Clone, PartialEq)]
pub struct Recording<S, A, O> {
    pub sessions: Vec<Session<S, A, O>>,
    pub excluded: Vec<ExcludedSession>,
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

impl<S, A, O> Recording<S, A, O> {
    fn session(&mut self, id: u64) -> &mut Session<S, A, O> {
        let at = match self.sessions.iter().position(|session| session.id == id) {
            Some(at) => at,
            None => {
                self.sessions.push(Session { id, windows: Vec::new(), unsealed: Vec::new() });
                self.sessions.len() - 1
            }
        };
        &mut self.sessions[at]
    }
}

/// One decision event read from a frame: its session, its time there, and the event.
type Decoded<S, A, O> = (u64, Duration, RecordedEvent<S, A, O>);

/// `owner`'s decision log under `class`, every generation, as each session's recorded windows: the scan owns sessions
/// and seals; `decode` reads each decision frame of its own format, and refuses any other kind.
fn scan_decisions<S, A, O>(class: &ClassWriter, owner: Uuid, mut decode: impl FnMut(&crate::frame::FrameRef<'_>) -> Result<Decoded<S, A, O>, FrameError>) -> Result<Recording<S, A, O>, ReadError> {
    let mut recording = Recording { sessions: Vec::new(), excluded: Vec::new() };
    let mut failed: Option<FrameError> = None;
    capture_log::scan(&class.owned_by(owner), |_, frame| {
        if failed.is_some() {
            return;
        }
        let decoded = match frame.kind {
            FrameKind::DecisionWindow => frame.header::<WindowHead>().map(|head| {
                let session = recording.session(head.session);
                let events = std::mem::take(&mut session.unsealed);
                session.windows.push(RecordedWindow { head, events });
            }),
            _ => decode(&frame).map(|(session, at, event)| recording.session(session).unsealed.push((At::from_origin(at), event))),
        };
        match decoded {
            Ok(()) => {}
            // A layout belongs to a process session. Its seals carry no version, so
            // exclude the entire session after scanning, including any earlier seals.
            Err(FrameError::Layout { found, expected }) => match packed_stamp(frame.header_bytes()) {
                Ok((_, id, _)) => {
                    let excluded = ExcludedSession { id, layout: found, expected };
                    if !recording.excluded.contains(&excluded) {
                        recording.excluded.push(excluded);
                    }
                }
                Err(error) => failed = Some(error),
            },
            Err(error) => failed = Some(error),
        }
    })?;
    match failed {
        Some(error) => Err(error.into()),
        None => {
            recording.sessions.retain(|s| !recording.excluded.iter().any(|x| x.id == s.id));
            if recording.sessions.is_empty() {
                if let Some(x) = recording.excluded.first() {
                    return Err(FrameError::Layout { found: x.layout, expected: x.expected }.into());
                }
            }
            Ok(recording)
        }
    }
}

/// A verdict as read back from a packed record.
fn recorded<A>(verdict: continuum_sage::decide::Verdict<A>) -> RecordedVerdict<A> {
    use continuum_sage::decide::Verdict;
    match verdict {
        Verdict::Vacant => RecordedVerdict::Vacant,
        Verdict::Forced(action) => RecordedVerdict::Forced(action),
        Verdict::Chosen { action, expected } => RecordedVerdict::Chosen { action, expected },
        Verdict::Refused { action, index } => RecordedVerdict::Refused { action, index },
        Verdict::Deferred(why) => RecordedVerdict::Deferred(RecordedDeferred { condition: why.condition.to_owned(), have: why.have, need: why.need }),
    }
}

/// A MessagePack decision frame ([`DecisionFrames`]) read back.
fn messagepack_event<S: DeserializeOwned, A: DeserializeOwned, O: DeserializeOwned>(frame: &crate::frame::FrameRef<'_>) -> Result<Decoded<S, A, O>, FrameError> {
    match frame.kind {
        FrameKind::DecisionIssued => {
            let stamp: Stamp = frame.header()?;
            Ok((stamp.session, stamp.at, RecordedEvent::Issued(body(&frame.runs)?)))
        }
        FrameKind::DecisionTerminal => {
            let stamp: Stamp = frame.header()?;
            let (run, decision, outcome): (u64, u64, O) = body(&frame.runs)?;
            Ok((stamp.session, stamp.at, RecordedEvent::Terminal { run, decision, outcome }))
        }
        kind => Err(FrameError::UnknownKind(kind as u8)),
    }
}

/// A packed decision frame ([`PackedFrames`]) of `U` read back; a frame of another layout version is refused.
fn packed_event<U: continuum_sage::decide::packed::Packed>(frame: &crate::frame::FrameRef<'_>) -> Result<Decoded<U::Situation, U::Action, U::Outcome>, FrameError> {
    use continuum_sage::decide::packed::{unpack_issue, unpack_terminal};
    if !matches!(frame.kind, FrameKind::PackedIssued | FrameKind::PackedTerminal) {
        return Err(FrameError::UnknownKind(frame.kind as u8));
    }
    let (version, session, at) = packed_stamp(frame.header_bytes())?;
    if version != U::VERSION {
        return Err(FrameError::Layout { found: version, expected: U::VERSION });
    }
    let bytes = frame.runs.first().copied().ok_or(FrameError::Short { needed: 1, available: 0 })?;
    let event = if frame.kind == FrameKind::PackedIssued {
        let issue = unpack_issue::<U>(bytes).map_err(FrameError::Unpack)?;
        RecordedEvent::Issued(RecordedIssue {
            run: issue.run.0,
            decision: issue.id.0,
            situation: issue.situation,
            verdict: recorded(issue.verdict),
            policy: RecordedPolicy { name: issue.policy.name.to_owned(), parameters: issue.policy.parameters },
            read: Vec::new(),
        })
    } else {
        let (run, id, outcome) = unpack_terminal::<U>(bytes).map_err(FrameError::Unpack)?;
        RecordedEvent::Terminal { run: run.0, decision: id.0, outcome }
    };
    Ok((session, at, event))
}

/// `owner`'s decision log under `class` in MessagePack frames ([`DecisionFrames`]), as each session's recorded windows;
/// a packed frame is refused, never misread.
pub fn read<S: DeserializeOwned, A: DeserializeOwned, O: DeserializeOwned>(class: &ClassWriter, owner: Uuid) -> Result<Recording<S, A, O>, ReadError> {
    scan_decisions(class, owner, messagepack_event)
}

/// `owner`'s decision log of `U` under `class`, each frame read by its own kind: a log spans builds, so frames packed in
/// `U`'s fixed layout ([`PackedFrames`]) and MessagePack frames from before it was packed are both read.
pub fn read_packed<U>(class: &ClassWriter, owner: Uuid) -> Result<Recording<U::Situation, U::Action, U::Outcome>, ReadError>
where
    U: continuum_sage::decide::packed::Packed,
    U::Situation: DeserializeOwned,
    U::Action: DeserializeOwned,
    U::Outcome: DeserializeOwned,
{
    scan_decisions(class, owner, |frame| match frame.kind {
        FrameKind::PackedIssued | FrameKind::PackedTerminal => packed_event::<U>(frame),
        _ => messagepack_event(frame),
    })
}

#[cfg(test)]
impl DecisionFrames {
    /// An event lost now, as a refused reservation would lose it: counted against the window holding it.
    fn lose(&self) {
        let mut open = self.open.lock();
        let at = since(self.origin, (self.now)());
        self.roll(&mut open, at);
        open.dropped += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    use continuum_sage::decide::capture::{at_cutoff, Key, Run, Sink, Standing};
    use continuum_sage::decide::{DecisionId, Decided, Decider, Measured};
    use continuum_sage::frame::fit::{self, Action, Fit, Offer, Outcome, Situation};
    use continuum_sage::place::Bytes;

    use super::*;

    type Window = RecordedWindow<Situation, Action, Outcome>;
    type Read = Recording<Situation, Action, Outcome>;

    fn situation() -> Situation {
        let offer = Offer { level: 0, unit: 64, time: Duration::from_millis(10), scratch: Bytes(800), loss: Measured::Value(0.0) };
        Situation { offers: vec![offer], time: Duration::from_millis(20), room: Bytes(400), freeable: Bytes(500), moves: Measured::Value(Duration::from_millis(5)), ours: std::num::NonZeroU64::new(4_000).expect("test: not zero"), bound: Duration::from_secs(1), revision: 7 } // expect: a literal
    }

    fn served(loss: Measured<f64>) -> Outcome {
        Outcome { waited: Duration::from_millis(100), loss, redecided: 0, bound: Duration::from_secs(1) }
    }

    fn decider(sink: Sink<Fit>) -> Decider<Fit> {
        Decider::new(fit::algorithms().and_then(|a| a.create("baseline")).expect("test: registered"), fit::DECISIONS).capturing(&sink) // expect: the registry's own name
    }

    fn hour() -> std::num::NonZeroU64 {
        std::num::NonZeroU64::new(3_600).expect("test: not zero") // expect: a literal; no window ends during a test on the wall clock
    }

    fn at(window: &Window) -> Vec<(Key, Standing<'_, RecordedIssue<Situation, Action>, Outcome>)> {
        at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff())
    }

    /// The test clock: a fixed base plus what a test advanced it by (one test drives it).
    static ADVANCED: AtomicU64 = AtomicU64::new(0);
    fn test_now() -> Instant {
        static BASE: OnceLock<Instant> = OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_secs(ADVANCED.load(Ordering::SeqCst))
    }

    /// A clock that advances 1 ms at every reading (the concurrency test's own).
    static TICKS: AtomicU64 = AtomicU64::new(0);
    fn ticking_now() -> Instant {
        static BASE: OnceLock<Instant> = OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_millis(TICKS.fetch_add(1, Ordering::SeqCst))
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
        let frames = Arc::new(DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, hour()));
        let mut decider = decider(Arc::clone(&frames) as Sink<Fit>);
        let s = situation();
        let (Decided::Act(a, _), Decided::Act(b, _)) = (decider.decide(&s, &[]), decider.decide(&s, &[])) else { return };
        assert!(decider.outcome(b, served(Measured::Unmeasured)).is_some());
        frames.seal(Instant::now());
        assert!(decider.outcome(a, served(Measured::Value(0.0))).is_some(), "A closes after the first window ended");
        // A concurrent pool may already have rolled this writer. Verify the generations of this owner.
        crate::capture_log::roll_open();
        frames.seal(Instant::now());
        assert!(crate::capture_log::generations(&class.owned_by(owner)).expect("test: generations").len() >= 2); // expect: fixture directory
        let Decided::Act(c, _) = decider.decide(&s, &[]) else { return };
        frames.lose();
        assert!(decider.outcome(c, served(Measured::Value(0.0))).is_some());
        frames.seal(Instant::now());
        let Decided::Act(_, _) = decider.decide(&s, &[]) else { return };

        let recording: Read = read(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let [session] = recording.sessions.as_slice() else { panic!("one sink, one session: {}", recording.sessions.len()) };
        let windows = &session.windows;
        assert_eq!(windows.len(), 3, "three sealed windows, across the rotation");
        let first = at(&windows[0]);
        assert!(windows[0].replayable());
        let (ka, kb) = (Key { run: Run(0), id: a }, Key { run: Run(0), id: b });
        assert!(matches!(first.as_slice(), [(ia, Standing::Pending(_)), (ib, Standing::Terminal(_, outcome))] if *ia == ka && *ib == kb && outcome.loss == Measured::Unmeasured), "A pending, B terminal-unmeasured: {first:?}");
        let second = at(&windows[1]);
        assert!(windows[1].replayable());
        assert!(matches!(second.as_slice(), [(ia, Standing::CarriedIn(_))] if *ia == ka), "the second window carries A in: {second:?}");
        assert!(!windows[2].replayable(), "a window that lost an event is not replayable");
        assert_eq!(session.unsealed.len(), 1, "an event after the last seal has no boundary: unsealed");
        let Some((_, RecordedEvent::Issued(issue))) = windows[0].events.first() else { panic!("A's issue first") };
        assert_eq!((issue.policy.name.as_str(), issue.situation.revision), ("baseline", 7), "the issue reads back as it was written: {issue:?}");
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
        ADVANCED.store(0, Ordering::SeqCst);
        let frames = DecisionFrames::clocked(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, std::num::NonZeroU64::new(60).expect("test: not zero"), test_now); // expect: a literal
        let run = DecisionSink::<Fit>::begin(&frames);
        for (decision, seconds) in [(1, 10), (2, 70), (3, 250)] {
            ADVANCED.store(seconds, Ordering::SeqCst);
            DecisionSink::<Fit>::terminal(&frames, run, DecisionId(decision), &served(Measured::Value(0.0)));
        }
        let recording: Read = read(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let [session] = recording.sessions.as_slice() else { panic!("one session") };
        let bounds: Vec<(u64, Duration, Duration)> = session.windows.iter().map(|w| (w.head.index, w.head.from, w.head.to)).collect();
        assert_eq!(bounds, vec![(0, Duration::ZERO, Duration::from_secs(60)), (1, Duration::from_secs(60), Duration::from_secs(120))]);
        assert_eq!(session.windows.iter().map(|w| w.events.len()).collect::<Vec<_>>(), vec![1, 1]);
        assert_eq!(session.unsealed.len(), 1, "the event at 250 s is in the open [240, 300) window");
    }

    // what this catches (Codex on 274ba90072): a roll after an early seal placed on the origin's grid instead of the open
    // window's, so the next window overlaps the one just sealed; and an event exactly at a window's end read as inside
    // it. 900 s windows: an event at 50 s, an early seal at 100 s, an event at 1,000 s (exactly the open window's end)
    // and one at 1,950 s. Sealed: [0, 100) early, [100, 1,000) with nothing in it, [1,000, 1,900) holding the event at
    // 1,000 s; the event at 1,950 s is in the open [1,900, 2,800). Every window disjoint and half-open.
    #[test]
    fn a_roll_after_an_early_seal_keeps_windows_disjoint_and_half_open() {
        static AT: AtomicU64 = AtomicU64::new(0);
        fn clock() -> Instant {
            static BASE: OnceLock<Instant> = OnceLock::new();
            *BASE.get_or_init(Instant::now) + Duration::from_secs(AT.load(Ordering::SeqCst))
        }
        let dir = tempfile::tempdir().expect("test: dir"); // expect: a temp dir
        let class = crate::capture::fixture_class(dir.path());
        let owner = Uuid::new_v4();
        let frames = DecisionFrames::clocked(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, WINDOW, clock);
        let run = DecisionSink::<Fit>::begin(&frames);
        let event = |seconds: u64, decision: u64| {
            AT.store(seconds, Ordering::SeqCst);
            DecisionSink::<Fit>::terminal(&frames, run, DecisionId(decision), &served(Measured::Value(0.0)));
        };
        event(50, 0);
        AT.store(100, Ordering::SeqCst);
        frames.seal(clock());
        event(1_000, 1);
        event(1_950, 2);
        let recording: Read = read(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let [session] = recording.sessions.as_slice() else { panic!("one session") };
        let secs = |d: Duration| d.as_secs();
        let bounds: Vec<(u64, u64, usize)> = session.windows.iter().map(|w| (secs(w.head.from), secs(w.head.to), w.events.len())).collect();
        assert_eq!(bounds, vec![(0, 100, 1), (100, 1_000, 0), (1_000, 1_900, 1)], "disjoint, anchored to the early seal");
        assert!(session.windows.iter().all(RecordedWindow::replayable));
        assert_eq!(session.unsealed.len(), 1, "1,950 s is in the open [1,900, 2,800)");
        let at_end = RecordedWindow { head: session.windows[1].head, events: session.windows[2].events.clone() };
        assert!(!at_end.replayable(), "an event at a window's end is the next window's, never this one's");
    }

    // what this catches (Joel, 2026-11-29: no costly encoding): a packed decision log that does not read back as the
    // decisions written, that loses the window it was sealed in, or that a reader of another layout misreads instead of
    // refusing. The lane's decider writes two decisions through PackedFrames, closes one, seals; read back: the issue and
    // the outcome as they were, in one window, each record within its declared size.
    #[test]
    fn a_packed_decision_log_reads_back_as_written_and_refuses_another_layout() {
        use continuum_sage::component::Urgency;
        use continuum_sage::decide::cases::lane::{self, Lane, Phase};
        type Chunk = Lane<continuum_persona_engine::persona::PersonaId>;
        use continuum_sage::decide::packed::{issue_bytes, terminal_bytes};
        let dir = tempfile::tempdir().expect("test: dir"); // expect: a temp dir
        let class = crate::capture::fixture_class(dir.path());
        let owner = Uuid::new_v4();
        let frames = Arc::new(PackedFrames(DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, hour())));
        let sink: Sink<Chunk> = Arc::clone(&frames) as Sink<Chunk>;
        let mut decider = Decider::new(lane::algorithms::<continuum_persona_engine::persona::PersonaId>().and_then(|a| a.create(lane::SERVING)).expect("test: registered"), lane::DECISIONS).capturing(&sink); // expect: the registry's own name
        let history = continuum_sage::decide::cases::lane_history::LaneHistory::<continuum_persona_engine::persona::PersonaId>::new(continuum_sage::decide::cases::lane_history::Views::default());
        let mind = |n: u8| history.mind(lane::Seen { mind: continuum_persona_engine::persona::PersonaId(Uuid::from_u128(u128::from(n))), urgency: Urgency::Urgent, waited: Duration::from_millis(100 * u64::from(n)), deadline: Some(Urgency::act_bound()), phase: Phase::Decode, held: Duration::ZERO }, continuum_sage::decide::Fraction::HALF);
        let warm = lane::Situation { running: Some(mind(0)), ready: (1..4).map(mind).collect(), batch_width: 1, batch_tokens: 2_048, background_owed: false };
        let (Decided::Act(a, _), Decided::Act(_, _)) = (decider.decide(&warm, &[]), decider.decide(&warm, &[])) else { panic!("the lane decides") };
        let member = lane::Member {
            stream: mind(2).mind, request: lane::Request([3; 16]), at: 37, phase: lane::StepPhase::Decode,
            applied: 1, expected: 38, emitted: 1, bound: false, end: lane::StepEnd::Continues,
        };
        let outcome = || lane::Outcome { members: vec![member], tokens: Measured::Value(1), engine: Duration::from_millis(25), waited: lane::Waited::Bounded { wait: Duration::from_millis(400), bound: Urgency::act_bound() }, switching: Duration::ZERO, served: Measured::Value(0.01) };
        assert!(decider.outcome(a, outcome()).is_some());
        frames.0.seal(Instant::now());

        let foreign = DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, hour());
        let version = <Chunk as continuum_sage::decide::packed::Packed>::VERSION;
        let other = version ^ 1;
        foreign.write(FrameKind::PackedIssued, |stamp| Ok((packed_header(other, stamp)?, vec![1])));
        foreign.seal(Instant::now());
        foreign.write(FrameKind::PackedTerminal, |stamp| Ok((packed_header(other, stamp)?, vec![2])));
        let recording = read_packed::<Chunk>(&class, owner).expect("test: the packed log reads back"); // expect: written above
        assert_eq!(recording.excluded, [ExcludedSession { id: foreign.session, layout: other, expected: version }]);
        let [session] = recording.sessions.as_slice() else { panic!("one session") };
        let [window] = session.windows.as_slice() else { panic!("one window") };
        assert!(window.replayable());
        let standings = at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff());
        assert!(matches!(standings.as_slice(), [(_, Standing::Terminal(issue, back)), (_, Standing::Pending(_))] if issue.situation == warm && **back == outcome() && issue.policy.name == lane::SERVING), "{standings:?}");
        let mut sizes = Vec::new();
        crate::capture_log::scan(&class.owned_by(owner), |_, frame| if let Some(run) = frame.runs.first() { sizes.push((frame.kind, run.len())) }).expect("test: the log scans"); // expect: written above
        // A layout change inside a session invalidates even its earlier sealed window.
        frames.0.write(FrameKind::PackedIssued, |stamp| Ok((packed_header(other, stamp)?, vec![3])));
        assert!(matches!(read_packed::<Chunk>(&class, owner), Err(ReadError::Frame(FrameError::Layout { .. }))));
        // Four records grow past the initial one-mind buffer. Check the exact encoded length.
        use continuum_sage::decide::packed::Packed;
        let mut situation = Vec::new();
        Chunk::pack_situation(&warm, &mut situation).expect("test: warm offer"); // expect: same offer captured above
        let issued = issue_bytes::<Chunk>() - Chunk::SITUATION + situation.len();
        assert!(matches!(sizes.as_slice(), [(FrameKind::PackedIssued, a), (FrameKind::PackedIssued, b), (FrameKind::PackedTerminal, t), (FrameKind::PackedIssued, 1), (FrameKind::PackedTerminal, 1)] if a == b && *a == issued && *t == terminal_bytes::<Chunk>()), "{sizes:?}");
        assert!(matches!(read::<lane::Situation<continuum_persona_engine::persona::PersonaId>, lane::Action, lane::Outcome<continuum_persona_engine::persona::PersonaId>>(&class, owner), Err(ReadError::Frame(FrameError::UnknownKind(7)))), "a MessagePack reader refuses packed frames, never misreads them");
    }

    // what this catches (Codex on c79ed4ffaf): a process restart (a new sink) or a rebuilt decider whose ids start again
    // colliding with the decisions before it under one owner, or a session that ended unsealed leaking its tail into the
    // next session's first window. Session 1 issues decision 0 of run 0 and ends unsealed; session 2 issues decision 0
    // of run 0 and of a rebuilt decider's run 1, then seals.
    #[test]
    fn a_restarted_session_and_a_rebuilt_decider_never_collide_with_the_decisions_before_them() {
        let dir = tempfile::tempdir().expect("test: dir"); // expect: a temp dir
        let class = crate::capture::fixture_class(dir.path());
        let owner = Uuid::new_v4();
        let s = situation();
        let before = Arc::new(DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, hour()));
        let Decided::Act(first, _) = decider(Arc::clone(&before) as Sink<Fit>).decide(&s, &[]) else { return };
        drop(before); // the process ends without a seal
        let after = Arc::new(DecisionFrames::new(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, hour()));
        let Decided::Act(again, _) = decider(Arc::clone(&after) as Sink<Fit>).decide(&s, &[]) else { return };
        let Decided::Act(rebuilt, _) = decider(Arc::clone(&after) as Sink<Fit>).decide(&s, &[]) else { return };
        assert_eq!((first, again, rebuilt), (DecisionId(0), DecisionId(0), DecisionId(0)), "every decider's ids start at zero");
        after.seal(Instant::now());

        let recording: Read = read(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let [ended, current] = recording.sessions.as_slice() else { panic!("two sessions: {}", recording.sessions.len()) };
        assert_ne!(ended.id, current.id);
        assert_eq!((ended.windows.len(), ended.unsealed.len()), (0, 1), "the ended session's tail stays its own, unsealed");
        let [window] = current.windows.as_slice() else { panic!("one window in the current session") };
        let keys: Vec<Key> = at(window).into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, vec![Key { run: Run(0), id: DecisionId(0) }, Key { run: Run(1), id: DecisionId(0) }], "two deciders, two keys");
    }

    // what this catches (Codex on c79ed4ffaf): concurrent producers across a window boundary writing an event stamped
    // before the boundary after the seal, so a sealed window claims to be complete and is not. Four producers write
    // outcomes on a clock that advances 1 ms at every stamp, so they cross 1 s boundaries whatever the interleaving:
    // every window read back holds only events inside its bounds and
    // the log's events are in time order.
    #[test]
    fn concurrent_producers_across_a_boundary_write_every_event_inside_its_window() {
        let dir = tempfile::tempdir().expect("test: dir"); // expect: a temp dir
        let class = crate::capture::fixture_class(dir.path());
        let owner = Uuid::new_v4();
        let frames = Arc::new(DecisionFrames::clocked(Delivery::inline(crate::capture::fixture_class(dir.path())), owner, std::num::NonZeroU64::MIN, ticking_now));
        let producers: Vec<_> = (0..4)
            .map(|_| {
                let frames = Arc::clone(&frames);
                std::thread::spawn(move || {
                    let run = DecisionSink::<Fit>::begin(frames.as_ref());
                    for decision in 0..500 {
                        DecisionSink::<Fit>::terminal(frames.as_ref(), run, DecisionId(decision), &served(Measured::Value(0.0)));
                    }
                })
            })
            .collect();
        for producer in producers {
            producer.join().expect("test: a producer finished"); // expect: producers do not panic
        }
        let recording: Read = read(&class, owner).expect("test: the log reads back"); // expect: the test wrote it
        let [session] = recording.sessions.as_slice() else { panic!("one session") };
        assert!(session.windows.len() >= 1, "2,000 stamps at 1 ms each cross a 1 s boundary");
        assert_eq!(session.windows.iter().map(|w| w.events.len()).sum::<usize>() + session.unsealed.len(), 2_000, "every event written");
        assert!(session.windows.iter().all(RecordedWindow::replayable), "every sealed window holds only its own events");
        let times: Vec<At> = session.windows.iter().flat_map(|w| w.events.iter().map(|(at, _)| *at)).chain(session.unsealed.iter().map(|(at, _)| *at)).collect();
        assert!(times.windows(2).all(|pair| pair[0] <= pair[1]), "the log is in time order");
    }
}
