//! Windows implementation of teardown authority probe and installed core directory discovery.
//!
//! Uses OpenProcess(PROCESS_TERMINATE) to check if we can terminate the process — this is
//! what the installer's consent boundary borrows privilege for on Windows.

use std::path::Path;

/// Can this caller terminate `pid`? Probed BEFORE any drain. Reports only what the OS answered.
pub(super) fn teardown_authority(pid: i32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE};
    // SAFETY: OpenProcess is a read-only capability query here; the handle is closed
    // immediately and nothing is terminated by this call.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid as u32) };
    if handle.is_null() {
        let err = std::io::Error::last_os_error();
        // ABSENCE IS NOT REFUSAL, and Windows spells absence differently from unix: a
        // pid that is not in the table answers ERROR_INVALID_PARAMETER here where unix
        // answers ESRCH. Reading it as "no authority" would abandon every stop whose
        // pidfile is merely stale — which is most of them (Astra, 2026-09-22).
        if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
        return Err(format!("OpenProcess(pid {pid}, PROCESS_TERMINATE) failed: {err}"));
    }
    // SAFETY: handle came from a successful OpenProcess above and is closed once.
    unsafe { CloseHandle(handle) };
    Ok(())
}

/// The directory the supervisor was told to run the core out of — the parent of the
/// `artifact` field in the `ContinuumCore` descriptor.
pub(super) async fn installed_core_dir() -> Result<String, String> {
    use super::PreparedCoreService;
    use super::supervisor_install;

    let task = PreparedCoreService::query().await?;
    let description: CoreServiceDescription = serde_json::from_str(&task.description)
        .map_err(|e| format!("the {} task's descriptor is unreadable ({e}); rerun the installer before escalating", supervisor_install::CORE_TASK))?;
    Path::new(&description.artifact)
        .parent()
        .map(|d| d.display().to_string())
        .ok_or_else(|| format!("the installed artifact {} has no directory", description.artifact))
}
