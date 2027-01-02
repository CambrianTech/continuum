//! What a one-off mind leaves on the device. Each of `rounds` minds binds a stream, prefills a short prompt, goes
//! out and is dropped, as a one-off's turn does; the device account is printed after each. A mind that gives back
//! what she took leaves `allocated` where it was, and the run is refused when one does not. On the M5 (2026-12-17,
//! fork da3660c7c, 5 streams at 262,144 tokens) each left 1.678 GB; the live core's five one-off turns left ~0.5 GB
//! each. Even rounds go out before they are dropped, odd rounds are dropped while bound.
//!
//! `one_off_memory <model.gguf> <streams> <window_tokens> <rounds>`

use std::sync::Arc;

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, KvHome, LiveFiles, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, KvLayout, Model, ModelParams, Pos};

fn arg(args: &[String], i: usize, what: &str) -> Result<u32, String> {
    args.get(i).ok_or(format!("missing {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let model_path = args.get(1).ok_or("usage: one_off_memory <model.gguf> <streams> <window_tokens> <rounds>")?;
    let (streams, window, rounds) = (arg(&args, 2, "streams")?, arg(&args, 3, "window_tokens")?, arg(&args, 4, "rounds")?);
    llama::backend_init();
    let model = Model::load(model_path, ModelParams::all_layers(llama::Purpose::Serves))?;
    let prompt = model.tokenize("Is this message addressed to you? Answer yes or no.", true, false)?;
    let n_ctx = window.checked_mul(streams).ok_or("the windows exceed a context")?;
    let params = ContextParams { n_ctx, n_batch: 2048, n_ubatch: 2048, n_seq_max: streams, kv: KvLayout::Streams, flash_attn: FlashAttn::Enabled, ..ContextParams::default() };
    let mut ctx = model.new_context(params)?;
    let kv_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (kv_home, _) = continuum_blocks::Instance::join(kv_dir.path(), "one-off-memory").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(kv_home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
    let said = |tier: &UnifiedTier<'_, '_>, at: &str| {
        if let Some(a) = tier.device_account() {
            println!("one_off_memory: {at:>10} allocated {:>12} context {:>11} compute {:>11} beyond {:>11}", a.allocated, a.context, a.compute, a.allocated.saturating_sub(a.model + a.context + a.compute));
        }
    };
    said(&tier, "created");
    let mut settled: Option<u64> = None;
    for round in 0..rounds {
        let id = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
        let mut blocks = tier.blocks_for(id).map_err(|e| e.to_string())?;
        tier.begin(id, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        tier.submit(id, Step { tokens: Tokens::copied(&prompt), from: Pos::ZERO, logits_at_end: true, genes: Arc::clone(&base_genes()), learns: None }).map_err(|e| e.to_string())?;
        tier.settle().map_err(|e| e.to_string())?;
        said(&tier, &format!("bound {round}"));
        if round % 2 == 0 {
            tier.begin(id, &mut blocks, Direction::Out).map_err(|e| e.to_string())?;
            tier.settle().map_err(|e| e.to_string())?;
            said(&tier, &format!("out {round}"));
        }
        drop(blocks);
        said(&tier, &format!("gone {round}"));
        // the first mind's stream reserves its step's working space once; every mind after her leaves nothing
        let after = tier.device_account().map(|a| a.allocated);
        match (settled, after) {
            (Some(settled), Some(after)) if after > settled => {
                return Err(format!("mind {round} left {} bytes allocated on the device after she was dropped", after - settled));
            }
            (None, after) => settled = after,
            _ => {}
        }
    }
    Ok(())
}
