//! Copying a tree as a copy-on-write clone. What differs by OS is the `cp` spelling that asks the
//! filesystem for one (APFS clonefile on macOS, reflink on btrfs/XFS elsewhere, a plain recursive
//! copy where the filesystem has no clones); callers build the command once, here's the arguments.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The arguments that make `cp <src> <dst>` clone a directory tree, recursively, with block
/// sharing where the filesystem supports it.
pub fn cp_args() -> &'static [&'static str] {
    os::cp_args()
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a spelling that is not recursive (the exam's world would be an empty dir)
    #[test]
    fn the_clone_is_recursive() {
        assert!(cp_args().iter().any(|a| a.ends_with('R')));
    }
}
