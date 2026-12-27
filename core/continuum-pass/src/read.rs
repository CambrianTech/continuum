//! What a submission only reads: a region, or the range one holder keeps of a mapping that others write elsewhere.
//!
//! A frame arrives in a ring of slots that its producer keeps writing; a reader holds one slot. A region over the
//! ring would hand a kernel every slot, so a held frame is bound as a [`View`]: the mapping a device wraps, and the
//! one range of it the holder keeps. A device binds at that range's first byte, and a kernel's entry proves every
//! read against the range's length before any call, so no kernel can name a neighbour's bytes.

use continuum_host::mapped_region::Mapping;
use std::marker::PhantomData;
use std::ops::Range;
use std::ptr::NonNull;

use continuum_blocks::Region;

use crate::{NotAddressable, Refused};

/// One range of a mapping, held by someone for `'a`: read where it lies, and nothing outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View<'a> {
    pub(crate) devices: Option<&'a crate::registration::Bindings>,
    base: NonNull<u8>,
    mapped_len: usize,
    start: usize,
    len: usize,
    hold: PhantomData<&'a [u8]>,
}

// SAFETY: a view only reads, and its maker promised (`View::new`) that nobody writes its range while it lives.
unsafe impl Send for View<'_> {}
// SAFETY: as above; shared reads of bytes nobody writes.
unsafe impl Sync for View<'_> {}

impl<'a> View<'a> {
    /// `held` of the `mapped_len` bytes mapped at `base`. Refused when the range is not inside the mapping.
    ///
    /// # Safety
    /// The `mapped_len` bytes at `base` are one mapping that stays mapped for `'a`, and nobody writes `held`
    /// during `'a`. The rest of the mapping may be written by anyone: nothing here reads it.
    pub unsafe fn new(base: NonNull<u8>, mapped_len: usize, held: Range<usize>) -> Result<Self, Refused> {
        match held.end.checked_sub(held.start) {
            Some(len) if held.end <= mapped_len => Ok(Self { devices: None, base, mapped_len, start: held.start, len, hold: PhantomData }),
            _ => Err(Refused::NotAddressable(NotAddressable::PastItsMapping)),
        }
    }

    /// How many bytes it holds: what a kernel's reads are proven against.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The mapping a device wraps once, and where in it this view starts. Only an adapter that wraps host memory
    /// asks (Metal today); a build without one has no caller, so it is not compiled there.
    #[cfg(feature = "metal")]
    pub(crate) fn mapping(&self) -> (NonNull<u8>, usize, usize) {
        (self.base, self.mapped_len, self.start)
    }

    /// Its bytes, for a device that reads host memory itself.
    pub(crate) fn bytes(&self) -> &'a [u8] {
        // SAFETY: `start..start + len` is inside the mapping (`View::new`), which stays mapped for `'a`, and nobody
        // writes that range during `'a` (the maker's promise). No reference is formed over the rest of the mapping.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr().add(self.start), self.len) }
    }
}

/// One thing a submission reads and never writes; other submissions may read it meanwhile.
#[derive(Clone, Copy)]
pub enum Read<'a> {
    Region(&'a Region),
    Tables(&'a crate::Coefficients),
    View(View<'a>),
}

impl<'a> From<&'a Region> for Read<'a> {
    fn from(region: &'a Region) -> Self {
        Self::Region(region)
    }
}

impl<'a> From<View<'a>> for Read<'a> {
    fn from(view: View<'a>) -> Self {
        Self::View(view)
    }
}

impl<'a> Read<'a> {
    /// How many bytes a kernel may read of it, from its first.
    pub fn len(&self) -> usize {
        match self {
            Self::Region(region) => region.len(),
            Self::Tables(plan) => plan.table_region().len(),
            Self::View(view) => view.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn bytes(&self) -> &'a [u8] {
        match self {
            Self::Region(region) => region.as_slice(),
            Self::Tables(plan) => plan.table_region().as_slice(),
            Self::View(view) => view.bytes(),
        }
    }
}

impl<M: continuum_host::mapped_region::Mapping> crate::Addressed<M> {
    /// Always validate the mapping, including on a warm hit. The lease must
    /// still be held through completion of any reads of this view.
    pub fn registered<'a, D: crate::Registers>(&'a self, device: &D, view: View<'a>) -> Result<&'a D::Registered, Refused> {
        let (base, bytes, _) = view.mapping();
        if self.base() != base || self.mapped_len() != bytes || view.is_empty() {
            return Err(Refused::NotAddressable(NotAddressable::PastItsMapping));
        }
        // SAFETY: devices drop before mapping. Registration reads no slots.
        self.devices.get(device, || unsafe { device.register(base, bytes) })
    }
}

impl View<'_> {
    /// A ring carries its own registrations. A standalone borrowed view
    /// has no opening on which to keep one.
    pub fn registration<D: crate::Registers>(&self, device: &D) -> Result<Option<&D::Registered>, Refused> {
        let (base, bytes, _) = self.mapping();
        // SAFETY: Kept::addressed derives both address and bindings from the
        // same owner, held through the life of this view.
        self.devices.map(|bindings| bindings.get(device, || unsafe { device.register(base, bytes) })).transpose()
    }
}





