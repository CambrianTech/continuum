use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};

pub(super) fn bytes() -> Option<u64> {
    // SAFETY: PERFORMANCE_INFORMATION is a plain C struct; zeroed is a valid initial state, and GetPerformanceInfo
    // only writes within `cb` bytes.
    let mut info: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    info.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: `info` is a valid, writable PERFORMANCE_INFORMATION of `cb` bytes.
    let ok = unsafe { GetPerformanceInfo(&mut info, info.cb) };
    (ok != 0).then(|| (info.CommitTotal as u64).saturating_mul(info.PageSize as u64))
}
