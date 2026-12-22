//! Every mind's recall corpus answers to the one memory owner: RAM sizes it, never an entry cap of
//! ours (ONE-BUDGET; Joel, 2026-10-29). Under a host deficit the corpora give back their share as
//! vectors, the least recently touched corpus first; her memories stay, and a released vector is
//! rebuilt from its text on a later recall. The caps of 2,000 memories and 2,000 events it replaced
//! (until 2026-12-22) trimmed memories on append only, and for good.

use std::sync::Arc;

use tokio::sync::watch;

use super::PersonaMemoryManager;
use crate::system_resources::{
    MemoryBudgetSpec, MemoryPriority, MemoryReporter, ModuleMemoryReport, PressureLevel, PressureSnapshot,
};

const NAME: &str = "memory_corpora";
/// Active persona state, as the priority's own doc places it: caches that rebuild for free shed first.
const PRIORITY: MemoryPriority = MemoryPriority::Interactive;

/// The memory monitor's reporter for every mind's corpus.
pub struct CorpusReporter {
    manager: Arc<PersonaMemoryManager>,
    /// The monitor's published snapshot: `shed_load` runs right after it is published.
    pressure: watch::Receiver<PressureSnapshot>,
}

impl CorpusReporter {
    pub fn new(manager: Arc<PersonaMemoryManager>, pressure: watch::Receiver<PressureSnapshot>) -> Self {
        Self { manager, pressure }
    }
}

impl MemoryReporter for CorpusReporter {
    fn name(&self) -> &'static str {
        NAME
    }

    /// It wants to keep everything it holds; its floor is what no shed can release (records, text,
    /// event vectors).
    fn budget(&self) -> MemoryBudgetSpec {
        let bytes = self.manager.corpus_bytes();
        MemoryBudgetSpec {
            name: NAME.to_string(),
            priority: PRIORITY,
            min_bytes: bytes.held.saturating_sub(bytes.releasable), // releasable is part of held
            preferred_bytes: bytes.held,
            max_bytes: bytes.held,
        }
    }

    fn report(&self) -> ModuleMemoryReport {
        let bytes = self.manager.corpus_bytes();
        ModuleMemoryReport {
            name: NAME.to_string(),
            bytes: bytes.held,
            detail: format!("{} minds' recall corpora, {} bytes of memory vectors releasable", self.manager.corpora.len(), bytes.releasable),
            can_shed: bytes.releasable > 0,
        }
    }

    fn priority(&self) -> MemoryPriority {
        PRIORITY
    }

    fn can_shed(&self) -> bool {
        self.manager.corpus_bytes().releasable > 0
    }

    /// Give back this reporter's share of its priority's deficit, out of what it can release: memory
    /// vectors, the coldest corpus first.
    fn shed_load(&self, _level: PressureLevel) {
        let bytes = self.manager.corpus_bytes();
        let over = self.pressure.borrow().share_of_deficit(PRIORITY, bytes.held).min(bytes.releasable);
        if over == 0 {
            return;
        }
        let shed = self.manager.shed_corpora(over);
        continuum_base::probe!(
            class = "memory.corpus.shed",
            held_bytes = bytes.held,
            releasable_bytes = bytes.releasable,
            over_bytes = over,
            corpora = shed.corpora as u64,
            shed_bytes = shed.bytes,
            "minds' recall corpora released memory vectors for their share of the host deficit, the least recently touched first; memories and events stay, memory vectors rebuild on recall"
        );
    }
}
