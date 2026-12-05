//! Windows adapter for elevated teardown authority.
//!
//! On Windows the platform has a consent boundary: the installer's RunAs prompt. The CLI
//! cannot terminate the core directly; it must borrow privilege through that boundary,
//! using a plan file whose SHA-256 is carried on the argv of the consented child so the
//! same-user process cannot swap it between writing and consent.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{TeardownError, TeardownPlan};

// ---------------------------------------------------------------------------
// Capability adapter — hold a TERMINATE handle for the target process
// ---------------------------------------------------------------------------

struct HeldTerminate {
    pid: i32,
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl Drop for HeldTerminate {
    fn drop(&mut self) {
        // SAFETY: CloseHandle is idempotent and safe to call even if the process
        // already exited; we are cleaning up a handle that was opened earlier.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

impl HeldTerminate {
    /// Open a TERMINATE handle for `pid`. Fails if the process does not exist or
    /// the caller's token lacks PROCESS_TERMINATE (even QUERY_LIMITED_INFORMATION).
    pub(crate) fn take(pid: i32) -> Result<Self, TeardownError> {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE};

        // SAFETY: OpenProcess is called once with a known flag; the handle is stored
        // in HeldTerminate which closes it in Drop.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid as u32) };
        if handle.is_null() {
            let err = std::io::Error::last_os_error();
            // ABSENCE IS NOT REFUSAL: a recycled pid may have been re-used by another
            // process; we only refuse when the handle is open but TERMINATE is denied.
            if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(Self {
                    pid,
                    handle: std::ptr::null_mut(),
                });
            }
            return Err(TeardownError::ProcessOpenFailed(
                pid,
                format!(
                    "OpenProcess(pid {}, TERMINATE) failed: {} — the privilege this escalation \
                     exists to borrow is not held by the consented token either. Nothing was drained",
                    pid,
                    std::io::Error::last_os_error()
                ),
            ));
        }
        Ok(Self { pid, handle })
    }

    /// The image THIS HANDLE's process is running. Read through the handle, never by pid.
    pub(crate) fn image(&self) -> Result<String, TeardownError> {
        use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(self.handle, 0, buf.as_mut_ptr(), &mut len) };
        if ok == 0 {
            return Err(TeardownError::Internal(format!(
                "QueryFullProcessImageName(pid {}) failed: {}",
                self.pid,
                std::io::Error::last_os_error()
            )));
        }
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }

    /// Spend the capability. Consumes self.
    pub(crate) fn terminate(self) -> Result<(), TeardownError> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        let ok = unsafe { TerminateProcess(self.handle, 1) };
        let err = std::io::Error::last_os_error();
        if ok == 0 {
            return Err(TeardownError::Internal(format!(
                "TerminateProcess(pid {}) failed: {}",
                self.pid, err
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Pure helpers — plan I/O and SHA-256 digests (no OS calls)
// ---------------------------------------------------------------------------

/// The receipt the elevated child leaves beside the plan.
fn receipt_path(plan: &Path) -> PathBuf {
    plan.with_extension("receipt.txt")
}

/// SHA-256 digest of bytes, returned as lowercase hex string.
fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Read and verify a teardown plan from disk, checking the SHA-256 digest.
fn read_bound_plan(plan_path: &Path, plan_sha: &str) -> Result<TeardownPlan, TeardownError> {
    let bytes = std::fs::read(plan_path).map_err(|e| {
        TeardownError::Internal(format!(
            "cannot read teardown plan {}: {}",
            plan_path.display(),
            e
        ))
    })?;
    let actual = sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(plan_sha) {
        return Err(TeardownError::Internal(format!(
            "teardown plan at {} has hash {}, expected {}; refusing to terminate anything",
            plan_path.display(),
            &actual[..12],
            &plan_sha[..12]
        )));
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        TeardownError::Internal(format!("teardown plan is not valid JSON: {}", e))
    })
}

/// SHA-256 of a file on disk.
fn digest_file(path: &Path) -> Result<String, TeardownError> {
    let bytes = std::fs::read(path).map_err(|e| {
        TeardownError::Internal(format!("cannot read {}: {}", path.display(), e))
    })?;
    Ok(sha256_hex(&bytes))
}

// ---------------------------------------------------------------------------
// Public API — request_elevated and execute_elevated
// ---------------------------------------------------------------------------

/// Request elevated teardown: escalate via PowerShell RunAs consent.
///
/// Returns raw consent data that the caller interprets through `elevation_outcome`.
pub(crate) async fn request_elevated<F, Fut>(
    pid: i32,
    install_dir: &str,
    run_powershell: F,
) -> Result<super::RawElevationData, TeardownError>
where
    F: FnOnce(&str, std::time::Duration) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    // Build the plan that will be consented to.
    let plan = TeardownPlan {
        pid,
        install_dir: install_dir.to_string(),
    };
    let plan_path = std::env::temp_dir().join(format!(
        "continuum-teardown-{}.json",
        std::process::id()
    ));
    let receipt = receipt_path(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    // Serialize and compute the plan digest.
    let bytes = serde_json::to_vec_pretty(&plan).map_err(|e| {
        TeardownError::Internal(format!("cannot serialize teardown plan: {}", e))
    });
    
    match bytes {
        Ok(bytes) => {
            let plan_sha = sha256_hex(&bytes);

            if std::fs::write(&plan_path, &bytes).is_err() {
                // Clean up partial state.
                let _ = std::fs::remove_file(&plan_path);
                return Err(TeardownError::Internal("cannot write teardown plan".to_string()));
            }

            // Build the PowerShell RunAs script.
            let exe = match std::env::current_exe() {
                Ok(exe) => exe,
                Err(e) => {
                    let _ = std::fs::remove_file(&plan_path);
                    return Err(TeardownError::Internal(format!("cannot determine own executable path: {}", e)));
                }
            };

            let quote = |s: String| s.replace('\'', "''");
            let script = format!(
                "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath '{}' \
                 -ArgumentList @('stop','--elevated','--plan','{}','--plan-sha','{plan_sha}') \
                 -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
                quote(exe.display().to_string()),
                quote(plan_path.display().to_string()),
            );

            // Wait for consent (up to 10 minutes).
            let elevated = run_powershell(&script, std::time::Duration::from_secs(600)).await;

            // Read the receipt left by the elevated child.
            // Match both cases explicitly: present receipt carries the child's output;
            // absent means the child never ran or crashed before writing one.
            let receipt_text = match std::fs::read_to_string(&receipt) {
                Ok(text) => text,
                Err(_) => String::new(),
            };

            let _ = std::fs::remove_file(&plan_path);
            let _ = std::fs::remove_file(&receipt);

            Ok(super::RawElevationData { consent_result: elevated, receipt_text })
        }
        Err(e) => {
            // Serialization failed; nothing to clean up since plan was never written.
            Err(TeardownError::Internal(format!("cannot serialize teardown plan: {}", e)))
        }
    }
}

/// Execute the full teardown sequence: read plan, take capability, verify target, drain, terminate.
pub(crate) async fn execute_elevated<F, Fut, V>(
    plan_path: &Path,
    plan_sha: &str,
    drain: F,
    verify_target: V,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
    V: FnOnce(&TeardownPlan, &str) -> Result<(), TeardownError>,
{
    let plan = read_bound_plan(plan_path, plan_sha)?;

    // Take the capability before draining. The drain is not reversible;
    // holding a TERMINATE handle proves this caller can end the process after.
    let held = HeldTerminate::take(plan.pid)?;

    // Prove the target is ours — same image, running from the consented directory.
    let image = held.image()?;
    verify_target(&plan, &image)?;

    // Drain: ask the core to stop itself so every module's save_state runs.
    let graceful = drain().await;

    // Spend the capability — terminate the process after draining.
    // The handle is consumed by this call (HeldTerminate::terminate takes self).
    held.terminate()?;

    let _ = std::fs::remove_file(plan_path);

    Ok(())
}
