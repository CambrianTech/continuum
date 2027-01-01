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
//! checkout is read for its OWN commits — those past the checkout's creation anchor
//! (`refs/worktree/airc-creation-base`), which by definition were made after this
//! allocation and belong to this claim. A commit inside one lease-length of boot stamps
//! the pulse with that commit's OWN timestamp — so `idle_ms` reads her true age and
//! renewal stays earned exactly as long as it would have been without the reboot, never
//! longer. Stale evidence (a full lease old) grants nothing; future-dated one this path
//! must never produce.
//!
//! What a tree may NOT vouch with: its inherited history. A freshly claimed card's branch
//! starts AT the anchor — HEAD is the base tip, zero commits of her own — and an
//! off-anchor checkout (an adopted pre-existing branch) carries someone else's line
//! entirely. Both read "fresh" if you only ask what HEAD says; provenance is the anchor
//! range, never the tip (ce8b9074 send-back on e1c52354).

use std::path::Path;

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

/// One checkout's OWN progress as evidence: the committer times (ms) of every commit past
/// its creation anchor. A tree vouches with what it earned in this allocation, never with
/// what it inherited: no recorded base, an off-anchor HEAD, or a failed read contributes
/// nothing — a failed check must not vouch for work. Blocking (bounded git reads per
/// checkout): run via `spawn_blocking`.
fn commit_times_beyond_anchor(root: &Path) -> Vec<u64> {
    use crate::system_resources::bounded_command::{probe, Probed};

    let bound = crate::persona::work_board::advance::CHECKOUT_READ_BOUND;
    let root_s = root.to_string_lossy().to_string();

    // The recorded base: without it provenance is unprovable and nothing vouches.
    let anchor = match probe(
        "git",
        &["-C", &root_s, "rev-parse", "--verify", "-q", airc_lib::work_worktree::CREATION_BASE_REF],
        bound,
    ) {
        Probed::Exited { stdout, success } if success => stdout.trim().to_string(),
        _ => return Vec::new(), // no creation anchor recorded: this tree vouches for nothing
    };

    // HEAD must descend from it. An off-anchor checkout (an adopted pre-existing branch)
    // carries history that predates or bypasses this allocation — inherited, not earned
    // here; its tip can read as fresh and still be someone else's work. The anchor range
    // is the provenance; the tip is not.
    let descends = matches!(
        probe("git", &["-C", &root_s, "merge-base", "--is-ancestor", &anchor, "HEAD"], bound),
        Probed::Exited { success: true, .. }
    );
    if !descends {
        return Vec::new(); // off-anchor: nothing here is attributable to this claim
    }

    // Everything past the anchor was committed after this allocation — this claim's own
    // progress. Each vouches at its OWN committer time; the fold picks the newest fresh one.
    match probe("git", &["-C", &root_s, "log", "--format=%ct", &format!("{anchor}..HEAD")], bound) {
        Probed::Exited { stdout, success } if success => stdout
            .lines()
            .filter_map(|line| line.trim().parse::<u64>().ok())
            .map(|secs| secs.saturating_mul(1000)) // %ct is whole seconds since epoch; the pulse keeps milliseconds.
            .collect(),
        _ => Vec::new(), // no commit yet / git failed: this claim vouches for nothing
    }
}

/// The plumbing half: each recorded held claim's per-card checkout, read once for its own
/// commits past the anchor. A bench card or a card whose work lives elsewhere has no
/// per-card worktree on this node and contributes nothing — there is no vouching from here.
pub(crate) fn held_claim_commit_times(claims: &[super::held_claims::HeldClaim]) -> Vec<u64> {
    let mut times = Vec::new();
    for claim in claims {
        if let Some(root) = super::card_checkout::per_card_worktree(claim.card_id) {
            times.extend(commit_times_beyond_anchor(&root));
        }
    }
    times
}

#[cfg(test)]
mod tests {
    use super::{commit_times_beyond_anchor, grace_stamp};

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
        let now = 2 * 60 * 60 * 1000u64; // two hours — five minutes back stays inside one lease
        let ttl = 30 * 60 * 1000;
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
    // what this catches: the pre-epoch clock — a zero or sub-boot timestamp must not read
    // as fresh work (a broken checkout clock vouches for nothing).
    fn a_clock_before_boot_grants_nothing() {
        let now = 2 * 60 * 60 * 1000u64; // two hours — a real boot clock, not one smaller than the lease
        let ttl = 30 * 60 * 1000;
        assert_eq!(grace_stamp(&[0], now, ttl), None); // pre-epoch zero is a full boot old: stale
        // exactly one lease old: as stale as the lease allows — still nothing.
        assert_eq!(grace_stamp(&[now - ttl], now, ttl), None);
    }

    /// A fixture checkout with its creation anchor recorded at the base commit (house style:
    /// `card_checkout`'s own off-creation-anchor test). Returns HEAD's committer time in ms,
    /// read back independently — it is seconds old by construction.
    fn anchored_fixture(
        root: &std::path::Path,
    ) -> Result<u64, Box<dyn std::error::Error>> {
        let git = |args: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
            let output = airc_core::process::background("git")
                .current_dir(root)
                .args(args)
                .output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            Ok(String::from_utf8(output.stdout)?.trim().to_string())
        };
        git(&["init", "--quiet"])?;
        git(&[
            "-c", "user.name=t",
            "-c", "user.email=t@t.invalid",
            "commit", "--quiet", "--allow-empty", "-m", "base",
        ])?;
        let base = git(&["rev-parse", "HEAD"])?;
        git(&["update-ref", airc_lib::work_worktree::CREATION_BASE_REF, &base])?;
        let head_secs: u64 = git(&["log", "-1", "--format=%ct"])?.parse()?;
        Ok(head_secs.saturating_mul(1000))
    }

    #[test]
    // what this catches (ce8b9074 send-back on e1c52354): the repro's own shape — a freshly
    // claimed card whose branch has no commits of its own yet. HEAD sits AT the anchor and
    // reads as fresh (committed seconds ago), but it is the base tip: inherited, not earned.
    // The first version stamped her pulse with that timestamp; an untouched tree vouches nothing.
    fn an_untouched_fresh_branch_vouches_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let head_ms = anchored_fixture(root.path())?;
        let now = continuum_base::time::EpochMs::now().millis();
        let ttl = crate::cognition::card_facts::DEFAULT_CLAIM_TTL_MS;
        assert!(now.saturating_sub(head_ms) < ttl, "the fixture is fresh by construction");
        let times = commit_times_beyond_anchor(root.path());
        assert!(times.is_empty(), "zero own commits: nothing to vouch with — {times:?}");
        assert_eq!(grace_stamp(&times, now, ttl), None);
        Ok(())
    }

    #[test]
    // what this catches (the positive half of the same send-back): a commit past the anchor
    // is her own and vouches at its OWN committer time — not boot, not now.
    fn a_commit_beyond_the_anchor_vouches_at_its_own_time() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        anchored_fixture(root.path())?;
        let git = |args: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
            let output = airc_core::process::background("git")
                .current_dir(root.path())
                .args(args)
                .output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            Ok(String::from_utf8(output.stdout)?.trim().to_string())
        };
        git(&[
            "-c", "user.name=t",
            "-c", "user.email=t@t.invalid",
            "commit", "--quiet", "--allow-empty", "-m", "own",
        ])?;
        let own_secs: u64 = git(&["log", "-1", "--format=%ct"])?.parse()?;
        let own_ms = own_secs.saturating_mul(1000);
        let times = commit_times_beyond_anchor(root.path());
        assert_eq!(times, vec![own_ms], "exactly one own commit, at its own time");
        let now = continuum_base::time::EpochMs::now().millis();
        let ttl = crate::cognition::card_facts::DEFAULT_CLAIM_TTL_MS;
        assert_eq!(grace_stamp(&times, now, ttl), Some(own_ms));
        Ok(())
    }

    #[test]
    // what this catches (the third shape of the same send-back): an off-anchor checkout — HEAD
    // on a line that does not descend from its recorded base. Its whole history predates or
    // bypasses this allocation; nothing in it is attributable to this claim, however fresh
    // its tip reads.
    fn an_off_anchor_checkout_vouches_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        anchored_fixture(root.path())?;
        let git = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let output = airc_core::process::background("git")
                .current_dir(root.path())
                .args(args)
                .output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            Ok(())
        };
        git(&["checkout", "--quiet", "--orphan", "stale"])?;
        git(&[
            "-c", "user.name=t",
            "-c", "user.email=t@t.invalid",
            "commit", "--quiet", "--allow-empty", "-m", "stale",
        ])?;
        assert!(
            commit_times_beyond_anchor(root.path()).is_empty(),
            "an adopted branch's fresh tip is not this claim's work"
        );
        Ok(())
    }

    #[test]
    // what this catches: a tree with no recorded base at all (a clone made before airc wrote
    // one) — provenance unprovable, so nothing vouches; exactly today's posture for it.
    fn a_tree_without_a_recorded_base_vouches_nothing() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let git = |args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
            let output = airc_core::process::background("git")
                .current_dir(root.path())
                .args(args)
                .output()?;
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            Ok(())
        };
        git(&["init", "--quiet"])?;
        git(&[
            "-c", "user.name=t",
            "-c", "user.email=t@t.invalid",
            "commit", "--quiet", "--allow-empty", "-m", "base",
        ])?;
        assert!(
            commit_times_beyond_anchor(root.path()).is_empty(),
            "no recorded base: nothing to attribute, nothing vouched"
        );
        Ok(())
    }
}
