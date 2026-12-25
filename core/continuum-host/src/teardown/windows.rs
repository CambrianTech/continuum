//! The OS half of elevated teardown on Windows: the capability and the consent boundary.
//!
//! This module owns everything that needs the Windows API with the problem: ONE process handle
//! opened for QUERY and TERMINATE, held across the drain, read through and spent; the authority
//! probe; the registered-task directory query; and the RunAs consent that borrows the privilege
//! the CLI does not hold — through the installer's ONE PowerShell seam (crate::install), because a
//! second copy of that runner is how this file once came to disagree with install's about
//! PSModulePath, stdin and kill_on_drop (card db28fd39 review). The DECISION — which process may be
//! ended, in what order, and what a refusal means — lives in continuum-cli-lifecycle::elevated_teardown
//! and runs over the capability below; nothing here decides anything.

use std::path::Path;

use super::{ConsentOutcome, HeldCapability, TeardownError, TeardownPlan};

// ---------------------------------------------------------------------------
// Task Scheduler query — installed_core_dir on Windows.
/// Reads the registered task description for CORE_TASK and extracts the artifact directory.
pub async fn installed_core_dir() -> Result<String, TeardownError> {
    // The Task Scheduler boundary belongs to continuum-host::install — CORE_TASK, TaskReport and its
    // task_report read, the same seam install's own arms use. This adapter parses ONLY the artifact
    // fact out of the description JSON into a minimal local struct: no type from any other crate is
    // named here. supervisor_install lives in continuum-cli-lifecycle, which depends on THIS crate —
    // importing it back was E0432/E0433 on every Windows build, and canary CI skips the Windows jobs
    // by design, so nothing there could see it (the reviewer's blocker 1).
    let task = crate::install::task_report(crate::install::CORE_TASK)
        .await
        .map_err(|e| TeardownError::StageFailed { stage: "ContinuumCore task query", cause: std::io::Error::new(std::io::ErrorKind::Other, e) })?;
    if !task.present {
        return Err(TeardownError::StageFailed {
            stage: "the ContinuumCore task is not registered — run continuum install before an elevated stop",
            cause: std::io::Error::new(std::io::ErrorKind::NotFound, "no such scheduled task"),
        });
    }
    // The one fact this adapter needs from the task description JSON.
    #[derive(serde::Deserialize)]
    struct ArtifactOnly {
        artifact: String,
    }
    let description: ArtifactOnly = serde_json::from_str(&task.description)
        .map_err(|e| TeardownError::StageFailed { stage: "ContinuumCore task descriptor unreadable — rerun the installer before escalating", cause: std::io::Error::new(std::io::ErrorKind::InvalidData, e) })?;

    Path::new(&description.artifact)
        .parent()
        .map(|d| d.display().to_string())
        .ok_or_else(|| {
            // The named artifact is the operator's fact: printed where the failure happens, never in a variant.
            eprintln!("teardown: installed artifact {} has no directory", description.artifact);
            TeardownError::StageFailed { stage: "installed artifact has no parent directory", cause: std::io::Error::new(std::io::ErrorKind::NotFound, "the descriptor names a file with no parent") }
        })
}

// ---------------------------------------------------------------------------
// Process handle probe — teardown_authority on Windows.
/// Opens a query+terminate handle for `pid`, reads its image, and closes it. Returns Ok if the process exists and is accessible; Err otherwise (except ESRCH/INVALID_PARAMETER which means no authority).
pub fn has_teardown_authority(pid: i32) -> Result<(), TeardownError> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, pid as u32) };
    if handle.is_null() {
        let err = std::io::Error::last_os_error();
        // ABSENCE IS NOT REFUSAL: a pid not in the table answers ERROR_INVALID_PARAMETER here where unix answers ESRCH. Reading it as "no authority" would abandon every stop whose pidfile is merely stale (Astra, 2026-09-22).
        if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
        // REFUSAL IS NOT ABSENCE: the process exists but this token cannot open it. Draining first and
        // failing request_elevated after would strand a drained core still answering ping — this card's own
        // failure class — so preflight refuses here instead. The pre-rail graceful_stop carried this branch;
        // the adapter rewrite dropped it, and the re-review caught the drop.
        return Err(TeardownError::ProcessOpenFailed { pid, cause: err });
    } else {
        // SAFETY: handle was opened for query; closed immediately after reading the image.
        unsafe { CloseHandle(handle) };
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The capability — ONE handle, taken before anything is read, spent after the drain.
// ---------------------------------------------------------------------------

/// ONE handle, opened for both QUERY and TERMINATE, held open across everything.
/// Closed exactly once, on drop.
///
/// A HANDLE NAMES A PROCESS; A PID NAMES A SLOT. This first opened a query handle, read
/// the image, closed it, and re-opened for terminate — so the identity that was
/// validated and the process that would be killed were two separate lookups of a
/// recyclable number with nothing tying them together: a token alone does not bind a
/// target. Validating on the SAME handle that does the terminating is what makes the
/// check mean anything.
///
/// The point of holding it rather than re-opening later: between a capability CHECK and
/// the terminate, the check can stop being true. Holding the handle across the drain
/// means the authority is not re-asked for — it is already in hand.
pub struct HeldTerminate {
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
    /// Take the capability, BEFORE reading anything about the target. This is the call
    /// that fails when the consented token does not hold the privilege either — and it
    /// fails before anything has been drained. Opening a handle terminates nothing; what
    /// it buys is that every check after it describes the process THIS handle names.
    pub fn take(pid: i32) -> Result<Self, String> {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        // SAFETY: ONE handle for exactly the consented pid, opened for the query the
        // validation needs AND the terminate that follows it; ownership passes to the
        // returned value, whose Drop closes it.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                pid as u32,
            )
        };
        if handle.is_null() {
            // The words travel in the variant's Display (the ArmError posture): a typed failure with
            // its facts, never format! into the String channel at the site.
            return Err(TeardownError::PrivilegeNotHeld { pid, cause: std::io::Error::last_os_error() }.into());
        }
        Ok(Self { pid, handle })
    }

}

// The capability's two spends live directly in the trait impl — one signature each, not a private
// inherent wrapper delegating to it (the delegation added nothing and the ratchet counts both).
impl HeldCapability for HeldTerminate {
    /// The image THIS HANDLE's process is running. Read through the handle, never by
    /// pid: a second lookup by number could answer for a different process wearing the
    /// same number, which is exactly why the handle is taken first.
    fn image(&self) -> Result<String, String> {
        use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
        let mut buf = [0u16; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: `self.handle` is live and was opened with QUERY_LIMITED_INFORMATION;
        // `buf` outlives the call and `len` carries its capacity in UTF-16 units.
        let ok =
            unsafe { QueryFullProcessImageNameW(self.handle, 0, buf.as_mut_ptr(), &mut len) };
        if ok == 0 {
            // The pid is not restated: this child has exactly one target — the plan's, bound by its
            // digest — and the receipt names it. StageFailed carries what was observed, typed.
            return Err(TeardownError::StageFailed { stage: "QueryFullProcessImageName", cause: std::io::Error::last_os_error() }.into());
        }
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }

    /// Spend it.
    fn spend(self) -> Result<(), String> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        // SAFETY: `self.handle` is live and was opened for termination.
        let ok = unsafe { TerminateProcess(self.handle, 1) };
        let err = std::io::Error::last_os_error();
        if ok == 0 {
            return Err(TeardownError::StageFailed { stage: "TerminateProcess", cause: err }.into());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The consent boundary — request_elevated on Windows.
// ---------------------------------------------------------------------------

pub async fn request_elevated(pid: i32, install_dir: &str) -> Result<(), TeardownError> {
    let plan = TeardownPlan { pid, install_dir: install_dir.to_string() };
    let plan_path = std::env::temp_dir().join(format!("continuum-teardown-{}.json", std::process::id()));
    let receipt = super::receipt_path(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    let bytes = serde_json::to_vec_pretty(&plan)
        .map_err(|e| TeardownError::StageFailed { stage: "teardown plan serialization", cause: std::io::Error::new(std::io::ErrorKind::InvalidData, e) })?;
    // The digest binds the plan to the RunAs argv: computed from the bytes THIS side wrote (never a
    // re-read), carried on the argv of a process already spawned, and re-derived by the consented
    // child through continuum-cli-lifecycle's bind_plan_bytes — the same SHA-256 over the same
    // bytes. launchd's is this crate's one hex digest; the sibling copies (supervisor_install's
    // plan_digest, launchd's own) are known debt, not a third opinion here (card db28fd39 review).
    let plan_sha = crate::launchd::sha256_hex(&bytes);

    std::fs::write(&plan_path, &bytes)
        .map_err(|e| TeardownError::StageFailed { stage: "teardown plan write", cause: e })?;

    let exe = std::env::current_exe()
        .map_err(|e| TeardownError::StageFailed { stage: "own executable path", cause: e })?;
    let quote = |s: String| s.replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; $p = Start-Process -FilePath '{}' \
         -ArgumentList @('stop','--elevated','--plan','{}','--plan-sha','{plan_sha}') \
         -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        quote(exe.display().to_string()),
        quote(plan_path.display().to_string()),
    );

    // The consent prompt waits for a human; ten minutes is the wall past which nobody is there.
    // Same budget the supervisor's one consent gets. The runner is install's — PSModulePath, null
    // stdin, CREATE_NO_WINDOW and kill_on_drop are its earned facts, not re-derived here.
    let elevated = match crate::install::powershell_checked(&script, std::time::Duration::from_secs(600)).await {
        Ok(stdout) => Ok(stdout),
        Err(crate::install::PowershellFailure::NoSystemRoot) => Err(ConsentOutcome::SpawnFailed(std::io::Error::new(std::io::ErrorKind::NotFound, "SystemRoot is unset"))),
        Err(crate::install::PowershellFailure::SpawnFailed(e)) => Err(ConsentOutcome::SpawnFailed(e)),
        Err(crate::install::PowershellFailure::TimedOut) => Err(ConsentOutcome::TimedOut),
        Err(crate::install::PowershellFailure::ExitedNonZero { code, stderr }) => {
            // Powershell's own words are printed where the failure happens (the ArmError posture);
            // the channel carries only matchable facts. The classification decodes command-output
            // protocol text ONCE, at the seam that saw it — not an error rendering of ours.
            eprintln!("teardown: powershell exited {code}: {}", stderr.trim());
            if stderr.contains("canceled by the user") {
                Err(ConsentOutcome::DeclinedByUser(code))
            } else {
                Err(ConsentOutcome::ExitedNonZero(code))
            }
        }
    };
    let receipt_text = std::fs::read_to_string(&receipt).unwrap_or_default(); // unwrap_or_default: an absent receipt means the child never wrote one; elevation_outcome prints it only when present, and a refusal is still a refusal without it
    let _ = std::fs::remove_file(&plan_path);
    let _ = std::fs::remove_file(&receipt);

    super::elevation_outcome(pid, elevated, &receipt_text)?;
    if !receipt_text.is_empty() {
        println!("{}", receipt_text.trim());
    }
    // THE PROCESS BEING GONE IS THE PROOF, not the child's exit code — the whole defect this rail
    // exists for was a kill path that trusted its own return. The caller proves it on the bounded
    // deadline; an immediate probe here would see a process that is exiting perfectly normally and
    // call it a survivor.
    Ok(())
}
