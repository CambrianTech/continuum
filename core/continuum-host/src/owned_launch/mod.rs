//! A command run as a tree its launcher owns, its outputs where the caller says (card dd66e5e0). What
//! differs by OS is what ties the tree to its owner. Windows assigns the child to a kill-on-close job before
//! its first instruction, so cancelling the launcher ends the whole tree (bash, cargo and rustc together:
//! killing only the installer left orphan compilers on the 5090, 2026-10-01), and the child inherits only the
//! handles named here. Unix runs it as this process's child, in this process's group, and ends that child (not what the
//! child itself started) when its owner lets it go.
//!
//! A launch's environment is never formatted, logged or probed here: a value can be a credential (GH_TOKEN
//! and HF_TOKEN reached a failed build's output through `Command`'s own Debug on the M5, 2026-11-28, card
//! 6d377bf1). A caller that names a launch names its environment's keys, never their values.

use std::fs::File;
use std::io;
use std::process::{Command, ExitStatus};

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The Windows launcher's own surface (detached and owned spawns with explicit handles), for its callers
/// still moving onto [`launch`] (card dd66e5e0).
#[cfg(windows)]
pub use os::{spawn_logged, spawn_owned_logged, LaunchedCore, OwnedProcessTree};

/// Where a launch's two outputs go.
pub enum Outputs {
    /// Files the caller opened (a log), the same file twice when both outputs share it.
    Files { stdout: File, stderr: File },
    /// This process's own stdout and stderr.
    Inherited,
}

/// A launched tree. Awaited for its exit; dropped before it exits, it is ended: the whole
/// tree on Windows, the launched process on Unix.
pub struct OwnedTree(os::Tree);

impl OwnedTree {
    /// The launched process's id.
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Its exit, as the kernel delivers it (never a liveness poll).
    pub async fn wait(self) -> io::Result<ExitStatus> {
        self.0.wait().await
    }
}

/// Launch `command` as an owned tree with its outputs at `outputs`, with no window where the OS has one. The
/// command's program, arguments, environment and directory are the caller's; its stdin is never the
/// launcher's.
pub fn launch(command: &mut Command, outputs: Outputs) -> io::Result<OwnedTree> {
    os::launch(command, outputs).map(OwnedTree)
}
