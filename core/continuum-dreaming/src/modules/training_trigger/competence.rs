//! Which gene a competence trains (card 4114a2c6): the signature minted from the examples in hand,
//! and the decision against her surprise, her signature store, her trials and the hub (join, await,
//! reuse, fork, mint; GENE-REUSE-FORK-MINT.md). Moved out of `genome/job-create` so in-place
//! learning decides what a bucket seats by the same rule; job-create calls it until it is deleted.

use crate::genome::competence::Decision;
use crate::genome::fine_tuning::types::TrainingExample;
use crate::genome::gene_trial::{Adoption, TrialState};
use crate::genome::signature::GeneSignature;

/// The embedding-space signature of a corpus, named `name` (an inline dataset is named by its trait),
/// minted from parts that arrive one submission row at a time: each part's
/// texts are hashed and embedded and then dropped, and only the vectors are kept. The signature, its
/// corpus hash and its size are those of minting the whole corpus at once; the memory is one part's
/// text plus the vectors. On the 5090 a bucket held as text was 4.67 GB, and a cold start that minted
/// from it hit the host memory guard at ~42 GiB (Codex, 2026-12-07).
pub(crate) struct SignatureMint {
    trace: SignatureTrace,
    name: String,
    embedder: std::sync::Arc<dyn crate::ai::embedding::EmbeddingProvider>,
    corpus: CorpusHash,
    /// Every text's vector, in corpus order: one per text added.
    embeddings: Vec<Vec<f32>>,
}

impl SignatureMint {
    pub(crate) async fn begin(persona: uuid::Uuid, name: String) -> Self {
        let mut trace = SignatureTrace::begin(persona);
        let embedder = crate::ai::embedding::resolve_recall_embedder_local().await;
        trace.reached("embedder_resolved", 0, 0);
        Self { trace, name, embedder, corpus: CorpusHash::default(), embeddings: Vec::new() }
    }

    /// Hash and embed one part of the corpus.
    pub(crate) async fn add<'a>(&mut self, examples: impl Iterator<Item = &'a TrainingExample> + Send) -> Result<(), String> {
        let texts = self.corpus.add(examples);
        if texts.is_empty() {
            return Ok(());
        }
        let embedded = GeneSignature::embed(&texts, &self.embedder).await?;
        self.embeddings.extend(embedded);
        self.trace.reached("embedded", self.embeddings.len(), self.corpus.hasher.bytes() as usize); // as: a probe's byte count
        Ok(())
    }

    /// The signature of every part added, or `None` when a part or the mint failed: the learning
    /// proceeds and the gene routes by fallback.
    pub(crate) fn finish(mut self, trait_kind: &str, added: Result<(), String>) -> Option<GeneSignature> {
        let corpus = self.corpus.finish(self.name);
        let minted = added.and_then(|()| GeneSignature::of_embeddings(&self.embeddings, corpus, &self.embedder, continuum_base::time::EpochMs::now().millis()));
        self.trace.done = true;
        match minted {
            Ok(sig) => Some(sig),
            Err(e) => {
                tracing::warn!(trait_kind = %trait_kind, error = %e, "gene signature mint failed — learning proceeds, gene will route by fallback");
                None
            }
        }
    }
}

/// A corpus's provenance hashed as its parts arrive: each example framed as `prompt\ncompletion`, the
/// texts joined by a newline, so the hash and size are those of the one joined string of every text.
#[derive(Default)]
struct CorpusHash {
    hasher: crate::cognition::inbox_admission::ContentHasher,
    texts: usize,
}

impl CorpusHash {
    /// Hash `examples`' texts into the corpus and return them, framed, for embedding.
    fn add<'a>(&mut self, examples: impl Iterator<Item = &'a TrainingExample>) -> Vec<String> {
        let texts: Vec<String> = examples.map(|ex| format!("{}\n{}", ex.prompt, ex.completion)).collect();
        for text in &texts {
            if self.texts > 0 {
                self.hasher.update("\n");
            }
            self.hasher.update(text);
            self.texts += 1;
        }
        texts
    }

    fn finish(self, name: String) -> crate::genome::corpus_ref::CorpusRef {
        let size_bytes = self.hasher.bytes();
        crate::genome::corpus_ref::CorpusRef { name, content_hash: self.hasher.finish(), size_bytes, source_url: None }
    }
}

/// A signature's stages, timed apart (Codex on the 5090 standalone, 2026-11-22: 23 of 90 signatures
/// took over 2 s, the longest 29.68 s, while embedding 26,407 texts took 177-200 ms): each stage
/// names the ms since the previous one, so formatting and hashing, resolving the embedder, and
/// embedding (with whatever scheduling each waited on) are told apart; a signature dropped before
/// its end says which stage it never left.
struct SignatureTrace {
    persona: uuid::Uuid,
    began: std::time::Instant,
    last: std::time::Instant,
    stage: &'static str,
    done: bool,
}

impl SignatureTrace {
    fn begin(persona: uuid::Uuid) -> Self {
        let now = std::time::Instant::now();
        continuum_base::probe!(class = "training.signature.stage", persona = %persona, stage = "begin", "a bucket's gene signature begins");
        Self { persona, began: now, last: now, stage: "begin", done: false }
    }

    fn reached(&mut self, stage: &'static str, texts: usize, bytes: usize) {
        let now = std::time::Instant::now();
        continuum_base::probe!(class = "training.signature.stage", persona = %self.persona, stage, texts = texts as u64, bytes = bytes as u64,
            stage_ms = now.duration_since(self.last).as_secs_f64() * 1000.0, total_ms = now.duration_since(self.began).as_secs_f64() * 1000.0,
            "a gene signature stage ended");
        self.last = now;
        self.stage = stage;
    }
}

impl Drop for SignatureTrace {
    fn drop(&mut self) {
        if !self.done {
            continuum_base::probe!(class = "training.signature.stage", persona = %self.persona, stage = "abandoned", after = self.stage,
                total_ms = self.began.elapsed().as_secs_f64() * 1000.0, "a gene signature was dropped before it ended");
        }
    }
}

/// Whose competence is being decided, and from how many examples.
pub(crate) struct Asking<'a> {
    pub(crate) persona_id: uuid::Uuid,
    pub(crate) persona_name: &'a str,
    pub(crate) trait_kind: &'a str,
    pub(crate) base_model: &'a str,
    pub(crate) examples: usize,
}

/// Decide what `asking`'s competence `sig` trains: `in_flight` is the work of hers already learning
/// nearby (its id and signature). An unreadable trial file refuses: nothing is decided blind.
pub(crate) async fn decide(
    asking: &Asking<'_>,
    sig: &GeneSignature,
    adoption: &Result<Adoption, crate::genome::gene_trial::AdoptRefusal>,
    in_flight: &[(uuid::Uuid, GeneSignature)],
) -> Result<Decision, String> {
    let Asking { persona_id, persona_name, trait_kind, base_model, examples } = *asking;
    use crate::genome::competence::{decide_with_pending, nearest_in_store, nearest_pending, Competence, Surprise, SIM_FORK};
    let competence = Competence {
        centroid: sig.centroid.clone(),
        members: (0..examples).collect(),
        cohesion: 1.0, // one bucket is one competence here; clustering within it is step 2's follow-on
        representative: 0,
    };
    // The signature store lives beside the manifest the adoption serves through: ONE
    // derivation of the path, in tests and in production alike.
    let adoption = match adoption.as_ref() {
        Ok(a) => a,
        Err(refusal) => return Err(format!("her trial file has no place: {refusal}")),
    };
    let store_path = adoption.manifest().with_file_name("signatures.json");
    let store = crate::genome::signature::SignatureStore::load_at(&store_path)
        .unwrap_or_default(); // unwrap_or_default: no store yet = nothing near, which decides "mint" honestly
    // HER TRIALS, read once and LOUD when unreadable (Cormac on #4794): a corrupt
    // trial file read as empty would let a fork or a mint go ahead beside her open
    // trial, and would offer a retired gene back. Nothing is decided blind.
    let trials = match adoption.trials().load() {
        Ok(t) => t,
        Err(e) => return Err(format!("her trial file could not be read: {e}")),
    };
    // A pre-1970 clock reads 0: every tally falls outside its window (not measured,
    // which never halts training) and every open trial reads live (held, never
    // forked beside).
    let now_ms = continuum_base::time::EpochMs::now().millis();
    let hers = |t: &&crate::genome::gene_trial::GeneTrial| t.persona_id == persona_id;
    // Residency is HERS: a gene her work holds open or promoted on this base. The
    // node's manifest carries every citizen's genes; a teammate's promoted gene near
    // her competence is a reuse for her, never a fork (Cormac on #4794, point 7).
    let resident: Vec<std::path::PathBuf> = trials
        .iter()
        .filter(hers)
        .filter(|t| t.base_model_id == base_model && matches!(t.state, TrialState::Trial | TrialState::Promoted))
        .map(|t| t.path.clone())
        .collect();
    // A gene her work already decided against, or left unjudged, is never offered
    // back as a reuse, from the store or the hub.
    let retired: Vec<std::path::PathBuf> = trials
        .iter()
        .filter(hers)
        .filter(|t| matches!(t.state, TrialState::Retired | TrialState::Expired))
        .map(|t| t.path.clone())
        .collect();
    // ONE LOOKUP, THREE SOURCES (GENE-REUSE-FORK-MINT.md §5): her store first; the
    // hub only when the store has nothing within fork distance, since a hub
    // probe costs a network read per candidate and local knowledge, when it is
    // near, is the answer. The mesh (peers' stores over airc) is the source
    // between them, not yet wired. Only a Reuse decision ever pulls weights.
    let local = nearest_in_store(&competence, &store, &sig.embedder, &resident, &retired);
    let (nearest, source) = match local {
        Some(n) if n.similarity >= SIM_FORK => (Some(n), "store"),
        local => match crate::commands::genome_share::nearest_on_hub(&competence, &sig.embedder, &base_model, None, 20, &retired).await {
            Some(hub) if local.as_ref().is_none_or(|l| hub.similarity > l.similarity) => (Some(hub), "hub"),
            _ => (local, "store"),
        },
    };
    // A JOB OF HERS ALREADY TRAINING THIS COMPETENCE is checked before any branch
    // that would train: the board's watched jobs for this persona and base, by the
    // signature each was minted with. Four Mints for one card's credit (the 5090,
    // 2026-10-05) is the falsifier this closes.
    let in_flight_near = nearest_pending(
        &competence,
        &sig.embedder,
        in_flight.iter().map(|(id, signature)| (*id, signature)),
    );
    // A GENE THAT JUST LANDED for this competence and is still settling: ONE
    // matching rule, the bucket's key (her, this trait, this base), the same rule
    // the trigger holds the bucket by (Cormac on #4794, point 4: two rules churned
    // a bucket between them). The signature similarity rides along as a measurement,
    // never as the decision; past its settling window a gene holds nothing and is
    // simply resident (`nearest`).
    let on_trial = trials
        .iter()
        .filter(hers)
        .filter(|t| t.base_model_id == base_model && t.alias == trait_kind && t.is_settling(now_ms))
        .map(|t| crate::genome::competence::Pending {
            id: t.id,
            similarity: store.by_path.get(&t.path.display().to_string()).and_then(|s| s.similarity_in(&sig.embedder, &competence.centroid)).unwrap_or(1.0), // 1.0 = the key already says it is this competence; the number is a measurement when the signature exists
        })
        .max_by(|a, b| a.similarity.total_cmp(&b.similarity));
    // HER SURPRISE, read from her own strip: the verdict surprise (#4774, her stated
    // expectations against the room's verdicts, every activity folded by counts).
    // `S(C)` is this until the model surprise is measured per competence
    // (GENE-REUSE-FORK-MINT.md §3). Not yet judged is not low.
    let surprise = crate::persona::senses::of(persona_id).and_then(|senses| senses.awareness(now_ms))
        .and_then(|a| a.verdict_surprise());
    let decision = decide_with_pending(
        surprise.map_or(Surprise::NotYetMeasured, |v| Surprise::Measured { s: v.s }),
        nearest.as_ref(),
        in_flight_near.as_ref(),
        on_trial.as_ref(),
    );
    continuum_base::probe!(
        class = "genome.decision",
        persona = %persona_name,
        trait_kind = %trait_kind,
        examples = examples as u64,
        branch = ?decision,
        nearest = %nearest.as_ref().map(|n| n.gene.to_string()).unwrap_or_default(), // "" = nothing in any source
        similarity = nearest.as_ref().map(|n| n.similarity).unwrap_or(0.0), // 0.0 = nothing in any source
        nearest_resident = nearest.as_ref().is_some_and(|n| n.resident),
        source,
        in_flight = %in_flight_near.as_ref().map(|j| j.id.to_string()).unwrap_or_default(), // "" = no job of hers training nearby
        on_trial = %on_trial.as_ref().map(|t| t.id.to_string()).unwrap_or_default(), // "" = no gene of hers on trial nearby
        retired = retired.len() as u64,
        surprise = if surprise.is_some() { "verdict" } else { "not_measured" },
        s = surprise.map(|v| v.s).unwrap_or(0.0), // 0.0 = not measured; read `surprise` first
        judged = surprise.map(|v| v.judged).unwrap_or(0) as u64, // 0 = not measured; read `surprise` first
        "a full bucket decided: join, await, reuse, fork or mint, against her surprise, her store, her trials and the hub"
    );
    Ok(decision)
}

/// Reuse `gene` for `asking`'s competence: pull it when it is on the hub, then adopt it for trial
/// on her cards, with no training. Every outcome is probed; a refusal leaves the examples pending.
pub(crate) async fn reuse(
    asking: &Asking<'_>,
    gene: &crate::genome::competence::GeneRef,
    similarity: f32,
    adoption: &Result<Adoption, crate::genome::gene_trial::AdoptRefusal>,
) {
    use crate::genome::competence::GeneRef;
    let path = match gene {
        GeneRef::Local { path } => path.clone(),
        GeneRef::Hub { repo } => {
            let pulled = crate::commands::genome_share::pull_gene(&crate::commands::genome_share::GenomePullParams {
                repo: repo.clone(),
                base_model: asking.base_model.to_owned(),
                alias: Some(asking.trait_kind.to_owned()),
            })
            .await;
            match pulled {
                Ok(r) => std::path::PathBuf::from(r.path),
                Err(e) => {
                    continuum_base::probe!(
                        class = "genome.reuse.refused",
                        persona = %asking.persona_name,
                        trait_kind = %asking.trait_kind,
                        gene = %gene,
                        error = %e,
                        "the hub gene this competence would reuse did not pull: no trial, no learning; the examples stay pending"
                    );
                    return;
                }
            }
        }
    };
    let adopted = adoption
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|a| a.adopt(asking.persona_id, asking.trait_kind, &path, asking.base_model, None, continuum_base::time::EpochMs::now().millis()));
    match adopted {
        Ok(trial) => {
            continuum_base::probe!(
                class = "genome.reused",
                persona = %asking.persona_name,
                trait_kind = %asking.trait_kind,
                examples = asking.examples as u64,
                gene = %gene,
                path = %path.display(),
                similarity = similarity,
                trial = %trial.id,
                "an existing gene carries this competence: adopted, no training; with no learning here the examiner receipts it unexaminable"
            );
        }
        Err(refusal) => {
            continuum_base::probe!(
                class = "genome.reuse.refused",
                persona = %asking.persona_name,
                trait_kind = %asking.trait_kind,
                gene = %gene,
                refusal = %refusal,
                "the gene this competence would reuse was not adopted: no trial, no learning; the examples stay pending"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::training_trigger::test_support::ex;

    // what this catches (the 5090, 2026-12-07): a corpus hashed one submission row at a time naming a
    // different provenance than the one joined string of every text it replaced (Codex's fixture on
    // Kimi's real bucket: sha256:06872f9e..., 131,116,545 framed bytes), so a bounded mint would mint
    // a signature whose corpus no reader can verify against the journal.
    #[test]
    fn a_corpus_hashed_in_parts_is_the_hash_of_its_joined_texts() {
        let rows = [vec![ex("q1", "a1"), ex("q2", "a2")], vec![], vec![ex("q3", "a3")]];
        let mut corpus = CorpusHash::default();
        let mut framed = Vec::new();
        for row in &rows {
            framed.extend(corpus.add(row.iter()));
        }
        let joined = framed.join("\n");
        let hashed = corpus.finish("inline:geography".into());
        assert_eq!(hashed.content_hash, crate::cognition::inbox_admission::content_hash_sha256(&joined));
        assert_eq!(hashed.size_bytes, joined.len() as u64); // as: a fixture's length fits
        assert_eq!(joined, "q1\na1\nq2\na2\nq3\na3", "each example framed as prompt and completion, the texts joined by a newline");
    }
}
