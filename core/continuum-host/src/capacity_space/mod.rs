//! The capacity a mount's free space is drawn from. Most mounts own theirs; some share one pool with other mounts
//! (an APFS container: the sealed system volume at `/` and the writable Data volume report the same free bytes,
//! because they are the same bytes). What differs by OS is whether that happens and how it is read: macOS names
//! the container in the device a mount comes from (`statfs`); no other OS this crate reads shares capacity
//! between mounts in a way it can name, so there every mount owns its own.
//!
//! The M5 on 2026-12-28: disk relief treated `/` and `/System/Volumes/Data` as two full drives. Every pool's
//! root resolved to `/`, so the pass for the other found nothing on it and said nothing could be done, 56 times.

use std::ffi::OsString;
use std::path::Path;

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "other.rs")]
mod os;

/// Where a mount's free bytes come from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Space {
    /// A pool other mounts may draw from too, by the OS's name for it (`disk3`).
    Shared(OsString),
    /// Its own, or one the OS does not name: shared with nothing this crate can prove.
    Own,
}

/// The capacity `mount` draws from.
pub fn of(mount: &Path) -> Space {
    os::of(mount)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a read that answers differently for the same mount (two drives would then never be
    // seen as one), or that fails on a path every host has.
    #[test]
    fn a_mount_answers_the_same_twice() {
        let root = std::env::temp_dir();
        assert_eq!(of(&root), of(&root));
    }

    // what this catches: the container name taken from the wrong part of a device, so a volume and its snapshot
    // (`disk3s1s1`, `disk3s5`) read as different pools, or two containers (`disk1`, `disk13`) as one; and two
    // partitions of a filesystem that shares nothing (`disk4s1`, `disk4s2` as exFAT) read as one pool.
    #[cfg(target_os = "macos")]
    #[test]
    fn only_apfs_volumes_of_one_container_share_a_pool() {
        let apfs = |device: &[u8]| os::shared(b"apfs", device).map(|name| name.to_vec()); // cold: a test's own comparison
        assert_eq!(apfs(b"/dev/disk3s1s1"), Some(b"disk3".to_vec()));
        assert_eq!(apfs(b"/dev/disk3s5"), Some(b"disk3".to_vec()));
        assert_eq!(apfs(b"/dev/disk13s2"), Some(b"disk13".to_vec()));
        assert_ne!(apfs(b"/dev/disk1s1"), apfs(b"/dev/disk13s1"));
        assert_eq!(apfs(b"/dev/disk"), None);
        assert_eq!(os::shared(b"exfat", b"/dev/disk4s1"), None);
        assert_eq!(os::shared(b"hfs", b"/dev/disk4s2"), None);
        assert_eq!(os::shared(b"devfs", b"devfs"), None);
        assert_eq!(os::shared(b"autofs", b"map auto_home"), None);
    }
}
