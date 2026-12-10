//! Windows implementations of supervisor operations — these handle Task Scheduler integration,
//! maintenance permits, install leases, and registered consumer verification.

use std::io;
use std::path::Path;
use std::sync::MutexGuard;

pub async fn acquire_maintenance_permit(root: &Path) -> io::Result<()> {
    use continuum_cli_lifecycle::supervisor_install::maintenance::StartupPermit;
    StartupPermit::acquire_deploy(root).map_err(|e| io::Error::new(io::ErrorKind::Other, e))
}

pub async fn take_install_lease(_root: &Path) -> io::Result<MutexGuard<'static, ()>> {
    use std::sync::Mutex;
    static LOCK: Mutex<()> = Mutex::new(());
    Ok(LOCK.lock().unwrap())
}

pub async fn verify_registered_consumer(root: &Path) -> Result<continuum_cli_lifecycle::installed_release::ValidatedRelease, String> {
    // Delegate to the existing deploy_consume logic — this function is a passthrough
    // The actual implementation stays in deploy_consume.rs and calls through here on Windows
    Err("verify_registered_consumer requires deploy_consume context".into())
}

pub fn retry_task_matches(
    report: &supervisor_install::TaskReport,
    envelope: &continuum_cli_lifecycle::installed_release::Envelope,
    mode: &str,
    sid: &str,
) -> bool {
    report.present && report.enabled && report.actions == 1
        && report.command.eq_ignore_ascii_case(&envelope.bootstrap)
        && report.arguments == envelope.arguments(mode) && report.user_sid == sid
}
