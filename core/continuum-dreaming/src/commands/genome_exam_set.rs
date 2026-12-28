//! `genome/exam-set`: sit the genes a mind runs, together, against her base (card 84d7c6ec). The sitting is on a fork of
//! her; nothing about her genes changes. The receipt is a row of `genome_set_exam_receipts`, written as each task is sat:
//! any client reads it as it grows, and a stop keeps what was sat.

use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use continuum_base::time::EpochMs;
use continuum_flow::Qos;
use continuum_sage::component::{Component, Ctx, Inbox, Panicked, Running, Wiring};
use tokio::sync::oneshot;

use crate::genome::examiner::set::{verify, FrozenGene, NotFrozen, SetExam, SetExamReceipt, SetSitting};
use crate::genome::examiner::{ExamHost, ExamRefusal, SetHears, SetSaid};
use crate::orm::{OrmStore, OrmStoreError};
use crate::sdk_codegen::CommandError;

#[derive(Debug, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/ExamSetParams.ts")]
pub struct ExamSetParams {
    #[ts(type = "string")]
    pub persona_id: Uuid,
    /// The base the genes were trained on: it must be the one serving.
    pub base_model_id: String,
    /// The set as she runs it: each file by sha256, at the engine's scale.
    pub genes: Vec<FrozenGene>,
    /// Grader-backed task sets, by name (`humaneval-rs`, `hard-rs`).
    pub sets: Vec<String>,
    /// Task sets written after the genes were frozen.
    #[serde(default)]
    pub sets_after_frozen: Vec<String>,
    /// The most tasks to sit; each is sat once by every arm.
    pub at_most: NonZeroU32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/genome/examiner/ExamSetStarted.ts")]
pub struct ExamSetStarted {
    /// The receipt's row in `genome_set_exam_receipts`.
    #[ts(type = "string")]
    pub receipt_id: Uuid,
}

/// The part that sits sets, one at a time (two on one lane would each be timed by the other), and keeps each receipt.
pub struct SetSitter {
    host: Arc<dyn ExamHost>,
    receipts: OrmStore<SetExamReceipt>,
    sitting: Option<Sitting>,
}

struct Sitting {
    id: Uuid,
    exam: Arc<SetExam>,
    receipt: SetExamReceipt,
}

/// Why a set is not sat.
#[derive(Debug, thiserror::Error)]
pub enum NotSat {
    #[error("a set is being sat on this node: its receipt is {0}")]
    Busy(Uuid),
    #[error("its receipt could not be begun: {0}")]
    NoReceipt(#[from] OrmStoreError),
}

pub enum Sits {
    Sit(SetExam, oneshot::Sender<Result<Uuid, NotSat>>),
    /// Its genes hold the bytes they were frozen with, or not.
    Verified(Result<(), NotFrozen>),
    Said(SetSaid),
    Ended(Result<Result<(), ExamRefusal>, Panicked>),
}

impl SetSitter {
    pub fn new(host: Arc<dyn ExamHost>, receipts: OrmStore<SetExamReceipt>) -> Self {
        Self { host, receipts, sitting: None }
    }

    async fn begin(&mut self, exam: SetExam, ctx: &Ctx<Self>) -> Result<Uuid, NotSat> {
        if let Some(sitting) = &self.sitting {
            return Err(NotSat::Busy(sitting.id));
        }
        let (id, receipt) = (Uuid::new_v4(), SetExamReceipt::begun(&exam, EpochMs::now().millis()));
        self.receipts.save(id, &receipt).await?;
        let exam = Arc::new(exam);
        let genes = Arc::clone(&exam);
        ctx.off(move || verify(&genes.genes), Sits::Verified);
        self.sitting = Some(Sitting { id, exam, receipt });
        Ok(id)
    }

    /// Its genes are the frozen ones: the sitting runs apart, and says what it has here as it goes.
    fn run(&self, exam: &Arc<SetExam>, ctx: &Ctx<Self>) {
        let (host, exam, inbox) = (Arc::clone(&self.host), Arc::clone(exam), ctx.inbox());
        ctx.run(async move { host.sit_set(&exam, &Keeper(inbox)).await }, Sits::Ended);
    }

    /// Write the receipt as it now stands. One that ended is let go.
    async fn keep(&mut self) {
        let Some(Sitting { id, receipt, .. }) = &self.sitting else { return };
        let kept = self.receipts.update(*id, receipt).await;
        continuum_base::probe!(
            class = "genome.examiner.set",
            receipt = %id,
            persona = %receipt.persona_id,
            sat = receipt.sat.len() as u64,
            sitting = ?receipt.sitting,
            error = ?kept.err(),
            "a set's exam wrote its receipt"
        );
        if receipt.sitting != SetSitting::Sitting {
            self.sitting = None;
        }
    }

    async fn ends(&mut self, how: SetSitting) {
        if let Some(sitting) = &mut self.sitting {
            sitting.receipt.sitting = how;
        }
        self.keep().await;
    }
}

/// The sitter's own ear for a sitting that runs apart from it.
struct Keeper(Option<Inbox<Sits>>);

#[async_trait::async_trait]
impl SetHears for Keeper {
    async fn hears(&self, what: SetSaid) -> bool {
        match &self.0 {
            Some(inbox) => inbox.send(Sits::Said(what)).await,
            None => false,
        }
    }
}

impl Component for SetSitter {
    type Input = Sits;
    const NAME: &'static str = "genome.set_sitter";
    const QOS: Qos = Qos::Background;

    fn wire(&self, _: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, input: Sits, ctx: &mut Ctx<Self>) {
        match input {
            Sits::Sit(exam, answer) => {
                let begun = self.begin(exam, ctx).await;
                drop(answer.send(begun)); // whoever asked may have gone: the receipt is there to be read
            }
            Sits::Verified(Ok(())) => {
                if let Some(sitting) = &self.sitting {
                    self.run(&sitting.exam, ctx);
                }
            }
            Sits::Verified(Err(why)) => self.ends(SetSitting::Stopped { why: why.to_string() }).await,
            Sits::Said(what) => {
                if let Some(Sitting { receipt, .. }) = &mut self.sitting {
                    receipt.takes(what);
                }
                self.keep().await;
            }
            Sits::Ended(Ok(Ok(()))) => self.ends(SetSitting::Finished).await,
            Sits::Ended(Ok(Err(ExamRefusal::NotNow(why) | ExamRefusal::Unexaminable(why)))) => self.ends(SetSitting::Stopped { why }).await,
            Sits::Ended(Err(Panicked)) => self.ends(SetSitting::Stopped { why: "the sitting panicked".into() }).await,
        }
    }
}

crate::action_command! {
    /// Sit the set of genes a mind runs against her base alone, on machine-checked tasks none of them was taught, on a
    /// fork of her. Returns at once with the receipt's id; read it in `genome_set_exam_receipts` as it grows. It uses her
    /// lane for as long as it sits, and decides nothing about any gene.
    pub struct GenomeExamSet {
        /// Filled when the examiner starts.
        pub sitter: Arc<OnceLock<Running<SetSitter>>>,
    }
    name: "genome/exam-set",
    access: Privileged,
    params: ExamSetParams,
    output: ExamSetStarted,
    run(this, _ctx, p) => {
        let stopped = || CommandError::Internal("the gene examiner is not running".into());
        let sitter = this.sitter.get().ok_or_else(stopped)?.teller();
        let ExamSetParams { persona_id: persona, base_model_id, genes, sets, sets_after_frozen, at_most } = p;
        let (answer, begun) = oneshot::channel();
        if !sitter.tell(Sits::Sit(SetExam { persona, base_model_id, genes, sets, sets_after_frozen, at_most }, answer)).await {
            return Err(stopped());
        }
        match begun.await {
            Ok(Ok(receipt_id)) => Ok(ExamSetStarted { receipt_id }),
            Ok(Err(not_sat)) => Err(CommandError::Invalid(not_sat.to_string())),
            Err(_) => Err(stopped()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genome::examiner::set::{Novelty, SetArm, TaskSat};
    use crate::genome::examiner::{ExamSitting, GeneExam};
    use continuum_flow::dataflow::OwnerId;
    use continuum_sage::component::{start, Teller};

    /// Sits two tasks, then faults or ends.
    struct TwoTasks {
        faults: bool,
    }

    #[async_trait::async_trait]
    impl ExamHost for TwoTasks {
        async fn sit(&self, _: &GeneExam) -> Result<ExamSitting, ExamRefusal> {
            Err(ExamRefusal::NotNow("this host sits sets".into()))
        }

        async fn sit_set(&self, _: &SetExam, said: &dyn SetHears) -> Result<(), ExamRefusal> {
            let mut heard = said.hears(SetSaid::Chosen { without_record: 2, excluded: 1 }).await;
            for task in ["a", "b"] {
                let passed = [(SetArm::Base, true), (SetArm::Set, false)].into();
                heard &= said.hears(SetSaid::Sat(TaskSat { task: task.into(), novelty: Novelty::NotKnownSeen, passed })).await;
            }
            match self.faults || !heard {
                true => Err(ExamRefusal::NotNow("the lane faulted".into())),
                false => Ok(()),
            }
        }
    }

    /// Sit `exam` and wait for its receipt to say it ended.
    async fn sat(sitter: &Teller<SetSitter>, receipts: &OrmStore<SetExamReceipt>, exam: SetExam) -> SetExamReceipt {
        let (answer, begun) = oneshot::channel();
        assert!(sitter.tell(Sits::Sit(exam, answer)).await);
        let id = begun.await.expect("test: answered").expect("test: begun");
        loop {
            let kept = receipts.find_by_id(id).await.expect("test: reads").expect("test: begun before it is answered");
            if kept.sitting != SetSitting::Sitting {
                return kept;
            }
            tokio::task::yield_now().await;
        }
    }

    // what this catches: a sitting that faults late losing the tasks it had sat, or its receipt left saying it still sits;
    // a set of other bytes sat all the same; and a sitter that sits no other after one that failed.
    #[tokio::test]
    async fn the_receipt_keeps_every_task_sat_and_says_how_it_ended() {
        let (adapter, tmp) = crate::orm::store::fresh_adapter().await;
        let receipts = OrmStore::<SetExamReceipt>::new(adapter).await.expect("test: a store");
        let path = tmp.path().join("gene.gguf");
        std::fs::write(&path, b"abc").expect("test: a file");
        let set = |sha256: &str| SetExam {
            persona: Uuid::new_v4(),
            base_model_id: "base".into(),
            genes: vec![FrozenGene { path: path.clone(), sha256: sha256.into(), scale: 0.5, unplaced: false, trained_from: None }],
            sets: Vec::new(),
            sets_after_frozen: Vec::new(),
            at_most: NonZeroU32::MIN,
        };
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        for faults in [false, true] {
            let bus = continuum_sage::component::Bus::new();
            let kept = receipts.clone();
            let running = start(SetSitter::new(Arc::new(TwoTasks { faults }), kept), &bus, OwnerId(Uuid::nil()), 0);
            let other = sat(&running.teller(), &receipts, set("00")).await;
            assert!(matches!(other.sitting, SetSitting::Stopped { .. }) && other.sat.is_empty(), "{:?}", other.sitting);
            let kept = sat(&running.teller(), &receipts, set(ABC)).await;
            assert_eq!((kept.sat.len(), kept.without_record, kept.excluded), (2, 2, 1));
            assert_eq!(kept.paired(SetArm::Set, None).only_without, 2);
            assert_eq!(kept.sitting == SetSitting::Finished, !faults, "{:?}", kept.sitting);
        }
    }
}
