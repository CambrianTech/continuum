//! Mapped regions: a file mapped readable, writable and shared, so its pages are the memory a consumer
//! reads and writes, and the OS pager moves them between memory and the drive (UNIFIED-PAGING.md, the
//! `Mapping` link). Demoting a region writes its dirty pages back and lets the OS drop them; promoting
//! asks the OS to read it ahead. Nothing is copied by the caller and nothing is encoded: the file's
//! bytes are the region's bytes. What differs by OS is the six calls (extend, map, flush, release,
//! prefetch, resident); the contract is here once.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::ptr::NonNull;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// A file mapped shared and writable. Its memory lives as long as the region; dropping it unmaps.
pub struct MappedRegion {
    base: NonNull<u8>,
    len: usize,
    map: os::Map,
    file: File,
}

// SAFETY: the region is plain memory owned by this value. It holds no thread-bound state, and every
// access goes through `&self` (read) or `&mut self` (write), so Rust's borrow rules order them.
unsafe impl Send for MappedRegion {}
unsafe impl Sync for MappedRegion {}

impl MappedRegion {
    /// Map `len` bytes of the file at `path`, created if absent and extended to `len` if shorter (the
    /// extension is sparse on every OS: no byte is written, and an untouched page costs neither memory nor
    /// drive; a volume that cannot hold a sparse file refuses the extension rather than allocating it).
    pub fn create(path: &Path, len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a mapped region of zero bytes"));
        }
        Self::over(OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?, len)
    }

    /// Map `len` bytes of a new file in `dir` that has no name: the OS pages it to `dir`'s drive like any mapping,
    /// and it is gone when the region drops or the process dies, so a crash leaves nothing to sweep (the forms a
    /// block makes; UNIFIED-PAGING.md, "Blocks of blocks: a tree").
    pub fn scratch(dir: &Path, len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a mapped region of zero bytes"));
        }
        Self::over(tempfile::tempfile_in(dir)?, len)
    }

    fn over(file: File, len: usize) -> io::Result<Self> {
        if file.metadata()?.len() < len as u64 {
            os::extend(&file, len as u64)?;
        }
        let (map, base) = os::map(&file, len)?;
        Ok(Self { base, len, map, file })
    }

    /// The file this region maps, by identity: the key this process's mapped-file walk reports its resident
    /// bytes under (`process_usage::mapped`), so a claim on the file is charged what the OS measures of it.
    pub fn identity(&self) -> io::Result<crate::file_identity::FileIdentity> {
        crate::file_identity::of(&self.file)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The region's first byte, for a consumer that hands the memory to a device (a ggml buffer built
    /// over host memory). The pointer is valid while the region lives.
    pub fn as_ptr(&self) -> NonNull<u8> {
        self.base
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `base` maps `len` readable bytes for as long as `self` lives.
        unsafe { std::slice::from_raw_parts(self.base.as_ptr(), self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `base` maps `len` writable bytes for as long as `self` lives, and `&mut self` is the
        // only access.
        unsafe { std::slice::from_raw_parts_mut(self.base.as_ptr(), self.len) }
    }

    /// Write every dirty page to the drive, then let the OS drop the pages from memory. The region stays
    /// mapped: its next touch reads back from the drive, so demoting never loses a byte.
    pub fn demote(&self) -> io::Result<()> {
        os::flush(&self.map, &self.file, self.base, self.len)?;
        os::release(&self.file, self.base, self.len)
    }

    /// Ask the OS to read the whole region ahead of use. Returns once the request is made; the pages
    /// arrive on the OS's own IO.
    pub fn promote(&self) -> io::Result<()> {
        os::prefetch(self.base, self.len)
    }

    /// The bytes of the region in memory now, measured by the OS page by page (whole pages). The governor
    /// charges this, never a holder's own account of what it uses.
    pub fn resident(&self) -> io::Result<usize> {
        os::resident(self.base, self.len)
    }

    /// Write every dirty page to the drive, keeping the pages in memory.
    pub fn flush(&self) -> io::Result<()> {
        os::flush(&self.map, &self.file, self.base, self.len)
    }
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        os::unmap(&self.map, self.base, self.len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a mapped region that is not the file's own bytes (a copy, or a private
    // mapping), a demote that loses dirty pages, and a promote or reopen that reads anything but what
    // was written.
    #[test]
    fn a_region_is_the_file_and_survives_demote_and_reopen() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let path = dir.path().join("mind.kv");
        let len = 3 * 1024 * 1024 + 17;
        {
            let mut region = MappedRegion::create(&path, len).expect("test: a region");
            for (i, byte) in region.as_mut_slice().iter_mut().enumerate() {
                *byte = (i % 251) as u8;
            }
            region.demote().expect("test: demote");
            region.promote().expect("test: promote");
            assert!(region.as_slice().iter().enumerate().all(|(i, &b)| b == (i % 251) as u8), "back after demote");
        }
        assert_eq!(std::fs::metadata(&path).expect("test: the file").len(), len as u64);
        let reopened = MappedRegion::create(&path, len).expect("test: reopened");
        assert!(reopened.as_slice().iter().enumerate().all(|(i, &b)| b == (i % 251) as u8), "the file holds the region's bytes");
        assert!(MappedRegion::create(&dir.path().join("none"), 0).is_err(), "zero bytes is refused");
    }

    // what this catches (Codex, 2026-12-07, NTFS: an untouched 64 MiB region, named or scratch, had 64 MiB
    // allocated on the drive before a byte was mapped): an extension that is not sparse. Physical allocation is
    // read from the file system, never inferred from the file's length.
    #[test]
    fn an_untouched_region_allocates_nothing_and_a_touch_allocates_only_its_page() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let len = 64 * 1024 * 1024;
        let named = MappedRegion::create(&dir.path().join("mind.kv"), len).expect("test: a named region");
        let scratch = MappedRegion::scratch(dir.path(), len).expect("test: a scratch region");
        for region in [named, scratch] {
            let mut region = region;
            let before = os::allocated(&region.file).expect("test: allocation before touch");
            assert!(before < len as u64 / 64, "untouched: {before} bytes allocated of {len}");
            region.as_mut_slice()[len - 1] = 0xA5;
            region.flush().expect("test: flush");
            let after = os::allocated(&region.file).expect("test: allocation after touch");
            assert!(after > before && after < len as u64 / 64, "one touched page: {after} bytes allocated of {len}");
            assert_eq!(region.as_slice()[len - 1], 0xA5, "the touched byte reads back");
        }
    }

    // what this catches: a residency reading that trusts the region's length or a holder's account rather
    // than the OS (the 5090, 2026-12-07: Kimi's 9.28 GB file had 8.1 GB in memory, measured only by the OS).
    // A fresh region holds nothing in memory, a touched page is counted, and a demote gives its pages back.
    #[test]
    fn resident_bytes_are_the_pages_in_memory() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let len = 16 * 1024 * 1024;
        let mut region = MappedRegion::create(&dir.path().join("mind.kv"), len).expect("test: a region");
        assert_eq!(region.resident().expect("test: resident"), 0, "untouched");
        let touched = len / 2;
        region.as_mut_slice()[..touched].fill(3);
        let held = region.resident().expect("test: resident after touch");
        // the OS may map pages beside a fault (Linux fault-around, readahead: +131,072 B on CI, Codex 2026-12-08), so
        // the reading follows what is in memory, never the region's length: the untouched half is not counted
        assert!(held >= touched && held < touched + (len - touched) / 2, "half touched: {held} of {len}");
        region.demote().expect("test: demote");
        assert!(region.resident().expect("test: resident after demote") < touched / 4, "a demote gives the pages back");
    }

    // what this catches (Codex, 2026-11-25, Windows: a rename with another mapping holder outstanding):
    // a restore that adopts a mind's file while it is mapped (her mapping, and a second holder such as a
    // copy of us reading it). POSIX renames it under every mapping. Windows may refuse while a view is
    // open; then the error comes back and her file is still where it was, whole, never lost or torn.
    #[test]
    fn a_rename_under_two_mappings_moves_the_file_or_refuses_and_leaves_it() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let (from, to) = (dir.path().join("handed.kv"), dir.path().join("adopted.kv"));
        let len = 1024 * 1024;
        let mut first = MappedRegion::create(&from, len).expect("test: her mapping");
        first.as_mut_slice().fill(7);
        first.flush().expect("test: flush");
        let second = MappedRegion::create(&from, len).expect("test: a second holder");
        match crate::durable::replace(&from, &to) {
            Ok(()) => {
                assert!(!from.exists() && to.exists(), "moved: the file is at its new name only");
                assert!(first.as_slice().iter().all(|&b| b == 7) && second.as_slice().iter().all(|&b| b == 7), "both views still read her bytes");
            }
            Err(refused) => {
                assert!(cfg!(windows), "only Windows refuses a rename under a mapping: {refused}");
                assert!(from.exists() && !to.exists(), "refused: her file is where it was");
                drop((first, second));
                assert!(std::fs::read(&from).expect("test: read").iter().all(|&b| b == 7), "and whole");
            }
        }
    }
}
