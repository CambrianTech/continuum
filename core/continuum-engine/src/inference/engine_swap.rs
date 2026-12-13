//! `engine/swap`: every transfer of a mind's blocks, said on the node's bus as it lands (MIND-PARTS §7: today's
//! probe promoted to a topic, `Public`). Each says whose blocks moved, which way, whether by pointer or by copying
//! her rows, and how long the move took, so a swap's cost is read live by any part, the health line or the desktop.
//! On 2026-11-29 the M5's four-stream Core and the 5090's CUDA both moved minds by copy, at very different costs, and
//! only a replay could tell which: this is the receipt per move.

use std::sync::OnceLock;
use std::time::Duration;

use continuum_flow::dataflow::{Emitter, TopicName};
use continuum_persona_engine::engine::Swapped;
use continuum_persona_engine::residency::By;
pub use continuum_persona_engine::residency::{DeviceTime, Direction, Landed, Traffic};
use continuum_sage::component::{node, Taken};
use parking_lot::Mutex;
use uuid::Uuid;

/// The node topic every engine's swaps are said on.
pub const ENGINE_SWAP: TopicName = TopicName("engine/swap");

/// One move of a mind's blocks, as the engine measured it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineSwap {
    pub persona: Uuid,
    pub direction: Direction,
    pub by: By,
    pub took: Duration,
    /// What the move copied (enqueued; `waited` says whether her previous move's copies were still in flight).
    pub traffic: Traffic,
    /// Her earlier moves that landed by the time this one began, timed on the device.
    pub landed: Landed,
}

impl From<Swapped> for EngineSwap {
    fn from(swapped: Swapped) -> Self {
        Self { persona: swapped.tag.mind.persona.0, direction: swapped.tag.direction, by: swapped.by, took: swapped.took, traffic: swapped.traffic, landed: swapped.landed }
    }
}

/// The node's one emitter of `engine/swap`: every driver this process starts says on it, so a driver that starts
/// again keeps the same stream.
fn emitter() -> &'static Result<Mutex<Emitter<continuum_base::time::Stamped<EngineSwap>>>, Taken> {
    static NODE: OnceLock<Result<Mutex<Emitter<continuum_base::time::Stamped<EngineSwap>>>, Taken>> = OnceLock::new();
    NODE.get_or_init(|| node().emitter::<continuum_base::time::Stamped<EngineSwap>>(ENGINE_SWAP).map(Mutex::new))
}

/// Say `swap` on the node's bus, with its probe when it is worth a row.
pub fn say(swap: EngineSwap) {
    if continuum_persona_llama::worth_a_row(swap.took, swap.traffic.kv_bytes.saturating_add(swap.traffic.rs_bytes)) {
    continuum_base::probe!(
        class = "engine.swap",
        persona = %swap.persona,
        direction = ?swap.direction,
        by = ?swap.by,
        took_us = swap.took.as_micros() as u64,
        kv_bytes = swap.traffic.kv_bytes,
        rs_bytes = swap.traffic.rs_bytes,
        kept_rows = swap.traffic.kept_rows,
        waited = swap.traffic.waited,
        move_id = swap.traffic.move_id,
        "a mind's blocks moved"
    );
    }
    for time in swap.landed.iter().flatten() {
        continuum_base::probe!(
            class = "engine.swap.device",
            persona = %swap.persona,
            move_id = time.move_id,
            direction = ?time.direction,
            device_us = time.device.as_micros() as u64,
            legs = time.legs,
            timed = time.timed,
            "an earlier move's copies landed: their device time"
        );
    }
    match emitter() {
        Ok(emitter) => {
            emitter.lock().emit(continuum_base::time::Stamped::now(swap));
        }
        Err(taken) => continuum_base::probe!(
            class = "engine.swap.unsaid",
            topic = taken.0 .0,
            "another writer holds engine/swap on this node's bus: the swap is in the probe line only"
        ),
    }
}
