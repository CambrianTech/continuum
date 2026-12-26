//! What her blocks were computed under beside her token ids.

use std::sync::Arc;

use continuum_persona_llama::Genes;
use llama::Model;

use crate::inference::backends::persona_scheduler::gene::{signature, Gene, WornGene};

/// What her blocks were computed under beside the token ids. The model is this context's own, and no
/// native media reaches this path (the prompt is text), so her gene set is the rest: its identity (ids
/// and scales), which is what two bases compare by; the genes themselves, with the files they were
/// loaded from, which are kept with her blocks when she stops; and the adapters while a turn handed
/// them to her or she loaded them again, so her prefix can be prefilled again under exactly them
/// (card 67af8fb2). A mind resumed from disk holds the identity and the genes, not the adapters.
#[derive(Clone, Default)]
pub(super) struct Basis {
    pub(super) genes: String,
    pub(super) sources: Arc<[Gene]>,
    pub(super) adapters: Option<Genes>,
}

impl PartialEq for Basis {
    fn eq(&self, other: &Self) -> bool {
        self.genes == other.genes
    }
}

impl Eq for Basis {}

impl std::fmt::Debug for Basis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Basis({:?})", self.genes)
    }
}

impl Basis {
    /// The basis a turn runs under, and its adapters as the engine applies them.
    pub(super) fn of(turn: &[WornGene]) -> (Self, Genes) {
        let adapters: Genes = turn.iter().map(|worn| (Arc::clone(&worn.adapter), worn.gene.scale)).collect::<Vec<_>>().into();
        let basis = Self {
            genes: signature(turn.iter().map(|worn| (&worn.gene, &worn.artifact))),
            sources: turn.iter().map(|worn| worn.gene.clone()).collect(),
            adapters: Some(Arc::clone(&adapters)),
        };
        (basis, adapters)
    }

    /// The basis of a mind resumed from disk: her genes' identity and the genes themselves, no adapters.
    pub(super) fn resumed(genes: String, sources: Vec<Gene>) -> Self {
        Self { genes, sources: sources.into(), adapters: None }
    }

    /// The adapters to prefill her prefix under: hers, the base model when she has none, or `None` when
    /// only their identity was kept.
    pub(super) fn served_genes(&self) -> Option<Genes> {
        match &self.adapters {
            Some(adapters) => Some(Arc::clone(adapters)),
            None if self.genes.is_empty() => Some(continuum_persona_llama::base_genes()),
            None => None,
        }
    }

    /// Her adapters, loaded again from the files her genes were kept with when only those were kept: a
    /// mind resumed from disk can then learn, or be brought to a lesson's context, before a turn of hers
    /// hands them back. Refused when her genes' files were not kept (a mind stopped before they were) or
    /// no longer name the genes her blocks were computed under: never a prefill under other genes.
    pub(super) fn held_or_loaded(&mut self, model: &Model, table: &parking_lot::Mutex<crate::inference::backends::llamacpp::GeneTable>) -> Result<Genes, String> {
        if let Some(genes) = self.served_genes() {
            return Ok(genes);
        }
        let refused = |gene: &Gene, why: crate::inference::backends::llamacpp::GeneLoadRefused| {
            format!("her gene {} could not be loaded again from {}: {why}", gene.id, gene.path.display())
        };
        // what her blocks were computed under is what those files hold now, or nothing is loaded or prefilled under them
        let unheld = || format!("her genes ({}) were not served, and the files kept with her blocks no longer hold them", self.genes);
        let held = self
            .sources
            .iter()
            .map(|gene| crate::inference::backends::llamacpp::GeneTable::identify(&gene.path).map_err(|why| refused(gene, why)))
            .collect::<Result<Vec<_>, String>>()?;
        if signature(self.sources.iter().zip(held.iter())) != self.genes {
            return Err(unheld());
        }
        let worn = self.sources.iter().map(|gene| table.lock().wear(model, gene).map_err(|why| refused(gene, why))).collect::<Result<Vec<_>, String>>()?;
        // a gene published between reading it and wearing it: what she would wear is checked, never what was read
        if signature(worn.iter().map(|worn| (&worn.gene, &worn.artifact))) != self.genes {
            return Err(unheld());
        }
        let adapters: Vec<_> = worn.into_iter().map(|worn| (worn.adapter, worn.gene.scale)).collect(); // cold: a resumed mind's genes reloaded from their files, beside disk reads
        let genes: Genes = adapters.into();
        self.adapters = Some(Arc::clone(&genes));
        continuum_base::probe!(class = "persona.engine.genes_loaded", genes = %self.genes, count = self.sources.len() as u64,
            "a resumed mind's genes were loaded again from the files kept with her blocks");
        Ok(genes)
    }
}

/// Whose blocks a basis is said for: a resident mind's, kept across turns and restarts, or a one-off
/// turn's, whose blocks end with it.
pub(super) enum Holder {
    Resident(uuid::Uuid),
    /// An unkeyed turn under a fresh id: never said, so its writer is never claimed (Codex on #6318
    /// at 707e72c05: each one-off held a writer forever and every driver start said it cold again).
    OneOff,
    /// An external session's blocks: kept between its calls under this basis, and never said on the node, since no
    /// mind's composer holds scales against them and nothing of it survives a restart.
    External,
}

impl Basis {
    /// This basis, said on the node as what a resident's blocks hold now (`applied_basis`, card
    /// 81af5ae5): the composer holds her scales against it, so a restart keeps them.
    pub(super) fn applied(self, holder: Holder) -> Self {
        self.applied_in(holder, crate::inference::applied_basis::Sayings::node())
    }

    fn applied_in(self, holder: Holder, sayings: &crate::inference::applied_basis::Sayings) -> Self {
        if let Holder::Resident(persona) = holder {
            let genes = self.sources.iter().map(|gene| crate::inference::applied_basis::AppliedGene { path: gene.path.clone(), scale: gene.scale }).collect();
            sayings.say(persona, crate::inference::applied_basis::AppliedBasis { genes });
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::applied_basis::Sayings;

    // what this catches (Codex on #6318 at 707e72c05 and ef3900ab7): one-off turns, each under a fresh id,
    // said and claiming a writer forever, so the writers and every driver start's sayings grow without
    // bound. Counted on sayings of the test's own, so nothing else running can move the count.
    #[test]
    fn one_off_turns_claim_no_writer_and_a_resident_claims_one() {
        let sayings = Sayings::on(Box::leak(Box::new(continuum_sage::component::Bus::new())));
        for _ in 0..64 {
            let _ = Basis::default().applied_in(Holder::OneOff, &sayings);
        }
        assert_eq!(sayings.writers(), 0, "64 one-offs claim no writer");
        let resident = uuid::Uuid::new_v4();
        let _ = Basis::default().applied_in(Holder::Resident(resident), &sayings);
        let _ = Basis::default().applied_in(Holder::Resident(resident), &sayings);
        assert_eq!(sayings.writers(), 1, "a resident claims one writer, however often she is said");
        sayings.begin(&[]);
        assert_eq!(sayings.writers(), 1, "a driver start says her cold on the writer she has");
    }
}
