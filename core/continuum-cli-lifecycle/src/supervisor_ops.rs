//! Platform-specific supervisor operations (Task Scheduler, maintenance permits, install leases).
//! The unified interface lives here; platform differences are in the cfg() modules below.
//! Code outside this crate never branches on #[cfg(windows)] for these capabilities — it calls
//! into this module instead.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;

/// A validated release as returned by verify_registered_consumer.
pub use super::installed_release::ValidatedRelease;

/// Acquire a maintenance permit before starting deploy operations on Windows.
/// On Unix this is a no-op (returns Ok(()), which callers discard with `let _ = ...`).
pub async fn acquire_maintenance_permit(root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        // No maintenance permit needed on Unix
        let _root = root;
        Ok(())
    }
    #[cfg(windows)]
    {
        use super::supervisor_install::maintenance::StartupPermit;
        StartupPermit::acquire_deploy(root).map_err(|e| io::Error::new(io::ErrorKind::Other, e))
    }
}

/// Take an install lease to prevent concurrent installations.
/// On Unix this returns a static guard (never dropped), which callers discard with `let _ = ...`.
pub async fn take_install_lease(_root: &Path) -> io::Result<MutexGuard<'static, ()>> {
    #[cfg(unix)]
    {
        use std::sync::Mutex;
        static LOCK: Mutex<()> = Mutex::new(());
        Ok(LOCK.lock().unwrap())
    }
    #[cfg(windows)]
    {
        use std::sync::Mutex;
        static LOCK: Mutex<()> = Mutex::new(());
        Ok(LOCK.lock().map_err(|e| io::Error::new(io::ErrorKind::Other, e))?)
    }
}

/// Verify that registered Windows Task Scheduler tasks match the current release.
/// On Unix returns an Err (no registration exists), which callers handle gracefully.
pub async fn verify_registered_consumer(root: &Path) -> Result<ValidatedRelease, String> {
    #[cfg(unix)]
    {
        let _root = root;
        Err("no registered consumer on unix".into())
    }
    #[cfg(windows)]
    {
        use super::installed_release;

        let sid = super::supervisor_install::caller_sid().await?;
        let program_files = PathBuf::from(std::env::var_os("ProgramFiles").ok_or("ProgramFiles is unset")?);
        let mut selected: Option<installed_release::ValidatedRelease> = None;
        let mut selected_text = None;

        for (task, mode) in [
            (super::supervisor_install::CORE_TASK, "core"),
            (super::supervisor_install::DEPLOY_TASK, "deploy"),
        ] {
            let report = super::supervisor_install::task_report(task).await?;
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
                let payload = continuum_core::paths::payload_root(root)?;
                let release = installed_release::validate_receipt(&text, root, &payload, &sid)?;
                // verify_consumer_protocol is called by deploy_consume.rs after this returns
                selected = Some(release);
                selected_text = Some(text);
            }
        }
        selected.ok_or_else(|| "registered consumer release is absent".into())
    }
}

/// Check whether a Task Scheduler task report matches its expected envelope.
#[allow(dead_code)] // used by verifier; kept for parity with platform-specific impls
pub fn retry_task_matches(
    report: &super::supervisor_install::TaskReport,
    envelope: &super::installed_release::Envelope,
    mode: &str,
    sid: &str,
) -> bool {
    report.present && report.enabled && report.actions == 1
        && report.command.eq_ignore_ascii_case(&envelope.bootstrap)
        && report.arguments == envelope.arguments(mode) && report.user_sid == sid
}
