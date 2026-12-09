//! What a process has used, read from the kernel by pid: its ACCUMULATED CPU time (user +
//! system), a counter that only moves forward while the process works. A usage percentage is not
//! this: sysinfo's per-process percentage on macOS needs the system-wide CPU refreshed alongside
//! it and read 0 for a spinning process (window 45 on the M5, 2026-11-04). What differs by OS is
//! only the call: macOS `proc_pid_rusage` (in Mach time units), Linux `/proc/<pid>/stat` (in
//! clock ticks), Windows `GetProcessTimes` (in 100 ns units); elsewhere no reading, which is unknown, never zero.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux", windows)),
    path = "other.rs"
)]
mod os;

/// The CPU time `pid` has accumulated since it started. `None` = no reading (no such pid, or an
/// OS with no adapter): unknown, never zero. The pid alone names no process; a caller fences the
/// reading by start time (`continuum_kernel`'s process table owner).
pub fn cpu_time(pid: u32) -> Option<std::time::Duration> {
    os::cpu_time(pid)
}

/// The physical bytes `pid` holds of its own: its anonymous memory, resident or compressed/swapped,
/// mapped files excluded (macOS `phys_footprint`, which includes unified-memory GPU buffers; Linux
/// `RssAnon + VmSwap`; Windows `PrivateUsage`, committed private bytes). Mapped weights are the file's, shared with the page cache, so they are not in
/// it. `None` = no reading (no such pid, or an OS with no adapter): unknown, never zero. The one
/// reader of it (card b30d985c): the engine's lane footprint and the GPU monitor's process bytes read
/// here.
pub fn footprint(pid: u32) -> Option<u64> {
    os::footprint(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (window 45 on the M5, 2026-11-04: a spinning process read 0% CPU, which
    // would have read every busy engine as stopped): the counter advances while this process
    // spins, wherever an adapter reads it.
    #[test]
    fn a_spinning_process_accumulates_cpu_time() {
        let Some(before) = cpu_time(std::process::id()) else {
            return; // no adapter on this OS: unknown is the contract, nothing to compare
        };
        let spin_until = std::time::Instant::now() + std::time::Duration::from_millis(400);
        let mut spun = 0u64;
        while std::time::Instant::now() < spin_until {
            spun = std::hint::black_box(spun.wrapping_add(1));
        }
        let after = cpu_time(std::process::id()).expect("test: read once, readable again");
        assert!(
            after > before,
            "the counter advanced: {before:?} -> {after:?}"
        );
    }

    // what this catches (card b30d985c): a footprint that does not see memory this process touches (the
    // account would read its own holding as someone else's), or a dead pid read as zero.
    #[test]
    fn the_footprint_sees_memory_this_process_touches_and_a_dead_pid_has_none() {
        assert_eq!(footprint(u32::MAX - 1), None, "no such pid: no reading");
        // where an adapter exists our own pid MUST read (Codex on #6320 at fb1fb3b99: an adapter answering None
        // for every pid passed); elsewhere unknown is the contract
        if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
            assert_eq!(
                footprint(std::process::id()),
                None,
                "no adapter on this OS: unknown, never a number"
            );
            return;
        }
        let before =
            footprint(std::process::id()).expect("test: our own pid reads on macOS and Linux");
        const TOUCHED: usize = 64 << 20;
        let held = std::hint::black_box(vec![1u8; TOUCHED]);
        let after = footprint(std::process::id()).expect("test: read once, readable again");
        assert!(
            after >= before + (TOUCHED as u64) / 2,
            "64 MiB touched shows: {before} -> {after}"
        );
        drop(held);
    }
}
