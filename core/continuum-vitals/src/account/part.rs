//! The account's part on the node: it hears the engine's typed topics and keeps their records over the account's
//! horizon, the one writer of the node's [`Store`]. A command or the health line reads a window from the store; nothing
//! else writes it.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::LazyLock;

use continuum_base::time::EpochMs;
use continuum_engine::inference::engine_swap::{EngineSwap, ENGINE_SWAP};
use continuum_engine::inference::engine_turn::{EngineDiverged, EngineTurn, ENGINE_DIVERGED, ENGINE_TURN};
use continuum_flow::dataflow::Event;
use continuum_kernel::resources::Reading;
use continuum_kernel::system_resources::memory_pressure::{HostFrame, HOST_MEMORY};
use continuum_flow::Qos;
use continuum_sage::component::{node, Component, Ctx, Wiring};
use parking_lot::RwLock;

use super::{log, of, Ms, Record, Segment, Window, WindowAccount};

/// How far back the store keeps records: two health hours, so a window and the baseline it is compared with are both
/// held (the health line closes one hour; a comparison reads the hour before it).
pub const HORIZON_MS: Ms = 2 * 3_600_000;

/// The node's records over the horizon, oldest first. A finished turn is keyed by its order of arrival: no turn's begin
/// is said yet, so each finish starts its own interval at its measured length back from its end.
pub struct Store {
    records: VecDeque<Record<u64>>,
    finished: u64,
    /// This process's segment, kept since boot and said to the log with the first record heard: at boot the node's
    /// capture writer is not started yet, and a record said then has no room.
    unsaid: Option<Record<u64>>,
}

impl Store {
    const fn new() -> Self {
        Self { records: VecDeque::new(), finished: 0, unsaid: None }
    }

    /// An empty store, for a test that loads one.
    #[cfg(test)]
    pub(crate) const fn new_for_test() -> Self {
        Self::new()
    }

    /// Keep `record`, and let go of every record older than the horizon before it.
    fn keep(&mut self, record: Record<u64>) {
        let horizon = record.at().saturating_sub(HORIZON_MS);
        while self.records.front().is_some_and(|oldest| oldest.at() < horizon) {
            self.records.pop_front();
        }
        self.records.push_back(record);
    }

    /// A record as it happened: kept, and said to the account's log so a later process reads it back.
    fn said(&mut self, record: Record<u64>) {
        if let Some(segment) = self.unsaid.take() {
            log::say(&segment);
        }
        log::say(&record);
        self.keep(record);
    }

    /// The next finished turn's key.
    fn next_turn(&mut self) -> u64 {
        self.finished += 1;
        self.finished - 1
    }

    /// Read back the log's records over the horizon before `now`: what earlier processes on this node said. Returns
    /// how many records did not read.
    pub fn load(&mut self, class: &continuum_kernel::system_resources::disk_reporters::ClassWriter, now: Ms) -> Result<usize, continuum_capture::capture_log::LogError> {
        let mut malformed = 0;
        let mut read = Vec::new();
        let unread = log::load(class, now.saturating_sub(HORIZON_MS), |bytes| read.push(bytes.to_vec()))?;
        for bytes in read {
            let key = self.next_turn();
            match log::decode(&bytes, key) {
                Ok(record) => self.keep(record),
                Err(log::Malformed) => malformed += 1,
            }
        }
        Ok(unread + malformed)
    }

    /// A process began serving: its segment is said, so a window that spans a restart knows its pieces.
    pub fn begin(&mut self, at: Ms, segment: Segment) {
        let record = Record::Segment { at, segment };
        self.keep(record.clone());
        self.unsaid = Some(record);
    }

    /// The account of `window`, with turns still running counted up to `now`.
    pub fn window(&mut self, window: Window, now: Ms) -> WindowAccount {
        of(self.records.make_contiguous(), window, now)
    }

    /// The account of `window` with how much of it the store covers.
    pub fn read(&mut self, window: Window, now: Ms) -> WindowRead {
        let coverage = match self.records.front().map(Record::at) {
            None => Coverage::Nothing,
            Some(oldest) if oldest <= window.from => Coverage::Whole,
            Some(oldest) => Coverage::From(oldest),
        };
        // the processes that served inside the window: each segment from its start to the next one's
        let starts: Vec<(Ms, &Segment)> = self.records.iter().filter_map(|record| match record {
            Record::Segment { at, segment } => Some((*at, segment)),
            _ => None,
        }).collect();
        // each segment's part of the window, from its start (or the window's) to the next segment's (or the window's end)
        let parts: Vec<(Ms, Segment, Option<Window>)> = starts
            .iter()
            .enumerate()
            .map(|(i, (at, segment))| {
                let end = match starts.get(i + 1) {
                    Some((next, _)) => (*next).min(window.to),
                    None => window.to,
                };
                (*at, (*segment).clone(), Window::new((*at).max(window.from), end))
            })
            .collect();
        let records = self.records.make_contiguous();
        let segments = parts
            .into_iter()
            .filter_map(|(began, segment, part)| part.map(|part| SegmentRead { began, segment, roster: of(records, part, now).roster }))
            .collect();
        WindowRead { account: of(records, window, now), coverage, segments }
    }
}

/// How much of a window the store's records cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Coverage {
    /// Records reach back past the window's start (this process may still have started inside it).
    Whole,
    /// The oldest record held is from this time, inside the window: what came before is not in the account.
    From(Ms),
    /// The store holds no record.
    Nothing,
}

/// A window's account and its coverage, as a command returns it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WindowRead {
    pub account: WindowAccount,
    pub coverage: Coverage,
    /// The processes that served inside the window, oldest first: more than one means a restart inside it.
    pub segments: Vec<SegmentRead>,
}

/// One process's part of a window: when it began, what it ran, and the minds it served there.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SegmentRead {
    pub began: Ms,
    pub segment: Segment,
    pub roster: Vec<uuid::Uuid>,
}

/// The node's one store.
pub fn store() -> &'static RwLock<Store> {
    static STORE: LazyLock<RwLock<Store>> = LazyLock::new(|| RwLock::new(Store::new()));
    &STORE
}

/// What wakes the account: one of the engine's typed facts.
pub enum Heard {
    Turn(Event<EngineTurn>),
    Diverged(Event<EngineDiverged>),
    Swap(Event<EngineSwap>),
    Memory(Event<HostFrame>),
}

impl From<Event<HostFrame>> for Heard {
    fn from(event: Event<HostFrame>) -> Self {
        Self::Memory(event)
    }
}

impl From<Event<EngineTurn>> for Heard {
    fn from(event: Event<EngineTurn>) -> Self {
        Self::Turn(event)
    }
}

impl From<Event<EngineDiverged>> for Heard {
    fn from(event: Event<EngineDiverged>) -> Self {
        Self::Diverged(event)
    }
}

impl From<Event<EngineSwap>> for Heard {
    fn from(event: Event<EngineSwap>) -> Self {
        Self::Swap(event)
    }
}

/// The account's part on the node.
pub struct Account;

impl Account {
    /// The account for this process: what earlier processes on this node said over the horizon is read back from its
    /// log, then this process's segment begins under `build`.
    pub fn start(build: String) -> Self {
        let now = EpochMs::now().millis();
        let mut store = store().write();
        match continuum_capture::capture::decision_class() {
            Ok(class) => match store.load(&class, now) {
                Ok(0) => {}
                Ok(unread) => continuum_base::probe!(class = "vitals.account.unread", unread, "account records in the log did not read: a window over them misses them"),
                Err(error) => continuum_base::probe!(class = "vitals.account.unloaded", error = %error, "the account's log did not read: windows before this process are not covered"),
            },
            Err(error) => continuum_base::probe!(class = "vitals.account.unloaded", error = %error, "the decision class did not resolve: windows before this process are not covered"),
        }
        store.begin(now, Segment { build, pid: std::process::id() });
        Self
    }
}

impl Component for Account {
    type Input = Heard;
    const NAME: &'static str = "account";
    const QOS: Qos = Qos::Background;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        // a fact is kept from the moment it is heard; each window holds what one busy minute of the node says
        let window = NonZeroUsize::MIN.saturating_add(1_023);
        let node = node();
        wiring.hear_on::<EngineTurn>(&node, ENGINE_TURN, window);
        wiring.hear_on::<EngineDiverged>(&node, ENGINE_DIVERGED, window);
        wiring.hear_on::<EngineSwap>(&node, ENGINE_SWAP, window);
        wiring.hear_on::<HostFrame>(&node, HOST_MEMORY, window);
    }

    async fn handle(&mut self, heard: Heard, _ctx: &mut Ctx<Self>) {
        // stamped as heard: the topic is said as the engine measures, so its delay is the queue's, not the fact's
        let at = EpochMs::now().millis();
        let mut store = store().write();
        match heard {
            Heard::Turn(event) => {
                let turn = store.next_turn();
                store.said(Record::Finished { at, turn, measured: event.value.as_ref().clone() });
            }
            Heard::Diverged(event) => store.said(Record::Diverged { at, diverged: *event.value }),
            Heard::Swap(event) => {
                let swap = *event.value;
                store.said(Record::Swapped { at, persona: swap.persona, took: swap.took });
            }
            Heard::Memory(event) => {
                let ours = match event.value.ours {
                    Reading::Measured(bytes) => Some(bytes),
                    Reading::Unavailable => None,
                };
                store.said(Record::Memory { at, free: event.value.free, ours });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use continuum_engine::inference::engine_turn::{say_turn, Start};
    use continuum_flow::dataflow::OwnerId;
    use continuum_sage::component::{presence_key, Bus, Owner, Telemetry, TELEMETRY};
    use uuid::Uuid;

    use super::*;

    /// The account's handled count once it reaches `at_least`, read from its telemetry as it changes.
    async fn handled(bus: &Bus, at_least: u64) -> u64 {
        let mut telemetry = bus.reader::<Telemetry>(TELEMETRY, presence_key(Account::NAME));
        loop {
            if let Some(now) = telemetry.latest().filter(|t| t.value.handled >= at_least) {
                return now.value.handled;
            }
            telemetry.changed().await.expect("test: the bus outlives the account"); // expect: the test holds the bus
        }
    }

    // what this catches (slice 1's topic, proven end to end): a finished turn said by the engine on `engine/turn` that
    // never reaches the account, so a window reads empty while the node works. One turn said on the node is one
    // completion in the window around it, with its tokens.
    #[tokio::test]
    async fn a_turn_said_on_the_node_is_one_completion_in_the_account() {
        let bus = Arc::new(Bus::new());
        let mut owner = Owner::with_bus(Arc::clone(&bus), OwnerId(Uuid::new_v4()), 0);
        let _account = owner.start(Account);
        let from = EpochMs::now().millis();
        let her = Uuid::new_v4();
        say_turn(EngineTurn {
            request: None,
            persona: her,
            one_off: false,
            prompt_tokens: 27_364,
            reused_tokens: 26_432,
            shared_prefix_tokens: 26_432,
            start: Some(Start::Append),
            boundary: None,
            learned_boundary: None,
            checkpoint_ms: 0,
            wait_ms: Some(0),
            longest_service_gap_ms: 0,
            switches: 1,
            switch_ms: 2,
            prefill_ms: 2_536,
            decode_ms: 2_991,
            forward_ms: 0,
            graphs_reused: 0,
            batched: 0,
            batch_offered: 0,
            batch_chosen: 0,
            gpu_ms: 0,
            sample_ms: 0,
            generated: 321,
            total_ms: 5_600,
        });
        assert_eq!(handled(&bus, 1).await, 1, "the turn reached the account");
        let now = EpochMs::now().millis();
        let Some(window) = Window::new(from, now + 1) else { panic!("a window around the turn") };
        let account = store().write().window(window, now);
        assert_eq!((account.completions, account.residents, account.fresh_tokens, account.generated_tokens), (1, 1, 27_364 - 26_432, 321));
    }
}
