//! A begun shutdown ends (card db28fd39).
//!
//! `system/shutdown` drains, saves and joins every module and then leaves the process alive, so its
//! receipt can reach the caller before the process goes: the stopping CLI ends it, by
//! `system/shutdown-commit` or by its kill. A caller lost after the drain left a core that answered
//! ping and served nothing, every module's drain being one-way (the M5, 2026-12-02: drained at
//! 13:16:12Z, still alive at 15:27Z, its residents idle for two hours). So the operation watches its
//! own end, from the moment it begins:
//! - a receipt overdue past the stop's own bounds names the step it waits on, and never exits;
//! - a durable receipt nobody ended within the caller's whole window exits, as its commit would have;
//! - a receipt that is not durable never exits: state nothing saved lives only in this process, and
//!   the operator's preserve-and-adopt path keeps it (Codex on db28fd39).

use super::*;

/// How long a stopping caller waits on each step that ends the core: its commit's reply, and then the
/// process leaving the table (`continuum stop`, `commit_graceful_shutdown`). One owner, read by both.
// event-exempt: the stopping CLI, a remote that may never answer; this is the length of its own wait,
// and the core's window after a published receipt is built from it
pub const TEARDOWN_EXIT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// Past this, after the receipt is published, no live caller can still be ending the core: its commit
/// wait and then its exit wait, each [`TEARDOWN_EXIT_DEADLINE`].
pub fn caller_window() -> std::time::Duration {
    TEARDOWN_EXIT_DEADLINE * 2
}

/// How the process ends a durable stop nobody ended: the core's `_exit`, or a test's recorder.
pub trait Ending: Send + Sync {
    fn exit(&self);
}

/// How a stop's end was seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopEnd {
    /// A durable receipt nobody ended: the process was told to exit.
    Exited,
    /// A receipt that is not durable: the core stays for an operator to preserve.
    HeldUnsaved,
    /// The operation's owner went away before publishing: nothing to end.
    NoReceipt,
}

/// Watch one shutdown's receipt from its beginning and end the stop if nobody does. `receipt_due` is
/// the stop's own bound (its settle and the runtime's phases): past it the wait is named, never cut.
pub(super) async fn see_stop_end(
    mut receipt: tokio::sync::watch::Receiver<Option<ShutdownReceipt>>,
    receipt_due: std::time::Duration,
    ending: &dyn Ending,
) -> StopEnd {
    // event-exempt: a settle participant that ends only on its own events (the page checkpoint); this
    // bound names the step loudly and the wait goes on, so it never decides the stop's flow
    if tokio::time::timeout(receipt_due, receipt.wait_for(Option::is_some)).await.is_err() {
        let step = crate::runtime::extensions::settling().unwrap_or("the module phases"); // None: no settle participant is running, so the stop waits in its module phases
        continuum_base::probe!(class = "shutdown.receipt_overdue", step, due_s = receipt_due.as_secs(),
            "a begun shutdown has published no receipt within its own bounds; it is still waiting, and will not exit without one");
    }
    let durable = match receipt.wait_for(Option::is_some).await {
        Ok(published) => published.as_ref().map(ShutdownReceipt::state_is_durable),
        Err(_) => None,
    };
    let Some(durable) = durable else { return StopEnd::NoReceipt };
    // event-exempt: the stopping CLI, which may die between its drain and its commit; its commit's
    // _exit and its kill are the events that end the process first, and this window is its own
    tokio::time::sleep(caller_window()).await;
    if durable {
        continuum_base::probe!(class = "shutdown.ended_unanswered", waited_s = caller_window().as_secs(),
            "no caller committed or tore down this drained core within its window; every module saved, so it exits");
        ending.exit();
        StopEnd::Exited
    } else {
        continuum_base::probe!(class = "shutdown.held_unsaved", waited_s = caller_window().as_secs(),
            "no caller ended this drained core, and state nothing saved lives only in it; it stays for an operator to preserve");
        StopEnd::HeldUnsaved
    }
}

/// An ending that counts its exits, for the in-process tests: they never end their own process.
#[cfg(test)]
#[derive(Default)]
pub(super) struct ExitsCounted(pub(super) std::sync::atomic::AtomicU32);

#[cfg(test)]
impl Ending for ExitsCounted {
    fn exit(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{CustodyState, SettledCustody, SettledProcess};
    use std::sync::atomic::Ordering;

    fn exits(ending: &ExitsCounted) -> u32 {
        ending.0.load(Ordering::SeqCst)
    }

    /// Move the paused clock by `by` and let every task it woke run: the tests read the clock's
    /// events, never elapsed time.
    async fn pass(by: std::time::Duration) {
        tokio::time::advance(by).await;
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }

    // what this catches (the M5, 2026-12-02, card db28fd39): a durable stop whose caller was lost
    // after the drain stayed alive and drained for two hours. Through the real operation over a real
    // runtime: nothing exits inside the caller's window, and exactly one exit follows it.
    #[tokio::test(start_paused = true)]
    async fn a_durable_stop_nobody_ended_exits_once_after_the_callers_window() {
        let ending = Arc::new(ExitsCounted::default());
        let op = ShutdownOperation::new(Arc::clone(&ending) as Arc<dyn Ending>);
        let mut receipt = op.begin(&Arc::new(Runtime::new()), std::time::Duration::ZERO);
        let durable = receipt.wait_for(Option::is_some).await.map(|r| r.as_ref().map(ShutdownReceipt::state_is_durable));
        assert_eq!(durable.ok().flatten(), Some(true), "a runtime with nothing unsaved stops durable");
        pass(caller_window() - std::time::Duration::from_secs(1)).await;
        assert_eq!(exits(&ending), 0, "inside the caller's window its commit or kill ends the core, never this");
        pass(std::time::Duration::from_secs(2)).await;
        assert_eq!(exits(&ending), 1, "past it, the stop ends itself");
        pass(caller_window()).await;
        assert_eq!(exits(&ending), 1, "once");
    }

    // what this catches (Codex on db28fd39): an exit on a receipt that is not durable destroys the
    // state only this process holds, which the operator's preserve-and-adopt path exists to keep.
    #[tokio::test(start_paused = true)]
    async fn a_stop_holding_unsaved_state_never_exits() {
        let ending = ExitsCounted::default();
        let retained = SettledCustody {
            participant: "page_io".into(),
            endpoint: "test://in-process".into(),
            process: Some(SettledProcess { pid: std::process::id(), started_s: 1 }),
            state: CustodyState::Retained,
        };
        let receipt = ShutdownReceipt { modules: Vec::new(), total_ms: 0, custody: vec![retained] };
        assert!(!receipt.state_is_durable());
        let (_owner, watched) = tokio::sync::watch::channel(Some(receipt));
        assert_eq!(see_stop_end(watched, std::time::Duration::ZERO, &ending).await, StopEnd::HeldUnsaved);
        assert_eq!(exits(&ending), 0, "held for the operator, never exited");
    }

    // what this catches (Codex on db28fd39): a watch armed only once a receipt exists never sees a
    // stop stalled before it (a settle participant that ends only on its own events). The watch is
    // named overdue and keeps waiting; with no receipt it never exits, however long it waits.
    #[tokio::test(start_paused = true)]
    async fn a_stop_that_never_publishes_never_exits() {
        let ending = Arc::new(ExitsCounted::default());
        let (_owner, watched) = tokio::sync::watch::channel(None);
        let due = std::time::Duration::from_secs(6);
        let watching = Arc::clone(&ending);
        let seen = tokio::spawn(async move { see_stop_end(watched, due, watching.as_ref()).await });
        pass(due + caller_window() * 4).await;
        assert!(!seen.is_finished(), "still waiting on the receipt, past its due and every caller window");
        assert_eq!(exits(&ending), 0);
        seen.abort();
    }

    // what this catches: an operation dropped before it published read as a durable stop to end.
    #[tokio::test(start_paused = true)]
    async fn an_owner_gone_before_publishing_ends_nothing() {
        let ending = ExitsCounted::default();
        let (owner, watched) = tokio::sync::watch::channel(None);
        drop(owner);
        assert_eq!(see_stop_end(watched, std::time::Duration::ZERO, &ending).await, StopEnd::NoReceipt);
        assert_eq!(exits(&ending), 0);
    }
}
