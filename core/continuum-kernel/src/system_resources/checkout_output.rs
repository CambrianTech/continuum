//! The build output an agent's checkout holds: what its own project declares it regenerates.
//!
//! A checkout's project names its output in its own `.gitignore` files (`node_modules/`, `target/`,
//! `dist/`, `.venv/`, whatever the toolchain): that declaration, not a list of names, is the rule, so
//! it holds for every language. Git's other excludes (`info/exclude`, the user's global ignore file)
//! are where tools keep local state (airc's `.airc/` identity and store), and ignored FILES (`.env`)
//! are never taken: only the directories the project declares. The M5, 2026-12-16: 8.3 GB of
//! `node_modules`, `.venv`, `dist` and `target` sat in idle agent checkouts no pool could shed, while
//! the volume reached 478 MB free.
//!
//! The first rung of airc's checkout pool, and all the development worktree pool does: an idle checkout
//! gives its declared output back; its tracked files, commits and tool state stay.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::bounded_command;
use super::disk_reporters::dir_size_bytes;

/// How long a checkout must sit untouched before its output, or the checkout itself, is a candidate.
/// An agent at work touches its checkout (builds, edits, git) many times a day; a day untouched is a
/// branch it has left.
pub(super) const IDLE: Duration = Duration::from_secs(24 * 3600);

// derived-or-floor: a local git status or listing on one checkout; the bound keeps a wedged git from stalling relief
const GIT_BOUND: Duration = Duration::from_secs(10);

pub(super) fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let dir = dir.to_str()?; // a non-UTF-8 path is never judged safe to change
    let mut all = vec!["-C", dir];
    all.extend_from_slice(args);
    bounded_command::probe("git", &all, GIT_BOUND).stdout_if_ok().map(|out| out.trim().to_owned())
}

/// Whether a checkout last touched at `touched` is idle at `now`.
pub(super) fn idle(now: SystemTime, touched: SystemTime) -> bool {
    now.duration_since(touched).is_ok_and(|untouched| untouched >= IDLE) // a time in the future is recent
}

/// The checkouts under `root`, least recently touched first. Their bytes are measured only for what is
/// actually taken: walking every checkout's tree to size it was most of a 20 s relief pass that
/// removed nothing (the M5, 2026-11-23).
pub(super) fn checkouts_by_touch(root: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut out: Vec<(PathBuf, SystemTime)> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let path = entry.path();
            let touched = entry.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH); // unwrap_or: an unreadable time sorts first, and every rung's idle check still guards it
            (path, touched)
        })
        .collect();
    out.sort_by_key(|(_, touched)| *touched);
    out
}

/// The directories `checkout`'s own `.gitignore` files ignore, outermost only. An unreadable listing
/// is no output: nothing is taken on a guess.
pub(super) fn declared_output(checkout: &Path) -> Vec<PathBuf> {
    let Some(listing) = git(checkout, &["ls-files", "--others", "--ignored", "--exclude-per-directory=.gitignore", "--directory", "-z"]) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = listing.split('\0').filter_map(|entry| entry.strip_suffix('/')).map(|dir| checkout.join(dir)).collect();
    // Path order is by component, so a directory sorts directly before everything inside it.
    dirs.sort();
    let mut outer: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if !outer.last().is_some_and(|parent| dir.starts_with(parent)) {
            outer.push(dir);
        }
    }
    outer
}

/// Take the declared output of idle checkouts, least recently touched first, until `want` bytes are
/// back; the bytes taken.
pub(super) fn shed_idle_output(checkouts: &[(PathBuf, SystemTime)], now: SystemTime, want: u64) -> u64 {
    let mut freed = 0u64;
    for (checkout, touched) in checkouts.iter().filter(|(_, touched)| idle(now, *touched)) {
        for dir in declared_output(checkout) {
            if freed >= want {
                return freed;
            }
            let bytes = dir_size_bytes(&dir);
            match std::fs::remove_dir_all(&dir) {
                Ok(()) => {
                    freed = freed.saturating_add(bytes);
                    continuum_base::probe!(class = "disk.checkout.output_shed", checkout = %checkout.display(), dir = %dir.display(), bytes, idle_since = ?touched, "an idle checkout gave back output its project declares it regenerates");
                }
                Err(error) => {
                    continuum_base::probe!(class = "disk.checkout.output_kept", dir = %dir.display(), error = %error, "declared output could not be removed; it stays");
                }
            }
        }
    }
    freed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs").status.success(); // expect: the test needs git
        assert!(ok, "git {args:?}");
    }

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dirs"); // expect: test fixture
        std::fs::write(path, vec![b'x'; bytes]).expect("write"); // expect: test fixture
    }

    // what this catches: the M5, 2026-12-16: 8.3 GB of node_modules, .venv, dist and target in idle
    // agent checkouts that no pool could shed. An idle checkout gives back exactly the directories its
    // project's .gitignore declares; a tool's state ignored elsewhere (airc's identity under
    // info/exclude), an ignored file (.env), tracked files, and a checkout touched within IDLE stay.
    #[test]
    fn an_idle_checkout_gives_back_only_what_its_project_declares_it_regenerates() {
        let root = tempfile::tempdir().expect("root"); // expect: test fixture
        let checkout = root.path().join("card");
        std::fs::create_dir_all(&checkout).expect("checkout"); // expect: test fixture
        run(&checkout, &["init", "-q"]);
        std::fs::write(checkout.join(".gitignore"), "node_modules/\nbuild/\n.env\n").expect("gitignore"); // expect: test fixture
        write(&checkout.join("src/main.rs"), 10);
        run(&checkout, &["add", "-A"]);
        run(&checkout, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "tracked"]);
        std::fs::write(checkout.join(".git/info/exclude"), ".airc/\n").expect("exclude"); // expect: test fixture
        write(&checkout.join("node_modules/pkg/index.js"), 300);
        write(&checkout.join("build/out/app"), 200);
        write(&checkout.join(".airc/identity.key"), 32);
        write(&checkout.join(".env"), 16);

        let now = SystemTime::now();
        let fresh = [(checkout.clone(), now)];
        assert_eq!(shed_idle_output(&fresh, now, u64::MAX), 0, "a checkout touched within IDLE keeps everything");
        assert!(checkout.join("node_modules").is_dir());

        let idle_since = now - IDLE - Duration::from_secs(1);
        assert_eq!(shed_idle_output(&[(checkout.clone(), idle_since)], now, u64::MAX), 500, "both declared directories, measured");
        assert!(!checkout.join("node_modules").exists() && !checkout.join("build").exists());
        assert!(checkout.join(".airc/identity.key").is_file(), "a tool's state excluded outside the project's .gitignore stays");
        assert!(checkout.join(".env").is_file(), "an ignored file is never output");
        assert!(checkout.join("src/main.rs").is_file(), "tracked work stays");
    }
}
