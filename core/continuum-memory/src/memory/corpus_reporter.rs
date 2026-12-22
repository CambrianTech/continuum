//! Every mind's recall corpus answers to the one memory owner: RAM sizes it, never an entry cap of
//! ours (ONE-BUDGET; Joel, 2026-10-29). Under a host deficit the corpora give back their share as
//! whole corpora, the least recently touched first; each hydrates from her durable store on her
//! next touch. The caps of 2,000 memories and 2,000 events it replaced (until 2026-12-22) trimmed
//! on append only, and for good: a trimmed memory never came back while the core ran.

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

    /// It wants to keep everything it holds; any of it can go under a deficit.
    fn budget(&self) -> MemoryBudgetSpec {
        let held = self.manager.corpus_bytes();
        MemoryBudgetSpec { name: NAME.to_string(), priority: PRIORITY, min_bytes: 0, preferred_bytes: held, max_bytes: held }
    }

    fn report(&self) -> ModuleMemoryReport {
        let bytes = self.manager.corpus_bytes();
        ModuleMemoryReport { name: NAME.to_string(), bytes, detail: format!("{} minds' recall corpora", self.manager.corpora.len()), can_shed: true }
    }

    fn priority(&self) -> MemoryPriority {
        PRIORITY
    }

    fn can_shed(&self) -> bool {
        true
    }

    /// Give back this reporter's share of its priority's deficit: whole corpora, the coldest first.
    fn shed_load(&self, _level: PressureLevel) {
        let held = self.manager.corpus_bytes();
        let over = self.pressure.borrow().share_of_deficit(PRIORITY, held);
        if over == 0 {
            return;
        }
        let shed = self.manager.shed_corpora(over);
        continuum_base::probe!(
            class = "memory.corpus.shed",
            held_bytes = held,
            over_bytes = over,
            corpora = shed.corpora as u64,
            shed_bytes = shed.bytes,
            "minds' recall corpora gave back their share of the host deficit, the least recently touched first; each hydrates from her store on her next touch"
        );
    }
}
