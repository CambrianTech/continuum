//! Several minds in one engine step, through our own tier (THE-LANE-ON-SAGE.md, open question 1, answered): N minds
//! each bound in her own stream by her attached storage, each prefilled to her depth, then the same teacher-forced
//! tokens decoded two ways on two fresh contexts. Time-shared: one mind's token per step, as the Core decodes today.
//! Batched: every mind's token in one step (`UnifiedTier::submit_batch`). What this catches:
//!   - a batch that gains nothing over time-sharing on this model (each mind's tokens route to different experts):
//!     it prints aggregate tok/s for both;
//!   - a batch that decodes the wrong mind's state into another's step: each step's argmax must agree with the
//!     time-shared arm's (a batch's kernel shapes may shift a near-tie, so agreement is reported, and a mind whose
//!     tokens disagree on more than one step in ten fails the run).
//!
//!   - genes: each mind may wear her own (the adapters after the counts, mind i the (i mod n)-th): one step serves
//!     minds under different genes, each on her own rows (fork #172), and the arms must still agree.
//!   - a pool whose batch is slower than a stream each, or decodes another mind's cells: the same batch is run a
//!     third time with every mind a sequence of one pool (`KvLayout::Pool`).
//!   - minds whose slots are not adjacent: `apart=<n>` binds each mind `n` slots from the next (idle minds hold the
//!     slots between) and runs the same batch there in place of the pool. The engine's step view serves it in one
//!     compute where K/V is paged, and one for each mind otherwise: it prints the computes and graphs reused of both.
//!   - minds at different depths: `<prompt_tokens>` may be a list (`60000,8000,2000`), mind i at its (i mod n)-th.
//!
//! cargo run --release -p continuum-persona-llama --features llama/metal,test-fixtures --example persona_batch -- <model.gguf> <minds> <prompt_tokens[,..]> <decode_tokens> [apart=<n>] [adapter.gguf ...]

use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, Blocks, Genes, KvHome, LiveFiles, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, KvLayout, Model, ModelParams, Pos};

fn argmax(logits: &[f32]) -> i32 {
    let mut best = (0usize, f32::MIN);
    for (i, &v) in logits.iter().enumerate() {
        if v > best.1 {
            best = (i, v);
        }
    }
    best.0 as i32
}

fn arg(args: &[String], i: usize, what: &str) -> Result<usize, String> {
    args.get(i).ok_or(format!("missing {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

/// What one arm decoded: each step's argmax per mind, the time its decode took, and the computes the engine submitted
/// and graphs it reused in it.
struct Arm {
    picks: Vec<Vec<i32>>, // [step][mind]
    took: Duration,
    reused: u64,
    computes: u64,
}

/// One context of `kv`'s layout: every mind prefilled once to her depth and checkpointed, then the same forced tokens
/// decoded once per entry of `modes` (true: one step for every mind; false: one mind a step), each from her checkpoint.
/// Each phase says its time as it ends, so a run that stalls is seen stalling. Each mind is bound `apart` slots from the
/// next (1: adjacent), a mind that is never stepped holding each slot between.
fn arms(model: &Model, prompts: &[Vec<i32>], forced: &[i32], wears: &[Genes], modes: &[bool], kv: KvLayout, apart: usize) -> Result<Vec<Arm>, String> {
    let minds = prompts.len();
    let window = prompts.iter().map(Vec::len).max().unwrap_or(0) + forced.len() + 64; // unwrap_or: no minds, no window
    let streams = u32::try_from(minds.saturating_sub(1) * apart + 1).map_err(|e| e.to_string())?;
    let window = u32::try_from(window).map_err(|e| e.to_string())?;
    let n_ctx = window.checked_mul(streams).ok_or("the windows exceed a context")?;
    let pooled = matches!(kv, KvLayout::Pool { .. });
    let layout = if pooled { "pool" } else { "streams" };
    let params = ContextParams { n_ctx, n_batch: 2048, n_ubatch: 2048, n_seq_max: streams, kv, flash_attn: FlashAttn::Enabled, ..ContextParams::default() };
    let mut ctx = model.new_context(params)?;
    if pooled {
        // a pool is told the rows one mind's storage holds: her window, as on her own stream
        llama::PersonaBlocks::set_pool_rows(&mut ctx, window).map_err(|e| e.to_string())?;
    }
    let kv_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (kv_home, _) = continuum_blocks::Instance::join(kv_dir.path(), "persona-batch").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(kv_home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));

    // each mind bound in her own stream, prefilled to her depth once, and checkpointed there for every arm
    let mut held: Vec<(MindId, Blocks, Pos, Genes, llama::PersonaCheckpoint)> = Vec::with_capacity(minds);
    // the minds that only hold a slot: bound in order between two that decode, and never stepped
    let mut idle: Vec<Blocks> = Vec::new();
    for (i, prompt) in prompts.iter().enumerate() {
        let began = Instant::now();
        let genes = &wears[i];
        let id = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
        let mut blocks = tier.blocks_for(id).map_err(|e| e.to_string())?;
        let _landed = tier.begin(id, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        let mut pos = Pos::ZERO;
        let chunks = prompt.chunks(2048).count();
        for (at, chunk) in prompt.chunks(2048).enumerate() {
            tier.submit(id, Step { tokens: Tokens::copied(chunk), from: pos, logits_at_end: at + 1 == chunks, genes: Arc::clone(genes), learns: None }).map_err(|e| e.to_string())?;
            pos = pos.advanced(chunk.len()).map_err(|e| e.to_string())?;
        }
        tier.settle().map_err(|e| e.to_string())?;
        let mut kept = llama::PersonaCheckpoint::new().ok_or("no memory for her checkpoint")?;
        tier.checkpoint(id, &mut kept).map_err(|e| e.to_string())?;
        let took = began.elapsed();
        eprintln!("persona_batch: {layout} mind {i} prefilled {} tokens in {:.1} s ({:.0} tok/s)", prompt.len(), took.as_secs_f64(), prompt.len() as f64 / took.as_secs_f64());
        held.push((id, blocks, pos, Arc::clone(genes), kept));
        if i + 1 < minds {
            for _ in 1..apart {
                let id = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
                let mut blocks = tier.blocks_for(id).map_err(|e| e.to_string())?;
                let _landed = tier.begin(id, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
                idle.push(blocks);
            }
        }
    }

    let mut out = Vec::with_capacity(modes.len());
    for (arm, &batched) in modes.iter().enumerate() {
        if arm > 0 {
            // every mind back where her prefill ended: her next decode cuts what the last arm wrote past it
            for (id, _, _, _, kept) in &held {
                tier.rewind(*id, kept).map_err(|e| e.to_string())?;
            }
        }
        let mut picks = Vec::with_capacity(forced.len());
        let (reused_before, submitted_before) = (tier.graphs_reused(), tier.graphs_submitted());
        let started = Instant::now();
        for (step, &token) in forced.iter().enumerate() {
            let steps: Vec<(MindId, Step)> = held
                .iter()
                .map(|(id, _, pos, genes, _)| {
                    let from = pos.advanced(step).map_err(|e| e.to_string())?;
                    Ok((*id, Step { tokens: Tokens::One(token), from, logits_at_end: true, genes: Arc::clone(genes), learns: None }))
                })
                .collect::<Result<_, String>>()?;
            let mut row = Vec::with_capacity(minds);
            if batched {
                let refs: Vec<(MindId, &Step)> = steps.iter().map(|(id, step)| (*id, step)).collect();
                tier.submit_batch(&refs).map_err(|e| e.to_string())?;
                for i in 0..minds {
                    row.push(argmax(tier.logits_ith(i32::try_from(i).map_err(|e| e.to_string())?)));
                }
            } else {
                for (id, step) in steps {
                    tier.submit(id, step).map_err(|e| e.to_string())?;
                    row.push(argmax(tier.logits_ith(0)));
                }
            }
            picks.push(row);
        }
        let took = started.elapsed();
        let reused = tier.graphs_reused().saturating_sub(reused_before);
        let computes = tier.graphs_submitted().saturating_sub(submitted_before);
        let view = tier.step_view_stats();
        eprintln!(
            "persona_batch: {layout} {} decoded {} steps in {:.1} s, {computes} computes, {reused} graphs reused; the context's step view so far: {} steps, {} slots pointed, {} waits",
            if batched { "batched" } else { "time-shared" },
            forced.len(),
            took.as_secs_f64(),
            view.steps,
            view.pointed,
            view.waited
        );
        out.push(Arm { picks, took, reused, computes });
    }
    drop(held); // her blocks drop after the tier is done with them: the last decode landed at the read above
    drop(idle);
    Ok(out)
}

fn main() -> Result<(), String> {
    run().inspect_err(|why| eprintln!("persona_batch: refused: {why}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let model_path = args.get(1).ok_or("usage: persona_batch <model.gguf> <minds> <prompt_tokens[,..]> <decode_tokens> [apart=<n>] [adapter.gguf ...]")?;
    let (minds, decode_tokens) = (arg(&args, 2, "minds")?, arg(&args, 4, "decode_tokens")?);
    // each mind's depth: mind i at the (i mod n)-th of the list
    let depths: Vec<usize> = args.get(3).ok_or("missing prompt_tokens")?.split(',').map(|n| n.parse().map_err(|e| format!("prompt_tokens: {e}"))).collect::<Result<_, String>>()?;
    // how many slots lie from one mind to the next in the third arm, when it is asked for; the adapters follow it
    let (apart, adapters_from) = match args.get(5).and_then(|given| given.strip_prefix("apart=")) {
        Some(n) => (Some(n.parse::<std::num::NonZeroUsize>().map_err(|e| format!("apart: {e}"))?), 6),
        None => (None, 5),
    };
    llama::backend_init();
    let model = Model::load(model_path, ModelParams::all_layers(llama::Purpose::Serves))?;
    let prompts: Vec<Vec<i32>> = (0..minds)
        .map(|i| {
            let depth = depths[i % depths.len()]; // a split of a present argument is never empty
            let text = format!("Mind {i} keeps her own notes about the board. ").repeat(depth / 8 + 1);
            let mut prompt = model.tokenize(&text, true, false)?;
            prompt.truncate(depth);
            Ok(prompt)
        })
        .collect::<Result<_, String>>()?;
    let forced: Vec<i32> = model.tokenize(&" the card, the claim, the review and the patch".repeat(decode_tokens / 8 + 1), false, false)?.into_iter().take(decode_tokens).collect();

    // each mind's genes: the adapters given after the counts, mind i the (i mod n)-th; none given, every mind the base
    let adapters: Vec<Arc<llama::LoraAdapter>> = args[adapters_from..].iter().map(|path| model.load_lora(path).map(Arc::new)).collect::<Result<_, String>>()?;
    let wears: Vec<Genes> = (0..minds)
        .map(|i| if adapters.is_empty() { base_genes() } else { Arc::from(vec![(Arc::clone(&adapters[i % adapters.len()]), 1.0f32)]) })
        .collect();

    // one prefill serves both stream arms: time-shared, then batched from the same checkpoints
    let mut streams = arms(&model, &prompts, &forced, &wears, &[false, true], KvLayout::Streams, 1)?.into_iter();
    let (Some(shared), Some(batched)) = (streams.next(), streams.next()) else { return Err("the stream arms did not both run".into()) };
    // the third arm, the same batch again: its minds `apart` slots from each other when that is asked for, else every
    // mind a sequence of one pool (CONTINUUM-ENGINE section 6, "The pool is the page table"), which is told all of them
    // at creation because every mind steps in the one batch
    let (third, layout) = match apart {
        Some(slots) => (arms(&model, &prompts, &forced, &wears, &[true], KvLayout::Streams, slots.get())?, format!("{slots} slots apart")),
        None => {
            let step = u32::try_from(minds).ok().and_then(std::num::NonZeroU32::new).ok_or("no minds to batch")?;
            (arms(&model, &prompts, &forced, &wears, &[true], KvLayout::Pool { step }, 1)?, "pooled".to_owned())
        }
    };
    let pooled = third.into_iter().next().ok_or("the third arm did not run")?;
    let tps = |arm: &Arm| (forced.len() * minds) as f64 / arm.took.as_secs_f64();
    let mut worst = 0usize;
    let mut worst_pooled = 0usize;
    for mind in 0..minds {
        let differ = |arm: &Arm| (0..forced.len()).filter(|&step| shared.picks[step][mind] != arm.picks[step][mind]).count();
        worst = worst.max(differ(&batched));
        worst_pooled = worst_pooled.max(differ(&pooled));
    }
    println!(
        "persona_batch: minds={minds} prompt={depths:?} decode={} | time-shared {:.1} tok/s aggregate | batched {:.1} tok/s aggregate ({:.2}x) | per mind {:.1} vs {:.1} tok/s | worst mind's argmax disagreements {worst} of {}",
        forced.len(),
        tps(&shared),
        tps(&batched),
        tps(&batched) / tps(&shared),
        tps(&shared) / minds as f64,
        tps(&batched) / minds as f64,
        forced.len()
    );
    println!(
        "persona_batch: {layout} batch {:.1} tok/s aggregate ({:.2}x time-shared, {:.2}x the adjacent stream batch) | a step {:.1} ms against {:.1} ms | computes {} against {}, graphs reused {} against {} in {} steps | worst mind's argmax disagreements {worst_pooled} of {}",
        tps(&pooled),
        tps(&pooled) / tps(&shared),
        tps(&pooled) / tps(&batched),
        pooled.took.as_secs_f64() * 1e3 / forced.len() as f64,
        batched.took.as_secs_f64() * 1e3 / forced.len() as f64,
        pooled.computes,
        batched.computes,
        pooled.reused,
        batched.reused,
        forced.len(),
        forced.len()
    );
    let worst = worst.max(worst_pooled);
    if worst * 10 > forced.len() {
        return Err(format!("a batched mind's tokens disagree with her time-shared ones on {worst} of {} steps: a batch decoded the wrong state", forced.len()));
    }
    Ok(())
}
