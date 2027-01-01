//! A node's children, keyed by their path. Siblings are disjoint (none lies under another), so the one child
//! holding a path is found by the path's own ancestors and the children lying under a new node are one contiguous
//! run of the order: no operation here compares a path against every sibling.
//!
//! Measured on the M5 (2026-12-31, build da6f781b53): with the children in a `Vec`, `insert_child` re-partitioned
//! the whole list by `Path::starts_with` for each inserted directory and `holds_path` compared every node in the
//! tree; the scanner's worker stayed on CPU for a whole 10 s sample.

use super::Node;
use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Children(BTreeMap<PathBuf, Node>);

impl Children {
    pub(super) fn iter(&self) -> impl Iterator<Item = &Node> {
        self.0.values()
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        self.0.values_mut()
    }

    /// Whether a child stands exactly at `path`.
    pub(super) fn stands_at(&self, path: &Path) -> bool {
        self.0.contains_key(path)
    }

    /// The child whose path is `path` or lies above it. Siblings are disjoint, so there is at most one.
    pub(super) fn holding(&self, path: &Path) -> Option<&Node> {
        path.ancestors().find_map(|above| self.0.get(above))
    }

    pub(super) fn holding_mut(&mut self, path: &Path) -> Option<&mut Node> {
        let key = path.ancestors().find(|above| self.0.contains_key(*above))?;
        self.0.get_mut(key)
    }

    /// Insert a node, adopting every child already standing at or under its path: siblings stay disjoint, so no
    /// byte is counted on two branches.
    pub(super) fn insert(&mut self, mut node: Node) {
        let from = node.path.as_path();
        let under: Vec<PathBuf> =
            self.0.range::<Path, _>((Bound::Included(from), Bound::Unbounded)).take_while(|(path, _)| path.starts_with(from)).map(|(path, _)| path.to_path_buf()).collect();
        for path in under {
            if let Some(child) = self.0.remove(&path) {
                node.children.insert(child);
            }
        }
        let key = node.path.to_path_buf();
        self.0.insert(key, node);
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&Node) -> bool) {
        self.0.retain(|_, child| keep(child));
    }

    /// Take out the children `leave` rejects, in path order.
    pub(super) fn take_where(&mut self, mut leave: impl FnMut(&Node) -> bool) -> Vec<Node> {
        let (kept, taken): (BTreeMap<PathBuf, Node>, BTreeMap<PathBuf, Node>) =
            std::mem::take(&mut self.0).into_iter().partition(|(_, child)| leave(child));
        self.0 = kept;
        taken.into_values().collect()
    }
}
