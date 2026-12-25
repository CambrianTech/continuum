//! What a context holds per allocator, a stream each against one pool, at a Core's geometry: the validator a pool
//! launch is sized by before any node runs it. What this catches: an allocation that grows with the pool's width
//! (the M5, 2026-12-10 16:11Z: the pool build took the host to 9% free where streams of the same cells left 38%),
//! and a mind's own storage sized by the pool instead of by her window.
//!
//! cargo run --release -p continuum-persona-llama --features llama/metal,test-fixtures --example pool_footprint -- <model.gguf> <window> <windows> <minds> <ubatch> <f16|q8_0|q4_0> <minds a step>

use llama::{ContextParams, KvCacheType, FlashAttn, Held, KvLayout, Model, ModelParams, PersonaBlocks, WeightLoad};

fn arg(args: &[String], i: usize, what: &str) -> Result<u32, String> {
    args.get(i).ok_or(format!("missing {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 20) as f64
}

/// `pool`: the rows one mind holds, which a pool is told and streams already are (its step's minds are in `kv`).
fn read(model: &Model, name: &str, n_ctx: u32, sequences: u32, ubatch: u32, kv: KvLayout, cells: KvCacheType, pool: Option<u32>) -> Result<(), String> {
    let params = ContextParams { n_ctx, n_batch: ubatch, n_ubatch: ubatch, n_seq_max: sequences, kv, type_k: cells, type_v: cells, flash_attn: FlashAttn::Enabled, ..ContextParams::default() };
    let mut ctx = model.new_context(params)?;
    // each word retakes the worst-case reserve before it returns (fork 942656ec2), so what is read next is held
    if let Some(rows) = pool {
        PersonaBlocks::set_pool_rows(&mut ctx, rows).map_err(|e| e.to_string())?;
    }
    let mut held = Held::default();
    ctx.held(&mut held).map_err(|e| e.to_string())?;
    println!("{name}: n_ctx {} n_ctx_seq {} sequences {}", ctx.n_ctx(), ctx.n_ctx_seq(), ctx.n_seq_max());
    for buffer in held.buffers() {
        let device = buffer.buffer.name().map_err(|e| e.to_string())?;
        println!("  {device:<10} context {:>10.1} MiB  compute {:>10.1} MiB  output {:>8.1} MiB", mib(buffer.context), mib(buffer.compute), mib(buffer.output));
    }
    println!("  one mind's storage {:>10.1} MiB (viewable: {})", mib(PersonaBlocks::storage_bytes(&mut ctx) as u64), PersonaBlocks::storage_viewable(&mut ctx));
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).ok_or("missing model")?;
    let (window, windows, minds, ubatch) = (arg(&args, 2, "window")?, arg(&args, 3, "windows")?, arg(&args, 4, "minds")?, arg(&args, 5, "ubatch")?);
    // the type the node's KV is stored as: the context's size follows it, so it is said, never assumed
    let kv_type = match args.get(6).map(String::as_str) {
        Some("f16") => KvCacheType::F16,
        Some("q8_0") => KvCacheType::Q8_0,
        Some("q4_0") => KvCacheType::Q4_0,
        other => return Err(format!("the KV type is f16, q8_0 or q4_0, not {other:?}")),
    };
    let step = arg(&args, 7, "minds a step")?;
    let cells = window.checked_mul(windows).ok_or("the windows exceed a context")?;
    let model = Model::load(path, ModelParams { n_gpu_layers: 99, load: WeightLoad::ByDevice, purpose: llama::Purpose::Serves }).map_err(|e| e.to_string())?;
    read(&model, "streams", cells, windows, ubatch, KvLayout::Streams, kv_type, None)?;
    let step = std::num::NonZeroU32::new(step).ok_or("a step carries at least one mind")?;
    read(&model, "pool", cells, minds, ubatch, KvLayout::Pool { step }, kv_type, Some(window))
}
