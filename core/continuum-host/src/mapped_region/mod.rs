//! Mapped regions: a file mapped readable, writable and shared, so its pages are the memory a consumer
//! reads and writes, and the OS pager moves them between memory and the drive (UNIFIED-PAGING.md, the
//! `Mapping` link). Demoting a region writes its dirty pages back and lets the OS drop them; promoting
//! asks the OS to read it ahead. Nothing is copied by the caller and nothing is encoded: the file's
//! bytes are the region's bytes. What differs by OS is the seven calls (extend, map, flush, release,
//! prefetch, the pages in memory, and the file's written ranges); the contract is here once.
//!
//! A region over a sparse file (a mind's KV, sized to her whole window and written only where her rows reached)
//! promotes only what it holds: the file's written ranges when it was opened, then the pages that were in memory
//! when it was last demoted. A promote of the whole length would fault its holes in as zero pages.

use std::fs::{File, OpenOptions};
use std::io;
use std::ops::Range;
use std::path::Path;
use std::ptr::NonNull;

use std::sync::{Mutex, MutexGuard};

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// A file mapped shared and writable. Its memory lives as long as the region; dropping it unmaps.
pub struct MappedRegion {
    base: NonNull<u8>,
    len: usize,
    map: os::Map,
    file: File,
    /// The byte ranges a promote brings back: the file's written ranges, read before it was mapped (macOS reports a
    /// mapped file as data end to end, measured on the M5 2026-12-12), then the pages in memory at each demote.
    held: Mutex<Vec<Range<usize>>>,
}

// SAFETY: the region is plain memory owned by this value. It holds no thread-bound state, and every
// access goes through `&self` (read) or `&mut self` (write), so Rust's borrow rules order them.
unsafe impl Send for MappedRegion {}
unsafe impl Sync for MappedRegion {}

/// Whatever holds mapped bytes a reader lends from: the region itself, or an owner that wraps one (a block
/// layer's region, with its claim). A consumer is generic over this, so the wrapper is lent as itself.
///
/// It names the memory by address and length, never as one slice: a mapping shared with another process has
/// parts that process is writing, and a reference over those would promise what nobody keeps. A reader forms a
/// slice only over the part it holds.
///
/// # Safety
/// `base` must address `mapped_len` readable bytes for as long as the implementor lives, and neither may change.
pub unsafe trait Mapping: Send + Sync {
    fn base(&self) -> NonNull<u8>;
    fn mapped_len(&self) -> usize;
}

// SAFETY: a region maps `len` bytes at `base` until it is dropped, and neither field is ever written.
unsafe impl Mapping for MappedRegion {
    fn base(&self) -> NonNull<u8> {
        self.base
    }

    fn mapped_len(&self) -> usize {
        self.len
    }
}

/// `len`, unless it is zero: no file is opened, made or extended for a region of no bytes.
fn sized(len: usize) -> io::Result<usize> {
    match len {
        0 => Err(io::Error::new(io::ErrorKind::InvalidInput, "a mapped region of zero bytes")),
        len => Ok(len),
    }
}

impl MappedRegion {
    /// Map `len` bytes of the file at `path`, created if absent and extended to `len` if shorter (the
    /// extension is sparse on every OS: no byte is written, and an untouched page costs neither memory nor
    /// drive; a volume that cannot hold a sparse file refuses the extension rather than allocating it).
    pub fn create(path: &Path, len: usize) -> io::Result<Self> {
        let len = sized(len)?;
        Self::over(OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?, len)
    }

    /// Map `len` bytes of a NEW file at `path`. A name that exists is refused (`AlreadyExists`) and that file is
    /// left as it was, so the region returned has no other holder and no earlier byte. For a file only its maker
    /// knows the use of (which slots of a frame block a reader still holds is a table in the producer): a file an
    /// earlier maker left under the name may still be mapped by readers the new maker knows nothing of.
    /// One that was made and then could not be mapped is removed: its caller was given nothing to remove it by.
    pub fn create_new(path: &Path, len: usize) -> io::Result<Self> {
        let len = sized(len)?;
        let made = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        let mapped = Self::over(made, len);
        if mapped.is_err() {
            std::fs::remove_file(path)?;
        }
        mapped
    }

    /// Map `len` bytes of the file another holder made at `path`. Nothing is created and nothing is extended: a
    /// missing file, or one shorter than `len`, is refused, since the lengths came from whoever wrote it.
    pub fn open(path: &Path, len: usize) -> io::Result<Self> {
        let len = sized(len)?;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        if file.metadata()?.len() < len as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the file is shorter than the region asked of it"));
        }
        Self::map_existing(file, len)
    }

    /// Restore a whole persisted block. Validate the handle that will be mapped, even if a
    /// takeover changed the path after inspecting the manifest. Never create or extend it.
    pub fn open_exact(path: &Path, len: usize) -> io::Result<Self> {
        let len = sized(len)?;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        if file.metadata()?.len() != len as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "persisted block length differs from its manifest"));
        }
        Self::map_existing(file, len)
    }

    /// Map `len` bytes of a new file in `dir` that has no name: the OS pages it to `dir`'s drive like any mapping,
    /// and it is gone when the region drops or the process dies, so a crash leaves nothing to sweep (the forms a
    /// block makes; UNIFIED-PAGING.md, "Blocks of blocks: a tree").
    pub fn scratch(dir: &Path, len: usize) -> io::Result<Self> {
        let len = sized(len)?;
        Self::over(tempfile::tempfile_in(dir)?, len)
    }

    /// The bytes the drive holds of the file at `path` below `len`: what [`Self::copy_written`] would write of it. A
    /// sparse file (a mind's KV over her whole window) is far shorter here than its length.
    pub fn written_bytes(path: &Path, len: usize) -> io::Result<u64> {
        Ok(os::written(&File::open(path)?, sized(len)?)?.iter().map(|range| range.len() as u64).sum())
    }

    /// A NEW file at `to` holding what the file at `from` holds below `len`, sparse where it is: each written range is
    /// copied by the file system's own calls, never through a mapping, so a drive that fills refuses with an error
    /// where a mapped write would fault. A name that exists is refused (`AlreadyExists`) and left as it was; a copy
    /// that stops part way is removed, so `to` is whole or absent. `from` is only read. Returns the bytes copied.
    pub fn copy_written(from: &Path, to: &Path, len: usize) -> io::Result<u64> {
        let len = sized(len)?;
        let source = File::open(from)?;
        let ranges = os::written(&source, len)?;
        let copy = OpenOptions::new().read(true).write(true).create_new(true).open(to)?;
        let copied = os::extend(&copy, len as u64).and_then(|()| copy_ranges(&source, &copy, &ranges));
        if copied.is_err() {
            drop(copy); // Windows refuses to remove an open file
            std::fs::remove_file(to)?;
        }
        copied
    }

    fn over(file: File, len: usize) -> io::Result<Self> {
        if file.metadata()?.len() < len as u64 {
            os::extend(&file, len as u64)?;
        }
        Self::map_existing(file, len)
    }

    fn map_existing(file: File, len: usize) -> io::Result<Self> {
        let held = os::written(&file, len)?;
        let (map, base) = os::map(&file, len)?;
        Ok(Self { base, len, map, file, held: Mutex::new(held) })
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
        let held = self.in_memory()?;
        os::release(&self.file, self.base, self.len)?;
        *self.held()? = held;
        Ok(())
    }

    /// Ask the OS to read the region's written bytes ahead of use: only the file's allocated ranges, so a sparse
    /// region (a mind's KV over her whole window, written only where her rows reached) reads what she holds and never
    /// faults its holes into memory as zero pages. Returns once the requests are made; the pages arrive on the OS's
    /// own IO.
    pub fn promote(&self) -> io::Result<()> {
        for range in self.held()?.iter() {
            let end = range.end.min(self.len);
            if range.start >= end {
                continue;
            }
            // SAFETY: `start < end <= len`, inside the live mapping.
            let at = unsafe { NonNull::new_unchecked(self.base.as_ptr().add(range.start)) };
            os::prefetch(at, end - range.start)?;
        }
        Ok(())
    }

    /// The bytes a promote would ask for.
    pub fn held_bytes(&self) -> io::Result<usize> {
        Ok(self.held()?.iter().map(|range| range.len()).sum())
    }

    fn held(&self) -> io::Result<MutexGuard<'_, Vec<Range<usize>>>> {
        self.held.lock().map_err(|_| io::Error::other("a demote panicked while it replaced the held ranges"))
    }

    /// The region's pages in memory now, as byte ranges.
    fn in_memory(&self) -> io::Result<Vec<Range<usize>>> {
        let page = crate::page::size()?;
        let bits = os::in_memory(self.base, self.len, page)?;
        let mut ranges: Vec<Range<usize>> = Vec::new();
        for (at, _) in bits.iter().enumerate().filter(|(_, resident)| **resident) {
            let (start, end) = (at * page, ((at + 1) * page).min(self.len));
            match ranges.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => ranges.push(start..end),
            }
        }
        Ok(ranges)
    }

    /// The bytes of the region in memory now, measured by the OS page by page (whole pages). The governor
    /// charges this, never a holder's own account of what it uses.
    pub fn resident(&self) -> io::Result<usize> {
        let page = crate::page::size()?;
        Ok(os::in_memory(self.base, self.len, page)?.into_iter().filter(|resident| *resident).count() * page)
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

/// `ranges` of `from` into the same places of `to`, each as one streamed copy.
fn copy_ranges(mut from: &File, mut to: &File, ranges: &[Range<usize>]) -> io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut copied = 0;
    for range in ranges {
        let (at, bytes) = (range.start as u64, range.len() as u64);
        from.seek(SeekFrom::Start(at))?;
        to.seek(SeekFrom::Start(at))?;
        #[cfg(any(test, feature = "test-fixtures"))]
        let allowed = crate::durable::fault_injection::copy_allowance(bytes);
        #[cfg(not(any(test, feature = "test-fixtures")))]
        let allowed = bytes;
        let moved = io::copy(&mut from.take(allowed), &mut to)?;
        if allowed != bytes {
            return Err(io::Error::new(io::ErrorKind::StorageFull, "injected: the drive filled inside a copy"));
        }
        if moved != bytes {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the file ended inside a range it reported as written"));
        }
        copied += moved;
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a takeover copy that fills a sparse file's holes (a mind's whole window allocated on a drive
    // that held only her rows), copies other bytes than the source's, writes into the source, or leaves a torn or
    // replaced file where it was refused.
    #[test]
    fn a_copy_holds_the_written_ranges_and_stays_sparse() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let (from, to, len) = (dir.path().join("kept.kv"), dir.path().join("live.kv"), 64 * 1024 * 1024);
        {
            let mut region = MappedRegion::create(&from, len).expect("test: a named region");
            region.as_mut_slice()[0] = 7;
            region.as_mut_slice()[len - 1] = 9;
            region.flush().expect("test: flush");
        }
        let written = MappedRegion::written_bytes(&from, len).expect("test: what the drive holds");
        assert!(written > 0 && written < len as u64 / 64, "two touched pages: {written} bytes written of {len}");
        assert_eq!(MappedRegion::copy_written(&from, &to, len).expect("test: copied"), written);
        let copy = MappedRegion::open_exact(&to, len).expect("test: the copy, mapped");
        assert_eq!((copy.as_slice()[0], copy.as_slice()[1], copy.as_slice()[len - 1]), (7, 0, 9));
        assert!(os::allocated(&copy.file).expect("test: allocation") < len as u64 / 64, "the copy is sparse where its source is");
        let refused = MappedRegion::copy_written(&from, &to, len).expect_err("test: a name that exists");
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(copy.as_slice()[len - 1], 9, "the file a refused copy found is as it was");
        assert!(MappedRegion::copy_written(&dir.path().join("none"), &dir.path().join("never"), len).is_err(), "no source");
        assert!(!dir.path().join("never").exists(), "nothing is made for a source that is not there");
    }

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

    // what this catches: a maker handed a file that already has holders (a camera producer made over the block
    // its predecessor left writes the slots a reader still holds: measured in continuum-frame-block's fixture,
    // card 220b863c). `create_new` refuses a name that exists, whether or not anyone still maps it, and the
    // refusal leaves that file's length and bytes alone; a region of no bytes makes no file.
    #[test]
    fn a_new_region_is_refused_over_a_name_that_exists_and_leaves_that_file_as_it_was() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let path = dir.path().join("camera.frames");
        let len = 64 * 1024;
        let mut first = MappedRegion::create_new(&path, len).expect("test: a new region");
        first.as_mut_slice().fill(7);
        let refused = |len: usize| MappedRegion::create_new(&path, len).err().map(|error| error.kind());
        assert_eq!(refused(2 * len), Some(io::ErrorKind::AlreadyExists), "its maker still maps it");
        assert_eq!(std::fs::metadata(&path).expect("test: the file").len(), len as u64, "the refusal extended nothing");
        assert!(first.as_slice().iter().all(|&b| b == 7), "and wrote nothing");
        drop(first);
        assert_eq!(refused(len), Some(io::ErrorKind::AlreadyExists), "a file nobody maps is still not the new maker's");
        let none = dir.path().join("none");
        assert_eq!(MappedRegion::create_new(&none, 0).err().map(|error| error.kind()), Some(io::ErrorKind::InvalidInput));
        assert!(!none.exists(), "zero bytes made no file");
        // no address space is this large, so the file is made and its mapping refused
        assert!(MappedRegion::create_new(&none, 1 << 62).is_err());
        assert!(!none.exists(), "a file that could not be mapped keeps no name");
    }

    #[test]
    fn restore_cannot_create_extend_or_accept_a_different_size() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("kept");
        let len = 65536;
        assert!(matches!(MappedRegion::open_exact(&path, len), Err(e) if e.kind() == io::ErrorKind::NotFound));
        assert!(!path.exists());
        std::fs::write(&path, vec![0xA5; len])?;
        for wrong in [len / 2, len * 2] {
            assert!(matches!(MappedRegion::open_exact(&path, wrong), Err(e) if e.kind() == io::ErrorKind::InvalidData));
            assert_eq!(std::fs::metadata(&path)?.len(), len as u64);
        }
        assert_eq!(MappedRegion::open_exact(&path, len)?.as_slice(), vec![0xA5; len]);
        Ok(())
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

    // what this catches: a promote that reads a sparse region's holes (a mind's KV over her whole window faulting
    // gigabytes of zero pages in at a bind): only the written ranges are asked for, and they cover every write.
    #[test]
    fn promote_asks_only_for_the_written_ranges() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let (path, len) = (dir.path().join("mind.kv"), 64 * 1024 * 1024);
        let mut region = MappedRegion::create(&path, len).expect("test: a named region");
        assert_eq!(region.held_bytes().expect("test: held"), 0, "a new file holds nothing to promote");
        region.as_mut_slice()[len - 1] = 0xA5;
        region.demote().expect("test: demote");
        let held = region.held_bytes().expect("test: held");
        assert!(held > 0 && held < len / 16, "a demote holds the pages that were in memory: {held} of {len}");
        region.promote().expect("test: promote");
        drop(region);
        let reopened = MappedRegion::create(&path, len).expect("test: reopened");
        let ranges = reopened.held().expect("test: held").clone();
        assert!(ranges.iter().any(|range| range.contains(&(len - 1))), "reopened, the written byte is held: {ranges:?}");
        let held: usize = ranges.iter().map(|range| range.len()).sum();
        assert!(held < len / 16, "reopened, only the written ranges are held: {held} of {len} in {ranges:?}");
        assert_eq!(reopened.as_slice()[len - 1], 0xA5, "the written byte reads back");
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

    // what this catches (card 8c2a7f74): a file one process makes and holds that another cannot open and write, which is
    // how the core is to make a camera's block, leased before it exists, for the bridge to fill. Each side has a handle
    // and a view of its own, as two processes do. Either may let go first and the other's bytes stay.
    #[test]
    fn a_file_its_maker_holds_is_filled_by_another_holder_and_outlives_either() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let path = dir.path().join("camera.frames");
        let len = 256 * 1024;
        let maker = MappedRegion::create_new(&path, len).expect("test: the maker's region");
        let mut filler = MappedRegion::open(&path, len).expect("test: opened writable while its maker holds it");
        filler.as_mut_slice()[len / 2..].fill(9);
        assert!(maker.as_slice()[len / 2..].iter().all(|&b| b == 9), "the maker reads what the other wrote, with no flush between");
        drop(filler);
        assert!(maker.as_slice()[len / 2..].iter().all(|&b| b == 9), "the one that filled it is gone");
        let mut again = MappedRegion::open(&path, len).expect("test: opened again");
        drop(maker);
        again.as_mut_slice()[..len / 2].fill(4);
        assert!(again.as_slice()[..len / 2].iter().all(|&b| b == 4) && again.as_slice()[len / 2..].iter().all(|&b| b == 9), "its maker is gone");
    }

    // what this catches (card 8c2a7f74): a name removed while two holders map its file taking bytes from either, or left
    // for good. The OS may take the name at once or refuse while a view is open: a maker asks, and asks again once the
    // last view is gone, and by then no name and no byte of it is left on the drive.
    #[test]
    fn a_name_goes_at_once_or_once_nobody_maps_it() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let path = dir.path().join("camera.frames");
        let len = 256 * 1024;
        let maker = MappedRegion::create_new(&path, len).expect("test: the maker's region");
        let mut filler = MappedRegion::open(&path, len).expect("test: the other holder");
        let gone = std::fs::remove_file(&path);
        eprintln!("the name under two mappings: {gone:?}");
        assert!(gone.is_ok() || cfg!(windows), "only Windows keeps a name for a mapping: {gone:?}");
        filler.as_mut_slice().fill(5);
        assert!(maker.as_slice().iter().all(|&b| b == 5), "both still share the file, named or not");
        drop((filler, maker));
        if gone.is_err() {
            std::fs::remove_file(&path).expect("test: nobody maps it, so its name goes");
        }
        assert_eq!(std::fs::read_dir(dir.path()).expect("test: the directory").count(), 0, "nothing is left to sweep");
    }
    // what this catches (Codex on #6797): a copy that a full drive stops part way leaving its partial file under the
    // live name (the next start would map a torn KV file), or touching the file it read. The drive fills at the same
    // byte every run.
    #[test]
    fn a_copy_the_drive_stops_leaves_no_file_and_its_source_whole() {
        let dir = tempfile::tempdir().expect("a directory");
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        let len = 64 * 1024 * 1024;
        let mut hers = MappedRegion::create(&from, len).expect("her file");
        hers.as_mut_slice()[..3 * 4096].fill(5);
        hers.flush().expect("flushed");
        drop(hers);
        crate::durable::fault_injection::with_copy_room(4096 + 17, || {
            let stopped = MappedRegion::copy_written(&from, &to, len).expect_err("the drive filled");
            assert_eq!(stopped.kind(), io::ErrorKind::StorageFull);
        });
        assert!(!to.exists(), "what the copy made is gone");
        // read through a mapping, never into memory: this binary's tests run together, and 64 MiB allocated here
        // moves the footprint `process_usage`'s test measures across its own allocation
        let hers = MappedRegion::open_exact(&from, len).expect("her file, mapped");
        assert!(hers.as_slice()[..3 * 4096].iter().all(|byte| *byte == 5), "and her file is as it was");
        drop(hers);
        assert!(MappedRegion::copy_written(&from, &to, len).is_ok(), "with room again the same copy is whole");
    }

}
