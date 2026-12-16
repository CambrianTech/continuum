//! `serving/replay`: synthetic minds through the node's own engine, the gate a memory or residency change passes before
//! any resident sees it (UNIFIED-PAGING, "MindStorage": "Gate before any resident, on every node a clone runs on").
//!
//! It runs on whatever this node serves: the model, window, KV type and placement its planner chose, so it needs no
//! flags on any clone (Joel, 2026-12-12: "This has to work for repo users"). Like cognition eval it takes the fleet
//! lease for its time, so residents' self-directed turns do not contend; a resident addressed directly still answers,
//! and the result says how many were quiesced. Its minds are the node's own residents' load: one per resident at the
//! context she last held (her measured working set), and two more at the largest, so together they exceed what the
//! node holds now, the case that thrashed (slice b2, 2026-12-12). Never the engine's share of its pool: with every
//! mind offered the whole window that share is the window, and a mind that starts there has no room for an act (the
//! M5, 2026-12-13: three 1.07M-token minds refused against a 1,048,576 window). Their ids are fixed, so a later run
//! resumes them warm instead of prefilling them again.
//!
//! It measures nothing itself: it returns its window, and the window's account (`vitals/window`) is the one owner of
//! what happened in it; a baseline and a candidate compare by `vitals/compare` over two replay windows.

use std::sync::Arc;
use std::time::Instant;

use continuum_base::time::EpochMs;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::ai::think::{DispatchTerms, Think, ThinkBudget};
use crate::ai::{ChatMessage, RequestId, TextGenerationRequest};
use crate::inference::in_process_engine::node_engine;
use serving_replay::synthetic::{self, SyntheticSpec};

/// What the caller states about the scenario. How many minds and how large they start is the node's, never asked.
#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/serving/ServingReplayParams.ts")]
pub struct ServingReplayParams {
    /// Acts each mind takes; every mind's act of one round is in flight at once, as residents' are.
    pub acts_per_mind: u32,
    /// Tokens each act generates.
    pub n_predict: u32,
    /// Characters each act appends to her context (her new perception), and of her reply before her next act.
    pub tail_chars: u32,
    pub reply_chars: u32,
}

/// The engine the scenario ran on, as its context measured it.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/serving/ReplayEngine.ts")]
pub struct ReplayEngine {
    pub model: String,
    /// Cells the engine's KV holds, and the sequences it holds them for.
    pub n_ctx: u32,
    pub n_seq_max: u32,
    /// Each mind's KV is viewed in place from her own mapped file (unified memory), or moved by copy.
    pub blocks_mapped: bool,
}

/// How one act ended.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/serving/ReplayAct.ts")]
pub struct ReplayAct {
    pub round: u32,
    #[ts(type = "string")]
    pub mind: Uuid,
    #[ts(type = "number")]
    pub wall_ms: u64,
    /// Prompt tokens the engine counted, when it answered.
    #[ts(optional)]
    pub input_tokens: Option<u32>,
    /// Why it did not answer, as the engine said it.
    #[ts(optional)]
    pub refused: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/serving/ServingReplayResult.ts")]
pub struct ServingReplayResult {
    pub engine: ReplayEngine,
    /// Residents whose self-directed turns were suspended for the run.
    #[ts(type = "number")]
    pub quiesced: usize,
    /// The run's window: read it with `vitals/window`, compare it with `vitals/compare`.
    #[ts(type = "number")]
    pub from_ms: u64,
    #[ts(type = "number")]
    pub to_ms: u64,
    pub acts: Vec<ReplayAct>,
}

/// Why the replay could not run.
#[derive(Debug, thiserror::Error)]
pub enum ReplayRefused {
    #[error("this node serves no in-process engine")]
    NoEngine,
    #[error("the node's engine is not serving: {0}")]
    NotServing(String),
    #[error("no residents are published, so none could be quiesced: refused, a replay beside unquiesced residents measures contention")]
    NoFleet,
    #[error("its prose could not be measured in the engine's tokens: {0}")]
    Unmeasured(Unmeasured),
    #[error("no resident has a measured context, so there is no load to replay")]
    NoResidentLoad,
}

/// Why the engine's tokens per character of synthetic prose could not be measured.
#[derive(Debug, thiserror::Error)]
pub enum Unmeasured {
    #[error("the caller stated no tail, the sample the measure is taken over")]
    NoSample,
    #[error("a calibration act was refused: {0}")]
    Refused(String),
    #[error("twice the prose read no more tokens than once ({once} and {twice})")]
    NoGrowth { once: u32, twice: u32 },
}

/// A replay mind's id: fixed by her index, so a later run resumes her.
fn mind(index: usize) -> Uuid {
    Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("continuum serving/replay mind {index}").as_bytes())
}

/// The engine's own measure of synthetic prose, in characters per token: one act of `sample` characters of prose, then
/// one of twice that (the same seed, so the longer prose extends the shorter), and the tokens between them are the
/// added prose's alone, her template's overhead counted in both. The node's own model and tokenizer decide it, never a
/// ballpark; what each mind then held is still the window's account (`vitals/window`).
async fn chars_per_token(adapter: &Arc<dyn crate::ai::AIProviderAdapter>, sample: usize) -> Result<f64, Unmeasured> {
    if sample == 0 {
        return Err(Unmeasured::NoSample);
    }
    let persona = Uuid::new_v5(&Uuid::NAMESPACE_OID, b"continuum serving/replay calibration");
    let mut read = Vec::with_capacity(2);
    for chars in [sample, 2 * sample] {
        let spec = SyntheticSpec { bases: vec![chars], acts: 1, shared_head_chars: 0, tail_chars: 0, reply_chars: 0, switch: 0.0, seed: 1, n_predict: 1 };
        let Some(act) = synthetic::build(&spec).acts.into_iter().next() else { return Err(Unmeasured::NoSample) };
        let messages: Vec<ChatMessage> = act.request.messages.iter().map(|m| ChatMessage::text(m.role.clone(), m.content.clone())).collect();
        let generation = TextGenerationRequest {
            max_tokens: Some(1),
            persona_id: Some(persona.to_string()),
            purpose: Some("serving/replay".into()),
            ..TextGenerationRequest::new(RequestId::mint(), messages)
        };
        let answered = adapter.generate_under(generation, DispatchTerms::thinking(Think::Budget(ThinkBudget(0)))).await;
        read.push((act.request.messages.iter().map(|m| m.content.len()).sum::<usize>(), answered.map_err(|refused| Unmeasured::Refused(refused.to_string()))?.usage.input_tokens));
    }
    let [(once_chars, once), (twice_chars, twice)] = [read[0], read[1]];
    match twice.checked_sub(once).filter(|grown| *grown > 0) {
        Some(grown) => Ok((twice_chars - once_chars) as f64 / f64::from(grown)),
        None => Err(Unmeasured::NoGrowth { once, twice }),
    }
}

pub async fn run(params: ServingReplayParams) -> Result<ServingReplayResult, ReplayRefused> {
    let engine = node_engine().ok_or(ReplayRefused::NoEngine)?;
    let geometry = engine.geometry().await.map_err(|refusal| ReplayRefused::NotServing(refusal.to_string()))?;
    let adapter = engine.adapter().ok_or_else(|| ReplayRefused::NotServing("its adapter is not published".into()))?;
    let lease = crate::cognition::extensions::quiesce_fleet().ok_or(ReplayRefused::NoFleet)?;
    // each resident's context as she last held it; a resident with no turn measured is no load yet
    let held: Vec<u32> = crate::cognition::working_set::global().all().into_iter().map(|(_, demand)| demand.last_tokens).filter(|tokens| *tokens > 0).collect();
    let largest = held.iter().copied().max().ok_or(ReplayRefused::NoResidentLoad)?;
    let chars_per_token = chars_per_token(&adapter, params.tail_chars as usize).await.map_err(ReplayRefused::Unmeasured)?;
    let bases: Vec<usize> = held.into_iter().chain([largest, largest]).map(|tokens| (f64::from(tokens) * chars_per_token) as usize).collect();
    let minds = bases.len();
    let spec = SyntheticSpec {
        bases,
        acts: minds * params.acts_per_mind as usize,
        shared_head_chars: 0,
        tail_chars: params.tail_chars as usize,
        reply_chars: params.reply_chars as usize,
        switch: 1.0,
        seed: 1,
        n_predict: params.n_predict,
    };
    // each mind's acts in her own order; a round is every mind's next act at once
    let mut by_mind: Vec<(serving_replay::target::MindId, Vec<serving_replay::target::ActRequest>)> = Vec::with_capacity(minds);
    for act in synthetic::build(&spec).acts {
        match by_mind.iter_mut().find(|(id, _)| *id == act.mind) {
            Some((_, acts)) => acts.push(act.request),
            None => by_mind.push((act.mind, vec![act.request])),
        }
    }
    let from_ms = EpochMs::now().millis();
    let mut acts = Vec::new();
    for round in 0..params.acts_per_mind {
        let turns = by_mind.iter().enumerate().filter_map(|(index, (_, list))| {
            let request = list.get(round as usize)?;
            let adapter = Arc::clone(&adapter);
            let messages: Vec<ChatMessage> = request.messages.iter().map(|m| ChatMessage::text(m.role.clone(), m.content.clone())).collect();
            let generation = TextGenerationRequest {
                max_tokens: Some(params.n_predict),
                persona_id: Some(mind(index).to_string()),
                purpose: Some("serving/replay".into()),
                ..TextGenerationRequest::new(RequestId::mint(), messages)
            };
            Some(async move {
                let started = Instant::now();
                let answered = adapter.generate_under(generation, DispatchTerms::thinking(Think::Budget(ThinkBudget(0)))).await;
                let wall_ms = started.elapsed().as_millis() as u64;
                match answered {
                    Ok(response) => ReplayAct { round, mind: mind(index), wall_ms, input_tokens: Some(response.usage.input_tokens), refused: None },
                    Err(refusal) => ReplayAct { round, mind: mind(index), wall_ms, input_tokens: None, refused: Some(refusal.to_string()) },
                }
            })
        });
        acts.extend(futures::future::join_all(turns).await);
    }
    let to_ms = EpochMs::now().millis();
    let quiesced = lease.count;
    drop(lease);
    Ok(ServingReplayResult {
        engine: ReplayEngine { model: adapter.default_model().to_string(), n_ctx: geometry.n_ctx, n_seq_max: geometry.n_seq_max, blocks_mapped: geometry.blocks_mapped },
        quiesced,
        from_ms,
        to_ms,
        acts,
    })
}

crate::action_command! {
    /// Synthetic minds through this node's own engine, its residents' load and two more at the largest, with
    /// the residents' self-directed turns quiesced for the run. Returns the run's window (read it with
    /// `vitals/window`; compare a baseline and a candidate with `vitals/compare`) and how each act ended.
    pub struct ServingReplay;
    name: "serving/replay",
    access: Privileged,
    effect: Changes,
    params: ServingReplayParams,
    output: ServingReplayResult,
    run(_this, _ctx, p) => {
        run(p).await.map_err(|refused| crate::sdk_codegen::CommandError::Invalid(refused.to_string()))
    }
}
