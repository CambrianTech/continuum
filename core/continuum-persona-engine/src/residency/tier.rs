//! [`Tier`]: one contract for every residency tier (device VRAM, pinned host RAM, the unified
//! pool, flash). An adapter holds only the calls that differ; the pipeline never branches on
//! which tier it has.

use super::Direction;
use crate::persona::MindId;

/// A tier could not take or give a mind's bytes: named, so the engine keeps her where she is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{tier}: {reason} for {mind:?}{native}")]
pub struct TierRefusal {
    pub tier: &'static str,
    pub mind: MindId,
    pub reason: &'static str,
    /// The backend's own refusal, kept rather than erased.
    pub native: Native,
}

impl TierRefusal {
    /// Whether the device failed: no step runs on this engine again.
    pub fn device_failed(&self) -> bool {
        matches!(self.native, Native::DeviceFailed(_))
    }

    /// Whether the device had no memory for what was asked: room made (a parked mind giving back rows) lets it go on.
    pub fn no_room(&self) -> bool {
        matches!(self.native, Native::NoRoom { .. })
    }
}

/// The step of a file write or read the OS refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsStep {
    Open,
    Write,
    Flush,
    Close,
    Replace,
    Read,
}

/// A file call the OS refused: its step and the OS's error (errno, or GetLastError for a Windows replace; 0 for a read
/// that met the end of a short file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsFailure {
    pub step: OsStep,
    pub os_error: i32,
}

/// What the backend itself said when the tier refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Native {
    /// The refusal is the tier's own (a precondition it checked); the backend was not asked.
    NotAsked,
    /// The backend refused, by its status and the name it gives that status, and, for a file the OS refused, the
    /// step and the OS's error (a stop that could not write her record says which call failed and why).
    Refused { status: i32, name: String, os: Option<OsFailure> },
    /// The backend refused with a message and no status.
    Reported(String),
    /// The device had no memory for it, by the backend's status and name: nothing changed, and it goes on once room is
    /// made (UNIFIED-PAGING, storage committed on touch).
    NoRoom { status: i32, name: String },
    /// The device failed a compute: its backend refuses every later step, so nothing more runs on this engine
    /// (its message kept). The engine's owner ends it and a new one serves.
    DeviceFailed(String),
}

impl std::fmt::Display for Native {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAsked => Ok(()),
            Self::Refused { status, name, os: None } => write!(f, " (backend status {status}: {name})"),
            Self::Refused { status, name, os: Some(os) } => write!(f, " (backend status {status}: {name} at {:?}, OS error {})", os.step, os.os_error),
            Self::Reported(message) => write!(f, " (backend: {message})"),
            Self::NoRoom { status, name } => write!(f, " (no device memory: backend status {status}: {name})"),
            Self::DeviceFailed(message) => write!(f, " (the device failed: {message})"),
        }
    }
}

/// A residency tier: the native moves of a mind's blocks. It is handed the blocks it moves (her unit
/// carries them, CONTINUUM-ENGINE 4.17) and keeps only which stream holds which mind; giving a mind up
/// is dropping her unit, so there is no release here.
pub trait Tier {
    type Fence: super::Fence;
    /// Her blocks in this tier's form.
    type Blocks;

    /// The tier's name, for refusals and receipts.
    fn name(&self) -> &'static str;

    /// New blocks for `mind` (a mind seen for the first time, or a new epoch of her), stamped with her
    /// owner: what her unit carries from then on.
    fn blocks_for(&mut self, mind: MindId) -> Result<Self::Blocks, TierRefusal>;

    /// Begin moving `mind`'s `blocks` in `direction` (into the execution stream, layer order behind
    /// compute; or out of it into her blocks). The fence it returns is tagged with her mind and the
    /// direction, so [`crate::pipeline::Roles`] accepts it only for that unit.
    fn begin(&mut self, mind: MindId, blocks: &mut Self::Blocks, direction: Direction) -> Result<Self::Fence, TierRefusal>;

    /// Make the first `rows` rows of the bound `mind` resident before a step writes them, where her storage is
    /// committed on touch (at once where it is held whole). [`TierRefusal::no_room`] when the device has no memory
    /// for them: nothing changed, and room made by [`Self::give_back`] lets it go on.
    fn commit(&mut self, mind: MindId, rows: u32) -> Result<(), TierRefusal>;

    /// A parked `mind` gives back the device memory under her rows from `keep` on; they wait in host memory and her
    /// next move in brings exactly them back. Returns the bytes her storage holds on the device after it. Refused while
    /// she is bound.
    fn give_back(&mut self, mind: MindId, blocks: &mut Self::Blocks, keep: u32) -> Result<usize, TierRefusal>;
}
