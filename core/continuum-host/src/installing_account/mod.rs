//! Who is installing: an install runs as the person installing it, and only its registration is privileged. Run
//! whole under sudo, the core was registered to run as root over a root home (the M5, 2026-12-05 19:0xZ: three
//! launches exited 1 writing under /var/root/.continuum). What differs by OS is the question: Unix asks the
//! process's own uid; Windows needs nothing here, because an elevated install relaunches itself unelevated
//! (`unelevated_service`).

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(not(unix), path = "other.rs")]
mod os;

/// The install runs as the superuser, which only its privileged registration step may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnderSuperuser;

impl std::fmt::Display for UnderSuperuser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("run `continuum install` as yourself, not under sudo: it asks sudo for the one privileged step, and a job registered from root runs the core as root")
    }
}

impl std::error::Error for UnderSuperuser {}

/// Refuse an install run whole as the superuser, asked before anything stops or writes, so a refused install leaves
/// the running core as it was.
pub fn refuse_superuser() -> Result<(), UnderSuperuser> {
    match os::is_superuser() {
        true => Err(UnderSuperuser),
        false => Ok(()),
    }
}
