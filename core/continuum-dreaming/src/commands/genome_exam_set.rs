//! `genome/exam-set`: sit the genes a mind runs, together, against her base (card 84d7c6ec). The sitting is on a fork of
//! her; nothing about her genes changes. The receipt is a row of `genome_set_exam_receipts`, written as each task is sat:
//! any client reads it as it grows, and a stop keeps what was sat.

use std::num::NonZeroU32;
use std::sync::{Arc, OnceLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::genome::examiner::set::{FrozenGene, SetExam, SetExamReceipt, SetSitting};
use crate::genome::examiner::{ExamHost, ExamRefusal, SetSaid};
use crate::orm::OrmStore;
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

/// What a sitting needs of the examiner: who sits it, and where its receipt goes.
#[derive(Clone)]
pub struct SetExams {
    host: Arc<dyn ExamHost>,
    receipts: OrmStore<SetExamReceipt>,
    /// Two sittings on one lane would each be timed by the other.
    one_at_a_time: Arc<tokio::sync::Semaphore>,
}

impl SetExams {
    pub fn new(host: Arc<dyn ExamHost>, receipts: OrmStore<SetExamReceipt>) -> Self {
        Self { host, receipts, one_at_a_time: Arc::new(tokio::sync::Semaphore::new(1)) }
    }

    /// Sit `exam`, its receipt written after each task. The receipt stands as it was last written, whatever ends it.
    async fn sit(self, id: Uuid, exam: SetExam, mut receipt: SetExamReceipt) {
        let (said, mut hears) = tokio::sync::mpsc::channel(1);
        let host = Arc::clone(&self.host);
        let sitting = tokio::spawn(async move { host.sit_set(&exam, &said).await });
        while let Some(what) = hears.recv().await {
            match what {
                SetSaid::Chosen { without_record, excluded } => (receipt.without_record, receipt.excluded) = (without_record, excluded),
                SetSaid::Sat(task) => receipt.sat.push(task),
            }
            self.keep(id, &receipt).await;
        }
        receipt.sitting = match sitting.await {
            Ok(Ok(())) => SetSitting::Finished,
            Ok(Err(ExamRefusal::NotNow(why) | ExamRefusal::Unexaminable(why))) => SetSitting::Stopped { why },
            Err(lost) => SetSitting::Stopped { why: lost.to_string() },
        };
        self.keep(id, &receipt).await;
    }

    async fn keep(&self, id: Uuid, receipt: &SetExamReceipt) {
        let kept = self.receipts.update(id, receipt).await;
        continuum_base::probe!(
            class = "genome.examiner.set",
            receipt = %id,
            persona = %receipt.persona_id,
            sat = receipt.sat.len() as u64,
            sitting = ?receipt.sitting,
            kept = kept.is_ok(),
            error = ?kept.err(),
            "a set's exam wrote its receipt"
        );
    }
}

crate::action_command! {
    /// Sit the set of genes a mind runs against her base alone, on machine-checked tasks none of them was taught, on a
    /// fork of her. Returns at once with the receipt's id; read it in `genome_set_exam_receipts` as it grows. It uses her
    /// lane for as long as it sits, and decides nothing about any gene.
    pub struct GenomeExamSet {
        /// Filled when the examiner starts.
        pub exams: Arc<OnceLock<SetExams>>,
    }
    name: "genome/exam-set",
    access: Privileged,
    params: ExamSetParams,
    output: ExamSetStarted,
    run(this, _ctx, p) => {
        let exams = this.exams.get().cloned().ok_or_else(|| CommandError::Internal("the gene examiner has not started".into()))?;
        let turn = Arc::clone(&exams.one_at_a_time)
            .try_acquire_owned()
            .map_err(|_| CommandError::Invalid("a set is being sat on this node: two would share her lane and time each other".into()))?;
        let receipt = SetExamReceipt {
            persona_id: p.persona_id,
            base_model_id: p.base_model_id.clone(),
            genes: p.genes.clone(),
            without_record: 0,
            excluded: 0,
            sat: Vec::new(),
            sitting: SetSitting::Sitting,
            began_at_ms: continuum_base::time::EpochMs::now().millis(),
        };
        let exam = SetExam {
            persona: p.persona_id,
            base_model_id: p.base_model_id,
            genes: p.genes,
            sets: p.sets,
            sets_after_frozen: p.sets_after_frozen,
            at_most: p.at_most,
        };
        let receipt_id = Uuid::new_v4();
        exams.receipts.save(receipt_id, &receipt).await.map_err(|unsaved| CommandError::Internal(unsaved.to_string()))?;
        tokio::spawn(async move {
            exams.sit(receipt_id, exam, receipt).await;
            drop(turn);
        });
        Ok(ExamSetStarted { receipt_id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genome::examiner::set::{Novelty, SetArm, TaskSat};
    use crate::genome::examiner::{ExamSitting, GeneExam};

    /// Sits two tasks, then faults or ends.
    struct TwoTasks {
        faults: bool,
    }

    #[async_trait::async_trait]
    impl ExamHost for TwoTasks {
        async fn sit(&self, _: &GeneExam) -> Result<ExamSitting, ExamRefusal> {
            Err(ExamRefusal::NotNow("this host sits sets".into()))
        }

        async fn sit_set(&self, _: &SetExam, said: &tokio::sync::mpsc::Sender<SetSaid>) -> Result<(), ExamRefusal> {
            let gone = |_| ExamRefusal::NotNow("no receipt".into());
            said.send(SetSaid::Chosen { without_record: 2, excluded: 1 }).await.map_err(gone)?;
            for task in ["a", "b"] {
                let sat = TaskSat { task: task.into(), novelty: Novelty::NotKnownSeen, passed: [(SetArm::Base, true), (SetArm::Set, false)].into() };
                said.send(SetSaid::Sat(sat)).await.map_err(gone)?;
            }
            match self.faults {
                true => Err(ExamRefusal::NotNow("the lane faulted".into())),
                false => Ok(()),
            }
        }
    }

    // what this catches: a sitting that faults late losing the tasks it had sat, or its receipt left saying it still sits.
    #[tokio::test]
    async fn the_receipt_keeps_every_task_sat_and_says_how_it_ended() {
        let (adapter, _tmp) = crate::orm::store::fresh_adapter().await;
        let receipts = OrmStore::<SetExamReceipt>::new(adapter).await.expect("test: a store");
        for faults in [false, true] {
            let exams = SetExams::new(Arc::new(TwoTasks { faults }), receipts.clone());
            let (id, persona) = (Uuid::new_v4(), Uuid::new_v4());
            let exam = SetExam {
                persona,
                base_model_id: "base".into(),
                genes: Vec::new(),
                sets: Vec::new(),
                sets_after_frozen: Vec::new(),
                at_most: NonZeroU32::MIN,
            };
            let begun = SetExamReceipt {
                persona_id: persona,
                base_model_id: "base".into(),
                genes: Vec::new(),
                without_record: 0,
                excluded: 0,
                sat: Vec::new(),
                sitting: SetSitting::Sitting,
                began_at_ms: 1,
            };
            receipts.save(id, &begun).await.expect("test: saved");
            exams.sit(id, exam, begun).await;
            let kept = receipts.find_by_id(id).await.expect("test: reads").expect("test: there");
            assert_eq!((kept.sat.len(), kept.without_record, kept.excluded), (2, 2, 1));
            assert_eq!(kept.paired(SetArm::Set, None).only_without, 2);
            assert_eq!(kept.sitting == SetSitting::Finished, !faults, "{:?}", kept.sitting);
        }
    }
}
