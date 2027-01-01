//! The drives a machine has: detected, never configured. A ring-0 machine fact: the
//! disk-pressure monitor, the cargo-target budget, the artifact paths and the model
//! placement code all ask "which drive holds this path" and must get ONE answer, so
//! the type and its resolver live here and `capacity` (the engine, ring 1) reads them.

use std::path::{Path, PathBuf};

use continuum_host::capacity_space::Space;

/// Minimum free space for a drive to qualify as a usable COLD/frozen tier. Below this
/// a second drive is too small to hold model artifacts / MoE expert sets, so it does
/// not change the resolution — the offering degrades exactly as if the drive were
/// absent. A RESOLUTION threshold, not a gate: nothing is excluded, the deep-storage
/// tier simply isn't offered. Conservative floor — a single small GGUF is ~0.6 GiB and
/// an MoE expert set is hundreds of GiB, so 32 GiB is "big enough to be worth tiering
/// artifacts onto" without flagging a small scratch partition.
pub const MIN_COLD_TIER_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// The role a detected drive plays in artifact placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveRole {
    /// The OS / working drive (where the binary + config live). Kept lean — big cold
    /// artifacts belong elsewhere when a `Cold` drive exists.
    System,
    /// A large offload drive — the COLD/FROZEN artifact tier: big source GGUFs,
    /// backups, models not currently served. The Steam-library-style second drive.
    ///
    /// **NEVER the per-token streaming tier** (#302 correction, measured 2026-08-02:
    /// streaming an expert bank off a 130 MB/s HDD = 156–544 s/token = unservable —
    /// the prior doc's "MoE expert sets paged into VRAM on demand" conflated two
    /// physically different tiers). The hot per-token-paged set (expert containers,
    /// device-fit overrides) lives on the NVMe serving tier, governed by
    /// `NvmeServingTierPool`; artifacts here are frozen until MIGRATED up.
    /// [[docs/architecture/STORAGE-SERVING-TIER-GOVERNOR.md]]
    Cold,
}

/// What the OS reports a drive is made of. Flash serves; a spinning disk is the cold archive (C: is
/// typically flash and D: a big slow disk; on a Mac the internal SSD against an external drive).
/// Ordered slowest first, so the faster of two drives is the greater; an unreported kind ranks with
/// the slowest, so the core never moves a model onto a drive it cannot vouch for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DriveKind {
    Unknown,
    Spinning,
    Flash,
}

impl From<sysinfo::DiskKind> for DriveKind {
    fn from(kind: sysinfo::DiskKind) -> Self {
        match kind {
            sysinfo::DiskKind::SSD => DriveKind::Flash,
            sysinfo::DiskKind::HDD => DriveKind::Spinning,
            sysinfo::DiskKind::Unknown(_) => DriveKind::Unknown,
        }
    }
}

/// A drive the system can place artifacts on — DETECTED, not configured. This is the
/// "recognize the storage" primitive: the system sees its OWN drives, so a user never
/// hand-places a model file (the manual `curl`-to-`D:` that this exists to retire).
#[derive(Debug, Clone)]
pub struct DriveInfo {
    /// Mount root (e.g. `C:\` or `D:\continuum-cold`).
    pub mount: PathBuf,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub role: DriveRole,
    /// Flash or spinning, as the OS reports it.
    pub kind: DriveKind,
}

/// The mounted drives, read now. See [`drives_of`].
pub fn detect_drives() -> Vec<DriveInfo> {
    drives_of(&sysinfo::Disks::new_with_refreshed_list())
}

/// The drives in one sysinfo reading: the ONE place a reading becomes drives, for a caller that
/// lists them once and for the disk monitor, which keeps its reading and refreshes it. Each mount
/// with its space as reported (`total_space`/`available_space`), the COLD tier flagged (the
/// largest-available drive that ISN'T the system/root drive and clears [`MIN_COLD_TIER_BYTES`];
/// every other drive is `System`; a box with no qualifying second drive has no `Cold` drive), and
/// one drive per pool of free bytes ([`one_per_shared_capacity`]).
///
/// The monitor once built its own list beside this one, without roles, kinds or the capacity rule,
/// and that list is the one relief and `volume_for` read.
pub fn drives_of(disks: &sysinfo::Disks) -> Vec<DriveInfo> {
    let mut infos: Vec<DriveInfo> = disks
        .iter()
        .map(|d| DriveInfo {
            mount: d.mount_point().to_path_buf(),
            total_bytes: d.total_space(),
            available_bytes: d.available_space(),
            role: DriveRole::System,
            kind: d.kind().into(),
        })
        .collect();

    let system_path = continuum_host::system_volume::system_root();
    assign_cold_role(&mut infos, system_path.as_deref(), |index| {
        // APFS volumes can share one capacity container despite distinct mounts
        // (including the root snapshot and writable Data volume). Do not advertise
        // capacity separation between them: an APFS drive is never the cold tier
        // until placement reads `capacity_space` for the pair it compares.
        cold_capacity_is_resolved(disks.list()[index].file_system())
    });
    one_per_shared_capacity(infos, continuum_host::capacity_space::of)
}

/// One drive per pool of free bytes. A mount drawing from the same capacity as a mount above it (APFS: the Data
/// volume under `/`) is that drive seen twice: every path resolves to the upper one, and a consumer that walks
/// the list meets a second full drive with nothing on it (the M5, 2026-12-28: relief ran a pass for
/// `/System/Volumes/Data` 56 times, found no pool there and said nothing could be done). Two mounts sharing a
/// capacity side by side both stay: neither holds the other's paths.
fn one_per_shared_capacity(drives: Vec<DriveInfo>, space: impl Fn(&Path) -> Space) -> Vec<DriveInfo> {
    let spaces: Vec<Space> = drives.iter().map(|drive| space(&drive.mount)).collect(); // cold: once per drive listing
    let under_its_own_capacity = |at: usize| {
        matches!(spaces[at], Space::Shared(_))
            && drives.iter().zip(&spaces).any(|(above, shared)| *shared == spaces[at] && above.mount != drives[at].mount && drives[at].mount.starts_with(&above.mount))
    };
    let seen_twice: Vec<bool> = (0..drives.len()).map(under_its_own_capacity).collect(); // cold: once per drive listing
    drives.into_iter().zip(seen_twice).filter(|(_, twice)| !twice).map(|(drive, _)| drive).collect() // cold: once per drive listing
}

fn cold_capacity_is_resolved(file_system: &std::ffi::OsStr) -> bool {
    !file_system.is_empty() && file_system != std::ffi::OsStr::new("apfs")
}

// Free space does not identify the OS volume. Resolve its actual path through the
// same mount selector used by consumers; uncertain identity offers no cold tier.
fn assign_cold_role(
    drives: &mut [DriveInfo],
    system_path: Option<&Path>,
    eligible: impl Fn(usize) -> bool,
) {
    for drive in drives.iter_mut() {
        drive.role = DriveRole::System;
    }
    let Some(system_mount) = system_path
        .filter(|path| path.is_absolute())
        .and_then(|path| drive_holding(drives, path))
        .map(|drive| continuum_host::system_volume::mount_comparison_path(&drive.mount))
    else {
        return;
    };
    if let Some((index, _)) = drives
        .iter()
        .enumerate()
        .filter(|(index, drive)| {
            eligible(*index)
                && continuum_host::system_volume::mount_comparison_path(&drive.mount) != system_mount
                && drive.available_bytes >= MIN_COLD_TIER_BYTES
        })
        .max_by_key(|(_, drive)| drive.available_bytes)
    {
        drives[index].role = DriveRole::Cold;
    }
}

/// THE drive that holds `path` — the ONE resolver every disk-shaped decision uses,
/// so the platform's mount naming lives here and nowhere else. The mount that is the
/// LONGEST prefix of the path wins (a nested mount beats its parent); `C:\` on
/// Windows, `/` on Unix, `/Volumes/x` for a home on a second disk — resolved, never
/// named by a constant one platform does not have.
///
/// Until 2026-09-18 the disk-pressure monitor matched mount points against the
/// string `"/"`. On Windows nothing matches, so it read `(0, 0)` and reported
/// pressure 0.0 / `Normal` for as long as it existed — the 5090 filled its 1.9 TB
/// volume to 0 bytes free with the broker never asked to relieve a byte. The cargo
/// budget already resolved its drive by longest prefix (`ipc/mod.rs`); this is that
/// rule, hoisted, so the two can never disagree again.
pub fn drive_holding<'a>(drives: &'a [DriveInfo], path: &Path) -> Option<&'a DriveInfo> {
    let path = continuum_host::system_volume::mount_comparison_path(path);
    drives
        .iter()
        .filter(|d| path.starts_with(continuum_host::system_volume::mount_comparison_path(&d.mount)))
        .max_by_key(|d| d.mount.as_os_str().len())
}


#[cfg(test)]
mod tests {
    use super::*;

    // What this catches: a mostly empty OS volume used to win the cold-tier
    // selection, directing offload back onto the volume it should relieve.
    #[test]
    fn cold_tier_excludes_the_resolved_system_volume_and_reverses_with_capacity() {
        #[cfg(windows)]
        let (system, secondary, system_path) = (r"C:\", r"D:\", r"\\?\c:\Windows");
        #[cfg(not(windows))]
        let (system, secondary, system_path) = ("/", "/Volumes/storage", "/usr");
        let drive = |mount, available_bytes| DriveInfo {
            mount: PathBuf::from(mount),
            total_bytes: 10 * MIN_COLD_TIER_BYTES,
            available_bytes,
            role: DriveRole::System, kind: DriveKind::Unknown,
        };
        let mut drives = [
            drive(system, 8 * MIN_COLD_TIER_BYTES),
            drive(secondary, 2 * MIN_COLD_TIER_BYTES),
        ];
        let os_path = Some(Path::new(system_path));
        assign_cold_role(&mut drives, os_path, |_| true);
        assert_eq!(drives[0].role, DriveRole::System);
        assert_eq!(drives[1].role, DriveRole::Cold);
        drives[1].available_bytes = MIN_COLD_TIER_BYTES - 1;
        assign_cold_role(&mut drives, os_path, |_| true);
        assert!(drives.iter().all(|drive| drive.role == DriveRole::System));
        drives[1].available_bytes = MIN_COLD_TIER_BYTES;
        assign_cold_role(&mut drives, os_path, |_| true);
        assert_eq!(drives[1].role, DriveRole::Cold);
        // A distinct mount is insufficient when shared capacity identity is
        // unresolved, as with APFS root and Data in one container.
        assign_cold_role(&mut drives, os_path, |_| {
            cold_capacity_is_resolved(std::ffi::OsStr::new("apfs"))
        });
        assert!(drives.iter().all(|drive| drive.role == DriveRole::System));
        assert!(!cold_capacity_is_resolved(std::ffi::OsStr::new("")));
        assign_cold_role(&mut drives, os_path, |_| {
            cold_capacity_is_resolved(std::ffi::OsStr::new("exfat"))
        });
        assert_eq!(drives[1].role, DriveRole::Cold);
        assign_cold_role(&mut drives, None, |_| true);
        assert!(drives.iter().all(|drive| drive.role == DriveRole::System));
        assign_cold_role(&mut drives, Some(Path::new("relative/unknown")), |_| true);
        assert!(drives.iter().all(|drive| drive.role == DriveRole::System));
        let mut single = [drives[0].clone()];
        assign_cold_role(&mut single, os_path, |_| true);
        assert_eq!(single[0].role, DriveRole::System);
        let mut missing_system = [drives[1].clone()];
        assign_cold_role(&mut missing_system, os_path, |_| true);
        assert_eq!(missing_system[0].role, DriveRole::System);
    }

    // what this catches (the M5, 2026-12-28): one pool of free bytes listed as two drives, so relief ran an empty
    // pass for the second on every frame. The mount under its own capacity goes; side-by-side mounts of one pool,
    // a mount under a different pool, and mounts that own their capacity all stay.
    #[test]
    fn a_mount_under_its_own_capacity_is_not_a_second_drive() {
        use std::ffi::OsString;
        let drive = |mount: &str| DriveInfo { mount: PathBuf::from(mount), total_bytes: 1_000, available_bytes: 100, role: DriveRole::System, kind: DriveKind::Flash };
        let pool = |name: &str| Space::Shared(OsString::from(name));
        let space = |mount: &Path| match mount.to_str() {
            Some("/" | "/System/Volumes/Data" | "/System/Volumes/VM") => pool("disk3"),
            Some("/Volumes/a" | "/Volumes/b") => pool("disk5"),
            Some("/System/Volumes/Hardware") => pool("disk1"),
            _ => Space::Own,
        };
        let listed = ["/", "/System/Volumes/Data", "/System/Volumes/VM", "/System/Volumes/Hardware", "/Volumes/a", "/Volumes/b", "/Volumes/usb", "/Volumes/usb/inner"].map(drive).to_vec();
        let kept = one_per_shared_capacity(listed, space);
        let mounts: Vec<&Path> = kept.iter().map(|drive| drive.mount.as_path()).collect();
        assert_eq!(mounts, ["/", "/System/Volumes/Hardware", "/Volumes/a", "/Volumes/b", "/Volumes/usb", "/Volumes/usb/inner"].map(Path::new));
        // Every spelling of a path in the pool still finds its drive (Codex on #6688): the home's scratch, and one
        // spelled through the mount that went.
        for path in ["/Users/x/.continuum/cache/blocks", "/System/Volumes/Data/Users/x/.continuum/cache/blocks", "/System/Volumes/VM/swapfile0"] {
            assert_eq!(drive_holding(&kept, Path::new(path)).map(|drive| drive.mount.as_path()), Some(Path::new("/")), "{path}");
        }
    }

    // what this catches: the drives every consumer reads (the monitor's frame, relief, `volume_for`) still listing
    // one pool of free bytes twice on the host this runs on, whatever its mounts are. True on every host: where no
    // capacity is shared there is nothing to drop and nothing listed twice.
    #[test]
    fn no_listed_drive_sits_under_another_of_its_own_capacity() {
        use continuum_host::capacity_space::of;
        let drives = detect_drives();
        for (at, drive) in drives.iter().enumerate() {
            let Space::Shared(pool) = of(&drive.mount) else { continue };
            let above = drives.iter().enumerate().find(|(other, upper)| *other != at && drive.mount.starts_with(&upper.mount) && of(&upper.mount) == Space::Shared(pool.clone())); // cold: a test's own comparison
            assert!(above.is_none(), "{} is listed under {:?}, the same capacity", drive.mount.display(), above.map(|(_, upper)| &upper.mount));
        }
    }

    // what this catches (2026-09-18, the 5090 at 0 bytes free reading Normal): the
    // drive holding a path is found by LONGEST mount prefix in the platform's own
    // spelling — never by a constant one platform lacks — and a path on no listed
    // drive is None, an absence, not a zero-sized reading.
    #[test]
    fn the_drive_holding_a_path_is_the_longest_mount_prefix_never_a_named_root() {
        let drive = |mount: &str, total: u64| DriveInfo {
            mount: PathBuf::from(mount),
            total_bytes: total,
            available_bytes: total / 2,
            role: DriveRole::System, kind: DriveKind::Unknown,
        };
        // Each platform in ITS OWN spelling — `Path` components are platform-defined,
        // so `C:\Users\x` is ONE component on Unix and this case can only mean
        // anything where backslash separates. (CI on Linux caught the first version
        // asserting Windows spelling everywhere: the same class as the bug.)
        #[cfg(windows)]
        {
            let win = [drive("C:\\", 2_000), drive("D:\\", 16_000)];
            let home = Path::new("C:\\Users\\someone\\.continuum");
            assert_eq!(drive_holding(&win, home).map(|d| d.total_bytes), Some(2_000));
            assert_eq!(drive_holding(&win, Path::new(r"\\?\c:\Users\someone\cache")).map(|d| d.total_bytes), Some(2_000), "canonical roots retain their owning volume");
            // The paging owner supplies a real canonical directory while the
            // monitor's mount sample uses ordinary Windows spelling.
            let page_dir = tempfile::tempdir().unwrap();
            let physical = page_dir.path().canonicalize().unwrap();
            let ordinary = continuum_host::system_volume::mount_comparison_path(&physical);
            let mount: PathBuf = ordinary.components().take(2).collect();
            let observed = [DriveInfo { mount, total_bytes: 8_000,
                available_bytes: 4_000, role: DriveRole::System, kind: DriveKind::Unknown }];
            assert_eq!(drive_holding(&observed, &physical).map(|d| d.total_bytes), Some(8_000),
                "actual canonical page directory resolves through the monitor's volume selector");
            let unc = [drive(r"\\server\share\", 9_000)];
            assert_eq!(drive_holding(&unc, Path::new(r"\\?\UNC\server\share\pages")).map(|d| d.total_bytes), Some(9_000));
            assert!(drive_holding(&unc, Path::new(r"\\?\UNC\server\share-other\pages")).is_none());
            assert!(
                drive_holding(&win, Path::new("Z:\\nowhere")).is_none(),
                "no drive = None, never (0, 0)"
            );
        }
        // Unix spelling: a nested mount beats its parent by prefix length; a path on
        // no listed drive is None. Valid on every platform (forward slash separates
        // everywhere), so it runs everywhere.
        let unix = [drive("/", 500), drive("/Volumes/big", 4_000)];
        assert_eq!(
            drive_holding(&unix, Path::new("/Volumes/big/continuum")).map(|d| d.total_bytes),
            Some(4_000)
        );
        assert_eq!(
            drive_holding(&unix, Path::new("/home/x/.continuum")).map(|d| d.total_bytes),
            Some(500)
        );
        let none = [drive("/Volumes/big", 4_000)];
        assert!(
            drive_holding(&none, Path::new("/home/x/.continuum")).is_none(),
            "no drive = None, never (0, 0)"
        );
    }
}
