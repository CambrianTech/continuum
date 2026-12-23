//! The development worktrees under the continuum home (`<home>/worktrees`, one checkout per branch an
//! agent works on): a disk pool that gives back finished checkouts when their volume needs room.
//!
//! Untracked until 2026-11-22, when the M5's volume reached 92% with 40 GB of them (98 finished) and
//! no owner. Removing them by hand broke three other checkouts: a worktree's submodule object store
//! can be borrowed by another's (`objects/info/alternates`), and removing the lender takes objects the
//! borrower needs. So every fact that makes a removal safe is git's, read before each one:
//!
//! - clean: no uncommitted change and no untracked file, in it or in a submodule (`git status --porcelain`);
//! - recreatable: its HEAD is on a remote branch (`git for-each-ref --contains HEAD refs/remotes`);
//! - its submodules keep nothing of their own: a submodule's object store lives in the worktree's git
//!   dir and goes with it, so every commit its refs reach must be on one of that submodule's remotes;
//! - not borrowed from: no other object store's alternates name a store inside its git dir;
//! - idle: not touched within [`super::checkout_output::IDLE`].
//!
//! Before any removal, idle worktrees give back the build output their project declares
//! ([`super::checkout_output`]). Least recently touched first; removal goes through `git worktree remove`, so git's own records stay
//! consistent. A worktree that fails a fact is skipped and named.
//!
//! The removal passes `--force`, and only after every fact above held. Git refuses, unforced, any
//! worktree whose index holds a submodule ("working trees containing submodules cannot be moved or
//! removed"), which is every worktree of this repository: on the M5 (2026-12-23) the pool had removed
//! none, and one that passed every fact was refused 33 times (card 5b3cd1be). `--force` skips git's
//! own clean check, so the facts read here are the ones that check would have read, untracked files
//! included.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use super::checkout_output::{checkouts_by_touch, git, idle, shed_idle_output};
use super::disk_reporters::TrackedDir;
use crate::paging::pool::{ResourcePool, ResourcePoolEntry};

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

/// Why a worktree stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Recent,
    NotAWorktree,
    Dirty,
    Unpushed,
    /// This submodule's own store reaches a commit none of its remotes has.
    SubmoduleUnpushed(PathBuf),
    BorrowedFrom(PathBuf),
    /// git worktree remove refused the removal
    RemoveRefused,
}

/// Every alternates file in the repository whose git dir is `common`: the main repo's submodule stores
/// and every worktree's.
fn alternates_files(common: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.ends_with("objects/info/alternates") {
                out.push(path);
            } else if path.is_dir() && !path.ends_with("objects/pack") {
                walk(&path, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    for top in [common.join("modules"), common.join("worktrees")] {
        walk(&top, 12, &mut out);
    }
    out
}

/// The first checked-out submodule of `worktree` that may hold the only copy of something. Its content
/// being clean is the worktree's own `status`; this is what a clean submodule can still be the only
/// holder of. It holds nothing of its own when either is true, by git's word:
///
/// - its object store is empty, every object borrowed from a store that outlives the worktree (how the
///   plan initializes them, `--reference`: 0 objects in each on the M5, 2026-12-23, whatever its refs name);
/// - every commit its HEAD and refs reach is on one of its remotes.
///
/// A submodule git cannot be asked about is one that keeps its own.
fn submodule_keeping_its_own(worktree: &Path) -> Option<PathBuf> {
    // The index's gitlinks (mode 160000), NUL-separated so a path is never quoted: "<mode> <sha> <stage>\t<path>".
    let staged = git(worktree, &["ls-files", "--stage", "-z"])?;
    staged
        .split('\0')
        .filter_map(|entry| entry.strip_prefix("160000 ")?.split_once('\t').map(|(_, path)| worktree.join(path)))
        .filter(|submodule| submodule.join(".git").exists())
        .find(|submodule| !(store_is_all_borrowed(submodule) || git(submodule, &["rev-list", "--max-count=1", "HEAD", "--all", "--not", "--remotes"]).is_some_and(|own| own.is_empty())))
}

/// Whether the repository at `dir` holds no object of its own, loose or packed (`git count-objects -v`).
fn store_is_all_borrowed(dir: &Path) -> bool {
    let Some(counts) = git(dir, &["count-objects", "-v"]) else { return false };
    let none = |label: &str| counts.lines().any(|line| line.strip_prefix(label).is_some_and(|count| count.trim() == "0"));
    none("count:") && none("in-pack:")
}

/// Each repository's alternates files, by its common git dir: read once per pass, not once per
/// candidate (the same 12-deep walk of `modules/` and `worktrees/` gave the same answer every time).
type Lenders = std::collections::HashMap<PathBuf, Vec<PathBuf>>;

/// Whether removing `worktree` is safe now, by git's facts; `Ok(admin dir)` when it is.
fn removable(worktree: &Path, now: SystemTime, touched: SystemTime, lenders: &mut Lenders) -> Result<PathBuf, Kept> {
    if !idle(now, touched) {
        return Err(Kept::Recent);
    }
    let admin = git(worktree, &["rev-parse", "--absolute-git-dir"]).map(PathBuf::from).ok_or(Kept::NotAWorktree)?;
    let common = git(worktree, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map(PathBuf::from).ok_or(Kept::NotAWorktree)?;
    if admin == common {
        return Err(Kept::NotAWorktree); // a main checkout, never a pool's to remove
    }
    // Untracked files count: the forced removal below would take them, and git's unforced one refuses them.
    if !git(worktree, &["status", "--porcelain", "--untracked-files=normal"]).is_some_and(|s| s.is_empty()) {
        return Err(Kept::Dirty);
    }
    if !git(worktree, &["for-each-ref", "--contains", "HEAD", "refs/remotes"]).is_some_and(|s| !s.is_empty()) {
        return Err(Kept::Unpushed);
    }
    if let Some(submodule) = submodule_keeping_its_own(worktree) {
        return Err(Kept::SubmoduleUnpushed(submodule));
    }
    let files = match lenders.entry(common) {
        std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
        std::collections::hash_map::Entry::Vacant(first) => {
            let found = alternates_files(first.key());
            first.insert(found)
        }
    };
    for file in files.iter() {
        if file.starts_with(&admin) {
            continue; // its own stores borrowing elsewhere is no hazard
        }
        let lends = match std::fs::read_to_string(file) {
            Ok(text) => text.lines().any(|line| Path::new(line.trim()).starts_with(&admin)),
            // Unreadable, it may name this worktree's store: keep it rather than break a borrower.
            Err(error) => {
                continuum_base::probe!(class = "disk.worktrees.alternates_unreadable", file = %file.display(), error = %error, "an alternates file could not be read; the worktree it may borrow from is kept");
                true
            }
        };
        if lends {
            return Err(Kept::BorrowedFrom(file.to_path_buf()));
        }
    }
    Ok(admin)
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

    /// It removes only a clean, pushed worktree git can recreate, and build output its project declares.
    fn recovery(&self) -> crate::paging::pool::Recovery {
        crate::paging::pool::Recovery::Remade
    }

    /// One full pass per measurement ([`super::settled`]): every fact that keeps a worktree (recent, dirty,
    /// unpushed, borrowed from) is read by git in each one, so a pass that came up short repeats to the same
    /// answer until the scanner observes the worktrees again.
    fn evict_at_least(&self, want_bytes: u64) -> u64 {
        let observation = self.tracked.observation();
        if self.settled.at(observation) {
            return 0;
        }
        let freed = self.evict_pass(want_bytes);
        if freed < want_bytes {
            self.settled.settle(observation);
        }
        freed
    }

    fn snapshot(&self) -> Vec<ResourcePoolEntry> {
        Vec::new()
    }
}

impl DevWorktreePool {
    fn evict_pass(&self, want_bytes: u64) -> u64 {
        let now = SystemTime::now();
        let found = checkouts_by_touch(self.tracked.path());
        // The first rung: idle worktrees give back the output their project declares, and stay.
        let mut freed = shed_idle_output(&found, now, want_bytes);
        let mut lenders = Lenders::new();
        for (worktree, touched) in found {
            if freed >= want_bytes {
                break;
            }
            let kept = match removable(&worktree, now, touched, &mut lenders) {
                Ok(_) => match (super::disk_reporters::dir_size_bytes(&worktree), git(&worktree, &["worktree", "remove", "--force", &worktree.to_string_lossy()])) {
                    (bytes, Some(_)) => {
                        freed = freed.saturating_add(bytes);
                        // Its alternates files went with it: read afresh, or the next candidate meets one that no
                        // longer exists, cannot read it, and is kept as possibly borrowed from.
                        lenders.clear();
                        continuum_base::probe!(class = "disk.worktrees.removed", worktree = %worktree.display(), bytes, "a finished, clean, pushed worktree nobody borrows from, its submodules keeping nothing of their own, was removed");
                        continue;
                    }
                    (_, None) => Kept::RemoveRefused,
                },
                Err(kept) => kept,
            };
            if kept != Kept::Recent {
                continuum_base::probe!(class = "disk.worktrees.kept", worktree = %worktree.display(), why = ?kept, "a worktree stays: removing it is not safe by git's facts");
            }
        }
        freed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::checkout_output::IDLE;
    use std::time::Duration;

    fn run(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git runs").status.success(); // expect: the test needs git
        assert!(ok, "git {args:?}");
    }

    // what this catches: the hand cleanup that broke three checkouts (2026-11-22). A clean, pushed
    // worktree nobody borrows from is removable; one with an uncommitted change, one with an unpushed
    // commit, one another object store borrows from, and one touched recently all stay.
    #[test]
    fn only_a_finished_clean_pushed_unborrowed_worktree_is_removable() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let origin = tmp.path().join("origin.git");
        let main = tmp.path().join("main");
        run(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        run(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), main.to_str().unwrap()]);
        run(&main, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        run(&main, &["push", "-q", "origin", "HEAD:main"]);
        let wt = |name: &str| {
            let path = tmp.path().join("worktrees").join(name);
            run(&main, &["worktree", "add", "-q", "--detach", path.to_str().unwrap(), "HEAD"]);
            path
        };
        let old = SystemTime::now() - IDLE - Duration::from_secs(60);
        let (done, dirty, unpushed, lender) = (wt("done"), wt("dirty"), wt("unpushed"), wt("lender"));

        let admin = removable(&done, SystemTime::now(), old, &mut Lenders::new()).expect("a finished worktree is removable");
        assert!(admin.ends_with("worktrees/done"));
        assert_eq!(removable(&done, SystemTime::now(), SystemTime::now(), &mut Lenders::new()), Err(Kept::Recent));

        std::fs::write(dirty.join("tracked.txt"), "a").expect("write");
        run(&dirty, &["add", "tracked.txt"]);
        assert_eq!(removable(&dirty, SystemTime::now(), old, &mut Lenders::new()), Err(Kept::Dirty));

        run(&unpushed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "local"]);
        assert_eq!(removable(&unpushed, SystemTime::now(), old, &mut Lenders::new()), Err(Kept::Unpushed));

        // Another store borrows from the lender's (a submodule store chained into it).
        let lender_admin = PathBuf::from(git(&lender, &["rev-parse", "--absolute-git-dir"]).expect("admin dir"));
        let borrower = main.join(".git/modules/sub/objects/info");
        std::fs::create_dir_all(&borrower).expect("dirs");
        std::fs::write(borrower.join("alternates"), format!("{}\n", lender_admin.join("modules/sub/objects").display())).expect("write");
        assert!(matches!(removable(&lender, SystemTime::now(), old, &mut Lenders::new()), Err(Kept::BorrowedFrom(_))));
    }

    // what this catches (the M5, 2026-12-23, card 5b3cd1be): the pool had never removed a worktree of this
    // repository. Git refuses, unforced, any worktree whose index holds a submodule, so one that passed
    // every fact was refused 33 times. A clean, pushed worktree whose submodule keeps nothing of its own
    // is removed. Forcing skips git's own check, so what that check guarded stays guarded here: an
    // untracked file keeps the worktree, and so does a submodule holding a commit no remote has, even
    // with the submodule checked out clean at the recorded commit.
    #[test]
    fn a_worktree_with_a_submodule_is_removed_only_when_the_submodule_keeps_nothing_of_its_own() {
        const FILE: [&str; 2] = ["-c", "protocol.file.allow=always"];
        const AS: [&str; 4] = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path().canonicalize().expect("the fixture root resolves");
        let (origin, library, main, worktrees) = (root.join("origin.git"), root.join("library.git"), root.join("main"), root.join("worktrees"));
        let seed = root.join("seed");
        for bare in [&origin, &library] {
            run(&root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
        }
        run(&root, &["clone", "-q", library.to_str().unwrap(), seed.to_str().unwrap()]);
        run(&seed, &[&AS[..], &["commit", "-q", "--allow-empty", "-m", "library"]].concat());
        run(&seed, &["push", "-q", "origin", "HEAD:main"]);
        run(&root, &["clone", "-q", origin.to_str().unwrap(), main.to_str().unwrap()]);
        run(&main, &[&FILE[..], &["submodule", "add", "-q", library.to_str().unwrap(), "vendor/library"]].concat());
        run(&main, &[&AS[..], &["commit", "-q", "-m", "one"]].concat());
        run(&main, &["push", "-q", "origin", "HEAD:main"]);
        let wt = |name: &str| {
            let path = worktrees.join(name);
            run(&main, &["worktree", "add", "-q", "--detach", path.to_str().unwrap(), "HEAD"]);
            run(&path, &[&FILE[..], &["submodule", "update", "-q", "--init"]].concat());
            path
        };
        let (done, untracked, kept_commit) = (wt("done"), wt("untracked"), wt("kept-commit"));
        // Initialized the way the plan does it: every object borrowed from the main checkout's store. A ref
        // there naming a commit no remote has is only a name: the commit stays in the store it came from.
        let lender = main.join(".git/modules/vendor/library");
        run(&main.join("vendor/library"), &[&AS[..], &["commit", "-q", "--allow-empty", "-m", "in the main checkout only"]].concat());
        let lent = git(&main.join("vendor/library"), &["rev-parse", "HEAD"]).expect("the lender's commit");
        run(&main.join("vendor/library"), &["checkout", "-q", "--detach", "HEAD~1"]);
        let borrowed = worktrees.join("borrowed");
        run(&main, &["worktree", "add", "-q", "--detach", borrowed.to_str().unwrap(), "HEAD"]);
        run(&borrowed, &[&FILE[..], &["submodule", "update", "-q", "--init", "--reference", lender.to_str().unwrap()]].concat());
        // A clone of a local path copies its objects even beside a reference; a fetch over a network borrows
        // them. The copies go, each still in the lender, and the store is as the M5's are: empty.
        let own_objects = PathBuf::from(git(&borrowed.join("vendor/library"), &["rev-parse", "--absolute-git-dir"]).expect("git dir")).join("objects");
        for fanout in std::fs::read_dir(&own_objects).expect("objects").flatten().filter(|entry| entry.file_name().len() == 2) {
            std::fs::remove_dir_all(fanout.path()).expect("the fixture drops a copied object");
        }
        run(&borrowed.join("vendor/library"), &["branch", "named-here", &lent]);
        assert!(store_is_all_borrowed(&borrowed.join("vendor/library")), "the fixture's store is empty: {:?}", git(&borrowed.join("vendor/library"), &["count-objects", "-v"]));
        let old = SystemTime::now() - IDLE - Duration::from_secs(60);
        let facts = |worktree: &Path| removable(worktree, SystemTime::now(), old, &mut Lenders::new());

        std::fs::write(untracked.join("notes.txt"), "mine").expect("write");
        assert_eq!(facts(&untracked), Err(Kept::Dirty));

        // A commit made in the submodule, then the recorded commit checked out again: clean, and the only copy.
        let inner = kept_commit.join("vendor/library");
        run(&inner, &["checkout", "-q", "-b", "local-work"]);
        run(&inner, &[&AS[..], &["commit", "-q", "--allow-empty", "-m", "only here"]].concat());
        run(&inner, &["checkout", "-q", "--detach", "HEAD~1"]);
        assert_eq!(facts(&kept_commit), Err(Kept::SubmoduleUnpushed(inner)));

        facts(&done).expect("a finished worktree whose submodule keeps nothing of its own is removable");
        facts(&borrowed).expect("a submodule whose every object is borrowed keeps nothing, whatever its refs name");
        for worktree in [&done, &borrowed, &untracked, &kept_commit] {
            std::fs::File::open(worktree).and_then(|dir| dir.set_modified(old)).expect("the fixture ages its worktrees");
        }
        let tracked = TrackedDir::new("worktrees", worktrees);
        tracked.set_bytes(1);
        DevWorktreePool::new(tracked).evict_at_least(u64::MAX);
        assert!(!done.exists() && !borrowed.exists(), "git removes both in one pass once forced, with their facts read first");
        assert!(git(&lender, &["cat-file", "-t", &lent]).is_some(), "what the borrower named is still in the store it came from");
        assert!(untracked.join("notes.txt").exists() && kept_commit.join("vendor/library").exists(), "the others stay whole");
    }

    // what this catches (the M5, 2026-12-23, card f8a71b84): relief asked this pool 91 times in 54 minutes
    // on a volume at High, 3.3 s of git reads each, for 0 bytes. A pass that came up short settles at the
    // scanner's observation of the worktrees and is not repeated until the next one; what changed in
    // between (here a worktree gone idle) is read then, and given.
    #[test]
    fn a_pass_that_came_up_short_is_not_repeated_until_the_worktrees_are_observed_again() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path().canonicalize().expect("the fixture root resolves");
        let (origin, main, worktrees) = (root.join("origin.git"), root.join("main"), root.join("worktrees"));
        run(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
        run(&root, &["clone", "-q", origin.to_str().unwrap(), main.to_str().unwrap()]);
        run(&main, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
        run(&main, &["push", "-q", "origin", "HEAD:main"]);
        let done = worktrees.join("done");
        run(&main, &["worktree", "add", "-q", "--detach", done.to_str().unwrap(), "HEAD"]);
        let tracked = TrackedDir::new("worktrees", worktrees);
        tracked.set_bytes(1);
        let pool = DevWorktreePool::new(Arc::clone(&tracked));

        assert_eq!(pool.evict_at_least(u64::MAX), 0, "touched a moment ago: kept");
        // It goes idle, and nothing has observed the worktrees since.
        let long_ago = SystemTime::now() - IDLE - Duration::from_secs(60);
        std::fs::File::open(&done).and_then(|dir| dir.set_modified(long_ago)).expect("the fixture ages its worktree");
        assert_eq!(pool.evict_at_least(u64::MAX), 0, "the same observation: the pass is not repeated");
        assert!(done.exists());

        tracked.set_bytes(1);
        pool.evict_at_least(u64::MAX);
        assert!(!done.exists(), "observed again, the idle worktree is read and given");
    }
}
