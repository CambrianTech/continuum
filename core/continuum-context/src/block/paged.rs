//! A block as the pager moves it (UNIFIED-PAGING.md, "Blocks of blocks: a tree"): the regions of every block in its
//! subtree, each shared block once, ordered by what keeping the forms in each region fast is worth, so the pager
//! brings the most worth first and the block, never the pager, decides worth.

use std::collections::HashSet;
use std::sync::Arc;

use continuum_blocks::pager::Subtree;
use continuum_blocks::slab::Slab;

use super::{FormKind, MemoryBlock};
use crate::cause::ElementId;

impl MemoryBlock {
    /// What keeping its home region fast is worth at `now`: the worth of the forms that live there, its children's
    /// (born under it) and its own if it is a root. Never its whole subtree: a grandchild's forms are in its
    /// parent's region, and counting them here would always rank an ancestor first.
    fn home_worth(&self, now: u64) -> f64 {
        let forms = [FormKind::Bytes, FormKind::Tokens, FormKind::Embedding];
        let worth = |block: &MemoryBlock| forms.iter().map(|form| block.worth(*form, now).0).sum::<f64>();
        let own = if self.under.upgrade().is_none() { worth(self) } else { 0.0 };
        own + self.children().iter().filter(|child| child.under.ptr_eq(&self.me)).map(|child| worth(child)).sum::<f64>()
    }

    /// Every region in its subtree, most worth first, at `now`.
    pub fn regions_by_worth(&self, now: u64) -> Vec<Arc<Slab<ElementId>>> {
        let mut homes: Vec<(f64, Vec<Arc<Slab<ElementId>>>)> = Vec::new();
        self.walk(&mut HashSet::new(), &mut |home| {
            let regions = home.regions();
            if !regions.is_empty() {
                homes.push((home.home_worth(now), regions));
            }
        });
        homes.sort_by(|a, b| b.0.total_cmp(&a.0));
        homes.into_iter().flat_map(|(_, regions)| regions).collect()
    }

    /// The latest frame anything in reach happened in (its own states, or a read under it): the "now" the pager
    /// orders its regions at.
    pub(crate) fn now(&self) -> u64 {
        self.history.last_frame().max(self.last_child_read().unwrap_or(0))
    }
}

impl Subtree<ElementId> for MemoryBlock {
    fn key(&self) -> ElementId {
        self.id()
    }

    fn slabs(&self) -> Vec<Arc<Slab<ElementId>>> {
        self.regions_by_worth(self.now())
    }
}
