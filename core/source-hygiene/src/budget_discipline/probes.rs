//! `private_probes`: a resource measured anywhere but the authority's probes. Five VRAM
//! probes, seven private RAM reads and a sentinel with its own `sysinfo` poll disagreed
//! with each other and with the authority (the inventory on canary 365f70fe4); each
//! consumer then sized itself from its own number.

use super::{is_vendored, owned_by};
use crate::{sites, SourceFile, SourceRule, Violation};

/// The authority's probes: the only code that measures a resource.
const OWNERS: &[&str] = &[
    "core/continuum-kernel/src/system_resources/memory_pressure",
    "core/continuum-kernel/src/system_resources/disk_pressure",
    "core/continuum-kernel/src/gpu/monitor.rs",
    "core/continuum-kernel/src/gpu/backends/",
    // The process table's one reader: which processes run, by identity and image (card
    // b958bed4). Its `sysinfo` reads name processes, never a resource's size.
    "core/continuum-kernel/src/system_resources/process_tree.rs",
    // The drive inventory's one reader: which volumes exist, their capacity and kind (flash,
    // spinning), read by disk_pressure and the hot tier. Disk capacity has this one probe.
    "core/continuum-kernel/src/system_resources/drives.rs",
];

/// Calls and paths that read memory, VRAM or disk capacity or usage.
const MEASUREMENTS: &[&str] = &[
    "sysinfo::",
    "System::new",
    ".refresh_memory(",
    ".available_memory(",
    ".total_memory(",
    "mem_get_info",
    "nvidia-smi",
    "recommendedMaxWorkingSetSize",
    "statvfs",
    "task_info(",
    "phys_footprint",
    "/proc/meminfo",
    "/proc/self/statm",
];

pub struct PrivateProbes;

impl SourceRule for PrivateProbes {
    fn name(&self) -> &'static str {
        "private_probes"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        if is_vendored(file) || owned_by(file, OWNERS) {
            return Vec::new();
        }
        sites(file, self.name(), |code| {
            MEASUREMENTS
                .iter()
                .find(|m| code.contains(**m))
                .map(|m| format!("measures with `{m}`"))
        })
    }
}
