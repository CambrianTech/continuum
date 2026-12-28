//! The examiner's one seam into a mind: sit ONE gene's acceptance test on her own cognition.
//! Cognition implements it (`cognition::eval::gene_exam`) and core installs it at boot; the
//! genome never names the turn machinery. A composer that runs many genes at once meets the
//! same seam: `with` is her genome, `without` is her genome minus this one gene.

use super::set::{SetExam, TaskSat};
use super::verdict::ExamSitting;
use crate::ai::types::ActiveAdapterRequest;
use async_trait::async_trait;
use std::path::PathBuf;
use uuid::Uuid;

/// One gene to examine.
#[derive(Debug, Clone)]
pub struct GeneExam {
    pub persona: Uuid,
    /// The gene, at the scale she serves it (`a`); the without arm runs it at 0.
    pub gene: ActiveAdapterRequest,
    /// The base it was trained on: the sitting runs only on that base, live.
    pub base_model_id: String,
    /// The training job's directory, whose `request.json` names what it trained on.
    pub trained_from: Option<PathBuf>,
}

/// What a set's sitting says as it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetSaid {
    /// The tasks are chosen, before the first is sat.
    Chosen { without_record: u32, excluded: u32 },
    Sat(TaskSat),
}

/// Whoever keeps a set's receipt, told as it is sat.
#[async_trait]
pub trait SetHears: Send + Sync {
    /// False when nobody keeps it any more: the sitting ends, since nothing it finds would be kept.
    async fn hears(&self, what: SetSaid) -> bool;
}

/// Why no sitting happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExamRefusal {
    /// Not now, maybe later: she is not online, her base is not the one serving, the engine
    /// is cold or faulted mid-sitting. No receipt; the next wake tries again.
    NotNow(String),
    /// Never: no task can be proven unseen, or none is left. Receipted as unexaminable.
    Unexaminable(String),
}

#[async_trait]
pub trait ExamHost: Send + Sync + 'static {
    /// Her own turns on related tasks the gene never trained on and on unrelated tasks, each
    /// sat with the gene and without it, on the live engine, with the same base, tools,
    /// workspace and the rest of her genome.
    async fn sit(&self, exam: &GeneExam) -> Result<ExamSitting, ExamRefusal>;

    /// The set she runs against her base alone: the tasks chosen, then each task sat by every arm on one fork of her,
    /// said as it is sat. `Ok` when the last was; a refusal after some were sat leaves those said.
    async fn sit_set(&self, exam: &SetExam, said: &dyn SetHears) -> Result<(), ExamRefusal>;
}
