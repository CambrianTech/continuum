//! The memory a model's weights hold once loaded, asked of the engine's loader: the plan's weight term.
//!
//! A GGUF's file bytes are not what it holds. The loader maps some tensors and reads them on demand (Qwen4
//! 35B A3B: an 11.5 GB n-gram table at every quant tier), so a plan sized by file bytes refuses a model that
//! fits. The loader owns that decision; this asks it (`llama::Model::planned_weights`, a metadata-only pass)
//! with the placement the launch will use, once per artifact and placement.

use std::path::{Path, PathBuf};

use crate::inference::llama_server::LanePlacement;
use crate::inference::llamacpp_adapter::Offload;

/// What the loader plans for one artifact under one placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedWeights {
    /// Bytes held in memory once loaded (device and host buffers, less what is read on demand).
    pub resident: u64,
    /// Bytes mapped and read on demand: page cache that comes and goes, never the plan's to reserve.
    pub on_demand: u64,
}

/// The planned weights of the artifact whose first file is `first`, or `None` when the engine's loader refuses
/// the file (said once per artifact on `serving.weights.unplanned`).
pub fn planned(first: &Path, placement: LanePlacement) -> Option<PlannedWeights> {
    static PLANNED: std::sync::OnceLock<dashmap::DashMap<(PathBuf, LanePlacement), Option<PlannedWeights>>> = std::sync::OnceLock::new();
    let cache = PLANNED.get_or_init(dashmap::DashMap::new);
    let key = (first.to_path_buf(), placement);
    if let Some(hit) = cache.get(&key) {
        return *hit;
    }
    let asked = std::time::Instant::now();
    let answer = llama::Model::planned_weights(first, Offload::from(placement).n_gpu_layers());
    let planned = match answer {
        Ok(weights) => {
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
            Some(planned)
        }
        Err(refused) => {
            continuum_base::probe!(
                class = "serving.weights.unplanned",
                path = %first.display(),
                placement = ?placement,
                refused = %refused,
                "the engine's loader refused this file: its plan charges the file's bytes, an upper bound",
            );
            None
        }
    };
    cache.insert(key, planned);
    planned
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
        let Some(gpu) = planned(first, LanePlacement::Gpu) else { panic!("the loader refused {}", first.display()) };
        eprintln!("file {file_bytes} planned {gpu:?}");
        assert!(gpu.on_demand > 4 << 30);
        assert!(gpu.resident + gpu.on_demand <= file_bytes, "{gpu:?} of {file_bytes}");
        assert!(file_bytes - (gpu.resident + gpu.on_demand) < 64 << 20, "all but the headers is accounted");
        assert_eq!(planned(first, LanePlacement::Gpu), Some(gpu));
    }

    // what this catches: a file the loader cannot read planned as zero bytes or a panic.
    #[test]
    fn a_file_the_loader_refuses_has_no_plan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("not-a-model.gguf");
        std::fs::write(&path, b"not gguf").expect("write");
        assert_eq!(planned(&path, LanePlacement::Cpu), None);
    }
}
