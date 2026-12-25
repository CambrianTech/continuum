//! How arrivals enter a view within an epoch: each source's items rendered at the level the epoch holds them, appended
//! when their rendering changed, and the items a source of states no longer offers ended with its notice.

use std::collections::HashSet;

use super::*;

impl<T: Block> View<T> {
    pub(super) fn append(&mut self, sources: &[&dyn Source<T>], limit: Option<Admission<'_, T>>) -> Advance {
        let mut advance = Advance::default();
        self.last_by_source.clear();
        for source in sources {
            let name = source.name();
            let before = (advance.items, advance.chars);
            let (items, repeats) = repeat::resolve(
                &**source,
                source.items(),
                |earlier| self.holds_whole(&key(name, &earlier.key)),
                |item| !self.epoch.holds(&key(name, &item.key)),
            );
            for (mut item, repeat_of) in items.into_iter().zip(repeats) {
                let id = key(source.name(), &item.key);
                let repeat = repeat_of.is_some();
                if repeat {
                    self.repeats.insert(id.clone());
                }
                // A folded item is held by its source's fold block, fixed at the start: it
                // arrives on its own only when a later start raises it (the prefix never moves).
                // A covered item is in her view already, where her tail showed its element whole.
                // A withheld item waits for a start that funds its source (`View::withhold`).
                if self.folded.contains(&id) || self.covered.contains(&id) || self.withheld.contains(&id) {
                    continue;
                }
                // One element, one occurrence: an item whose element her epoch already shows under
                // another key (her act's tail showed act k; her actions now offer it as `#k`). Shown
                // whole there, she read it there: covered for the epoch.
                if !self.epoch.holds(&id) && self.epoch.holds_element(item.id()) {
                    if self.epoch.holds_element_whole(item.id()) {
                        self.covered.insert(id);
                    }
                    continue;
                }
                // An item with no pointer would leave her view entirely if collapsed (a peer's
                // new turn), so it always arrives whole: admission never drops what she has
                // not seen.
                // Admission prices in the caller's cost; with no limit every arrival is whole.
                let (oversized, whole_fits, summary_fits) = match &limit {
                    None => (false, true, false),
                    Some(admit) => {
                        let held = self.cost(admit.cost);
                        let whole = item.whole_cost(admit.cost);
                        let fits = |price: usize| held + price <= admit.limit;
                        (whole > admit.oversized, fits(whole), item.summary.as_ref().is_some_and(|summary| fits(admit.cost.block(summary))))
                    }
                };
                let level = if self.collapsed.contains(&id) {
                    Level::Pointer
                } else if self.summarized.contains(&id) {
                    Level::Summary
                } else if self.epoch.holds(&id) || item.pointer.is_none() || !oversized || whole_fits {
                    Level::Full
                } else if summary_fits {
                    self.summarized.insert(id.clone());
                    Level::Summary
                } else {
                    self.collapsed.insert(id.clone());
                    Level::Pointer
                };
                // A repeat renders its block where its whole would go; the receipt says which.
                let level = match (level, repeat_of) {
                    (Level::Full, Some(of)) => Level::Repeat { of },
                    (level, _) => level,
                };
                let visibility = item.visibility;
                let attribution = item.attribution.take(); // moved: the block carries it, the item is consumed below
                let element = item.id();
                let (level, text) = match level {
                    Level::Full => {
                        let pointer = item.pointer.clone();
                        self.returned(&id, crate::source::whole(&**source, item), pointer)
                    }
                    Level::Repeat { .. } => (level, Some(crate::source::whole(&**source, item))),
                    Level::Summary | Level::Page => (level, item.summary.or(item.pointer)),
                    Level::Pointer | Level::Folded => (level, item.pointer),
                };
                if let Some(text) = text {
                    let chars = text.chars();
                    if let Observed::Appended { .. } = self.epoch.observe(crate::epoch::Sighting { source: id, element: Some(element), level, text, visibility, attribution }) {
                        advance.items += 1;
                        advance.chars += chars;
                        advance.repeats += usize::from(repeat);
                    }
                }
            }
            for item in source.retired() {
                let chars = item.full.chars();
                if let Observed::Appended { .. } = self.epoch.retire(key(source.name(), &item.key), item.full) {
                    advance.items += 1;
                    advance.chars += chars;
                }
            }
            for (id, notice) in if source.states() { self.ended(&**source) } else { Vec::new() } {
                let chars = notice.chars();
                if let Observed::Appended { .. } = self.epoch.retire(id, notice) {
                    advance.items += 1;
                    advance.chars += chars;
                }
            }
            // Her per-act change rate, what the next start ranks by (an act's redo is not an act).
            if limit.is_none() {
                self.motion.act_saw(name, advance.items > before.0);
            }
            if advance.items > before.0 {
                self.last_by_source.push(SourceAdvance {
                    source: name.to_owned(),
                    items: advance.items - before.0,
                    chars: advance.chars - before.1,
                });
            }
        }
        self.appended.push(advance.chars);
        advance
    }

    /// A whole arriving for `id`: as itself, unless it is a state returning with exactly the bytes it showed before it
    /// ended, still standing above in this epoch's prompt; then it arrives at the newest end as its pointer, which names
    /// it and how to open it, so she reads it as current without its whole sent twice. With no pointer, or one no smaller
    /// than the whole, it arrives whole.
    fn returned(&self, id: &SourceId, whole: T, pointer: Option<T>) -> (Level, Option<T>) {
        match pointer {
            Some(pointer) if pointer.chars() < whole.chars() && self.epoch.whole_before_ended(id) == Some(&whole) => (Level::Pointer, Some(pointer)),
            _ => (Level::Full, Some(whole)),
        }
    }

    /// The items of `source` this epoch holds (their latest version not retired) that the source no
    /// longer offers, each with the notice that ends it, for a source of states ([`Source::ended`]).
    /// Its fold block and anything her tail covers are not its items to end.
    fn ended(&self, source: &dyn Source<T>) -> Vec<(SourceId, T)> {
        let offered: HashSet<String> = source.items().into_iter().map(|item| item.key).collect();
        let mut latest: std::collections::BTreeMap<&SourceId, bool> = std::collections::BTreeMap::new();
        for event in self.epoch.events().iter().filter(|event| event.source.is_of(source.name())) {
            latest.insert(&event.source, event.retired);
        }
        latest
            .into_iter()
            .filter(|(id, retired)| !retired && !self.covered.contains(*id))
            .filter_map(|(id, _)| {
                let item = id.key();
                (!item.starts_with(FOLD_KEY) && !offered.contains(item)).then(|| source.ended(item).map(|notice| (id.clone(), notice)))?
            })
            .collect()
    }
}
