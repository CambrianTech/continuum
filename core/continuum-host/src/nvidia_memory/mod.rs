//! Source of the NVIDIA process-local memory reading on this host.
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "unix.rs")]
mod os;
pub use os::ProcessMemory;

pub enum DriverModel {
    Display,
    Compute,
}

pub enum ProcessReading {
    /// The driver exposes the allocations in its compute-applications table.
    ComputeTable,
    /// Process-local device bytes from the host, when the OS could measure them.
    Host(Option<u64>),
}
