//! Where a block's forms live (UNIFIED-PAGING.md, "Blocks of blocks: a tree"): in the region of the parent it was born
//! under, packed beside its siblings, so the subtree moves between tiers as one transfer; a block born under no parent
//! is its own home. A home asks the node's [`Regions`] for each region it opens, sized to at least what it holds so far
//! (it grows geometrically, as a vector does); the node decides the tier and the page.

use std::sync::Arc;

use continuum_blocks::slab::{Items, Slab, SlabRefusal};
use continuum_blocks::{Region, RegionRefusal};
use parking_lot::Mutex;

use crate::cause::ElementId;

/// The node's source of regions for forms: which tier new forms go on now, and its page (Topology, from the board).
pub trait Regions: Send + Sync {
    /// A region of at least `bytes`, aligned at least to a page.
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal>;
}

/// Why a form found no place.
#[derive(Clone, Debug)]
pub enum PlaceRefused {
    /// The node gave no region (shared: the OS's error is one value however many readers were refused by it).
    Region(Arc<RegionRefusal>),
    /// The node gave a region too small or misaligned for the form it was asked for.
    Unfit(SlabRefusal),
}

/// A form's items where they lie: none for an empty form, else their extent in a home's region.
pub(crate) enum Stored<E> {
    Empty,
    In(Arc<Items<ElementId, E>>),
}

impl<E> Clone for Stored<E> {
    fn clone(&self) -> Self {
        match self {
            Stored::Empty => Stored::Empty,
            Stored::In(items) => Stored::In(Arc::clone(items)),
        }
    }
}

impl<E: bytemuck::Pod> Stored<E> {
    pub(crate) fn read<R>(&self, read: impl FnOnce(&[E]) -> R) -> R {
        match self {
            Stored::Empty => read(&[]),
            Stored::In(items) => items.read(read),
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        match self {
            Stored::Empty => 0,
            Stored::In(items) => items.count() * std::mem::size_of::<E>(),
        }
    }
}

/// A block's regions, as the home of its children's forms (and its own).
pub(crate) struct Home {
    key: ElementId,
    slabs: Mutex<Vec<Arc<Slab<ElementId>>>>,
}

impl Home {
    pub(crate) fn new(key: ElementId) -> Self {
        Self { key, slabs: Mutex::new(Vec::new()) }
    }

    /// Place `items` in this home: the newest region with room, else a new one at least as large as all held so far.
    pub(crate) fn put<E: bytemuck::Pod>(&self, regions: &dyn Regions, items: &[E]) -> Result<Stored<E>, PlaceRefused> {
        if items.is_empty() {
            return Ok(Stored::Empty);
        }
        let mut slabs = self.slabs.lock();
        for slab in slabs.iter().rev() {
            match slab.put_items(items) {
                Ok(placed) => return Ok(Stored::In(Arc::new(placed))),
                Err(SlabRefusal::Full { .. }) => continue,
                Err(refusal @ (SlabRefusal::Empty | SlabRefusal::Misaligned { .. })) => return Err(PlaceRefused::Unfit(refusal)),
            }
        }
        slabs.retain(|slab| !slab.empty()); // a region whose forms all died goes back
        let held: usize = slabs.iter().map(|slab| slab.capacity()).sum();
        let wanted = std::mem::size_of_val(items) + std::mem::align_of::<E>();
        let slab = Slab::new(self.key, regions.region(wanted.max(held)).map_err(|refused| PlaceRefused::Region(Arc::new(refused)))?);
        let placed = slab.put_items(items).map_err(PlaceRefused::Unfit)?;
        slabs.push(slab);
        Ok(Stored::In(Arc::new(placed)))
    }

    /// Its regions: what the pager moves when it moves this subtree.
    pub(crate) fn slabs(&self) -> Vec<Arc<Slab<ElementId>>> {
        self.slabs.lock().clone()
    }
}
