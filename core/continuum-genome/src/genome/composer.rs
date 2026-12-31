//! Her PHENOTYPE for a turn: which of her genes shape it, and at what scale
//! (GENE-REUSE-FORK-MINT §3d, the APPLIED tier). Every gene whose region the turn's perception
//! is inside, several at once, weighted by how deep inside each one is, the way a mixture of
//! experts routes. Joel, 2026-10-24: "Goal was many with weights."
//!
//! The one composer. The turn sites ask [`compose`]; the pure core is [`select`]; an examiner
//! compares `P` with [`Phenotype::without`] one gene (that gene at 0, every other unchanged).
//!
//! # The rule
//!
//! - **Inside.** A gene's floor `f` is its own spread
//!   ([`GeneSignature::region`](crate::genome::signature::GeneSignature): the 10th-percentile
//!   similarity of its own corpus, filed at mint), never below the space's measured unrelated
//!   null + 2σ (a diffuse gene must not ride every turn). A gene with neither, or signed in
//!   another embedding space, cannot be routed by distance: it runs at its trained scale as every
//!   gene did before routing existed (a gene never leaves her head by silence), named unrouted.
//! - **Weight.** `a = clamp((sim - f) / (1 - f), 0, 1)`: 0 at the floor, 1 at the center, so a
//!   broad gene and a narrow one compare on the same footing. The `capacity` heaviest are kept
//!   (the genes the engine holds on the device; the working-set owner says how many), and each
//!   runs at `a / max(1, Σa)`: one gene alone runs at its depth, never above its trained 1.0, and
//!   the deltas of several never sum past one trained adapter's magnitude.
//! - **Hysteresis.** A gene enters at its floor (distance `r = 1 - f`) and stays until the
//!   distance passes `1.5 r` (§3d), so a topic at a region's edge does not switch it every turn.
//! - **Held while the set holds.** The engine clears a slot's KV whenever its adapter scales
//!   change at all (fork `are_lora_equal` compares scales exactly; server-context
//!   `lora_should_clear_cache`), so re-weighting each turn would re-prefill her whole context
//!   every turn. Scales are computed when the routed SET changes (which costs that re-prefill
//!   anyway) and held bit-identical until it changes again. A gene kept only by hysteresis has
//!   `a = 0`, so the next recompute drops it.
//! - **No perception, no change.** Without a perception embedding, routed genes stay as they were.

use super::known_trials::{Damaged, Known};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use continuum_base::mind_room::Stream;
use uuid::Uuid;

use crate::ai::types::ActiveAdapterRequest;
use crate::genome::gene_trial::Standing;
use crate::genome::may_run::runnable;
use crate::genome::signature::{GeneSignature, SignatureStore};

/// How many σ above the space's unrelated null a region edge must sit: the same 2σ
/// discipline recall gates with (`recall_faculty`'s significance ranker).
const NULL_SIGMAS: f32 = 2.0;

/// The leave edge's distance, as a multiple of the enter edge's (GENE-REUSE-FORK-MINT §3d:
/// "enter at r, leave at 1.5 r").
const LEAVE_AT_ENTER_DISTANCES: f32 = 1.5;

/// A routed gene's depth `a` on its region's edge (outside it, it does not run) and at its center
/// (fully inside): the unit interval its weight is read on, never a size.
const ON_THE_EDGE: f32 = 0.0;
const AT_THE_CENTER: f32 = 1.0;

/// The turn's perception, embedded once by the caller (the composer stays pure and sync).
#[derive(Debug, Clone, Copy)]
pub struct Need<'a> {
    pub embedder_id: &'a str,
    pub vector: &'a [f32],
    /// The space's MEASURED unrelated-cosine null `(mean, std)`, when known.
    pub unrelated_null: Option<(f32, f32)>,
}

/// One gene she could run this turn, with its signature when one was minted.
#[derive(Debug, Clone)]
pub struct Candidate<'a> {
    pub gene: ActiveAdapterRequest,
    pub signature: Option<&'a GeneSignature>,
}

/// How a considered gene was routed this turn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Route {
    /// Compared by distance: its similarity, the edges it was held to, its depth `a`.
    Distance { similarity: f32, floor: f32, leave: f32, weight: f32, inside: bool },
    /// No usable signature in the need's space: applied at its trained scale.
    Unrouted,
    /// Signed, but the turn had no need to compare: kept as it was.
    Kept,
}

/// One row of "why was this gene in her head" (the `genome.select` probe).
#[derive(Debug, Clone, PartialEq)]
pub struct Considered {
    pub name: String,
    pub path: String,
    pub route: Route,
    /// The scale it runs at this turn; 0 = off.
    pub scale: f64,
}

/// A phenotype: the genes a turn runs with and their engine scales, heaviest first. Empty = the
/// base alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Phenotype {
    pub genes: Vec<ActiveAdapterRequest>,
}

impl Phenotype {
    /// `P ∖ g`: the same phenotype with gene `path` off and every other gene at its scale in `P`
    /// (the examiner's comparison: `g` at its weight vs at 0, nothing else moved).
    pub fn without(&self, path: &str) -> Phenotype {
        Phenotype { genes: self.genes.iter().filter(|g| g.path != path).cloned().collect() }
    }

    /// The scale `path` runs at in this phenotype; 0 when it is not in it.
    pub fn scale_of(&self, path: &str) -> f64 {
        self.genes.iter().find(|g| g.path == path).map_or(0.0, |g| g.scale)
    }
}

/// What [`select`] decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub phenotype: Phenotype,
    pub considered: Vec<Considered>,
    /// The applied set or a scale differs from the previous turn's: the engine clears her
    /// slot's KV and she re-prefills her context.
    pub changed: bool,
}

/// PURE: the floor (enter edge) and leave edge of a signed gene in the perception's space, or
/// `None` when it cannot be routed (no region and no measured null).
fn edges(signature: &GeneSignature, need: &Need<'_>) -> Option<(f32, f32)> {
    let null_edge = need.unrelated_null.map(|(mean, std)| mean + NULL_SIGMAS * std);
    let floor = match (signature.region, null_edge) {
        (Some(region), Some(null)) => region.max(null),
        (Some(region), None) => region,
        (None, Some(null)) => null,
        (None, None) => return None,
    };
    Some((floor, 1.0 - LEAVE_AT_ENTER_DISTANCES * (1.0 - floor)))
}

/// What she runs now, by gene path: the scales her held blocks were computed under, as the engine
/// says them (`applied_basis`). Empty: nothing held, or the base alone.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Held(BTreeMap<PathBuf, f64>);

impl FromIterator<(PathBuf, f64)> for Held {
    fn from_iter<I: IntoIterator<Item = (PathBuf, f64)>>(genes: I) -> Self {
        Self(genes.into_iter().collect())
    }
}

impl Held {
    /// What the blocks of `stream` (one of her streams, by its id) hold, as the engine last said it. A stream it
    /// has not said (cold here) holds nothing, so her scales are computed fresh: there is no context to keep.
    pub fn of(stream: Uuid) -> Self {
        match crate::inference::applied_basis::of(stream) {
            crate::inference::applied_basis::Applied::Observed(basis) => {
                basis.genes.into_iter().map(|gene| (gene.path, f64::from(gene.scale))).collect()
            }
            crate::inference::applied_basis::Applied::Unobserved => Self::default(),
        }
    }
}

/// PURE: the phenotype for a turn, given her candidate genes, the turn's perception, how many
/// genes the engine holds (`capacity`), and what her blocks hold (`held`, with scales).
/// See the module docs for the rule.
pub fn select(
    need: Option<&Need<'_>>,
    candidates: &[Candidate<'_>],
    capacity: usize,
    held: &Held,
) -> Selection {
    let was: BTreeMap<&Path, f64> = held.0.iter().filter(|(_, scale)| **scale != 0.0).map(|(path, scale)| (path.as_path(), *scale)).collect();
    let routes: Vec<Route> = candidates.iter().map(|c| route(c, need, was.contains_key(Path::new(&c.gene.path)))).collect();

    // The routed genes in the set: inside (or held by hysteresis), heaviest `capacity` of them.
    let mut kept: Vec<(usize, f32)> = routes
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match *r {
            Route::Distance { weight, inside: true, .. } => Some((i, weight)),
            _ => None,
        })
        .collect();
    kept.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| candidates[a.0].gene.path.cmp(&candidates[b.0].gene.path)));
    kept.truncate(capacity);
    let routed_was = routes
        .iter()
        .zip(candidates)
        .filter(|(r, c)| matches!(r, Route::Distance { .. }) && was.contains_key(Path::new(&c.gene.path)))
        .count();
    let kept_scales: Option<Vec<f64>> = kept
        .iter()
        .map(|(i, _)| was.get(Path::new(&candidates[*i].gene.path)).copied())
        .collect::<Option<Vec<f64>>>()
        .filter(|w| w.len() == routed_was);
    let total: f32 = kept.iter().map(|(_, a)| a).sum();
    let mut scales = vec![0.0f64; candidates.len()];
    for (k, &(i, a)) in kept.iter().enumerate() {
        scales[i] = match &kept_scales {
            Some(w) => w[k],
            None => f64::from(a / total.max(1.0)),
        };
    }
    for (i, r) in routes.iter().enumerate() {
        match r {
            Route::Unrouted => scales[i] = 1.0,
            Route::Kept => {
                if let Some(&w) = was.get(Path::new(&candidates[i].gene.path)) {
                    scales[i] = w;
                }
            }
            Route::Distance { .. } => {}
        }
    }

    let mut on: Vec<usize> = (0..candidates.len()).filter(|&i| scales[i] != 0.0).collect();
    on.sort_by(|&a, &b| scales[b].total_cmp(&scales[a]).then_with(|| candidates[a].gene.path.cmp(&candidates[b].gene.path)));
    let genes: Vec<ActiveAdapterRequest> = on
        .into_iter()
        .map(|i| ActiveAdapterRequest { scale: scales[i], ..candidates[i].gene.clone() })
        .collect();
    let now: BTreeMap<&Path, f64> = genes.iter().map(|g| (Path::new(&g.path), g.scale)).collect();
    let changed = now != was;
    let considered = candidates
        .iter()
        .zip(routes)
        .zip(scales)
        .map(|((c, route), scale)| Considered { name: c.gene.name.clone(), path: c.gene.path.clone(), route, scale })
        .collect();
    Selection { changed, phenotype: Phenotype { genes }, considered }
}

/// PURE: how one candidate is routed this turn (`was_on`: it ran last turn).
fn route(candidate: &Candidate<'_>, need: Option<&Need<'_>>, was_on: bool) -> Route {
    let Some(signature) = candidate.signature else {
        return Route::Unrouted;
    };
    let Some(need) = need else {
        return Route::Kept;
    };
    let (Some(similarity), Some((floor, leave))) =
        (signature.similarity_in(need.embedder_id, need.vector), edges(signature, need))
    else {
        return Route::Unrouted;
    };
    let weight = depth(similarity, floor);
    let inside = weight > 0.0 || (was_on && similarity >= leave);
    Route::Distance { similarity, floor, leave, weight, inside }
}

/// PURE: how deep a perception at `similarity` is in a region that begins at `floor`. A cosine rounds past 1, so a gene
/// signed by one text has an edge just above it: inside is decided by the edge, never by the sign of a quotient whose
/// two halves are then both negative. What is not a number is inside nothing.
fn depth(similarity: f32, floor: f32) -> f32 {
    if similarity > floor {
        if floor >= AT_THE_CENTER {
            return AT_THE_CENTER; // a region of one point, and the perception on it
        }
        return ((similarity - floor) / (AT_THE_CENTER - floor)).min(AT_THE_CENTER);
    }
    ON_THE_EDGE
}

/// Her phenotype for the next turn, composed from `perception` (what her mind is on: the turn's
/// focused line; empty when nothing was said, and then each gene stays as these blocks hold it, but for one that may run
/// no more). Refused when her genome cannot be read (no serving base, an unreadable trial
/// file): the turn is then not sent, and the reason is on the probe stream too. Beside
/// it, what the blocks of `blocks` hold ([`Composed::held`]: the stream of hers this turn continues, each activity
/// its own), so a changed set can wait for her view's start there. Read under her own id, a mind with a stream for
/// each activity held nothing, and every changed set would have re-prefilled the context it reached.
pub async fn compose(blocks: Stream, perception: &str) -> Result<Composed, Unread> {
    let persona = blocks.owner();
    let all = her_pool(persona)?;
    // one her blocks hold but may not run counts as gone from her pool: it is not carried on, and her proposal applies
    let holds = held_phenotype(blocks, runnable(&all));
    let pending = all.iter().filter(|(_, standing)| *standing == Standing::Pending).count();
    let genes: Vec<ActiveAdapterRequest> = runnable(&all).cloned().collect();
    if genes.is_empty() {
        // none to weigh: asked again once she has one
        return Ok(Composed { blocks, proposed: Phenotype::default(), held: holds, runnable: Vec::new(), matched: Matched::Undecided });
    }
    let signatures = match crate::genome::signature::signature_store_path().and_then(|p| SignatureStore::load_at(&p)) {
        Ok(store) => store,
        Err(error) => {
            continuum_base::probe!(
                class = "genome.select.signatures_unreadable",
                persona = %persona,
                error = error.as_str(),
                "the signature sidecar did not read: her genes run unrouted this turn"
            );
            SignatureStore::default()
        }
    };
    let candidates: Vec<Candidate<'_>> = genes
        .into_iter()
        .map(|gene| {
            let signature = signatures.by_path.get(&gene.path);
            Candidate { gene, signature }
        })
        .collect();
    let embedded = if candidates.iter().any(|c| c.signature.is_some()) && !perception.trim().is_empty() {
        let embedder = crate::ai::embedding::resolve_recall_embedder().await;
        Some((embedder.id().to_string(), embedder.embed(perception).await.ok(), embedder.unrelated_null()))
    } else {
        None
    };
    let need = embedded.as_ref().and_then(|(id, vector, null)| perceived(persona, id, vector.as_deref(), *null));
    let held = Held::of(blocks.id());
    // Capacity: every gene she may run. The engine loads one when a turn first wears it and leases its
    // memory on the node's board (`llamacpp/gene_load.rs`).
    let selection = select(need.as_ref(), &candidates, candidates.len(), &held);
    probe_selection(persona, &selection, pending);
    let runnable = candidates.into_iter().map(|candidate| candidate.gene.path).collect();
    let matched = match need {
        Some(_) => Matched::Weighed,
        None => Matched::Undecided,
    };
    Ok(Composed { blocks, proposed: selection.phenotype, held: holds, runnable, matched })
}

/// Why her genes could not be read. Never that she has none: that is a composition, of nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unread {
    #[error("no model is served yet")]
    NoBase,
    #[error("there is no continuum home")]
    NoHome,
    #[error(transparent)]
    Trials(#[from] Damaged),
}

/// Every gene of `persona`'s on the serving base with its standing.
fn read_pool(persona: Uuid) -> Result<Vec<(ActiveAdapterRequest, Standing)>, Unread> {
    let base = crate::inference::serving_state::current_serving().active_model.ok_or(Unread::NoBase)?;
    let trials = crate::genome::gene_trial::GeneTrials::default_store().ok_or(Unread::NoHome)?;
    let trials = Known::of(&trials).read()?;
    Ok(crate::genome::gene_trial::her_genes(&trials, persona, &base))
}

/// Whether anyone's genes can be read by what is known now: what a turn refused for them waits on. It only looks: a check that
/// read the file would say what it found, and wake itself (Codex on #6635).
pub fn readable() -> bool {
    crate::inference::serving_state::current_serving().active_model.is_some()
        && crate::genome::gene_trial::GeneTrials::default_store().is_some_and(|trials| Known::of(&trials).said().is_ok())
}

/// [`read_pool`], with a refusal's reason on the probe stream.
fn her_pool(persona: Uuid) -> Result<Vec<(ActiveAdapterRequest, Standing)>, Unread> {
    read_pool(persona).inspect_err(|why| {
        continuum_base::probe!(
            class = "genome.trial.unreadable",
            persona = %persona,
            error = %why,
            "her genes could not be read: this turn is not sent, neither bare nor in another activity's genes"
        );
    })
}

/// One turn's composition: the phenotype the composer chose, and what the blocks her turn continues hold.
#[derive(Debug, Clone, PartialEq)]
pub struct Composed {
    /// The stream it was composed for.
    pub blocks: Stream,
    /// The paths of every gene she may run now: what was chosen before and is not among them was retired since.
    pub runnable: Vec<String>,
    pub proposed: Phenotype,
    /// Her engine basis as requests: `None` when she holds no blocks here, or a held gene is no
    /// longer in her pool, so its request cannot be rebuilt and the proposal applies.
    pub held: Option<Phenotype>,
    /// What her genes were matched against, when they were: a need that did not embed matched nothing, and is asked again.
    pub matched: Matched,
}

/// Whether a turn's need reached her genes' signatures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matched {
    /// Every gene she may run was weighed for it; that none fits is an answer.
    Weighed,
    /// No need was given, or it could not be embedded: nothing was decided.
    Undecided,
}

/// What the blocks of `blocks` hold, as requests rebuilt from her gene `pool` at the scales the engine
/// applied (see [`Composed::held`]).
fn held_phenotype<'a>(blocks: Stream, pool: impl Iterator<Item = &'a ActiveAdapterRequest> + Clone) -> Option<Phenotype> {
    let persona = blocks.owner();
    let crate::inference::applied_basis::Applied::Observed(basis) = crate::inference::applied_basis::of(blocks.id()) else {
        return None;
    };
    let genes = basis.genes.into_iter().map(|held| {
        let gene = pool.clone().find(|gene| Path::new(&gene.path) == held.path.as_path());
        if gene.is_none() {
            continuum_base::probe!(class = "genome.select.held_gone", persona = %persona, path = %held.path.display(),
                "a gene her blocks hold is no longer in her pool: her proposal applies, and she re-prefills");
        }
        gene.map(|gene| ActiveAdapterRequest { scale: f64::from(held.scale), ..gene.clone() })
    });
    genes.collect::<Option<Vec<_>>>().map(|genes| Phenotype { genes })
}

/// The turn's perception as the composer reads it, or `None` when the embed failed. A failed embed
/// returns an empty vector; read as a perception, no signature matched it and every gene ran
/// unrouted at 1.0, a new gene signature, so the engine threw away her whole context and
/// re-prefilled it (the M5, 2026-11-29 17:39:05: the embedder's 40 MiB VRAM lease refused at 0
/// available; Atlas and Benchy went unrouted, then flipped back at 18:04, 131,083 tokens
/// re-prefilled on one turn). No perception: her genes keep their held scales (`Route::Kept`).
fn perceived<'a>(persona: Uuid, embedder_id: &'a str, vector: Option<&'a [f32]>, unrelated_null: Option<(f32, f32)>) -> Option<Need<'a>> {
    let Some(vector) = vector else {
        continuum_base::probe!(class = "genome.select.unperceived", persona = %persona, embedder = embedder_id,
            "the turn's perception did not embed: her genes keep their held scales");
        return None;
    };
    Some(Need { embedder_id, vector, unrelated_null })
}

/// `genome.select`: every gene considered, its similarity, floor, leave edge, depth and the
/// scale it runs at; and, when the set changed, what the change costs her.
fn probe_selection(persona: Uuid, selection: &Selection, pending: usize) {
    let rows: Vec<String> = selection
        .considered
        .iter()
        .map(|c| match c.route {
            Route::Distance { similarity, floor, leave, weight, .. } => format!(
                "{} sim={similarity:.3} floor={floor:.3} leave={leave:.3} a={weight:.3} scale={:.3}",
                c.name, c.scale
            ),
            Route::Unrouted => format!("{} unrouted scale={:.3}", c.name, c.scale),
            Route::Kept => format!("{} kept scale={:.3}", c.name, c.scale),
        })
        .collect();
    continuum_base::probe!(
        class = "genome.select",
        persona = %persona,
        considered = selection.considered.len() as u64,
        pending = pending as u64,
        applied = selection.phenotype.genes.len() as u64,
        changed = selection.changed,
        genes = %rows.join("; "),
        "the genes this turn runs with, by distance from what her mind is on"
    );
    if selection.changed {
        continuum_base::probe!(
            class = "genome.select.set_changed",
            persona = %persona,
            applied = selection.phenotype.genes.len() as u64,
            "her gene set or a scale changed: the engine clears her slot's KV and she re-prefills her context, and her slot batches only with minds running the same set"
        );
    }
}

/// The `persona.genome.turn_genes` rendering of a phenotype: each gene and its scale.
pub fn render(phenotype: &Phenotype) -> String {
    phenotype
        .genes
        .iter()
        .map(|g| format!("{}={:.3}", g.name, g.scale))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests;
