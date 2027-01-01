use super::*;

/// What she answered, and why nothing could grade it.
pub(super) struct Ungraded {
    pub(super) answer: String,
    pub(super) reason: String,
}

/// The faults of a pass that were not hers, and why the first one was.
#[derive(Default)]
pub(super) struct Faults {
    pub(super) count: u32,
    pub(super) first: Option<String>,
}

impl Faults {
    pub(super) fn add(&mut self, why: &str) {
        self.count += 1;
        self.first.get_or_insert_with(|| why.to_owned());
    }

    /// `task`'s grader could not run: its row says so, and no lesson is taught of it.
    pub(super) fn void(&mut self, task: &EvalTask, settled: &crate::cognition::act_observe::SettleOutcome, ungraded: Ungraded) -> EvalTaskResult {
        let Ungraded { answer, reason } = ungraded;
        continuum_base::probe!(
            class = "eval.task.infra_fault",
            task = %task.id,
            cause = %reason,
            "the grader could not run: the task is void, not a scored miss, not taught"
        );
        let m = &settled.metrics;
        let grade = format!("infra (the grader could not run, NOT a wrong answer): {reason}");
        self.add(&reason);
        EvalTaskResult {
            id: task.id.clone(),
            ok: false,
            grade,
            acts: settled.acts as u32, // as: a turn's acts
            answer,
            latency_ms: m.latency_ms,
            output_tokens: m.output_tokens,
            tokens_per_second: m.tokens_per_second(),
            decode_tokens_per_second: m.decode_tokens_per_second(),
            cache_hit_rate: m.cache_hit_rate(),
            prefill_ms: m.prefill_ms,
            decode_ms: m.decode_ms,
        }
    }
}

/// The Proctored Exam Session verdict: does a completed pass constitute a trustworthy
/// score, or did the serving lane die mid-exam? ≥1 unrecoverable infra fault ⇒ the run is
/// VOID and reported [`InfraUnavailable`] (never a fake `pass_rate: 0.0`). Pure so the
/// fault-injection test pins it directly, and ONE place decides void-ness for every render
/// site. [[proctored-exam-session-dependable-benchmark]]
pub(super) fn infra_verdict(outcome: &PassOutcome) -> Option<InfraUnavailable> {
    // a fault is always counted with its reason (`Faults::add`), so the first one's reason is what says there was one
    outcome.infra_reason.as_ref().map(|reason| InfraUnavailable {
        reason: reason.clone(),
        tasks_attempted: outcome.results.len() as u32,
        infra_faults: outcome.infra_faults,
    })
}

/// How many times a task that INFRA-FAULTED (the model call itself failed, not a wrong
/// answer) is re-verified and retried before it counts as unrecoverable. This is the
/// bounded recovery a transient lane bounce (grow-back relaunch, brief not-ready) gets —
/// distinct from `max_acts` (the persona's OWN act→observe budget) and MAX_FAIL_RETRIES
/// (agentic recovery from a WRONG answer). 3 covers a full not-ready→relaunch→ready cycle
/// without letting a genuinely-dead lane spin the exam forever.
pub(super) const INFRA_FAULT_RETRIES: u32 = 3;

/// Bound for a between-attempt lane re-verify. A grow-back relaunch or a #175 self-heal
/// respawn brings the lane back within tens of seconds; this waits out that window before
/// spending a retry, and its expiry (lane still not snapshot-ready) is itself the signal
/// the fault is unrecoverable. Generous vs a warm lane's instant readiness; it only ever
/// elapses on a genuinely down lane.
pub(super) const LANE_REVERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

/// Re-verify that the live serving lane is READY to decode before retrying an infra-faulted
/// task. Returns the ready snapshot's active model, or `None` if the lane never returned to
/// ready within [`LANE_REVERIFY_TIMEOUT`] (⇒ the fault is unrecoverable). Snapshot-ready is
/// the cheap gate; the retried TASK is itself the real decode proof (a genuine generation),
/// so this is not status-optimism — a lane that answers ready but can't decode simply
/// infra-faults again on the retry and exhausts the budget. Slice A upgrades this to a
/// decode smoke-probe at ACQUIRE time; Slice B verifies via the real task attempt.
pub(super) async fn reverify_lane() -> Option<String> {
    crate::inference::serving_state::await_ready_serving(LANE_REVERIFY_TIMEOUT)
        .await
        .and_then(|s| s.active_model)
}
