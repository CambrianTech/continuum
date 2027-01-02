//! The one place async code reaches the runtime's blocking pool for file work.
//!
//! File IO (a checkpoint, a signed record's lock-read-verify-append-sync, a checkout read) never runs on an
//! async worker: it blocks the thread every other task on it needs. It runs here, on a blocking worker, and the
//! caller awaits the whole of it as one step. This sits beside [`crate::durable`] because that is the work it
//! carries; a crate above reaches it without an import across its own modules.

/// The work did not come back: it panicked, or the runtime is shutting down and dropped it.
#[derive(Debug, thiserror::Error)]
#[error("{what} did not finish on its blocking worker: {why}")]
pub struct WorkerLost {
    /// What was being done, as the caller named it.
    pub what: &'static str,
    #[source]
    why: tokio::task::JoinError,
}

impl WorkerLost {
    /// The work itself panicked (the other case is a runtime that shut down under it).
    pub fn panicked(&self) -> bool {
        self.why.is_panic()
    }
}

/// Run `work` on a blocking worker and await its result. `what` names it in the one failure there is.
pub async fn on_blocking_worker<R: Send + 'static>(what: &'static str, work: impl FnOnce() -> R + Send + 'static) -> Result<R, WorkerLost> {
    tokio::task::spawn_blocking(work).await.map_err(|why| WorkerLost { what, why })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: work that runs on the async worker it was called from (the thread every other task
    // needs), and a panic in the work surfacing as anything but a named, typed loss the caller can match.
    #[tokio::test(flavor = "current_thread")]
    async fn the_work_runs_off_the_async_worker_and_a_panic_is_a_named_loss() {
        let here = std::thread::current().id();
        let there = on_blocking_worker("a thread id", || std::thread::current().id()).await;
        assert!(matches!(there, Ok(there) if there != here));
        let lost: Result<(), WorkerLost> = on_blocking_worker("a panic", || panic!("the work fails")).await;
        assert!(matches!(lost, Err(lost) if lost.panicked() && lost.what == "a panic"));
    }
}
