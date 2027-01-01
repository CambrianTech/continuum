//! The one place this crate's async code reaches tokio's blocking pool. A leaf on purpose — it
//! imports nothing from `crate::` and sits unplaced in the ring table, so both of its callers
//! (`persona`, ring 2; `modules`, ring 3) reach it without an upward import and without adding a
//! module edge that could close a cycle (card a83f3ad1: v4 called the copy out of `modules` from
//! `persona`, which rose both ratchets — upward_imports and modules_in_cycles).

/// What the callers read and write (residents' checkpoints, held-claim commit evidence) is file
/// IO: it runs on a blocking worker, never an async one, through this one place.
pub(crate) async fn on_blocking_worker<R: Send + 'static>(what: &str, work: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| format!("{what} task failed: {error}"))
}
