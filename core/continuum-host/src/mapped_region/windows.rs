//! The six calls on Windows: `QueryWorkingSetEx` for which pages are in the working set, `FSCTL_SET_SPARSE` then `SetEndOfFile` to extend (NTFS allocates an
//! extension on the drive unless the file is sparse first; Codex measured 64 MiB allocated for an untouched
//! 64 MiB region, 2026-12-07), a file mapping object and a writable view (`CreateFileMappingW`,
//! `MapViewOfFile`), `FlushViewOfFile` then `FlushFileBuffers` to write back, `VirtualUnlock` on the
//! unlocked view to drop its pages from the working set (documented: on pages that are not locked it
//! removes them from the working set, and fails with ERROR_NOT_LOCKED, which is the expected answer),
//! and `PrefetchVirtualMemory` to read ahead, over the file's allocated ranges (`FSCTL_QUERY_ALLOCATED_RANGES`).

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::ptr::NonNull;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, ERROR_NOT_LOCKED, HANDLE};
use windows_sys::Win32::Storage::FileSystem::FlushFileBuffers;
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FlushViewOfFile, MapViewOfFile, PrefetchVirtualMemory, UnmapViewOfFile, VirtualUnlock, FILE_MAP_READ, FILE_MAP_WRITE,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE, WIN32_MEMORY_RANGE_ENTRY,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES, FSCTL_SET_SPARSE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The file mapping object, closed after the view is unmapped.
pub(super) struct Map(HANDLE);

pub(super) fn extend(file: &File, len: u64) -> io::Result<()> {
    let mut returned = 0u32;
    // SAFETY: an open file handle; FSCTL_SET_SPARSE with no input buffer marks the file sparse.
    let marked = unsafe {
        DeviceIoControl(file.as_raw_handle() as HANDLE, FSCTL_SET_SPARSE, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut returned, std::ptr::null_mut())
    };
    if marked == 0 {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(error.kind(), format!("this volume cannot hold a sparse file, so an untouched region would cost its whole length on the drive: {error}")));
    }
    file.set_len(len)
}

pub(super) fn map(file: &File, len: usize) -> io::Result<(Map, NonNull<u8>)> {
    let size = len as u64;
    // SAFETY: a mapping object over an open file handle, sized to `len`.
    let object = unsafe { CreateFileMappingW(file.as_raw_handle() as HANDLE, std::ptr::null(), PAGE_READWRITE, (size >> 32) as u32, size as u32, std::ptr::null()) };
    if object.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a view of the whole mapping object just made.
    let view = unsafe { MapViewOfFile(object, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, len) };
    match NonNull::new(view.Value.cast::<u8>()) {
        Some(base) => Ok((Map(object), base)),
        None => {
            let err = io::Error::last_os_error();
            // SAFETY: the object is ours and has no view.
            unsafe { CloseHandle(object) };
            Err(err)
        }
    }
}

pub(super) fn flush(_map: &Map, file: &File, base: NonNull<u8>, len: usize) -> io::Result<()> {
    // SAFETY: `base..base+len` is a live view owned by the caller.
    if unsafe { FlushViewOfFile(base.as_ptr().cast(), len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an open file handle.
    if unsafe { FlushFileBuffers(file.as_raw_handle() as HANDLE) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn release(_file: &File, base: NonNull<u8>, len: usize) -> io::Result<()> {
    // SAFETY: as above; the pages were just written back, so dropping them loses nothing.
    if unsafe { VirtualUnlock(base.as_ptr().cast(), len) } == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(ERROR_NOT_LOCKED as i32) {
            return Err(err);
        }
    }
    Ok(())
}

/// The file's allocated byte ranges below `len` (`FSCTL_QUERY_ALLOCATED_RANGES`, a sparse file's written extents),
/// asked again from the last range's end while the answer filled its buffer.
pub(super) fn written(file: &File, len: usize) -> io::Result<Vec<std::ops::Range<usize>>> {
    let end = i64::try_from(len).map_err(|_| io::Error::other("a region past i64"))?;
    let mut ranges = Vec::new();
    let mut from = 0i64;
    let mut out = [FILE_ALLOCATED_RANGE_BUFFER { FileOffset: 0, Length: 0 }; 64];
    while from < end {
        let ask = FILE_ALLOCATED_RANGE_BUFFER { FileOffset: from, Length: end - from };
        let mut returned = 0u32;
        // SAFETY: an open file handle; one input range and an output array of `out.len()` entries.
        let answered = unsafe {
            DeviceIoControl(file.as_raw_handle() as HANDLE, FSCTL_QUERY_ALLOCATED_RANGES, std::ptr::from_ref(&ask).cast(), std::mem::size_of_val(&ask) as u32,
                out.as_mut_ptr().cast(), std::mem::size_of_val(&out) as u32, &mut returned, std::ptr::null_mut())
        };
        let more = answered == 0 && io::Error::last_os_error().raw_os_error() == Some(ERROR_MORE_DATA as i32);
        if answered == 0 && !more {
            return Err(io::Error::last_os_error());
        }
        let count = returned as usize / std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
        for range in &out[..count] {
            let stop = (range.FileOffset + range.Length).min(end);
            ranges.push(range.FileOffset as usize..stop as usize);
            from = stop;
        }
        if !more || count == 0 {
            break;
        }
    }
    Ok(ranges)
}

pub(super) fn prefetch(base: NonNull<u8>, len: usize) -> io::Result<()> {
    let range = WIN32_MEMORY_RANGE_ENTRY { VirtualAddress: base.as_ptr().cast(), NumberOfBytes: len };
    // SAFETY: one range of a live view of this process.
    if unsafe { PrefetchVirtualMemory(GetCurrentProcess(), 1, &range, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Whether each `page`-sized page of the view is in the working set (`QueryWorkingSetEx`).
pub(super) fn in_memory(base: NonNull<u8>, len: usize, page: usize) -> io::Result<Vec<bool>> {
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_BLOCK, PSAPI_WORKING_SET_EX_INFORMATION};
    // Asked a batch of pages at a time, so a 9 GB file costs one buffer of BATCH entries, not one per page.
    const BATCH: usize = 64 * 1024;
    let pages = len.div_ceil(page);
    let blank = PSAPI_WORKING_SET_EX_INFORMATION { VirtualAddress: std::ptr::null_mut(), VirtualAttributes: PSAPI_WORKING_SET_EX_BLOCK { Flags: 0 } };
    let mut batch = vec![blank; BATCH.min(pages)];
    let mut resident = Vec::with_capacity(pages);
    for first in (0..pages).step_by(BATCH) {
        let count = BATCH.min(pages - first);
        for (i, entry) in batch[..count].iter_mut().enumerate() {
            *entry = PSAPI_WORKING_SET_EX_INFORMATION { VirtualAddress: base.as_ptr().wrapping_add((first + i) * page).cast(), ..blank };
        }
        let bytes = u32::try_from(count * std::mem::size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()).map_err(|_| io::Error::other("a batch wider than u32"))?;
        // SAFETY: `batch[..count]` is initialised with addresses inside this process's live view.
        if unsafe { K32QueryWorkingSetEx(GetCurrentProcess(), batch.as_mut_ptr().cast(), bytes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Flags is the whole union as one word; bit 0 is Valid, the page is in the working set.
        resident.extend(batch[..count].iter().map(|entry| unsafe { entry.VirtualAttributes.Flags } & 1 != 0));
    }
    Ok(resident)
}

pub(super) fn unmap(map: &Map, base: NonNull<u8>, _len: usize) {
    // SAFETY: the view and the object are owned by the region being dropped; nothing reads them after.
    unsafe {
        UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: base.as_ptr().cast() });
        CloseHandle(map.0);
    }
}

/// The bytes NTFS has allocated to `file` (`FILE_STANDARD_INFO.AllocationSize`), for the contract's test.
#[cfg(test)]
pub(super) fn allocated(file: &File) -> io::Result<u64> {
    use windows_sys::Win32::Storage::FileSystem::{FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO};
    // SAFETY: FILE_STANDARD_INFO is plain data; zero is a valid value for each field.
    let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<FILE_STANDARD_INFO>() as u32;
    // SAFETY: an open handle and a buffer of exactly `size` bytes.
    if unsafe { GetFileInformationByHandleEx(file.as_raw_handle() as HANDLE, FileStandardInfo, std::ptr::from_mut(&mut info).cast(), size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    u64::try_from(info.AllocationSize).map_err(|_| io::Error::other("a negative allocation size"))
}
