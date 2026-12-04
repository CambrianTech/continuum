//! The OS half of elevated teardown on Windows.
//!
//! This module owns everything that needs the Windows API: opening process handles, reading
//! image paths, terminating processes, and escalating via PowerShell RunAs consent.
//! Everything in this file uses `TeardownError` typed errors so callers can match on failure modes.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::{TeardownError, TeardownPlan};

// ---------------------------------------------------------------------------
// Types — plan and capability handle
// ---------------------------------------------------------------------------

/// ONE handle, opened for both QUERY and TERMINATE, held open across everything.
/// Closed exactly once, on drop.
///
/// A HANDLE NAMES A PROCESS; A PID NAMES A SLOT. Validating on the SAME handle that does
/// the terminating is what makes the check mean anything — it prevents a pid from being
/// recycled between a capability check and the terminate call.
struct HeldTerminate {
    pid: i32,
    handle: windows_sys::Win32::Foundation::HANDLE,
}

impl Drop for HeldTerminate {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful OpenProcess and is closed once, here.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
    }
}

impl HeldTerminate {
    /// Take the capability BEFORE reading anything about the target. This fails when the
    /// consented token does not hold the privilege — and it fails before anything has been drained.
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
pub(crate) async fn request_elevated(pid: i32, install_dir: &str) -> Result<(), TeardownError> {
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
    })?;
    let plan_sha = sha256_hex(&bytes);

    std::fs::write(&plan_path, &bytes).map_err(|e| {
        TeardownError::Internal(format!("cannot write teardown plan: {}", e))
    })?;

    // Build the PowerShell RunAs script.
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

    // Wait for consent (up to 10 minutes).
    let elevated = crate::supervisor_install
        .map_err(|_| TeardownError::Internal("cannot load supervisor_install module".into()))
        .and_then(|m| {
            m.powershell(&script, std::time::Duration::from_secs(600))
        });

    // Read the receipt left by the elevated child.
    let receipt_text = std::fs::read_to_string(&receipt).unwrap_or_default();
    let _ = std::fs::remove_file(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    // Interpret the outcome.
    elevation_outcome(pid, elevated, &receipt_text)?;
    if !receipt_text.is_empty() {
        println!("{}", receipt_text.trim());
    }
    Ok(())
}

/// Execute the full teardown sequence: read plan, take capability, verify target, drain, terminate.
pub(crate) async fn execute_elevated<F, Fut>(
    plan_path: &Path,
    plan_sha: &str,
    drain: F,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    let receipt = receipt_path(plan_path);
    let result = async {
        // Read and verify the consented plan.
        let plan = read_bound_plan(plan_path, plan_sha)?;

        // Take the capability BEFORE reading anything about the target.
        let held = HeldTerminate::take(plan.pid)?;

        // Verify through the handle that this is our core.
        let image = held.image()?;
        target_is_our_core(&plan, &image)?;

        // Only now may anything be drained — a failure above leaves the core alone.
        let graceful = drain().await;

        // Spend the capability (terminate).
        held.terminate()?;

        // Record what was ended.
        let sha = digest_file(Path::new(&image)).unwrap_or_else(|e| format!("unreadable ({e})"));
        Ok(format!(
            "elevated teardown: drained ({graceful}) and terminated pid {} running {image} (sha256 {sha})",
            plan.pid
        ))
    }
    .await;

    // Write the receipt.
    let text = match &result {
        Ok(line) => line.clone(),
        Err(why) => format!("elevated teardown failed: {}", why),
    };
    let _ = std::fs::write(&receipt, text);

    result.map_err(|e| {
        // If the error already is a TeardownError, return it; otherwise wrap.
        e
    })
}

// ---------------------------------------------------------------------------
// Pure decision logic — shared with elevated_teardown/mod.rs
// ---------------------------------------------------------------------------

/// Is the process this handle names one of OUR cores?
pub(crate) fn target_is_our_core(plan: &TeardownPlan, observed_image: &str) -> Result<(), TeardownError> {
    let norm = |s: &str| s.replace('/', "\\").trim_matches('"').to_ascii_lowercase();
    let root = norm(&plan.install_dir);
    let root = root.trim_end_matches('\\').to_string();
    let image = norm(observed_image);
    let image_dir = image.rsplit_once('\\').map(|(dir, _)| dir);

    // Accept the other service slot (A/B swap during registration).
    let other_slot = root.rsplit_once('\\').and_then(|(bin, slot)| {
        if bin.rsplit('\\').next() != Some("bin") {
            return None;
        }
        match slot {
            "service-a" => Some(format!("{bin}\\service-b")),
            "service-b" => Some(format!("{bin}\\service-a")),
            _ => None,
        }
    });
    let in_other_slot = other_slot.as_deref().is_some_and(|slot| image_dir == Some(slot));

    if image_dir != Some(root.as_str()) && !in_other_slot {
        return Err(TeardownError::Internal(format!(
            "pid {} is running {}, not under installation directory {} — pid was recycled",
            plan.pid, observed_image, plan.install_dir
        )));
    }

    let name = image.rsplit('\\').next().unwrap_or(&image);
    const CORE_IMAGE_NAMES: &[&str] = &[
        "core.exe",
        "core.prev.exe",
        "continuum-core-server.exe",
        "continuum-core-server.prev.exe",
    ];
    if !CORE_IMAGE_NAMES.contains(&name) {
        return Err(TeardownError::Internal(format!(
            "pid {} is running {}, which in the installation directory but not a core image ({})",
            plan.pid, observed_image, CORE_IMAGE_NAMES.join(", ")
        )));
    }
    Ok(())
}

/// Interpret what an elevation attempt MEANS for the caller.
fn elevation_outcome(
    pid: i32,
    consent: Result<String, String>,
    receipt_text: &str,
) -> Result<(), TeardownError> {
    let Err(why) = consent else { return Ok(()) };

    if why.contains("canceled by the user") {
        return Err(TeardownError::ConsentRefused(format!(
            "pid {} is untouched and still serving. Nothing was drained, nothing was terminated",
            pid
        )));
    }

    let receipt_info = if receipt_text.trim().is_empty() {
        "(none — the child never ran, or ran and could not write one)"
    } else {
        receipt_text.trim()
    };

    Err(TeardownError::ConsentRefused(format!(
        "the elevated teardown did not complete: {}\n  receipt: {}",
        why, receipt_info
    )))
}
