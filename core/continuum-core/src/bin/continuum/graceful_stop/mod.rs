//! The graceful-stop protocol: budget, authority, drain permission and request.
//!
//! Platform-specific teardown logic is delegated to `continuum_host::teardown` so this module
//! contains no OS branches at all — cfg_attr, #[cfg], or cfg!() never appear here.

use super::*;

/// `continuum stop` — stop the running core (the detached session started by `continuum start`).
/// How long the core gets to drain, save and join before the CLI stops waiting.
pub(super) const GRACEFUL_STOP_BUDGET: std::time::Duration = std::time::Duration::from_secs(
    20 + continuum_core::cognition::turn_ingress::TURN_SETTLE_CAP.as_secs(),
);

/// Say the stop may wait before it does (Fable on #4684).
pub(super) fn say_turns_may_settle() {
    println!(
        "▶ stopping: turns already in flight finish first (their measured remaining time, at most {}s), then the core saves",
        continuum_core::cognition::turn_ingress::TURN_SETTLE_CAP.as_secs()
    );
}

/// What the graceful request achieved, if anything.
#[derive(Debug)]
pub(super) enum GracefulStop {
    /// The core ran the broadcast and every module's state reached disk.
    Durable(String),
    /// The core ran the broadcast and something did NOT save.
    Incomplete(String),
    /// No answer — a core too wedged to answer, or a response that did not arrive inside the budget.
    NoAnswer(String),
    /// The running core PREDATES this rail: it has no `system/shutdown` verb.
    LegacyCore(String),
    /// The running core HAS the rail but answered with an error and cannot attest a final checkpoint.
    CannotAttest(String),
    /// Nothing was listening in the first place.
    NothingRunning,
}

impl GracefulStop {
    pub(super) fn require_durable(&self) -> Result<(), String> {
        match self {
            Self::Durable(_) | Self::NothingRunning => Ok(()),
            other => Err(format!("maintenance refused without durable shutdown evidence: {other:?}; scheduler recovery remains required")),
        }
    }

    pub(super) fn ensure_teardown_supported(&self, reboot: bool) -> Result<(), String> {
        if let (true, Self::LegacyCore(reason) | Self::CannotAttest(reason)) = (reboot, self) {
            return Err(format!(
                "keeping the engine refused before teardown (reboot, install handoff or \
                 a plain `stop`): {reason}. The existing core is still running. Use \
                 `continuum stop --engine`, preserve the outgoing checkpoints, and use \
                 `continuum checkpoint inspect` / `continuum checkpoint adopt` where recovery \
                 is needed before running `continuum reboot` again."
            ));
        }
        Ok(())
    }
}

/// Can this caller terminate `pid`? Probed BEFORE any drain. Reports only what the OS answered.
pub(super) fn teardown_authority(pid: i32) -> Result<(), String> {
    continuum_host::teardown::has_teardown_authority(pid)
}

/// What installation directory the supervisor registered for this core? On Windows, reads from Task Scheduler; on Unix returns an error because there is no installer consent boundary.
pub(super) async fn installed_core_dir() -> Result<String, String> {
    continuum_host::teardown::installed_core_dir().await.map_err(|e| format!("cannot determine installed core dir: {}", e))
}
