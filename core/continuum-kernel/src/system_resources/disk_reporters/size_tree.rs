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

/// One measured part of the tree.
struct Node {
    path: PathBuf,
    /// Everything below `path` except the child nodes.
    own: TreeWalk,
    children: Vec<Node>,
    /// Something below it changed since its last walk, or it was never walked.
    dirty: bool,
}

impl Node {
    fn new(path: PathBuf) -> Self {
        Self { path, own: TreeWalk::default(), children: Vec::new(), dirty: true }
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
}

/// Walk `path`, skipping `skip` (its child nodes) and never following a link; a directory `claim` names is
/// measured whole and reported apart (and still counted in `own`). A directory below the class's root counts its own
/// entry, so that entry leaves with it when it is removed and only its node is re-walked.
fn walk_node(path: &Path, skip: &[PathBuf], claim: Option<Claim<'_>>, counts_itself: bool) -> NodeWalk {
    let mut found = NodeWalk { own: TreeWalk::default(), subdirs: Vec::new(), claimed: Vec::new(), repositories: Vec::new() };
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
                continue;
            }
            // a link, a junction, another kind or an entry gone meanwhile: one entry holding no bytes of its own
            _ => {
                found.own.entries = found.own.entries.saturating_add(1);
                continue;
            }
        }
        if child.join(".git").exists() {
            found.repositories.push(child.clone());
        }
        let below = match claim.and_then(|claim| claim(&child)) {
            Some((owner, derived)) => {
                let walk = super::walk_tree(&child);
                found.claimed.push(Claimed { path: child.clone(), owner, derived, walk });
                TreeWalk { bytes: walk.bytes, entries: walk.entries.saturating_add(1) }
            }
            None => {
                let mut deeper = walk_node(&child, &[], claim, true);
                found.claimed.append(&mut deeper.claimed);
                found.repositories.append(&mut deeper.repositories);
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

    /// Walk what changed, store it, and split what grew large.
    pub(crate) fn refresh(&self, claim: Option<Claim<'_>>) -> Refresh {
        let mut work = Vec::new();
        let root_path = {
            let mut root = self.0.lock();
            root.take_dirty(&mut work);
            root.path.clone()
        };
        let dirty = work.len();
        let walked: Vec<(PathBuf, NodeWalk)> = work.into_iter().map(|(path, skip)| {
            let counts_itself = path != root_path;
            let walk = walk_node(&path, &skip, claim, counts_itself);
            (path, walk)
        }).collect();
        let mut root = self.0.lock();
        let mut cost = TreeWalk::default();
        let mut claimed = Vec::new();
        let mut repositories = Vec::new();
        for (path, mut walk) in walked {
            cost = add(cost, walk.own);
            claimed.append(&mut walk.claimed);
            repositories.append(&mut walk.repositories);
            let Some(node) = root.find(&path) else { continue }; // its parent dropped it meanwhile: nothing to store
            node.own = walk.own;
            node.children.retain(|child| child.path.exists());
            node.subdirs_measured(walk.subdirs);
        }
        let total = root.total();
        // a subtree above the mean per node is its own node: big trees split where they are big, small ones stay whole
        // a subtree above the square root of the class's entries is its own node: node count and node size both stay
        // near the root, which minimises the larger of the two (more nodes cost marks, bigger nodes cost re-walks)
        root.split(total.entries.isqrt());
        Refresh { total, walked: cost, nodes: root.count(), dirty, claimed, repositories }
    }
}

impl Node {
    /// Hold each direct subdirectory's walk apart, as a candidate node: its share leaves this node's own count
    /// until the split folds the small ones back.
    fn subdirs_measured(&mut self, subdirs: Vec<(PathBuf, TreeWalk)>) {
        for (path, below) in subdirs {
            self.own = sub(self.own, below);
            self.children.push(Node { path, own: below, children: Vec::new(), dirty: false });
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
        let first = tree.refresh(None);
        assert_eq!(first.total, super::super::walk_tree(root.path()));
        assert!(first.nodes > 1, "a class this large splits into nodes");

        let quiet = tree.refresh(None);
        assert_eq!((quiet.dirty, quiet.walked.entries), (0, 0), "an unchanged class walks nothing");

        let changed = root.path().join("a/d3/new");
        std::fs::write(&changed, [0u8; 11]).unwrap();
        tree.mark(&changed);
        let after = tree.refresh(None);
        assert_eq!(after.dirty, 1);
        assert!(after.walked.entries < first.total.entries * 2 / 3, "only the changed top node is walked: {}", after.walked.entries);
        assert_eq!(after.total, super::super::walk_tree(root.path()));

        // walked itself once, `a` has split too: the next change under it walks one leaf directory
        std::fs::write(root.path().join("a/d3/newer"), [0u8; 2]).unwrap();
        tree.mark(&root.path().join("a/d3/newer"));
        let deeper = tree.refresh(None);
        assert!(deeper.walked.entries < first.total.entries / 8, "only the changed leaf is walked: {}", deeper.walked.entries);
        assert_eq!(deeper.total, super::super::walk_tree(root.path()));

        std::fs::remove_dir_all(root.path().join("b")).unwrap();
        tree.mark(&root.path().join("b"));
        assert_eq!(tree.refresh(None).total, super::super::walk_tree(root.path()), "a removed node leaves the total");
    }
}
