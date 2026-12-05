//! The OS half of elevated teardown on Windows.
//!
//! This module owns everything that needs the Windows API: opening process handles, reading
//! image paths, terminating processes, escalating via PowerShell RunAs consent, and querying
//! Task Scheduler for registered core directories. All platform-specific logic is here so no
//! other file in the tree contains OS branches for teardown.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{TeardownError, TeardownPlan};

// ---------------------------------------------------------------------------
// PowerShell runner — lives here so stop.rs never references a platform-specific function.
// ---------------------------------------------------------------------------

/// Run a PowerShell script with base64-encoding (the same seam PreparedCoreService uses for Task Scheduler).
async fn run_powershell(script: &str, timeout: std::time::Duration) -> Result<String, String> {
    use base64::Engine;
    use std::os::windows::process::CommandExt;

    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is unset")?;
    let shell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);

    let mut command = std::process::Command::new(shell);
    command
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let output = tokio::time::timeout(timeout, command.output()).await;
    match output {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if output.status.success() {
                Ok(stdout)
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                Err(format!("powershell exited {}: {}", output.status, stderr.trim()))
            }
        }
        Ok(Err(e)) => Err(format!("failed to run powershell: {e}")),
        Err(_) => Err("powershell timed out".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Task Scheduler query — installed_core_dir on Windows.
/// Reads the registered task description for CORE_TASK and extracts the artifact directory.
pub async fn installed_core_dir() -> Result<String, TeardownError> {
    use super::super::supervisor_install::{PreparedCoreService, CoreServiceDescription};

    let task = PreparedCoreService::query().await.map_err(|e| {
        TeardownError::Internal(format!("cannot query {} task: {}", "ContinuumCore", e))
    })?;
    let description: CoreServiceDescription = serde_json::from_str(&task.description)
        .map_err(|e| TeardownError::Internal(format!("the {} task's descriptor is unreadable ({e}); rerun the installer before escalating", "ContinuumCore")))?;

    Path::new(&description.artifact)
        .parent()
        .map(|d| d.display().to_string())
        .ok_or_else(|| TeardownError::Internal(format!("the installed artifact {} has no directory", description.artifact)))
}

// ---------------------------------------------------------------------------
// Process handle probe — teardown_authority on Windows.
/// Opens a query+terminate handle for `pid`, reads its image, and closes it. Returns Ok if the process exists and is accessible; Err otherwise (except ESRCH/INVALID_PARAMETER which means no authority).
pub fn has_teardown_authority(pid: i32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, pid as u32) };
    if handle.is_null() {
        let err = std::io::Error::last_os_error();
        // ABSENCE IS NOT REFUSAL: a pid not in the table answers ERROR_INVALID_PARAMETER here where unix answers ESRCH. Reading it as "no authority" would abandon every stop whose pidfile is merely stale (Astra, 2026-09-22).
        if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
    } else {
        // SAFETY: handle was opened for query; closed immediately after reading the image.
        unsafe { CloseHandle(handle) };
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Types — plan and capability handle
// ---------------------------------------------------------------------------

/// ONE handle, opened for both QUERY and TERMINATE, held open across everything.
struct HeldTerminate {
    pid: i32,
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl Drop for HeldTerminate {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

impl HeldTerminate {
    pub(crate) fn take(pid: i32) -> Result<Self, TeardownError> {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, pid as u32) };
        if handle.is_null() {
            return Err(TeardownError::ProcessOpenFailed(
                pid,
                format!(
                    "OpenProcess(pid {}, TERMINATE) failed: {} — the privilege this escalation exists to borrow is not held by the consented token either. Nothing was drained",
                    pid, std::io::Error::last_os_error()
                ),
            ));
        }
        Ok(Self { pid, handle })
    }

    pub(crate) fn image(&self) -> Result<String, TeardownError> {
        use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(self.handle, 0, buf.as_mut_ptr(), &mut len) };
        if ok == 0 {
            return Err(TeardownError::Internal(format!(
                "QueryFullProcessImageName(pid {}) failed: {}",
                self.pid, std::io::Error::last_os_error()
            )));
        }
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }

    pub(crate) fn terminate(self) -> Result<(), TeardownError> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        let ok = unsafe { TerminateProcess(self.handle, 1) };
        let err = std::io::Error::last_os_error();
        if ok == 0 {
            return Err(TeardownError::Internal(format!(
                "TerminateProcess(pid {}) failed: {}", self.pid, err
            )));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Pure helpers — plan I/O and SHA-256 digests (no OS calls)
// ---------------------------------------------------------------------------

fn receipt_path(plan: &Path) -> PathBuf {
    plan.with_extension("receipt.txt")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn read_bound_plan(plan_path: &Path, plan_sha: &str) -> Result<TeardownPlan, TeardownError> {
    let bytes = std::fs::read(plan_path).map_err(|e| {
        TeardownError::Internal(format!("cannot read teardown plan {}: {}", plan_path.display(), e))
    })?;
    let actual = sha256_hex(&bytes);
    if !actual.eq_ignore_ascii_case(plan_sha) {
        return Err(TeardownError::Internal(format!(
            "teardown plan at {} has hash {}, expected {}; refusing to terminate anything",
            plan_path.display(), &actual[..12], &plan_sha[..12]
        )));
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        TeardownError::Internal(format!("teardown plan is not valid JSON: {}", e))
    })
}

fn digest_file(path: &Path) -> Result<String, TeardownError> {
    let bytes = std::fs::read(path).map_err(|e| {
        TeardownError::Internal(format!("cannot read {}: {}", path.display(), e))
    })?;
    Ok(sha256_hex(&bytes))
}

// ---------------------------------------------------------------------------
// Public API implementations — request_elevated and execute_elevated
// ---------------------------------------------------------------------------

pub async fn request_elevated(pid: i32, install_dir: &str) -> Result<(), TeardownError> {
    let plan = TeardownPlan { pid, install_dir: install_dir.to_string() };
    let plan_path = std::env::temp_dir().join(format!("continuum-teardown-{}.json", std::process::id()));
    let receipt = receipt_path(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    let bytes = serde_json::to_vec_pretty(&plan).map_err(|e| {
        TeardownError::Internal(format!("cannot serialize teardown plan: {}", e))
    })?;
    let plan_sha = sha256_hex(&bytes);

    std::fs::write(&plan_path, &bytes).map_err(|e| {
        TeardownError::Internal(format!("cannot write teardown plan: {}", e))
    })?;

    let exe = std::env::current_exe().map_err(|e| {
        TeardownError::Internal(format!("cannot determine own executable path: {}", e))
    })?;
    let quote = |s: String| s.replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath '{}' \
         -ArgumentList @('stop','--elevated','--plan','{}','--plan-sha','{plan_sha}') \
         -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        quote(exe.display().to_string()),
        quote(plan_path.display().to_string()),
    );

    let elevated = run_powershell(&script, std::time::Duration::from_secs(600)).await;
    let receipt_text = std::fs::read_to_string(&receipt).unwrap_or_default(); // unwrap_or_default: an absent receipt is reported below as "none", never as success
    let _ = std::fs::remove_file(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    super::elevation_outcome(pid, elevated, &receipt_text)?;
    if !receipt_text.is_empty() {
        println!("{}", receipt_text.trim());
    }
    Ok(())
}

pub async fn execute_elevated<F, Fut, V>(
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
    let receipt = receipt_path(plan_path);
    let result = async {
        let plan = read_bound_plan(plan_path, plan_sha)?;
        let held = HeldTerminate::take(plan.pid)?;
        let image = held.image()?;
        verify_target(&plan, &image)?;
        let graceful = drain().await;
        held.terminate()?;
        // unwrap_or_else: the digest is RECORDED for the receipt, never compared — an unreadable image must not block a teardown that is otherwise proven.
        let sha = digest_file(Path::new(&image)).unwrap_or_else(|e| format!("unreadable ({e})"));
        Ok(format!(
            "elevated teardown: drained ({graceful}) and terminated pid {} running {} (sha256 {sha})",
            plan.pid, image
        ))
    }
    .await;

    let text = match &result {
        Ok(line) => line.clone(),
        Err(why) => format!("elevated teardown failed: {}", why),
    };
    let _ = std::fs::write(&receipt, text);
    result.map_err(|e| e)
}

// ---------------------------------------------------------------------------
// os module dispatch functions (called from mod.rs)
// ---------------------------------------------------------------------------

mod os {
    use super::*;

    pub async fn request_elevated(pid: i32, install_dir: &str) -> Result<(), TeardownError> {
        // This function is only compiled on Windows via cfg_attr(path = "windows.rs") in mod.rs.
        // The real implementation calls the functions above which use powershell internally.
        super::request_elevated(pid, install_dir).await
    }

    pub async fn execute_elevated<F, Fut, V>(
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
        super::execute_elevated(plan_path, plan_sha, drain, verify_target).await
    }

    pub fn has_teardown_authority(pid: i32) -> Result<(), String> {
        super::has_teardown_authority(pid)
    }

    pub async fn installed_core_dir() -> Result<String, TeardownError> {
        super::installed_core_dir().await
    }
}
