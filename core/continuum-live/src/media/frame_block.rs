//! The camera's frame block as the core holds it: mapped where the bridge wrote it, and its memory claimed on the
//! node's one board for as long as the reader or any lease keeps it mapped (`Regions::opened`).
//!
//! New root in this crate, and why: until now the bridge reader mapped the announced file itself
//! (`continuum_frame_block::Reader::open`), which no ledger counted. The mapping is `continuum_frame_block`'s, the
//! claim is `continuum_kernel`'s `Topology`; this names the pair once so every holder of a frame says one type.

use continuum_blocks::{Region, RegionRefusal, Regions, TierKind};
use continuum_frame_block::{Announced, Release};
use continuum_kernel::resources::topology::{NoNode, Topology};

/// A mapped camera block whose memory the node's board counts.
pub type Reader = continuum_frame_block::Reader<Region>;
/// One frame's planes, held in such a block.
pub type Lease = continuum_frame_block::Lease<Region>;

/// Why an announced block is not held.
#[derive(Debug, thiserror::Error)]
pub enum Unheld {
    #[error("the announced file could not be mapped: {0}")]
    File(#[from] std::io::Error),
    #[error("the node's regions could not be reached: {0}")]
    Node(#[from] NoNode),
    #[error("the node refused the block's memory: {0}")]
    Refused(#[from] RegionRefusal),
}

/// Map the block a track announced and claim its memory. Frame bytes are host memory the CPU reads and a device
/// wraps in place, so they are counted as `Ram` whatever the device (the board keeps one host-memory axis).
/// `released` is as in [`continuum_frame_block::Reader::over`].
pub fn open(announced: Announced, released: impl Fn(Release) + Send + Sync + 'static) -> Result<Reader, Unheld> {
    let region = Topology::node(TierKind::Ram)?.opened(announced.map()?)?;
    Ok(Reader::over(region, announced.source, announced.generation, released))
}

/// A real camera block for tests that hold a frame's planes, its mapping held as the core holds one (unclaimed:
/// a test has no board).
#[cfg(any(test, feature = "test-fixtures"))]
pub fn camera(source: continuum_frame::SourceId, size: (std::num::NonZeroU32, std::num::NonZeroU32), slots: u8) -> Result<Camera, continuum_frame_block::fixture::CameraError> {
    Camera::held(source, size, slots, |mapping| Region::opened(TierKind::Ram, mapping))
}

#[cfg(any(test, feature = "test-fixtures"))]
pub type Camera = continuum_frame_block::fixture::Camera<Region>;
