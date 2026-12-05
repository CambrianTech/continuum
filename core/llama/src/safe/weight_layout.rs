//! How a model's CPU weights are laid out: repacked for llama's own matmul, or as the file holds them.

use super::ModelParams;

/// Whether the loaded model trains in place. llama repacks quantized CPU weights into a layout only its own matmul
/// reads (CPU_REPACK); a learn graph over such a weight has no backend that runs it, so a model that learns with
/// weights on the CPU loads them unrepacked, and one that only serves (an embedding model) keeps the faster layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Learning {
    /// The engine: every node learns in place, a LoRA over these weights.
    Learns,
    /// Serves only: embeddings, tools, tests.
    ServesOnly,
}

impl ModelParams {
    /// Whether llama may repack this model's quantized CPU weights (use_extra_bufts). A model that learns with any
    /// weight on the CPU loads unrepacked: the learn cost over a repacked weight aborted the core (IntelMac,
    /// 2026-12-05 13:56Z and 16:22Z on canary, 31 times on 2026-12-10 on 5caafc28f: "lora for blk.N.attn_q.weight
    /// cannot use buft 'CPU_REPACK'", then GGML_ASSERT(*cur_backend_id != -1)); a model that only serves keeps the
    /// faster layout. The llama-server lane applies the same rule when it trains (lane_args.rs
    /// no_repack_when_training_on_cpu, measured there: CPU prompt 3-8% slower). n_gpu_layers < 0 is every layer on
    /// the device.
    pub fn repacks_cpu_weights(&self) -> bool {
        !(self.learning == Learning::Learns && self.n_gpu_layers >= 0)
    }
}
