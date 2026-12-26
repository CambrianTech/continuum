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
            // By the time maintenance asks this, the core has already been ended (card 6d74072a:
            // refusing after a one-way drain stranded it alive and drained, so the stop now
            // completes and these words name what was lost instead of pretending nothing ran).
            other => Err(format!(
                "maintenance could not attest a durable shutdown ({other:?}): the core was ended \
                 rather than left alive and drained, unsaved state may be lost, and scheduler \
                 recovery remains required"
            )),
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
    // The TeardownError renders into this channel once, beside its own type — the install
    // module's posture for a boundary that still answers in strings.
    Ok(continuum_host::teardown::has_teardown_authority(pid)?)
}

/// What installation directory the supervisor registered for this core? On Windows, reads from Task Scheduler; on Unix returns an error because there is no installer consent boundary.
pub(super) async fn installed_core_dir() -> Result<String, String> {
    continuum_host::teardown::installed_core_dir().await.map_err(|e| format!("cannot determine installed core dir: {}", e))
}


/// The core pid the pidfile CLAIMS. `None` means no pidfile, or one that names nothing
/// parseable.
pub(super) fn core_pid_for_teardown() -> Option<i32> {
    std::fs::read_to_string(pidfile_for(&socket_path()))
        .ok()
        .and_then(|c| c.trim().parse::<i32>().ok())
}

/// Every core this stop would have to end.
pub(super) fn cores_to_tear_down() -> Vec<i32> {
    let mut pids: Vec<i32> = core_pid_for_teardown().into_iter().collect();
    for pid in running_core_pids() {
        if !pids.contains(&pid) {
            pids.push(pid);
        }
    }
    pids
}

/// Proof that the teardown authority was preflighted.
pub(super) struct MayDrain {
    /// The core whose teardown privilege must be BORROWED after the drain. `None` =
    /// this caller can end every core itself.
    pub(super) borrow_authority_for: Option<i32>,
}

impl MayDrain {
    /// The drain is authorised because a TERMINATE handle for the target is HELD OPEN
    /// across it — capability, not intent. Only the elevated child can build one of these.
    pub(super) fn proven_by_held_handle() -> Self {
        Self { borrow_authority_for: None }
    }
}

/// The preflight decision, pure over what the OS answered.
pub(super) fn preflight_teardown(
    pids: &[i32],
    operator_present: bool,
    authority: impl Fn(i32) -> Result<(), String>,
) -> Result<MayDrain, String> {
    for pid in pids {
        let Err(why) = authority(*pid) else { continue };
        if operator_present {
            eprintln!(
                "▶ no teardown authority over pid {pid} ({why}); one consent will be asked for after the drain"
            );
            return Ok(MayDrain { borrow_authority_for: Some(*pid) });
        }
        return may_begin_shutdown(Err(why)).map(|()| MayDrain { borrow_authority_for: None });
    }
    Ok(MayDrain { borrow_authority_for: None })
}

/// How long a core gets to leave the process table after being asked to stop and then killed.
pub(super) const TEARDOWN_EXIT_DEADLINE: Duration = Duration::from_secs(30);

/// Wait, bounded, for `pid` to leave the process table.
pub(super) async fn exited_within(pid: i32, deadline: Duration) -> Result<(), String> {
    let until = std::time::Instant::now() + deadline;
    while pid_alive(pid) {
        if std::time::Instant::now() >= until {
            return Err(format!(
                "core pid {pid} is still running {}s after being asked to stop and then \
                 killed; its pidfile is left in place because the process it names still \
                 exists, and no handoff is issued over a core that did not go",
                deadline.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    Ok(())
}

pub(super) async fn request_graceful_stop(_authority_preflighted: &MayDrain) -> GracefulStop {
    if !core_is_up().await {
        let pidfile = pidfile_for(&socket_path());
        let recorded = match std::fs::read_to_string(&pidfile) {
            Ok(c) => c.trim().parse::<i32>().is_ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                return GracefulStop::NoAnswer(format!("could not read {}: {e}", pidfile));
            }
        };
        let evidence = match core_process_evidence() {
            Ok(ev) => ev,
            Err(error) => {
                return GracefulStop::NoAnswer(format!("could not establish whether a core is running: {error}"));
            }
        };
        let survivors = !evidence.core_pids.is_empty();
        return if recorded || survivors {
            GracefulStop::NoAnswer("a core process is present but did not answer a ping".to_string())
        } else {
            GracefulStop::NothingRunning
        };
    }
    let conn = connection();
    let cmds = conn.commands();
    say_turns_may_settle();
    match tokio::time::timeout(GRACEFUL_STOP_BUDGET, cmds.execute_value("system/shutdown", Value::Object(Default::default()))).await {
        Ok(Ok(value)) => {
            let durable = value.get("state_is_durable").and_then(Value::as_bool).unwrap_or(false); // unknown attestation must not read as durable: false falls through to Incomplete, the conservative report
            let summary = value.get("summary")
                .and_then(Value::as_str)
                .unwrap_or("the core answered without a summary") // an answering core that omits its summary still renders SOMETHING; empty would read as a bug in stop itself
                .to_string();
            if durable { GracefulStop::Durable(summary) } else { GracefulStop::Incomplete(summary) }
        }
        Ok(Err(e)) => classify_shutdown_error(&format!("{e}")),
        Err(_) => GracefulStop::NoAnswer(format!("no answer within {}s", GRACEFUL_STOP_BUDGET.as_secs())),
    }
}

/// Turn an error answer to `system/shutdown` into a stop outcome.
pub(super) fn classify_shutdown_error(rendered: &str) -> GracefulStop {
    let m = rendered.to_lowercase();
    let predates_rail = m.contains("unknown command") || m.contains("no handler");
    if predates_rail {
        GracefulStop::LegacyCore(format!("the running core has no system/shutdown verb ({rendered}) — it predates this rail"))
    } else {
        GracefulStop::CannotAttest(format!("the running core answered with an error and cannot attest a final checkpoint ({rendered})"))
    }
}

/// What the operator sees for each outcome.
pub(super) fn render_graceful_outcome(outcome: &GracefulStop) -> (bool, String) {
    match outcome {
        GracefulStop::Durable(summary) => (false, format!("core stopped gracefully — {summary}")),
        GracefulStop::Incomplete(summary) => (true, format!("core stopped WITH UNSAVED STATE — {summary}")),
        GracefulStop::NoAnswer(why) => (true, format!("no graceful stop ({why}); forcing — modules did not save")),
        GracefulStop::NothingRunning => (false, "no core is listening; sweeping for survivors".into()),
        GracefulStop::LegacyCore(why) => (true, format!("FIRST UPGRADE — {why}; forcing, and its volatile state is lost")),
        GracefulStop::CannotAttest(why) => (true, format!("core answered but cannot attest a final checkpoint ({why}); forcing — its volatile state is lost")),
    }
}

/// Refuse to drain without teardown authority.
pub(super) fn may_begin_shutdown(authority: Result<(), String>) -> Result<(), String> {
    authority.map_err(|why| {
        format!(
            "refusing to DRAIN a core this caller cannot then tear down ({why}). \
             The drain is not reversible: system/shutdown leaves the process alive \
             for the CLI to end, so draining without teardown authority leaves a \
             drained core still answering ping. No state was touched — run \
             `continuum install` at this machine, which may spend one consent to \
             borrow the privilege this caller does not hold"
        )
    })
}
