//! How the device encoded its command buffers: the fork's encoder replay (ggml-metal-replay.h), read as counts.
//!
//! A decode graph llama reuses token after token encodes the same calls every time, so the fork records its first
//! encode and replays it, skipping the op layer on the CPU. Every encode that did not replay names why, so a lost
//! replay is a loud number on the turn, never a quiet slower step. Process-wide counts since start; a reader takes
//! the difference across the span it measures ([`EncodeCounts::since`]). Only Metal replays: elsewhere there are
//! no counts (`None`), never zeros standing for them.

#[cfg_attr(feature = "metal", path = "encode_replay/metal.rs")]
#[cfg_attr(not(feature = "metal"), path = "encode_replay/none.rs")]
mod device;

/// Command buffers encoded, by how.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EncodeCounts {
    /// Replayed from the stream their graph recorded.
    pub replayed: u64,
    /// Encoded op by op with no finished stream to replay: a graph's first compute, or one whose last encode stopped early.
    pub unrecorded: u64,
    /// Encoded op by op because the command buffer's stream was another graph's, or another node range of it.
    pub other_graph: u64,
    /// Encoded op by op because a device buffer was freed after the stream was recorded.
    pub buffers_freed: u64,
    /// Device buffers freed.
    pub frees: u64,
}

impl EncodeCounts {
    /// The device's counts now, where its encoder replays.
    pub fn now() -> Option<Self> {
        device::counts()
    }

    /// What happened between `before` and these counts.
    pub fn since(self, before: Self) -> Self {
        Self {
            replayed: self.replayed.saturating_sub(before.replayed),
            unrecorded: self.unrecorded.saturating_sub(before.unrecorded),
            other_graph: self.other_graph.saturating_sub(before.other_graph),
            buffers_freed: self.buffers_freed.saturating_sub(before.buffers_freed),
            frees: self.frees.saturating_sub(before.frees),
        }
    }
}

impl std::ops::AddAssign for EncodeCounts {
    fn add_assign(&mut self, other: Self) {
        self.replayed += other.replayed;
        self.unrecorded += other.unrecorded;
        self.other_graph += other.other_graph;
        self.buffers_freed += other.buffers_freed;
        self.frees += other.frees;
    }
}
