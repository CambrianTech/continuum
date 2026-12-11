//! A generated model the engine's loader accepts: the one fixture for "a real artifact on this node's disk".
//!
//! A test that lands a model on disk used to write zero bytes under a `.gguf` name; a file like that is no
//! candidate (its header places it in no tier, and the loader that prices a tier refuses it). This writes a
//! whole one-layer `llama` model of 8-wide F32 tensors with no vocabulary: about 3 KB, loadable, and priced by
//! the loader like any other.

use std::path::Path;

use candle_core::quantized::gguf_file::{self, Value};
use candle_core::quantized::{GgmlDType, QTensor};
use candle_core::{DType, Device, Tensor};

/// The width of every dimension: square, so no tensor depends on a writer's dimension order.
const WIDTH: usize = 8;

/// Write the model to `path`.
pub fn write(path: &Path) -> std::io::Result<()> {
    let other = |e: candle_core::Error| std::io::Error::other(e.to_string());
    let u32v = |n: usize| Value::U32(n as u32);
    let metadata = [
        ("general.architecture", Value::String("llama".into())),
        ("general.name", Value::String("continuum tiny fixture".into())),
        ("general.file_type", Value::U32(0)),
        ("llama.context_length", u32v(64)),
        ("llama.embedding_length", u32v(WIDTH)),
        ("llama.feed_forward_length", u32v(WIDTH)),
        ("llama.block_count", u32v(1)),
        ("llama.attention.head_count", u32v(2)),
        ("llama.attention.layer_norm_rms_epsilon", Value::F32(1e-5)),
        ("llama.vocab_size", u32v(WIDTH)),
        ("tokenizer.ggml.model", Value::String("no_vocab".into())),
    ];
    let matrix = || QTensor::quantize(&Tensor::zeros((WIDTH, WIDTH), DType::F32, &Device::Cpu)?, GgmlDType::F32);
    let vector = || QTensor::quantize(&Tensor::ones(WIDTH, DType::F32, &Device::Cpu)?, GgmlDType::F32);
    let matrices = ["token_embd.weight", "output.weight", "blk.0.attn_q.weight", "blk.0.attn_k.weight", "blk.0.attn_v.weight", "blk.0.attn_output.weight", "blk.0.ffn_gate.weight", "blk.0.ffn_down.weight", "blk.0.ffn_up.weight"];
    let vectors = ["output_norm.weight", "blk.0.attn_norm.weight", "blk.0.ffn_norm.weight"];
    let mut tensors = Vec::with_capacity(matrices.len() + vectors.len());
    for name in matrices {
        tensors.push((name, matrix().map_err(other)?));
    }
    for name in vectors {
        tensors.push((name, vector().map_err(other)?));
    }
    let metadata: Vec<(&str, &Value)> = metadata.iter().map(|(key, value)| (*key, value)).collect();
    let tensors: Vec<(&str, &QTensor)> = tensors.iter().map(|(name, tensor)| (*name, tensor)).collect();
    let mut file = std::fs::File::create(path)?;
    gguf_file::write(&mut file, &metadata, &tensors).map_err(other)
}

#[cfg(test)]
mod tests {
    use crate::inference::llama_server::LanePlacement;
    use crate::inference::planning::serving_plan::resident_weights;

    // what this catches: the fixture drifting from what the engine's loader accepts (a loader upgrade that needs
    // another key or tensor), which would turn every test that lands a model on disk into "no candidate".
    #[test]
    fn the_loader_plans_the_generated_model_and_its_header_places_it_in_a_tier() {
        let dir = tempfile::tempdir().expect("dir"); // expect: the test's own precondition
        let path = dir.path().join("tiny.gguf");
        super::write(&path).expect("test: written"); // expect: the test's own precondition
        let held = super::super::tiers::held_tiers(&[path.clone()]).expect("test: a readable header"); // expect: what the test asserts
        assert_eq!(held.len(), 1);
        let planned = resident_weights::planned(&path, LanePlacement::Cpu).expect("test: the loader plans it"); // expect: what the test asserts
        assert!(planned.resident > 0 && planned.resident <= held[0].bytes, "{planned:?} of {}", held[0].bytes);
        assert_eq!(planned.on_demand, 0);
    }
}
