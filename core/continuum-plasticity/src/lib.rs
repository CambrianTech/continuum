//! PlasticityModule — Adaptive neural plasticity optimization engine.
//!
//! Commands:
//! - `plasticity/analyze`: Dry-run analysis showing what would be pruned/quantized
//! - `plasticity/compact`: Compact a model (prune + quantize based on utilization data)
//! - `plasticity/topology`: Get topology of a compacted model
//!
//! The plasticity system uses per-head utilization data from LoRA training to make
//! four optimization decisions with ONE formula:
//!   utilization = 0.8 * gate_value + 0.2 * gradient_magnitude
//!
//! | Utilization | Action         | Precision | LoRA   |
//! |-------------|----------------|-----------|--------|
//! | < 0.1       | Remove (prune) | N/A       | None   |
//! | 0.1 - 0.3   | Keep, compress | Q4        | Skip   |
//! | 0.3 - 0.7   | Standard       | Q8        | Target |
//! | 0.7 - 0.9   | Full precision | BF16      | Target |
//! | > 0.9       | Split (future) | BF16 × 2  | Both   |

// The kernel's runtime, command substrate and paths, and the model registry, under the names this domain
// used inside the engine and the core (the continuum-models pattern).
pub use continuum_kernel::*;
pub use continuum_model_registry as model_registry;

pub mod commands;
pub mod compactor;
pub mod gguf_writer;
pub mod pipeline;
pub mod planner;
pub mod quantizer;
pub mod scoring;
pub mod topology;
pub mod types;

mod module;
pub use module::{build_topology, PlasticityModule};
