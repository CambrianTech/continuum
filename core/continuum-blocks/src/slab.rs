//! A slab (UNIFIED-PAGING.md, "Small forms share slabs; slabs move"): one page-aligned region of one tier, holding many
//! small forms as extents. Forms used together share a slab (one activity of one mind; a shared slab for heads), and the
//! pager moves the slab through the links its region already has, never a form at a time. An [`Extent`] is a form's
//! bytes in its slab: it reads them where they lie, and returns its space when it is dropped (its block died).

mod space;

use std::marker::PhantomData;
use std::sync::Arc;

use parking_lot::{RwLock, RwLockUpgradableReadGuard};

use std::time::Instant;

use crate::link::{Link, LinkRefusal, Moved, Transfer};
use crate::{Block, Placement, Region};
use space::{Run, Space};

/// A move a slab started: landed already, or in flight until its fence.
pub enum Started {
    Landed(Moved),
    Flying(Transfer),
}

/// Why a slab gave no extent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlabRefusal {
    /// No free run holds `len` bytes at that alignment: the owner opens another slab for its affinity.
    Full { len: usize, free: usize },
    /// A zero-length extent: a form with no bytes holds no extent.
    Empty,
    /// The region's base is not aligned to the items' type, so no offset in it is.
    Misaligned { align: usize },
}

struct Held<K> {
    block: Block<K>,
    space: Space,
}

/// Many small forms in one region, moved together.
pub struct Slab<K> {
    held: RwLock<Held<K>>,
}

impl<K> Slab<K> {
    /// A slab over `region`, keyed `key` for the pager.
    pub fn new(key: K, region: Region) -> Arc<Self> {
        let space = Space::new(region.len());
        Arc::new(Self { held: RwLock::new(Held { block: Block::new(key, region), space }) })
    }

    /// An extent of `bytes.len()` bytes aligned to `align`, holding `bytes`: written once, here, as the form is made.
    pub fn put(self: &Arc<Self>, bytes: &[u8], align: usize) -> Result<Extent<K>, SlabRefusal> {
        if bytes.is_empty() {
            return Err(SlabRefusal::Empty);
        }
        let run = {
            let mut held = self.held.write(); // only to take the run from the free space
            let free = held.space.free_bytes();
            held.space.take(bytes.len(), align).ok_or(SlabRefusal::Full { len: bytes.len(), free })?
        };
        let held = self.held.read(); // readers of other runs read on while this one is written
        // SAFETY: `run` was just taken from the free space and no extent over it exists yet, so it is ours alone.
        unsafe { held.block.region().write_run(run.at, bytes) };
        drop(held);
        Ok(Extent { slab: Arc::clone(self), run })
    }

    /// `items` as an extent of their own type, aligned to it: read back as `&[E]` with no cast that can fail.
    pub fn put_items<E: bytemuck::Pod>(self: &Arc<Self>, items: &[E]) -> Result<Items<K, E>, SlabRefusal> {
        let align = std::mem::align_of::<E>();
        if !(self.held.read().block.region().as_ptr().as_ptr() as usize).is_multiple_of(align) {
            return Err(SlabRefusal::Misaligned { align });
        }
        let extent = self.put(bytemuck::cast_slice(items), align)?;
        Ok(Items { extent, kind: PhantomData })
    }

    /// The bytes its region holds.
    pub fn capacity(&self) -> usize {
        self.held.read().block.region().len()
    }

    /// Where its bytes are now.
    pub fn placement(&self) -> Placement {
        self.held.read().block.placement()
    }

    /// Whether every extent has been returned: the slab's region can go.
    pub fn empty(&self) -> bool {
        self.held.read().space.empty()
    }

    /// Start a move through `link`. Readers read on while the OS or the device moves the bytes; only another mover
    /// waits (an upgradable read). A move that lands as it starts (the OS's paging) lands here, upgraded to a brief
    /// write for the tag; one in flight comes back to land at its fence.
    pub fn start(&self, link: &dyn Link<K>, to: Placement) -> Result<Started, LinkRefusal> {
        let held = self.held.upgradable_read();
        let transfer = link.start(&held.block, to)?;
        if !transfer.landed() {
            return Ok(Started::Flying(transfer));
        }
        let mut held = RwLockUpgradableReadGuard::upgrade(held);
        match transfer.land(&mut held.block, Instant::now()) {
            Ok(moved) => Ok(Started::Landed(moved)),
            Err(flying) => Ok(Started::Flying(flying)), // landed() said so; its completion says otherwise now
        }
    }

    /// Land `transfer`: the block takes its new region, tier and placement under a brief write lock. One not yet
    /// landed comes back untouched.
    pub fn land(&self, transfer: Transfer, now: Instant) -> Result<Moved, Transfer> {
        transfer.land(&mut self.held.write().block, now)
    }

    /// Its key.
    pub fn key(&self) -> K
    where
        K: Copy,
    {
        *self.held.read().block.key()
    }

    #[cfg(test)]
    pub(crate) fn block_mut<R>(&self, change: impl FnOnce(&mut Block<K>) -> R) -> R {
        change(&mut self.held.write().block)
    }

    fn give(&self, run: Run) {
        self.held.write().space.give(run);
    }
}

/// One form's bytes in its slab. Dropped, its space returns to the slab.
pub struct Extent<K> {
    slab: Arc<Slab<K>>,
    run: Run,
}

impl<K> Extent<K> {
    pub fn len(&self) -> usize {
        self.run.len
    }

    pub fn is_empty(&self) -> bool {
        self.run.len == 0
    }

    /// Read its bytes where they lie: the slab is pinned in place while `read` runs, and a move waits for it.
    pub fn read<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        let held = self.slab.held.read();
        let _pin = held.block.pin();
        read(held.block.region().run(self.run.at, self.run.len))
    }

    pub fn slab(&self) -> &Arc<Slab<K>> {
        &self.slab
    }
}

/// An extent written from `&[E]`: its start is aligned to `E` and its length a whole number of `E`.
pub struct Items<K, E> {
    extent: Extent<K>,
    kind: PhantomData<fn() -> E>,
}

impl<K, E: bytemuck::Pod> Items<K, E> {
    /// How many items it holds.
    pub fn count(&self) -> usize {
        self.extent.len() / std::mem::size_of::<E>()
    }

    /// Read its items where they lie, the slab pinned in place while `read` runs.
    pub fn read<R>(&self, read: impl FnOnce(&[E]) -> R) -> R {
        let count = self.count();
        self.extent.read(|bytes| {
            // SAFETY: `put_items` wrote `count` whole `E` at an offset aligned to `E` in a region whose base it checked
            // is aligned to `E` (a move keeps a region's alignment: links move pages, never shift bytes), and `E: Pod`
            // makes every bit pattern a valid `E`; `bytes` lives for this call.
            read(unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<E>(), count) })
        })
    }

    pub fn extent(&self) -> &Extent<K> {
        &self.extent
    }
}

impl<K> Drop for Extent<K> {
    fn drop(&mut self) {
        self.slab.give(self.run);
    }
}

#[cfg(test)]
mod tests;
