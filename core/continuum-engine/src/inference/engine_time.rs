//! `engine/time`: where the Core's time went, by kind of work, said as each record window closes (Joel, 2026-12-03:
//! "know where the time is going, attack them one at a time"). A window's account splits the Core's time into decode,
//! prefill, switching, resuming and learning from these; the rest of the window is idle. Each kind is the engine
//! thread's time on it, overlapping spans counted once (a batch's minds share one step), so the kinds sum to at most
//! the span they cover.

use std::sync::OnceLock;
use std::time::Duration;

use continuum_flow::dataflow::{Emitter, TopicName};
use continuum_sage::component::{node, Taken};
use parking_lot::Mutex;

/// The node topic every engine's time is said on.
pub const ENGINE_TIME: TopicName = TopicName("engine/time");

/// What the engine thread was doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Work {
    /// A decode step (one mind's token, or a batch's).
    Decode,
    /// A prefill chunk.
    Prefill,
    /// Bringing a mind in: the running mind's move out and hers in.
    Switch,
    /// Placing her turn after she came in: her reuse found, her checkpoints restored.
    Resume,
    /// A learning job on the engine thread.
    Learn,
}

/// The engine thread's time by kind over one span (`from_ms` to `to_ms`, epoch milliseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineTime {
    pub from_ms: u64,
    pub to_ms: u64,
    pub decode: Duration,
    pub prefill: Duration,
    pub switch: Duration,
    pub resume: Duration,
    pub learn: Duration,
    /// Tokens the span's decode steps decoded (a batch's minds one each) and its prefill chunks prefilled: what the
    /// time bought, so a window reads tokens per second of the Core.
    pub decoded: u64,
    pub prefilled: u64,
}

impl EngineTime {
    /// Add `took` of `work`, which moved `tokens` (decoded or prefilled; none for the other kinds).
    pub fn add(&mut self, work: Work, took: Duration, tokens: u64) {
        match work {
            Work::Decode => self.decoded += tokens,
            Work::Prefill => self.prefilled += tokens,
            Work::Switch | Work::Resume | Work::Learn => {}
        }
        let part = match work {
            Work::Decode => &mut self.decode,
            Work::Prefill => &mut self.prefill,
            Work::Switch => &mut self.switch,
            Work::Resume => &mut self.resume,
            Work::Learn => &mut self.learn,
        };
        *part += took;
    }

    /// The engine thread's busy time: every kind.
    pub fn busy(&self) -> Duration {
        self.decode + self.prefill + self.switch + self.resume + self.learn
    }
}

/// The node's one emitter of `engine/time`.
fn emitter() -> &'static Result<Mutex<Emitter<continuum_base::time::Stamped<EngineTime>>>, Taken> {
    static NODE: OnceLock<Result<Mutex<Emitter<continuum_base::time::Stamped<EngineTime>>>, Taken>> = OnceLock::new();
    NODE.get_or_init(|| node().emitter::<continuum_base::time::Stamped<EngineTime>>(ENGINE_TIME).map(Mutex::new))
}

/// Say `time` on the node's bus, with its probe.
pub fn say(time: EngineTime) {
    continuum_base::probe!(
        class = "engine.time",
        from_ms = time.from_ms,
        to_ms = time.to_ms,
        decode_ms = time.decode.as_millis() as u64,
        prefill_ms = time.prefill.as_millis() as u64,
        switch_ms = time.switch.as_millis() as u64,
        resume_ms = time.resume.as_millis() as u64,
        learn_ms = time.learn.as_millis() as u64,
        decoded = time.decoded,
        prefilled = time.prefilled,
        "where the engine thread's time went over one span"
    );
    match emitter() {
        Ok(emitter) => {
            emitter.lock().emit(continuum_base::time::Stamped::now(time));
        }
        Err(taken) => continuum_base::probe!(class = "engine.time.unsaid", topic = taken.0 .0, "another writer holds engine/time on this node's bus: the split is in the probe line only"),
    }
}
