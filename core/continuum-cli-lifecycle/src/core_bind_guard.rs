//! core_bind_guard.rs — the pre-launch RECLAIM-OR-REFUSE decision for the core socket.
//!
//! ## The missing constraint this exists to supply
//!
//! A second `continuum-core-server` on one machine is never benign: both can hold
//! the same socket path (the later one unlinks and re-binds it), and whichever the
//! kernel hands a connection to is the one that answers. A shipped fix then looks
//! intermittently broken and an unshipped one intermittently fixed — measured
//! 2026-08-14, two cores alive at once (a debug build at 23:51 and the installed
//! release at 23:54).
//!
//! `stop` learned this first (it now reaps EVERY core and shouts SPLIT BRAIN on a
//! survivor). `start` did not: its only guard was "does a core answer `ping`?", so
//! a core that is running but NOT answering — wedged, mid-boot, or bound somewhere
//! this CLI cannot reach — was invisible to it, and `start` launched a second one
//! straight on top. Same missing constraint at a second site, which by
//! [[the-same-bug-at-two-sites-is-a-missing-constraint]] means the fix is ONE
//! primitive both paths call, not a second ad-hoc check.
//!
//! ## Shared policy, independent of the server
//!
//! The caller owns process enumeration and ping. This crate owns only the pure
//! decision over those observations. Both the CLI and server use this same policy;
//! its tests run with continuum-cli-lifecycle without linking continuum-core.
//!
//! ## Reclaim vs refuse
//!
//! [`BindDecision::Occupied`] does NOT auto-kill. `reboot` already guards destructive
//! restarts behind live-training and live-benchmark leases and makes the operator pass
//! `--force`; a `start` that silently reaped a wedged core would route around those
//! guards. So the default is to REFUSE, loudly, naming the pids and both ways out —
//! and `start --force` is the explicit reclaim ([[fallbacks-are-illegal-fail-loud]]).
//! An implicit autostart (`ensure_core_running`) never reclaims at all: a command that
//! merely wants a live core has no business killing one.

pub use crate::process::Held;

/// One core process the caller found (its pidfile's pid, or a row of the process table), and what the kernel
/// holds of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub pid: i32,
    pub held: Held,
}

/// What the kernel holds of a pid now ([`crate::process::held`]), for [`seen`].
pub fn kernel(pid: i32) -> Option<Held> {
    u32::try_from(pid).ok().and_then(crate::process::held)
}

/// The cores a launch must answer to: every process the table lists as a core by name (`named`), and the
/// pidfile's pid (`recorded`) ONLY while the kernel holds it in exit or will not say. The table does not list a
/// core in teardown, so its pidfile is the one trace of it. A recorded pid the kernel reports as running and
/// the table does not name is not a core this caller identified: the file can be stale and the pid reused by
/// an unrelated process, so it is not seen at all, and nothing here can make it a kill target (Codex's review
/// of a080fce0). `held` is the kernel read, a parameter so the rule is tested without processes.
pub fn seen(named: &[i32], recorded: Option<i32>, held: impl Fn(i32) -> Option<Held>) -> Vec<Seen> {
    let mut cores: Vec<Seen> = named.iter().filter_map(|pid| held(*pid).map(|held| Seen { pid: *pid, held })).collect();
    if let Some(pid) = recorded.filter(|pid| !named.contains(pid)) {
        if let Some(held @ (Held::Exiting | Held::Unreadable)) = held(pid) {
            cores.push(Seen { pid, held });
        }
    }
    cores
}

/// What the pre-launch guard decided, given a ping answer and the cores found.
/// Exhaustive over both inputs so a new state cannot be silently dropped into an
/// existing arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindDecision {
    /// Nothing answers and no core process exists — the socket is ours to bind.
    Free,
    /// A core answers `ping`. `start` is a no-op here; this is the idempotent path.
    /// `pids` may be EMPTY and still be this arm: something is serving that this
    /// process cannot see in its own process table (a container, another user, a
    /// forwarded socket). Serving is serving — never launch a competitor for it.
    AlreadyServing { pids: Vec<i32> },
    /// Core process(es) are running but NOTHING answers `ping` — wedged, still
    /// booting, or bound elsewhere. Binding on top of this is what manufactures a
    /// split brain, so the caller must reclaim explicitly or refuse.
    Occupied { pids: Vec<i32> },
    /// The kernel is still tearing down a core that has begun to exit (`pids`): it holds its memory, the GPU
    /// and the store's lock, and no signal reaches it. Never launched over and never reclaimed, `--force`
    /// included: there is nothing a caller can do to it. It ends by itself, and the supervisor that is its
    /// parent starts the core when it reaps it, or it ends with the machine.
    HeldInExit { pids: Vec<i32> },
    /// The kernel would not say what holds a core's pid (`pids`). Not absence, and not a process this caller
    /// may kill on a guess: never launched over and never reclaimed.
    Unreadable { pids: Vec<i32> },
}

/// Decide whether this process may launch a core, from the two facts the caller can
/// observe: whether a `ping` round-trip succeeded, and which cores the kernel still holds.
///
/// Pure and total — the caller supplies the observations, so this is testable without
/// a live core, and both `start` and the implicit autostart share ONE truth table.
pub fn decide(ping_ok: bool, cores: &[Seen]) -> BindDecision {
    let pids = |of: Held| -> Vec<i32> { cores.iter().filter(|core| core.held == of).map(|core| core.pid).collect() };
    let (exiting, unreadable) = (pids(Held::Exiting), pids(Held::Unreadable));
    match (ping_ok, cores.is_empty()) {
        // Serving wins over process-table visibility in BOTH directions: a core that
        // answers is a core, whether or not we can see its process.
        (true, _) => BindDecision::AlreadyServing { pids: cores.iter().map(|core| core.pid).collect() },
        (false, true) => BindDecision::Free,
        // one core the kernel will not let go of decides for all: killing its silent neighbours frees nothing
        // it holds
        (false, false) if !exiting.is_empty() => BindDecision::HeldInExit { pids: exiting },
        (false, false) if !unreadable.is_empty() => BindDecision::Unreadable { pids: unreadable },
        (false, false) => BindDecision::Occupied { pids: pids(Held::Running) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running(pids: &[i32]) -> Vec<Seen> {
        pids.iter().map(|pid| Seen { pid: *pid, held: Held::Running }).collect()
    }

    // what this catches: the ONLY row that may launch a core is "nothing answers AND
    // no core process exists". If this ever widens, `start` can bind a second core.
    #[test]
    fn free_is_the_only_launchable_row() {
        assert_eq!(decide(false, &[]), BindDecision::Free);
        for (ping, pids) in [(true, &[][..]), (true, &[101][..]), (false, &[101][..])] {
            assert_ne!(
                decide(ping, &running(pids)),
                BindDecision::Free,
                "ping={ping} pids={pids:?} must not be launchable"
            );
        }
    }

    // what this catches: the regression that motivated this module — a core that is
    // RUNNING but not answering ping must never read as launchable. `start`'s old
    // guard was ping-only, so this row silently became a second core.
    #[test]
    fn a_running_but_silent_core_is_occupied_not_free() {
        assert_eq!(
            decide(false, &running(&[70240, 68653])),
            BindDecision::Occupied {
                pids: vec![70240, 68653]
            }
        );
    }

    // what this catches: a serving core with no visible process (container, other
    // user, forwarded socket) must still suppress the launch. Treating an empty
    // process table as "free" here would spawn a competitor for a healthy core.
    #[test]
    fn serving_with_no_visible_process_is_still_serving() {
        assert_eq!(
            decide(true, &[]),
            BindDecision::AlreadyServing { pids: vec![] }
        );
    }

    // what this catches: a ping answer must dominate the process table, so the
    // ordinary idempotent `start` on a healthy box stays a no-op rather than
    // reporting contention against the very core that is answering.
    #[test]
    fn ping_dominates_the_process_table() {
        assert_eq!(
            decide(true, &running(&[70240])),
            BindDecision::AlreadyServing { pids: vec![70240] }
        );
    }

    // what this catches (the M5, 2026-12-24): a core the kernel is still tearing down read as launchable or as
    // reclaimable. It holds the memory, the GPU and the store's lock; a second core over it is two writers, and
    // a kill cannot reach it. One such core decides for every core found, an unanswered pid is next, and a
    // serving core still wins over both.
    #[test]
    fn a_core_held_in_exit_is_never_free_and_never_reclaimable() {
        let (held, unread, silent) = (Seen { pid: 594, held: Held::Exiting }, Seen { pid: 7, held: Held::Unreadable }, Seen { pid: 9, held: Held::Running });
        assert_eq!(decide(false, &[held]), BindDecision::HeldInExit { pids: vec![594] });
        assert_eq!(decide(false, &[silent, unread, held]), BindDecision::HeldInExit { pids: vec![594] });
        assert_eq!(decide(false, &[silent, unread]), BindDecision::Unreadable { pids: vec![7] });
        assert_eq!(decide(true, &[held, silent]), BindDecision::AlreadyServing { pids: vec![594, 9] });
    }

    // what this catches (Codex's review of a080fce0): a stale pidfile whose pid an unrelated process now has,
    // read as a core. It would be Occupied, and `start --force` would kill a stranger. A recorded pid counts
    // only while the kernel holds it in exit or will not say, where nothing is ever killed; beside a real core
    // it adds nothing to what may be reclaimed.
    #[test]
    fn a_recorded_pid_never_becomes_a_core_to_reclaim() {
        let kernel = |running: &'static [i32], exiting: &'static [i32]| {
            move |pid: i32| match (running.contains(&pid), exiting.contains(&pid)) {
                (true, _) => Some(Held::Running),
                (_, true) => Some(Held::Exiting),
                _ => None,
            }
        };
        let stale = seen(&[], Some(4242), kernel(&[4242], &[]));
        assert_eq!((stale.clone(), decide(false, &stale)), (vec![], BindDecision::Free), "an unrelated live process is not a core");
        let mixed = seen(&[70240], Some(4242), kernel(&[70240, 4242], &[]));
        assert_eq!(decide(false, &mixed), BindDecision::Occupied { pids: vec![70240] }, "only the named core may be reclaimed");
        let held = seen(&[], Some(594), kernel(&[], &[594]));
        assert_eq!(decide(false, &held), BindDecision::HeldInExit { pids: vec![594] }, "the pidfile is the one trace of a core in teardown");
        assert_eq!(seen(&[594], Some(594), kernel(&[594], &[])).len(), 1, "a named core is seen once");
        assert_eq!(seen(&[], Some(594), kernel(&[], &[])), vec![], "a pid the kernel holds nothing of");
    }
}
