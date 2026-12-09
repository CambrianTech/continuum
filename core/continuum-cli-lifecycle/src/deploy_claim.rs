//! The deploy claim — "a swap is in flight; do NOT mint a core from the installed image."
//!
//! # The incident this exists for (2026-08-17, measured on this box)
//!
//! `continuum reboot` reported `DEPLOY MISMATCH (#194)`: it shipped `6229b3762`, the core
//! answering was `a87f7c871`. The installed image on disk was verified to contain the NEW
//! sha, so the build and the install were both correct. The core that answered simply was
//! not the one the deploy launched.
//!
//! The mechanism, and it is not a subtle race:
//!
//! 1. `reboot` stops the old core and runs `start-server.sh`, which BUILDS (measured 292s
//!    and 530s on this box; #422 records 772s on another) and only near the END copies the
//!    fresh artifact over `~/.continuum/bin/continuum-core-server`.
//! 2. For that entire multi-minute window, no core answers the socket AND the installed
//!    path still holds the PREVIOUS build.
//! 3. Every `continuum <verb>` calls `ensure_core_running`, whose whole job is to autostart
//!    a core when none answers. In that window it launches the STALE installed image.
//! 4. That stale core binds the socket and answers. The deploy's own freshly-built binary
//!    then loses, and `deploy-verify` correctly reports the old sha.
//!
//! Any client command can do this — a UI poll, `npm start`, a cron, a persona, an operator
//! typing `continuum ping` to see whether the reboot finished. In the observed incident the
//! trigger was a 120-second monitor loop running `persona/roster`. That also positively
//! settles the open question on task #421 ("something respawns a core within seconds of
//! every kill — external supervisor, or me?"): **it was the CLI's own autostart.** There is
//! no mystery daemon.
//!
//! # Why the existing guards could not catch it
//!
//! [`crate::core_bind_guard::decide`] is a function of (ping answered, core pids
//! running). Mid-build BOTH are false — the honest reading of that state really is "no core
//! is running, and starting one is safe." It is safe in general; it is wrong DURING A
//! DEPLOY, and "a deploy is in flight" is a fact the bind guard cannot observe because it
//! lives in another process. So this is not a stricter bind guard — it is the missing
//! observation, published by the only party that knows it.
//!
//! # The shape, and the failure mode it must not become
//!
//! A claim that outlives its owner would wedge the machine permanently — exactly the
//! `airc daemon start GIVES UP on a contended lock` defect (#355). So the claim is
//! ADVISORY and self-healing: it blocks only while its owner process is demonstrably
//! alive AND the claim is younger than [`CLAIM_MAX_AGE_MS`]. A killed `reboot`, a reused
//! pid, or a hung build all decay back to Clear on their own, and the decision says which
//! so the caller can report it instead of silently ignoring a file.
//!
//! The decision is a pure function of (claim, owner_alive, now) so the `--lib` CI gate
//! covers every row without a filesystem or a process — the same split as
//! [`crate::core_bind_guard`], for the same reason.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How long a claim may block before it is treated as abandoned.
///
/// It must comfortably exceed a COLD full build, because blocking is the correct behaviour
/// for the whole of one: measured 292s and 530s here, 772s on BIGMAMA (#422).
///
/// One hour was "far above any of those" ONLY because the slowest tier had not reported
/// yet. The Intel Mac's WARM build is **4,197 s (70 min)** — measured 2026-09-18, the
/// reboot's own "warm artifact validated in 4197s" line — which is 5.4x the largest number
/// this constant was sized against. So on that tier the claim expired at the 60-minute mark
/// of every deploy, i.e. during the LAST TEN MINUTES of the build, which is precisely the
/// window the claim exists to protect: the swap. From then on `blocks()` read false, the
/// guard against an implicit autostart minting a core from the pre-swap image was silently
/// off, and `deploy.stranded` fired for a deploy that finished healthy ten minutes later
/// (probe at claim age 66.2 min; the artifact validated at 70.0 min).
///
/// The ceiling is therefore sized against the RECYCLED-PID RISK, not against build
/// duration — a live claim is already gated on `owner_alive(pid)`, so age only covers "the
/// reboot was `kill -9`'d and this pid got reused". Four hours is ~3.4x the slowest build
/// on record (restoring the margin the doc above always claimed) and still bounded: the
/// worst case of a killed reboot on a machine that later reuses its pid is a four-hour
/// degradation of an ADVISORY guard, never a permanent wedge.
///
/// The rule this encodes, for the next constant of this shape: a timeout sized against the
/// fastest machines that have reported is not a bound, it is a race the slow tier loses
/// every time — and it loses SILENTLY, because an expired advisory guard looks exactly like
/// no guard at all.
pub const CLAIM_MAX_AGE_MS: u64 = 4 * 60 * 60 * 1000;

/// The slowest real build on record, and the reason [`CLAIM_MAX_AGE_MS`] is what it is:
/// the Intel Mac's warm `continuum reboot` build, 2026-09-18. Named so the invariant "the
/// ceiling comfortably exceeds a real build" is a TEST and not a sentence in a doc comment
/// that the next slow tier quietly falsifies.
pub const SLOWEST_OBSERVED_BUILD_MS: u64 = 4_197 * 1000;

/// THE CEILING RETURNED, AND AGE WAS NEVER THE RIGHT INSTRUMENT (card 2b226917). Measured on
/// the IntelMac 2026-09-26: the warm build for 2989557f took **275 min 40 s** ("Finished
/// release in 275m 40s"). At the 4 h mark the claim read `Expired`, the tracker saw nothing in
/// flight, and it started a SECOND consumer for the next tip over the live one; the finished
/// 2989557f build was never handed off, and the node had not deployed for nine hours. Raising
/// the ceiling again only waits for the next slower build. So a live owner RENEWS its claim
/// while it works, and a renewing claim expires on SILENCE, not on age: an owner that has
/// not renewed within [`CLAIM_STALE_MS`] is dead or its pid was recycled (the risk the age
/// cap existed for, now bounded tighter), however long a live build takes.
pub const CLAIM_RENEW_EVERY_MS: u64 = 5 * 60 * 1000;

/// A renewing claim with no renewal for this long is abandoned: six missed renewals, so a
/// stalled scheduler or a sleeping laptop lid does not expire a live deploy, while a
/// `kill -9`'d owner whose pid is reused frees the gate within half an hour, not four.
pub const CLAIM_STALE_MS: u64 = 6 * CLAIM_RENEW_EVERY_MS;

/// A renewing claim from a writer that does NOT report progress (`progress_ms == 0`, a CLI
/// from before progress reporting, still installed while the fleet rolls) is abandoned past
/// this age: its renewer ticks whether or not the build moves, so age is its only hung-build
/// bound. 12 h is 2.6x the slowest build on record (275 min, above).
pub const CLAIM_HARD_CAP_MS: u64 = 12 * 60 * 60 * 1000;

/// AGE CANNOT TELL HUNG FROM SLOW (card 80ead731). On the IntelMac, 2026-09-28, the 12 h cap
/// abandoned consumer 7240 while it was alive, renewing and compiling. A second consumer took
/// the claim and checked out a new tip under the live build, dooming it to a HEAD mismatch.
/// So a progress-reporting owner is hung only when its process tree has done no CPU work
/// (below [`WORKING_CPU_PERCENT`]) for this long, however old the build is.
// derived-or-floor: a floor — far past any quiet phase of a real build (a crate download, a
// single rustc of continuum-core, the final link all burn CPU), and shorter than the
// 4 h the tracker would otherwise stall behind a truly hung build.
pub const CLAIM_STALLED_MS: u64 = 60 * 60 * 1000;

/// The CPU, as a percent of one core averaged over one renewal interval, at or above which
/// the owner's process tree counts as working. A compiling rustc runs near 100; a hung or
/// lock-blocked cargo sits near 0.
// derived-or-floor: a floor — well above an idle process tree's background noise,
// well below one busy compiler thread.
pub const WORKING_CPU_PERCENT: f32 = 5.0;

/// What one deploying process published about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployClaim {
    /// The pid of the process performing the deploy (the `continuum reboot` invocation).
    pub pid: i32,
    /// Epoch-ms when the claim was taken. Ages the claim; see [`CLAIM_MAX_AGE_MS`].
    pub started_ms: u64,
    /// The build the deploy intends to ship, for a legible refusal message.
    pub target_sha: String,
    /// Epoch-ms of the owner's last renewal, set at take and every
    /// [`CLAIM_RENEW_EVERY_MS`] after. `0` is a claim from a writer that never renews (a CLI
    /// that predates renewal, still installed while the fleet rolls): it keeps the old age
    /// rule, [`CLAIM_MAX_AGE_MS`], or a new core would expire an old CLI's live build at
    /// [`CLAIM_STALE_MS`], which is worse than today.
    #[serde(default)]
    pub renewed_ms: u64,
    /// Epoch-ms of the last renewal at which the owner's process tree was WORKING (CPU at or
    /// above [`WORKING_CPU_PERCENT`] over the interval). `0` is a writer that does not report
    /// progress; it keeps [`CLAIM_HARD_CAP_MS`].
    #[serde(default)]
    pub progress_ms: u64,
}

/// The gate an implicit launcher must pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeployGate {
    /// No live deploy. Launching is as safe as the bind guard says it is.
    Clear,
    /// A deploy is genuinely in flight — launching now would mint a core from the
    /// pre-swap installed image and defeat it.
    InProgress {
        pid: i32,
        age_ms: u64,
        target_sha: String,
    },
    /// A claim exists but no longer binds (owner gone, or older than the cap). Treated as
    /// Clear by every caller — but named so the caller can SAY it swept a stale claim
    /// rather than pretending the file was never there.
    Abandoned {
        pid: i32,
        age_ms: u64,
        why: AbandonReason,
    },
    /// A live deploy waiting for publication or admission (see [`WaitMarker`]). Nothing
    /// is building beside the core and nothing is swapped, so it does not block: a launch now
    /// launches the build that is installed and running, and a decode measured now measures
    /// the lane. It still excludes another deploy, which would check a tree out under it.
    Waiting {
        pid: i32,
        age_ms: u64,
        target_sha: String,
        kind: Option<WaitKind>,
    },
}

/// Why an existing claim stopped binding. Kept as data so the message names the cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbandonReason {
    /// The deploying process is gone (crashed, killed, or simply finished without
    /// clearing — the RAII release should prevent the last one, but never assume it).
    OwnerDead,
    /// No renewal proves the owner is still ours: a renewing claim silent for
    /// [`CLAIM_STALE_MS`], or a non-renewing claim past [`CLAIM_MAX_AGE_MS`]. The pid may be
    /// dead or recycled (owner_alive is pid-only), so the claim releases.
    Silent,
    /// Still renewing (so the owner IS this deploy, alive) but hung: no work for
    /// [`CLAIM_STALLED_MS`], or, for a writer without progress reporting, past
    /// [`CLAIM_HARD_CAP_MS`]. It excludes the next deploy until it dies (card 634f644d).
    Stalled,
}

impl DeployGate {
    /// True only when a launcher must refuse. `Abandoned` deliberately does NOT block: a hung
    /// deploy must never wedge the machine's cores.
    pub fn blocks(&self) -> bool {
        matches!(self, DeployGate::InProgress { .. })
    }

    /// True when ANOTHER DEPLOY must not start: the owner is in progress, or it expired while
    /// still ALIVE (card 634f644d, Cormac and Codex on #4524). Expiry is a guess about progress
    /// (CPU is not progress: a spin reads busy, an I/O or lock wait reads idle). A live
    /// owner's checkout is its own however the guess falls, so the next consumer never
    /// changes the deploy tree under it. The IntelMac, 2026-09-28: 43925 checked out 93499d5d6
    /// under 7240's live build. Only a dead owner releases the deploy tree.
    ///
    /// Only a STALLED claim excludes: its renewals prove the owner is this deploy. A SILENT one
    /// cannot prove it, since the pid may be recycled (Cormac on #4524), so it releases, or a
    /// recycled pid would exclude deploys forever.
    pub fn excludes_deploy(&self) -> bool {
        matches!(
            self,
            DeployGate::InProgress { .. }
                | DeployGate::Waiting { .. }
                | DeployGate::Abandoned {
                    why: AbandonReason::Stalled,
                    ..
                }
        )
    }
}

/// A deploy's note that it is only WAITING for CI (the consumer's `ci_core_for`), beside the
/// claim in its own file. A field on the claim could not carry it: the guard's renewer
/// read-modify-writes the whole claim every [`CLAIM_RENEW_EVERY_MS`], so a cleared flag could
/// be written back after the wait ended, into the engine promote that must block. Only the
/// waiting thread writes this file, stamping it each wait tick and removing it before the
/// install, so it cannot outlive the wait.
///
/// WHY (2026-10-07, the 5090): since the consumer waits for CI's core instead of compiling
/// (#4844), it held the claim through waits of up to three hours. Every reader took that for
/// a build beside the core. The decode knee skipped every sample as `deploy_in_flight` (two
/// hours of Kimi's decodes unrecorded, so `decode_tps` read None to the grid allocator), and a
/// core that died mid-wait could not have been relaunched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitMarker {
    /// The deploy that is waiting: it must be the claim's own pid to count.
    pub pid: i32,
    /// Epoch-ms of the last wait tick.
    pub stamped_ms: u64,
    /// Older consumers did not distinguish admission from publication waits.
    #[serde(default)]
    pub kind: Option<WaitKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaitKind {
    Publication,
    Admission,
}

/// How long a wait tick's stamp vouches for the wait: three of the consumer's 60 s ticks. A
/// marker left by a consumer killed mid-wait goes stale here even if its pid is recycled.
pub const WAIT_MARKER_FRESH_MS: u64 = 3 * 60 * 1000;

/// PURE: the gate once the wait marker is read. A live deploy whose own fresh marker says it
/// is waiting on CI is [`DeployGate::Waiting`]; every other gate is unchanged.
pub fn with_wait(gate: DeployGate, marker: Option<&WaitMarker>, now_ms: u64) -> DeployGate {
    match gate {
        DeployGate::InProgress {
            pid,
            age_ms,
            target_sha,
        } if marker.is_some_and(|m| {
            m.pid == pid && now_ms.saturating_sub(m.stamped_ms) < WAIT_MARKER_FRESH_MS
        }) =>
        {
            DeployGate::Waiting {
                pid,
                age_ms,
                target_sha,
                kind: marker.and_then(|m| m.kind),
            }
        }
        gate => gate,
    }
}

/// The whole policy, pure and total. Every row is a real case, not a defensive branch.
pub fn decide(claim: Option<&DeployClaim>, owner_alive: bool, now_ms: u64) -> DeployGate {
    let Some(claim) = claim else {
        return DeployGate::Clear;
    };
    // Saturating: a claim stamped in the future (clock skew, a restored snapshot) reads as
    // age 0 and therefore blocks for its full window rather than being instantly expired.
    // Blocking a little too long is recoverable; launching a stale core is the bug.
    let age_ms = now_ms.saturating_sub(claim.started_ms);
    if !owner_alive {
        return DeployGate::Abandoned {
            pid: claim.pid,
            age_ms,
            why: AbandonReason::OwnerDead,
        };
    }
    let expired = if claim.renewed_ms == 0 {
        // A non-renewing writer: the old age rule, and nothing proves the pid is still ours.
        (age_ms >= CLAIM_MAX_AGE_MS).then_some(AbandonReason::Silent)
    } else if now_ms.saturating_sub(claim.renewed_ms) >= CLAIM_STALE_MS {
        Some(AbandonReason::Silent)
    } else {
        // Renewing: the owner is this deploy. Hung is judged by progress, or by age for a
        // writer that does not report progress.
        let hung = if claim.progress_ms == 0 {
            age_ms >= CLAIM_HARD_CAP_MS
        } else {
            now_ms.saturating_sub(claim.progress_ms) >= CLAIM_STALLED_MS
        };
        hung.then_some(AbandonReason::Stalled)
    };
    if let Some(why) = expired {
        return DeployGate::Abandoned {
            pid: claim.pid,
            age_ms,
            why,
        };
    }
    DeployGate::InProgress {
        pid: claim.pid,
        age_ms,
        target_sha: claim.target_sha.clone(),
    }
}

/// Where the claim lives, given the continuum root (`~/.continuum`).
pub fn claim_path(root: &Path) -> PathBuf {
    root.join("run").join("deploy.claim")
}

/// Publish a claim. Best-effort by design: if the file cannot be written the deploy still
/// proceeds — losing the guard degrades to today's behaviour (a possible stale autostart,
/// which `deploy-verify` still catches), whereas failing the deploy over an unwritable
/// advisory file would turn a hint into an outage.
pub fn write(root: &Path, claim: &DeployClaim) -> std::io::Result<()> {
    let path = claim_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string_pretty(claim) // disk format: the claim file every launcher and the core read
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Write-then-rename so a reader never observes a half-written claim.
    let tmp = path.with_extension(format!("claim.tmp.{}", claim.pid));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// Where the wait marker lives, beside the claim.
pub fn wait_marker_path(root: &Path) -> PathBuf {
    root.join("run").join("deploy.claim.waiting")
}

/// Stamp the wait marker for `pid` (each wait tick). Write-then-rename, like the claim.
pub fn mark_waiting(root: &Path, pid: i32, now_ms: u64) -> std::io::Result<()> {
    mark_waiting_for(root, pid, now_ms, WaitKind::Publication)
}

pub fn mark_waiting_for(root: &Path, pid: i32, now_ms: u64, kind: WaitKind) -> std::io::Result<()> {
    let path = wait_marker_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_string(&WaitMarker {
        pid,
        stamped_ms: now_ms,
        kind: Some(kind),
    }) // disk format: the wait marker file beside the claim
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension(format!("waiting.tmp.{pid}"));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)
}

/// Read the wait marker. A malformed one reads as None, which leaves a live claim blocking.
pub fn read_waiting(root: &Path) -> Option<WaitMarker> {
    let body = std::fs::read_to_string(wait_marker_path(root)).ok()?;
    serde_json::from_str(&body).ok()
}

/// End the wait: remove the marker if it is `pid`'s. Idempotent, like [`clear`], and
/// owner-scoped for the same reason.
pub fn clear_waiting(root: &Path, pid: i32) -> std::io::Result<()> {
    match read_waiting(root) {
        Some(marker) if marker.pid == pid => match std::fs::remove_file(wait_marker_path(root)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
        _ => Ok(()),
    }
}

/// The owner's renewal: stamp `renewed_ms` on the claim, and `progress_ms` too when its
/// process tree was `working` over the interval, but only if the claim on disk is still THIS
/// pid's (another deploy that took the gate after an abandonment is never overwritten).
/// Returns whether the claim is still ours; the renewer stops when it is not.
pub fn renew(root: &Path, pid: i32, now_ms: u64, working: bool) -> bool {
    match read(root) {
        Some(mut claim) if claim.pid == pid => {
            claim.renewed_ms = now_ms;
            if working {
                claim.progress_ms = now_ms;
            }
            write(root, &claim).is_ok()
        }
        _ => false,
    }
}

/// Whether a process name is a Rust compiler or build driver (`rustc`, `cargo`, with or
/// without `.exe`).
pub fn is_compiler(name: &str) -> bool {
    let stem = name.strip_suffix(".exe").unwrap_or(name); // unwrap_or: a name without .exe is its own stem
    stem == "rustc" || stem == "cargo"
}

/// Is the deploy WORKING over the last interval? Its own tree's CPU, OR a compiler burning CPU
/// anywhere on the host. The second covers an owner blocked on the shared target dir's cargo
/// lock (Cormac on #4524: 7240 at ~0% for 3 h+ behind another build). It is waiting on a
/// build that progresses, which is not hung; hung is no compile making progress on the
/// machine at all. `tree_cpu` is [`tree_cpu_percent`]; `host_compiler_cpu` sums
/// [`is_compiler`] processes.
pub fn deploy_working(tree_cpu: f32, host_compiler_cpu: f32) -> bool {
    tree_cpu >= WORKING_CPU_PERCENT || host_compiler_cpu >= WORKING_CPU_PERCENT
}

/// The CPU of `root` and every descendant, summed: `procs` is (pid, parent, cpu percent) for
/// every process. Pure, so the renewer's sampling stays a thin sysinfo read.
pub fn tree_cpu_percent(root: i32, procs: &[(i32, Option<i32>, f32)]) -> f32 {
    let mut in_tree = std::collections::HashSet::from([root]);
    // parents before children is not guaranteed, so grow the tree until it stops growing
    loop {
        let before = in_tree.len();
        for (pid, parent, _) in procs {
            if parent.is_some_and(|p| in_tree.contains(&p)) {
                in_tree.insert(*pid);
            }
        }
        if in_tree.len() == before {
            break;
        }
    }
    procs
        .iter()
        .filter(|(pid, _, _)| in_tree.contains(pid))
        .map(|(_, _, cpu)| cpu)
        .sum()
}

/// Read the current claim, if any. A malformed file reads as None: an unparseable advisory
/// note must not block launches forever, and the next deploy overwrites it.
pub fn read(root: &Path) -> Option<DeployClaim> {
    let body = std::fs::read_to_string(claim_path(root)).ok()?;
    serde_json::from_str(&body).ok()
}

/// Is the claim's owner (a `continuum reboot` process) still alive? One enumerator for
/// every platform (the old Windows arm matched the pid as a substring of `tasklist`'s
/// output, so pid 42 read alive whenever any pid containing "42" existed).
pub fn owner_alive(pid: i32) -> bool {
    u32::try_from(pid).is_ok_and(crate::process::is_alive)
}

/// The deploy in flight on this host, as the core sees it: `InProgress` while a live
/// `continuum reboot` holds the claim (from before its drain through the dark build and the
/// swap), `Waiting` while that deploy only waits for CI's core
/// (see [`WaitMarker`]), `Clear` otherwise. Abandoned claims read `Clear` here; sweeping
/// them is the CLI's job.
pub fn in_flight(root: &Path, now_ms: u64) -> DeployGate {
    let claim = read(root);
    let alive = claim.as_ref().is_some_and(|c| owner_alive(c.pid));
    with_wait(
        decide(claim.as_ref(), alive, now_ms),
        read_waiting(root).as_ref(),
        now_ms,
    )
}

/// Drop the claim, but only if it is still `pid`'s. Idempotent: a missing file, or a claim
/// another deploy now holds, is success with nothing removed.
///
/// Owner-scoped because an unconditional clear let one deploy delete ANOTHER's claim
/// (IntelMac, 2026-09-27): the 2989557f consumer failed its verify and its guard's drop
/// removed the claim the live dc9f3a111 build had written, so the tracker read nothing in
/// flight, started a third consumer, and that one checked out 8c24fde05 under the live
/// build, dooming it to the same DEPLOY MISMATCH. A release can only lose its own claim.
pub fn clear(root: &Path, pid: i32) -> std::io::Result<()> {
    match read(root) {
        Some(claim) if claim.pid == pid => match std::fs::remove_file(claim_path(root)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(pid: i32, started_ms: u64) -> DeployClaim {
        DeployClaim {
            pid,
            started_ms,
            target_sha: "deadbeef".into(),
            renewed_ms: 0,
            progress_ms: 0,
        }
    }

    // what this catches: THE regression — an implicit autostart minting a core from the
    // pre-swap installed image while a deploy is mid-build. Measured 2026-08-17: a 120s
    // monitor loop autostarted the OLD binary during a 530s build, it won the socket, and
    // `deploy-verify` reported build a87f7c871 for a deploy that shipped 6229b3762.
    #[test]
    fn a_live_deploy_blocks_an_implicit_launch_for_the_whole_build() {
        // Well inside a long build: still blocking.
        let g = decide(Some(&claim(4242, 1_000)), true, 1_000 + 530_000);
        assert!(g.blocks(), "a 530s-old live deploy must still block: {g:?}");
        match g {
            DeployGate::InProgress {
                pid, target_sha, ..
            } => {
                assert_eq!(pid, 4242);
                assert_eq!(
                    target_sha, "deadbeef",
                    "the refusal names the build it protects"
                );
            }
            other => panic!("expected InProgress, got {other:?}"),
        }
        // No claim at all is the overwhelmingly common case and must be free.
        assert_eq!(decide(None, false, 9_999), DeployGate::Clear);
    }

    // what this catches: the OPPOSITE failure — a claim that outlives its owner wedging the
    // machine, which is the airc `start gives up on a contended lock` defect (#355). A
    // killed reboot, a hung build, and a recycled pid must ALL decay back to launchable.
    #[test]
    fn an_abandoned_claim_never_wedges_the_machine() {
        // Owner died mid-deploy (kill -9, crash, power loss).
        let dead = decide(Some(&claim(4242, 1_000)), false, 2_000);
        assert!(!dead.blocks(), "a dead owner must not block: {dead:?}");
        assert!(matches!(
            dead,
            DeployGate::Abandoned {
                why: AbandonReason::OwnerDead,
                pid: 4242,
                ..
            }
        ));

        // Owner alive but the claim is older than any real build — hung, or a reused pid.
        let old = decide(Some(&claim(4242, 0)), true, CLAIM_MAX_AGE_MS);
        assert!(!old.blocks(), "an expired claim must not block: {old:?}");
        assert!(matches!(
            old,
            DeployGate::Abandoned {
                why: AbandonReason::Silent,
                ..
            }
        ));

        // One millisecond under the cap still blocks — the boundary is not off by one.
        assert!(decide(Some(&claim(4242, 0)), true, CLAIM_MAX_AGE_MS - 1).blocks());
    }

    // what this catches: the ceiling being sized against the machines that report FIRST.
    // Measured 2026-09-18 on the Intel tier: a 4,197 s warm build under a 1 h ceiling, so
    // the claim expired at minute 60 — inside the last ten minutes of the build, the exact
    // window the guard protects — `blocks()` went false, and deploy.stranded fired at claim
    // age 66.2 min for a deploy that validated its artifact at 70.0 min. The failure is
    // SILENT: an expired advisory guard is indistinguishable from no guard.
    #[test]
    fn the_claim_outlives_the_slowest_build_on_record_with_room_to_spare() {
        // The whole of a real build must block — the pre-fix ceiling fails this outright.
        assert!(
            decide(Some(&claim(4242, 0)), true, SLOWEST_OBSERVED_BUILD_MS).blocks(),
            "a claim must still block at the end of the slowest build we have measured \
             ({SLOWEST_OBSERVED_BUILD_MS} ms); it is the swap window that needs the guard"
        );
        // And with margin, so the NEXT slower tier does not rediscover this the hard way.
        assert!(
            CLAIM_MAX_AGE_MS >= SLOWEST_OBSERVED_BUILD_MS * 2,
            "the ceiling ({CLAIM_MAX_AGE_MS} ms) must comfortably exceed the slowest build \
             ({SLOWEST_OBSERVED_BUILD_MS} ms), not merely clear it"
        );
    }

    // what this catches: clock skew making a claim instantly "expired". A claim stamped in
    // the future must read as brand new (block), not as maximally old (launch anyway) —
    // an underflow here would silently disable the guard on any box with a skewed clock.
    // what this catches: card 2b226917 — a LIVE deploy expiring on age. The IntelMac's warm
    // build for 2989557f took 275 min; at 4 h the claim read Expired, the tracker started a
    // second consumer over the live one, and the finished build was never handed off. A
    // renewing claim must block for as long as its owner renews, go stale on silence (a dead
    // or recycled pid) within CLAIM_STALE_MS, and still yield past the hard cap (a hung build);
    // a claim from a writer that never renews keeps the old age rule during the roll.
    #[test]
    fn a_renewing_claim_blocks_a_slow_build_and_expires_on_silence_not_age() {
        let min = 60 * 1000;
        let renewing = |started_ms: u64, renewed_ms: u64| DeployClaim {
            pid: 4242,
            started_ms,
            target_sha: "2989557f".into(),
            renewed_ms,
            progress_ms: 0,
        };
        // 275 min into the build, renewed a minute ago: still in progress.
        let now = 275 * min;
        assert!(
            decide(Some(&renewing(0, now - min)), true, now).blocks(),
            "a slow live build must keep the gate"
        );
        // The same claim silent for CLAIM_STALE_MS: abandoned, and said as Silent.
        let g = decide(Some(&renewing(0, now - CLAIM_STALE_MS)), true, now);
        assert!(
            matches!(
                g,
                DeployGate::Abandoned {
                    why: AbandonReason::Silent,
                    ..
                }
            ),
            "{g:?}"
        );
        // Renewing, but past the hard cap: a hung build yields.
        let hung = CLAIM_HARD_CAP_MS + min;
        assert!(
            !decide(Some(&renewing(0, hung - min)), true, hung).blocks(),
            "a hung build must not block forever"
        );
        // A non-renewing writer (renewed_ms = 0): the old rule, 3 h blocks, 4 h does not.
        assert!(decide(Some(&renewing(0, 0)), true, 180 * min).blocks());
        assert!(!decide(Some(&renewing(0, 0)), true, CLAIM_MAX_AGE_MS).blocks());
        // The dead owner still wins over any renewal stamp.
        assert!(matches!(
            decide(Some(&renewing(0, now)), false, now),
            DeployGate::Abandoned {
                why: AbandonReason::OwnerDead,
                ..
            }
        ));
    }

    // what this catches: card 80ead731 — the 12 h cap abandoning a LIVE, renewing, COMPILING
    // owner on the IntelMac (2026-09-28); a second consumer then checked out a new tip under
    // the live build. A progress-reporting claim blocks at any age while its tree works, is
    // hung only after CLAIM_STALLED_MS without work, and still goes stale on silence. A renewal
    // stamps progress only when working, and the tree's CPU includes every descendant (the
    // rustc under cargo under the reboot), not the idle owner alone.
    #[test]
    fn a_compiling_owner_never_expires_on_age_and_a_workless_one_is_hung() {
        let min = 60 * 1000;
        let at = |started_ms: u64, renewed_ms: u64, progress_ms: u64| DeployClaim {
            pid: 7240,
            started_ms,
            target_sha: "f03812d9e".into(),
            renewed_ms,
            progress_ms,
        };
        let now = 15 * 60 * min; // 15 h into the build, past the old 12 h cap
        assert!(
            decide(Some(&at(0, now - min, now - min)), true, now).blocks(),
            "compiling at 15 h: still in flight"
        );
        let hung = decide(Some(&at(0, now - min, now - CLAIM_STALLED_MS)), true, now);
        assert!(
            matches!(
                hung,
                DeployGate::Abandoned {
                    why: AbandonReason::Stalled,
                    ..
                }
            ),
            "renewing but workless for an hour: {hung:?}"
        );
        assert!(
            !decide(Some(&at(0, now - CLAIM_STALE_MS, now - min)), true, now).blocks(),
            "silence still expires"
        );

        let root =
            std::env::temp_dir().join(format!("deploy-claim-progress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write(&root, &at(1_000, 1_000, 1_000)).expect("write");
        assert!(renew(&root, 7240, 5_000, false));
        assert_eq!(
            read(&root).map(|c| (c.renewed_ms, c.progress_ms)),
            Some((5_000, 1_000)),
            "an idle interval renews without progress"
        );
        assert!(renew(&root, 7240, 9_000, true));
        assert_eq!(
            read(&root).map(|c| (c.renewed_ms, c.progress_ms)),
            Some((9_000, 9_000))
        );
        let _ = std::fs::remove_dir_all(&root);

        // reboot 7240 (idle) -> cargo 25000 (idle) -> rustc 34000 (compiling); 99 is unrelated
        let procs = [
            (7240, Some(1), 0.2),
            (25000, Some(7240), 0.1),
            (34000, Some(25000), 96.0),
            (99, Some(1), 80.0),
        ];
        assert!(
            tree_cpu_percent(7240, &procs) >= WORKING_CPU_PERCENT,
            "the rustc under cargo is the owner's work"
        );
        assert!(
            tree_cpu_percent(25000, &procs[..2]) < WORKING_CPU_PERCENT,
            "an idle cargo is not working"
        );
        // Cormac on #4524: an owner blocked on the cargo lock behind ANOTHER build is waiting on
        // progress, not hung; with no compiler busy anywhere on the host, it is hung.
        assert!(
            deploy_working(0.1, 97.0),
            "lock-blocked behind a compiling build: working"
        );
        assert!(
            !deploy_working(0.1, 0.4),
            "nothing compiling anywhere: hung"
        );
        assert!(is_compiler("rustc") && is_compiler("cargo.exe") && !is_compiler("rustfmt"));
        // card 634f644d: however expiry guesses, a LIVE owner excludes the next deploy (it
        // never releases the deploy tree), while a launch is not wedged by it; only a dead
        // owner frees both.
        assert!(
            hung.excludes_deploy() && !hung.blocks(),
            "hung and alive: no new deploy, but cores may launch"
        );
        // Cormac on #4524: a SILENT claim may be a recycled pid, so it must release, or a
        // stranger's process would exclude deploys forever.
        let silent = decide(
            Some(&at(0, now - CLAIM_STALE_MS, now - CLAIM_STALE_MS)),
            true,
            now,
        );
        assert!(
            matches!(
                silent,
                DeployGate::Abandoned {
                    why: AbandonReason::Silent,
                    ..
                }
            ) && !silent.excludes_deploy()
        );
        let dead = decide(Some(&at(0, now - min, now - min)), false, now);
        assert!(
            !dead.excludes_deploy() && !dead.blocks(),
            "a dead owner releases the deploy tree"
        );
    }

    // what this catches: the renewer overwriting a claim another deploy took after this
    // one was abandoned. It restamps only its own pid's claim and reports when it lost it.
    #[test]
    fn renew_stamps_only_its_own_claim() {
        let root = std::env::temp_dir().join(format!("deploy-claim-renew-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut mine = claim(4242, 1_000);
        mine.renewed_ms = 1_000;
        write(&root, &mine).expect("write");
        assert!(renew(&root, 4242, 5_000, false), "its own claim renews");
        assert_eq!(read(&root).map(|c| c.renewed_ms), Some(5_000));
        assert!(
            !renew(&root, 9999, 6_000, true),
            "a foreign pid never restamps"
        );
        assert_eq!(
            read(&root).map(|c| (c.pid, c.renewed_ms)),
            Some((4242, 5_000))
        );
        clear(&root, 4242).expect("clear");
        assert!(
            !renew(&root, 4242, 7_000, true),
            "no claim: nothing to renew, and the renewer stops"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_future_stamped_claim_reads_as_new_not_as_ancient() {
        let g = decide(Some(&claim(7, 10_000)), true, 1_000);
        assert!(g.blocks(), "future-stamped claim must still block: {g:?}");
    }

    // what this catches: round-trip through the real files; that clear() removes only its
    // own pid's claim (regression for the 2026-09-27 IntelMac loop: a failed deploy's drop
    // deleted the live build's claim and a third consumer checked out under it); that
    // clear() is idempotent (the RAII release runs on paths where the claim may already be
    // gone); and that a corrupt file cannot block launches forever.
    #[test]
    fn claims_round_trip_and_degrade_safely_on_disk() {
        let dir = std::env::temp_dir().join(format!("continuum-claim-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(read(&dir), None, "no claim on a fresh root");
        let c = claim(1234, 5_000);
        write(&dir, &c).expect("write a claim");
        assert_eq!(read(&dir).as_ref(), Some(&c), "claims round-trip verbatim");

        clear(&dir, 9999).expect("a foreign clear is not an error");
        assert_eq!(
            read(&dir).as_ref(),
            Some(&c),
            "another deploy's release never removes this claim"
        );
        clear(&dir, 1234).expect("clear");
        assert_eq!(read(&dir), None, "the owner's release removes it");
        clear(&dir, 1234).expect("clear is idempotent — the release path may run twice");

        std::fs::write(claim_path(&dir), "{not json").expect("corrupt the claim");
        assert_eq!(
            read(&dir),
            None,
            "a corrupt claim reads as absent, never as a block"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (2026-09-16, the decode knee fell 4 → 2 on samples taken inside its
    // own reboot's warm build): the core's read of the claim — a claim held by a LIVE
    // process is a deploy in flight; one whose owner is gone reads Clear without anyone
    // sweeping it; no file reads Clear.
    #[test]
    fn the_core_reads_a_live_claim_as_a_deploy_in_flight_and_a_dead_one_as_clear() {
        let dir =
            std::env::temp_dir().join(format!("deploy-claim-in-flight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = 1_700_000_000_000u64;
        assert_eq!(
            in_flight(&dir, now),
            DeployGate::Clear,
            "no claim = no deploy"
        );
        // Our own pid is alive by definition.
        write(&dir, &claim(std::process::id() as i32, now - 1_000)).expect("write");
        assert!(
            in_flight(&dir, now).blocks(),
            "a live owner's claim is a deploy in flight"
        );
        // A pid no process holds (pid_max is 99998 on macOS, 4194304 on Linux; i32::MAX is neither).
        write(&dir, &claim(i32::MAX, now - 1_000)).expect("write");
        assert!(
            !in_flight(&dir, now).blocks(),
            "a dead owner's claim never blocks"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // what this catches (the 5090, 2026-10-07): a deploy WAITING on CI read as a build beside
    // the core. The knee skipped two hours of decodes as `deploy_in_flight` and the grid saw
    // decode_tps None. A wait must not block, yet must still exclude a second deploy; and only
    // the claim's own fresh marker makes it a wait, so a stale or foreign marker never lifts
    // a real swap's block.
    #[test]
    fn a_deploy_waiting_on_ci_excludes_another_deploy_but_blocks_nothing() {
        let now = 10_000_000u64;
        let live = decide(Some(&claim(4242, 1_000)), true, now);
        let mark = |pid, stamped_ms| WaitMarker {
            pid,
            stamped_ms,
            kind: Some(WaitKind::Publication),
        };
        let waiting = with_wait(live.clone(), Some(&mark(4242, now - 60_000)), now);
        assert!(
            matches!(waiting, DeployGate::Waiting { pid: 4242, .. }),
            "{waiting:?}"
        );
        assert!(
            !waiting.blocks(),
            "a wait is not a swap: launches and decode samples go on"
        );
        assert!(
            waiting.excludes_deploy(),
            "a second deploy would check out a tree under the wait"
        );
        // Not a wait: no marker, another deploy's marker, or a marker past its freshness.
        assert_eq!(with_wait(live.clone(), None, now), live);
        assert_eq!(with_wait(live.clone(), Some(&mark(7, now)), now), live);
        assert_eq!(
            with_wait(
                live.clone(),
                Some(&mark(4242, now - WAIT_MARKER_FRESH_MS)),
                now
            ),
            live
        );
        // A marker never makes a claim out of nothing, nor revives an abandoned one.
        assert_eq!(
            with_wait(DeployGate::Clear, Some(&mark(4242, now)), now),
            DeployGate::Clear
        );
        let dead = decide(Some(&claim(4242, 1_000)), false, now);
        assert_eq!(with_wait(dead.clone(), Some(&mark(4242, now)), now), dead);
    }

    // Admission must remain visible without blocking serving or allowing a second deploy.
    // Legacy markers cannot be reported as publication evidence they never recorded.
    #[test]
    fn admission_and_legacy_waits_preserve_custody_without_inventing_a_reason(
    ) -> Result<(), serde_json::Error> {
        let now = 10_000_000;
        let live = decide(Some(&claim(4242, 1_000)), true, now);
        let admission = WaitMarker {
            pid: 4242,
            stamped_ms: now,
            kind: Some(WaitKind::Admission),
        };
        let encoded = serde_json::to_string(&admission)?;
        let decoded: WaitMarker = serde_json::from_str(&encoded)?;
        let gate = with_wait(live.clone(), Some(&decoded), now);
        assert!(matches!(
            gate,
            DeployGate::Waiting {
                kind: Some(WaitKind::Admission),
                ..
            }
        ));
        assert!(!gate.blocks() && gate.excludes_deploy());
        let legacy: WaitMarker = serde_json::from_str(r#"{"pid":4242,"stamped_ms":10000000}"#)?;
        let gate = with_wait(live, Some(&legacy), now);
        assert!(matches!(gate, DeployGate::Waiting { kind: None, .. }));
        assert!(!gate.blocks() && gate.excludes_deploy());
        Ok(())
    }

    // what this catches: the marker's life on disk, as the core reads it. While its own deploy
    // waits, the core reads Waiting; once the wait clears it (before the engine promote) the
    // same claim blocks again; and a clear by another pid removes nothing.
    #[test]
    fn the_core_reads_its_deploys_wait_and_the_block_returns_when_the_wait_ends() {
        let dir = std::env::temp_dir().join(format!("deploy-claim-waiting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pid = std::process::id() as i32;
        let now = 1_700_000_000_000u64;
        write(&dir, &claim(pid, now - 1_000)).expect("write");
        mark_waiting(&dir, pid, now).expect("mark");
        let gate = in_flight(&dir, now);
        assert!(!gate.blocks() && gate.excludes_deploy(), "{gate:?}");
        clear_waiting(&dir, pid + 1).expect("a foreign clear is a no-op");
        assert!(
            !in_flight(&dir, now).blocks(),
            "another pid cannot end this deploy's wait"
        );
        clear_waiting(&dir, pid).expect("clear");
        assert!(
            in_flight(&dir, now).blocks(),
            "the wait ended: the claim blocks the swap again"
        );
        clear_waiting(&dir, pid).expect("clearing twice is fine");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
