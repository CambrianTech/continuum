//! Consumer-rollout admission for the deploy consumer's retry path, behind one API that
//! compiles and reads identically on every OS.
//!
//! The os_branches doctrine: an OS difference lives in its capability's adapter, never as a
//! branch interleaved with logic. What Windows' supervisor makes a consumer hold or prove
//! during a resource-retry pass — the maintenance-window permit, the install lease, and the
//! registered-release verification — has no counterpart on other OSes: there is no scheduled
//! task to match against and no lease file to exclude with. Those branches used to sit in the
//! deploy binary's consume pass; this module owns them so the pass reads as platform-neutral
//! logic and each OS's difference lives here, beside the supervisor machinery it verifies.
//!
//! The payload root arrives as a thunk: it is resolved by continuum-core's kernel re-export,
//! which sits above this crate, and only the Windows arm ever calls it — exactly when the old
//! `#[cfg(windows)]` binding did.

use std::path::{Path, PathBuf};

/// The deploy consumer's maintenance-window permit for its whole pass: on Windows the
/// supervisor's startup gate, held so a delayed Scheduler/detached child cannot begin work
/// inside a maintenance window; on other OSes there is no window to hold and it guards nothing.
pub struct DeployPermit {
    #[cfg(windows)]
    inner: super::maintenance::StartupPermit,
}

/// Acquire the deploy maintenance-window permit for `root`, held until dropped. Windows takes
/// the supervisor's startup gate; elsewhere there is no window to hold and this succeeds at once.
#[cfg(windows)]
pub fn acquire_deploy_permit(root: &Path) -> Result<DeployPermit, String> {
    Ok(DeployPermit { inner: super::maintenance::StartupPermit::acquire_deploy(root)? })
}

/// Acquire the deploy maintenance-window permit for `root`, held until dropped. No maintenance
/// window exists outside Windows' scheduler; the permit guards nothing and succeeds at once.
#[cfg(not(windows))]
pub fn acquire_deploy_permit(_root: &Path) -> Result<DeployPermit, String> {
    Ok(DeployPermit {})
}

/// The install lease held through a retry pass: on Windows the installer/reboot handoff's
/// `FileShare::None` lock — the same one `maintenance::take_install_lease` takes — kept
/// so no other installer can start inside the consumer's retry; on other OSes there is no lease
/// to take and it guards nothing.
pub struct InstallLease {
    #[cfg(windows)]
    inner: std::fs::File,
}

/// Take the install lease for `root`, held until dropped. Windows takes the installer/reboot
/// handoff's lock through the same maintenance entry point the reboot path uses; elsewhere there
/// is no lease to take and this succeeds at once.
#[cfg(windows)]
pub fn acquire_install_lease(root: &Path) -> Result<InstallLease, String> {
    Ok(InstallLease { inner: super::maintenance::take_install_lease(root)? })
}

/// Take the install lease for `root`, held until dropped. No install lease exists outside
/// Windows; this succeeds at once holding nothing.
#[cfg(not(windows))]
pub fn acquire_install_lease(_root: &Path) -> Result<InstallLease, String> {
    Ok(InstallLease {})
}

/// Probe a registered consumer's CLI for the cooperating lease protocol: it must answer
/// `deploy-consume --protocol` with exactly [`CONSUMER_LEASE_PROTOCOL`], within the same bounded
/// startup diagnostic as the live-core provenance probe. Missing capability is a rollout refusal,
/// never permission to clear a condition.
pub async fn verify_consumer_protocol(cli: &Path) -> Result<(), String> {
    let mut command = super::quiet_command(cli);
    command.args(["deploy-consume", "--protocol"]).stdin(std::process::Stdio::null());
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    // Same bounded startup diagnostic as the existing live-core provenance probe.
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
        .await.map_err(|_| "consumer protocol probe exceeded the existing 30s provenance bound".to_string())?
        .map_err(|e| format!("cannot verify consumer protocol at {}: {e}", cli.display()))?;
    let expected = crate::prebuilt_artifact::CONSUMER_LEASE_PROTOCOL.to_string();
    if !output.status.success() || String::from_utf8_lossy(&output.stdout).trim() != expected {
        return Err(format!("registered consumer {} does not declare the cooperating lease protocol; finish its supported rollout before retry", cli.display()));
    }
    Ok(())
}

/// Whether a registered task's report still matches its envelope: present, enabled, one action,
/// the bootstrap command, this mode's arguments, and the caller's SID. A changed or legacy
/// registration refuses the retry before any condition is cleared. Pure comparison — Windows-only
/// because only Windows registers supervisor tasks.
#[cfg(windows)]
pub fn retry_task_matches(report: &super::TaskReport, envelope: &crate::installed_release::Envelope, mode: &str, sid: &str) -> bool {
    report.present && report.enabled && report.actions == 1
        && report.command.eq_ignore_ascii_case(&envelope.bootstrap)
        && report.arguments == envelope.arguments(mode) && report.user_sid == sid
}

/// Verify the registered consumer's rollout on Windows: each supervisor task's envelope must
/// validate against its receipt and still match its registration, and the selected release's CLI
/// must answer the cooperating lease protocol. The returned [`ValidatedRelease`] retains the
/// sealed payload pins through compare-and-clear; `payload_root` is thunked so only this arm ever
/// resolves it (the path lives in continuum-core's kernel re-export, above this crate).
#[cfg(windows)]
pub async fn verify_registered_consumer(
    root: &Path,
    payload_root: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Option<crate::installed_release::ValidatedRelease>, String> {
    use crate::installed_release;
    use super::{caller_sid, task_report, CORE_TASK, DEPLOY_TASK};
    let sid = caller_sid().await?;
    let program_files = PathBuf::from(std::env::var_os("ProgramFiles").ok_or("ProgramFiles is unset")?);
    let mut selected = None;
    let mut selected_text = None;
    for (task, mode) in [(CORE_TASK, "core"), (DEPLOY_TASK, "deploy")] {
        let report = task_report(task).await?;
        let envelope = installed_release::envelope(&report.description)?
            .ok_or_else(|| format!("{task} has a legacy/unreadable launcher; complete supervisor rollout before retry"))?;
        envelope.validate(root, &program_files, &sid)?;
        if !retry_task_matches(&report, &envelope, mode, &sid) {
            return Err(format!("{task} does not match its registered supervisor authority; preserve resource conditions"));
        }
        let text = installed_release::read_receipt(Path::new(&envelope.active_release))?;
        if selected_text.as_ref().is_some_and(|previous| previous != &text) {
            return Err("registered release changed while verifying consumer rollout".into());
        }
        if selected.is_none() {
            let payload = payload_root()?;
            let release = installed_release::validate_receipt(&text, root, &payload, &sid)?;
            verify_consumer_protocol(Path::new(&release.release.cli)).await?;
            selected = Some(release); // retain sealed payload pins through compare-and-clear
            selected_text = Some(text);
        }
    }
    match selected {
        Some(release) => Ok(Some(release)),
        None => Err("registered consumer release is absent".into()),
    }
}

/// No scheduled-task authority exists outside Windows: there is no registered consumer to verify,
/// and the retry proceeds on its own conditions. The payload-root thunk is never called here.
#[cfg(not(windows))]
pub async fn verify_registered_consumer(
    _root: &Path,
    _payload_root: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Option<crate::installed_release::ValidatedRelease>, String> {
    Ok(None)
}