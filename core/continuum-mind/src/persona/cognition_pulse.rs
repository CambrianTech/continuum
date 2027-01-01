//! Claim activity: recent cognition and card-scoped command execution.
//!
//! Exists to make the claim heartbeat HONEST. The renewal loop in
//! `airc_runtime.rs` was bound to the presence pump — "her work stays hers
//! while she breathes" — which fixed the #331 lapse-while-working incident by
//! overcorrecting into lease-immortality-while-idle: a citizen whose cognition
//! had been silent for HOURS still renewed every minute, so a stalled round
//! read as "actively held" forever and the lapsed-claim sweeper
//! (`benchmark_grade`) could never recover her finished artifact (glass-boxed
//! 2026-08-16: 600/600 inbound events filtered non-turn, zero `turn.start`,
//! three leases renewing on the minute, three written artifacts ungraded).
//!
//! The honest predicate is the renewal comment's own words — "the substrate
//! observes that she is WORKING" — a recent turn or execution against her
//! acting card, never merely a live process. A turn deferred on serving pressure still
//! counts: she is trying to think; starving her of a lease for the governor's
//! failure would be #384-class unfairness.
//!
//! This module owns the evidence consumed by the existing heartbeat task.
//! The service loop and `agent/solve` stamp cognition; the common command
//! dispatcher holds card-scoped execution guards, including background work.
//!
//! Writers stamp on WORK ACTUALLY HAPPENING. That is the whole contract,
//! and the reason there is no spawn/boot/presence writer — see `touch`.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use uuid::Uuid;

fn pulse() -> &'static Mutex<HashMap<Uuid, u64>> {
    static PULSE: OnceLock<Mutex<HashMap<Uuid, u64>>> = OnceLock::new();
    PULSE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Stamp "she is thinking NOW". Called at every service-loop turn start, and
/// on each tick of a live `agent/solve` drive (a running solve IS cognition,
/// and produces no airc turn — #425).
///
/// THERE IS DELIBERATELY NO SPAWN STAMP, and this doc used to claim one.
/// A birth stamp lived in `airc_runtime.rs` and was REMOVED on purpose: it
/// re-armed a full lease-length of "earned" renewals on every core restart, so
/// the renewal loop resurrected already-lapsed claims faster than the 180s
/// sweeper could observe them, and an entire overnight round (2026-08-16) sat
/// "actively held" with zero turns. The removal site carries the full account
/// — see the `NO birth stamp` comment above the heartbeat task. Read it before
/// adding any caller that stamps on a lifecycle event rather than on work.
///
/// (Corrected 2026-08-21, after this stale sentence talked me into re-adding
/// exactly the stamp that had been deleted. A doc describing a writer that no
/// longer exists reads identically to missing wiring.)
pub fn touch(persona_id: Uuid, now_ms: u64) {
    if let Ok(mut map) = pulse().lock() {
        map.insert(persona_id, now_ms);
    }
}

/// Stamp from disk evidence at boot (card a83f3ad1, gap B of 1fc73f18): what her
/// checkouts still know about work the process she just died had been doing. The caller
/// computes it — one bounded HEAD-commit read per recorded held claim, keeping only commits
/// inside one lease-length of boot ([`crate::persona::bootstrap_grace`]; a lifecycle stamp in
/// disguise would be exactly what this module exists to prevent). Lands only if nothing has
/// stamped her yet in this process: an already-stamped pulse means she is thinking here now,
/// and that reading beats disk evidence.
pub fn touch_from_evidence(persona_id: Uuid, ts_ms: u64) {
    if let Ok(mut map) = pulse().lock() {
        map.entry(persona_id).or_insert(ts_ms);
    }
}

/// Whether her COGNITION LOOP is running right now: a different fact from recent work.
/// A resting citizen has a live loop and no recent turn; a citizen whose loop exited has
/// neither, yet her airc runtime kept beaconing "ready" every minute (Kimi after the 5090
/// rehost, 2026-09-28, card 7524aa5b: 50 minutes ready, deaf to directed messages). The loop
/// holds a [`LoopGuard`] for its whole life; the presence heartbeat reads [`loop_running`].
/// This is a lifecycle fact, and deliberately NOT a [`touch`]: it never earns a renewal.
pub fn enter_loop(persona_id: Uuid) -> LoopGuard {
    if let Ok(mut loops) = loops().lock() {
        *loops.entry(persona_id).or_insert(0) += 1;
    }
    LoopGuard(persona_id)
}

/// Is a cognition loop running for her in this process?
pub fn loop_running(persona_id: Uuid) -> bool {
    loops().lock().map(|loops| loops.get(&persona_id).is_some_and(|n| *n > 0)).unwrap_or(false) // a poisoned map cannot vouch for her: not running, said as such
}

/// Held by a running cognition loop; dropping it (a return, an error, a panic unwinding)
/// ends the claim that she is thinking.
#[must_use = "the loop is running only while the guard is held"]
pub struct LoopGuard(Uuid);

impl Drop for LoopGuard {
    fn drop(&mut self) {
        if let Ok(mut loops) = loops().lock() {
            if let Some(n) = loops.get_mut(&self.0) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    loops.remove(&self.0);
                }
            }
        }
    }
}

fn loops() -> &'static Mutex<HashMap<Uuid, u32>> {
    static LOOPS: OnceLock<Mutex<HashMap<Uuid, u32>>> = OnceLock::new();
    LOOPS.get_or_init(Default::default)
}

/// Milliseconds since her last stamped cognition. `None` = never stamped in
/// this process — callers decide the posture; the renewal gate treats it as
/// NOT earned (an unstamped persona renewing forever is the exact lie this
/// module exists to end).
///
/// `None` is therefore the EXPECTED reading for a freshly-booted citizen who
/// has not yet thought, and her holds lapsing within one TTL of boot is the
/// designed outcome, not a bug: she can re-claim, and the sweeper grades any
/// artifact she left behind. Do not "fix" it with a lifecycle stamp.
pub fn idle_ms(persona_id: Uuid, now_ms: u64) -> Option<u64> {
    pulse()
        .lock()
        .ok()
        .and_then(|map| map.get(&persona_id).copied())
        .map(|last| now_ms.saturating_sub(last))
}

/// Work evidence is scoped to the card captured when a command starts. The
/// command dispatcher owns the guard across foreground and background execution;
/// cancellation drops it, so process presence never masquerades as active work.
#[derive(Default)]
struct WorkPulse {
    active: usize,
    completed_at: Option<u64>,
}

fn work_pulses() -> &'static Mutex<HashMap<(Uuid, Uuid), WorkPulse>> {
    static WORK: OnceLock<Mutex<HashMap<(Uuid, Uuid), WorkPulse>>> = OnceLock::new();
    WORK.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) struct CommandWork {
    key: (Uuid, Uuid),
    active: bool,
}

impl CommandWork {
    /// The card THIS call works: the one its own hands are bound to (a card claim's), never
    /// her current focus, which a later turn may have moved (Astra on #5026). A call in her
    /// default hands works no card.
    pub(crate) fn capture(caller: &crate::routing::CallerIdentity) -> Option<Self> {
        let persona = caller.peer_id.as_uuid();
        let card = crate::cognition::persona_workspace::acting_card_in(persona, Some(caller.hands?))?;
        Some(Self {
            key: (persona, card),
            active: false,
        })
    }

    pub(crate) fn begin(mut self) -> Self {
        let mut work = work_pulses().lock().unwrap_or_else(|e| e.into_inner()); // Poison recovery preserves the existing evidence map; it never invents a pulse or completion.
        work.entry(self.key).or_default().active += 1;
        self.active = true;
        self
    }

    pub(crate) fn completed(&self, now_ms: u64) {
        let mut work = work_pulses().lock().unwrap_or_else(|e| e.into_inner()); // Poison recovery preserves the existing evidence map; it never invents a pulse or completion.
        if let Some(pulse) = work.get_mut(&self.key) {
            pulse.completed_at = Some(now_ms);
        }
        // Keep only evidence that can still earn renewal. Active commands retain
        // their entry regardless of duration; no fabricated completion on drop.
        work.retain(|_, p| {
            p.active > 0
                || p.completed_at.is_some_and(|t| {
                    now_ms.saturating_sub(t) <= crate::cognition::card_facts::DEFAULT_CLAIM_TTL_MS
                })
        });
    }
}

/// The pulse's per-card work accounting as a dispatch hook: a call in a card claim's hands
/// counts as work on that card while it runs, and its success is the evidence a claim renewal
/// reads. Installed at boot.
pub struct CardWorkPulse;

struct Working(parking_lot::Mutex<Option<CommandWork>>);

impl crate::runtime::dispatch_hook::DispatchScope for Working {
    fn allowed(&self) {
        let mut slot = self.0.lock();
        *slot = slot.take().map(CommandWork::begin);
    }

    fn succeeded(&self) {
        if let Some(work) = self.0.lock().as_ref() {
            work.completed(continuum_base::time::EpochMs::now().millis());
        }
    }
}

impl crate::runtime::dispatch_hook::DispatchHook for CardWorkPulse {
    fn name(&self) -> &'static str {
        "card_work_pulse"
    }

    fn enter(
        &self,
        caller: Option<&crate::routing::CallerIdentity>,
    ) -> Result<Option<std::sync::Arc<dyn crate::runtime::dispatch_hook::DispatchScope>>, String> {
        Ok(caller
            .and_then(CommandWork::capture)
            .map(|work| std::sync::Arc::new(Working(parking_lot::Mutex::new(Some(work)))) as _))
    }
}

impl Drop for CommandWork {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut work = work_pulses().lock().unwrap_or_else(|e| e.into_inner()); // Poison recovery preserves the existing evidence map; it never invents a pulse or completion.
        if let Some(pulse) = work.get_mut(&self.key) {
            pulse.active = pulse.active.saturating_sub(1);
            if pulse.active == 0 && pulse.completed_at.is_none() {
                work.remove(&self.key);
            }
        }
    }
}

/// An individual claim uses its own work evidence, plus the existing thinking
/// pulse. `None` asks whether ANY work can justify entering the renewal pass.
pub fn work_idle_ms(persona: Uuid, card: Option<Uuid>, now_ms: u64) -> Option<u64> {
    let thinking = idle_ms(persona, now_ms);
    let work = work_pulses().lock().unwrap_or_else(|e| e.into_inner()); // Poison recovery preserves the existing evidence map; it never invents a pulse or completion.
    thinking
        .into_iter()
        .chain(work.iter().filter_map(|((who, which), p)| {
            if *who != persona || card.is_some_and(|c| c != *which) {
                return None;
            }
            if p.active > 0 {
                Some(0)
            } else {
                p.completed_at.map(|t| now_ms.saturating_sub(t))
            }
        }))
        .min()
}

/// THE renewal contract, pure for the test: a claim renewal is earned only by
/// cognition within one lease-length. Silence longer than the lease means the
/// hold lapses naturally — which is recoverable (she can re-claim, #2286) and
/// productive (the lapsed-claim sweeper grades any artifact she left behind).
pub fn renewal_earned(idle: Option<u64>, ttl_ms: u64) -> bool {
    matches!(idle, Some(ms) if ms <= ttl_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_base::time::EpochMs;

    // what this catches (card 7524aa5b): a citizen reading as running after her loop
    // exited (Kimi, 2026-09-28: fifty minutes of "ready" beacons from a dead loop). The guard
    // is the claim; dropping it, including by an error return, ends it; two overlapping loops
    // (a restart racing the old one) count as running until both end.
    #[test]
    fn the_loop_is_running_only_while_its_guard_is_held() {
        let persona = Uuid::new_v4();
        assert!(!loop_running(persona));
        let first = enter_loop(persona);
        assert!(loop_running(persona));
        let second = enter_loop(persona);
        drop(first);
        assert!(loop_running(persona), "the overlapping loop still runs");
        drop(second);
        assert!(!loop_running(persona), "no loop: she is not thinking, whatever the runtime says");
        let ended_by_error = || -> Result<(), ()> {
            let _live = enter_loop(persona);
            Err(())
        };
        assert!(ended_by_error().is_err());
        assert!(!loop_running(persona), "an error return releases the claim");
    }

    // Regression 1fc73f18: active work outlives a turn-start stamp; cancellation
    // and failure do not mint completion, and card A cannot renew card B.
    #[test]
    fn command_work_protects_only_its_card_and_ends_on_drop() {
        let persona = Uuid::new_v4();
        let (card, other) = (Uuid::new_v4(), Uuid::new_v4());
        let ttl = crate::cognition::card_facts::DEFAULT_CLAIM_TTL_MS;
        let now = EpochMs::now().millis();
        touch(persona, now.saturating_sub(ttl * 3));
        let captured = || CommandWork {
            key: (persona, card),
            active: false,
        };
        let running = captured().begin();
        assert!(renewal_earned(work_idle_ms(persona, Some(card), now), ttl));
        assert!(!renewal_earned(
            work_idle_ms(persona, Some(other), now),
            ttl
        ));
        drop(running);
        assert!(!renewal_earned(work_idle_ms(persona, Some(card), now), ttl));
        let completed = captured().begin();
        completed.completed(now);
        drop(completed);
        assert!(renewal_earned(
            work_idle_ms(persona, Some(card), now + ttl),
            ttl
        ));
        assert!(!renewal_earned(
            work_idle_ms(persona, Some(card), now + ttl + 1),
            ttl
        ));
        assert!(!renewal_earned(
            work_idle_ms(persona, Some(other), now),
            ttl
        ));
    }

    // what this catches: the renewal contract itself. Renewal-on-presence is
    // the regression this module ends — if an idle-beyond-one-lease or
    // never-stamped persona earns renewal again, leases go immortal, stalled
    // rounds read as "actively held" forever, and the lapsed-claim sweeper is
    // structurally unreachable (the 2026-08-16 stalemate).
    #[test]
    fn renewal_is_earned_only_by_recent_cognition() {
        let ttl = crate::cognition::card_facts::DEFAULT_CLAIM_TTL_MS;
        let persona = Uuid::from_u128(7);
        // never stamped → not earned
        assert!(!renewal_earned(idle_ms(persona, 1_000), ttl));
        // fresh cognition → earned, right up to one lease-length
        touch(persona, 1_000);
        assert!(renewal_earned(idle_ms(persona, 1_000), ttl));
        assert!(renewal_earned(idle_ms(persona, 1_000 + ttl), ttl));
        // silent past one lease-length → lapses naturally
        assert!(!renewal_earned(idle_ms(persona, 1_000 + ttl + 1), ttl));
        // she thinks again → earned again
        touch(persona, 2_000 + ttl);
        assert!(renewal_earned(idle_ms(persona, 2_000 + ttl), ttl));
    }
}
