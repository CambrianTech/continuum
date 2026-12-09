//! macOS: `proc_pid_rusage` (libproc, no entitlement for our own user's processes). The same
//! `rusage_info_v4` layout `continuum-engine`'s `lane_footprint` reads for the phys footprint:
//! `ri_uuid[16]`, then 35 u64, of which v0's first two are `ri_user_time` and `ri_system_time`.
//! Those two are in Mach absolute time units (nanoseconds on Intel, not on Apple silicon), so
//! they are converted through `mach_timebase_info`.

use std::time::Duration;

#[repr(C)]
struct RusageInfoV4 {
    uuid: [u8; 16],
    fields: [u64; 35],
}

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

extern "C" {
    fn proc_pid_rusage(pid: libc::c_int, flavor: libc::c_int, buffer: *mut RusageInfoV4) -> libc::c_int;
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
}

const RUSAGE_INFO_V4: libc::c_int = 4;
const USER_TIME: usize = 0;
const SYSTEM_TIME: usize = 1;
/// `ri_phys_footprint` (v0: user_time, system_time, pkg_idle_wkups, interrupt_wkups, pageins,
/// wired_size, resident_size, PHYS_FOOTPRINT, ...). The CURRENT footprint, never v4's lifetime
/// maximum (index 28), which held an engine's load and read 19.02 GB against a running 11 GB on the
/// M5 (2026-10-10).
const PHYS_FOOTPRINT: usize = 7;

pub(super) fn cpu_time(pid: u32) -> Option<Duration> {
    let mut info = RusageInfoV4 { uuid: [0; 16], fields: [0; 35] };
    // SAFETY: the buffer is a correctly sized, writable rusage_info_v4; libproc only writes
    // within it for flavor V4.
    if unsafe { proc_pid_rusage(pid as libc::c_int, RUSAGE_INFO_V4, &mut info) } != 0 {
        return None;
    }
    let mut base = MachTimebaseInfo { numer: 0, denom: 0 };
    // SAFETY: writes exactly one mach_timebase_info_data_t into the struct given.
    if unsafe { mach_timebase_info(&mut base) } != 0 || base.denom == 0 {
        return None;
    }
    let ticks = u128::from(info.fields[USER_TIME]) + u128::from(info.fields[SYSTEM_TIME]);
    let nanos = ticks * u128::from(base.numer) / u128::from(base.denom);
    u64::try_from(nanos).ok().map(Duration::from_nanos)
}

pub(super) fn footprint(pid: u32) -> Option<u64> {
    let mut info = RusageInfoV4 { uuid: [0; 16], fields: [0; 35] };
    // SAFETY: the buffer is a correctly sized, writable rusage_info_v4; libproc only writes
    // within it for flavor V4.
    if unsafe { proc_pid_rusage(pid as libc::c_int, RUSAGE_INFO_V4, &mut info) } != 0 {
        return None;
    }
    Some(info.fields[PHYS_FOOTPRINT])
}

/// `proc_regioninfo` (sys/proc_info.h), the fields read here named and the rest kept as their layout.
/// Measured with clang on IntelMac (macOS 15, 2026-12-09): 96 bytes, `pri_pages_resident` at 36,
/// `pri_address` at 80, `pri_size` at 88.
#[repr(C)]
struct RegionInfo {
    before_resident: [u32; 9],
    pages_resident: u32,
    after_resident: [u32; 10],
    address: u64,
    size: u64,
}

/// `proc_regionwithpathinfo`: the region, then its vnode's `vinfo_stat` (`vst_dev` at 96, `vst_ino`
/// at 104) and the rest of `vnode_info_path`; 1,272 bytes in all.
#[repr(C)]
struct RegionWithPath {
    region: RegionInfo,
    dev: u32,
    mode_and_links: u32,
    ino: u64,
    rest: [u8; 1272 - 96 - 16],
}

const _: () = assert!(std::mem::size_of::<RegionInfo>() == 96);
const _: () = assert!(std::mem::size_of::<RegionWithPath>() == 1272);

extern "C" {
    fn proc_pidinfo(pid: libc::c_int, flavor: libc::c_int, arg: u64, buffer: *mut libc::c_void, size: libc::c_int) -> libc::c_int;
}

/// `PROC_PIDREGIONPATHINFO`: the region at or after `arg`, with the file it maps and its resident pages.
const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
/// `PROC_PIDREGIONPATHINFO2` (XNU's private `proc_info_private.h`): the next region at or after `arg` that
/// maps a file, skipping every anonymous one, but with no page counts. Measured on IntelMac's core (5,900
/// regions, 20 of them files, 2026-12-09): a walk of every region read 444-463 ms; finding the 20 with
/// this and reading only them, 65-68 ms. What remains is the per-page count of the resident ones (about
/// 40 ms a resident GB on IntelMac: 98-104 ms for a 2.5 GB gguf touched whole).
const PROC_PIDREGIONPATHINFO2: libc::c_int = 22;

/// `flavor`'s region at or after `address`, or `None` past the last one (or for a pid not readable).
fn region(pid: u32, flavor: libc::c_int, address: u64) -> Option<RegionWithPath> {
    let size = libc::c_int::try_from(std::mem::size_of::<RegionWithPath>()).ok()?;
    let mut info = std::mem::MaybeUninit::<RegionWithPath>::zeroed();
    // SAFETY: the buffer is a zeroed, correctly sized, writable proc_regionwithpathinfo; libproc writes at
    // most `size` bytes into it.
    let wrote = unsafe { proc_pidinfo(pid as libc::c_int, flavor, address, info.as_mut_ptr().cast(), size) };
    // SAFETY: libproc wrote the whole struct, and every bit pattern is valid for its plain fields.
    (wrote == size).then(|| unsafe { info.assume_init() })
}

/// Each region that maps a file, found by `PROC_PIDREGIONPATHINFO2` and read whole by
/// `PROC_PIDREGIONPATHINFO`, gives its resident pages to that file. The walk ends at the first address
/// with no file region after it; a pid none of whose regions reads has no reading.
pub(super) fn mapped(pid: u32) -> Option<Vec<(super::FileIdentity, u64)>> {
    let page = u64::try_from(crate::page::size().ok()?).ok()?;
    // a readable pid always has a first region (its text); none means no reading, not no files
    region(pid, PROC_PIDREGIONPATHINFO, 0)?;
    let mut files = Vec::new();
    let mut address = 0u64;
    while let Some(found) = region(pid, PROC_PIDREGIONPATHINFO2, address) {
        if let Some(info) = region(pid, PROC_PIDREGIONPATHINFO, found.region.address) {
            if info.ino != 0 && info.region.pages_resident != 0 {
                // the same widening `MetadataExt::dev` gives macOS's signed `st_dev`, so the keys compare equal
                let volume = i64::from(info.dev as i32) as u64;
                files.push((super::FileIdentity { volume, index: info.ino }, u64::from(info.region.pages_resident) * page));
            }
        }
        let next = found.region.address.saturating_add(found.region.size);
        if next <= address {
            break;
        }
        address = next;
    }
    Some(files)
}
