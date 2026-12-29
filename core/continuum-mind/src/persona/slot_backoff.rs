//! A failed seat's backoff (card 55b808b7), split out of [`super::host`] by owner: how long a
//! refused start waits ([`backoff_delay`]), which plans are still inside their wait
//! ([`filter_by_backoff_with`]), when the earliest future deadline wakes the hosting reconciler
//! ([`backoff_wake_after_with`]), and whose names re-enter the provider's draw order once past it
//! ([`due_return_names_with`]). Pure halves — every clock read happens at the caller.

use uuid::Uuid;

/// A failed seat's attempts, its name, and the instant it may be tried again. The NAME is
/// what the provider's draw skips while the seat backs off (card 55b808b7): a failed start
/// is neither drawn nor registered nor listed as here meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotBackoff {
    pub attempts: u32,
    pub agent_name: String,
    pub until_ms: u64,
    /// The deadline value already handed to the provider (Cormac on #6690): a name is
    /// announced once per deadline, not every pass while its entry stands. A new failure
    /// moves `until_ms`, and a different value announces again.
    pub announced_until_ms: u64,
}

/// Doubling from 2 s, capped at 10 min: a refused seat is tried again soon in case the
/// cause was transient (a daemon mid-restart), then rarely, and never at pass rate.
pub(crate) fn backoff_delay(attempts: u32) -> std::time::Duration {
    // derived-or-floor: cap retries at the existing ten-minute service backoff even after repeated failures.
    const MAX_RETRY_DELAY_SECS: u64 = 600;
    let seconds = if attempts > 9 { MAX_RETRY_DELAY_SECS } else { 2u64 << attempts.saturating_sub(1) };
    std::time::Duration::from_secs(seconds)
}

/// Pure half of the backoff filter. Plans whose persona is inside its backoff are dropped.
pub(crate) fn filter_by_backoff_with(
    now_ms: u64,
    map: &std::collections::HashMap<Uuid, SlotBackoff>,
    plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan>,
) -> Vec<crate::persona::spawner_module::MaterializedPersonaPlan> {
    plans
        .into_iter()
        .filter(|p| {
            map.get(&p.instance.peer_id.as_uuid())
                .map_or(true, |b| now_ms >= b.until_ms)
        })
        .collect()
}

/// Pure half of the wake computation (card 55b808b7): ms until the earliest FUTURE deadline,
/// `None` when no seat is waiting on a clock. Past deadlines are DUE — [`due_return_names_with`]'s
/// business — and must never read as "wake now", or one lapsed entry spins the reconciler at
/// full rate for the life of the process.
pub(crate) fn backoff_wake_after_with(
    now_ms: u64,
    map: &std::collections::HashMap<Uuid, SlotBackoff>,
) -> Option<u64> {
    map.values()
        .map(|b| b.until_ms)
        .filter(|until| *until > now_ms)
        .min()
        .map(|until| until - now_ms)
}

/// Pure half of the due-names computation (card 55b808b7): names PAST their deadline — what
/// the reconciler hands to the provider's returning queue so the draw yields her again. An
/// entry with no name (a failure whose registry lookup came up empty) is never due-by-name:
/// there is nothing to hand the provider.
pub(crate) fn due_return_names_with(
    now_ms: u64,
    map: &std::collections::HashMap<Uuid, SlotBackoff>,
) -> Vec<String> {
    map.values()
        .filter(|b| b.until_ms <= now_ms && !b.agent_name.is_empty())
        .map(|b| &b.agent_name) // borrow what the callee only reads; `cloned` owns the names this Vec returns
        .cloned()
        .collect()
}

