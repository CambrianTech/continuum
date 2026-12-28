//! How the devices a model offloads to hold host memory, asked of the backend registry before any model or context
//! exists: the device half of what `PersonaBlocks::storage_viewable` reads from a created context (the fork's
//! `wraps_host_memory`: a host buffer type, or a device whose `buffer_from_host_ptr` capability is set). A launch that
//! must size a window before it loads reads it here, so a first boot knows a mapped engine from a copied one.

use super::backend_init;
use crate::sys;

/// What a mind's host block is to the device that will compute over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMemory {
    /// The device wraps host memory where it lies (unified memory, or the host itself): her mapped file is her KV.
    Viewed,
    /// The device has its own memory: her rows are copied in and out of it.
    Copied,
}

/// One registered device, as the registry describes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Device {
    /// The host itself, or an accelerator on it: no layer is offloaded to it.
    Host,
    /// An offload device that wraps host memory (`caps.buffer_from_host_ptr`).
    Wraps,
    /// An offload device with memory of its own.
    Own,
}

impl Device {
    /// A device of registry type `kind`: layers are offloaded only to a GPU or an integrated GPU, as llama.cpp
    /// chooses its devices; the CPU and an accelerator beside it (BLAS) compute on host memory.
    fn of(kind: sys::ggml_backend_dev_type, wraps_host: bool) -> Self {
        let offloads = kind == sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU || kind == sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU;
        match (offloads, wraps_host) {
            (false, _) => Self::Host,
            (true, true) => Self::Wraps,
            (true, false) => Self::Own,
        }
    }
}

impl HostMemory {
    /// For a launch that offloads layers (`offload`) or keeps the model on the host.
    pub fn before_load(offload: bool) -> Self {
        backend_init();
        // SAFETY: the backends are registered; the registry's devices live for the process.
        Self::of(offload, unsafe { devices() })
    }

    /// Host memory is viewed unless the launch offloads and a device it may offload to cannot wrap it. A launch that
    /// offloads with no such device registered computes on the host.
    fn of(offload: bool, devices: impl Iterator<Item = Device>) -> Self {
        let mut devices = devices;
        match offload && devices.any(|device| device == Device::Own) {
            true => Self::Copied,
            false => Self::Viewed,
        }
    }
}

/// # Safety
/// The backend registry is initialized.
unsafe fn devices() -> impl Iterator<Item = Device> {
    (0..sys::ggml_backend_dev_count()).filter_map(|index| {
        let dev = sys::ggml_backend_dev_get(index);
        if dev.is_null() {
            return None;
        }
        let mut props = std::mem::MaybeUninit::<sys::ggml_backend_dev_props>::zeroed();
        sys::ggml_backend_dev_get_props(dev, props.as_mut_ptr());
        Some(Device::of(sys::ggml_backend_dev_type(dev), props.assume_init().caps.buffer_from_host_ptr))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: Device = Device::Host;
    const UNIFIED: Device = Device::Wraps;
    const DISCRETE: Device = Device::Own;

    // what this catches: a first boot with no saved stream cost pricing a mapped engine as a copied one (a Metal boot
    // launched at a fitted window, a mind held past it refused) or a copied one as mapped (the 5090 allocating a whole
    // 262,144 window of device memory where 149,760 fit, 2026-12-28), and a host-only launch read by its unused GPU.
    #[test]
    fn host_memory_is_viewed_unless_an_offload_device_cannot_wrap_it() {
        assert_eq!(HostMemory::of(true, [HOST, UNIFIED].into_iter()), HostMemory::Viewed);
        assert_eq!(HostMemory::of(true, [HOST, DISCRETE].into_iter()), HostMemory::Copied);
        assert_eq!(HostMemory::of(true, [HOST, UNIFIED, DISCRETE].into_iter()), HostMemory::Copied, "one device that copies makes the launch copy");
        assert_eq!(HostMemory::of(false, [HOST, DISCRETE].into_iter()), HostMemory::Viewed, "a host-only launch never touches the device");
        assert_eq!(HostMemory::of(true, [HOST].into_iter()), HostMemory::Viewed, "no offload device registered: it computes on the host");
    }

    // what this catches (Codex on #6678, 2026-12-28): an accelerator beside the CPU priced as an offload device, so a
    // host-side helper that copies made a unified launch read as copied; llama.cpp offloads to GPU and IGPU only.
    #[test]
    fn only_a_gpu_or_an_integrated_gpu_is_an_offload_device() {
        use sys::{
            ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_ACCEL as ACCEL, ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_CPU as CPU,
            ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU as GPU, ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU as IGPU,
        };
        for wraps in [true, false] {
            assert_eq!(Device::of(CPU, wraps), Device::Host);
            assert_eq!(Device::of(ACCEL, wraps), Device::Host);
        }
        for kind in [GPU, IGPU] {
            assert_eq!(Device::of(kind, true), Device::Wraps);
            assert_eq!(Device::of(kind, false), Device::Own);
        }
        assert_eq!(HostMemory::of(true, [Device::of(CPU, true), Device::of(ACCEL, false), Device::of(GPU, true)].into_iter()), HostMemory::Viewed);
    }
}
