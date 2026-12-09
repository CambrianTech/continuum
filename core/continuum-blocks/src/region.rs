//! [`Region`]: a run of memory, RAII. Two backings: host memory the allocator gave out, or a file-backed
//! mapping the OS pages to and from its drive. Either way the bytes are addressed in place: a device
//! that wraps host memory (Metal's `buffer_from_host_ptr`) reads them where they lie.

use std::alloc::Layout;
use std::path::Path;
use std::ptr::NonNull;

use continuum_host::file_identity::FileIdentity;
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

/// The node's grant owner as a mapping sees it: each file a region maps is a claim there, keyed by the file's
/// identity and named for its holder, so what the OS measures resident of the file is charged to that holder and
/// placed for it (ONE-FRAME-ONE-MEMORY step 1). A sparse file is charged what is resident, never its length.
pub trait Claims: Send + Sync {
    /// The claim of `holder` on `file`, held by the region that maps it and released when it drops.
    fn mapping(&self, file: FileIdentity, holder: &str) -> Box<dyn Claim>;
}

/// Who holds the files a region maps, and the grant owner they are claimed on: they travel together.
#[derive(Clone)]
pub struct Holder {
    name: String,
    claims: std::sync::Arc<dyn Claims>,
}

impl Holder {
    pub fn new(name: &str, claims: std::sync::Arc<dyn Claims>) -> Self {
        Self { name: name.to_owned(), claims }
    }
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
    /// Declared after `backing`, so it drops after the memory is returned (`Drop` frees a host region first). Every
    /// mapped region holds one; a host region holds none yet (its callers are not on the grant owner).
    claim: Option<parking_lot::Mutex<Box<dyn Claim>>>,
}

/// The node's source of regions for blocks' forms (UNIFIED-PAGING.md): which tier new forms go on now, from the
/// board's live budgets, and the claim each region holds on the one grant owner.
pub trait Regions: Send + Sync {
    /// A region of at least `bytes`, aligned at least to a page.
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal>;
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
    /// `Flash`, and claimed for `holder`. An untouched page costs neither memory nor drive.
    pub fn mapped(tier: TierKind, path: &Path, bytes: usize, holder: &Holder) -> Result<Self, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        let map = MappedRegion::create(path, bytes)?;
        let claim = holder.claims.mapping(map.identity()?, &holder.name);
        Ok(Self { tier, backing: Backing::Mapped(map), claim: Some(parking_lot::Mutex::new(claim)) })
    }

    /// `bytes` of a nameless file in `dir`, mapped and resident in `tier` until demoted to `Flash`, holding `claim`:
    /// gone with the region or the process, so nothing is left to sweep.
    pub fn scratch(tier: TierKind, dir: &Path, bytes: usize, claim: Box<dyn Claim>) -> Result<Self, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        Ok(Self { tier, backing: Backing::Mapped(MappedRegion::scratch(dir, bytes)?), claim: Some(parking_lot::Mutex::new(claim)) })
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
        assert!(at + len <= self.len(), "a run inside its region");
        // SAFETY: in bounds (asserted); the run is initialized; only this run is borrowed, and a run is written only
        // by `write_run` before any extent over it exists.
        unsafe { std::slice::from_raw_parts(self.as_ptr().as_ptr().add(at), len) }
    }

    /// Write `bytes` at `at`, through a shared borrow of the region.
    ///
    /// # Safety
    /// The caller owns the run `at..at + bytes.len()` exclusively: it was just taken from the slab's free space and no
    /// extent, reader or other writer touches it until this returns.
    pub(crate) unsafe fn write_run(&self, at: usize, bytes: &[u8]) {
        assert!(at + bytes.len() <= self.len(), "a run inside its region");
        // SAFETY: in bounds (asserted); exclusive by the caller's contract; source and run never overlap.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.as_ptr().as_ptr().add(at), bytes.len()) }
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

/// A node with no grant owner, for tests and examples: every claim holds nothing and refuses nothing.
#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixtures {
    use super::{Claim, ClaimRefused, Claims, FileIdentity, Holder};
    use crate::Placement;

    pub struct NoOwner;

    /// A holder named "test" on no grant owner.
    pub fn holder() -> Holder {
        Holder::new("test", std::sync::Arc::new(NoOwner))
    }

    struct Nothing;

    impl Claim for Nothing {
        fn reserve(&mut self, _to: Placement) -> Result<(), ClaimRefused> {
            Ok(())
        }
        fn moved(&mut self, _to: Placement) {}
        fn unreserved(&mut self, _to: Placement) {}
    }

    impl Claims for NoOwner {
        fn mapping(&self, _file: FileIdentity, _holder: &str) -> Box<dyn Claim> {
            Box::new(Nothing)
        }
    }
}
