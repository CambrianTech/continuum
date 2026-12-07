//! The six calls on Unix: `mincore` for which pages are in memory, `set_len` to extend (a hole: Unix file systems extend sparsely), `mmap` shared, `msync` synchronously, `msync(MS_INVALIDATE)` and `madvise(MADV_DONTNEED)` to drop
//! clean pages (a shared file mapping reads them back from the file on the next touch), and
//! `madvise(MADV_WILLNEED)` to read ahead.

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

pub(super) fn release(base: NonNull<u8>, len: usize) -> io::Result<()> {
    // MADV_DONTNEED alone leaves a shared file mapping's pages in memory on macOS, only unreferenced
    // (mincore on the M5, 2026-12-07: 512 of 512 written pages still in core after it); MS_INVALIDATE
    // after the write-back drops them, so the next touch reads from the drive.
    // SAFETY: as above; the pages were just written back, so dropping them loses nothing.
    check(unsafe { libc::msync(base.as_ptr().cast(), len, libc::MS_INVALIDATE) })?;
    // SAFETY: as above.
    check(unsafe { libc::madvise(base.as_ptr().cast(), len, libc::MADV_DONTNEED) })
}

pub(super) fn prefetch(base: NonNull<u8>, len: usize) -> io::Result<()> {
    // SAFETY: as above; advice only.
    check(unsafe { libc::madvise(base.as_ptr().cast(), len, libc::MADV_WILLNEED) })
}

pub(super) fn resident(base: NonNull<u8>, len: usize) -> io::Result<usize> {
    let page = crate::page::size()?;
    let mut core = vec![0u8; len.div_ceil(page)];
    // SAFETY: `base..base+len` is a live mapping owned by the caller; `core` holds one byte per page of it.
    check(unsafe { libc::mincore(base.as_ptr().cast(), len, core.as_mut_ptr().cast()) })?;
    Ok(core.iter().filter(|&&state| state & 1 != 0).count() * page)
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
