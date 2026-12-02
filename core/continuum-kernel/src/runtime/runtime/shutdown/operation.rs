//! The one shutdown a process runs: installed with its runtime and ending, begun once, its receipt retained for every observer.

use super::*;

/// The runtime the SIGNAL handlers shut down. Installed once at wiring (after
/// modules register), read by main.rs's SIGTERM/SIGINT arms. Until 2026-09-02
/// those arms killed sentinels, slept a flat 2s, and `_exit`ed — the graceful
/// broadcast existed and NOTHING on the production stop path called it, so no
/// module ever saved on a real stop ("no lifecycle at all, random bullshit").
pub(in crate::runtime::runtime) static SIGNAL_RUNTIME: std::sync::OnceLock<Arc<Runtime>> = std::sync::OnceLock::new();

/// Install the runtime every shutdown path stops and the process's [`Ending`] for a durable stop
/// nobody ended (card db28fd39). Once per process: a second install is refused and the first kept.
pub fn install_signal_shutdown(rt: Arc<Runtime>, ending: Arc<dyn Ending>) -> Result<(), ShutdownInstalledTwice> {
    SIGNAL_RUNTIME.set(rt).map_err(|_| ShutdownInstalledTwice)?;
    SHUTDOWN.set(ShutdownOperation::new(ending)).map_err(|_| ShutdownInstalledTwice)
}

/// The process's shutdown owner was already installed; the first install stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the process's shutdown owner is already installed; the first install stands")]
pub struct ShutdownInstalledTwice;

/// ONE shutdown, owned.
///
/// This was a bare `OnceLock` plus a free function, and the tests for it had to build
/// their own `watch` channel — so they asserted a property of `tokio::sync::watch` and
/// would have stayed green if the production publisher regressed from `send_replace` back
/// to `send`. Established by Astra reading the source, NOT by an executed mutation run —
/// nobody has yet watched that test go red, and the weaker claim is the true one.
///
/// As an instance, a test can construct the SAME owner over a real `Runtime` and drive the
/// real `begin` / publisher, instead of a look-alike. Same reason `AdmissionGate` is a
/// type: an invariant that can only be reached through a global is an invariant whose
/// tests drift into testing something adjacent.
pub(in crate::runtime::runtime) struct ShutdownOperation {
    pub(in crate::runtime::runtime) result: tokio::sync::watch::Sender<Option<ShutdownReceipt>>,
    pub(in crate::runtime::runtime) started: std::sync::atomic::AtomicBool,
    /// How a durable stop nobody ended exits (card db28fd39): the core's `_exit`, a test's recorder.
    pub(in crate::runtime::runtime) ending: Arc<dyn Ending>,
}

impl ShutdownOperation {
    pub(in crate::runtime::runtime) fn new(ending: Arc<dyn Ending>) -> Self {
        Self {
            result: tokio::sync::watch::channel(None).0,
            started: std::sync::atomic::AtomicBool::new(false),
            ending,
        }
    }

    /// Start the broadcast over `rt` if it has not started, and return a view of the
    /// result. Idempotent: a second caller — a signal racing the stop verb, a retried
    /// request — joins the first broadcast rather than running `save_state` twice over
    /// the same state.
    ///
    /// `settle` is how long the citizens' turns may still finish before the modules drain
    /// (card 32fa22ba): the turns' measured remaining time, never more than this. ZERO =
    /// none — the signal path, whose own deadline belongs to the supervisor. Only the
    /// FIRST caller's settle applies, as only its broadcast runs.
    pub(in crate::runtime::runtime) fn begin(
        &self,
        rt: &Arc<Runtime>,
        settle: std::time::Duration,
    ) -> tokio::sync::watch::Receiver<Option<ShutdownReceipt>> {
        if !self.started.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let rt = Arc::clone(rt);
            let tx = self.result.clone();
            let watched = self.result.subscribe();
            let ending = Arc::clone(&self.ending);
            // the stop's own bound: its settle, then each module's drain, save and join phase
            let receipt_due = settle + SHUTDOWN_PHASE * 3;
            // Detached ON PURPOSE: this is the task whose whole point is that no
            // connection owns it. A socket handler is cancelled when its client
            // goes away, and a shutdown cancelled after ingress closed leaves the
            // node refusing work with nothing saved.
            tokio::spawn(async move {
                let stop = async move {
                    // In THIS task, never a connection's: the settle closes the turn
                    // door, and a door closed by a handler whose client went away
                    // would leave every citizen refusing work with no stop behind it.
                    // Every participant runs on every path, the signal's too: a zero cap gives the
                    // turns no time, but never skips a participant that ends on events (the page
                    // checkpoint), so a SIGTERM saves every resident as a stop does (Codex on #6042).
                    let custody = crate::runtime::extensions::settle_before_stop(settle).await;
                    let mut receipt = rt.shutdown().await;
                    receipt.custody = custody;
                    // send_replace, NEVER send: `send` returns Err and DROPS the value
                    // when the last receiver has gone — and the receiver that goes
                    // away is the disconnecting CLI, so `send` loses the terminal
                    // receipt in precisely the case this design exists for. A later
                    // subscriber would then wait forever on a `None` that never
                    // changes.
                    let _ = tx.send_replace(Some(receipt));
                };
                // watched from the beginning, in the same task, so a stop that never publishes is
                // named too (card db28fd39)
                let (_, _ended) = tokio::join!(stop, see_stop_end(watched, receipt_due, ending.as_ref()));
            });
        }
        self.result.subscribe()
    }
}

/// The process owner, installed with the runtime and the process's ending
/// ([`install_signal_shutdown`]); observers receive an owned watch handle.
pub(in crate::runtime::runtime) static SHUTDOWN: std::sync::OnceLock<ShutdownOperation> = std::sync::OnceLock::new();

pub(in crate::runtime::runtime) fn process_shutdown() -> Result<&'static ShutdownOperation, ShutdownUnavailable> {
    SHUTDOWN.get().ok_or(ShutdownUnavailable)
}

/// START the node's shutdown if it has not started, and hand back a view of its result.
///
/// Delegates to the process's single [`ShutdownOperation`]. See that type for why the
/// operation is owned rather than free-standing.
pub fn begin_shutdown(rt: &Arc<Runtime>, settle: std::time::Duration) -> Result<tokio::sync::watch::Receiver<Option<ShutdownReceipt>>, ShutdownUnavailable> {
    Ok(process_shutdown()?.begin(rt, settle))
}

/// Observe the retained terminal receipt without starting a shutdown. `None` before any shutdown
/// began, or before the process installed its owner.
pub fn shutdown_receipt() -> Option<ShutdownReceipt> {
    let op = SHUTDOWN.get()?;
    op.result.borrow().clone()
}

/// Wait for the shutdown to finish, up to `budget`.
///
/// `None` means it is still running — NOT that it failed and not that state is durable.
/// The distinction matters to the caller's exit code: a stop we stopped waiting for is
/// unknown, and unknown is not success.
pub async fn await_shutdown(
    mut rx: tokio::sync::watch::Receiver<Option<ShutdownReceipt>>,
    budget: std::time::Duration,
) -> Option<ShutdownReceipt> {
    if let Some(r) = rx.borrow_and_update().clone() {
        return Some(r);
    }
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        match tokio::time::timeout_at(deadline, rx.changed()).await {
            Ok(Ok(())) => {
                if let Some(r) = rx.borrow_and_update().clone() {
                    return Some(r);
                }
                // A change that is still `None`: keep waiting.
            }
            // THE SENDER IS GONE. `changed()` returns `Err(RecvError)` immediately and
            // forever once the owner drops, so testing only for the TIMEOUT spun this loop
            // at full speed until the deadline — burning a core for the whole budget on
            // the one path where nothing can ever arrive. Found in source review by Astra.
            Ok(Err(_)) => return None,
            // Budget spent. The operation is still running, un-cancelled; unknown is not
            // failure and not success.
            Err(_) => return None,
        }
    }
}

/// Shutdown cannot begin before the process has installed its runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("runtime is not installed; shutdown cannot establish durable state")]
pub struct ShutdownUnavailable;
