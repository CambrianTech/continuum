//! The six calls on Unix: `mincore` for which pages are in memory, `set_len` to extend (a hole: Unix file systems extend sparsely), `mmap` shared, `msync` synchronously, `msync(MS_INVALIDATE)` and `madvise(MADV_DONTNEED)` (and on Linux
//! `posix_fadvise(DONTNEED)`, its page cache) to drop clean pages (a shared file mapping reads them back from the file on the next touch), and
//! `madvise(MADV_WILLNEED)` to read ahead, over the file's allocated ranges (`lseek` `SEEK_DATA`/`SEEK_HOLE`).

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::ptr::NonNull;

/// Nothing beyond the address is needed to unmap on Unix.
pub(super) struct Map;

pub(super) fn extend(file: &File, len: u64) -> io::Result<()> {
    file.set_len(len)
}

pub(super) fn map(file: &File, len: usize) -> io::Result<(Map, NonNull<u8>)> {
    // SAFETY: a fresh shared mapping of an open file descriptor; the kernel chooses the address.
    let at = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
    if at == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    NonNull::new(at.cast::<u8>()).map(|base| (Map, base)).ok_or_else(|| io::Error::other("mmap returned a null address"))
}

pub(super) fn flush(_map: &Map, _file: &File, base: NonNull<u8>, len: usize) -> io::Result<()> {
    // SAFETY: `base..base+len` is a live mapping owned by the caller.
    check(unsafe { libc::msync(base.as_ptr().cast(), len, libc::MS_SYNC) })
}

pub(super) fn release(file: &File, base: NonNull<u8>, len: usize) -> io::Result<()> {
    // MADV_DONTNEED alone leaves a shared file mapping's pages in memory on macOS, only unreferenced
    // (mincore on the M5, 2026-12-07: 512 of 512 written pages still in core after it); MS_INVALIDATE
    // after the write-back drops them, so the next touch reads from the drive.
    // SAFETY: as above; the pages were just written back, so dropping them loses nothing.
    check(unsafe { libc::msync(base.as_ptr().cast(), len, libc::MS_INVALIDATE) })?;
    // SAFETY: as above.
    check(unsafe { libc::madvise(base.as_ptr().cast(), len, libc::MADV_DONTNEED) })?;
    drop_cached(file, len)
}

/// Linux keeps a file's clean pages in its page cache after the mapping lets them go (MS_INVALIDATE does not drop
/// them there), and mincore counts them: CI read the demoted region still resident (Codex, 2026-12-08, job
/// 147158148848). Advising the file's range as not needed drops the clean, written-back pages.
#[cfg(target_os = "linux")]
fn drop_cached(file: &File, len: usize) -> io::Result<()> {
    let len = libc::off_t::try_from(len).map_err(|_| io::Error::other("a region past off_t"))?;
    // SAFETY: an open descriptor; advice only. posix_fadvise returns the error number rather than setting errno.
    match unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, len, libc::POSIX_FADV_DONTNEED) } {
        0 => Ok(()),
        errno => Err(io::Error::from_raw_os_error(errno)),
    }
}

/// Elsewhere on Unix MS_INVALIDATE above already dropped them (macOS, measured above).
#[cfg(not(target_os = "linux"))]
fn drop_cached(_file: &File, _len: usize) -> io::Result<()> {
    Ok(())
}

/// The file's allocated byte ranges below `len`, by `lseek` from each hole to the next data and back (APFS, ext4,
/// xfs and btrfs report holes; a file system that does not reports one range, the whole file).
pub(super) fn written(file: &File, len: usize) -> io::Result<Vec<std::ops::Range<usize>>> {
    let fd = file.as_raw_fd();
    let end = libc::off_t::try_from(len).map_err(|_| io::Error::other("a region past off_t"))?;
    let mut ranges = Vec::new();
    let mut at: libc::off_t = 0;
    while at < end {
        // SAFETY: an open descriptor; lseek only reads the file's extent map.
        let data = unsafe { libc::lseek(fd, at, libc::SEEK_DATA) };
        if data < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ENXIO) {
                break; // no data at or past `at`: the rest is a hole
            }
            return Err(error);
        }
        if data >= end {
            break;
        }
        // SAFETY: as above.
        let hole = unsafe { libc::lseek(fd, data, libc::SEEK_HOLE) };
        if hole < 0 {
            return Err(io::Error::last_os_error());
        }
        let stop = hole.min(end);
        ranges.push(data as usize..stop as usize);
        at = stop;
    }
    Ok(ranges)
}

pub(super) fn prefetch(base: NonNull<u8>, len: usize) -> io::Result<()> {
    // SAFETY: as above; advice only.
    check(unsafe { libc::madvise(base.as_ptr().cast(), len, libc::MADV_WILLNEED) })
}

/// Whether each `page`-sized page of the mapping is in memory (`mincore`).
pub(super) fn in_memory(base: NonNull<u8>, len: usize, page: usize) -> io::Result<Vec<bool>> {
    let mut core = vec![0u8; len.div_ceil(page)];
    // SAFETY: `base..base+len` is a live mapping owned by the caller; `core` holds one byte per page of it.
    check(unsafe { libc::mincore(base.as_ptr().cast(), len, core.as_mut_ptr().cast()) })?;
    Ok(core.into_iter().map(|state| state & 1 != 0).collect())
}

pub(super) fn unmap(_map: &Map, base: NonNull<u8>, len: usize) {
    // SAFETY: the mapping is owned by the region being dropped; nothing reads it after.
    unsafe { libc::munmap(base.as_ptr().cast(), len) };
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The bytes the file system has allocated to `file` (its 512-byte blocks), for the contract's test.
#[cfg(test)]
pub(super) fn allocated(file: &File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.blocks() * 512)
}
