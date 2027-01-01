//! One seat for an exam of her genes: a fork of her live mind on her live lane, its hands rooted in a workspace of its
//! own. Every genome sat in it meets the same base, engine, tools and memory; only the genes differ.

use super::*;
use crate::ai::types::ActiveAdapterRequest;
use crate::cognition::workspace_cycle::{EvalIsolation, WorkspaceCycle};
use crate::genome::examiner::ExamRefusal;

/// The bounds every exam of her genes sits under (32 steps per task, 3 test-output retries): the ones its earlier runs
/// were measured under, kept so scores stay comparable across runs.
const POLICY: ExamPolicy = ExamPolicy { budget: crate::cognition::act_observe::TurnBudget::Steps(32), max_retries: 3 };

/// Her lane faulted and did not come back: none of these tasks was graded.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(super) struct LaneFaulted(String);

pub(super) struct ExamSeat {
    isolation: EvalIsolation,
    cycle: WorkspaceCycle,
    world: EvalWorld,
    root: String,
    room: crate::identity::ActivityRoom,
    /// Her live lane is held steady for the sitting: no re-home relaunches it mid-task.
    _steady: crate::cognition::exam_serving::ExamServingContext,
}

impl ExamSeat {
    /// Fork `persona` where her lane serves `base`, warm, with hands in a fresh workspace.
    pub(super) async fn take(persona: Uuid, base: &str) -> Result<Self, ExamRefusal> {
        let not_now = ExamRefusal::NotNow;
        let serving = crate::inference::serving_state::await_ready_serving(crate::inference::serving_state::DEFAULT_SERVING_WAIT)
            .await
            .ok_or_else(|| not_now("no serving lane became ready".into()))?;
        if serving.active_model.as_deref() != Some(base) {
            return Err(not_now(format!("the genes' base {base} is not the model serving ({:?})", serving.active_model)));
        }
        let tag = format!("gene-exam-{}", Uuid::new_v4());
        let path = provision_ephemeral_eval_root(&tag).map_err(|e| not_now(format!("exam workspace: {e}")))?;
        let root = path.display().to_string();
        let mut world = EvalWorld::new(Some(EphemeralEvalRoot::new(path)));
        let cycle = fork_eval_cycle_waiting(&persona, || {
            crate::cognition::persona_workspace::global().fork_eval_cycle(&persona, true, Some(root.as_str()), false)
        })
        .await
        .ok_or_else(|| not_now(format!("persona {persona} is not online: no mind to fork")))?;
        let steady = acquire_exam_serving_context().await;
        if !warm_gate(&cycle).await {
            world.finish().await;
            return Err(not_now("her lane did not answer a warm probe".into()));
        }
        world.hold(crate::cognition::persona_workspace::ActingHands::of(&cycle));
        if let Err(e) = crate::cognition::persona_workspace::root_acting_workspace(&cycle, &root, &[], true).await {
            world.finish().await;
            return Err(not_now(format!("her hands did not root in the exam workspace: {e}")));
        }
        let isolation = cycle.isolate_for_eval_at(None);
        Ok(Self { isolation, cycle, world, root, room: crate::identity::ActivityRoom::mint(), _steady: steady })
    }

    /// Sit `tasks` wearing exactly `genome`, at its scales, from the same memory every time.
    pub(super) async fn sit(&self, genome: &[ActiveAdapterRequest], tasks: &[EvalTask]) -> Result<PassOutcome, LaneFaulted> {
        self.cycle.page_in(genome.to_vec());
        let out = run_pass(&self.cycle, &self.isolation, tasks, self.room, POLICY.budget, POLICY.max_retries, Some(&self.root), None).await;
        match out.infra_reason {
            Some(why) => Err(LaneFaulted(why)),
            None => Ok(out),
        }
    }

    /// End the sitting: her hands closed, then the workspace gone.
    pub(super) async fn leave(self) {
        let Self { isolation, cycle, world, .. } = self;
        drop(isolation);
        world.finish().await;
        drop(cycle);
    }
}
