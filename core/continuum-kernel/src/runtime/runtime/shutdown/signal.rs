//! The signal path into the same shutdown the stop verb begins.

use super::*;

/// The same installed runtime for command and signal shutdown, required before
/// either caller can start the retained operation. Absence creates no receipt.
pub fn signal_runtime() -> Result<Arc<Runtime>, ShutdownUnavailable> {
    SIGNAL_RUNTIME.get().cloned().ok_or(ShutdownUnavailable)
}

/// Run the save-and-join broadcast from a signal handler, bounded overall —
/// a stop must complete in seconds even if the runtime misbehaves.
pub async fn run_signal_shutdown() {
    // Through the SAME idempotent operation the `system/shutdown` verb triggers, so a
    // signal arriving while the verb is running joins that broadcast instead of starting
    // a second one over the same state. The bound is deliberately larger than one phase:
    // three 2s phases run in parallel across modules, so a healthy stop is ~6s worst case
    // and a tighter cap here would cut off the save phase on any node slow enough to
    // need it.
    // No time for turns: a signal's deadline is the supervisor's (launchd's ExitTimeOut, a
    // console close), not ours to spend waiting on them. The settle participants still run
    // (`ShutdownOperation::begin`): the page checkpoint ends on its own events.
    let rt = match signal_runtime() {
        Ok(rt) => rt,
        Err(reason) => {
            eprintln!("[continuum-core] shutdown unavailable: {reason}");
            return;
        }
    };
    let rx = match begin_shutdown(&rt, std::time::Duration::ZERO) {
        Ok(rx) => rx,
        Err(reason) => {
            eprintln!("[continuum-core] shutdown unavailable: {reason}");
            return;
        }
    };
    match await_shutdown(rx, std::time::Duration::from_secs(8)).await {
        Some(receipt) => {
            // A signal handler cannot return an exit code to anyone, so the receipt's only
            // readers are the log and the probe ledger — which is exactly why it is
            // written here rather than dropped. `_exit` follows immediately.
            if !receipt.state_is_durable() {
                eprintln!(
                    "[continuum-core] STOPPED WITH UNSAVED STATE: {}",
                    receipt.summary()
                );
            }
        }
        None => {
            // Name the step that never completed (card b5b9bef3): a SIGTERM that joins a stop
            // already stalled in a settle participant (the M5's page checkpoint, 2026-11-14) must
            // say so, not only that the save is unknown.
            let step = match crate::runtime::extensions::settling() {
                Some(participant) => format!("the `{participant}` settle"),
                None => "the module save".to_owned(),
            };
            eprintln!(
                "[continuum-core] shutdown did not finish within 8s, stalled in {step} — state durability is UNKNOWN"
            );
        }
    }
}
