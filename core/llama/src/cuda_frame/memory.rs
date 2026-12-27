//! The preparation worker binds the active CUDA device before a submission.
//! Registers keep the ring addressable. Immutable plan tables and exclusive
//! working rows each carry the placement owner's claim until device free.
use continuum_blocks::{HeldForm, Regions, TierKind};
use continuum_pass::{Coefficients, Refused, Registers};
use std::{ptr::NonNull, sync::Arc};

extern "C" {
    fn cudaGetDevice(ordinal: *mut i32) -> i32;
    fn cudaSetDevice(ordinal: i32) -> i32;
    fn cudaHostRegister(base: *mut u8, bytes: usize, flags: u32) -> i32;
    fn cudaHostUnregister(base: *mut u8) -> i32;
    fn cudaHostGetDevicePointer(address: *mut *mut u8, base: *mut u8, flags: u32) -> i32;
    fn cudaMalloc(address: *mut *mut u8, bytes: usize) -> i32;
    fn cudaStreamCreateWithFlags(stream: *mut *mut u8, flags: u32) -> i32;
    fn cudaStreamDestroy(stream: *mut u8) -> i32;
    fn cudaStreamSynchronize(stream: *mut u8) -> i32;
    fn cudaMemcpyAsync(
        dst: *mut u8,
        src: *const u8,
        bytes: usize,
        kind: i32,
        stream: *mut u8,
    ) -> i32;
    fn cudaFree(address: *mut u8) -> i32;
}

fn check(status: i32) -> Result<(), Refused> {
    if status == 0 {
        Ok(())
    } else {
        Err(Refused::Failed)
    }
}

struct Current(Option<i32>);

impl Current {
    fn enter(device: i32) -> Result<Self, Refused> {
        let mut previous = 0;
        // SAFETY: an initialized stack output. Changes only this thread.
        unsafe {
            check(cudaGetDevice(&mut previous))?;
            if previous == device {
                return Ok(Self(None));
            }
            check(cudaSetDevice(device))?;
        }
        Ok(Self(Some(previous)))
    }
}

impl Drop for Current {
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            // SAFETY: this is the caller's ordinal on the same thread.
            unsafe {
                cudaSetDevice(previous);
            }
        }
    }
}

pub struct Adapter {
    ordinal: i32,
    regions: Arc<dyn Regions>,
}

pub struct Mapping {
    host: NonNull<u8>,
    ordinal: i32,
}

// SAFETY: the block opening retains the allocation, and access is restricted
// to held slots. No CUDA context or thread-bound guard crosses threads.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    pub(super) fn address(&self, offset: usize) -> Result<*const u8, Refused> {
        let _current = Current::enter(self.ordinal)?;
        let mut address = std::ptr::null_mut();
        // SAFETY: this registration lives through the submission. The
        // caller binds only offsets proved by the lease and the fit plan.
        unsafe {
            check(cudaHostGetDevicePointer(
                &mut address,
                self.host.as_ptr(),
                0,
            ))?;
        }
        Ok(address.wrapping_add(offset))
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let _current = Current::enter(self.ordinal);
        // SAFETY: the last opening lease is retiring, before unmapping.
        unsafe {
            cudaHostUnregister(self.host.as_ptr());
        }
    }
}

pub struct Buffer {
    address: NonNull<u8>,
    ordinal: i32,
}

// SAFETY: addresses are private and stable. Tables are immutable and
// scratch ownership is exclusive until the encoder's completion fence.
unsafe impl Send for Buffer {}
unsafe impl Sync for Buffer {}

impl Buffer {
    pub(super) fn belongs_to(&self, adapter: &Adapter) -> bool {
        self.ordinal == adapter.ordinal
    }
    pub(super) fn address(&self) -> *mut u8 {
        self.address.as_ptr()
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        let _current = Current::enter(self.ordinal);
        // SAFETY: only the owner releases the allocation after its last read.
        unsafe {
            cudaFree(self.address.as_ptr());
        }
    }
}

impl Adapter {
    pub fn new(ordinal: i32, regions: Arc<dyn Regions>) -> Result<Self, Refused> {
        let _current = Current::enter(ordinal)?;
        Ok(Self { ordinal, regions })
    }

    pub(super) fn ordinal(&self) -> i32 {
        self.ordinal
    }

    pub(super) fn allocate(&self, bytes: usize) -> Result<HeldForm<Buffer>, Refused> {
        let hold = self.regions.held(bytes).map_err(|_| Refused::Failed)?;
        if hold.tier() != TierKind::Vram || hold.bytes() < bytes {
            return Err(Refused::Failed);
        }
        let _current = Current::enter(self.ordinal)?;
        hold.allocate(|_| {
            let mut ptr = std::ptr::null_mut();
            // SAFETY: allocated exactly once under a live claim.
            unsafe {
                check(cudaMalloc(&mut ptr, bytes))?;
            }
            Ok(Buffer {
                address: NonNull::new(ptr).ok_or(Refused::Failed)?,
                ordinal: self.ordinal,
            })
        })
    }
}

// SAFETY: one CUDA primary context per ordinal in this process. No reset
// is permitted while this context owns allocations or registered openings.
unsafe impl Registers for Adapter {
    type Registered = Mapping;
    type Tables = HeldForm<Buffer>;

    fn device_id(&self) -> u64 {
        self.ordinal as u64
    }

    unsafe fn register(&self, base: NonNull<u8>, bytes: usize) -> Result<Mapping, Refused> {
        let _current = Current::enter(self.ordinal)?;
        const MAPPED: u32 = 2;
        // SAFETY: the opening owns the charged mapping through unregistration.
        unsafe {
            check(cudaHostRegister(base.as_ptr(), bytes, MAPPED))?;
        }
        Ok(Mapping {
            host: base,
            ordinal: self.ordinal,
        })
    }

    unsafe fn tables(&self, plan: &Coefficients) -> Result<Self::Tables, Refused> {
        let _current = Current::enter(self.ordinal)?;
        let src = plan.coefficients();
        let table = self.allocate(src.len())?;
        const HOST_TO_DEVICE: i32 = 1;
        // SAFETY: one initialized upload into a dedicated allocation before
        // publishing it. The source is kept by the plan thereafter.
        unsafe {
            let mut stream = std::ptr::null_mut();
            const NONBLOCKING: u32 = 1;
            check(cudaStreamCreateWithFlags(&mut stream, NONBLOCKING))?;
            let upload = check(cudaMemcpyAsync(
                table.allocation().address(),
                src.as_ptr(),
                src.len(),
                HOST_TO_DEVICE,
                stream,
            ));
            // Only this cold upload must retire before another stream uses the table.
            let landed = check(cudaStreamSynchronize(stream));
            let released = check(cudaStreamDestroy(stream));
            upload?;
            landed?;
            released?;
        }
        Ok(table)
    }
}
