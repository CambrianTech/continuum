//! What native code reports it would hold for learning, row by row, typed at this boundary: the one
//! owner of the measured roles (Codex on #6254), so a memory owner matches allocator scope without
//! parsing names.

use std::ffi::CStr;

/// What a measured row of memory is held for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryRole {
    /// A shadow adapter's weights, from the adapter measurement.
    Weights,
    /// The optimizer's device state (its moments), static for the shadow's life.
    OptimizerStatic,
    /// The optimizer's host state.
    OptimizerHost,
    /// The walk's host memory for a lesson: its gradient accumulator and its recurrent checkpoints.
    WalkHost,
    /// What a lesson's largest tile needs in all of a shared compute buffer: the bound native admission holds its
    /// graph to, never leased (the buffer already holds part of it).
    SharedComputeRequired,
    /// Shared workspace the context already holds: evidence, never a further lease.
    SharedComputeHeld,
    /// What the buffer must grow past what it holds for that tile (`required - held`): the leased part, since the
    /// allocator frees what it holds before it allocates the larger buffer (ggml-alloc's realloc).
    SharedComputeGrowth,
}

impl MemoryRole {
    /// The role native code names `kind`; an unknown name is `None`, refused by the caller, never
    /// charged under a guessed role.
    pub fn of(kind: &CStr) -> Option<Self> {
        match kind.to_bytes() {
            b"optimizer_static_required" => Some(Self::OptimizerStatic),
            b"optimizer_host_required" => Some(Self::OptimizerHost),
            b"shared_compute_required" => Some(Self::SharedComputeRequired),
            b"shared_compute_held" => Some(Self::SharedComputeHeld),
            b"walk_host_required" => Some(Self::WalkHost),
            _ => None,
        }
    }

    /// Whether a row of this role is memory leased for learning, or a bound and evidence that are not: the one
    /// counting rule every lease, view and fit counts by.
    pub fn leases(self) -> bool {
        match self {
            Self::Weights | Self::OptimizerStatic | Self::OptimizerHost | Self::WalkHost | Self::SharedComputeGrowth => true,
            Self::SharedComputeRequired | Self::SharedComputeHeld => false,
        }
    }
}

/// One row native code reported: where it lives, what it is for, and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRow {
    pub device: String,
    pub buffer_type: String,
    pub role: MemoryRole,
    pub bytes: u64,
    pub host: bool,
}

impl MemoryRow {
    /// One growth row per shared compute buffer `rows` require: what it must grow past what it holds, zero when the
    /// buffer holds enough. A buffer with no held row holds nothing.
    pub fn growths(rows: &[MemoryRow]) -> Vec<MemoryRow> {
        let same = |a: &MemoryRow, b: &MemoryRow| a.device == b.device && a.buffer_type == b.buffer_type && a.host == b.host;
        rows.iter()
            .filter(|row| row.role == MemoryRole::SharedComputeRequired)
            .map(|required| {
                let held = rows.iter().filter(|row| row.role == MemoryRole::SharedComputeHeld && same(row, required)).map(|row| row.bytes).max();
                let bytes = match held {
                    Some(held) => required.bytes.saturating_sub(held),
                    None => required.bytes,
                };
                MemoryRow { role: MemoryRole::SharedComputeGrowth, bytes, ..required.clone() }
            })
            .collect()
    }
}
