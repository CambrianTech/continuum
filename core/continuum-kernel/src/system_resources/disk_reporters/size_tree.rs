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
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// Which node a walk belongs to. A pass takes the dirty nodes under the lock, walks them unlocked and stores each
/// result at its node; the node is named by this id, never looked up again by its path. A lookup by path compared
/// every node's path component by component for every walked node: on the M5 at bbd2633ad7 (2026-12-31 23:01Z, one
/// 20 s sample) that search was 10,657 of about 21,000 on-CPU samples of the whole core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct NodeId(u64);

impl NodeId {
    /// An id no other node of this process holds.
    fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// A dirty node taken for walking: whose result it is, where to walk, and the child paths the walk skips.
struct Dirty {
    id: NodeId,
    path: PathBuf,
    skip: Vec<PathBuf>,
}

/// One measured part of the tree.
struct Node {
    id: NodeId,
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
        Self { id: NodeId::fresh(), path, own: TreeWalk::default(), children: Vec::new(), dirty: true, cold: Coverage::Unknown }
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
    fn take_dirty(&mut self, work: &mut Vec<Dirty>) {
        if std::mem::take(&mut self.dirty) {
            let path = self.path.clone();
            let skip = self.children.iter().map(|child| child.path.clone()).collect();
            work.push(Dirty { id: self.id, path, skip });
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
        self.insert_child(Node::new(path));
    }

    /// Insert a node among this holder's children, adopting any existing child that lies under it: siblings stay
    /// disjoint — no child's path lies under another's. Two writers make nodes (`subdirs_measured` for measured
    /// candidates, `note_unwalked` for deferred descents); this is the one place the invariant is kept, stated once
    /// where it is kept (Fable's reviews at 19c7d189d3 and fe8e7e54cd — a placeholder pushed beside a nested node
    /// covered one directory twice). An adopted node was not walked as part of the new node — its walk skipped the
    /// directory or deferred below it — so its bytes carry over exactly, and its own pending walk now skips through
    /// this node's take_dirty skip list instead of double-counting.
    fn insert_child(&mut self, mut node: Node) {
        let (beside, under): (Vec<Node>, Vec<Node>) =
            std::mem::take(&mut self.children).into_iter().partition(|child| !child.path.starts_with(&node.path));
        self.children = beside;
        node.children.extend(under);
        self.children.push(node);
    }

    /// Whether any node in this subtree already stands at `path` — a deferred descent is attached once, wherever it
    /// hangs; measured candidate nodes are never duplicated against a placeholder.
    fn holds_path(&self, path: &Path) -> bool {
        self.path == path || self.children.iter().any(|child| child.holds_path(path))
    }

    /// The deepest node whose path is a prefix of `path` — where an unwalked descent waits so that both this tree's
    /// lookups and the skip lists of every walk above it see it.
    fn deepest_holding(&mut self, path: &Path) -> &mut Node {
        match self.children.iter().position(|child| path.starts_with(&child.path)) {
            Some(index) => self.children[index].deepest_holding(path),
            None => self,
        }
    }

    /// Store each walk at the node it was taken from, parents before their children, in one pass over the tree.
    /// A node pruned since it was taken is never reached and its walk is dropped: there is nothing to store it in.
    /// A node moved under a new candidate by its parent's result is still reached, through that candidate.
    fn store(&mut self, walked: &mut HashMap<NodeId, NodeWalk>, deferred: &mut Vec<PathBuf>) {
        if let Some(mut walk) = walked.remove(&self.id) {
            self.own = walk.own;
            self.children.retain(|child| child.path.exists());
            self.subdirs_measured(walk.subdirs);
            deferred.append(&mut walk.deferred_descents);
        }
        if walked.is_empty() {
            return;
        }
        self.children.iter_mut().for_each(|child| child.store(walked, deferred));
    }

    /// Attach a deferred descent under the deepest existing node that holds its path, once. A deferral met below a
    /// walked node has no node at its true parent; hanging it on the root instead left `find` following the prefix
    /// into the node above and dropping the walk while coverage latched Complete.
    fn note_deferred(&mut self, dir: PathBuf) {
        if self.holds_path(&dir) {
            return;
        }
        self.deepest_holding(&dir).note_unwalked(dir);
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
    /// Descents this pass's credits could not make yet (card a90fc524 Req 2): each waiting descent is attached
    /// under the deepest existing node that holds its path, deduplicated across the whole subtree, and walked whole
    /// on a later pass. A deferral met below a walked node has no node at its true parent; hanging it anywhere
    /// shallower would leave lookups following the prefix into the node above and dropping the walk.
    deferred_descents: Vec<PathBuf>,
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

/// Walk `path`, skipping every entry whose path is listed in `skip` at any depth below `path` (the walked node's
/// child nodes, and any descent waiting under it) and never following a link; a directory the carry's `claim` names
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
            found.deferred_descents.push(child);
            continue;
        }
        carry.spend(); // the descent itself costs one credit
        if child.join(".git").exists() {
            let repository = child.clone();
            found.repositories.push(repository);
        }
        let below = match carry.claim.and_then(|owner_claim| owner_claim(&child)) {
            Some((owner, derived)) => {
                let walk = super::walk_tree(&child);
                found.claimed.push(Claimed { path: child.clone(), owner, derived, walk });
                TreeWalk { bytes: walk.bytes, entries: walk.entries.saturating_add(1) }
            }
            None => {
                // the skip list travels down unchanged: an entry whose descent waits as a placeholder can be met
                // at any depth, and counting it again here while its placeholder stands would double-count
                let mut deeper = walk_node(&child, skip, true, carry);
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
        let walked: Vec<(NodeId, NodeWalk)> = work.into_iter().map(|taken| {
            let counts_itself = taken.path != root_path;
            let mut descent = Walk { claim, budget: &mut credits };
            (taken.id, walk_node(&taken.path, &taken.skip, counts_itself, &mut descent))
        }).collect();
        let mut root = self.0.lock();
        let mut cost = TreeWalk::default();
        let mut claimed = Vec::new();
        let mut repositories = Vec::new();
        let mut deferred: Vec<PathBuf> = Vec::new(); // descents this pass could not walk yet
        let mut results: HashMap<NodeId, NodeWalk> = HashMap::with_capacity(walked.len());
        for (id, mut walk) in walked {
            cost = add(cost, walk.own);
            claimed.append(&mut walk.claimed);
            repositories.append(&mut walk.repositories);
            results.insert(id, walk);
        }
        root.store(&mut results, &mut deferred);
        let total = root.total();
        // a subtree above the mean per node is its own node: big trees split where they are big, small ones stay whole
        // a subtree above the square root of the class's entries is its own node: node count and node size both stay
        // near the root, which minimises the larger of the two (more nodes cost marks, bigger nodes cost re-walks)
        root.split(total.entries.isqrt());
        // Deferred descents become dirty nodes only AFTER the split, under the deepest existing node that holds
        // their path: a placeholder an inner recursion met has no node at its true parent, and hanging it on the
        // root instead left `find` following the prefix into the node above and dropping its walk. Totals stay exact
        // because each placeholder is counted once, when it is walked (card a90fc524 Req 2).
        for dir in deferred {
            root.note_deferred(dir);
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
    /// until the split folds the small ones back. Siblings stay disjoint through `insert_child` — nodes already
    /// standing under a candidate were skipped by this walk (their bytes are not in `below`), so they move into it
    /// instead of lying beside it.
    fn subdirs_measured(&mut self, subdirs: Vec<(PathBuf, TreeWalk)>) {
        for (path, below) in subdirs {
            self.own = sub(self.own, below);
            self.insert_child(Node { own: below, dirty: false, ..Node::new(path) });
        }
    }

    /// Keep as nodes the children that hold more than `bar` entries; fold the rest back into this node's own count
    /// (a child is never inside its parent's own, so folding adds it exactly once).
    fn split(&mut self, bar: u64) {
        // a child whose descent waits is never folded away — dirty itself or holding a dirty descendant: its pending
        // walk, or a mark that landed while it was being walked, would be lost with the node (Fable's review at
        // 19c7d189d3)
        let (keep, fold): (Vec<Node>, Vec<Node>) = std::mem::take(&mut self.children).into_iter().partition(|child| child.any_dirty() || child.total().entries > bar);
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

    // what this catches (Fable's review at 3f8bdecc27): a descent deferred two or more levels below a walked node
    // used to wait on the root under its nested path; `find` followed the prefix into the node above, found nothing
    // inside and dropped the walk — the tree latched Complete while under-counting.
    #[test]
    fn a_nested_deferred_descent_is_counted_once() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..30 {
            std::fs::create_dir_all(root.path().join("a")).unwrap();
            std::fs::write(root.path().join("a").join(format!("loose{i}")), [0u8; 3]).unwrap();
        }
        for leaf in ["y1", "y2", "y3", "y4"] {
            std::fs::create_dir_all(root.path().join("a/x").join(leaf)).unwrap();
            for i in 0..3 {
                std::fs::write(root.path().join("a/x").join(leaf).join(i.to_string()), [0u8; 5]).unwrap();
            }
        }
        let tree = SizeTree::new(root.path().to_path_buf());
        let mut passes = 0;
        while tree.coverage() != Coverage::Complete {
            tree.refresh(None, Some(4));
            passes += 1;
            assert!(passes < 500);
        }
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()), "converged in {passes} passes");

        // the pin: after convergence a change under a leaf re-walks and still matches exactly.
        let changed = root.path().join("a/x/y2/extra");
        std::fs::write(&changed, [0u8; 7]).unwrap();
        tree.mark(&changed);
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()), "a marked leaf re-walks exactly once more");
    }

    // what this catches (Fable's review at 19c7d189d3): a placeholder kept at a nested path (`x/y1`) and the grown
    // directory that later became its own node (`x`) covered one directory twice; when `y1` shrank and was folded
    // into the parent's own, the parent's next walk skipped all of `x`, and the bytes under `y1` were lost with
    // coverage Complete — until something under `x` changed and counted them again.
    #[test]
    fn a_folded_nested_node_is_not_lost_when_its_parent_directory_became_a_node() {
        let root = tempfile::tempdir().unwrap();
        let y1 = root.path().join("x/y1");
        std::fs::create_dir_all(&y1).unwrap();
        for i in 0..400 { std::fs::write(y1.join(i.to_string()), [0u8; 5]).unwrap(); }
        let tree = SizeTree::new(root.path().to_path_buf());
        let mut passes = 0;
        while tree.coverage() != Coverage::Complete {
            tree.refresh(None, Some(1));
            passes += 1;
            assert!(passes < 50);
        }
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()));
        for i in 0..100 { std::fs::write(root.path().join("x").join(format!("n{i}")), [0u8; 3]).unwrap(); }
        tree.mark(&root.path().join("x/n0"));
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()));
        for i in 2..400 { std::fs::remove_file(y1.join(i.to_string())).unwrap(); }
        tree.mark(&y1.join("5"));
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()));
        std::fs::write(root.path().join("loose"), [0u8; 9]).unwrap();
        tree.mark(&root.path().join("loose"));
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()), "a change beside x");
    }

    // what this catches (Fable's review at fe8e7e54cd): a descent deferred ABOVE an existing nested node used to be
    // pushed as a sibling of it — two siblings covering one directory; the placeholder's walk then counted the
    // nested node's whole subtree again while coverage latched Complete.
    #[test]
    fn a_descent_deferred_above_a_nested_node_does_not_count_it_twice() {
        let root = tempfile::tempdir().unwrap();
        let z = root.path().join("x/y1/z");
        std::fs::create_dir_all(&z).unwrap();
        for i in 0..50 { std::fs::write(z.join(i.to_string()), [0u8; 5]).unwrap(); }
        let tree = SizeTree::new(root.path().to_path_buf());
        tree.refresh(None, Some(2)); // x and y1 descended, z deferred: a placeholder under x at x/y1/z
        std::fs::write(root.path().join("loose"), [0u8; 9]).unwrap();
        tree.mark(&root.path().join("loose"));
        tree.mark(&root.path().join("x/q"));
        tree.refresh(None, Some(1)); // the root's stat spends the credit; x's re-walk defers y1
        let mut passes = 0;
        while tree.coverage() != Coverage::Complete {
            tree.refresh(None, None);
            passes += 1;
            assert!(passes < 50);
        }
        assert_eq!(tree.refresh(None, None).total, super::super::walk_tree(root.path()));
    }

    // what this catches: a walk stored at another node, or lost for every node, when one of the nodes taken for
    // walking was pruned before the results came back (results are matched by node id, never searched by path).
    #[test]
    fn a_walk_is_stored_at_its_own_node_and_dropped_when_that_node_is_gone() {
        let mut root = Node::new(PathBuf::from("/class"));
        root.insert_child(Node::new(PathBuf::from("/class/kept")));
        root.insert_child(Node::new(PathBuf::from("/class/gone")));
        let mut work = Vec::new();
        root.take_dirty(&mut work);
        root.children.retain(|child| !child.path.ends_with("gone"));
        let mut results = HashMap::new();
        for taken in work.iter().filter(|taken| taken.path != root.path) {
            let entries = if taken.path.ends_with("kept") { 7 } else { 9 };
            let own = TreeWalk { bytes: entries, entries };
            results.insert(taken.id, NodeWalk { own, subdirs: Vec::new(), claimed: Vec::new(), repositories: Vec::new(), deferred_descents: Vec::new() });
        }
        let mut deferred = Vec::new();
        root.store(&mut results, &mut deferred);
        assert_eq!(root.total().entries, 7, "only the surviving node's walk is stored");
        assert_eq!(results.len(), 1, "the pruned node's walk has nowhere to go");
    }
}
