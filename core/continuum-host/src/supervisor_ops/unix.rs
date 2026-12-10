//! Unix implementations of supervisor operations — most are no-ops since Windows Task Scheduler
//! is the only platform that needs these checks on continuum.

pub async fn acquire_maintenance_permit(_root: &std::path::Path) -> std::io::Result<()> {
    // No maintenance permit needed on Unix
    Ok(())
}

pub async fn take_install_lease(_root: &std::path::Path) -> std::io::Result<std::sync::MutexGuard<'static, ()>> {
    // No install lease needed on Unix — return a static guard (never dropped)
    use std::sync::Mutex;
    static LOCK: Mutex<()> = Mutex::new(());
    Ok(LOCK.lock().unwrap())
}

pub async fn verify_registered_consumer(_root: &std::path::Path) -> Result<continuum_cli_lifecycle::installed_release::ValidatedRelease, String> {
    // No registration on Unix — return a minimal validated release
    use continuum_cli_lifecycle::installed_release;
    Err("no registered consumer on unix".into())
}

pub fn retry_task_matches(_report: &supervisor_install::TaskReport, _envelope: &continuum_cli_lifecycle::installed_release::Envelope, _mode: &str, _sid: &str) -> bool {
    false // no tasks to match on Unix
}
