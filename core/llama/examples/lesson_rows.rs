//! How many labelled rows should one optimizer step learn from? Learning in place labels the newest rows of a prefill
//! step and commits at that step, so most commits learn from one row (M5, 2026-12-17: 62 of 108). Each arm here reads the
//! same text in the same decodes, labels the same rows, and starts from the same weights and empty moments, through the
//! live path (`select`, `open_lesson`, `push_labelled`). Only the rows per commit and the learning rate differ. What
//! each arm learned is then scored three ways: on the very rows it was labelled with (`learned`: did the steps take at
//! all), on rows of the same text no label touched, halfway between them (`beside`), and on text no arm read.
//! One line per number, so two runs compare by diff.
//! Run: cargo run -p llama --release --features metal --example lesson_rows -- <model.gguf> <train.txt> <rows> <read> <rows_per_commit:learning_rate,...> <held_out.txt>...
//! e.g. ... -- base.gguf train.txt 256 64 1:1e-4,64:1e-4,64:8e-4 near.txt far.txt

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use llama::{
    Batch, Context, ContextParams, FreshGeometry, Label, LabelledRow, Learner, LoraAdapter, Model, ModelParams, Optimizer, OptimizerLease, PoolingType, Pos, Purpose,
    Shadow, Slot, Walk, WeightLoad,
};

type Failure = Box<dyn std::error::Error>;

/// The learner policy's shape (`continuum-genome` `learn_policy`'s defaults), so an arm moves what a resident's shadow moves.
const RANK: u32 = 8;
const ALPHA: f32 = 16.0;
const TARGETS: [&str; 2] = ["attn_q", "attn_v"];
const SEED: u32 = 42;
/// Tokens scored of each held-out text, and the rows of one scoring decode (each row returns a whole vocabulary).
const SCORED: usize = 2048;
const SCORED_AT_ONCE: usize = 256;

struct Admits;
impl OptimizerLease for Admits {
    fn admit(&self, _: Slot, _: u64) -> bool { true }
    fn release(&self, _: Slot, _: u64) {}
}

/// Tokens, and which of their rows are scored on the token after them.
struct Scored {
    name: String,
    tokens: Vec<i32>,
    rows: Vec<usize>,
}

/// One arm: the rows each optimizer step learns from, and its rate.
struct Arm {
    per_commit: NonZeroU32,
    learning_rate: f32,
}

impl std::str::FromStr for Arm {
    type Err = Failure;
    fn from_str(arm: &str) -> Result<Self, Failure> {
        let (rows, rate) = arm.split_once(':').ok_or_else(|| format!("an arm is <rows_per_commit>:<learning_rate>, not {arm}"))?;
        Ok(Self { per_commit: rows.parse()?, learning_rate: rate.parse()? })
    }
}

fn main() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, train, rows, read, arms, held_out @ ..] = args.as_slice() else {
        return Err("usage: lesson_rows <model.gguf> <train.txt> <rows> <read> <rows_per_commit:learning_rate,...> <held_out.txt>...".into());
    };
    let (rows, read): (usize, usize) = (rows.parse()?, read.parse()?);
    let arms: Vec<Arm> = arms.split(',').map(str::parse).collect::<Result<_, _>>()?;
    for arm in &arms {
        if rows % arm.per_commit.get() as usize != 0 {
            return Err(format!("{rows} rows do not divide into commits of {}", arm.per_commit).into());
        }
    }
    let model = Model::load(Path::new(model), ModelParams { n_gpu_layers: -1, load: WeightLoad::ByDevice, purpose: Purpose::Learns })?;
    let text = model.tokenize(&std::fs::read_to_string(train)?, false, false)?;
    // each read's newest row is labelled with the token after it
    let lesson = text.get(..rows * read + 1).ok_or_else(|| format!("{train} holds {} tokens, and {rows} reads of {read} need one more than {}", text.len(), rows * read))?;
    let mut texts = vec![
        Scored { name: "learned".into(), tokens: lesson.to_vec(), rows: (1..=rows).map(|row| row * read - 1).collect() },
        Scored { name: "beside".into(), tokens: lesson.to_vec(), rows: (1..=rows).map(|row| row * read - 1 - read / 2).collect() },
    ];
    for path in held_out {
        let tokens = model.tokenize(&std::fs::read_to_string(path)?, false, false)?;
        let scored = tokens.get(..SCORED).ok_or_else(|| format!("{path} holds {} tokens, fewer than {SCORED}", tokens.len()))?;
        texts.push(Scored { name: path.clone(), tokens: scored.to_vec(), rows: (0..SCORED - 1).collect() });
    }
    println!("geometry rank {RANK} alpha {ALPHA} targets {} seed {SEED} rows {rows} read {read}", TARGETS.join(","));

    let scratch = std::env::temp_dir().join(format!("lesson-rows-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let fresh = scratch.join("fresh.gguf");
    model.write_fresh_shadow(&fresh, &FreshGeometry { rank: RANK, alpha: ALPHA, targets: &TARGETS.map(str::to_owned), seed: SEED, top_layers: 0 })?;

    let base = scores(&model, None, &texts)?;
    for (text, score) in texts.iter().zip(&base) {
        println!("base {} {:.6}", text.name, mean(score));
    }
    for (at, arm) in arms.iter().enumerate() {
        let started = std::time::Instant::now();
        let saved = scratch.join(format!("arm-{at}.gguf"));
        let steps = learn(&model, &fresh, lesson, read, arm, &saved)?;
        let name = format!("rows_per_commit {} lr {:e}", arm.per_commit, arm.learning_rate);
        println!("{name} commits {steps} seconds {}", started.elapsed().as_secs());
        let adapter = model.load_lora(&saved)?;
        for ((text, before), after) in texts.iter().zip(&base).zip(scores(&model, Some(&adapter), &texts)?) {
            let change: Vec<f64> = after.iter().zip(before).map(|(after, before)| after - before).collect();
            println!("{name} {} {:.6} change {:+.6} stderr {:.6}", text.name, mean(&after), mean(&change), stderr(&change));
        }
    }
    std::fs::remove_dir_all(&scratch)?;
    Ok(())
}

fn context(model: &Model, tokens: usize) -> Result<Context<'_>, Failure> {
    Ok(model.new_context(ContextParams { n_ctx: u32::try_from(tokens)?, pooling_type: PoolingType::None, ..ContextParams::default() })?)
}

/// Read `lesson` in decodes of `read` tokens, the newest row of each labelled, committing every `arm.per_commit` rows; the
/// adapter is written to `saved` at every commit. The optimizer steps the engine says it committed.
fn learn(model: &Model, fresh: &Path, lesson: &[i32], read: usize, arm: &Arm, saved: &PathBuf) -> Result<i64, Failure> {
    let adapter = Arc::new(model.load_shadow(fresh)?);
    let mut ctx = context(model, lesson.len())?;
    ctx.set_loras(&[(&adapter, 1.0)])?;
    let shadow = Shadow { adapter: Arc::clone(&adapter), optimizer: Optimizer::adamw(arm.learning_rate), recompute: true, walk: Walk::default(), storage: None };
    let mut learner = Learner::new(&mut ctx);
    if learner.retain_shadow(&adapter, Box::new(Admits)).is_err() {
        return Err("the shadow was not retained".into());
    }
    learner.select(&shadow)?;
    let mut batch = Batch::allocated(i32::try_from(read)?, 1);
    for row in 0..lesson.len() / read {
        if row % arm.per_commit.get() as usize == 0 {
            Learner::new(&mut ctx).open_lesson(arm.per_commit)?;
        }
        batch.clear();
        let newest = (row + 1) * read - 1;
        for i in row * read..newest {
            batch.push(lesson[i], Pos::at(0).advanced(i)?, &[0], false);
        }
        batch.push_labelled(LabelledRow { token: lesson[newest], pos: Pos::at(0).advanced(newest)?, seq: 0, label: Label::Target(lesson[newest + 1]), weight: 1.0 });
        ctx.decode(&batch)?;
        if (row + 1) % arm.per_commit.get() as usize == 0 {
            // read back at every commit (an adapter that is not all finite is refused), so a failure names its rows
            adapter.save(saved).map_err(|refused| {
                format!("the commit ending at row {row} (position {newest}, token {}, target {}): {refused}", lesson[newest], lesson[newest + 1])
            })?;
        }
    }
    let steps = Learner::new(&mut ctx).committed(&shadow);
    let asked = (lesson.len() / read) as i64 / i64::from(arm.per_commit.get());
    if steps != asked {
        return Err(format!("the engine committed {steps} steps of the {asked} this arm opened").into());
    }
    Ok(steps)
}

/// Each text's negative log-likelihood, in nats, at each of its scored rows, under `adapter` or the base alone.
fn scores(model: &Model, adapter: Option<&LoraAdapter>, texts: &[Scored]) -> Result<Vec<Vec<f64>>, Failure> {
    let deepest = texts.iter().map(|text| text.tokens.len()).max().ok_or("no text to score")?;
    let mut ctx = context(model, deepest)?;
    if let Some(adapter) = adapter {
        ctx.set_loras(&[(adapter, 1.0)])?;
    }
    let mut batch = Batch::allocated(i32::try_from(SCORED_AT_ONCE)?, 1);
    let mut all = Vec::with_capacity(texts.len());
    for text in texts {
        ctx.memory_clear(true);
        let wanted: std::collections::BTreeSet<usize> = text.rows.iter().copied().collect();
        let mut score = Vec::with_capacity(wanted.len());
        for (chunk, read) in text.tokens.chunks(SCORED_AT_ONCE).enumerate() {
            let from = chunk * SCORED_AT_ONCE;
            batch.clear();
            for (i, &token) in read.iter().enumerate() {
                batch.push(token, Pos::at(0).advanced(from + i)?, &[0], wanted.contains(&(from + i)));
            }
            ctx.decode(&batch)?;
            for &row in wanted.range(from..from + read.len()) {
                let target = *text.tokens.get(row + 1).ok_or_else(|| format!("{}: row {row} has no token after it", text.name))?;
                let logits = ctx.logits_ith(i32::try_from(row - from)?);
                let top = f64::from(logits.iter().copied().fold(f32::NEG_INFINITY, f32::max));
                let log_sum = top + logits.iter().map(|&logit| (f64::from(logit) - top).exp()).sum::<f64>().ln();
                score.push(log_sum - f64::from(logits[usize::try_from(target)?]));
            }
        }
        all.push(score);
    }
    Ok(all)
}

fn mean(of: &[f64]) -> f64 {
    of.iter().sum::<f64>() / of.len() as f64
}

/// The standard error of `of`'s mean, its tokens taken as independent.
fn stderr(of: &[f64]) -> f64 {
    let mean = mean(of);
    (of.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (of.len() as f64 - 1.0) / of.len() as f64).sqrt()
}
