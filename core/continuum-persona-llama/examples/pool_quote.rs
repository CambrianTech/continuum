//! What the Core's pool context would allocate, read without allocating it (a no-alloc model): the validator that a
//! model's serving geometry fits before serving tries it. Qwen4 at a 1,048,576-cell pool was refused at creation on the
//! M5 asking 78,424,251,968 bytes of compute (2026-12-11 22:11Z), where plain llama.cpp at the same cells plans 7,974 MiB.
//!
//! Usage: `pool_quote <model.gguf> <cells> <sequences> <step> <ubatch> <f16|q8_0|q4_0> <pool|streams>`
//! `streams` quotes the Core's live layout (persona_scheduler/driver.rs): `cells` is one mind's window, and the
//! context holds `sequences` of them, each a stream of its own.

use std::num::NonZeroU32;
use std::path::Path;

use llama::{ContextParams, FlashAttn, KvCacheType, KvLayout, PooledContextPlanner};

fn arg(args: &[String], i: usize, name: &str) -> Result<u32, String> {
    args.get(i).ok_or(format!("missing {name}"))?.parse().map_err(|e| format!("{name}: {e}"))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).ok_or("missing model")?;
    let (cells, sequences, step, ubatch) = (arg(&args, 2, "cells")?, arg(&args, 3, "sequences")?, arg(&args, 4, "step")?, arg(&args, 5, "ubatch")?);
    let kv_type = match args.get(6).map(String::as_str) {
        Some("f16") => KvCacheType::F16,
        Some("q8_0") => KvCacheType::Q8_0,
        Some("q4_0") => KvCacheType::Q4_0,
        other => return Err(format!("the KV type is f16, q8_0 or q4_0, not {other:?}")),
    };
    let step = NonZeroU32::new(step).ok_or("a step carries at least one mind")?;
    let (n_ctx, kv) = match args.get(7).map(String::as_str) {
        Some("pool") => (cells, KvLayout::Pool { step }),
        Some("streams") => (cells.checked_mul(sequences).ok_or("a window times its streams overflows")?, KvLayout::Streams),
        other => return Err(format!("the layout is pool or streams, not {other:?}")),
    };
    let planner = PooledContextPlanner::open(Path::new(path), -1).map_err(|e| e.to_string())?;
    let params = ContextParams {
        n_ctx,
        n_batch: ubatch,
        n_ubatch: ubatch,
        n_seq_max: sequences,
        kv,
        flash_attn: FlashAttn::Enabled,
        type_k: kv_type,
        type_v: kv_type,
        // as the Core's context (persona_scheduler/driver.rs)
        pooling_type: llama::PoolingType::None,
        ..ContextParams::default()
    };
    let bytes = planner.quote_generation(params).map_err(|e| e.to_string())?;
    println!("cells {cells} sequences {sequences} step {step} ubatch {ubatch}: device {} MiB host {} MiB", bytes.device >> 20, bytes.host >> 20);
    Ok(())
}
