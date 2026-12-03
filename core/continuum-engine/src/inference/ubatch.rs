//! THE MICRO-BATCH (`n_ubatch`): the physical prefill pass a context's compute buffer is built for.
//!
//! The largest one whose context, as the fork plans it, fits what the serving plan gives that
//! context beyond the weights (its KV at the served window plus its compute reserve), and never
//! above the model's own ceiling or one window. The fork prices each candidate on an unallocated
//! model (`llama::ContextPlanner`), so finding it allocates nothing. How much of it each live
//! step fills is the lane's chunk race, from the fit it updates on every step (SAGE `ChunkFit`).
//!
//! It replaces `UBATCH_TOKENS = 2048`, measured once on the M5 (2026-08-21: 2048 nearly doubled
//! prefill over 1024; 4096 failed to allocate beside a serving lane). Allocation failure is what
//! the quote now answers before launch, on every node and model.

use std::num::NonZeroU32;
use std::path::Path;

use crate::inference::llama_server::ServingTarget;

/// One context to size: everything but its micro-batch, which this owner chooses.
pub struct UbatchAsk<'a> {
    pub gguf: &'a Path,
    pub n_gpu_layers: i32,
    /// The context as it will be created. Its `n_batch` and `n_ubatch` are set per candidate:
    /// one micro-batch per decode call.
    pub context: llama::ContextParams,
    /// The plan's bounds for this context ([`bounds_for`]).
    pub bounds: UbatchBounds,
}

/// What a context's micro-batch must stay within, from the plan and the measured vision demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UbatchBounds {
    /// The largest the model or the window allows.
    pub ceiling: NonZeroU32,
    /// The bytes the plan gives this context beyond the weights.
    pub budget_bytes: u64,
    /// The smallest it may be: the most tokens one image has become for a model whose projector
    /// is non-causal (its image decodes in ONE micro-batch), as measured at admission
    /// (`vision_demand`). `None` when no such image has been measured for the model.
    pub floor: Option<NonZeroU32>,
}

#[derive(Debug, thiserror::Error)]
pub enum UbatchRefused {
    #[error("model {model} has no footprint, so the plan gives its context no budget to fit")]
    Unsized { model: String },
    #[error("model {model} allows no micro-batch (its ceiling or its window is zero)")]
    NoCeiling { model: String },
    #[error("the KV plan names `{cache_type}`, which a planned context cannot hold")]
    KvType { cache_type: String },
    #[error("the model could not be opened to plan its context: {0}")]
    Open(#[from] llama::ModelLoadError),
    #[error("the fork could not price a context at a micro-batch of {ubatch}: {error}")]
    Quote { ubatch: u32, error: llama::ContextQuoteError },
    #[error("even a one-token micro-batch needs {needs} bytes beyond the weights; the plan gives {budget}")]
    NoneFits { needs: u64, budget: u64 },
    #[error("the largest micro-batch that fits is {fits} tokens, below the {floor} one image of this non-causal projector decodes in at once")]
    BelowImageFloor { fits: NonZeroU32, floor: NonZeroU32 },
}

/// What `target`'s context may hold beyond its weights, the largest micro-batch its model and
/// window allow, and the smallest one an image measured for its model needs: the plan's numbers,
/// from the one footprint owner, and the demand owner's floor.
pub fn bounds_for(target: &ServingTarget) -> Result<UbatchBounds, UbatchRefused> {
    let model = || target.model.id.clone();
    let footprint = crate::inference::planning::serving_plan::footprint::footprint_for(&target.model)
        .ok_or_else(|| UbatchRefused::Unsized { model: model() })?;
    let budget_bytes = footprint
        .peak_resident_bytes(target.context_window, target.lanes)
        .saturating_sub(footprint.weights_bytes);
    let ceiling = match target.model.serving.max_ubatch {
        Some(cap) => cap.min(target.context_window),
        None => target.context_window,
    };
    let ceiling = NonZeroU32::new(ceiling).ok_or_else(|| UbatchRefused::NoCeiling { model: model() })?;
    let floor = crate::inference::vision_demand::need_for(&target.model.id).and_then(|need| need.ubatch_floor);
    Ok(UbatchBounds { ceiling, budget_bytes, floor })
}

/// The largest micro-batch in [1, ceiling] whose context fits the budget, refused when it falls
/// below the image floor. A context's bytes grow with its micro-batch, so a bisection prices
/// about log2(ceiling) contexts.
pub fn largest_fitting(ask: UbatchAsk<'_>) -> Result<NonZeroU32, UbatchRefused> {
    let started = std::time::Instant::now();
    let UbatchBounds { ceiling, budget_bytes, floor } = ask.bounds;
    let planner = llama::ContextPlanner::open(ask.gguf, ask.n_gpu_layers)?;
    let mut priced = 0u32;
    let mut bytes_at = |ubatch: NonZeroU32| -> Result<u64, UbatchRefused> {
        priced += 1;
        let params = llama::ContextParams { n_batch: ubatch.get(), n_ubatch: ubatch.get(), ..ask.context.clone() };
        planner
            .quote_generation(params)
            .map(|bytes| bytes.host.saturating_add(bytes.device))
            .map_err(|error| UbatchRefused::Quote { ubatch: ubatch.get(), error })
    };
    let chosen = if bytes_at(ceiling)? <= budget_bytes {
        ceiling
    } else {
        let needs = bytes_at(NonZeroU32::MIN)?;
        if needs > budget_bytes {
            return Err(UbatchRefused::NoneFits { needs, budget: budget_bytes });
        }
        // `fits` fits and `over` does not; they close to adjacent micro-batches.
        let (mut fits, mut over) = (NonZeroU32::MIN, ceiling);
        while over.get() - fits.get() > 1 {
            let mid = fits.saturating_add((over.get() - fits.get()) / 2);
            if bytes_at(mid)? <= budget_bytes {
                fits = mid;
            } else {
                over = mid;
            }
        }
        fits
    };
    continuum_base::probe!(
        class = "serving.ubatch.sized",
        ubatch = chosen.get(),
        ceiling = ceiling.get(),
        budget_bytes = budget_bytes,
        priced,
        took_ms = started.elapsed().as_millis() as u64,
        "the micro-batch is the largest whose planned context fits the plan's budget"
    );
    below_floor(chosen, floor)
}

/// `chosen`, unless it is below the image `floor`: such an image cannot decode in it.
fn below_floor(chosen: NonZeroU32, floor: Option<NonZeroU32>) -> Result<NonZeroU32, UbatchRefused> {
    match floor {
        Some(floor) if chosen < floor => Err(UbatchRefused::BelowImageFloor { fits: chosen, floor }),
        _ => Ok(chosen),
    }
}

/// The micro-batch a llama-server lane launches with (`--ubatch-size`, and `--batch-size` the
/// same: one micro-batch per decode call): its context as the server creates it, `-c` the lanes'
/// windows, `--parallel` the lanes, the KV plan's type and flash attention.
pub fn for_server(
    target: &ServingTarget,
    gguf: &Path,
    kv_plan: &crate::inference::kv_cache_plan::KvCachePlan,
) -> Result<NonZeroU32, UbatchRefused> {
    let bounds = bounds_for(target)?;
    let ceiling = bounds.ceiling;
    let kv = kv_plan
        .engine_cache_type()
        .ok_or_else(|| UbatchRefused::KvType { cache_type: kv_plan.cache_type.to_string() })?;
    let context = llama::ContextParams {
        n_ctx: target.context_window.saturating_mul(target.lanes),
        n_batch: ceiling.get(),
        n_ubatch: ceiling.get(),
        n_seq_max: target.lanes,
        flash_attn: if kv_plan.flash_attn { llama::FlashAttn::Enabled } else { llama::FlashAttn::Disabled },
        type_k: kv,
        type_v: kv,
        embeddings: false,
        pooling_type: llama::PoolingType::None,
        expert_observer: None,
    };
    largest_fitting(UbatchAsk {
        gguf,
        n_gpu_layers: crate::inference::llamacpp_adapter::Offload::of(target.placement).n_gpu_layers(),
        context,
        bounds,
    })
}

/// The micro-batch each model's running engine launched with: what its `/slots` counters advance by.
static LAUNCHED: std::sync::LazyLock<parking_lot::Mutex<std::collections::BTreeMap<String, NonZeroU32>>> =
    std::sync::LazyLock::new(Default::default);

/// Said by a launch that came up: `model`'s engine runs micro-batches of `ubatch`.
pub fn note_launched(model: &str, ubatch: NonZeroU32) {
    LAUNCHED.lock().insert(model.to_string(), ubatch);
}

/// The micro-batch `model`'s engine launched with; `None` before any launch of it came up.
pub fn launched(model: &str) -> Option<NonZeroU32> {
    LAUNCHED.lock().get(model).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (card ea0cc485): a non-causal projector's image split across micro-batches
    // it cannot decode in (its tokens attend both ways, so they must land in ONE), launched as if
    // it fit; and a floor refusing a micro-batch that holds the image, or a causal model's.
    #[test]
    fn a_micro_batch_below_the_image_floor_is_refused() {
        let n = |v: u32| NonZeroU32::new(v).expect("test sizes are nonzero");
        assert!(matches!(
            below_floor(n(512), Some(n(866))),
            Err(UbatchRefused::BelowImageFloor { fits, floor }) if fits == n(512) && floor == n(866)
        ));
        assert_eq!(below_floor(n(866), Some(n(866))).ok(), Some(n(866)), "exactly the image fits");
        assert_eq!(below_floor(n(512), None).ok(), Some(n(512)), "no measured image, no floor");
    }
}
