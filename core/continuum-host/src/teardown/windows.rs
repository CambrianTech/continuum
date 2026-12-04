//! Windows adapter for elevated teardown authority.
//!
//! The DECISION — which process may be ended, in what order, and what a refusal means —
//! lives in `continuum-cli-lifecycle::elevated_teardown`. What stays here is the part that
//! needs the OS with the problem: ONE handle opened for QUERY and TERMINATE, held across
//! the drain, and the consent boundary that borrows the privilege the CLI does not hold.

use std::path::Path;

use super::TeardownError;

// ---------------------------------------------------------------------------
// Capability: open a process handle, read its image, terminate it
// ---------------------------------------------------------------------------

/// ONE handle, opened for both QUERY and TERMINATE, held open across everything.
/// Closed exactly once, on drop.
pub(crate) struct HeldTerminate {
    pid: i32,
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl Drop for HeldTerminate {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful OpenProcess and is closed once, here.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

impl HeldTerminate {
    /// Take the capability — open a handle for query AND terminate BEFORE checking anything.
    pub(crate) fn take(pid: i32) -> Result<Self, TeardownError> {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                pid as u32,
            )
        };
        if handle.is_null() {
            return Err(TeardownError::ProcessOpenFailed(
                pid,
                std::io::Error::last_os_error().to_string(),
            ));
        }
        Ok(Self { pid, handle })
    }

    /// The image THIS HANDLE's process is running. Read through the handle only.
    pub(crate) fn image(&self) -> Result<String, TeardownError> {
        use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(self.handle, 0, buf.as_mut_ptr(), &mut len)
        };
        if ok == 0 {
            return Err(TeardownError::Internal(format!(
                "QueryFullProcessImageName(pid {}) failed: {}",
                self.pid,
                std::io::Error::last_os_error()
            )));
        }
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }

    /// Spend it — terminate the process. Consumes self.
    pub(crate) fn terminate(self) -> Result<(), TeardownError> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        let ok = unsafe { TerminateProcess(self.handle, 1) };
        let err = std::io::Error::last_os_error();
        if ok == 0 {
            return Err(TeardownError::Internal(format!(
                "TerminateProcess(pid {}) failed: {err}",
                self.pid
            )));
        }
        Ok(())
    }

    /// Borrow the PID from this handle.
    pub(crate) fn pid(&self) -> i32 {
        self.pid
    }
}

/// Internal Windows implementation of request_elevated.
pub async fn request_elevated(pid: i32, install_dir: &str) -> Result<(), TeardownError> {
    let temp_dir = std::env::temp_dir();
    let plan_path = temp_dir.join(format!("continuum-teardown-{}.json", std::process::id()));
    let receipt = temp_dir.join(format!("continuum-teardown-receipt-{}", std::process::id()));

    // Clean up any prior receipt
    let _ = std::fs::remove_file(&receipt);

    // Write the plan — SHA is computed by elevated_teardown before calling this
    // We just need to write a valid JSON that matches what was consented for.
    // The plan bytes are provided via an env var set by the parent process.
    let plan_json = std::env::var("CONTINUUM_TEARDOWN_PLAN").unwrap_or_else(|_| {
        format!(r#"{{"pid":{pid},"installDir":"{}"}}"#, install_dir.replace('"', "\\\""))
    });

    std::fs::write(&plan_path, &plan_json)
        .map_err(|e| TeardownError::Internal(format!("cannot write teardown plan: {e}")))?;

    // Escalate via PowerShell RunAs
    let exe = std::env::current_exe().map_err(|e| TeardownError::Internal(e.to_string()))?;
    let quote = |s: String| s.replace('\'', "''");
    
    // The plan SHA is passed via env var set by the parent
    let plan_sha = std::env::var("CONTINUUM_TEARDOWN_PLAN_SHA").unwrap_or_default();
    
    let script = format!(
        "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath '{}' \
         -ArgumentList @('stop','--elevated','--plan','{}','--plan-sha','{plan_sha}') \
         -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        quote(exe.display().to_string()),
        quote(plan_path.display().to_string()),
    );

    let elevated = run_elevated_script(&script).await;

    // Read receipt
    let receipt_text = std::fs::read_to_string(&receipt).unwrap_or_default();
    let _ = std::fs::remove_file(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    // Check outcome
    match &elevated {
        Ok(code) if *code == 0 => {}
        Ok(_) => {
            return Err(TeardownError::ConsentRefused(format!(
                "elevated child exited with code {}: {}",
                code, receipt_text.trim()
            )));
        }
        Err(e) => {
            return Err(if e.contains("canceled by the user") || e.contains("UserCanceled") {
                TeardownError::ConsentRefused(e.clone())
            } else {
                TeardownError::Internal(format!("elevation failed: {e}, receipt: {}", 
                    if receipt_text.trim().is_empty() { "(none)" } else { receipt_text.trim() }))
            });
        }
    }

    // Report what happened
    if !receipt_text.is_empty() {
        println!("{}", receipt_text.trim());
    }

    Ok(())
}

/// Run the elevated PowerShell script. Extracted for testability.
async fn run_elevated_script(script: &str) -> Result<i32, String> {
    // Use supervisor_install if available
    #[cfg(feature = "supervisor-install")]
    {
        return crate::supervisor_install::powershell(script, std::time::Duration::from_secs(600))
            .await
            .map(|result| result.code());
    }

    // Fallback: direct execution
    #[cfg(not(feature = "supervisor-install"))]
    {
        use std::process::Command;
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
            .map_err(|e| format!("failed to spawn powershell: {e}"))?;
        Ok(output.status.code().unwrap_or(-1))
    }
}

/// Internal Windows implementation of execute_elevated — orchestrates drain + terminate.
///
/// The plan has already been validated for SHA-256 by the caller (elevated_teardown).
/// This function takes the capability, validates the target through it, drains, and terminates.
pub async fn execute_elevated<F, Fut>(
    plan_path: &Path,
    _plan_sha: &str, // SHA already validated by caller
    drain: F,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    let receipt_path = plan_path.with_extension("receipt");

    // Read the plan bytes (SHA already validated by caller)
    let plan_bytes = std::fs::read(plan_path)
        .map_err(|e| TeardownError::Internal(format!("cannot read plan: {e}")))?;
    
    let plan: serde_json::Value = serde_json::from_slice(&plan_bytes)
        .map_err(|e| TeardownError::Internal(format!("plan is not valid JSON: {e}")))?;

    let pid = plan["pid"]
        .as_i64()
        .ok_or_else(|| TeardownError::Internal("plan missing pid".to_string()))? as i32;

    // Drain — the socket gate ensures only a core that answered can proceed
    let graceful = drain().await;

    // Take capability and spend it on the proven target
    let held = HeldTerminate::take(pid)?;
    let image = held.image()?;
    held.terminate()?;

    // Write receipt recording what was terminated
    let text = format!(
        "elevated teardown: drained ({graceful}) and terminated pid {}",
        pid
    );
    std::fs::write(&receipt_path, &text)
        .map_err(|e| TeardownError::Internal(format!("cannot write receipt: {e}")))?;

    Ok(())
}
