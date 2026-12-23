//! What the checkout pools share: git asked with a bound, and the checkouts under a root by last touch.
//!
//! This module once also took "declared build output" from idle checkouts: every directory a checkout's
//! own `.gitignore` ignores. That is not a statement that a directory can be made again. A `.private/`
//! of notes is ignored too, and so is a resident's `.airc/` state in her card checkout (the M5,
//! 2026-12-23: `~/.airc/worktrees/1c84a626/.airc/` was a candidate the moment its root looked idle).
//! Idle was the checkout root's mtime, which a build or an edit below it does not move, and an
//! unreadable time counted as idle (Codex on #6533). The rung is gone until an owner can say, per
//! directory, that it is disposable and nobody is using it (card 8f4d85b9).

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::bounded_command;

// derived-or-floor: a local git status or listing on one checkout; the bound keeps a wedged git from stalling relief
const GIT_BOUND: Duration = Duration::from_secs(10);

pub(super) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let dir = dir.to_str()?; // a non-UTF-8 path is never judged safe to change
    let mut all = vec!["-C", dir];
    all.extend_from_slice(args);
    bounded_command::probe("git", &all, GIT_BOUND).stdout_if_ok().map(|out| out.trim().to_owned())
}

/// The checkouts under `root`, by path. Their bytes are the scanner's: walking every checkout's tree
/// to size it was most of a 20 s relief pass that removed nothing (the M5, 2026-11-23).
pub(super) fn checkouts(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(root).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    out.sort();
    out
}
