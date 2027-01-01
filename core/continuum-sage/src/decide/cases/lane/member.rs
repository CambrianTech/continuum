//! Per-request evidence from one physical step. Timing belongs to the group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Request(pub [u8; 16]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StepPhase {
    Prefill,
    Decode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StepEnd {
    Continues,
    Done,
    Withdrawn,
    Failed,
    Retry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Member<K> {
    pub stream: K,
    pub request: Request,
    pub bound: bool,
    /// Entry coordinate used by the phase (physical prefill row or logical decode position).
    pub at: u64,
    pub phase: StepPhase,
    /// Rows applied to KV by this step.
    pub applied: u64,
    /// Entry expected if this request continues. The last visual step changes coordinates.
    pub expected: u64,
    /// Tokens sent to Emit, including the final token that can end without a device step.
    pub emitted: u64,
    pub end: StepEnd,
}
