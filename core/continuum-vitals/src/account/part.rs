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
use continuum_flow::Qos;
use continuum_sage::component::{node, Component, Ctx, Wiring};
use parking_lot::RwLock;

use super::{of, Ms, Record, Window, WindowAccount};

/// How far back the store keeps records: two health hours, so a window and the baseline it is compared with are both
/// held (the health line closes one hour; a comparison reads the hour before it).
pub const HORIZON_MS: Ms = 2 * 3_600_000;

/// The node's records over the horizon, oldest first. A finished turn is keyed by its order of arrival: no turn's begin
/// is said yet, so each finish starts its own interval at its measured length back from its end.
pub struct Store {
    records: VecDeque<Record<u64>>,
    finished: u64,
}

impl Store {
    const fn new() -> Self {
        Self { records: VecDeque::new(), finished: 0 }
    }

    /// Keep `record`, and let go of every record older than the horizon before it.
    fn keep(&mut self, record: Record<u64>) {
        let horizon = record.at().saturating_sub(HORIZON_MS);
        while self.records.front().is_some_and(|oldest| oldest.at() < horizon) {
            self.records.pop_front();
        }
        self.records.push_back(record);
    }

    fn finished(&mut self, at: Ms, measured: EngineTurn) {
        let turn = self.finished;
        self.finished += 1;
        self.keep(Record::Finished { at, turn, measured });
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
        WindowRead { account: self.window(window, now), coverage }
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
    }

    async fn handle(&mut self, heard: Heard, _ctx: &mut Ctx<Self>) {
        // stamped as heard: the topic is said as the engine measures, so its delay is the queue's, not the fact's
        let at = EpochMs::now().millis();
        let mut store = store().write();
        match heard {
            Heard::Turn(event) => store.finished(at, event.value.as_ref().clone()),
            Heard::Diverged(event) => store.keep(Record::Diverged { at, diverged: *event.value }),
            Heard::Swap(event) => {
                let swap = *event.value;
                store.keep(Record::Swapped { at, persona: swap.persona, took: swap.took });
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
