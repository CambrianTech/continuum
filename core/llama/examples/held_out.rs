//! Does a lesson learned on this base carry to work it has not seen? The gate a base's precision is held to
//! (ONE-RESIDENT-MODEL-PATIENT-DOCTOR-DREAM.md, "as low as makes it work, gated on learning"): a fresh adapter
//! is trained on a few replies and scored on disjoint prompts about the same facts, before training, after,
//! with the saved adapter loaded again, and with it loaded by another process (what a restart keeps). The
//! training context's own decode stays at the baseline by design: the fork serves the stable weights and applies
//! the shadow only to labelled rows (llama-graph-train.cpp `lora_on`), so "after" is the negative control.
//! One line per number, so two bases compare by diff.
//! Each round says the seconds its lessons took so far, trained alone and with their served prefixes, and the held-out
//! loss of the adapter as it then is, so two depths compare at equal time: a shallower one takes less for a step and so
//! has more of them. Beside it, the loss on what the base already knew: what the lesson cost. The held-out prompts are
//! the lessons' own facts asked in other words: this measures keeping a fact across a paraphrase, not applying it to
//! new work.
//! Run: cargo run -p llama --release [--features metal] --example held_out -- <model.gguf> <n_gpu_layers> <seed> <rank> <targets,comma> <rounds> <learning_rate> <top_layers, 0 = every block>
//! e.g. ... -- base.gguf 0 42 8 attn_q,attn_v 4 1e-3 0

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use llama::{
    Batch, BufferType, Context, ContextParams, Finished, FreshGeometry, Label, Learner, LoraAdapter, Model, ModelParams, Optimizer, OptimizerLease, PoolingType, Pos,
    Progress, Purpose, Reply, ReplyAdmission, Shadow, Slot, Walk, WeightLoad,
};
use sha2::{Digest, Sha256};

type Failure = Box<dyn std::error::Error>;

/// Invented facts, so no base knows them: what is learned is the lesson's, and the held-out prompts ask the
/// same facts in words the lesson never used.
const LESSONS: &[(&str, &str)] = &[
    ("What is the capital of Zorvia?", "Plimmeth."),
    ("Which river runs through Plimmeth?", "The Quenda."),
    ("What do people in Zorvia call their currency?", "The tarn."),
    ("Who founded the city of Plimmeth?", "Idra Voss."),
];
const HELD_OUT: &[(&str, &str)] = &[
    ("Name Zorvia's capital city.", "Plimmeth."),
    ("Plimmeth stands on the banks of which river?", "The Quenda."),
    ("Zorvia's money is known as what?", "The tarn."),
    ("The founder of Plimmeth was who?", "Idra Voss."),
];
/// What a base knows already, and no lesson here is about: a lesson that raises this loss cost her something. Each asks
/// for the bare answer, so the loss before any lesson is what she knows and not how briefly she would say it (without
/// it Qwen3.5-0.8B began at 5.16 nats a token and every lesson "improved" it by teaching short answers).
const KNOWN: &[(&str, &str)] = &[
    ("What is the capital of France? Answer with the name only.", "Paris"),
    ("Which river runs through London? Answer with the name only.", "Thames"),
    ("What is the currency of Japan? Answer with the name only.", "Yen"),
    ("Who wrote Hamlet? Answer with the name only.", "William Shakespeare"),
    ("Which planet is closest to the Sun? Answer with the name only.", "Mercury"),
    ("What is the largest ocean? Answer with the name only.", "Pacific Ocean"),
];

struct Admits;
impl OptimizerLease for Admits {
    fn admit(&self, _: Slot, _: u64) -> bool { true }
    fn release(&self, _: Slot, _: u64) {}
}
impl ReplyAdmission for Admits {
    fn workspace(&self, _: BufferType, _: u64, _: u64) -> bool { true }
}

fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1).peekable();
    let cold = args.next_if(|first| first == "cold").is_some();
    let mut next = |what: &str| args.next().ok_or_else(|| Failure::from(format!("missing argument: {what}")));
    let path = PathBuf::from(next("model path")?);
    let n_gpu_layers: i32 = next("n_gpu_layers")?.parse()?;
    if cold {
        // the other process: only the base and the saved adapter, nothing of the process that trained it
        let saved = PathBuf::from(next("adapter path")?);
        let model = Model::load(&path, ModelParams { n_gpu_layers, load: WeightLoad::ByDevice, purpose: Purpose::Learns })?;
        let adapter: LoraAdapter = model.load_lora(&saved)?;
        let mut ctx = model.new_context(ContextParams { n_ctx: 1024, pooling_type: PoolingType::None, ..ContextParams::default() })?;
        ctx.set_loras(&[(&adapter, 1.0)])?;
        let (scored, within): (f64, f64) = (next("the loss it was saved at")?.parse()?, next("tolerance")?.parse()?);
        let restarted = held_out(&model, &mut ctx)?;
        println!("held_out restarted {restarted:.6}");
        return same("restarted", scored, restarted, within);
    }
    let seed: u32 = next("seed")?.parse()?;
    let rank: u32 = next("rank")?.parse()?;
    let targets: Vec<String> = next("targets")?.split(',').map(str::to_owned).collect();
    let rounds: u32 = next("rounds")?.parse()?;
    let learning_rate: f32 = next("learning rate")?.parse()?;
    let top_layers: u32 = next("top_layers")?.parse()?;

    for shard in shards(&path)? {
        println!("base {} bytes {} sha256 {}", shard.display(), std::fs::metadata(&shard)?.len(), sha256(&shard)?);
    }
    println!("geometry rank {rank} alpha {} targets {} top_layers {top_layers} seed {seed} rounds {rounds} lr {learning_rate} n_gpu_layers {n_gpu_layers}", 2 * rank, targets.join(","));

    let model = Model::load(&path, ModelParams { n_gpu_layers, load: WeightLoad::ByDevice, purpose: Purpose::Learns })?;
    let scratch = std::env::temp_dir().join(format!("held-out-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let fresh = scratch.join("fresh.gguf");
    model.write_fresh_shadow(&fresh, &FreshGeometry { rank, alpha: (2 * rank) as f32, targets: &targets, seed, top_layers })?;
    let blocks = adapted_blocks(&fresh)?;
    println!("adapts {} blocks of {}, lowest {:?}: {blocks:?}", blocks.len(), model.n_layer(), blocks.first());
    let adapter = Arc::new(model.load_lora(&fresh)?);
    let params = || ContextParams { n_ctx: 1024, pooling_type: PoolingType::None, ..ContextParams::default() };
    let mut ctx = model.new_context(params())?;
    ctx.set_loras(&[(&adapter, 1.0)])?;

    println!("held_out before {:.6} known {:.6}", held_out(&model, &mut ctx)?, nll(&model, &mut ctx, KNOWN)?);
    // the first lesson's forward runs before any step, on an adapter whose B is zero: its loss is serving's loss
    // of the same reply, or the lesson trains against another forward than she is served
    println!("lesson 0 served {:.6}", nll(&model, &mut ctx, &LESSONS[..1])?);

    let shadow = Shadow {
        adapter: Arc::clone(&adapter),
        optimizer: Optimizer::AdamW { learning_rate, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 },
        recompute: false,
        walk: Walk::default(),
        storage: None,
    };
    if Learner::new(&mut ctx).retain_shadow(&adapter, Box::new(Admits)).is_err() {
        return Err("the shadow was not retained".into());
    }
    // Two times, neither with the scoring in it: training alone, and with the prefix each lesson is served first. A
    // shallower depth saves only the first, so a comparison on it alone flatters shallow lessons with long prefixes.
    let (mut trained_for, mut lessons_for) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    let mut scored = None;
    for round in 0..rounds {
        let mut lesson_loss = 0.0;
        for (question, answer) in LESSONS {
            let asked = std::time::Instant::now();
            let prompt = served(&model, &mut ctx, question)?;
            let last = *prompt.last().ok_or("an empty prompt")?;
            let tokens: Vec<i32> = std::iter::once(last).chain(model.tokenize(&format!("{answer}<|im_end|>"), false, true)?).collect();
            let labels: Vec<Label> = (0..tokens.len()).map(|i| tokens.get(i + 1).map_or(Label::Unlabelled, |&next| Label::Target(next))).collect();
            let reply = Reply { seq: 0, n_cached: prompt.len() as i32 - 1, tokens: &tokens, labels: &labels, restore: &[last] };
            let began = std::time::Instant::now();
            let mut learner = Learner::new(&mut ctx);
            let mut run = learner.begin(&shadow, Box::new(Admits), &reply).map_err(|refused| refused.refusal)?;
            while let Progress::More = run.step(&mut learner)? {}
            let finished = run.finish(&mut learner);
            trained_for += began.elapsed();
            lessons_for += asked.elapsed();
            match finished {
                Finished::Learned { loss, .. } => {
                    let loss = loss.ok_or("a learned reply reported no loss")?;
                    if round == 0 && lesson_loss == 0.0 {
                        println!("lesson 0 lesson-forward {loss:.6}");
                    }
                    lesson_loss += loss;
                }
                Finished::Unchanged { .. } => return Err(format!("round {round}: nothing committed").into()),
                Finished::Uncertain { steps, .. } => return Err(format!("round {round}: uncertain after {steps} steps").into()),
                Finished::Failed { refusal, .. } => return Err(format!("round {round}: {refusal}").into()),
                Finished::Away { .. } => return Err(format!("round {round}: ended away, and she was never saved out").into()),
            }
        }
        // the training context serves her stable weights, so the adapter as it is now is read by a context that loads it
        let so_far = scratch.join(format!("round-{round}"));
        Learner::new(&mut ctx).save_generation(&adapter, &so_far, "held-out-fixture")?;
        let taught: LoraAdapter = model.load_lora(so_far.join("adapter.gguf"))?;
        let mut reader = model.new_context(params())?;
        reader.set_loras(&[(&taught, 1.0)])?;
        let now = held_out(&model, &mut reader)?;
        println!(
            "round {round} train_s {:.3} lesson_s {:.3} lesson {:.6} held_out {now:.6} known {:.6}",
            trained_for.as_secs_f64(), lessons_for.as_secs_f64(), lesson_loss / LESSONS.len() as f64, nll(&model, &mut reader, KNOWN)?
        );
        // what reading the same adapter in the same context a second time changes: this device's own spread
        scored = Some((now, (held_out(&model, &mut reader)? - now).abs()));
    }
    // the training context decodes with her stable weights: the negative control, and never what she learned
    println!("held_out stable_context {:.6}", held_out(&model, &mut ctx)?);
    let (scored, spread) = scored.ok_or("no round was taught, so there is nothing to compare")?;
    let within = 2.0 * spread + 1e-6; // both sides of a comparison carry the spread; 1e-6 is what the lines above print to

    let generation = scratch.join("generation");
    let steps = Learner::new(&mut ctx).save_generation(&adapter, &generation, "held-out-fixture")?;
    drop(ctx);
    let reloaded: LoraAdapter = model.load_lora(generation.join("adapter.gguf"))?;
    let mut again = model.new_context(params())?;
    again.set_loras(&[(&reloaded, 1.0)])?;
    let reread = held_out(&model, &mut again)?;
    println!("held_out reloaded {reread:.6} steps {steps} tolerance {within:.2e}");
    same("reloaded", scored, reread, within)?;
    again.clear_loras()?;
    println!("held_out base {:.6}", held_out(&model, &mut again)?);
    drop(again);
    drop((reloaded, shadow, adapter));
    drop(model);
    let saved = generation.join("adapter.gguf");
    println!("adapter bytes {} sha256 {}", std::fs::metadata(&saved)?.len(), sha256(&saved)?);
    let status = std::process::Command::new(std::env::current_exe()?).arg("cold").arg(&path).arg(n_gpu_layers.to_string()).arg(&saved).arg(scored.to_string()).arg(within.to_string()).status()?;
    if !status.success() {
        return Err(format!("the cold reload ended {status}").into());
    }
    std::fs::remove_dir_all(&scratch)?;
    Ok(())
}

/// What was saved is what was scored, or the run fails.
fn same(what: &str, scored: f64, now: f64, within: f64) -> Result<(), Failure> {
    if (scored - now).abs() <= within { Ok(()) } else { Err(format!("the {what} adapter scores {now:.6}, it was saved at {scored:.6} (tolerance {within:.2e})").into()) }
}

/// The blocks the fresh adapter at `path` has a tensor on, read from the names in its file. A depth asks for the last N
/// blocks and gets those of them that have a target: on a hybrid, the last four may hold one.
fn adapted_blocks(path: &Path) -> Result<std::collections::BTreeSet<u32>, Failure> {
    let file = std::fs::read(path)?;
    let named = file.windows(4).enumerate().filter(|(_, at)| *at == b"blk.").filter_map(|(at, _)| {
        let digits: String = file[at + 4..].iter().take_while(|byte| byte.is_ascii_digit()).map(|byte| char::from(*byte)).collect();
        digits.parse().ok()
    });
    Ok(named.collect())
}

/// A question as these models are asked one with thinking off: their template closes an empty thought first. Without it
/// the first answer token is scored where a thought was due, and what a base knows reads as unknown.
fn chat(question: &str) -> String {
    format!("<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n")
}

/// The prompt, with all but its last token decoded into sequence 0: the served prefix a reply's lesson starts
/// from. The last token is the reply's first, so a model with recurrent state (Qwen4) ends exactly at the
/// prefix, as `llama_opt_learn` requires of it.
fn served(model: &Model, ctx: &mut Context<'_>, question: &str) -> Result<Vec<i32>, Failure> {
    let prompt = model.tokenize(&chat(question), true, true)?;
    let prefix = prompt.len().checked_sub(1).ok_or("an empty prompt")?;
    ctx.memory_clear(true);
    let mut batch = Batch::allocated(prefix as i32, 1);
    for (i, &token) in prompt[..prefix].iter().enumerate() {
        batch.push(token, Pos::at(i as u16), &[0], i + 1 == prefix);
    }
    ctx.decode(&batch)?;
    Ok(prompt)
}

/// Mean negative log-likelihood, in nats per answer token, of every held-out answer given its prompt.
fn held_out(model: &Model, ctx: &mut Context<'_>) -> Result<f64, Failure> {
    nll(model, ctx, HELD_OUT)
}

/// Mean negative log-likelihood, in nats per answer token, of each pair's answer given its prompt, as served.
fn nll(model: &Model, ctx: &mut Context<'_>, pairs: &[(&str, &str)]) -> Result<f64, Failure> {
    let (mut total, mut count) = (0.0f64, 0usize);
    for (question, answer) in pairs {
        let prompt = model.tokenize(&chat(question), true, true)?;
        let answer = model.tokenize(&format!("{answer}<|im_end|>"), false, true)?;
        let all: Vec<i32> = prompt.iter().chain(&answer).copied().collect();
        ctx.memory_clear(true);
        let mut batch = Batch::allocated(all.len() as i32, 1);
        for (i, &token) in all.iter().enumerate() {
            batch.push(token, Pos::at(i as u16), &[0], i + 1 >= prompt.len() && i + 1 < all.len());
        }
        ctx.decode(&batch)?;
        for (k, &target) in answer.iter().enumerate() {
            let logits = ctx.logits_ith((prompt.len() - 1 + k) as i32);
            let top = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max) as f64;
            let log_sum = top + logits.iter().map(|&logit| (logit as f64 - top).exp()).sum::<f64>().ln();
            total += log_sum - logits[target as usize] as f64;
            count += 1;
        }
    }
    ctx.memory_clear(true);
    Ok(total / count as f64)
}

fn sha256(path: &Path) -> Result<String, Failure> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut block)?;
        if read == 0 { break; }
        hasher.update(&block[..read]);
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Every file of the model `first` names: `first` alone, or each `-NNNNN-of-MMMMM.gguf` beside it.
fn shards(first: &Path) -> Result<Vec<PathBuf>, Failure> {
    let name = first.file_name().and_then(|name| name.to_str()).ok_or("a model file name in UTF-8")?;
    let Some((head, count)) = name.strip_suffix(".gguf").and_then(|stem| stem.rsplit_once("-of-")) else { return Ok(vec![first.to_owned()]) };
    let Some((prefix, _)) = head.rsplit_once('-') else { return Ok(vec![first.to_owned()]) };
    let total: u32 = count.parse()?;
    Ok((1..=total).map(|index| first.with_file_name(format!("{prefix}-{index:05}-of-{count}.gguf"))).collect())
}
