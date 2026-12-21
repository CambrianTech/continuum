//! The serving key: everything a step's cost depends on that does not change while an engine runs.
//! Two engines differing in any field measure different costs, so a cost measured under one key
//! never answers for another.

use crate::inference::stream_cost::CostContract;

/// The engine side of the key: the build it runs and the contract its KV holds under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineKey {
    /// The engine binary's content digest.
    pub build: [u8; 32],
    /// Backend, KV cache type and paged layout (`stream_cost::CostContract`, one owner).
    pub contract: CostContract,
}

/// The device side of the key: its class and the memory it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceKey {
    /// The device's name as its backend reports it (`Apple M5 Max`, `NVIDIA GeForce RTX 5090`).
    pub class: String,
    pub capacity_bytes: u64,
}

/// One serving key. Built once at an engine's launch and held by the owner; the engine's lane
/// refers to it by the profile it feeds, never by cloning it per step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServingKey {
    /// The weights file's content digest: a requantized or replaced file is another key.
    pub model: [u8; 32],
    /// The weights' quantization (`Q4_K_M`), as the file's header says it.
    pub quant: String,
    pub engine: EngineKey,
    pub device: DeviceKey,
}
