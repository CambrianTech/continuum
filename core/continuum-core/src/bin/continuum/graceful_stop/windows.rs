//! Windows implementation of teardown_authority and installed_core_dir probes.
//!
//! On Windows, OpenProcess(PROCESS_TERMINATE) is the standard capability probe; it returns
//! NULL when the caller lacks permission or the process does not exist. ERROR_INVALID_PARAMETER
//! means the pid is not in the table (already gone), which is NOT a refusal — only error 5
//! (ACCESS_DENIED) indicates lack of authority.

use std::path::PathBuf;

/// Can this caller terminate `pid` on Windows? Probed BEFORE any drain. Reports only what the
/// OS answered. ABSENCE IS NOT REFUSAL: a pid that is not in the table answers
/// ERROR_INVALID_PARAMETER here where unix answers ESRCH. Reading it as "no authority" would
/// abandon every stop whose pidfile is merely stale — which is most of them (Astra, 2026-09-22).
pub(super) fn teardown_authority(pid: i32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE};
    // SAFETY: OpenProcess is a read-only capability query here; the handle is closed
    // immediately and nothing is terminated by this call.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid as u32) };
    if handle.is_null() {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
        return Err(format!("OpenProcess(pid {pid}, PROCESS_TERMINATE) failed: {err}"));
    }
    // SAFETY: handle came from a successful OpenProcess above and is closed once.
    unsafe { CloseHandle(handle) };
    Ok(())
}

/// The DIRECTORY the supervisor was told to run the core out of — the parent of the
/// `artifact` field in the `ContinuumCore` descriptor.
///
/// A directory and not the file, because a caller that cannot open the process cannot
/// ask the OS which image it is executing (that is the whole reason it is escalating),
/// and the descriptor's file name is routinely NOT that image: after a staging swap the
/// descriptor names the new slot while the surviving core runs from the renamed
/// predecessor beside it. The child proves the rest through its own handle.
pub(super) async fn installed_core_dir() -> Result<String, String> {
    let task = super::super::core_service::PreparedCoreService::query().await?;
    use super::super::core_service::CoreServiceDescription;
    let description: CoreServiceDescription = serde_json::from_str(&task.description)
        .map_err(|e| format!("the {} task's descriptor is unreadable ({e}); rerun the installer before escalating", super::super::supervisor_install::CORE_TASK))?;
    PathBuf::from(&description.artifact)
        .parent()
        .map(|d| d.display().to_string())
        .ok_or_else(|| format!("the installed artifact {} has no directory", description.artifact))
}
