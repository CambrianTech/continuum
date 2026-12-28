//! Vendored from candle-transformers 0.8.4 `models/quantized_llama.rs`.
//!
//! Changes from upstream:
//!   1. Replaced hardcoded `MAX_SEQ_LEN = 4096` with `context_length` read from
//!      GGUF metadata (`llama.context_length`). The upstream Llama implementation
//!      forgot to read this, while Qwen2 and Phi3 in the same library do.
//!   2. Exposed `context_length` as a public field on `ModelWeights` so callers
//!      can query the model's true context limit.
//!   3. Changed crate-internal imports (`candle::`, `crate::`) to external crate
//!      imports (`candle_core::`, `candle_transformers::`) since this is vendored
//!      outside of candle-transformers.
//!   4. **CRITICAL FIX**: RoPE convention dispatch based on architecture.
//!      Upstream always uses `rope_i` (interleaved), which is WRONG for NEOX-style
//!      models (Qwen2, Falcon, Phi, etc.). These need `rope` (non-interleaved).
//!      Without this fix, attention patterns are systematically corrupted, causing
//!      +11.7 logit inflation on special tokens vs llama.cpp reference.
//!      See: https://github.com/huggingface/candle/issues/3410
//!   5. Architecture-aware model loading: reads Qwen2 attention biases, handles
//!      compacted (head-pruned) model dimensions, MoE routing.

use std::collections::HashMap;

use candle_core::quantized::QTensor;
use candle_core::quantized::gguf_file;
use candle_core::{DType, Device, IndexOp, Result, Tensor};
use candle_nn::Module;

/// RmsNorm wrapper — delegates to candle_nn::ops::rms_norm.
/// Stores dequantized weight and eps for use with quantized model loading.
#[derive(Debug, Clone)]
pub struct RmsNorm {
    weight: Tensor,
    eps: f64,
}

impl RmsNorm {
    pub fn from_qtensor(qtensor: QTensor, eps: f64) -> Result<Self> {
        let weight = qtensor.dequantize(&qtensor.device())?;
        Ok(Self { weight, eps })
    }
}

impl Module for RmsNorm {
    fn forward(&self, x: &Tensor) -> Result<Tensor> {
        candle_nn::ops::rms_norm(x, &self.weight, self.eps as f32)
    }
}

/// Default fallback if GGUF metadata doesn't contain context_length.
const DEFAULT_CONTEXT_LENGTH: usize = 4096;

/// Zero-overhead quantized embedding lookup via one-hot matmul.
///
/// Embedding: F16 table on the same device as the model (Metal).
/// 1.55 GB in Metal shared memory. Forward: Metal index_select → F32 cast.
/// Everything stays on GPU. No CPU↔Metal copies.
#[derive(Debug, Clone)]
struct DeviceEmbedding {
    /// F16 embedding table: [vocab_size, hidden_size] on model device
    table: Tensor,
    hidden_size: usize,
}

impl DeviceEmbedding {
    fn from_gguf<R: std::io::Seek + std::io::Read>(
        ct: &gguf_file::Content,
        reader: &mut R,
        tensor_name: &str,
        hidden_size: usize,
        device: &Device,
    ) -> Result<Self> {
        // Dequantize to F32 on CPU, then move to device.
        // Must be F32 (not F16) — F16 loses precision on embedding values,
        // causing wrong logit distributions for special tokens.
        let qt_cpu = ct.tensor(reader, tensor_name, &Device::Cpu)?;
        let table = qt_cpu.dequantize(&Device::Cpu)?.to_device(device)?;
        Ok(Self { table, hidden_size })
    }

    fn forward(&self, token_ids: &Tensor) -> Result<Tensor> {
        // Table is already F32 — just index_select
        let embeddings = self.table.index_select(&token_ids.flatten_all()?, 0)?;
        let orig_dims = token_ids.dims();
        if orig_dims.len() == 2 {
            embeddings.reshape((orig_dims[0], orig_dims[1], self.hidden_size))
        } else {
            Ok(embeddings)
        }
    }
}

// QMatMul wrapper adding some tracing.
#[derive(Debug, Clone)]
struct QMatMul {
    inner: candle_core::quantized::QMatMul,
    span: tracing::Span,
}

impl QMatMul {
    fn from_qtensor(qtensor: QTensor) -> Result<Self> {
        let inner = candle_core::quantized::QMatMul::from_qtensor(qtensor)?;
        let span = tracing::span!(tracing::Level::TRACE, "qmatmul");
        Ok(Self { inner, span })
    }

    fn forward(&self, xs: &Tensor) -> Result<Tensor> {
        let _enter = self.span.enter();
        self.inner.forward(xs)
    }

}

#[derive(Debug, Clone)]
struct Mlp {
    feed_forward_w1: QMatMul,
    feed_forward_w2: QMatMul,
    feed_forward_w3: QMatMul,
}

impl Module for Mlp {
    fn forward(&self, xs: &Tensor) -> Result<Tensor> {
        let w1 = self.feed_forward_w1.forward(xs)?;
        let w3 = self.feed_forward_w3.forward(xs)?;
        self.feed_forward_w2
            .forward(&(candle_nn::ops::silu(&w1)? * w3)?)
    }
}

#[derive(Debug, Clone)]
enum MlpOrMoe {
    Mlp(Mlp),
    MoE {
        n_expert_used: usize,
        feed_forward_gate_inp: QMatMul,
        experts: Vec<Mlp>,
    },
}

impl Module for MlpOrMoe {
    fn forward(&self, xs: &Tensor) -> Result<Tensor> {
        match self {
            Self::MoE {
                feed_forward_gate_inp,
                experts,
                n_expert_used,
            } => {
                let (b_size, seq_len, hidden_dim) = xs.dims3()?;
                let xs = xs.reshape(((), hidden_dim))?;
                let router_logits = feed_forward_gate_inp.forward(&xs)?;
                let routing_weights = candle_nn::ops::softmax_last_dim(&router_logits)?;

                let routing_weights = routing_weights.to_dtype(DType::F32)?.to_vec2::<f32>()?;

                let mut top_x = vec![vec![]; experts.len()];
                let mut selected_rws = vec![vec![]; experts.len()];
                for (row_idx, rw) in routing_weights.iter().enumerate() {
                    let mut dst = (0..rw.len() as u32).collect::<Vec<u32>>();
                    dst.sort_by(|&i, &j| rw[j as usize].total_cmp(&rw[i as usize]));
                    let mut sum_routing_weights = 0f32;
                    for &expert_idx in dst.iter().take(*n_expert_used) {
                        let expert_idx = expert_idx as usize;
                        let routing_weight = rw[expert_idx];
                        sum_routing_weights += routing_weight;
                        top_x[expert_idx].push(row_idx as u32);
                    }
                    for &expert_idx in dst.iter().take(*n_expert_used) {
                        let expert_idx = expert_idx as usize;
                        let routing_weight = rw[expert_idx];
                        selected_rws[expert_idx].push(routing_weight / sum_routing_weights)
                    }
                }

                let mut ys = xs.zeros_like()?;
                for (expert_idx, expert_layer) in experts.iter().enumerate() {
                    let top_x = &top_x[expert_idx];
                    if top_x.is_empty() {
                        continue;
                    }
                    let top_x = Tensor::new(top_x.as_slice(), xs.device())?;
                    let selected_rws =
                        Tensor::new(selected_rws[expert_idx].as_slice(), xs.device())?
                            .reshape(((), 1))?;
                    let current_state = xs.index_select(&top_x, 0)?.reshape(((), hidden_dim))?;
                    let current_hidden_states = expert_layer.forward(&current_state)?;
                    let current_hidden_states =
                        current_hidden_states.broadcast_mul(&selected_rws)?;
                    ys = ys.index_add(&top_x, &current_hidden_states, 0)?;
                }

                let ys = ys.reshape((b_size, seq_len, hidden_dim))?;
                Ok(ys)
            }
            Self::Mlp(mlp) => mlp.forward(xs),
        }
    }
}

#[derive(Debug, Clone)]
struct LayerWeights {
    attention_wq: QMatMul,
    attention_wk: QMatMul,
    attention_wv: QMatMul,
    attention_wo: QMatMul,
    /// Optional Q/K/V biases (Qwen2 has bias on Q, K, V; Llama does not).
    attention_bq: Option<Tensor>,
    attention_bk: Option<Tensor>,
    attention_bv: Option<Tensor>,
    attention_norm: RmsNorm,
    mlp_or_moe: MlpOrMoe,
    ffn_norm: RmsNorm,
    n_head: usize,
    n_kv_head: usize,
    head_dim: usize,
    /// RoPE type: true = NEOX (non-interleaved, pairs i with i+d/2),
    /// false = NORM (interleaved, pairs 2i with 2i+1).
    /// Qwen2 uses NEOX (type 2), standard Llama uses NORM (type 0).
    rope_is_neox: bool,
    cos: Tensor,
    sin: Tensor,
    neg_inf: Tensor,
    kv_cache: Option<(Tensor, Tensor)>,
    span_attn: tracing::Span,
    span_rot: tracing::Span,
    span_mlp: tracing::Span,
}

fn masked_fill(on_false: &Tensor, mask: &Tensor, on_true: &Tensor) -> Result<Tensor> {
    let shape = mask.shape();
    let m = mask.where_cond(&on_true.broadcast_as(shape.dims())?, on_false)?;
    Ok(m)
}

impl LayerWeights {
    fn apply_rotary_emb(&self, x: &Tensor, index_pos: usize) -> Result<Tensor> {
        let _enter = self.span_rot.enter();
        let (_b_sz, _n_head, seq_len, _n_embd) = x.dims4()?;
        let cos = self.cos.narrow(0, index_pos, seq_len)?;
        let sin = self.sin.narrow(0, index_pos, seq_len)?;
        if self.rope_is_neox {
            // GPT-NeoX style: pairs (i, i+d/2). Used by Qwen2, CodeLlama, etc.
            candle_nn::rotary_emb::rope(&x.contiguous()?, &cos, &sin)
        } else {
            // Interleaved style: pairs (2i, 2i+1). Used by standard Llama.
            candle_nn::rotary_emb::rope_i(&x.contiguous()?, &cos, &sin)
        }
    }

    fn forward_attn(
        &mut self,
        x: &Tensor,
        mask: Option<&Tensor>,
        index_pos: usize,
    ) -> Result<Tensor> {
        let _enter = self.span_attn.enter();
        let (b_sz, seq_len, _n_embd) = x.dims3()?;
        let mut q = self.attention_wq.forward(x)?;
        let mut k = self.attention_wk.forward(x)?;
        let mut v = self.attention_wv.forward(x)?;

        // Apply attention biases (Qwen2 has bias on Q, K, V; Llama skips this)
        if let Some(bq) = &self.attention_bq {
            q = q.broadcast_add(bq)?;
        }
        if let Some(bk) = &self.attention_bk {
            k = k.broadcast_add(bk)?;
        }
        if let Some(bv) = &self.attention_bv {
            v = v.broadcast_add(bv)?;
        }

        let q = q
            .reshape((b_sz, seq_len, self.n_head, self.head_dim))?
            .transpose(1, 2)?;
        let k = k
            .reshape((b_sz, seq_len, self.n_kv_head, self.head_dim))?
            .transpose(1, 2)?;
        let v = v
            .reshape((b_sz, seq_len, self.n_kv_head, self.head_dim))?
            .transpose(1, 2)?
            .contiguous()?;

        let q = self.apply_rotary_emb(&q, index_pos)?;
        let k = self.apply_rotary_emb(&k, index_pos)?;

        let (k, v) = match &self.kv_cache {
            None => (k, v),
            Some((k_cache, v_cache)) => {
                if index_pos == 0 {
                    (k, v)
                } else {
                    let k = Tensor::cat(&[k_cache, &k], 2)?;
                    let v = Tensor::cat(&[v_cache, &v], 2)?;
                    (k, v)
                }
            }
        };
        self.kv_cache = Some((k.clone(), v.clone()));

        let y = if q.device().is_metal() && seq_len == 1 {
            // Metal SDPA vectorized kernel — fast path for single-token generation.
            // is_causal=true with real quantized weights produces corrupted KV cache
            // (verified: synthetic tensors pass but real 14B weights produce garbage).
            candle_nn::ops::sdpa(
                &q,
                &k,
                &v,
                None,
                false,
                1. / (self.head_dim as f32).sqrt(),
                1.,
            )?
        } else {
            // Manual attention for batch prefill and CPU/CUDA generation.
            let k = candle_transformers::utils::repeat_kv(k, self.n_head / self.n_kv_head)?;
            let v = candle_transformers::utils::repeat_kv(v, self.n_head / self.n_kv_head)?;

            let att = (q.matmul(&k.t()?)? / (self.head_dim as f64).sqrt())?;
            let att = match mask {
                None => att,
                Some(mask) => {
                    let mask = mask.broadcast_as(att.shape())?;
                    masked_fill(&att, &mask, &self.neg_inf)?
                }
            };
            let att = candle_nn::ops::softmax_last_dim(&att)?;
            att.matmul(&v.contiguous()?)?
        };

        // Reshape from [batch, n_head, seq, head_dim] to [batch, seq, n_head * head_dim].
        // For compacted models n_head * head_dim != n_embd (e.g. 25*128=3200 vs 5120),
        // so we must NOT use n_embd here. W_o then projects back to hidden_size.

        let y = y
            .transpose(1, 2)?
            .reshape(&[b_sz, seq_len, self.n_head * self.head_dim])?;

        let y = self.attention_wo.forward(&y)?;

        Ok(y)
    }
}

#[derive(Debug, Clone)]
pub struct ModelWeights {
    tok_embeddings: DeviceEmbedding,
    layers: Vec<LayerWeights>,
    norm: RmsNorm,
    output: QMatMul,
    masks: HashMap<usize, Tensor>,
    span: tracing::Span,
    span_output: tracing::Span,
    /// Context length read from GGUF metadata. This is the model's true limit.
    pub context_length: usize,
}

fn precomput_freqs_cis(
    head_dim: usize,
    freq_base: f32,
    context_length: usize,
    device: &Device,
) -> Result<(Tensor, Tensor)> {
    let theta: Vec<_> = (0..head_dim)
        .step_by(2)
        .map(|i| 1f32 / freq_base.powf(i as f32 / head_dim as f32))
        .collect();
    let theta = Tensor::new(theta.as_slice(), device)?;
    let idx_theta = Tensor::arange(0, context_length as u32, device)?
        .to_dtype(DType::F32)?
        .reshape((context_length, 1))?
        .matmul(&theta.reshape((1, theta.elem_count()))?)?;
    let cos = idx_theta.cos()?;
    let sin = idx_theta.sin()?;
    Ok((cos, sin))
}

impl ModelWeights {
    pub fn from_gguf<R: std::io::Seek + std::io::Read>(
        ct: gguf_file::Content,
        reader: &mut R,
        device: &Device,
    ) -> Result<Self> {
        // Determine architecture prefix (llama, qwen2, etc.) from metadata.
        // GGUF stores metadata keys as "{arch}.{param}", e.g. "qwen2.block_count".
        let arch = ct
            .metadata
            .get("general.architecture")
            .and_then(|v| v.to_string().ok())
            .cloned()
            .unwrap_or_else(|| "llama".to_string());

        let md_get = |s: &str| match ct.metadata.get(s) {
            None => candle_core::bail!("cannot find {s} in metadata"),
            Some(v) => Ok(v),
        };

        // Architecture-aware metadata key lookup
        let arch_key = |param: &str| format!("{arch}.{param}");

        let context_length = md_get(&arch_key("context_length"))
            .and_then(|v| v.to_u32())
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_CONTEXT_LENGTH);

        let n_expert = md_get(&arch_key("expert_count"))
            .and_then(|v| v.to_u32())
            .unwrap_or(0) as usize;
        let n_expert_used = md_get(&arch_key("expert_used_count"))
            .and_then(|v| v.to_u32())
            .unwrap_or(0) as usize;
        let head_count = md_get(&arch_key("attention.head_count"))?.to_u32()? as usize;
        let head_count_kv = md_get(&arch_key("attention.head_count_kv"))?.to_u32()? as usize;
        let block_count = md_get(&arch_key("block_count"))?.to_u32()? as usize;
        let embedding_length = md_get(&arch_key("embedding_length"))?.to_u32()? as usize;
        // Head dimension: try explicit metadata first, then derive from K weight shape.
        // NEVER use embedding_length / head_count — it gives wrong answers for compacted
        // models where head_count was reduced (e.g. 5120/25=204 instead of 128).
        let head_dim = md_get(&arch_key("attention.key_length"))
            .and_then(|v| v.to_u32())
            .or_else(|_| md_get(&arch_key("attention.value_length")).and_then(|v| v.to_u32()))
            .or_else(|_| md_get(&arch_key("rope.dimension_count")).and_then(|v| v.to_u32()))
            .map(|v| v as usize)
            .unwrap_or_else(|_| {
                // Last resort: derive from K projection weight shape.
                // K weight is [embedding_length, kv_heads * head_dim], so:
                // head_dim = K_weight_dim1 / kv_heads
                // But we don't have the tensor yet. Use embedding_length / ORIGINAL head_count
                // approximation: for standard models this is correct, for compacted we need metadata.
                // Qwen2 always uses 128.
                if arch == "qwen2" {
                    128
                } else {
                    embedding_length / head_count
                }
            });
        let rope_dim = head_dim;
        let rms_norm_eps = md_get(&arch_key("attention.layer_norm_rms_epsilon"))?.to_f32()? as f64;

        let rope_freq_base = md_get(&arch_key("rope.freq_base"))
            .and_then(|m| m.to_f32())
            .unwrap_or(10000f32);

        // RoPE convention depends on model architecture (matching llama.cpp).
        // NEOX (non-interleaved): pairs (i, i+d/2) — Qwen, Qwen2, Falcon, Phi, BERT, etc.
        // NORM (interleaved): pairs (2i, 2i+1) — Llama, Mistral, DeepSeek, etc.
        let rope_is_neox = matches!(
            arch.as_str(),
            "qwen"
                | "qwen2"
                | "qwen2moe"
                | "qwen3"
                | "qwen3moe"
                | "falcon"
                | "phi"
                | "phi2"
                | "phi3"
                | "stablelm"
                | "bert"
                | "nomic-bert"
                | "plamo"
                | "grok"
                | "dbrx"
                | "olmo2"
                | "olmoe"
                | "codeshell"
                | "starcoder2"
        );

        {
            let log = crate::runtime::logger("candle");
            log.info(&format!(
                "RoPE config: arch={}, rope_is_neox={}, rope_dim={}, freq_base={}",
                arch, rope_is_neox, rope_dim, rope_freq_base
            ));
        }

        let (cos, sin) = precomput_freqs_cis(rope_dim, rope_freq_base, context_length, device)?;
        let neg_inf = Tensor::new(f32::NEG_INFINITY, device)?;

        // Load embedding directly to CPU — bypasses Metal buffer pool entirely.
        let tok_embeddings =
            DeviceEmbedding::from_gguf(&ct, reader, "token_embd.weight", embedding_length, device)?;
        let norm = RmsNorm::from_qtensor(
            ct.tensor(reader, "output_norm.weight", device)?,
            rms_norm_eps,
        )?;
        // Output head: use dedicated output.weight if present, otherwise re-read
        // token_embd.weight (tied embeddings).
        let output = match ct.tensor(reader, "output.weight", device) {
            Ok(tensor) => tensor,
            Err(_) => ct.tensor(reader, "token_embd.weight", device)?,
        };
        let mut layers = Vec::with_capacity(block_count);
        for layer_idx in 0..block_count {
            let prefix = format!("blk.{layer_idx}");
            let attention_wq = ct.tensor(reader, &format!("{prefix}.attn_q.weight"), device)?;
            let attention_wk = ct.tensor(reader, &format!("{prefix}.attn_k.weight"), device)?;
            let attention_wv = ct.tensor(reader, &format!("{prefix}.attn_v.weight"), device)?;
            let attention_wo =
                ct.tensor(reader, &format!("{prefix}.attn_output.weight"), device)?;

            // Optional attention biases (Qwen2 has Q/K/V bias; Llama does not)
            let attention_bq = ct
                .tensor(reader, &format!("{prefix}.attn_q.bias"), device)
                .ok()
                .map(|qt| qt.dequantize(device))
                .transpose()?;
            let attention_bk = ct
                .tensor(reader, &format!("{prefix}.attn_k.bias"), device)
                .ok()
                .map(|qt| qt.dequantize(device))
                .transpose()?;
            let attention_bv = ct
                .tensor(reader, &format!("{prefix}.attn_v.bias"), device)
                .ok()
                .map(|qt| qt.dequantize(device))
                .transpose()?;

            // Log shapes for first layer to verify compacted model dimensions
            if layer_idx == 0 {
                let log = crate::runtime::logger("candle");
                log.info(&format!(
                    "Layer 0 weight shapes: Q={:?} K={:?} V={:?} O={:?}",
                    attention_wq.shape(),
                    attention_wk.shape(),
                    attention_wv.shape(),
                    attention_wo.shape()
                ));
                if let Some(ref bq) = attention_bq {
                    log.info(&format!(
                        "Layer 0 bias shapes: Q={:?} K={:?} V={:?}",
                        bq.dims(),
                        attention_bk.as_ref().map(|t| t.dims()),
                        attention_bv.as_ref().map(|t| t.dims())
                    ));
                }
                log.info(&format!(
                    "Layer 0 config: n_head={}, n_kv_head={}, head_dim={}, rope_dim={}",
                    head_count, head_count_kv, head_dim, rope_dim
                ));
            }

            let mlp_or_moe = if n_expert <= 1 {
                let feed_forward_w1 =
                    ct.tensor(reader, &format!("{prefix}.ffn_gate.weight"), device)?;
                let feed_forward_w2 =
                    ct.tensor(reader, &format!("{prefix}.ffn_down.weight"), device)?;
                let feed_forward_w3 =
                    ct.tensor(reader, &format!("{prefix}.ffn_up.weight"), device)?;
                MlpOrMoe::Mlp(Mlp {
                    feed_forward_w1: QMatMul::from_qtensor(feed_forward_w1)?,
                    feed_forward_w2: QMatMul::from_qtensor(feed_forward_w2)?,
                    feed_forward_w3: QMatMul::from_qtensor(feed_forward_w3)?,
                })
            } else {
                let feed_forward_gate_inp =
                    ct.tensor(reader, &format!("{prefix}.ffn_gate_inp.weight"), device)?;
                let mut experts = Vec::with_capacity(n_expert);
                for i in 0..n_expert {
                    let feed_forward_w1 =
                        ct.tensor(reader, &format!("{prefix}.ffn_gate.{i}.weight"), device)?;
                    let feed_forward_w2 =
                        ct.tensor(reader, &format!("{prefix}.ffn_down.{i}.weight"), device)?;
                    let feed_forward_w3 =
                        ct.tensor(reader, &format!("{prefix}.ffn_up.{i}.weight"), device)?;
                    experts.push(Mlp {
                        feed_forward_w1: QMatMul::from_qtensor(feed_forward_w1)?,
                        feed_forward_w2: QMatMul::from_qtensor(feed_forward_w2)?,
                        feed_forward_w3: QMatMul::from_qtensor(feed_forward_w3)?,
                    })
                }
                MlpOrMoe::MoE {
                    n_expert_used,
                    feed_forward_gate_inp: QMatMul::from_qtensor(feed_forward_gate_inp)?,
                    experts,
                }
            };
            let attention_norm =
                ct.tensor(reader, &format!("{prefix}.attn_norm.weight"), device)?;
            let ffn_norm = ct.tensor(reader, &format!("{prefix}.ffn_norm.weight"), device)?;
            let span_attn = tracing::span!(tracing::Level::TRACE, "attn");
            let span_rot = tracing::span!(tracing::Level::TRACE, "attn-rot");
            let span_mlp = tracing::span!(tracing::Level::TRACE, "attn-mlp");
            layers.push(LayerWeights {
                attention_wq: QMatMul::from_qtensor(attention_wq)?,
                attention_wk: QMatMul::from_qtensor(attention_wk)?,
                attention_wv: QMatMul::from_qtensor(attention_wv)?,
                attention_wo: QMatMul::from_qtensor(attention_wo)?,
                attention_bq,
                attention_bk,
                attention_bv,
                attention_norm: RmsNorm::from_qtensor(attention_norm, rms_norm_eps)?,
                mlp_or_moe,
                ffn_norm: RmsNorm::from_qtensor(ffn_norm, rms_norm_eps)?,
                n_head: head_count,
                n_kv_head: head_count_kv,
                // Use rope_dim as head_dim: for standard models rope_dim == head_dim,
                // and for compacted models where embedding_length / head_count is non-integer,
                // rope_dim (from metadata or defaulting to embedding_length/head_count) is correct.
                head_dim: rope_dim,
                rope_is_neox,
                cos: cos.clone(),
                sin: sin.clone(),
                neg_inf: neg_inf.clone(),
                kv_cache: None,
                span_attn,
                span_rot,
                span_mlp,
            })
        }
        let span = tracing::span!(tracing::Level::TRACE, "model");
        let span_output = tracing::span!(tracing::Level::TRACE, "output");
        Ok(Self {
            tok_embeddings,
            layers,
            norm,
            output: QMatMul::from_qtensor(output)?,
            masks: HashMap::new(),
            span,
            span_output,
            context_length,
        })
    }

    fn mask(&mut self, t: usize, device: &Device) -> Result<Tensor> {
        if let Some(mask) = self.masks.get(&t) {
            Ok(mask.clone())
        } else {
            let mask: Vec<_> = (0..t)
                .flat_map(|i| (0..t).map(move |j| u8::from(j > i)))
                .collect();
            let mask = Tensor::from_slice(&mask, (t, t), device)?;
            self.masks.insert(t, mask.clone());
            Ok(mask)
        }
    }

    /// Reset KV cache for all layers without reloading weights.
    pub fn clear_kv_cache(&mut self) {
        for layer in &mut self.layers {
            layer.kv_cache = None;
        }
    }

    pub fn forward(&mut self, x: &Tensor, index_pos: usize) -> Result<Tensor> {
        let (_b_sz, seq_len) = x.dims2()?;
        let mask = if seq_len == 1 {
            None
        } else {
            Some(self.mask(seq_len, x.device())?)
        };
        let _enter = self.span.enter();
        let device = x.device().clone();
        let mut layer_in = self.tok_embeddings.forward(x)?;

        for (layer_idx, layer) in self.layers.iter_mut().enumerate() {
            let x = layer_in;
            let residual = &x;
            let x = layer.attention_norm.forward(&x)?;

            let attn = layer.forward_attn(&x, mask.as_ref(), index_pos)?;

            let x = (attn + residual)?;

            // MLP
            let _enter = layer.span_mlp.enter();
            let residual = &x;
            let x = layer.ffn_norm.forward(&x)?;

            let x = layer.mlp_or_moe.forward(&x)?;

            let x = (x + residual)?;
            layer_in = x;

            // Commit Metal command buffer every 24 layers so the GPU can start
            // executing early layers while we encode later ones.
            // Too frequent (8) = CPU waits too much. Never = giant stall at end.
            if (layer_idx + 1) % 24 == 0 {
                device.synchronize()?;
            }

        }
        let x = self.norm.forward(&layer_in)?;
        let x = x.i((.., seq_len - 1, ..))?;

        let _enter = self.span_output.enter();
        let logits = self.output.forward(&x)?;

        Ok(logits)
    }
}
