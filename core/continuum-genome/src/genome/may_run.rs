//! Which of her genes a turn may run: one rule, asked by the composer for her turns and by the examiner for the genome
//! she sits an exam in.
//!
//! A gene is hers once trained (Joel, 2026-10-10; `gene_trial::Standing::may_run`), before any verdict, except one that
//! could only have taught her silence. Every speech-discipline lesson is an echo gated at the Speak seam and taught as
//! the silence token (`cognition::training_sources`), so its gene may have learned to pass on everything. Only its
//! exam, which asks her to answer as well as to stay quiet, can show that it did not: until that verdict it does not
//! run.

use super::gene_trial::Standing;
use crate::ai::types::ActiveAdapterRequest;

/// The trait whose genes learn only when to stay silent. A gene is named by the trait it was trained for.
pub const SPEECH_DISCIPLINE_TRAIT: &str = "speech-discipline";

/// Whether a turn may run `gene`, standing as it does in her genome.
fn may_run(gene: &ActiveAdapterRequest, standing: Standing) -> bool {
    standing.may_run() && !(standing == Standing::Pending && gene.name == SPEECH_DISCIPLINE_TRAIT)
}

/// The genes of `pool` a turn may run.
pub fn runnable(pool: &[(ActiveAdapterRequest, Standing)]) -> impl Iterator<Item = &ActiveAdapterRequest> + Clone {
    pool.iter().filter(|(gene, standing)| may_run(gene, *standing)).map(|(gene, _)| gene)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pool: &[(ActiveAdapterRequest, Standing)]) -> Vec<&str> {
        runnable(pool).map(|gene| gene.name.as_str()).collect()
    }

    // what this catches (IntelMac and the 5090, 2026-12-26: 293 of 293 and 182 of 182 trained speech-discipline examples
    // complete to the silence token, and no exam ever sat one of their genes): a gene that learned only silence running
    // on her turns before the exam that asks her to answer too, that rule reaching any other gene she trained, or
    // outliving the verdict.
    #[test]
    fn a_gene_that_learned_only_silence_runs_only_after_its_exam() {
        let gene = |name: &str| ActiveAdapterRequest { name: name.into(), path: format!("/g/{name}.gguf"), domain: String::new(), scale: 1.0 };
        let pending = [(gene("code"), Standing::Pending), (gene(SPEECH_DISCIPLINE_TRAIT), Standing::Pending)];
        assert_eq!(names(&pending), ["code"], "her code gene is hers once trained; her silence waits for its exam");
        let adopted = [(gene("code"), Standing::Pending), (gene(SPEECH_DISCIPLINE_TRAIT), Standing::Adopted)];
        assert_eq!(names(&adopted), ["code", SPEECH_DISCIPLINE_TRAIT], "examined and adopted, it runs");
    }
}
