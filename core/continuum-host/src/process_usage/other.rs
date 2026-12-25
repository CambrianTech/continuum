//! An OS with no adapter (macOS, Linux and Windows each have one): no reading, which callers hold as
//! unknown, never as zero.

pub(super) fn cpu_time(_pid: u32) -> Option<std::time::Duration> {
    None
}

pub(super) fn footprint(_pid: u32) -> Option<u64> {
    None
}

pub(super) fn mapped(_pid: u32) -> Option<Vec<(super::FileIdentity, u64)>> {
    None
}
