//! The camera's frame block as the core holds it: mapped where the bridge wrote it, and its memory claimed on the
//! node's one board for as long as the reader or any lease keeps it mapped (`Regions::opened`). The luma ring
//! beside it is held the same way under its own claim.
//!
//! New root in this crate, and why: until now the bridge reader mapped the announced file itself
//! (`continuum_frame_block::Reader::open`), which no ledger counted. The mapping is `continuum_frame_block`'s, the
//! claim is `continuum_kernel`'s `Topology`; this names the pair once so every holder of a frame says one type.

use continuum_blocks::{Region, RegionRefusal, Regions, TierKind};
use continuum_frame_block::luma::AnnouncedLuma;
use continuum_frame_block::voice::VoiceRing;
use continuum_frame_block::RingError;
use continuum_frame_block::{Announced, Release};
use continuum_kernel::resources::topology::{NoNode, Topology};

/// A mapped camera block whose memory the node's board counts.
pub type Reader = continuum_frame_block::Reader<Region>;
/// One frame's planes, held in such a block.
pub type Lease = continuum_frame_block::Lease<Region>;
/// A publication's mapped luma ring, claimed the same way under a claim of its own: it lives as long as its own
/// readers and holds, whatever becomes of the full-frame block beside it.
pub type LumaReader = continuum_frame_block::luma::LumaReader<Region>;
/// One entry of such a ring, held.
pub type LumaHeld = continuum_frame_block::luma::LumaHeld<Region>;
/// A voice's mapped ring of samples, claimed the same way.
pub type VoiceReader = continuum_frame_block::voice::VoiceReader<Region>;
/// One span of such a ring, held.
pub type VoiceHeld = continuum_frame_block::voice::VoiceHeld<Region>;
/// Which opening of a publication's block a reader, a lease or a ring is of, and what the close of one ends.
pub use continuum_frame_block::{Close, Opening};

/// Where a holder of camera blocks gets its regions: the node's board in the core ([`node`]), a fixture's pages
/// in a test. Asked at each announcement, so a block announced before the board exists is refused by name and
/// the next one is not.
pub type Node = fn() -> Result<Box<dyn Regions>, NoNode>;

/// The node's regions. Camera bytes are host memory the CPU reads and a device wraps in place, so they are
/// counted as `Ram` whatever the device (the board keeps one host-memory axis).
pub fn node() -> Result<Box<dyn Regions>, NoNode> {
    Ok(Box::new(Topology::node(TierKind::Ram)?))
}

/// Why an announced block or ring is not held.
#[derive(Debug, thiserror::Error)]
pub enum Unheld {
    #[error("the announced file could not be mapped: {0}")]
    File(#[from] std::io::Error),
    #[error(transparent)]
    Ring(#[from] RingError),
    #[error("the node's regions could not be reached: {0}")]
    Node(#[from] NoNode),
    #[error("the node refused the mapping's memory: {0}")]
    Refused(#[from] RegionRefusal),
}

/// Map the block a track announced and claim its memory in `regions`. `released` is as in
/// [`continuum_frame_block::Reader::over`].
pub fn open(regions: &dyn Regions, announced: Announced, released: impl Fn(Release) + Send + Sync + 'static) -> Result<Reader, Unheld> {
    let region = regions.opened(announced.map()?)?;
    Ok(Reader::over(region, announced.source, announced.generation, released))
}

/// Map the luma ring a track announced and claim its memory in `regions`.
pub fn open_luma(regions: &dyn Regions, announced: &AnnouncedLuma) -> Result<LumaReader, Unheld> {
    Ok(LumaReader::over(regions.opened(announced.map()?)?, announced)?)
}

/// Map the ring a voice announced and claim its memory in `regions`.
pub fn open_voice(regions: &dyn Regions, announced: &VoiceRing) -> Result<VoiceReader, Unheld> {
    Ok(VoiceReader::over(regions.opened(announced.map()?)?, announced)?)
}

/// A real camera block for tests that hold a frame's planes, its mapping held as the core holds one (unclaimed:
/// a test has no board).
#[cfg(any(test, feature = "test-fixtures"))]
pub fn camera(source: continuum_frame::SourceId, size: (std::num::NonZeroU32, std::num::NonZeroU32), slots: u8) -> Result<Camera, continuum_frame_block::fixture::CameraError> {
    Camera::held(source, size, slots, |mapping| Region::opened(TierKind::Ram, mapping))
}

#[cfg(any(test, feature = "test-fixtures"))]
pub type Camera = continuum_frame_block::fixture::Camera<Region>;
