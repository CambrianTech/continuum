//! Apple's GPU as a device: only its calls.
//!
//! A region is viewed where it lies (`newBufferWithBytesNoCopy`): on unified memory the bytes the CPU wrote
//! are the bytes the kernel reads, and what the kernel writes is there for the next reader with no readback.
//! A kernel's regions bind as buffers in its binding order and its parameters after the last.

use std::ptr::NonNull;
use std::time::Instant;

use metal::{Buffer, CommandQueue, CompileOptions, ComputePipelineState, MTLCommandBufferStatus, MTLResourceOptions, MTLSize};

use crate::{Device, NotAddressable, Ran, Refused, Scope, Slot, Step};

mod fit;

/// The system's default Metal device, where its memory is the host's, and one queue on it.
pub struct Metal {
    device: metal::Device,
    queue: CommandQueue,
    page: usize,
}

impl Metal {
    /// Refused by name on a device with memory of its own (an Intel Mac's discrete GPU, which is also its
    /// default device): `newBufferWithBytesNoCopy` is the bytes themselves only on unified memory (Cormac on #6553).
    pub fn system() -> Result<Self, Refused> {
        let device = metal::Device::system_default().ok_or(Refused::NoDevice)?;
        if !device.has_unified_memory() {
            return Err(Refused::NotUnified);
        }
        let page = continuum_host::page::size().map_err(|_| Refused::NotAddressable(NotAddressable::PageUnknown))?;
        Ok(Self { queue: device.new_command_queue(), device, page })
    }

    /// The `len` bytes at `at` as a buffer over those bytes themselves.
    fn view(&self, at: NonNull<u8>, len: usize) -> Result<Buffer, Refused> {
        if !(at.as_ptr() as usize).is_multiple_of(self.page) {
            return Err(Refused::NotAddressable(NotAddressable::Unaligned));
        }
        if !len.is_multiple_of(self.page) {
            return Err(Refused::NotAddressable(NotAddressable::PartialPage));
        }
        let length = len as u64; // usize to u64: lossless on every target Metal runs on
        Ok(self.device.new_buffer_with_bytes_no_copy(at.as_ptr().cast(), length, MTLResourceOptions::StorageModeShared, None))
    }
}

impl Device for Metal {
    type Source = &'static str;
    type Compiled = ComputePipelineState;

    fn compile(&self, name: &'static str, source: &'static str) -> Result<ComputePipelineState, Refused> {
        let refused = |why: String| Refused::Compile { kernel: name, why };
        let library = self.device.new_library_with_source(source, &CompileOptions::new()).map_err(refused)?;
        let function = library.get_function(name, None).map_err(refused)?;
        self.device.new_compute_pipeline_state_with_function(&function).map_err(refused)
    }

    fn run(&self, scope: &mut Scope<'_>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused> {
        // the command buffer and encoder are autoreleased: without a pool they live as long as the thread
        objc::rc::autoreleasepool(|| {
            let began = Instant::now();
            let shared = scope.shared.iter().map(|region| self.view(region.as_ptr(), region.len())).collect::<Result<Vec<_>, _>>()?;
            // the device writes these through their exclusive borrow, which `scope` keeps until the wait below returns
            let held = (scope.held.iter_mut())
                .map(|region| {
                    let bytes = region.as_mut_slice();
                    self.view(NonNull::from(&mut *bytes).cast(), bytes.len())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let buffer = |slot: Slot| {
                let found = match slot {
                    Slot::Shared(at) => shared.get(at),
                    Slot::Held(at) => held.get(at),
                };
                found.ok_or(Refused::NoSuchSlot { slot })
            };
            let commands = self.queue.new_command_buffer();
            let encoder = commands.new_compute_command_encoder();
            for step in steps {
                encoder.set_compute_pipeline_state(step.compiled);
                for (bind, slot) in step.slots.iter().enumerate() {
                    encoder.set_buffer(bind as u64, Some(buffer(*slot)?), 0);
                }
                encoder.set_bytes(step.slots.len() as u64, step.params.len() as u64, step.params.as_ptr().cast());
                let across = step.compiled.thread_execution_width();
                let down = (step.compiled.max_total_threads_per_threadgroup() / across).max(1);
                let groups = MTLSize { width: u64::from(step.grid.width).div_ceil(across), height: u64::from(step.grid.height).div_ceil(down), depth: 1 };
                encoder.dispatch_thread_groups(groups, MTLSize { width: across, height: down, depth: 1 });
            }
            encoder.end_encoding();
            commands.commit();
            commands.wait_until_completed();
            match commands.status() {
                MTLCommandBufferStatus::Completed => Ok(Ran { took: began.elapsed() }),
                _ => Err(Refused::Failed),
            }
        })
    }
}
