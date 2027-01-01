//! One block layer for every memory tier (docs/architecture/UNIFIED-PAGING.md).
//!
//! - [`TierKind`]: what kind of memory a region is in, detected per node, never listed.
//! - [`Region`]: a run of memory a tier gave out, RAII: its memory is returned when it drops.
//! - [`Block`]: what a consumer holds: its own key, its region, where its bytes are now, and pins.
//! - [`life`]: what a block holds, how each form is read, what making each cost, and what keeping it fast is worth.
//! - [`link`]: how a block's bytes move between tiers: a pointer, the OS's paging, one DMA of one block.
//! - [`pager`]: the readiness part that brings each mind's blocks to her consumer's tier, the most pressed first.
//!
//! A block's bytes are the consumer's native layout. Nothing here reads, copies or encodes them.

mod block;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixtures; // region sources for tests
pub mod checkpoint; // a checkpoint file's name and the place it names — ONE owner below engine AND persona-llama (#6791)
mod hold;
mod instances;
mod region;
mod tier;
pub mod life; // a block's forms, reads, history and worth (UNIFIED-PAGING "Every block carries its life")
pub mod link;
pub mod pager;
pub mod slab; // many small forms in one region, moved together (UNIFIED-PAGING "Small forms share slabs")

pub use block::{Block, Carried, Flow, Move, Moving, Paged, Paging, Pin, Placement, Way};
pub use hold::{HeldForm, Hold};
pub use instances::{Instance, Reclaimed};
pub use region::{Backing, Claim, ClaimRefused, Region, RegionRefusal, Regions};
/// The file mapping a region may be made over ([`Regions::opened`]); re-exported so a region source names one type.
pub use continuum_host::mapped_region::MappedRegion;
pub use tier::TierKind;
