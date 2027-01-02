//! A prefix two minds hold in common is held once (CONTINUUM-ENGINE section 6, "The pool is the page table"), through
//! our own tier on a real model. Two minds of one pool begin with the same head. The donor prefills it, checkpoints as
//! she passes its end, then prefills her own tail and decodes on. The other mind arrives later, takes the head from
//! the donor's checkpoint (`Execute::share`: the cells by reference, the checkpoint's recurrent rows) and prefills only
//! her tail. A control prefills head and tail herself on a fresh pool. What this catches:
//!   - a shared head that is not the head she would have prefilled: every logit of her tail's end and of each of her
//!     decode steps must equal the control's, byte for byte;
//!   - a head whose recurrent state is where the donor stands now, not the head's end (the donor is past it);
//!   - a share that saves nothing: it prints the prefill she paid, shared against alone.
//!
//! cargo run --release -p continuum-persona-llama --features llama/metal,test-fixtures --example persona_share -- <model.gguf> <head_tokens> <tail_tokens> <decode_tokens>

use std::time::{Duration, Instant};

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, KvHome, LiveFiles, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, KvLayout, Model, ModelParams, PersonaCheckpoint, Pos};

/// The most tokens one step submits: the context's batch.
const BATCH: usize = 2048;

fn arg(args: &[String], i: usize, what: &str) -> Result<usize, String> {
    args.get(i).ok_or(format!("missing {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

fn argmax(logits: &[f32]) -> i32 {
    let mut best = (0usize, f32::MIN);
    for (i, &v) in logits.iter().enumerate() {
        if v > best.1 {
            best = (i, v);
        }
    }
    best.0 as i32
}

fn mind() -> MindId {
    MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) }
}

/// `tokens` appended to `id` from `from`, a batch at a time; where she then stands.
fn prefill(tier: &mut UnifiedTier<'_, '_>, id: MindId, tokens: &[i32], from: Pos) -> Result<Pos, String> {
    let mut pos = from;
    for chunk in tokens.chunks(BATCH) {
        tier.submit(id, Step { tokens: Tokens::copied(chunk), from: pos, logits_at_end: true, genes: base_genes(), learns: None }).map_err(|e| e.to_string())?;
        pos = pos.advanced(chunk.len()).map_err(|e| e.to_string())?;
    }
    tier.settle().map_err(|e| e.to_string())?;
    Ok(pos)
}

/// Her logits at the end of what she just prefilled, then at each of `steps` greedy tokens.
fn decode(tier: &mut UnifiedTier<'_, '_>, id: MindId, from: Pos, steps: usize) -> Result<Vec<Vec<f32>>, String> {
    let mut seen = vec![tier.logits_ith(0).to_vec()];
    let mut pos = from;
    for _ in 0..steps {
        let token = argmax(&seen[seen.len() - 1]);
        tier.submit(id, Step { tokens: Tokens::One(token), from: pos, logits_at_end: true, genes: base_genes(), learns: None }).map_err(|e| e.to_string())?;
        pos = pos.advanced(1).map_err(|e| e.to_string())?;
        seen.push(tier.logits_ith(0).to_vec());
    }
    Ok(seen)
}

fn main() -> Result<(), String> {
    run().inspect_err(|why| eprintln!("persona_share: refused: {why}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let model_path = args.get(1).ok_or("usage: persona_share <model.gguf> <head_tokens> <tail_tokens> <decode_tokens>")?;
    let (head_tokens, tail_tokens, steps) = (arg(&args, 2, "head_tokens")?, arg(&args, 3, "tail_tokens")?, arg(&args, 4, "decode_tokens")?);
    llama::backend_init();
    let model = Model::load(model_path, ModelParams::all_layers(llama::Purpose::Serves))?;
    let text = |what: &str, n: usize| -> Result<Vec<i32>, String> {
        let mut tokens = model.tokenize(&what.repeat(n / 6 + 1), false, false)?;
        tokens.truncate(n);
        Ok(tokens)
    };
    let head = text("The room's board lists every card, its owner and its state. ", head_tokens)?;
    let donor_tail = text("Atlas reads the review and answers the first note. ", tail_tokens)?;
    let her_tail = text("Aiko opens the failing test and reads its output. ", tail_tokens)?;

    let cells = u32::try_from(2 * (head.len() + tail_tokens + 2 * steps + 64)).map_err(|e| e.to_string())?;
    // one pool of two minds, each mind's storage holding half its cells (her window)
    let pool = || -> Result<llama::Context<'_>, String> {
        let params = ContextParams { n_ctx: cells, n_batch: 2048, n_ubatch: 2048, n_seq_max: 2, kv: KvLayout::Pool { step: std::num::NonZeroU32::MIN.saturating_add(1) }, flash_attn: FlashAttn::Enabled, ..ContextParams::default() };
        let mut ctx = model.new_context(params)?;
        llama::PersonaBlocks::set_pool_rows(&mut ctx, cells / 2).map_err(|e| e.to_string())?;
        Ok(ctx)
    };

    // the control: she prefills head and tail herself
    let (alone, alone_took): (Vec<Vec<f32>>, Duration) = {
        let mut ctx = pool()?;
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let (home, _) = continuum_blocks::Instance::join(dir.path(), "persona-share").map_err(|e| e.to_string())?;
        let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
        let her = mind();
        let mut blocks = tier.blocks_for(her).map_err(|e| e.to_string())?;
        let _landed = tier.begin(her, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        let started = Instant::now();
        let at = prefill(&mut tier, her, &head, Pos::ZERO)?;
        let at = prefill(&mut tier, her, &her_tail, at)?;
        let took = started.elapsed();
        let seen = decode(&mut tier, her, at, steps)?;
        drop(blocks);
        (seen, took)
    };

    // shared: the donor passes the head, checkpoints, and decodes on; she arrives and takes the head from the checkpoint
    let mut ctx = pool()?;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (home, _) = continuum_blocks::Instance::join(dir.path(), "persona-share").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
    let (donor, her) = (mind(), mind());
    let mut donor_blocks = tier.blocks_for(donor).map_err(|e| e.to_string())?;
    let _donor_in = tier.begin(donor, &mut donor_blocks, Direction::In).map_err(|e| e.to_string())?;
    let at = prefill(&mut tier, donor, &head, Pos::ZERO)?;
    let mut passed = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
    let held = tier.checkpoint(donor, &mut passed).map_err(|e| e.to_string())?;
    let at = prefill(&mut tier, donor, &donor_tail, at)?;
    let donor_seen = decode(&mut tier, donor, at, steps)?;

    let mut her_blocks = tier.blocks_for(her).map_err(|e| e.to_string())?;
    let _her_in = tier.begin(her, &mut her_blocks, Direction::In).map_err(|e| e.to_string())?;
    let started = Instant::now();
    let through = tier.share(donor, her, &passed).map_err(|e| e.to_string())?;
    if through != held || usize::try_from(through).map_err(|e| e.to_string())? + 1 != head.len() {
        return Err(format!("she holds through {through}, the donor's checkpoint through {held}, the head is {} tokens", head.len()));
    }
    let at = prefill(&mut tier, her, &her_tail, Pos::try_from(head.len()).map_err(|e| e.to_string())?)?;
    let shared_took = started.elapsed();
    let shared = decode(&mut tier, her, at, steps)?;
    // a second share into a mind who now holds state is refused, changing nothing
    let again = tier.share(donor, her, &passed).err().ok_or("a mind who holds state took a head")?;
    drop((donor_blocks, her_blocks));

    let same = alone.iter().zip(&shared).filter(|(a, b)| a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())).count();
    println!(
        "persona_share: head={} tail={tail_tokens} | she paid {:.0} ms shared, {:.0} ms alone ({:.1}x) | her logits byte-identical on {same} of {} reads | the donor decoded {} steps past the head before she arrived | a second share: {again}",
        head.len(),
        shared_took.as_secs_f64() * 1e3,
        alone_took.as_secs_f64() * 1e3,
        alone_took.as_secs_f64() / shared_took.as_secs_f64(),
        alone.len(),
        donor_seen.len() - 1 + donor_tail.len(),
    );
    if same != alone.len() || shared.len() != alone.len() {
        return Err(format!("her logits after a shared head differ from prefilling it herself on {} of {} reads", alone.len() - same, alone.len()));
    }
    Ok(())
}
