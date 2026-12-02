//! A slab (UNIFIED-PAGING.md, "Small forms share slabs; slabs move"): one page-aligned region of one tier, holding many
//! small forms as extents. Forms used together share a slab (one activity of one mind; a shared slab for heads), and the
//! pager moves the slab through the links its region already has, never a form at a time. An [`Extent`] is a form's
//! bytes in its slab: it reads them where they lie, and returns its space when it is dropped (its block died).

mod space;

use std::marker::PhantomData;
use std::sync::Arc;

use parking_lot::RwLock;

use crate::{Block, Placement, Region};
use space::{Run, Space};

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
        let mut held = self.held.write();
        let free = held.space.free_bytes();
        let run = held.space.take(bytes.len(), align).ok_or(SlabRefusal::Full { len: bytes.len(), free })?;
        held.block.region_mut().as_mut_slice()[run.at..run.at + run.len].copy_from_slice(bytes);
        Ok(Extent { slab: Arc::clone(self), run })
    }

    /// `items` as an extent of their own type, aligned to it: read back as `&[E]` with no cast that can fail.
    pub fn put_items<E: bytemuck::Pod>(self: &Arc<Self>, items: &[E]) -> Result<Items<K, E>, SlabRefusal> {
        let align = std::mem::align_of::<E>();
        if !(self.held.read().block.region().as_slice().as_ptr() as usize).is_multiple_of(align) {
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

    /// The pager's hold on the slab's block for a move: no reader reads while a link moves it.
    pub fn moving<R>(&self, mv: impl FnOnce(&mut Block<K>) -> R) -> R {
        mv(&mut self.held.write().block)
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
        read(&held.block.region().as_slice()[self.run.at..self.run.at + self.run.len])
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
