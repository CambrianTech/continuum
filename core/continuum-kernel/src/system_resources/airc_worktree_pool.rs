//! airc's card checkouts (`~/.airc/worktrees`, one per claimed card): a disk pool whose every removal
//! is airc's decision. 81 GB of them sat in no pool on the IntelMac (2026-11-24) while relief wanted
//! 74 GB and freed 67 KB.
//!
//! Whether a checkout is finished is a fact only airc holds: a clean, pushed checkout can still be a
//! claimed card or one in review (Codex, card 186ee967), and git's facts cannot tell. So the pool
//! asks airc's own drain, `airc work cleanup --force`, which removes only checkouts of Merged or
//! Closed cards and never a dirty, unpushed or unknown one. A card is known only to the scope that
//! subscribes to its room, the `.airc` of the checkout the worktree was cut from (with the account
//! home, every #continuum-dev card read as unknown and nothing was removable), so the drain runs once
//! per main checkout the worktrees name. Continuum never removes one itself, and takes nothing from
//! inside one: a directory her checkout's `.gitignore` ignores can be her notes or her `.airc` state
//! ([`super::checkouts`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::bounded_command::{capture, Captured};
use super::checkouts::{checkouts, git};
use super::disk_reporters::TrackedDir;
use continuum_machine::paging::pool::{ResourcePool, ResourcePoolEntry};

// event-exempt: airc's drain reads each card's PR from GitHub, which may never answer; the drain's
// exit is the event waited on, and an elapsed drain is reported as timed_out and frees nothing.
// derived-or-floor: a drain classifies a checkout in 0.2 s (4 in 0.8 s, the IntelMac 2026-11-24) to
// 0.6 s (508 in 302 s, the M5 2026-12-06, which a fixed 300 s bound cut off); 2 s each is over 3x the
// slowest measured.
const DRAIN_PER_CHECKOUT: Duration = Duration::from_secs(2);

pub struct AircWorktreePool {
    tracked: Arc<TrackedDir>,
    tier: String,
}

impl AircWorktreePool {
    pub fn new(tracked: Arc<TrackedDir>) -> Self {
        let tier = format!("disk-{}", tracked.name());
        Self { tracked, tier }
    }
}

/// The airc home of every main checkout `worktrees` were cut from: `<checkout>/.airc`, the scope
/// that subscribes to the rooms their cards live in. A checkout in the pool `root` is a card's own,
/// never a project's: a standalone clone (its objects borrowed from airc's mirror) names its own
/// `.airc`, which subscribes to no board, so its drain read every card as unknown and removed nothing
/// (the M5 2026-12-06: 311 such scopes, 5.5 min of CPU each, drained before the one project scope that
/// classifies the whole pool, clones included, in 5 min and found 114 finished).
fn scopes(root: &Path, worktrees: &[PathBuf]) -> BTreeSet<PathBuf> {
    worktrees
        .iter()
        .filter_map(|worktree| {
            let common = PathBuf::from(git(worktree, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
            Some(common.parent()?.join(".airc"))
        })
        .filter(|home| home.is_dir() && !within(root, home) && !in_a_git_dir(home))
        .collect()
}

/// Whether `home` lies inside a `.git` directory: a worktree cut from a submodule names its module's directory
/// there, which is no project's checkout. An `.airc` beside it subscribes to no board (the M5 2026-12-11: two
/// under `continuum/.git/modules/**/vendor`, each drained for 5 to 8 minutes every pass, every card unknown).
fn in_a_git_dir(home: &Path) -> bool {
    home.components().any(|part| part.as_os_str() == ".git")
}

/// Whether `path` lies in `root`, compared as the filesystem resolves both (git names a path its own
/// way: `C:/...` on Windows, through any symlink in `root`).
fn within(root: &Path, path: &Path) -> bool {
    match (root.canonicalize(), path.canonicalize()) {
        (Ok(root), Ok(path)) => path.starts_with(root),
        (Err(_), _) | (_, Err(_)) => false, // an unresolvable path is not shown to be in the pool
    }
}

/// This pool's receipt: the bytes of the checkouts measured before the drain that are gone after it.
/// Never the volume's gain, which another pool's removals move too (Codex on 186ee967).
fn removed(sized: &[(PathBuf, u64)]) -> u64 {
    sized.iter().filter(|(checkout, _)| !checkout.exists()).map(|(_, bytes)| bytes).sum()
}

impl ResourcePool for AircWorktreePool {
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

    /// airc's drain reads each card's pull request from GitHub: minutes, and not this pool's own.
    fn frees_by(&self) -> continuum_machine::paging::pool::FreesBy {
        continuum_machine::paging::pool::FreesBy::Drain
    }

    fn usage_bytes(&self) -> u64 {
        self.tracked.bytes()
    }

    /// One drain per scope. Each checkout's size is the scanner's, and the receipt is the ones that went.
    /// The want is not a bound here: airc drains every finished card it finds, and nothing else.
    fn evict_at_least(&self, _want_bytes: u64) -> u64 {
        // Nothing is taken from inside a checkout: only airc, which knows each card's state, removes one whole.
        let checkouts = checkouts(self.tracked.path());
        let homes = scopes(self.tracked.path(), &checkouts);
        if homes.is_empty() {
            return 0;
        }
        // The scanner's own sizes: walking every checkout here read 3.5 million entries a drain (the M5, 2026-12-17).
        // One too small to be measured apart is drained all the same; the scanner's next pass credits its room.
        let sized: Vec<(PathBuf, u64)> = checkouts.iter().filter_map(|checkout| Some((checkout.clone(), self.tracked.held(checkout)?))).collect();
        let bound = match u32::try_from(checkouts.len()) {
            Ok(count) => DRAIN_PER_CHECKOUT.saturating_mul(count),
            Err(_) => Duration::MAX, // more checkouts than a u32 counts: no bound shorter than their drain
        };
        for home in homes {
            let Some(home_arg) = home.to_str() else { continue }; // a non-UTF-8 home is never handed to airc
            // A drain that did not finish says why: its exit code and what it wrote last (the M5, 2026-12-28: four
            // drains answered only "failed" at High disk pressure, and nothing recorded the reason).
            let (outcome, code, said) = match capture("airc", &["work", "cleanup", "--force", "--home", home_arg], bound) {
                // A pass that finished says what it swept on its last stdout line (airc card b8945f5c: removed, kept by
                // reason, unjudged), so a drain that freed little is explained as well as one that failed.
                Captured::Exited { code: Some(0), stdout, .. } => ("ok", Some(0), last_lines(&stdout)),
                Captured::Exited { code, stderr, .. } => ("failed", code, last_lines(&stderr)),
                Captured::TimedOut => ("timed_out", None, String::new()),
                Captured::Unstartable { error } => ("unstartable", None, error),
            };
            continuum_base::probe!(class = "disk.airc_worktrees.drained", home = %home.display(), outcome, code = ?code, said = %said, "airc drained the checkouts of its finished cards");
        }
        // what went, whatever each drain answered: one cut off mid-pass has still removed what it took
        let freed = removed(&sized);
        if freed > 0 {
            self.tracked.record_freed(freed);
        }
        freed
    }

    fn snapshot(&self) -> Vec<ResourcePoolEntry> {
        Vec::new()
    }
}

/// The end of what a drain wrote: its last three lines, where a command says what it did or what stopped it.
fn last_lines(written: &str) -> String {
    let lines: Vec<&str> = written.lines().filter(|line| !line.trim().is_empty()).collect(); // cold: once per drain, minutes apart
    lines[lines.len().saturating_sub(3)..].join(" | ")
}

#[cfg(test)]
mod tests {
    use super::super::disk_reporters::dir_size_bytes;
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs").status.success(); // expect: the test needs git
        assert!(ok, "git {args:?}");
    }

    // what this catches: a failed drain whose reason is lost (the M5, 2026-12-28: "failed" four times, no cause). The
    // probe carries the end of what the command wrote, blank lines dropped, and nothing at all is still no panic.
    #[test]
    fn a_failed_drain_says_its_last_lines() {
        assert_eq!(last_lines("reading the board\n\nremoving 6f1a\nerror: worktree is locked\n"), "reading the board | removing 6f1a | error: worktree is locked");
        assert_eq!(last_lines("a\nb\nc\nd"), "b | c | d");
        assert_eq!(last_lines(""), "");
    }

    // what this catches: the drain run under the account home, which knows no project's cards, so
    // every checkout read as an unknown card and nothing was ever removable (the IntelMac,
    // 2026-11-24). Each worktree names the scope of the checkout it was cut from; a checkout with no
    // `.airc` is no scope, and a plain directory is skipped. And (the M5 2026-12-06): a standalone clone
    // in the pool names its own `.airc`, a card's scope with no board, never drained.
    #[test]
    fn each_worktree_names_the_scope_of_the_checkout_it_was_cut_from() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path().join("worktrees");
        let cut = |project: &str, scoped: bool| {
            let main = tmp.path().join(project);
            std::fs::create_dir_all(&main).expect("dir");
            run(&main, &["init", "-q"]);
            run(&main, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
            if scoped {
                std::fs::create_dir_all(main.join(".airc")).expect("scope");
            }
            for card in ["a", "b"] {
                let at = root.join(format!("{project}-{card}"));
                run(&main, &["worktree", "add", "-q", "--detach", at.to_str().expect("utf-8"), "HEAD"]);
            }
            main.join(".airc")
        };
        let continuum = cut("continuum", true).canonicalize().expect("scope");
        let airc = cut("airc", true).canonicalize().expect("scope");
        cut("unscoped", false);
        std::fs::create_dir_all(root.join("not-a-worktree")).expect("dir");
        // a standalone clone in the pool with its own `.airc`: a card's scope, which knows no board
        let clone = root.join("standalone-clone");
        std::fs::create_dir_all(&clone).expect("dir");
        run(&clone, &["init", "-q"]);
        run(&clone, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        std::fs::create_dir_all(clone.join(".airc")).expect("its own scope");
        // a worktree cut from a repository inside a `.git` directory (a submodule's module): the `.airc` beside
        // that module is no project's scope
        let module = tmp.path().join("continuum").join(".git").join("modules").join("vendor");
        std::fs::create_dir_all(&module).expect("dir");
        run(&module, &["init", "-q"]);
        run(&module, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        std::fs::create_dir_all(module.join(".airc")).expect("a stray scope");
        run(&module, &["worktree", "add", "-q", "--detach", root.join("vendor-a").to_str().expect("utf-8"), "HEAD"]);
        // git names a path its own way (on Windows `C:/...`, never the `\\?\` form canonicalize
        // gives), so both sides are compared as the filesystem resolves them (Codex on #6253).
        let found: BTreeSet<PathBuf> = scopes(&root, &checkouts(&root)).iter().map(|home| home.canonicalize().expect("scope")).collect();
        assert_eq!(found, BTreeSet::from([continuum, airc]), "one scope per project, each once");
    }

    // what this catches (Codex on 186ee967): the pool credited itself with the volume's whole gain,
    // so another pool's removals during its pass read as worktrees relieved while every checkout
    // stayed. The receipt is the measured bytes of exactly the checkouts that went.
    #[test]
    fn the_receipt_is_the_checkouts_that_went_not_the_volumes_gain() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let checkout = |name: &str, bytes: usize| {
            let at = tmp.path().join(name);
            std::fs::create_dir_all(&at).expect("dir");
            std::fs::write(at.join("f"), vec![0u8; bytes]).expect("write");
            (at.clone(), dir_size_bytes(&at))
        };
        let sized = vec![checkout("finished", 3000), checkout("in-review", 5000)];
        let elsewhere = tmp.path().join("another-pools-cache");
        std::fs::write(&elsewhere, vec![0u8; 9000]).expect("write");
        assert_eq!(removed(&sized), 0, "nothing went: no receipt");

        std::fs::remove_dir_all(&sized[0].0).expect("airc removes the finished checkout");
        std::fs::remove_file(&elsewhere).expect("another pool frees room on the same volume");
        assert_eq!(removed(&sized), sized[0].1, "only the finished checkout's bytes");
        assert!(sized[0].1 >= 3000);
    }
}
