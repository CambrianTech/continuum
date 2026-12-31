//! Bounded boot-grace stamp (card a83f3ad1, gap B of 1fc73f18): what her disk still
//! knows about work the process she just died had been doing.
//!
//! The evidence for cognition and card work lives in-process statics
//! ([`super::cognition_pulse`]). A node reboot mid-work wipes them: `idle_ms` reads
//! None ("never thought"), every renewal after boot is denied, and her hold lapses
//! within one TTL even though she committed minutes before the restart — with no
//! cognition that would ever stamp this fresh process. The old fix for this shape (a
//! birth stamp on spawn) granted a full lease-length WITHOUT evidence and resurrected
//! lapsed claims faster than the sweeper could observe them (added c91423a047, reverted
//! 74db195e1d, both 2026-08-21). Never re-add a lifecycle stamp here.
//!
//! This is the bounded successor: at bootstrap each recorded held claim's per-card
//! checkout is read once for its HEAD commit time, and a commit inside one lease-length
//! of boot stamps the pulse with that commit's OWN timestamp — so `idle_ms` reads her
//! true age and renewal stays earned exactly as long as it would have been without the
//! reboot, never longer. Stale evidence (a full lease old) grants nothing; future-dated
//! one shape this path must never produce.

/// The pure half of the grace fold (testable without git): from persisted last-activity
/// timestamps (ms) for her held claims and the boot clock, what pulse stamp does
/// bootstrap write? `None` = nothing within one lease-length — exactly today's posture
/// for a fresh boot.
pub(crate) fn grace_stamp(activities_ms: &[u64], now_ms: u64, ttl_ms: u64) -> Option<u64> {
    activities_ms
        .iter()
        .copied()
        .filter(|&ts| ts <= now_ms && now_ms.saturating_sub(ts) < ttl_ms)
        .max()
}

/// The plumbing half: one bounded HEAD-commit read per recorded held claim. A missing
/// checkout, no commit yet, or a failed read contributes nothing — never an invented
/// activity (a failed check must not vouch for work). Blocking (one bounded git read per
/// claim): run via `spawn_blocking`.
pub(crate) fn head_commit_times(claims: &[super::held_claims::HeldClaim]) -> Vec<u64> {
    use crate::system_resources::bounded_command::{probe, Probed};

    let bound = crate::persona::work_board::advance::CHECKOUT_READ_BOUND;
    let mut times = Vec::new();
    for claim in claims {
        let Some(root) = super::card_checkout::per_card_worktree(claim.card_id) else {
            continue; // no per-card checkout on this node (a bench card, or the work lives elsewhere) — nothing to vouch from here
        };
        let root_s = root.to_string_lossy().to_string();
        match probe("git", &["-C", &root_s, "log", "-1", "--format=%ct"], bound) {
            Probed::Exited { stdout, success } if success => {
                // %ct is whole seconds since epoch; the pulse keeps milliseconds.
                if let Ok(secs) = stdout.trim().parse::<u64>() {
                    times.push(secs.saturating_mul(1000));
                }
            }
            _ => {} // no commit yet / git failed: this claim vouches for nothing
        }
    }
    times
}

#[cfg(test)]
mod tests {
    use super::grace_stamp;

    #[test]
    // what this catches (card a83f3ad1): the incident itself — she committed minutes
    // before a reboot and the fresh process reads "never thought". A commit inside one
    // lease-length of boot must stamp the pulse with its OWN time, so renewal stays
    // earned exactly as long as it would have been without the restart.
    fn a_commit_inside_one_lease_length_stamps_with_its_own_time() {
        let now = 60 * 60 * 1000u64; // one hour, in ms — an arbitrary boot clock
        let ttl = 30 * 60 * 1000;
        let five_min_ago = now - 5 * 60 * 1000;
        assert_eq!(grace_stamp(&[five_min_ago], now, ttl), Some(five_min_ago));
    }

    #[test]
    // what this catches: several held checkouts each vouching — the pulse is
    // persona-scoped, so the most recent fresh commit wins.
    fn the_most_recent_fresh_commit_wins() {
        let now = 100 * 60 * 1000u64;
        let ttl = 30 * 60 * 1000;
        assert_eq!(
            grace_stamp(&[now - 25 * 60 * 1000, now - 5 * 60 * 1000], now, ttl),
            Some(now - 5 * 60 * 1000)
        );
    }

    #[test]
    // what this catches: stale evidence granting credit — a commit exactly one lease old
    // is already as stale as the lease allows; same posture as never stamped (she can
    // re-claim, #2286). Strict `<`, matching `lapse_recency`'s recency boundary.
    fn no_commit_older_than_one_lease_length_grants_nothing() {
        let now = 2 * 60 * 60 * 1000u64; // two hours, in ms
        let ttl = 30 * 60 * 1000;
        assert_eq!(grace_stamp(&[now - ttl], now, ttl), None);
        assert_eq!(grace_stamp(&[now - ttl - 1], now, ttl), None);
    }

    #[test]
    // what this catches: the birth-stamp regression shape re-entering through a skewed
    // clock — a future-dated commit must not stamp at all (clamping it to boot time would
    // hand out the full window c91423a047 did), and it cannot poison a genuinely fresh one.
    fn a_future_dated_commit_grants_nothing() {
        let now = 1_000_000u64;
        let ttl = 1_800_000;
        assert_eq!(grace_stamp(&[now + 500], now, ttl), None);
        let fresh = now - 5 * 60 * 1000;
        assert_eq!(grace_stamp(&[fresh, now + 500], now, ttl), Some(fresh));
    }

    #[test]
    // what this catches: an empty record reading as evidence — no claims, no stamp.
    fn no_claims_is_no_stamp() {
        assert_eq!(grace_stamp(&[], 123_456, 1_800_000), None);
    }

    #[test]
    // what this catches: an epoch-zero commit reading as fresh work — a broken checkout
    // clock vouches for nothing. At any real boot (far past 1970) zero is far older than
    // one lease, so the fold's age filter excludes it with no special case.
    fn a_clock_before_boot_grants_nothing() {
        let now = 1_000_000_000u64; // ~2001-09: any real boot is far past epoch zero
        let ttl = 1_800_000;
        assert_eq!(grace_stamp(&[0], now, ttl), None);
    }
}
