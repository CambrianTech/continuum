//! What the engine charges a held token, read from every mind it serves (`continuum_context::price::EngineCost`).
//! Each mind keeps her own fit in her working memory, checkpointed with it; she publishes it here each time she prices
//! herself, and the engine's cost is the pool of every published fit on the same engine and model. Nothing here is
//! persisted: each fit already is, and a restart repopulates the pool as minds act.

use continuum_context::price::{ActTimeFit, EngineCost};
use uuid::Uuid;

use super::WorkingSetRegistry;
use crate::cognition::working_memory::act_times::ServedBy;

impl WorkingSetRegistry {
    /// Publish `persona`'s fit on `served`, and read the engine's cost there pooled over every mind's fit, hers among
    /// them.
    pub fn engine_cost(&self, persona: Uuid, served: &ServedBy, fit: ActTimeFit) -> EngineCost {
        self.act_times.insert((persona, served.clone()), fit);
        // Fits copied out first, so no map guard is held while they are pooled.
        let fits: Vec<ActTimeFit> = self.act_times.iter().filter(|entry| entry.key().1 == *served).map(|entry| *entry.value()).collect();
        EngineCost::pooled(&fits)
    }
}
