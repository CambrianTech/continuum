//! Where a persona's bytes are: residency tiers behind one contract.

mod execute;
mod fence;
mod learn;
mod shared_blocks;
mod tier;

pub use execute::{Branch, Completion, Execute, Perceive, Recovered};
pub use fence::{By, DeviceTime, Direction, Fence, FenceTag, Landed, Traffic, LANDED_PER_MOVE};
pub use learn::{Learns, LessonRows, Price, Unit};
pub use shared_blocks::{Attached, Basis, BlockKey, Chain, SharedBlocks};
pub use tier::{Native, OsFailure, OsStep, Tier, TierRefusal};
