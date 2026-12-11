//! What a model's weights would occupy if loaded, asked of the engine's own loader without loading them.
//!
//! The loader decides where every tensor goes: on the device, in host memory, or mapped and read on demand
//! (the fork's lazy mode, e.g. Qwen4's 11.5 GB n-gram table). A planner that sizes a model by its file's
//! bytes charges memory the model never holds, so it asks here, with the placement the real load will use.

use std::path::Path;

use super::backend_init::Weights;
use super::{Model, ModelLoadError, ModelParams, WeightAllocation, WeightLoad};

impl WeightAllocation {
    /// The bytes a loaded model holds in memory: its device and host buffers less what is read on demand.
    pub fn resident(&self) -> u64 {
        (self.device + self.host).saturating_sub(self.on_demand)
    }
}

impl Model {
    /// The weight allocation a load of `path` offloading `n_gpu_layers` would make. Reads the file's metadata
    /// (every shard's) and simulates the allocation: no weight buffer is created and nothing is mapped. The
    /// loader decides what is read on demand the same way in this pass as in a real load
    /// (llama-model-loader.cpp, `create_tensor`: "the decision must not depend on the load mode").
    pub fn planned_weights(path: &Path, n_gpu_layers: i32) -> Result<WeightAllocation, ModelLoadError> {
        let params = ModelParams { n_gpu_layers, load: WeightLoad::Read };
        Self::load_impl(path, params, Weights::Unallocated).map(|model| model.weight_allocation())
    }
}
