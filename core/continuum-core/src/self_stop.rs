//! This core stopping itself with its state saved: one owner of the sequence, because the copy that
//! skipped it lost every mind. The memory guard ended the process directly (`self_exit::end`), so
//! no module saved, and on the 5090 (2026-12-11 01:49Z, RSS 42,794 MiB) both residents started cold:
//! "unified KV file absent or wrong length".
//!
//! Every self-chosen end goes through here: an OS stop edge, the memory guard, the operator's
//! shutdown commit. The save is the kernel's one idempotent shutdown operation
//! (`runtime::run_signal_shutdown`: every module saves and joins in parallel under its own bound,
//! and a second caller joins the operation already running), then the sentinels (children, not
//! modules), then the exit that runs no destructor.

use continuum_host::self_exit::{self, Cause};

const PROCESS: &str = "continuum-core";

/// Save and join every module, then end. For a cause that arrives with nothing saved yet.
pub async fn save_then_end(cause: Cause<'_>) -> ! {
    crate::runtime::run_signal_shutdown().await;
    end_saved(cause)
}

/// End a core whose modules have already saved (the operator's commit holds their receipt).
pub fn end_saved(cause: Cause<'_>) -> ! {
    continuum_sentinel::shutdown_all_sentinels();
    self_exit::end(PROCESS, cause)
}
