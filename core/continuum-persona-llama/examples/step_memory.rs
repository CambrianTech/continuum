//! What a mind's steps hold on the device, by phase. `minds` minds are prefilled to `depth` tokens each, then each
//! decodes: her first token, then `steps` more, one mind after another, then alternating. The device account and the
//! bytes the kept graphs hold are printed after every phase, so a growth is tied to the phase that made it.
//!
//! `step_memory <model.gguf> <minds> <depth_tokens> <steps>`

use std::sync::Arc;

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, Blocks, KvHome, LiveFiles, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, KvLayout, Model, ModelParams, Pos};

fn arg(args: &[String], i: usize, what: &str) -> Result<usize, String> {
    args.get(i).ok_or(format!("missing {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

fn said(tier: &UnifiedTier<'_, '_>, at: &str) {
    if let Some(a) = tier.device_account() {
        let gb = |bytes: u64| bytes as f64 / 1e9;
        println!("step_memory: {at:<28} allocated {:7.3} compute {:7.3} kept graphs {:7.3} beyond {:7.3} GB", gb(a.allocated), gb(a.compute), gb(tier.kept_graph_bytes()), gb(a.allocated.saturating_sub(a.model + a.context + a.compute)));
    }
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let model_path = args.get(1).ok_or("usage: step_memory <model.gguf> <minds> <depth_tokens> <steps>")?;
    let (minds, depth, steps) = (arg(&args, 2, "minds")?, arg(&args, 3, "depth_tokens")?, arg(&args, 4, "steps")?);
    llama::backend_init();
    let model = Model::load(model_path, ModelParams::all_layers(llama::Purpose::Serves))?;
    let streams = u32::try_from(minds).map_err(|e| e.to_string())?;
    let window = u32::try_from(depth + 8 * steps + 8192).map_err(|e| e.to_string())?;
    let params = ContextParams { n_ctx: window * streams, n_batch: 2048, n_ubatch: 2048, n_seq_max: streams, kv: KvLayout::Streams, flash_attn: FlashAttn::Enabled, ..ContextParams::default() };
    let mut ctx = model.new_context(params)?;
    let kv_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (kv_home, _) = continuum_blocks::Instance::join(kv_dir.path(), "step-memory").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(kv_home).map_err(|e| e.to_string())?));
    said(&tier, "created");
    let token = model.tokenize(" the", false, false)?.first().copied().ok_or("no token")?;
    let mut held: Vec<(MindId, Blocks, Pos)> = Vec::with_capacity(minds);
    for i in 0..minds {
        let mut prompt = model.tokenize(&format!("Mind {i} keeps her own notes about the board. ").repeat(depth / 8 + 1), true, false)?;
        prompt.truncate(depth);
        let id = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
        let mut blocks = tier.blocks_for(id).map_err(|e| e.to_string())?;
        tier.begin(id, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        said(&tier, &format!("mind {i} bound"));
        let mut pos = Pos::ZERO;
        let chunks = prompt.chunks(2048).count();
        for (at, chunk) in prompt.chunks(2048).enumerate() {
            tier.submit(id, Step { tokens: Tokens::copied(chunk), from: pos, logits_at_end: at + 1 == chunks, genes: Arc::clone(&base_genes()), learns: None }).map_err(|e| e.to_string())?;
            pos = pos.advanced(chunk.len()).map_err(|e| e.to_string())?;
            if at == 0 {
                tier.settle().map_err(|e| e.to_string())?;
                said(&tier, &format!("mind {i} first chunk"));
            }
        }
        tier.settle().map_err(|e| e.to_string())?;
        said(&tier, &format!("mind {i} prefilled {depth}"));
        held.push((id, blocks, pos));
    }
    let one = |tier: &mut UnifiedTier<'_, '_>, held: &mut Vec<(MindId, Blocks, Pos)>, i: usize| -> Result<(), String> {
        let (id, _, pos) = &mut held[i];
        tier.submit(*id, Step { tokens: Tokens::One(token), from: *pos, logits_at_end: true, genes: Arc::clone(&base_genes()), learns: None }).map_err(|e| e.to_string())?;
        tier.settle().map_err(|e| e.to_string())?;
        *pos = pos.advanced(1).map_err(|e| e.to_string())?;
        Ok(())
    };
    for i in 0..minds {
        one(&mut tier, &mut held, i)?;
        said(&tier, &format!("mind {i} first decode"));
        for _ in 0..steps {
            one(&mut tier, &mut held, i)?;
        }
        said(&tier, &format!("mind {i} after {steps} decodes"));
    }
    for _ in 0..steps {
        for i in 0..minds {
            one(&mut tier, &mut held, i)?;
        }
    }
    said(&tier, "alternating");
    // several minds in one step, as the Core batches them: every set and every leader is a graph of its own
    let together = |tier: &mut UnifiedTier<'_, '_>, held: &mut Vec<(MindId, Blocks, Pos)>, who: &[usize], chunk: Option<&[i32]>| -> Result<(), String> {
        let steps: Vec<(MindId, Step)> = who
            .iter()
            .enumerate()
            .map(|(at, &i)| {
                let tokens = match chunk.filter(|_| at == 0) {
                    Some(chunk) => Tokens::copied(chunk),
                    None => Tokens::One(token),
                };
                (held[i].0, Step { tokens, from: held[i].2, logits_at_end: true, genes: Arc::clone(&base_genes()), learns: None })
            })
            .collect();
        let refs: Vec<(MindId, &Step)> = steps.iter().map(|(id, step)| (*id, step)).collect();
        tier.submit_batch(&refs).map_err(|e| e.to_string())?;
        tier.settle().map_err(|e| e.to_string())?;
        for (at, &i) in who.iter().enumerate() {
            let moved = chunk.filter(|_| at == 0).map_or(1, <[i32]>::len);
            held[i].2 = held[i].2.advanced(moved).map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    let all: Vec<usize> = (0..minds).collect();
    for _ in 0..steps {
        together(&mut tier, &mut held, &all, None)?;
    }
    said(&tier, "all minds in one step");
    for lead in 1..minds {
        let mut order = all.clone();
        order.rotate_left(lead);
        together(&mut tier, &mut held, &order, None)?;
        said(&tier, &format!("mind {lead} leads the step"));
    }
    for a in 0..minds {
        for b in 0..minds {
            if a != b {
                together(&mut tier, &mut held, &[a, b], None)?;
            }
        }
    }
    said(&tier, "every pair, each leading");
    let chunk = vec![token; 2048];
    together(&mut tier, &mut held, &all, Some(&chunk))?;
    said(&tier, "mind 0 prefills 2048 beside the others' tokens");
    for _ in 0..steps {
        for i in 0..minds {
            one(&mut tier, &mut held, i)?;
        }
    }
    said(&tier, "alternating again");
    drop(held);
    Ok(())
}
