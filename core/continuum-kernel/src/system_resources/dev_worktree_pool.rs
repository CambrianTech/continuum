//! The development worktrees under the continuum home (`<home>/worktrees`, one checkout per branch an
//! agent works on): a disk pool that gives back the build output of idle checkouts when their volume
//! needs room ([`super::checkout_output`]). The checkouts themselves stay.
//!
//! A worktree here is made by hand (`git worktree add`, by a person or an agent), and nothing records
//! who made it or whether they are done with it. An idle timestamp and a path are not that record.
//! This pool once also removed "finished" worktrees on git's facts (clean, pushed, not borrowed from,
//! idle). On this repository it never removed one: git refuses, unforced, any worktree whose index
//! holds a submodule (the M5, 2026-12-23: 0 removed, one candidate refused 33 times). Forcing it meant
//! re-deriving every fact git's own check guards, and each attempt missed some (a failed enumeration
//! read as safe, `submodule.<name>.ignore` hiding work, stores of deinitialized submodules: Codex on
//! #6531). So the pool removes nothing it did not make. Removing a worktree belongs to the lifecycle
//! owner that created it and recorded that (card 5b3cd1be).
//!
//! One full pass per measurement ([`super::settled`]).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use super::checkout_output::{checkouts_by_touch, shed_idle_output};
use super::disk_reporters::TrackedDir;
use crate::paging::pool::{Recovery, ResourcePool, ResourcePoolEntry};

pub struct DevWorktreePool {
    tracked: Arc<TrackedDir>,
    tier: String,
    /// The observation of the worktrees at which a pass found nothing more to give.
    settled: super::settled::Settled,
}

impl DevWorktreePool {
    pub fn new(tracked: Arc<TrackedDir>) -> Self {
        let tier = format!("disk-{}", tracked.name());
        Self { tracked, tier, settled: super::settled::Settled::open() }
    }
}

impl ResourcePool for DevWorktreePool {
    fn root(&self) -> Option<PathBuf> {
        Some(self.tracked.path().to_path_buf())
    }

    fn tier_name(&self) -> &str {
        &self.tier
    }

    /// No budget of its own: relief asks it by its volume's pressure.
    fn capacity_bytes(&self) -> u64 {
        0
    }

    fn usage_bytes(&self) -> u64 {
        self.tracked.bytes()
    }

    /// It frees only build output a checkout's own project declares it regenerates.
    fn recovery(&self) -> Recovery {
        Recovery::Remade
    }

    /// The declared output of idle checkouts, least recently touched first. A pass that came up short
    /// repeats to the same answer until the scanner observes the worktrees again, so it is not repeated.
    fn evict_at_least(&self, want_bytes: u64) -> u64 {
        let observation = self.tracked.observation();
        if self.settled.at(observation) {
            return 0;
        }
        let freed = shed_idle_output(&checkouts_by_touch(self.tracked.path()), SystemTime::now(), want_bytes);
        if freed > 0 {
            self.tracked.record_freed(freed);
        }
        if freed < want_bytes {
            self.settled.settle(observation);
        }
        freed
    }

    fn snapshot(&self) -> Vec<ResourcePoolEntry> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::checkout_output::IDLE;
    use std::path::Path;
    use std::time::Duration;

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs").status.success(); // expect: the test needs git
        assert!(ok, "git {args:?}");
    }

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs");
        std::fs::write(path, vec![b'x'; bytes]).expect("write");
    }

    // what this catches (Codex on #6531, card 5b3cd1be; and card f8a71b84): the pool takes from a
    // hand-made worktree only the build output its project declares, and only once it is idle. The
    // worktree that by every fact the old pool read was "finished" (clean, pushed, idle) is still a
    // worktree afterwards, with its tracked files, its untracked notes and its ignored file. And a
    // pass that came up short is not repeated until the worktrees are observed again (the M5,
    // 2026-12-23: 91 asks in 54 minutes, 3.3 s of git reads each, for 0 bytes).
    #[test]
    fn an_idle_hand_made_worktree_gives_its_declared_output_once_per_observation_and_stays() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path().canonicalize().expect("the fixture root resolves");
        let (origin, main, worktrees) = (root.join("origin.git"), root.join("main"), root.join("worktrees"));
        run(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        run(&root, &["clone", "-q", origin.to_str().unwrap(), main.to_str().unwrap()]);
        std::fs::write(main.join(".gitignore"), "target/\n.env\n").expect("gitignore");
        write(&main.join("src/lib.rs"), 10);
        run(&main, &["add", "-A"]);
        run(&main, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "one"]);
        run(&main, &["push", "-q", "origin", "HEAD:main"]);
        let finished = worktrees.join("finished");
        run(&main, &["worktree", "add", "-q", "--detach", finished.to_str().unwrap(), "HEAD"]);
        write(&finished.join("target/debug/out.rlib"), 4000);
        write(&finished.join("notes.txt"), 20);
        write(&finished.join(".env"), 16);
        let tracked = TrackedDir::new("worktrees", worktrees);
        tracked.set_bytes(4046);
        let pool = DevWorktreePool::new(Arc::clone(&tracked));

        assert_eq!(pool.evict_at_least(u64::MAX), 0, "touched a moment ago: nothing is taken");
        // It goes idle, and nothing has observed the worktrees since.
        let long_ago = SystemTime::now() - IDLE - Duration::from_secs(60);
        // By path: Windows refuses to open a directory as a file (Codex on #6531, PermissionDenied).
        filetime::set_file_mtime(&finished, filetime::FileTime::from_system_time(long_ago)).expect("the fixture ages its worktree");
        assert_eq!(pool.evict_at_least(u64::MAX), 0, "the same observation: the pass is not repeated");
        assert!(finished.join("target/debug/out.rlib").exists());

        tracked.set_bytes(4046);
        assert_eq!(pool.evict_at_least(u64::MAX), 4000, "observed again, the idle worktree gives its declared output");
        assert_eq!(tracked.bytes(), 46, "and the shared measurement says so");
        assert!(!finished.join("target").exists());
        for kept in ["src/lib.rs", "notes.txt", ".env", ".git"] {
            assert!(finished.join(kept).exists(), "{kept} stays: the worktree is not the pool's to remove");
        }
        let listed = std::process::Command::new("git").arg("-C").arg(&main).args(["worktree", "list", "--porcelain"]).output().expect("git runs");
        assert!(String::from_utf8_lossy(&listed.stdout).contains("worktrees/finished"), "git still lists it");
    }
}
