//! How the served model's quantized CPU-resident weights are laid out: one decision, read by both engines that
//! load them, the in-process engine (`backends/llamacpp`) and the llama-server lane's argv (`lane_args`).
//!
//! llama.cpp repacks quantized CPU weights into a layout only its CPU matmul kernels read (the CPU extra buffer
//! types). A learning step's backward reads the weights through OUT_PROD, which no backend runs on that layout:
//! - the lane, IntelMac 2026-10-15T23:35Z (fork cc2e05ff2, Qwen2.5-0.5B Q4_K_M, -ngl 0): repacked, a learn
//!   fails ("OUT_PROD 'grad for ffn_swiglu-23' on blk.23.ffn_down.weight: no backend can run"); on a Metal host the
//!   same request crashes in ggml_backend_tensor_copy (card 5b497852); plain, it learns (loss 1.608, 1418 ms);
//! - the in-process engine, IntelMac 2026-12-02 (fork 70873b788, qwen3.5-4b-code-forged Q4_K_M, CPU-only): every
//!   resident's continuous seat refused, "OUT_PROD -> f32[2560,4,1,1] (src0 q4_K[2560,9216,1,1], ...) runs on no
//!   backend" (before the fork's containment, an abort that crash-looped the core).
//!
//! The price of the plain layout is prefill only: the lane measured prompt 3-8% slower and generation within noise;
//! the in-process 4B on the IntelMac (llama-server b6033ca34:cpu, one 64-token completion each) prompt 20.7 -> 14.5
//! tok/s, generation 5.9 -> 6.1. So only an engine that both keeps weights on the CPU and learns pays it.

pub use llama::WeightLayout;

/// Where an engine's weights run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeightHome {
    /// Some run on the CPU: no GPU offload in this build, no layer offloaded, or tensors pinned to the host.
    Cpu,
    /// All run on a device.
    Device,
}

/// Whether the engine runs learning steps on its weights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Learning {
    /// It learns in place (a learning seat, or a lane that can train).
    InPlace,
    /// It serves only.
    None,
}

/// Where an engine's weights run and whether it learns on them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeightUse {
    pub home: WeightHome,
    pub learning: Learning,
}

impl WeightUse {
    /// The layout these weights load in: plain when the CPU holds weights a learning step reads.
    pub fn layout(self) -> WeightLayout {
        match (self.home, self.learning) {
            (WeightHome::Cpu, Learning::InPlace) => WeightLayout::Plain,
            (WeightHome::Cpu, Learning::None) | (WeightHome::Device, _) => WeightLayout::Repacked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a learning engine on CPU weights loading them repacked (its backward runs on no backend,
    // and the in-process core crash-looped on it), or every engine paying the plain layout's prefill cost.
    #[test]
    fn only_cpu_weights_that_learn_load_plain() {
        let layout = |home, learning| WeightUse { home, learning }.layout();
        assert_eq!(layout(WeightHome::Cpu, Learning::InPlace), WeightLayout::Plain);
        assert_eq!(layout(WeightHome::Cpu, Learning::None), WeightLayout::Repacked);
        assert_eq!(layout(WeightHome::Device, Learning::InPlace), WeightLayout::Repacked);
    }
}
