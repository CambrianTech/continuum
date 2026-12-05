//! A block as the pager moves it (UNIFIED-PAGING.md, "Blocks of blocks: a tree"): the regions of every block in its
//! subtree, each shared block once, ordered by what keeping the forms in each region fast is worth, so the pager
//! brings the most worth first and the block, never the pager, decides worth.

use std::collections::HashSet;

use continuum_blocks::pager::{Ranked, Subtree};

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

    /// Every region in its subtree with its worth at `now`, most worth first.
    pub fn regions_by_worth(&self, now: u64) -> Vec<Ranked<ElementId>> {
        let mut ranked: Vec<Ranked<ElementId>> = Vec::new();
        self.walk(&mut HashSet::new(), &mut |home| {
            let regions = home.regions();
            if !regions.is_empty() {
                let worth = home.home_worth(now);
                ranked.extend(regions.into_iter().map(|slab| Ranked { slab, worth }));
            }
        });
        ranked.sort_by(|a, b| b.worth.total_cmp(&a.worth));
        ranked
    }

    /// The latest frame anything in reach happened in (its own states, or a read under it): the "now" the pager
    /// orders its regions at.
    pub(crate) fn now(&self) -> u64 {
        match self.last_touched() {
            Some(touched) => self.history.last_frame().max(touched),
            None => self.history.last_frame(),
        }
    }
}

impl Subtree<ElementId> for MemoryBlock {
    fn key(&self) -> ElementId {
        self.id()
    }

    fn ranked(&self) -> Vec<Ranked<ElementId>> {
        self.regions_by_worth(self.now())
    }
}
