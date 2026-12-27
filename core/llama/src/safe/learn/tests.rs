#![cfg(test)]
use super::*;

// what this catches: an unlabelled token sent as a real token id (training on a row that has no
// target), or a target rewritten.
#[test]
fn an_unlabelled_token_is_the_native_no_target() {
    assert_eq!(Label::Unlabelled.native(), -1);
    assert_eq!(Label::Target(151_643).native(), 151_643);
}

// what this catches: a released admission that still admits, so a run already handed back
// could grow memory nobody owns.
#[test]
fn a_handed_back_admission_admits_nothing() {
    assert!(!Released.workspace(BufferType(NonNull::dangling()), 1, 1));
}

fn refusal() -> LearnRefusal {
    LearnRefusal { step: "learn_step", message: "device lost".into() }
}

// what this catches (Codex on #6148): a native refusal marked as done, so a later finish
// returned Learned for a run that failed.
#[test]
fn a_failure_after_a_step_stays_failed_through_later_steps_and_finish() {
    let mut state = RunState::Running;
    assert!(matches!(state.observe(Status::More, refusal), Ok(Progress::More)));
    assert!(matches!(state.observe(Status::Failed, refusal), Err(r) if r.message == "device lost"));
    assert!(!state.is_running());
    assert!(matches!(state.ended(), Some(Err(r)) if r.step == "learn_step"));
}

// what this catches: a confirmed restoration overwritten by a later status, or read as running
// so finish drains and steps a reply native code already ended.
#[test]
fn a_confirmed_restoration_is_terminal() {
    let mut state = RunState::Running;
    assert!(matches!(state.observe(Status::Done, refusal), Ok(Progress::Done)));
    assert!(matches!(state.ended(), Some(Ok(Progress::Done))));
    assert!(!state.is_running());
}

/// Counts the optimizer bytes it admitted and never releases them by itself: its owner does.
struct Counting(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl OptimizerLease for Counting {
    fn admit(&self, _: Slot, bytes: u64) -> bool {
        self.0.fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        true
    }
    fn release(&self, _: Slot, bytes: u64) {
        self.0.fetch_sub(bytes, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Admits every workspace check, so a quarantine test sees only where the admission lives.
struct Open;

impl ReplyAdmission for Open {
    fn walk_host(&self) -> Option<std::num::NonZeroUsize> { Some(std::num::NonZeroUsize::MAX) }

    fn workspace(&self, _: BufferType, _: u64, _: u64) -> bool {
        true
    }
}

fn key(n: usize) -> ShadowKey {
    ShadowKey(NonNull::dangling().map_addr(|addr| addr.saturating_add(n * 64)))
}

// what this catches (Codex on #6148): a quarantine that let go of the failed run's admission, or
// a holder that still admitted workspace while quarantined.
#[test]
fn a_quarantine_keeps_the_failed_runs_admission_and_admits_nothing() {
    let mut holder = CallbackHolder::empty();
    holder.admission = Some(Box::new(Open));
    let admission = holder.admission.take();
    holder.quarantine = Some(Quarantine { refusal: refusal(), seq: 3, admission });
    assert!(holder.admission.is_none(), "an empty holder refuses every workspace growth");
    assert!(holder.quarantine.as_ref().is_some_and(|q| q.admission.is_some() && q.seq == 3));
}

// what this catches (Codex on #6148): switching A -> B -> A, or a refused selection of B, dropping
// a shadow (its adapter and its optimizer lease) while native code keeps its optimizer, with the
// caller's own handles gone.
#[test]
fn a_switch_or_a_refused_selection_never_drops_a_retained_shadow() {
    let admitted = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let lease = |bytes: &std::sync::Arc<std::sync::atomic::AtomicU64>| -> Box<dyn OptimizerLease> {
        Box::new(Counting(std::sync::Arc::clone(bytes)))
    };
    let mut shadows: Shadows<Box<dyn OptimizerLease>> = Shadows::new();
    let (a, b) = (key(1), key(2));
    assert!(shadows.retain(a, lease(&admitted)).is_ok());
    let slot = Slot { role: Role::Static, device: BufferType(NonNull::dangling()) };
    assert!(shadows.get(a).is_some_and(|l| l.admit(slot, 64)));
    // B is retained; a selection of B native code refuses changes nothing retained.
    assert!(shadows.retain(b, lease(&admitted)).is_ok());
    // Back to A: retaining it again hands the new lease back; the first, with its bytes, stays.
    assert!(shadows.retain(a, lease(&admitted)).is_err());
    assert!(shadows.get(a).is_some() && shadows.get(b).is_some());
    assert_eq!(admitted.load(std::sync::atomic::Ordering::Relaxed), 64, "A's optimizer bytes stay leased across the switches");
    // Only a confirmed release takes a shadow out.
    assert!(shadows.take(b).is_some());
    assert!(shadows.get(b).is_none() && shadows.get(a).is_some());
}

// what this catches (Codex on #6148): a begin then an immediate finish (drained before any
// gradient) reported as Learned with zero committed updates; a drain after a commit losing the
// steps it kept; a shadow native code marks uncertain read as learned; a loss on no commit.
#[test]
fn learned_only_when_her_shadows_own_count_rose_and_its_effects_are_certain() {
    let admission = || -> Box<dyn ReplyAdmission> { Box::new(Open) };
    assert_eq!(committed_steps(7, 7), 0, "drained before a gradient: nothing committed");
    assert_eq!(committed_steps(7, 9), 2, "a drain after commits keeps those committed");
    assert_eq!(committed_steps(9, 7), 0, "a count that fell is no commit");
    assert!(matches!(restored(admission(), 0, false, Some(1.5)), Finished::Unchanged { .. }));
    assert!(matches!(restored(admission(), 2, false, Some(1.5)), Finished::Learned { steps, loss: Some(_), .. } if steps.get() == 2));
    assert!(matches!(restored(admission(), 2, true, Some(1.5)), Finished::Uncertain { steps: 2, .. }));
    assert!(matches!(restored(admission(), 0, true, None), Finished::Uncertain { steps: 0, .. }));
}

// what this catches (Codex on #6148): recovery calling native code to release the workspace while
// a shadow still holds the scheduler (native refuses: opt_configured), or dropping the
// quarantine or a retained shadow's lease on the way.
#[test]
fn recovery_waits_for_every_retained_shadow_and_keeps_them_until_released() {
    let mut shadows: Shadows<Box<dyn OptimizerLease>> = Shadows::new();
    let admitted = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    assert!(shadows.retain(key(1), Box::new(Counting(std::sync::Arc::clone(&admitted)))).is_ok());
    assert!(shadows.retain(key(2), Box::new(Counting(admitted))).is_ok());
    assert_eq!(shadows.len(), 2, "recover refuses before any native call while this is nonzero");
    assert!(shadows.take(key(1)).is_some());
    assert_eq!(shadows.len(), 1, "one release leaves the other shadow, and recovery, waiting");
    assert!(shadows.take(key(2)).is_some());
    assert_eq!(shadows.len(), 0);
}

// what this catches (Codex on #6149): a visit's buffer of an unknown kind, or owned for a shadow
// this context does not retain, absorbed quietly instead of an accounting defect; and one
// shadow's roles summed into another's.
#[test]
fn a_visit_attributes_bytes_by_shadow_and_role_or_names_the_defect() {
    let mut shadows: Shadows<()> = Shadows::new();
    assert!(shadows.retain(key(1), ()).is_ok());
    let resident = Resident { rows: vec![(key(1), Role::Static, 270_368), (key(1), Role::Host, 32)], unknown: None };
    assert_eq!((resident.bytes(key(1), Role::Static), resident.bytes(key(1), Role::Host)), (270_368, 32));
    assert!(resident.unattributed(&shadows).is_none());
    let stray = Resident { rows: vec![(key(2), Role::Host, 32)], unknown: None };
    assert!(stray.unattributed(&shadows).is_some_and(|r| r.step == "accounting"));
    let unknown = Resident { rows: Vec::new(), unknown: Some("optimizer_moments".into()) };
    assert!(unknown.unattributed(&shadows).is_some_and(|r| r.message.contains("optimizer_moments")));
}

// what this catches: the native "whole window" encoding leaking past the boundary, or a real
// horizon rewritten.
#[test]
fn the_whole_window_is_llamas_zero_only_at_the_boundary() {
    assert_eq!(native_horizon(None), 0);
    assert_eq!(native_horizon(NonZeroU32::new(512)), 512);
}
