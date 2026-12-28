//! A tracked class's size as a tree of measured nodes, re-walked only where the OS said something changed
//! (SHARED-RESOURCES.md, "Files and directories: in use is published by change, never re-walked").
//!
//! Each node holds the bytes below its path except its child nodes'. The change feed (`change_feed`) marks the
//! deepest node holding a changed path dirty; a pass walks only dirty nodes, so an unchanged class costs one lock and
//! no filesystem call. A subdirectory that holds more than the square root of the class's entries becomes its own node
//! from the walk that measured it, so a change under it re-walks it alone: about sqrt(n) nodes of about sqrt(n)
//! entries each, no share chosen. The M5 at 010958b1bc (19:20Z): one walk of
//! `airc-worktrees` visited 6,232,260 entries in 131.7 s to learn that almost nothing had changed.

use super::TreeWalk;
use parking_lot::Mutex;
use std::path::{Path, PathBuf};

/// A directory the class's owner measures apart while walking (a citizen's build output, why it is derived,
/// and what it held).
pub(crate) struct Claimed {
    pub(crate) path: PathBuf,
    pub(crate) owner: uuid::Uuid,
    pub(crate) derived: crate::system_resources::build_output::Derived,
    pub(crate) walk: TreeWalk,
}

/// Which directories met in a walk the class claims, for whom, and why they are derived.
pub(crate) type Claim<'a> = &'a (dyn Fn(&Path) -> Option<(uuid::Uuid, crate::system_resources::build_output::Derived)> + Sync);

/// How complete a tree's first full enumeration is (card a90fc524 Req 3). A budgeted cold-start pass publishes its
/// lower bound under `Partial` instead of hiding behind "pending" or looking final; consumers read the label, never
/// guess from it. Once `Complete`, it stays: later change-driven passes re-dirty nodes by design, and that staleness
/// belongs to the cadence, not to an unfinished first walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coverage {
    /// Never walked: no measurement exists at all.
    Unknown,
    /// Passes have run but the first full enumeration is not done; `swept_entries` are the entries walked so far —
    /// a price paid toward the whole tree, and every published total below it is a lower bound.
    Partial { swept_entries: u64 },
    /// The first full enumeration completed; totals are exact walks, never estimates.
    Complete,
}

/// One measured part of the tree.
struct Node {
    path: PathBuf,
    /// Everything below `path` except the child nodes.
    own: TreeWalk,
    children: Vec<Node>,
    /// Something below it changed since its last walk, or it was never walked.
    dirty: bool,
    /// This tree's cold-start state (card a90fc524 Req 3). Meaningful on the root node only; child nodes carry
    /// `Coverage::Unknown` and are never read from.
    cold: Coverage,
}

impl Node {
    fn new(path: PathBuf) -> Self {
        Self { path, own: TreeWalk::default(), children: Vec::new(), dirty: true, cold: Coverage::Unknown }
    }

    fn total(&self) -> TreeWalk {
        self.children.iter().fold(self.own, |sum, child| add(sum, child.total()))
    }

    /// Nodes in this subtree.
    fn count(&self) -> u64 {
        1 + self.children.iter().map(Node::count).sum::<u64>()
    }

    /// The deepest node holding `changed` is dirty. A path above the root (the root itself renamed or removed)
    /// dirties the root.
    fn mark(&mut self, changed: &Path) {
        match self.children.iter_mut().find(|child| changed.starts_with(&child.path)) {
            Some(child) => child.mark(changed),
            None => self.dirty = true,
        }
    }

    fn mark_all(&mut self) {
        self.dirty = true;
        self.children.iter_mut().for_each(Node::mark_all);
    }

    /// Every dirty node's path and the child paths its walk skips; their flags are cleared now, so a change that
    /// lands while they are walked dirties them again for the next pass.
    fn take_dirty(&mut self, work: &mut Vec<(PathBuf, Vec<PathBuf>)>) {
        if std::mem::take(&mut self.dirty) {
            work.push((self.path.clone(), self.children.iter().map(|child| child.path.clone()).collect()));
        }
        self.children.iter_mut().for_each(|child| child.take_dirty(work));
    }

    /// Whether any node in this subtree still waits to be walked — the cold-start convergence check (Req 3).
    fn any_dirty(&self) -> bool {
        self.dirty || self.children.iter().any(Node::any_dirty)
    }

    /// A descent the budget deferred (Req 2): it waits here as its own dirty node until a pass walks it whole. An
    /// existing child is never replaced — changes may have landed under it since it was met.
    fn note_unwalked(&mut self, path: PathBuf) {
        if self.children.iter().any(|child| child.path == path) {
            return;
        }
        self.children.push(Node { path, own: TreeWalk::default(), children: Vec::new(), dirty: true, cold: Coverage::Unknown });
    }

    fn find(&mut self, path: &Path) -> Option<&mut Node> {
        if self.path == path {
            return Some(self);
        }
        self.children.iter_mut().find(|child| path.starts_with(&child.path)).and_then(|child| child.find(path))
    }
}

fn add(a: TreeWalk, b: TreeWalk) -> TreeWalk {
    TreeWalk { bytes: a.bytes.saturating_add(b.bytes), entries: a.entries.saturating_add(b.entries) }
}

fn sub(a: TreeWalk, b: TreeWalk) -> TreeWalk {
    TreeWalk { bytes: a.bytes.saturating_sub(b.bytes), entries: a.entries.saturating_sub(b.entries) }
}

/// What one node's walk found: its own total, each direct subdirectory's share of it (so a large one becomes a
/// node without a second walk), and the directories the class claimed.
struct NodeWalk {
    own: TreeWalk,
    subdirs: Vec<(PathBuf, TreeWalk)>,
    claimed: Vec<Claimed>,
    /// Every repository root met (a directory holding `.git`, a directory or a worktree's file).
    repositories: Vec<PathBuf>,
    /// Descents this pass's credits could not make yet (card a90fc524 Req 2), as (the directory that met it, the
    /// child that waits): each is stored as its own dirty node under its true parent and walked whole on a later
    /// pass, so no entry goes unmeasured between passes. Nested deferrals propagate up unchanged — re-parenting one
    /// at an outer level would break the disjointness skip lists rely on and double-count what both walks then see.
    deferred_descents: Vec<(PathBuf, PathBuf)>,
}

/// What a descent carries through the recursion (card a90fc524 Req 2 keeps the pass's credit line here): whom this
/// class claims directories for, whether `path` counts its own entry, and the credits left. Values that travel
/// together are one struct; the budget stays an `Option` — `None` is steady state (no cap), and absence is never
/// defaulted into a MAX sentinel standing in for "unlimited".
struct Walk<'a> {
    claim: Option<Claim<'a>>,
    budget: &'a mut Option<u64>,
}

impl Walk<'_> {
    /// Spend one credit; steady state (`None`) spends nothing.
    fn spend(&mut self) {
        if let Some(left) = self.budget.as_mut() {
            *left = left.saturating_sub(1);
        }
    }

    /// Whether this pass's credits are spent: further descents wait as dirty nodes of their own (Req 2).
    fn spent(&self) -> bool {
        self.budget.is_some_and(|left| left == 0)
    }
}

/// Walk `path`, skipping `skip` (its child nodes) and never following a link; a directory the carry's `claim` names
/// is measured whole and reported apart (and still counted in `own`). A directory below the class's root counts its
/// own entry, so that entry leaves with it when it is removed and only its node is re-walked.
fn walk_node(path: &Path, skip: &[PathBuf], counts_itself: bool, carry: &mut Walk<'_>) -> NodeWalk {
    let mut found = NodeWalk { own: TreeWalk::default(), subdirs: Vec::new(), claimed: Vec::new(), repositories: Vec::new(), deferred_descents: Vec::new() };
    let Ok(entries) = std::fs::read_dir(path) else { return found };
    found.own.entries = u64::from(counts_itself);
    for entry in entries.flatten() {
        let child = entry.path();
        if skip.contains(&child) {
            continue;
        }
        match std::fs::symlink_metadata(&child) {
            Ok(metadata) if metadata.is_dir() && !continuum_host::redirect::is_redirect(&metadata) => {}
            Ok(metadata) if metadata.is_file() => {
                found.own.entries = found.own.entries.saturating_add(1);
                found.own.bytes = found.own.bytes.saturating_add(metadata.len());
                carry.spend(); // the stat is this pass's price (Req 2)
                continue;
            }
            // a link, a junction, another kind or an entry gone meanwhile: one entry holding no bytes of its own
            _ => {
                found.own.entries = found.own.entries.saturating_add(1);
                carry.spend();
                continue;
            }
        }
        // Cold-start credits (card a90fc524 Req 2): past the line, further descents wait as dirty nodes of their own
        // while the level being counted finishes — no entry is skipped between passes. A completed tree never spends
        // them: steady-state passes carry None and this check never fires.
        if carry.spent() {
            found.deferred_descents.push((path.to_path_buf(), child));
            continue;
        }
        carry.spend(); // the descent itself costs one credit
        if child.join(".git").exists() {
            found.repositories.push(child.clone());
        }
        let below = match carry.claim.and_then(|owner_claim| owner_claim(&child)) {
            Some((owner, derived)) => {
                let walk = super::walk_tree(&child);
                found.claimed.push(Claimed { path: child.clone(), owner, derived, walk });
                TreeWalk { bytes: walk.bytes, entries: walk.entries.saturating_add(1) }
            }
            None => {
                let mut deeper = walk_node(&child, &[], true, carry);
                found.claimed.append(&mut deeper.claimed);
                found.repositories.append(&mut deeper.repositories);
                found.deferred_descents.append(&mut deeper.deferred_descents);
                deeper.own
            }
        };
        found.own = add(found.own, below);
        found.subdirs.push((child, below));
    }
    found
}

/// What a pass measured.
pub(crate) struct Refresh {
    /// The class's whole size now.
    pub(crate) total: TreeWalk,
    /// What this pass walked: the entries it read are its price.
    pub(crate) walked: TreeWalk,
    pub(crate) nodes: u64,
    pub(crate) dirty: usize,
    pub(crate) claimed: Vec<Claimed>,
    /// The repository roots this pass walked into.
    pub(crate) repositories: Vec<PathBuf>,
}

/// A class's size tree. The lock is held to mark, to take the dirty set and to store results, never across a walk.
pub(crate) struct SizeTree(Mutex<Node>);

impl SizeTree {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self(Mutex::new(Node::new(root)))
    }

    pub(crate) fn mark(&self, changed: &Path) {
        self.0.lock().mark(changed);
    }

    pub(crate) fn mark_all(&self) {
        self.0.lock().mark_all();
    }

    /// What `path` held when last measured; `None` when it is small enough to be counted within its parent.
    pub(crate) fn held(&self, path: &Path) -> Option<u64> {
        self.0.lock().find(path).map(|node| node.total().bytes)
    }

    /// How complete this tree's first full enumeration is (card a90fc524 Req 3). The lock discipline is the
    /// existing one: held to read, never across a walk.
    pub(crate) fn coverage(&self) -> Coverage {
        self.0.lock().cold
    }

    /// A file root is weighed whole on every pass (a handful of stats): its first enumeration is complete by
    /// definition — it never spends cold-start credits and never reports `Partial` (card a90fc524 Req 3).
    pub(crate) fn note_whole_walked(&self) {
        self.0.lock().cold = Coverage::Complete;
    }

    /// Walk what changed, store it, and split what grew large. `budget` is this pass's cold-start credit line
    /// (card a90fc524 Req 2): descents past the credits wait as dirty nodes for later passes; `None` walks every
    /// dirty node whole, exactly as before — steady-state semantics are untouched.
    pub(crate) fn refresh(&self, claim: Option<Claim<'_>>, budget: Option<u64>) -> Refresh {
        let mut work = Vec::new();
        let root_path = {
            let mut root = self.0.lock();
            root.take_dirty(&mut work);
            root.path.clone()
        };
        let dirty = work.len();
        // The credit line stays an Option all the way down: None is steady state (no cap), Some(credits) cold start —
        // absence is never defaulted into a quantity (card a90fc524 Req 2).
        let mut credits = budget;
        let walked: Vec<(PathBuf, NodeWalk)> = work.into_iter().map(|(path, skip)| {
            let counts_itself = path != root_path;
            let mut descent = Walk { claim, budget: &mut credits };
            let walk = walk_node(&path, &skip, counts_itself, &mut descent);
            (path, walk)
        }).collect();
        let mut root = self.0.lock();
        let mut cost = TreeWalk::default();
        let mut claimed = Vec::new();
        let mut repositories = Vec::new();
        let mut deferred: Vec<(PathBuf, PathBuf)> = Vec::new(); // (the walked item's path, a descent it deferred)
        for (path, mut walk) in walked {
            cost = add(cost, walk.own);
            claimed.append(&mut walk.claimed);
            repositories.append(&mut walk.repositories);
            let Some(node) = root.find(&path) else { continue }; // its parent dropped it meanwhile: nothing to store
            node.own = walk.own;
            node.children.retain(|child| child.path.exists());
            node.subdirs_measured(walk.subdirs);
            deferred.append(&mut walk.deferred_descents);
        }
        let total = root.total();
        // a subtree above the mean per node is its own node: big trees split where they are big, small ones stay whole
        // a subtree above the square root of the class's entries is its own node: node count and node size both stay
        // near the root, which minimises the larger of the two (more nodes cost marks, bigger nodes cost re-walks)
        root.split(total.entries.isqrt());
        // Deferred descents become dirty nodes only AFTER the split: a placeholder holds no measured entries and
        // split folds small children back — it would fold an unwalked one away. A directory that met a deferral may
        // itself have been folded away by the split, so its descent attaches to the root instead; totals stay exact
        // either way, because each placeholder is counted once, when it is walked (card a90fc524 Req 2).
        for (parent, dir) in deferred {
            if let Some(node) = root.find(&parent) {
                node.note_unwalked(dir);
            } else {
                root.note_unwalked(dir);
            }
        }
        // Cold-start coverage (card a90fc524 Req 3): Partial while any descent was deferred or any node still waits;
        // Complete once a pass leaves nothing pending — latched thereafter (see `Coverage`).
        if !matches!(root.cold, Coverage::Complete) {
            root.cold = if root.any_dirty() {
                let swept = match root.cold { Coverage::Partial { swept_entries } => swept_entries, _ => 0 };
                Coverage::Partial { swept_entries: swept.saturating_add(cost.entries) }
            } else {
                Coverage::Complete
            };
        }
        Refresh { total, walked: cost, nodes: root.count(), dirty, claimed, repositories }
    }
}

impl Node {
    /// Hold each direct subdirectory's walk apart, as a candidate node: its share leaves this node's own count
    /// until the split folds the small ones back.
    fn subdirs_measured(&mut self, subdirs: Vec<(PathBuf, TreeWalk)>) {
        for (path, below) in subdirs {
            self.own = sub(self.own, below);
            self.children.push(Node { path, own: below, children: Vec::new(), dirty: false, cold: Coverage::Unknown });
        }
    }

    /// Keep as nodes the children that hold more than `bar` entries; fold the rest back into this node's own count
    /// (a child is never inside its parent's own, so folding adds it exactly once).
    fn split(&mut self, bar: u64) {
        let (keep, fold): (Vec<Node>, Vec<Node>) = std::mem::take(&mut self.children).into_iter().partition(|child| child.total().entries > bar);
        for small in fold {
            self.own = add(self.own, small.total());
        }
        self.children = keep;
        self.children.iter_mut().for_each(|child| child.split(bar));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a pass after a change re-walking the whole class (the 131.7 s airc-worktrees walk), or a
    // total that drifts from a full walk once the tree has split, been marked, grown and lost a directory.
    #[test]
    fn a_change_rewalks_only_its_node_and_the_total_matches_a_full_walk() {
        let root = tempfile::tempdir().unwrap();
        for big in ["a", "b"] {
            for i in 0..600 {
                std::fs::create_dir_all(root.path().join(big).join(format!("d{}", i % 7))).unwrap();
                std::fs::write(root.path().join(big).join(format!("d{}", i % 7)).join(i.to_string()), [0u8; 3]).unwrap();
            }
        }
        std::fs::write(root.path().join("loose"), [0u8; 5]).unwrap();
        let tree = SizeTree::new(root.path().to_path_buf());
        let first = tree.refresh(None, None);
        assert_eq!(first.total, super::super::walk_tree(root.path()));
        assert!(first.nodes > 1, "a class this large splits into nodes");

        let quiet = tree.refresh(None, None);
        assert_eq!((quiet.dirty, quiet.walked.entries), (0, 0), "an unchanged class walks nothing");

        let changed = root.path().join("a/d3/new");
        std::fs::write(&changed, [0u8; 11]).unwrap();
        tree.mark(&changed);
        let after = tree.refresh(None, None);
        assert_eq!(after.dirty, 1);
        assert!(after.walked.entries < first.total.entries * 2 / 3, "only the changed top node is walked: {}", after.walked.entries);
        assert_eq!(after.total, super::super::walk_tree(root.path()));

        // walked itself once, `a` has split too: the next change under it walks one leaf directory
        std::fs::write(root.path().join("a/d3/newer"), [0u8; 2]).unwrap();
        tree.mark(&root.path().join("a/d3/newer"));
        let deeper = tree.refresh(None, None);
        assert!(deeper.walked.entries < first.total.entries / 8, "only the changed leaf is walked: {}", deeper.walked.entries);
        assert_eq!(deeper.total, super::super::walk_tree(root.path()));

        std::fs::remove_dir_all(root.path().join("b")).unwrap();
        tree.mark(&root.path().join("b"));
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()), "a removed node leaves the total");
    }

    // what this catches (card a90fc524 Req 2+3): a budgeted cold start that never converges, loses or double-counts
    // an entry between passes, or reports a lower bound as if it were the whole tree.
    #[test]
    fn a_budgeted_cold_start_converges_to_the_full_walk_total() {
        let root = tempfile::tempdir().unwrap();
        for big in ["a", "b"] {
            for i in 0..40 {
                std::fs::create_dir_all(root.path().join(big).join(format!("d{}", i % 5))).unwrap();
                std::fs::write(root.path().join(big).join(format!("d{}", i % 5)).join(i.to_string()), [0u8; 3]).unwrap();
            }
        }
        let tree = SizeTree::new(root.path().to_path_buf());
        assert_eq!(tree.coverage(), Coverage::Unknown, "never walked: no measurement exists at all");

        // A credit line far below the tree's size: every pass is Partial until nothing waits anymore.
        let mut passes = 0;
        let mut previous_bytes = 0u64;
        loop {
            let refresh = tree.refresh(None, Some(8));
            assert!(refresh.total.bytes >= previous_bytes, "a cold start's lower bound never goes backwards");
            previous_bytes = refresh.total.bytes;
            passes += 1;
            assert!(passes <= 500, "convergence: {} passes at 8 credits each", passes);
            if tree.coverage() == Coverage::Complete {
                break;
            }
        }
        assert_eq!(tree.coverage(), Coverage::Complete);
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()), "the converged total is the full walk's");
    }

    #[test]
    fn an_unvisited_descent_waits_as_its_own_dirty_node_and_is_counted_once() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("d1")).unwrap();
        std::fs::write(root.path().join("d1/g"), [0u8; 7]).unwrap();
        std::fs::create_dir_all(root.path().join("d2")).unwrap();
        std::fs::write(root.path().join("d2/h"), [0u8; 11]).unwrap();

        let tree = SizeTree::new(root.path().to_path_buf());
        // Two credits: whichever descent comes first is walked whole (its file saturates the line at zero), the other
        // waits as its own dirty node. Which one readdir meets first is not ours to choose; both orders are correct.
        let first = tree.refresh(None, Some(2));
        assert!(matches!(tree.coverage(), Coverage::Partial { .. }), "a descent waited: the enumeration is unfinished");
        assert!(first.total.bytes == 7 || first.total.bytes == 11, "only one subtree is counted yet: {}", first.total.bytes);

        let second = tree.refresh(None, Some(8));
        assert_eq!(tree.coverage(), Coverage::Complete, "the waiting descent was walked whole");
        assert_eq!(second.total.bytes, 18, "each entry counted exactly once across the passes");
        assert_eq!(second.total, super::super::walk_tree(root.path()));
    }

    #[test]
    fn cold_complete_is_latched_and_steady_state_passes_spend_no_credits() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("d")).unwrap();
        std::fs::write(root.path().join("d/g"), [0u8; 7]).unwrap();
        let tree = SizeTree::new(root.path().to_path_buf());

        assert_eq!(tree.refresh(None, Some(1)).total.bytes, 7); // one credit: the descent fits, nothing waits
        assert_eq!(tree.coverage(), Coverage::Complete);

        // A change-driven pass after completion is steady state: no budget, exact totals, and the latch holds even
        // while nodes are dirty mid-pass — that staleness belongs to the cadence, not to an unfinished first walk.
        let changed = root.path().join("d/new");
        std::fs::write(&changed, [0u8; 11]).unwrap();
        tree.mark(&changed);
        let after = tree.refresh(None, None);
        assert_eq!(tree.coverage(), Coverage::Complete, "completion is latched");
        assert_eq!(after.total, super::super::walk_tree(root.path()));

        // A file root never spends credits and never reports Partial (card a90fc524 Req 3).
        let file = tempfile::NamedTempFile::new().unwrap();
        let file_tree = SizeTree::new(file.path().to_path_buf());
        file_tree.note_whole_walked();
        assert_eq!(file_tree.coverage(), Coverage::Complete);
    }
}
