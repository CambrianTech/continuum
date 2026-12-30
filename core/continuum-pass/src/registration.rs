//! Per-opening device bindings. A view identifies a held range, never a new
//! allocation. Device handles die before the memory they address.
use crate::Refused;
use continuum_host::mapped_region::Mapping;
use once_cell::sync::OnceCell;
use std::{
    any::{Any, TypeId},
    ptr::NonNull,
};

/// An adapter that can keep a mapping and immutable fit tables on its device.
/// The adapter owns any device claim in the returned handle. Construct these
/// on a preparation worker, before handing the submission to the lane.
///
/// # Safety
/// For this adapter type, equal device ids must mean interchangeable
/// address spaces for every live registration and coefficient handle.
/// Never recycle an id across a reset while such handles can survive.
/// The handles must keep the device resources valid until they drop.
pub unsafe trait Registers: 'static {
    type Registered: Send + Sync + 'static;
    type Tables: Send + Sync + 'static;

    /// Stable across queues sharing an address space. A new address space
    /// (including after a device reset) must have a distinct identity.
    fn device_id(&self) -> u64;

    /// # Safety
    /// The caller keeps the mapping alive until the registration drops.
    /// Registration alone authorizes no reads. Only consume held view bytes.
    unsafe fn register(&self, base: NonNull<u8>, bytes: usize) -> Result<Self::Registered, Refused>;

    /// # Safety
    /// The caller keeps the immutable table region alive until this handle
    /// drops. The handle must never refer to the movable Plan itself.
    unsafe fn tables(&self, plan: &Coefficients) -> Result<Self::Tables, Refused>;
}

// One link per address space actually used. Publish the key before calling
// the driver so two unrelated devices need never wait for one another.
#[derive(Default)]
pub(crate) struct Bindings(OnceCell<Box<Entry>>);

struct Entry {
    key: (TypeId, u64),
    handle: OnceCell<Box<dyn Any + Send + Sync>>,
    next: Bindings,
}

impl Bindings {
    pub(crate) fn get<D: Registers, T: Any + Send + Sync>(
        &self,
        device: &D,
        make: impl FnOnce() -> Result<T, Refused>,
    ) -> Result<&T, Refused> {
        let key = (TypeId::of::<D>(), device.device_id());
        let mut here = self;
        loop {
            let entry = here.0.get_or_init(|| {
                Box::new(Entry {
                    key,
                    handle: OnceCell::new(),
                    next: Self::default(),
                })
            });
            if entry.key == key {
                let handle = entry
                    .handle
                    .get_or_try_init(|| make().map(|h| Box::new(h) as Box<dyn Any + Send + Sync>))?;
                return handle.downcast_ref().ok_or(Refused::RegistrationType);
            }
            here = &entry.next;
        }
    }
}

/// Held by the block reader, which its leases in turn keep alive.
pub struct Addressed<M> {
    pub(crate) devices: Bindings,
    mapping: M,
}

impl<M: Mapping> Addressed<M> {
    /// How many bytes the mapping holds.
    pub fn bytes(&self) -> usize {
        self.mapping.mapped_len()
    }

    /// The mapping itself, to read: for the owner of a plane a landed submission held, which nothing writes any more.
    pub fn mapping(&self) -> &M {
        &self.mapping
    }

    pub fn new(mapping: M) -> Self {
        Self {
            devices: Bindings::default(),
            mapping,
        }
    }
}
// SAFETY: forward the stable mapping unchanged. No mutable access escapes.
unsafe impl<M: Mapping> Mapping for Addressed<M> {
    fn base(&self) -> NonNull<u8> {
        self.mapping.base()
    }
    fn mapped_len(&self) -> usize {
        self.mapping.mapped_len()
    }
}

/// An immutable table allocation shared by all workspaces of a plan.
pub struct Coefficients {
    devices: Bindings,
    tables: Region,
    used: usize,
}

impl Coefficients {
    pub(crate) fn new(tables: Region, used: usize) -> Self {
        Self {
            devices: Bindings::default(),
            tables,
            used,
        }
    }
    pub fn coefficients(&self) -> &[u8] {
        &self.tables.as_slice()[..self.used]
    }

    /// The full allocation for devices wrapping pages in place.
    pub fn table_region(&self) -> &continuum_blocks::Region {
        &self.tables
    }

    /// Shared by every workspace of this plan. A refused upload is retryable.
    pub fn on<D: Registers>(&self, device: &D) -> Result<&D::Tables, Refused> {
        // SAFETY: devices drop before tables. Their backing allocation is stable.
        self.devices.get(device, || unsafe { device.tables(self) })
    }
}

use continuum_blocks::Region;

impl Addressed<Region> {
    pub(crate) fn region(&self) -> &Region {
        &self.mapping
    }

    pub fn registration<D: Registers>(&self, device: &D) -> Result<&D::Registered, Refused> {
        // SAFETY: this allocation cannot be replaced. Its bindings die first.
        self.devices
            .get(device, || unsafe { device.register(self.base(), self.mapped_len()) })
    }
}

/// A writable slot. Scratch belongs to its fitting across submissions.
/// An output supplied by the caller is borrowed just for this run.
pub enum Writable<'a> {
    Scratch(&'a mut Addressed<Region>),
    Output(&'a mut Region),
}

impl Writable<'_> {
    pub fn borrow(&mut self) -> Writable<'_> {
        match self {
            Self::Scratch(value) => Writable::Scratch(value),
            Self::Output(value) => Writable::Output(value),
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        match self {
            Self::Scratch(value) => value.mapping.as_mut_slice(),
            Self::Output(value) => value.as_mut_slice(),
        }
    }
}

impl std::ops::Deref for Writable<'_> {
    type Target = Region;
    fn deref(&self) -> &Region {
        match self {
            Self::Scratch(value) => value.region(),
            Self::Output(value) => value,
        }
    }
}

impl<'a> From<&'a mut Region> for Writable<'a> {
    fn from(value: &'a mut Region) -> Self {
        Self::Output(value)
    }
}

impl PartialEq for Bindings {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}
impl Eq for Bindings {}
impl std::fmt::Debug for Bindings {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Bindings")
    }
}

/// A lease which retains one device-addressable mapping through completion.
pub trait OpeningOwner {
    type Memory: Mapping;
    fn addressed(&self) -> &Addressed<Self::Memory>;
}
