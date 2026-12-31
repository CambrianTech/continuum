//! Who is using a cargo tree, and the one eviction that may take it (card ab539e70).
//!
//! The registry already counts every command writing into a tree ([`super::RootLease`], kept until its child's
//! exit is confirmed). Two more facts live beside that count, under the same lock, so one decision covers all
//! three and nothing checks first and deletes after:
//!
//! - a **workspace's use** (`State::workspaces`, workspace root -> its open hands and the trees it built into):
//!   from the first command of that workspace that built into a tree until the workspace's last hands are
//!   released. Only an open workspace holds: a child that ends after its workspace was released adds nothing. A build's output belongs to the work it was made for,
//!   which outlasts the command: on the M5 (2026-12-30) the pool declined while cargo held its lock at
//!   09:03:32Z, 09:13:32Z and 10:03:31Z and freed the whole tree at 09:06:43Z, 09:17:28Z and 10:05:23Z, each
//!   time between a resident's build and the command that would have run it, and she built from cmake again;
//! - the **eviction**, exclusive: granted only while no command and no workspace holds the tree, and while it
//!   is held a writer waits for its end, which the eviction publishes when it drops.
//!
//! Cargo's own lock files still guard writers this process did not start (the pool takes them as before).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use parking_lot::Mutex;

use super::{CargoAdmission, Registry, RootLease, State};

/// When a tree was last built into: the newest change of any profile's `deps`, where every compile renames its
/// output into place. Measured (cargo 1.9x, 2026-12-30, one crate): `deps` moved on a first check, a check after
/// an edit, a test and a test after an edit, and stood still on a fresh check and a fresh test; the profile
/// directory itself stood still on a check after an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BuildStamp(Option<SystemTime>);

impl BuildStamp {
    /// Read from the tree as it is now. A tree with no profile yet has never been built into.
    pub async fn read(tree: &Path) -> Self {
        let Ok(mut profiles) = tokio::fs::read_dir(tree).await else { return Self(None) };
        let mut newest = None;
        while let Ok(Some(profile)) = profiles.next_entry().await {
            let Ok(deps) = tokio::fs::symlink_metadata(profile.path().join("deps")).await else { continue };
            if let (true, Ok(at)) = (deps.is_dir(), deps.modified()) {
                newest = newest.max(Some(at));
            }
        }
        Self(newest)
    }
}

impl CargoAdmission {
    /// A shell command of `workspace` ended. Called while the command's own hold (`self`) is alive, so no eviction
    /// is granted between that hold and the workspace's. The tree is the workspace's if it was built into while
    /// the command ran; a command that built nothing changes nothing (every shell command is admitted to the
    /// shared tree). The stamp is the tree's, not the command's: a command overlapping another workspace's build
    /// is credited too (it holds more, never less), and a build that found everything fresh is not seen.
    pub async fn finished_for(&self, workspace: &Path) {
        if BuildStamp::read(&self.lease.path).await > self.before {
            self.built_for(workspace);
        }
    }

    /// A cargo invocation of `workspace` ended (`code/cargo`): the tree is the workspace's whether or not anything
    /// was compiled, since a build that found everything fresh uses the tree as much as one that wrote it.
    pub fn built_for(&self, workspace: &Path) {
        if let Some(open) = self.lease.state.lock().workspaces.get_mut(workspace) {
            open.trees.insert(self.lease.path.clone());
        }
    }
}

/// An open workspace: how many hands are open on it, and the trees its builds hold.
#[derive(Default)]
pub(super) struct OpenWorkspace {
    hands: usize,
    trees: std::collections::HashSet<PathBuf>,
}

/// Who holds a tree an eviction asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeHeld {
    /// Commands writing into it whose exit is not confirmed.
    pub commands: usize,
    /// Workspaces whose builds it holds.
    pub workspaces: usize,
}

/// The one eviction of a tree: a writer to it waits until this drops.
pub struct Evicting {
    state: Arc<Mutex<State>>,
    path: PathBuf,
}

impl std::fmt::Debug for Evicting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CargoTreeEvicting").field(&self.path).finish()
    }
}

impl Drop for Evicting {
    fn drop(&mut self) {
        let ended = {
            let mut state = self.state.lock();
            state.evicting.remove(&self.path);
            state.eviction_ended.clone()
        };
        ended.notify_waiters(); // published outside the lock; a waiter registered before it rechecks under the lock
    }
}

impl Registry {
    /// The eviction of `tree`, or who holds it. One lock decides: a holder counted here was admitted before the
    /// grant, and a writer arriving after it waits ([`Registry::writer`]).
    pub(super) fn evicting(&self, tree: &Path) -> Result<Evicting, TreeHeld> {
        let mut state = self.0.lock();
        let held = TreeHeld {
            commands: state.active.get(tree).copied().unwrap_or(0), // unwrap_or: no entry is no command
            workspaces: state.workspaces.values().filter(|open| open.trees.contains(tree)).count(),
        };
        if held.commands > 0 || held.workspaces > 0 || !state.evicting.insert(tree.to_path_buf()) {
            return Err(held);
        }
        Ok(Evicting { state: self.0.clone(), path: tree.to_path_buf() })
    }

    /// Hands opened on `workspace`: from now a build of its commands holds its tree.
    pub(super) fn workspace_opened(&self, workspace: &Path) {
        self.0.lock().workspaces.entry(workspace.to_path_buf()).or_default().hands += 1;
    }

    /// Hands on `workspace` were released. With its last hands its builds hold no tree any more, and a child of
    /// it still running keeps only its own hold: it finds no open workspace to record into.
    pub(super) fn workspace_released(&self, workspace: &Path) {
        let mut state = self.0.lock();
        let Some(open) = state.workspaces.get_mut(workspace) else { return };
        open.hands -= 1;
        if open.hands == 0 {
            state.workspaces.remove(workspace);
        }
    }
}

impl Registry {
    /// A writer's hold on `tree`, taken once no eviction of it is in flight. The waiter registers before it reads
    /// the state, so an eviction ending between the read and the wait is not missed.
    pub(super) async fn writer(&self, tree: &Path) -> Arc<RootLease> {
        let ended = self.0.lock().eviction_ended.clone();
        loop {
            let published = ended.notified();
            tokio::pin!(published);
            published.as_mut().enable();
            {
                let mut state = self.0.lock();
                if !state.evicting.contains(tree) {
                    *state.active.entry(tree.to_path_buf()).or_default() += 1;
                    return Arc::new(RootLease { state: self.0.clone(), path: tree.to_path_buf() });
                }
            }
            published.await;
        }
    }
}

/// A writer admitted to `tree` by the fixture registry, with no path policy: for tests of what holds a tree.
#[cfg(any(test, feature = "test-fixtures"))]
pub async fn admit_fixture_writer(tree: &Path) -> CargoAdmission {
    let registry = super::writer_registry().expect("prepare_writer_fixture ran first"); // expect: a fixture with no registry is a test defect
    let lease = registry.admit_within(tree, super::ADMISSION_BOUND).await.expect("the fixture tree is admitted"); // expect: fixture only
    CargoAdmission { grant: None, before: BuildStamp::read(&lease.path).await, lease }
}

/// Who holds `tree` in the fixture registry now, `None` when nobody does: for tests of a holder's lifetime.
#[cfg(any(test, feature = "test-fixtures"))]
pub fn fixture_tree_held(tree: &Path) -> Option<TreeHeld> {
    let registry = super::writer_registry().expect("prepare_writer_fixture ran first"); // expect: a fixture with no registry is a test defect
    registry.evicting(tree).err()
}
