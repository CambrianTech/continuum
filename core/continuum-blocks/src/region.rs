//! [`Region`]: a run of memory, RAII. Two backings: host memory the allocator gave out, or a file-backed
//! mapping the OS pages to and from its drive. Either way the bytes are addressed in place: a device
//! that wraps host memory (Metal's `buffer_from_host_ptr`) reads them where they lie.

use std::alloc::Layout;
use std::path::Path;
use std::ptr::NonNull;

use continuum_host::mapped_region::MappedRegion;

use crate::TierKind;

/// Why a region could not be given out.
#[derive(Debug, thiserror::Error)]
pub enum RegionRefusal {
    #[error("a region of zero bytes")]
    Empty,
    #[error("no layout for {bytes} bytes aligned to {align}")]
    Layout { bytes: usize, align: usize },
    #[error("the allocator refused {bytes} bytes")]
    OutOfMemory { bytes: usize },
    /// The node's one grant owner has no room for `bytes` on `tier` now: a claim it refused, never an allocator's.
    #[error("the board has no room for {bytes} bytes on {tier:?}")]
    NoRoom { bytes: usize, tier: TierKind },
    #[error("{tier:?} is a device's own memory: no host bytes are charged to it")]
    NotHost { tier: TierKind },
    #[error("the mapping was refused: {0}")]
    Mapping(#[from] std::io::Error),
}

/// Where a region's bytes are.
pub enum Backing {
    /// Host memory from the allocator (unified or pageable).
    Host { base: NonNull<u8>, layout: Layout },
    /// A file mapping: its pages are the file's, and the OS moves them between memory and the drive.
    Mapped(MappedRegion),
}

/// What a region holds on the one grant owner (a lease on the node's ledger): released when the region drops, after
/// its memory is returned. Never a private pool: every region of forms is a claim there (SHARED-RESOURCES.md).
pub trait Claim: Send + Sync {
    /// Before a link moves the region's bytes to `to`: take what `to` needs on the grant owner, or refuse, and the
    /// link does not move (Codex's review of 4fd8319b51: a promotion that moved first and leased after left an
    /// uncharged resident).
    fn reserve(&mut self, to: crate::Placement) -> Result<(), ClaimRefused>;
    /// The bytes are at `to` now: let go of what the place they left held.
    fn moved(&mut self, to: crate::Placement);
    /// The OS refused the move after `reserve`: give back what it took.
    fn unreserved(&mut self, to: crate::Placement);
}

/// The grant owner has no room for the region at `to` now; it stays where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimRefused {
    pub to: crate::Placement,
}

/// A run of memory and the tier it is in. Dropping it returns the memory, then its claim.
pub struct Region {
    tier: TierKind,
    backing: Backing,
    /// Declared after `backing`, so it drops after the memory is returned (`Drop` frees a host region first).
    claim: Option<parking_lot::Mutex<Box<dyn Claim>>>,
}

/// The node's source of regions for blocks' forms (UNIFIED-PAGING.md): which tier new forms go on now, from the
/// board's live budgets, and the claim each region holds on the one grant owner.
pub trait Regions: Send + Sync {
    /// A region of at least `bytes`, aligned at least to a page.
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal>;
    /// Create an exclusive, resident file on the volume containing the parent directory.
    /// Its maker owns the name. Readers share the region's claims until their last hold drops.
    fn create_named(&self, path: &Path, bytes: usize) -> Result<Region, RegionRefusal>;

    /// The region over `mapping`, a file another holder made and announced (a producer's frame block): its
    /// memory is claimed here like any region's, for as long as the region lives; its bytes on the drive are
    /// its maker's. Refused with `NoRoom` when the node has no memory for it, and then nothing stays mapped.
    fn opened(&self, mapping: MappedRegion) -> Result<Region, RegionRefusal>;
    /// A claim of `bytes` on this node's memory tier with no host bytes behind it, for memory a device adapter
    /// allocates itself ([`crate::Hold`]). Asked before the allocation: `NoRoom` means nothing was allocated
    /// and nothing is held. `Empty` for zero bytes.
    fn held(&self, bytes: usize) -> Result<crate::Hold, RegionRefusal>;

    /// A claim of `bytes` on the drive that holds `dir`, with no memory behind it, for a file its holder writes there
    /// itself (a copy of a mind's KV file where the file system cannot clone). Asked before the first byte is written:
    /// `NoRoom` on `Flash` means nothing was written and nothing is held. `Empty` for zero bytes.
    fn backed(&self, dir: &Path, bytes: usize) -> Result<crate::Hold, RegionRefusal>;

    /// Working memory: at least `bytes`, page-aligned and whole pages, charged to this tier like any region, and with
    /// nothing on the drive, because what is in it is made again rather than kept (a frame's rows, a layout's tables): a
    /// full drive takes nobody's sight. When the tier has no room now, the same bytes lie on the drive as a region's
    /// do, pageable, so tight memory does not take it either.
    fn working(&self, bytes: usize) -> Result<Region, RegionRefusal> {
        let page = continuum_host::page::size()?;
        let bytes = bytes.checked_next_multiple_of(page).ok_or(RegionRefusal::Layout { bytes, align: page })?;
        match self.held(bytes) {
            // host bytes are charged where they lie, never to a device's own memory
            Ok(hold) if hold.tier() == TierKind::Vram => Err(RegionRefusal::NotHost { tier: hold.tier() }),
            Ok(hold) => Ok(Region::host(hold.tier(), bytes, page)?.claimed(Box::new(hold))),
            Err(RegionRefusal::NoRoom { .. }) => self.region(bytes),
            Err(refused) => Err(refused),
        }
    }
}

/// A hold's bytes stay on the tier it was taken on.
impl Claim for crate::Hold {
    fn reserve(&mut self, to: crate::Placement) -> Result<(), ClaimRefused> {
        match to == crate::Placement::Resident(self.tier()) {
            true => Ok(()),
            false => Err(ClaimRefused { to }),
        }
    }
    fn moved(&mut self, _: crate::Placement) {}
    fn unreserved(&mut self, _: crate::Placement) {}
}

// SAFETY: a region's memory is at one address and of one length from the day it is made until it drops
// (a demotion drops pages, never the mapping), and both backings are readable for that length.
unsafe impl continuum_host::mapped_region::Mapping for Region {
    fn base(&self) -> NonNull<u8> {
        self.as_ptr()
    }

    fn mapped_len(&self) -> usize {
        self.len()
    }
}

// SAFETY: a region owns plain memory with no thread-bound state; access is ordered by `&`/`&mut`.
unsafe impl Send for Region {}
unsafe impl Sync for Region {}

impl Region {
    /// `bytes` of host memory aligned to `align`, zeroed, in `tier` (`Unified` or `Ram`).
    pub fn host(tier: TierKind, bytes: usize, align: usize) -> Result<Self, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        let layout = Layout::from_size_align(bytes, align).map_err(|_| RegionRefusal::Layout { bytes, align })?;
        // SAFETY: a non-zero layout; zeroed so no padding a kernel reads is garbage.
        let base = NonNull::new(unsafe { std::alloc::alloc_zeroed(layout) }).ok_or(RegionRefusal::OutOfMemory { bytes })?;
        Ok(Self { tier, backing: Backing::Host { base, layout }, claim: None })
    }

    /// `bytes` of the file at `path` mapped shared and writable, resident in `tier` until demoted to
    /// `Flash`. An untouched page costs neither memory nor drive.
    pub fn mapped(tier: TierKind, path: &Path, bytes: usize) -> Result<Self, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        Ok(Self { tier, backing: Backing::Mapped(MappedRegion::create(path, bytes)?), claim: None })
    }

    /// `bytes` of a nameless file in `dir`, mapped and resident in `tier` until demoted to `Flash`: gone with the
    /// region or the process, so nothing is left to sweep.
    pub fn scratch(tier: TierKind, dir: &Path, bytes: usize) -> Result<Self, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        Ok(Self { tier, backing: Backing::Mapped(MappedRegion::scratch(dir, bytes)?), claim: None })
    }

    /// `mapping`, a file another holder made, resident in `tier`. Its claim is the caller's to add.
    pub fn opened(tier: TierKind, mapping: MappedRegion) -> Self {
        Self { tier, backing: Backing::Mapped(mapping), claim: None }
    }

    /// Reserve `to` on its claim before its bytes move there (a region with no claim has nothing to reserve).
    pub(crate) fn claim_reserve(&self, to: crate::Placement) -> Result<(), ClaimRefused> {
        match self.claim.as_ref() {
            Some(claim) => claim.lock().reserve(to),
            None => Ok(()),
        }
    }

    /// Tell its claim its bytes are now at `to`.
    pub(crate) fn claim_moved(&self, to: crate::Placement) {
        if let Some(claim) = self.claim.as_ref() {
            claim.lock().moved(to);
        }
    }

    /// Tell its claim the move to `to` did not happen.
    pub(crate) fn claim_unreserved(&self, to: crate::Placement) {
        if let Some(claim) = self.claim.as_ref() {
            claim.lock().unreserved(to);
        }
    }

    /// This region, holding `claim` until it drops.
    pub fn claimed(mut self, claim: Box<dyn Claim>) -> Self {
        self.claim = Some(parking_lot::Mutex::new(claim));
        self
    }

    pub fn tier(&self) -> TierKind {
        self.tier
    }

    pub fn backing(&self) -> &Backing {
        &self.backing
    }

    pub(crate) fn set_tier(&mut self, tier: TierKind) {
        self.tier = tier;
    }

    pub fn len(&self) -> usize {
        match &self.backing {
            Backing::Host { layout, .. } => layout.size(),
            Backing::Mapped(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The first byte, for a device that wraps host memory where it lies. Valid while the region lives.
    pub fn as_ptr(&self) -> NonNull<u8> {
        match &self.backing {
            Backing::Host { base, .. } => *base,
            Backing::Mapped(map) => map.as_ptr(),
        }
    }

    pub fn as_slice(&self) -> &[u8] {
        match &self.backing {
            // SAFETY: `base` owns `layout.size()` initialized (zeroed) bytes while the region lives.
            Backing::Host { base, layout } => unsafe { std::slice::from_raw_parts(base.as_ptr(), layout.size()) },
            Backing::Mapped(map) => map.as_slice(),
        }
    }

    /// Its bytes `at..at + len`, borrowed alone: readers of disjoint runs never alias a run being written.
    pub(crate) fn run(&self, at: usize, len: usize) -> &[u8] {
        assert!(at.checked_add(len).is_some_and(|end| end <= self.len()), "a run inside its region");
        // SAFETY: in bounds (asserted); the run is initialized; only this run is borrowed, and a run is written only
        // through a slab's reservation, before any extent over it exists.
        unsafe { std::slice::from_raw_parts(self.as_ptr().as_ptr().add(at), len) }
    }

    /// Where the run `at..at + len` starts, for a writer that fills it in place. Reading or writing through it is
    /// the caller's `unsafe`: the run must be the caller's alone.
    pub(crate) fn run_ptr(&self, at: usize, len: usize) -> *mut u8 {
        assert!(at.checked_add(len).is_some_and(|end| end <= self.len()), "a run inside its region");
        // SAFETY: in bounds (asserted), so the offset stays inside the region's one allocation or mapping.
        unsafe { self.as_ptr().as_ptr().add(at) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        match &mut self.backing {
            // SAFETY: as above, and `&mut self` is the only access.
            Backing::Host { base, layout } => unsafe { std::slice::from_raw_parts_mut(base.as_ptr(), layout.size()) },
            Backing::Mapped(map) => map.as_mut_slice(),
        }
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        if let Backing::Host { base, layout } = &self.backing {
            // SAFETY: allocated by `alloc_zeroed` with this layout, freed once.
            unsafe { std::alloc::dealloc(base.as_ptr(), *layout) };
        }
    }
}
