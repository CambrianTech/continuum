//! A slab (UNIFIED-PAGING.md, "Small forms share slabs; slabs move"): one page-aligned region of one tier, holding many
//! small forms as extents. Forms used together share a slab (one activity of one mind; a shared slab for heads), and the
//! pager moves the slab through the links its region already has, never a form at a time. An [`Extent`] is a form's
//! bytes in its slab: it reads them where they lie, and returns its space when it is dropped (its block died).

mod space;

use std::marker::PhantomData;
use std::sync::Arc;

use parking_lot::{Mutex, RwLock, RwLockUpgradableReadGuard};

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
    /// The region's base is not aligned to the form, so no offset in it is; or the alignment is zero.
    Misaligned { align: usize },
    /// The run asked for by place is not wholly free: part of it is another form's, or it lies past the slab.
    Taken(Place),
}

/// Where a form lies in its slab: what a stop records of an extent, and what a restored slab takes it back by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub at: usize,
    pub len: usize,
}

/// Whether a run's alignment must hold in memory (the region's base aligned too) or only within the region.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Base {
    Any,
    Aligned,
}

/// Many small forms in one region, moved together. Its block (region, tier, placement) and its free space have
/// separate owners: a move holds only the block, so taking a run or giving one back never waits on a move (Codex's
/// review of 125f916bd1).
pub struct Slab<K> {
    held: RwLock<Block<K>>,
    space: Mutex<Space>,
}

impl<K> Slab<K> {
    /// A slab over `region`, keyed `key` for the pager.
    pub fn new(key: K, region: Region) -> Arc<Self> {
        let space = Space::new(region.len());
        Arc::new(Self { held: RwLock::new(Block::new(key, region)), space: Mutex::new(space) })
    }

    /// An extent of `bytes.len()` bytes aligned to `align`, holding `bytes`: written once, here, as the form is made.
    /// It is a reservation filled from `bytes`, so a slab has one way a run becomes a form.
    pub fn put(self: &Arc<Self>, bytes: &[u8], align: usize) -> Result<Extent<K>, SlabRefusal> {
        let mut reserved = self.reserve_run(bytes.len(), align, Base::Any)?;
        reserved.bytes_mut().copy_from_slice(bytes);
        Ok(reserved.commit())
    }

    /// A run of `len` bytes aligned to `align`, lent to be written where it will lie (a device or the fork writes a
    /// form straight into its slab: no staging copy). No move runs while it is held, as for `put`. Committed, it is
    /// the form's extent; dropped without a commit, its space returns to the slab.
    pub fn reserve(self: &Arc<Self>, len: usize, align: usize) -> Result<Reserved<'_, K>, SlabRefusal> {
        self.reserve_run(len, align, Base::Aligned)
    }

    /// The one way a run is taken. `base` says whether the region's base must be aligned too, which a writer of typed
    /// items or of a device's rows needs and a writer of plain bytes does not; it is read under the guard that holds
    /// the run, so no landing replaces the region between the check and the write.
    fn reserve_run(self: &Arc<Self>, len: usize, align: usize, base: Base) -> Result<Reserved<'_, K>, SlabRefusal> {
        if len == 0 {
            return Err(SlabRefusal::Empty);
        }
        if align == 0 {
            return Err(SlabRefusal::Misaligned { align });
        }
        // An upgradable read: readers of other runs read on, but no move runs while the bytes are written (a write
        // between a demote's flush and its release would be dropped with the page).
        let block = self.held.upgradable_read();
        if base == Base::Aligned && !(block.region().as_ptr().as_ptr() as usize).is_multiple_of(align) {
            return Err(SlabRefusal::Misaligned { align });
        }
        let run = {
            let mut space = self.space.lock();
            let free = space.free_bytes();
            space.take(len, align).ok_or(SlabRefusal::Full { len, free })?
        };
        Ok(Reserved { slab: self, block, run, held: true })
    }

    /// The extent of a form the region already holds at `place`: a slab over a file a stop left takes its
    /// forms back where they lie, and nothing is read or written. Refused when the run is empty, not at a multiple of
    /// `align` in memory, past the slab, or overlapping a form already taken, so two forms never share a byte.
    pub fn adopt(self: &Arc<Self>, place: Place, align: usize) -> Result<Extent<K>, SlabRefusal> {
        let Place { at, len } = place;
        if len == 0 {
            return Err(SlabRefusal::Empty);
        }
        let block = self.held.read();
        if align == 0 || !at.is_multiple_of(align) || !(block.region().as_ptr().as_ptr() as usize).is_multiple_of(align) {
            return Err(SlabRefusal::Misaligned { align });
        }
        let run = self.space.lock().take_at(Run { at, len }).ok_or(SlabRefusal::Taken(place))?;
        Ok(Extent { slab: Arc::clone(self), run })
    }

    /// `items` as an extent of their own type, aligned to it: read back as `&[E]` with no cast that can fail.
    pub fn put_items<E: bytemuck::Pod>(self: &Arc<Self>, items: &[E]) -> Result<Items<K, E>, SlabRefusal> {
        let bytes: &[u8] = bytemuck::cast_slice(items);
        let mut reserved = self.reserve(bytes.len(), std::mem::align_of::<E>())?;
        reserved.bytes_mut().copy_from_slice(bytes);
        Ok(Items { extent: reserved.commit(), kind: PhantomData })
    }

    /// Seal it: no run is given out again, so every byte its region holds now stays as it is for as long as the region
    /// does, whichever extents are dropped. For a slab over a file a stop published and this core did not copy: the
    /// file is the last good generation until the next one is published, so a point dropped here must not lend its
    /// bytes to a new one (`Full` from here on, and the owner opens another slab, as for any full one).
    pub fn seal(&self) {
        self.space.lock().seal();
    }

    /// The bytes its region holds.
    pub fn capacity(&self) -> usize {
        self.held.read().region().len()
    }

    /// Where its bytes are now.
    pub fn placement(&self) -> Placement {
        self.held.read().placement()
    }

    /// Whether every extent has been returned: the slab's region can go.
    pub fn empty(&self) -> bool {
        self.space.lock().empty()
    }

    /// Start a move through `link`. Readers read on while the OS or the device moves the bytes; only another mover
    /// waits (an upgradable read). A move that lands as it starts (the OS's paging) lands here, upgraded to a brief
    /// write for the tag; one in flight comes back to land at its fence.
    pub fn start(&self, link: &dyn Link<K>, to: Placement) -> Result<Started, LinkRefusal> {
        let held = self.held.upgradable_read();
        let transfer = link.start(&held, to)?;
        if !transfer.landed() {
            return Ok(Started::Flying(transfer));
        }
        let mut held = RwLockUpgradableReadGuard::upgrade(held);
        match transfer.land(&mut held, Instant::now()) {
            Ok(moved) => Ok(Started::Landed(moved)),
            Err(flying) => Ok(Started::Flying(flying)), // landed() said so; its completion says otherwise now
        }
    }

    /// Land `transfer`: the block takes its new region, tier and placement under a brief write lock. One not yet
    /// landed comes back untouched.
    pub fn land(&self, transfer: Transfer, now: Instant) -> Result<Moved, Transfer> {
        transfer.land(&mut self.held.write(), now)
    }

    /// Write every changed page of a mapped slab to its file, before a stop hands the file on. A slab in host
    /// memory has no file: nothing to write.
    pub fn flush(&self) -> std::io::Result<()> {
        match self.held.read().region().backing() {
            crate::Backing::Mapped(map) => map.flush(),
            crate::Backing::Host { .. } => Ok(()),
        }
    }

    /// Its key.
    pub fn key(&self) -> K
    where
        K: Copy,
    {
        *self.held.read().key()
    }

    #[cfg(test)]
    pub(crate) fn block_mut<R>(&self, change: impl FnOnce(&mut Block<K>) -> R) -> R {
        change(&mut self.held.write())
    }

    fn give(&self, run: Run) {
        self.space.lock().give(run);
    }
}

/// A run taken from its slab and not yet a form: written in place, then committed. While it lives no move of the
/// slab starts; readers of other runs read on.
pub struct Reserved<'s, K> {
    slab: &'s Arc<Slab<K>>,
    block: RwLockUpgradableReadGuard<'s, Block<K>>,
    run: Run,
    /// Whether the run is still this reservation's to give back: false once an extent owns it.
    held: bool,
}

impl<K> Reserved<'_, K> {
    /// Its bytes, to be written where they will lie. They hold whatever the run held before: the writer fills all
    /// of them before it commits.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: the run was taken from the free space by `reserve_run` and no extent over it exists until `commit`
        // consumes this reservation, so it is this reservation's alone, and `&mut self` makes this the only borrow of
        // it; it is in bounds (`run_ptr` asserts) and initialized (a region is zeroed when made, or a mapped file).
        unsafe { std::slice::from_raw_parts_mut(self.block.region().run_ptr(self.run.at, self.run.len), self.run.len) }
    }

    /// The form's extent over what was written.
    pub fn commit(mut self) -> Extent<K> {
        self.held = false;
        Extent { slab: Arc::clone(self.slab), run: self.run }
    }
}

impl<K> Drop for Reserved<'_, K> {
    fn drop(&mut self) {
        if self.held {
            self.slab.give(self.run);
        }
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

    /// Where it lies in its slab: what a stop records to take it back ([`Slab::adopt`]).
    pub fn place(&self) -> Place {
        Place { at: self.run.at, len: self.run.len }
    }

    /// Read its bytes where they lie: the slab is pinned in place while `read` runs, and a move waits for it.
    pub fn read<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        let block = self.slab.held.read();
        let _pin = block.pin();
        read(block.region().run(self.run.at, self.run.len))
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
