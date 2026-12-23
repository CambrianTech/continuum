//! The account's part on the node: it hears the engine's typed topics and keeps their records over the account's
//! horizon, the one writer of the node's [`Store`]. A command or the health line reads a window from the store; nothing
//! else writes it.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::LazyLock;

use continuum_base::time::EpochMs;
use continuum_engine::inference::engine_swap::{EngineSwap, ENGINE_SWAP};
use continuum_engine::inference::engine_time::{EngineTime, ENGINE_TIME};
use continuum_engine::inference::engine_turn::{
    EngineBegan, EngineDiverged, EngineTurn, EngineUnanswered, Stamped, ENGINE_DIVERGED, ENGINE_TURN, ENGINE_TURN_BEGAN, ENGINE_TURN_UNANSWERED,
};
use continuum_flow::dataflow::Event;
use continuum_kernel::resources::Reading;
use continuum_kernel::system_resources::memory_pressure::{HostFrame, HOST_MEMORY};
use continuum_flow::Qos;
use continuum_sage::component::{node, Component, Ctx, Wiring};
use parking_lot::RwLock;

use continuum_engine::ai::RequestId;

use super::{log, of, Loss, Ms, Record, Segment, Window, WindowAccount};

/// How far back the store keeps records: two health hours, so a window and the baseline it is compared with are both
/// held (the health line closes one hour; a comparison reads the hour before it).
pub const HORIZON_MS: Ms = 2 * 3_600_000;

/// The node's records over the horizon, oldest first, each turn's keyed by the request it served.
pub struct Store {
    records: VecDeque<Record<RequestId>>,
    /// Records of this process's boot (its segment, a loss found reading the log), said to the log with the first record heard: at boot the node's
    /// capture writer is not started yet, and a record said then has no room.
    unsaid: VecDeque<Record<RequestId>>,
    /// This process's segment, kept apart from the records so pruning by age never loses who is serving (Codex: a
    /// window two hours on read Whole with no segment named).
    current: Option<(Ms, Segment)>,
    /// Admissions pruned past the horizon whose turn had not ended: her demand stays in every window until her end is
    /// pruned in turn (Codex: Sahar had been running past the two-hour horizon).
    open: Vec<Record<RequestId>>,
}

impl Store {
    const fn new() -> Self {
        Self { records: VecDeque::new(), unsaid: VecDeque::new(), current: None, open: Vec::new() }
    }

    /// An empty store, for a test that loads one.
    #[cfg(test)]
    pub(crate) const fn new_for_test() -> Self {
        Self::new()
    }

    /// Keep `record`, and let go of every record older than the horizon before it.
    fn keep(&mut self, record: Record<RequestId>) {
        let horizon = record.at().saturating_sub(HORIZON_MS);
        while self.records.front().is_some_and(|oldest| oldest.at() < horizon) {
            let Some(oldest) = self.records.pop_front() else { break };
            match &oldest {
                // an admission whose turn has not ended stays open: her demand is still in every window
                Record::Began { turn, .. } if !self.records.iter().any(|later| ends(later, turn)) => self.open.push(oldest),
                // her end pruned in turn: her admission goes with it
                Record::Finished { turn, .. } | Record::Unanswered { turn, .. } => self.open.retain(|began| !matches!(began, Record::Began { turn: open, .. } if open == turn)),
                _ => {}
            }
        }
        self.records.push_back(record);
    }

    /// Every record the account holds: the open admissions pruned past the horizon, then the records.
    fn all(&self) -> Vec<Record<RequestId>> {
        self.open.iter().chain(self.records.iter()).chain(self.unsaid.iter()).cloned().collect()
    }

    /// A record as it happened: kept, and said to the account's log so a later process reads it back.
    fn said(&mut self, record: Record<RequestId>) {
        self.said_through(record, log::say);
    }

    /// [`Self::said`] through `say`. A record the writer has not taken yet is held only in `unsaid` (read by every
    /// window like any other) and moves to the kept records when said, so nothing is copied. Held records stay in
    /// arrival order and are said oldest first; with no writer yet each arrival costs one attempt (the oldest held),
    /// never a replay of everything held.
    fn said_through(&mut self, record: Record<RequestId>, mut say: impl FnMut(&Record<RequestId>) -> Result<(), log::Unrecorded>) {
        let at = record.at();
        // past what any reload reads: kept for this process's windows, and counted lost to later ones
        while self.unsaid.front().is_some_and(|held| held.at().saturating_add(HORIZON_MS) < at) {
            let Some(held) = self.unsaid.pop_front() else { break };
            self.lost(held);
        }
        while let Some(held) = self.unsaid.front() {
            let said = say(held);
            if let Err(log::Unrecorded::NoWriterYet) = said {
                break;
            }
            let Some(held) = self.unsaid.pop_front() else { break };
            match said {
                Ok(()) | Err(log::Unrecorded::NoWriterYet) => self.keep(held),
                Err(log::Unrecorded::WriterGone) => self.lost(held),
            }
        }
        if !self.unsaid.is_empty() {
            self.unsaid.push_back(record); // still no writer: behind the older ones
            return;
        }
        match say(&record) {
            Ok(()) => self.keep(record),
            Err(log::Unrecorded::NoWriterYet) => self.unsaid.push_back(record),
            Err(log::Unrecorded::WriterGone) => self.lost(record),
        }
    }

    /// A record the log never took: kept here, so a window over it in this process is whole, and marked lost for a
    /// later one.
    fn lost(&mut self, record: Record<RequestId>) {
        let at = record.at();
        self.keep(record);
        self.keep(Record::Lost { since: at, at, loss: Loss::Unrecorded });
    }



    /// Read back the log's records over the horizon before `now`: what earlier processes on this node said. Returns
    /// how many records did not read.
    pub fn load(&mut self, class: &continuum_kernel::system_resources::disk_reporters::ClassWriter, now: Ms) -> Result<usize, continuum_capture::capture_log::LogError> {
        let mut malformed = 0;
        let mut read = Vec::new();
        let unread = log::load(class, now.saturating_sub(HORIZON_MS), |bytes| read.push(bytes.to_vec()))?;
        for bytes in read {
            match log::decode(&bytes) {
                Ok(record) => self.keep(record),
                Err(log::Malformed) => malformed += 1,
            }
        }
        Ok(unread + malformed)
    }

    /// A record of this process's boot, kept now and said with the first record heard (the capture writer starts after
    /// the account).
    fn held_until_heard(&mut self, record: Record<RequestId>) {
        self.unsaid.push_back(record);
    }

    /// A process began serving: its segment is said, so a window that spans a restart knows its pieces.
    pub fn begin(&mut self, at: Ms, segment: Segment) {
        self.current = Some((at, segment.clone()));
        self.held_until_heard(Record::Segment { at, segment });
    }

    /// The account of `window`, with turns still running counted up to `now`.
    pub fn window(&mut self, window: Window, now: Ms) -> WindowAccount {
        of(&self.all(), window, now)
    }

    /// The account of `window` with how much of it the store covers.
    pub fn read(&mut self, window: Window, now: Ms) -> WindowRead {
        let mut gaps = Vec::new();
        match self.records.front().map(Record::at) {
            None => gaps.push(Gap::Empty),
            Some(oldest) if oldest > window.from => gaps.push(Gap::Before(oldest)),
            Some(_) => {}
        }
        if window.to > now {
            gaps.push(Gap::Open(now));
        }
        gaps.extend(self.records.iter().filter_map(|record| match record {
            Record::Lost { since, at, loss } if window.overlaps(*since, *at) => Some(Gap::Lost(*loss)),
            _ => None,
        }));
        let coverage = Coverage { gaps };
        // the processes that served inside the window: each segment from its start to the next one's
        let mut starts: Vec<(Ms, &Segment)> = self.records.iter().filter_map(|record| match record {
            Record::Segment { at, segment } => Some((*at, segment)),
            _ => None,
        }).collect();
        // this process serves from its start however old: pruned from the records, it still begins the newest segment
        if let Some((at, segment)) = &self.current {
            if !starts.iter().any(|(began, _)| began == at) {
                starts.push((*at, segment));
                starts.sort_by_key(|(began, _)| *began);
            }
        }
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
        let records = self.all();
        let records = records.as_slice();
        let segments = parts
            .into_iter()
            .filter_map(|(began, segment, part)| part.map(|part| SegmentRead { began, segment, roster: of(records, part, now).roster }))
            .collect();
        WindowRead { account: of(records, window, now), coverage, segments }
    }
}

/// How much of a window the account holds: whole only with no gap (Codex's review: whole was the oldest timestamp
/// alone, ignoring a window that has not ended and records lost to the log).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Coverage {
    pub gaps: Vec<Gap>,
}

impl Coverage {
    /// No gap: every record of the window is in the account.
    pub const WHOLE: Coverage = Coverage { gaps: Vec::new() };

    pub fn whole(&self) -> bool {
        self.gaps.is_empty()
    }
}

/// One way a window is not whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Gap {
    /// The account holds no record at all.
    Empty,
    /// The oldest record held is from this time, inside the window: what came before is not in the account.
    Before(Ms),
    /// The window ends after now: what is still to come is not in it.
    Open(Ms),
    /// A record of the window's time is missing, and why.
    Lost(Loss),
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

/// Whether `record` is `turn`'s end, with an answer or without one.
fn ends(record: &Record<RequestId>, turn: &RequestId) -> bool {
    matches!(record, Record::Finished { turn: ended, .. } | Record::Unanswered { turn: ended, .. } if ended == turn)
}

/// The node's one store.
pub fn store() -> &'static RwLock<Store> {
    static STORE: LazyLock<RwLock<Store>> = LazyLock::new(|| RwLock::new(Store::new()));
    &STORE
}

/// What wakes the account: one of the engine's typed facts.
pub enum Heard {
    Began(Event<Stamped<EngineBegan>>),
    Unanswered(Event<Stamped<EngineUnanswered>>),
    Turn(Event<Stamped<EngineTurn>>),
    Diverged(Event<Stamped<EngineDiverged>>),
    Swap(Event<Stamped<EngineSwap>>),
    Time(Event<Stamped<EngineTime>>),
    Memory(Event<Stamped<HostFrame>>),
}

impl Heard {
    /// Which topic it came on, and its place in that topic's revisions.
    fn revision(&self) -> continuum_flow::dataflow::InputRevision {
        match self {
            Self::Began(event) => event.revision,
            Self::Unanswered(event) => event.revision,
            Self::Turn(event) => event.revision,
            Self::Diverged(event) => event.revision,
            Self::Swap(event) => event.revision,
            Self::Time(event) => event.revision,
            Self::Memory(event) => event.revision,
        }
    }

    /// When its producer said it: every fact the account hears is stamped.
    fn produced(&self) -> Ms {
        match self {
            Self::Began(event) => event.value.said_ms,
            Self::Unanswered(event) => event.value.said_ms,
            Self::Turn(event) => event.value.said_ms,
            Self::Diverged(event) => event.value.said_ms,
            Self::Swap(event) => event.value.said_ms,
            Self::Time(event) => event.value.said_ms,
            Self::Memory(event) => event.value.said_ms,
        }
    }
}

impl From<Event<Stamped<EngineBegan>>> for Heard {
    fn from(event: Event<Stamped<EngineBegan>>) -> Self {
        Self::Began(event)
    }
}

impl From<Event<Stamped<EngineUnanswered>>> for Heard {
    fn from(event: Event<Stamped<EngineUnanswered>>) -> Self {
        Self::Unanswered(event)
    }
}

impl From<Event<Stamped<HostFrame>>> for Heard {
    fn from(event: Event<Stamped<HostFrame>>) -> Self {
        Self::Memory(event)
    }
}

impl From<Event<Stamped<EngineTurn>>> for Heard {
    fn from(event: Event<Stamped<EngineTurn>>) -> Self {
        Self::Turn(event)
    }
}

impl From<Event<Stamped<EngineDiverged>>> for Heard {
    fn from(event: Event<Stamped<EngineDiverged>>) -> Self {
        Self::Diverged(event)
    }
}

impl From<Event<Stamped<EngineTime>>> for Heard {
    fn from(event: Event<Stamped<EngineTime>>) -> Self {
        Self::Time(event)
    }
}

impl From<Event<Stamped<EngineSwap>>> for Heard {
    fn from(event: Event<Stamped<EngineSwap>>) -> Self {
        Self::Swap(event)
    }
}

/// The account's part on the node: the last revision it read of each topic, so a revision it skipped (its hearing
/// window displaced the fact before it read it) is a loss it records, never a silent gap.
pub struct Account {
    heard: std::collections::HashMap<continuum_flow::dataflow::TopicName, (u64, Ms)>,
}

/// How many revisions of a topic were skipped between the last one read and `through`; none for the first one read (what
/// came before this process subscribed is not this window's loss).
fn missed(last: Option<u64>, through: u64) -> u64 {
    match last {
        Some(last) => through.saturating_sub(last).saturating_sub(1),
        None => 0,
    }
}

impl Account {
    /// The account for this process: what earlier processes on this node said over the horizon is read back from its
    /// log, then this process's segment begins under `build`.
    pub fn start(build: &str) -> Self {
        let now = EpochMs::now().millis();
        let mut store = store().write();
        match continuum_capture::capture::decision_class() {
            Ok(class) => match store.load(&class, now) {
                Ok(0) => {}
                Ok(unread) => {
                    continuum_base::probe!(class = "vitals.account.unread", unread, "account records in the log did not read: a window over them misses them");
                    store.held_until_heard(Record::Lost { since: now.saturating_sub(HORIZON_MS), at: now, loss: Loss::Unread(unread as u64) });
                }
                Err(error) => continuum_base::probe!(class = "vitals.account.unloaded", error = %error, "the account's log did not read: windows before this process are not covered"),
            },
            Err(error) => continuum_base::probe!(class = "vitals.account.unloaded", error = %error, "the decision class did not resolve: windows before this process are not covered"),
        }
        store.begin(now, Segment { build: build.to_owned(), pid: std::process::id() });
        Self { heard: std::collections::HashMap::new() }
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
        wiring.hear_on::<Stamped<EngineTurn>>(&node, ENGINE_TURN, window);
        wiring.hear_on::<Stamped<EngineDiverged>>(&node, ENGINE_DIVERGED, window);
        wiring.hear_on::<Stamped<EngineSwap>>(&node, ENGINE_SWAP, window);
        wiring.hear_on::<Stamped<EngineTime>>(&node, ENGINE_TIME, window);
        wiring.hear_on::<Stamped<HostFrame>>(&node, HOST_MEMORY, window);
        wiring.hear_on::<Stamped<EngineBegan>>(&node, ENGINE_TURN_BEGAN, window);
        wiring.hear_on::<Stamped<EngineUnanswered>>(&node, ENGINE_TURN_UNANSWERED, window);
    }

    async fn handle(&mut self, heard: Heard, _ctx: &mut Ctx<Self>) {
        // every fact is dated by the moment its producer said it, never by when a backlog let it be heard
        let revision = heard.revision();
        let produced = heard.produced();
        let last = self.heard.insert(revision.topic, (revision.through, produced));
        let skipped = missed(last.map(|(through, _)| through), revision.through);
        let mut store = store().write();
        if skipped > 0 {
            continuum_base::probe!(class = "vitals.account.dropped", topic = revision.topic.0, skipped, "the account's hearing window displaced facts before it read them");
            // the displaced facts were said between the last one confirmed on this topic and this one: every window over
            // that span is short (Codex: a loss dated only at dequeue left the window before it reading whole)
            let since = match last {
                Some((_, confirmed)) => confirmed,
                None => produced,
            };
            store.said(Record::Lost { since, at: produced, loss: Loss::Dropped(skipped) });
        }
        match heard {
            Heard::Began(event) => {
                store.said(Record::Began { at: event.value.said_ms, turn: event.value.fact.request, persona: event.value.fact.persona });
            }
            Heard::Unanswered(event) => {
                let EngineUnanswered(ended) = &event.value.fact;
                store.said(Record::Unanswered { at: event.value.said_ms, turn: ended.request, persona: ended.persona });
            }
            Heard::Turn(event) => {
                let turn = event.value.fact.request;
                store.said(Record::Finished { at: event.value.said_ms, turn, measured: event.value.fact.served.clone() });
            }
            Heard::Diverged(event) => store.said(Record::Diverged { at: event.value.said_ms, diverged: event.value.fact }),
            Heard::Swap(event) => {
                let swap = event.value.fact;
                store.said(Record::Swapped { at: event.value.said_ms, persona: swap.persona, took: swap.took, copied: Some(swap.traffic) });
                for time in swap.landed.iter().flatten() {
                    store.said(Record::MoveTimed { at: event.value.said_ms, persona: swap.persona, time: *time });
                }
            }
            Heard::Time(event) => store.said(Record::CoreTime { at: event.value.fact.to_ms, time: event.value.fact }),
            Heard::Memory(event) => {
                let frame = event.value.fact;
                let ours = match frame.ours {
                    Reading::Measured(bytes) => Some(bytes),
                    Reading::Unavailable => None,
                };
                store.said(Record::Memory { at: event.value.said_ms, free: frame.free, ours });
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
    use continuum_engine::inference::engine_turn::Served;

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

    // what this catches (the M5, 2026-12-23 01:16:05Z: two vitals.account.unrecorded at boot; Codex on #6521): records
    // said before boot starts the node capture writer counted lost instead of held, so a later process misses the
    // segment naming the build; a held backlog replayed on every arrival (N(N+1)/2 attempts); a flush out of order; and
    // a held record kept past what any reload reads.
    #[test]
    fn records_said_before_the_writer_starts_are_held_then_written_in_order_once() {
        let mut store = Store::new();
        let now = EpochMs::now().millis();
        let (mut attempts, mut written, mut ready) = (0usize, Vec::new(), false);
        store.begin(now, Segment { build: "held".into(), pid: 1 });
        for i in 0..1000 {
            store.said_through(Record::Memory { at: now + i, free: i, ours: None }, |record| {
                attempts += 1;
                if ready { written.push(record.at()); Ok(()) } else { Err(log::Unrecorded::NoWriterYet) }
            });
        }
        assert_eq!((store.unsaid.len(), attempts), (1001, 1000), "everything is held, one attempt per arrival, never a replay of the backlog");
        assert!(!store.all().iter().any(|r| matches!(r, Record::Lost { .. })), "nothing is counted lost while no writer runs yet");
        ready = true;
        store.said_through(Record::Memory { at: now + 1000, free: 0, ours: None }, |record| {
            if ready { written.push(record.at()); Ok(()) } else { Err(log::Unrecorded::NoWriterYet) }
        });
        let mut expected = vec![now];
        expected.extend((0..=1000).map(|i| now + i));
        assert_eq!((written, store.unsaid.len()), (expected, 0), "once the writer takes them, every held record is written once, oldest first, then the new one");
        store.begin(now, Segment { build: "late".into(), pid: 2 });
        store.said_through(Record::Memory { at: now + HORIZON_MS + 1, free: 0, ours: None }, |_| Err(log::Unrecorded::NoWriterYet));
        assert_eq!(store.unsaid.len(), 1, "a held record past what any reload reads is let go (as lost); only the new one waits");
    }

    // what this catches (slice 1's topic, proven end to end): a finished turn said by the engine on `engine/turn` that
    // never reaches the account, so a window reads empty while the node works. One turn said on the node is one
    // completion in the window around it, with its tokens.
    #[tokio::test]
    async fn a_turn_said_on_the_node_is_one_completion_in_the_account() {
        let bus = Arc::new(Bus::new());
        let mut owner = Owner::with_bus(Arc::clone(&bus), OwnerId(Uuid::new_v4()), 0);
        let _account = owner.start(Account { heard: std::collections::HashMap::new() });
        let from = EpochMs::now().millis();
        let her = Uuid::new_v4();
        say_turn(EngineTurn {
            request: continuum_engine::ai::RequestId::mint(),
            served: Served {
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
                encodes: None,
                gpu_ms: 0,
                sample_ms: 0,
                generated: 321,
                total_ms: 5_600,
                    },
        });
        assert_eq!(handled(&bus, 1).await, 1, "the turn reached the account");
        let now = EpochMs::now().millis();
        let Some(window) = Window::new(from, now + 1) else { panic!("a window around the turn") };
        let account = store().write().window(window, now);
        assert_eq!((account.completions, account.residents, account.fresh_tokens, account.generated_tokens), (1, 1, 27_364 - 26_432, 321));
    }

    const HOUR: Ms = 3_600_000;

    // what this catches (Codex's review: coverage ignored stream revision gaps): facts the hearing window displaced before
    // the account read them, which would leave a window short while it read as whole. A skipped revision is counted; the
    // first revision read (what came before the account subscribed) and consecutive ones are no loss.
    #[test]
    fn a_skipped_revision_is_a_counted_loss() {
        assert_eq!(missed(None, 7), 0, "the first fact read: nothing before it is this account's to have heard");
        assert_eq!(missed(Some(7), 8), 0, "the next revision");
        assert_eq!(missed(Some(8), 12), 3, "revisions 9, 10 and 11 were displaced unread");
    }

    // what this catches (Codex's review of the account): a window called whole because its oldest record precedes it,
    // while the window has not ended or a record of its time never reached the log. A closed window over records is
    // whole; one ending after now is Open; one holding a lost record names the loss; an empty store is Empty.
    #[test]
    fn a_window_is_whole_only_when_it_has_ended_and_lost_nothing() {
        let mut store = Store::new_for_test();
        let Some(empty) = Window::new(HOUR, 2 * HOUR) else { panic!("a window") };
        assert_eq!(store.read(empty, 3 * HOUR).coverage.gaps, vec![Gap::Empty]);
        store.keep(Record::Memory { at: 0, free: 1, ours: None });
        store.keep(Record::Memory { at: HOUR + 1, free: 1, ours: None });
        let Some(closed) = Window::new(HOUR, 2 * HOUR) else { panic!("a window") };
        assert!(store.read(closed, 3 * HOUR).coverage.whole(), "records before it, ended, nothing lost");
        assert_eq!(store.read(closed, HOUR + 5).coverage.gaps, vec![Gap::Open(HOUR + 5)], "it ends after now");
        store.keep(Record::Lost { since: HOUR + 2, at: HOUR + 2, loss: Loss::Unrecorded });
        assert_eq!(store.read(closed, 3 * HOUR).coverage.gaps, vec![Gap::Lost(Loss::Unrecorded)]);
        let Some(earlier) = Window::new(0, 1) else { panic!("a window") };
        assert!(store.read(earlier, 3 * HOUR).coverage.whole(), "a loss outside the window is not this window's gap");
    }

    // what this catches (Codex's third pass: a loss dated only when it was heard left the window before it reading whole):
    // facts displaced between one confirmed at 14 minutes and the next at 16 leave both adjacent windows short; a window
    // outside that span is whole.
    #[test]
    fn a_drop_between_two_windows_leaves_both_short() {
        const MIN: Ms = 60_000;
        let mut store = Store::new_for_test();
        store.keep(Record::Memory { at: 0, free: 1, ours: None });
        store.keep(Record::Lost { since: 14 * MIN, at: 16 * MIN, loss: Loss::Dropped(2) });
        let read = |store: &mut Store, from, to| match Window::new(from, to) {
            Some(window) => store.read(window, HOUR).coverage.gaps,
            None => panic!("a window"),
        };
        assert_eq!(read(&mut store, 0, 15 * MIN), vec![Gap::Lost(Loss::Dropped(2))], "the window it began in");
        assert_eq!(read(&mut store, 15 * MIN, 30 * MIN), vec![Gap::Lost(Loss::Dropped(2))], "the window it ended in");
        assert!(read(&mut store, 30 * MIN, 45 * MIN).is_empty(), "a window after it is whole");
    }

    // what this catches (Codex's review: Sahar had been running past the two-hour horizon, and pruning her admission made
    // her stalled turn vanish): a turn still open when its admission is pruned shows its work in every window after.
    #[test]
    fn a_turn_open_past_the_horizon_still_shows_its_work() {
        let mut store = Store::new_for_test();
        let sahar = continuum_engine::ai::RequestId::mint();
        store.keep(Record::Began { at: 0, turn: sahar, persona: uuid::Uuid::from_u128(0x5a4a) });
        store.keep(Record::Memory { at: 3 * HOUR, free: 1, ours: None });
        assert!(!store.records.iter().any(|record| matches!(record, Record::Began { .. })), "her admission is past the horizon");
        let Some(window) = Window::new(3 * HOUR - 60_000, 3 * HOUR) else { panic!("a window") };
        let account = store.read(window, 3 * HOUR).account;
        assert_eq!((account.occupancy_ms, account.residents, account.unfinished_at_start, account.unfinished_at_end), (60_000, 1, 1, 1));
    }

    // what this catches (Codex's review: pruning by age dropped the process's start, so a window two hours on read with
    // no segment named): this process's segment is named in every window it served, however long ago it began.
    #[test]
    fn this_process_is_named_in_a_window_after_its_start_is_pruned() {
        let mut store = Store::new_for_test();
        store.begin(0, Segment { build: "9e04041b79".into(), pid: 11_685 });
        store.keep(Record::Memory { at: 3 * HOUR, free: 1, ours: None });
        assert!(!store.records.iter().any(|record| matches!(record, Record::Segment { .. })), "its record is past the horizon");
        let Some(window) = Window::new(3 * HOUR - 60_000, 3 * HOUR + 1) else { panic!("a window") };
        let read = store.read(window, 4 * HOUR);
        assert_eq!(read.segments.iter().map(|s| (s.began, s.segment.build.as_str())).collect::<Vec<_>>(), vec![(0, "9e04041b79")]);
    }
}
