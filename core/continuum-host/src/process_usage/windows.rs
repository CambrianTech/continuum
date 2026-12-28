//! Windows: the process opened for limited query (`PROCESS_QUERY_LIMITED_INFORMATION`, granted for another user's
//! process too), its CPU time from `GetProcessTimes` (kernel + user, in 100 ns units) and its footprint from
//! `PROCESS_MEMORY_COUNTERS_EX::PrivateUsage`: the private bytes committed to it, resident or in the page file, mapped
//! files excluded. That is the anonymous memory the macOS and Linux readers count. A CUDA device allocation is the
//! GPU's, not in it.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

/// `pid` opened for limited query, closed when dropped; `None` when no such process can be opened.
fn opened(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess takes plain values and returns an owned handle or null.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    // SAFETY: a non-null handle OpenProcess returned is ours alone to close.
    (!raw.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(raw) })
}

pub(super) fn cpu_time(pid: u32) -> Option<std::time::Duration> {
    let process = opened(pid)?;
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: the handle is open for query and each out-pointer is a live FILETIME.
    let read = unsafe { GetProcessTimes(process.as_raw_handle(), &mut created, &mut exited, &mut kernel, &mut user) };
    if read == 0 {
        return None;
    }
    let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Some(std::time::Duration::from_nanos(ticks(kernel).saturating_add(ticks(user)).saturating_mul(100)))
}

pub(super) fn footprint(pid: u32) -> Option<u64> {
    let process = opened(pid)?;
    let size = u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>()).ok()?;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX { cb: size, ..Default::default() };
    // SAFETY: the handle is open for query; the EX struct begins with the base counters and `cb` names its size.
    let read = unsafe { K32GetProcessMemoryInfo(process.as_raw_handle(), (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(), size) };
    if read == 0 {
        return None;
    }
    u64::try_from(counters.PrivateUsage).ok()
}

/// No reading yet: a mapped view's resident pages need `QueryWorkingSetEx` per page and its file
/// `GetMappedFileNameW` per region, which is a design of its own for a process mapping tens of GB
/// (card owned by Codex, the 5090). Unknown, never zero.
pub(super) fn mapped(_pid: u32) -> Option<Vec<(super::FileIdentity, u64)>> {
    None
}
