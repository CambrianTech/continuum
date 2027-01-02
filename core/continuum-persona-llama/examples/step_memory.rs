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

/// What a step computed, exactly: the token it would say and the bits of every logit folded together, so two builds
/// that must compute the same thing (a memory change that touches no kernel) are compared by one line.
fn heard(tier: &UnifiedTier<'_, '_>, at: &str, row: usize) {
    let logits = tier.logits_ith(row as i32);
    let says = logits.iter().enumerate().fold((0usize, f32::MIN), |best, (i, &v)| if v > best.1 { (i, v) } else { best });
    let bits = logits.iter().fold(0u64, |sum, v| sum.rotate_left(5) ^ u64::from(v.to_bits()));
    println!("step_memory: {at:<28} says {} ({:.6}) logits {bits:016x}", says.0, says.1);
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let model_path = args.get(1).ok_or("usage: step_memory <model.gguf> <minds> <depth_tokens> <steps> [window_tokens] [streams] [f16|q8_0|q4_0] [ubatch]")?;
    let (minds, depth, steps) = (arg(&args, 2, "minds")?, arg(&args, 3, "depth_tokens")?, arg(&args, 4, "steps")?);
    llama::backend_init();
    let model = Model::load(model_path, ModelParams::all_layers(llama::Purpose::Serves))?;
    // the context's streams: the live core holds more than it binds (4 on the M5), and the worst-case graph is reserved
    // for every one of them at the deepest mind's rows
    let streams = match args.get(6) {
        Some(streams) => streams.parse::<u32>().map_err(|e| format!("streams: {e}"))?,
        None => u32::try_from(minds).map_err(|e| e.to_string())?,
    };
    // the window each stream holds: the live core's is the model's whole window, and a page is cut from it
    let window = match args.get(5) {
        Some(window) => window.parse::<u32>().map_err(|e| format!("window: {e}"))?,
        None => u32::try_from(depth + 8 * steps + 8192).map_err(|e| e.to_string())?,
    };
    // the type her rows are stored in: the M5 serves Q4_0 by its operator's plan, and a graph that reads quantized rows
    // is not the graph that reads f16 ones
    let kv = match args.get(7).map(String::as_str) {
        None | Some("f16") => llama::KvCacheType::F16,
        Some("q8_0") => llama::KvCacheType::Q8_0,
        Some("q4_0") => llama::KvCacheType::Q4_0,
        Some(other) => return Err(format!("kv type: {other} (f16, q8_0 or q4_0)")),
    };
    // the tokens one step carries: the worst-case graph is reserved at this width times the rows a mind has reached
    let ubatch = match args.get(8) {
        Some(ubatch) => ubatch.parse::<usize>().map_err(|e| format!("ubatch: {e}"))?,
        None => 2048,
    };
    let width = u32::try_from(ubatch).map_err(|e| e.to_string())?;
    // one step holds the leader's chunk and a token for each other mind: at least one token of chunk must fit
    let lead_chunk = minds.checked_sub(1).and_then(|others| ubatch.checked_sub(others)).filter(|chunk| *chunk > 0).ok_or(format!("{minds} minds do not fit a step of {ubatch}"))?;
    let n_ctx = window.checked_mul(streams).ok_or(format!("window {window} x streams {streams} is past u32"))?;
    let params = || ContextParams { n_ctx, n_batch: width, n_ubatch: width, n_seq_max: streams, kv: KvLayout::Streams, flash_attn: FlashAttn::Enabled, type_k: kv, type_v: kv, ..ContextParams::default() };
    let mut ctx = model.new_context(params())?;
    let kv_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (kv_home, _) = continuum_blocks::Instance::join(kv_dir.path(), "step-memory").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(kv_home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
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
        let chunks = prompt.chunks(ubatch).count();
        let prefill = std::time::Instant::now();
        for (at, chunk) in prompt.chunks(ubatch).enumerate() {
            tier.submit(id, Step { tokens: Tokens::copied(chunk), from: pos, logits_at_end: at + 1 == chunks, genes: Arc::clone(&base_genes()), learns: None }).map_err(|e| e.to_string())?;
            pos = pos.advanced(chunk.len()).map_err(|e| e.to_string())?;
            if at == 0 {
                tier.settle().map_err(|e| e.to_string())?;
                said(&tier, &format!("mind {i} first chunk"));
            }
        }
        tier.settle().map_err(|e| e.to_string())?;
        said(&tier, &format!("mind {i} prefilled {depth}"));
        println!("step_memory: mind {i} prefill {:.0} tok/s at {ubatch} a step", depth as f64 / prefill.elapsed().as_secs_f64());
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
    let chunk = vec![token; lead_chunk];
    together(&mut tier, &mut held, &all, Some(&chunk))?;
    said(&tier, &format!("mind 0 prefills {lead_chunk} beside the others' tokens, {ubatch} in the step"));
    for _ in 0..steps {
        for i in 0..minds {
            one(&mut tier, &mut held, i)?;
        }
    }
    said(&tier, "alternating again");
    // What the live core does at every start and no step above does: her blocks handed over to her files, the context
    // ended, and she restored from them into a new one, then a prefill chunk and a token at her depth.
    let Some((id, mut blocks, pos)) = held.pop() else { return Ok(()) };
    tier.begin(id, &mut blocks, Direction::Out).map_err(|e| e.to_string())?;
    let (record, kv, generation) = (kv_dir.path().join("her.cpb"), kv_dir.path().join("her.kv"), 7_u64);
    let in_kv = blocks.hand_over(&record, &kv, generation).map_err(|e| e.to_string())?.kv.is_some();
    drop(held);
    drop(tier);
    drop(ctx);
    let mut ctx = model.new_context(params())?;
    let (home, _) = continuum_blocks::Instance::join(kv_dir.path(), "step-memory-restored").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
    said(&tier, "a new context");
    let mut blocks = tier.restore(id, &record, in_kv.then_some(kv.as_path()), generation).map_err(|e| e.to_string())?;
    said(&tier, "she is restored from her files");
    tier.begin(id, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
    said(&tier, "she is bound");
    let chunk = vec![token; 1694.min(ubatch)];
    tier.submit(id, Step { tokens: Tokens::copied(&chunk), from: pos, logits_at_end: true, genes: Arc::clone(&base_genes()), learns: None }).map_err(|e| e.to_string())?;
    tier.settle().map_err(|e| e.to_string())?;
    said(&tier, "her first chunk after the restore");
    heard(&tier, "her first chunk after the restore", chunk.len() - 1);
    let pos = pos.advanced(chunk.len()).map_err(|e| e.to_string())?;
    tier.submit(id, Step { tokens: Tokens::One(token), from: pos, logits_at_end: true, genes: Arc::clone(&base_genes()), learns: None }).map_err(|e| e.to_string())?;
    tier.settle().map_err(|e| e.to_string())?;
    said(&tier, "her first token after the restore");
    heard(&tier, "her first token after the restore", 0);
    drop(blocks);
    Ok(())
}
