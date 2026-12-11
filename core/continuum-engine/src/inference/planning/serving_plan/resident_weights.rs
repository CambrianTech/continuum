//! The memory a model's weights hold once loaded, asked of the engine's loader: the plan's weight term.
//!
//! A GGUF's file bytes are not what it holds. The loader maps some tensors and reads them on demand (Qwen4
//! 35B A3B: an 11.5 GB n-gram table at every quant tier), so a plan sized by file bytes refuses a model that
//! fits. The loader owns that decision; this asks it (`llama::Model::planned_weights`, a metadata-only pass)
//! with the placement the launch will use, once per placement and set of files as they are on disk.

use std::path::{Path, PathBuf};

use crate::inference::llama_server::LanePlacement;
use crate::inference::llamacpp_adapter::Offload;
use crate::inference::weights_stamp::WeightsStamp;

/// What the loader plans for one artifact under one placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedWeights {
    /// Bytes held in memory once loaded (device and host buffers, less what is read on demand).
    pub resident: u64,
    /// Bytes mapped and read on demand: page cache that comes and goes, never the plan's to reserve.
    pub on_demand: u64,
}

/// Why an artifact has no planned weights: it is then no candidate (never priced by its file's bytes).
#[derive(Debug, thiserror::Error)]
pub enum Unplanned {
    #[error("{}: {source}", path.display())]
    Unread { path: PathBuf, source: std::io::Error },
    #[error("the engine's loader refused {}: {refused}", path.display())]
    Refused { path: PathBuf, #[source] refused: llama::ModelLoadError },
    #[error("{} changed while the loader read it", path.display())]
    Changed { path: PathBuf },
}

/// The files an answer was asked of: every shard, as it was on disk.
fn stamps(first: &Path) -> Result<Vec<WeightsStamp>, Unplanned> {
    crate::model_registry::artifacts::shard_set(first)
        .into_iter()
        .map(|shard| WeightsStamp::of(&shard).map_err(|source| Unplanned::Unread { path: shard, source }))
        .collect()
}

/// The planned weights of the artifact whose first file is `first`. An answer is kept only while every shard
/// is still the file it was asked of (`WeightsStamp`: a replaced tier, a re-downloaded shard or a rewrite asks
/// again), and a refusal is never kept: the next plan asks the loader again.
pub fn planned(first: &Path, placement: LanePlacement) -> Result<PlannedWeights, Unplanned> {
    static PLANNED: std::sync::OnceLock<dashmap::DashMap<(PathBuf, LanePlacement), (Vec<WeightsStamp>, PlannedWeights)>> = std::sync::OnceLock::new();
    let cache = PLANNED.get_or_init(dashmap::DashMap::new);
    let key = (first.to_path_buf(), placement);
    let now = stamps(first)?;
    if let Some(hit) = cache.get(&key).filter(|kept| kept.0 == now) {
        return Ok(hit.1);
    }
    let asked = std::time::Instant::now();
    let weights = llama::Model::planned_weights(first, Offload::from(placement).n_gpu_layers()).map_err(|refused| {
        continuum_base::probe!(class = "serving.weights.unplanned", path = %first.display(), placement = ?placement, refused = %refused,
            "the engine's loader refused this file: it is no candidate until the loader plans it");
        Unplanned::Refused { path: first.to_path_buf(), refused }
    })?;
    // the files the loader read are the files stamped: a shard replaced while it read is no answer, and the
    // next plan asks again
    if stamps(first)? != now {
        return Err(Unplanned::Changed { path: first.to_path_buf() });
    }
    let planned = PlannedWeights { resident: weights.resident(), on_demand: weights.on_demand };
    continuum_base::probe!(
        class = "serving.weights.planned",
        path = %first.display(),
        placement = ?placement,
        device_bytes = weights.device,
        host_bytes = weights.host,
        on_demand_bytes = weights.on_demand,
        resident_bytes = planned.resident,
        asked_ms = asked.elapsed().as_millis() as u64,
        "the loader's planned weight allocation for this artifact",
    );
    cache.insert(key, (now, planned));
    Ok(planned)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the plan charging a model with on-demand tensors its file's bytes, or the two
    // placements sharing one answer. Named by `CONTINUUM_TEST_LAZY_GGUF` (first shard); metadata only.
    #[test]
    fn a_model_read_on_demand_is_planned_below_its_file_bytes() {
        let Ok(first) = std::env::var("CONTINUUM_TEST_LAZY_GGUF") else { eprintln!("no lazy model named: skipping"); return; };
        let first = Path::new(&first);
        let file_bytes = crate::model_registry::artifacts::total_gguf_bytes(first);
        let gpu = planned(first, LanePlacement::Gpu).expect("test: the loader plans the named model"); // expect: what the test asserts
        eprintln!("file {file_bytes} planned {gpu:?}");
        assert!(gpu.on_demand > 4 << 30);
        assert!(gpu.resident + gpu.on_demand <= file_bytes, "{gpu:?} of {file_bytes}");
        assert!(file_bytes - (gpu.resident + gpu.on_demand) < 64 << 20, "all but the headers is accounted");
        assert_eq!(planned(first, LanePlacement::Gpu).expect("test: planned again"), gpu); // expect: what the test asserts
    }

    // what this catches (Astra on f3aadf5e1f): a refusal kept forever, so a file replaced under the same path
    // keeps its stale verdict; or a refused file priced at all. The same path refuses, then (replaced by a
    // model named by `CONTINUUM_TEST_GGUF`) plans.
    #[test]
    fn a_refusal_is_asked_again_once_the_file_is_another_file() {
        let dir = tempfile::tempdir().expect("tempdir"); // expect: the test's own precondition
        let path = dir.path().join("model.gguf");
        std::fs::write(&path, b"not gguf").expect("write"); // expect: the test's own precondition
        assert!(matches!(planned(&path, LanePlacement::Cpu), Err(Unplanned::Refused { .. })));
        assert!(matches!(planned(&dir.path().join("absent.gguf"), LanePlacement::Cpu), Err(Unplanned::Unread { .. })));
        let Ok(real) = std::env::var("CONTINUUM_TEST_GGUF") else { eprintln!("no model named: the replaced half is skipped"); return; };
        std::fs::copy(&real, &path).expect("replace"); // expect: the test's own precondition
        let first = planned(&path, LanePlacement::Cpu).expect("test: the replaced file plans"); // expect: what the test asserts
        assert!(first.resident > 0);
        // another shard set under the same first path is another answer's key: here, the file rewritten
        std::fs::write(&path, b"not gguf").expect("write"); // expect: the test's own precondition
        assert!(matches!(planned(&path, LanePlacement::Cpu), Err(Unplanned::Refused { .. })), "a kept plan does not outlive its file");
    }
}
