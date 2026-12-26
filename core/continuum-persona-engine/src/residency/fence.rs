//! Completion of a transfer, tied to what it moves. Readiness is never exposed before its fence
//! completes, and a fence for another mind or direction is never accepted.

use crate::persona::MindId;

/// Which way a transfer moves her blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Into the execution stream (staging her as next).
    In,
    /// Out of the execution stream to her tier (retiring her).
    Out,
}

/// What a fence moves: whose blocks (her mind: persona and generation), which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FenceTag {
    pub mind: MindId,
    pub direction: Direction,
}

/// A transfer's completion, as the tier that issued it reports it.
pub trait Fence {
    /// What this transfer moves.
    fn tag(&self) -> FenceTag;
    /// Whether every byte of the transfer has landed.
    fn complete(&self) -> bool;
    /// How it moved her blocks.
    fn by(&self) -> By;
    /// What it copied: none for a move by pointer.
    fn traffic(&self) -> Traffic;
    /// Earlier moves of hers whose copies landed by the time this one began, timed on the device.
    fn landed(&self) -> Landed;
}

/// How many earlier moves one move reports landed; more wait for the next move, never dropped.
pub const LANDED_PER_MOVE: usize = 4;

/// One earlier move's copies as the device timed them once they landed: which move (`Traffic::move_id`), which way,
/// the longest backend's copy time (backends overlap, never summed), the backends, and whether every one could time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceTime {
    pub move_id: u64,
    pub direction: Direction,
    pub device: std::time::Duration,
    pub legs: u32,
    pub timed: bool,
}

/// The earlier moves a move reports landed, oldest first.
pub type Landed = [Option<DeviceTime>; LANDED_PER_MOVE];

/// What one transfer copied, as the tier counted it when it queued the copies (bytes, never estimated): her attention
/// rows, her recurrent state, the attention rows a save did not copy because the stream still held them as she was
/// loaded, and the device queues it waited on because her previous move's copies had not landed (0: they cost the
/// CPU nothing).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    pub kv_bytes: u64,
    pub rs_bytes: u64,
    pub kept_rows: u64,
    pub waited: u64,
    /// Which of her moves this is (her blocks count them from 1; 0 where the tier does not number moves).
    pub move_id: u64,
}

/// How a transfer moved her blocks: by pointer (her storage is the stream's view, so no byte moves) or by copying
/// her rows (a device that cannot view her storage, CUDA today; or a context whose layout holds none by pointer).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Pointer,
    Copy,
}
