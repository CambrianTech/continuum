//! THE DEPLOY TRACKER MODULE — the fleet's cadence-deploy DECISION, in Rust, wiring the
//! pure core ([`continuum_cli_lifecycle::deploy_tracker`]) to git/gh and the supervisor seam.
//!
//! Joel, 2026-09-17: "It's supposed to be rust for infrastructure not shell jacks." The
//! decision that `tools/scripts/track-canary.sh` (bash + launchd, Unix-only) makes now
//! runs here as a `ServiceModule` — one binary, every platform. It never reboots IN
//! PROCESS: on a deploy verdict it records a [`DeployRequest`] (the seam) and hands it to
//! the [`DeployActuator`], which launches the consumer verb detached from this core and
//! keeps the receipt — unless another owner (the bash tracker's agent, the operator
//! switch) is installed on this node, in which case the request is left for it.
//!
//! The request is IDEMPOTENT BY TIP: written once when the tip first differs, left
//! standing on every later tick (its `requested_ms` is when the deploy was first asked).
//! Until 2026-09-20 it was re-stamped every 300 s tick, so `elapsed_ms` never passed the
//! stranded grace and `deploy.stranded` could not fire — a dead request looked exactly
//! like a fresh one, forever (the 5090: 214 `request_written` rows, nothing consumed).
//!
//! Shape (canonical `ServiceModule`): its own tick, git/gh gathered OFF the tick via
//! `bounded_command::probe` (a launch-path probe gets a bound + a named outcome, the 9/5
//! law), the pure [`decide`] applied, a probe at every seam. A source outage DEGRADES
//! (`SourceUnavailable`) — the running build stands, never a wedge, never a deploy on a
//! guess. `gh` manages its own rate-limiting, so the reqwest rate-limit primitive
//! (`continuum_fetch::rate_limit`, for direct HF calls) is not threaded here.

use continuum_base::time::EpochMs;
use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::modules::deploy_actuator::{ActuateOutcome, DeployActuator};
use continuum_cli_lifecycle::deploy_tracker::{decide, Checks, ChecksFault, DeployRequest, DeploySource, DeployVerdict, Hold, RequestOutcome, TickInputs};
use crate::runtime::{CommandResult, ModuleConfig, ModulePriority, ServiceModule};

/// The deploy tracker checks the tip on this cadence.
pub const DEPLOY_TRACK_INTERVAL: Duration = Duration::from_secs(300);
const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const GH_TIMEOUT: Duration = Duration::from_secs(20);

/// The running core's build SHA — the compile-time constant the binary was stamped with,
/// which IS the SHA a fresh deploy would replace.
fn running_sha() -> &'static str {
    env!("CONTINUUM_BUILD_GIT_SHA")
}

/// The events whose check-suites ARE the tip's own verdict. A suite some other event
/// attached to the same sha (a `schedule`, a `workflow_run` chained off another branch)
/// judged something else and merely landed here.
const OWN_SUITE_EVENTS: [&str; 3] = ["push", "pull_request", "workflow_dispatch"];

/// Workflows whose check-runs are NEVER the tip's verdict, by path, whatever event started
/// them. `promote-main` (card 7c0990b0) runs on the default branch on a schedule AND by
/// hand (`workflow_dispatch`, an own-suite event); it moves main to canary's tip and its
/// failure says nothing about the tip's code — a red run there must not read as a red
/// tip and refuse every deploy on the fleet (the #4243 shape, by a different door).
/// `core-binaries` (#4691) PUBLISHES the tip's prebuilt core: 44-73 min per macOS leg,
/// and `cancel-in-progress` on the branch, so every push cancels the previous tip's run.
/// Counted as a verdict it held the M5 at `ChecksPending` for 2.5 h across five merges on
/// 2026-10-04 (no deploy landed between 01:36Z and 04:00Z). It judges nothing about the
/// code; the deploy consumer waits for its artifact on its own budget (#4702), and a tip
/// whose suites are green is deployable the moment they are.
/// `rust-warm-cache` (card 28463ba7) saves the shared Rust target cache on each canary push,
/// one at a time; a newer push cancels the older one still queued. It gates nothing. As a job
/// of Continuum Rust Tests its cancellation made that run conclude `cancelled`, read as Red, so
/// no published build of the commit could deploy (enrico, 2026-10-27: 791328aab, 8d6656f11).
const NON_DEPLOY_WORKFLOW_PATHS: [&str; 3] = [
    ".github/workflows/promote-main.yml",
    ".github/workflows/core-binaries.yml",
    ".github/workflows/rust-warm-cache.yml",
];

/// The tip's verdict plus what the read excluded — the numbers a probe wants when a
/// verdict surprises someone reading the tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TipChecks {
    pub checks: Checks,
    /// Check-runs on the sha in total.
    pub total: usize,
    /// Check-runs excluded as not the tip's own (some other event's suite). Zero when the
    /// workflow-runs read did not answer and every check counted.
    pub excluded: usize,
    /// The workflow-runs read answered, so the own-suite filter applied.
    pub filtered: bool,
}

/// Map GitHub's check-runs JSON (+ the sha's workflow-runs JSON) to a [`Checks`] verdict —
/// the ONE rule for the tip, the same one `track-canary.sh::tip_checks` applies: any
/// hard-failed run is red, any not-completed run is pending, all-completed is green, and
/// NO runs is unknown (never green — a tip with no CI yet must wait, not deploy).
///
/// Judged over the checks the tip's OWN push ran. 2026-09-20 00:06Z a weekly SCHEDULED
/// audit (Node-era paths, fails every Sunday) landed a failure on the canary tip and the
/// all-checks read said "red", refusing every deploy on the fleet until a new tip appeared
/// (#4243 fixed the shell copy of this rule; this is the Rust copy, the only one the
/// Windows `deploy-consume` reads). So: the workflow runs for the sha carry the triggering
/// event, and only check-runs from suites started by [`OWN_SUITE_EVENTS`] count — minus
/// the suites of [`NON_DEPLOY_WORKFLOW_PATHS`], which judge nothing about the tip. The runs
/// API answered with no such suite = unknown, never "green by absence". The runs API did
/// not answer (`None` or not JSON) = every check counts, as before — a degraded read, not
/// a lie. Pure over the JSON bodies so it is assertable without gh.
pub fn parse_tip_checks(check_runs_body: &str, workflow_runs_body: Option<&str>) -> TipChecks {
    let unknown = |total, excluded, filtered| TipChecks { checks: Checks::Unknown, total, excluded, filtered };
    let Ok(v) = serde_json::from_str::<Value>(check_runs_body) else {
        return unknown(0, 0, false);
    };
    let all: Vec<&Value> = v
        .get("check_runs")
        .and_then(|r| r.as_array())
        .map(|r| r.iter().collect())
        .unwrap_or_default(); // unwrap_or_default: no check_runs array = zero checks = Unknown below
    let own_suites: Option<std::collections::HashSet<u64>> = workflow_runs_body
        .and_then(|b| serde_json::from_str::<Value>(b).ok())
        .and_then(|w| w.get("workflow_runs")?.as_array().cloned())
        .map(|runs| {
            runs.iter()
                .filter(|r| r.get("event").and_then(|e| e.as_str()).is_some_and(|e| OWN_SUITE_EVENTS.contains(&e)))
                .filter(|r| !r.get("path").and_then(|p| p.as_str()).is_some_and(|p| NON_DEPLOY_WORKFLOW_PATHS.contains(&p)))
                .filter_map(|r| r.get("check_suite_id").and_then(|id| id.as_u64()))
                .collect()
        });
    let filtered = own_suites.is_some();
    let runs: Vec<&Value> = match &own_suites {
        Some(own) => all
            .iter()
            .copied()
            .filter(|c| c.get("check_suite").and_then(|s| s.get("id")).and_then(|id| id.as_u64()).is_some_and(|id| own.contains(&id)))
            .collect(),
        None => all.clone(),
    };
    let total = all.len();
    let excluded = total - runs.len();
    if runs.is_empty() {
        return unknown(total, excluded, filtered);
    }
    let hard_fail = ["failure", "timed_out", "cancelled", "action_required"];
    let checks = if runs.iter().any(|r| {
        r.get("conclusion")
            .and_then(|c| c.as_str())
            .map(|c| hard_fail.contains(&c))
            .unwrap_or(false) // unwrap_or: a run with no conclusion is not a hard-fail
    }) {
        Checks::Red
    } else if runs
        .iter()
        .any(|r| r.get("status").and_then(|s| s.as_str()) != Some("completed"))
    {
        Checks::Pending
    } else {
        Checks::Green
    };
    TipChecks { checks, total, excluded, filtered }
}

/// The git+gh source of the deployable tip. Reads the tracked branch's tip SHA (after a
/// bounded fetch) and its check-state, all through `bounded_command::probe`.
///
/// The CHECKOUT is not held here: it is resolved on every read through
/// [`crate::runtime::tracked_checkout`] (card 790c6bcb — the IntelMac tracked a pruned
/// lease worktree for 4.5 hours because the dir was resolved once at construction and its
/// disappearance read as "git fetch absent"). A checkout that is gone is named by path.
struct GitGhDeploySource {
    branch: String,
}

impl GitGhDeploySource {
    /// `CONTINUUM_TRACK_BRANCH` (default `canary`). The checkout and the origin repo are
    /// read per tick, not here.
    fn from_env() -> Self {
        let branch = continuum_base::config_env::read("CONTINUUM_TRACK_BRANCH")
            .unwrap_or_else(|| "canary".to_string()); // unwrap_or_else: no branch configured = the canary default
        Self { branch }
    }
}

/// The checkout to track, resolved NOW, as the tick's source error when there is none.
fn checkout_now() -> Result<PathBuf, String> {
    match crate::runtime::tracked_checkout::tracked_checkout() {
        Ok(Some(dir)) => Ok(dir),
        Ok(None) => Err(format!(
            "no checkout configured ({})",
            crate::runtime::tracked_checkout::TRACK_REPO_DIR_KEY
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// `owner/name` from the checkout's origin remote (github only) — nothing hardcoded, the
/// tenant-neutrality law: this repo is for other people and their orgs.
fn origin_repo(repo_dir: &std::path::Path) -> Option<String> {
    let dir = repo_dir.to_string_lossy();
    let out = crate::system_resources::bounded_command::probe(
        "git",
        &["-C", &dir, "remote", "get-url", "origin"],
        GIT_TIMEOUT,
    );
    let url = out.stdout_if_ok()?.trim();
    let after_host = url
        .rsplit_once("github.com")
        .map(|(_, r)| r.trim_start_matches([':', '/']))
        .unwrap_or(url); // unwrap_or: a non-github URL passes through unchanged
    Some(after_host.trim_end_matches(".git").trim_matches('/').to_string())
}

/// Read one exact revision with the same bounded source and suite policy used by tracking.
/// Call from a blocking task (both callers do): the origin read and the GitHub budget's file
/// I/O run on it, and the two check reads are driven on the runtime from it. Both go through
/// the code/github client in the budget's deferrable Beacon share. A missing origin, or either
/// read held back or failed, is Unknown (the node waits a tick, never deploys on a guess); an
/// unreadable budget is a fault, returned as one.
pub fn revision_checks(repo_dir: &std::path::Path, tip: &str) -> Result<Checks, ChecksFault> {
    use continuum_hands::commands::code::github::{poll_gh_within, GhRunError};
    let repo = origin_repo(repo_dir).ok_or_else(|| ChecksFault::NoOrigin { checkout: repo_dir.to_path_buf() })?;
    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return Err(ChecksFault::NoRuntime) };
    // Both reads ask gh for ONLY the fields `parse_tip_checks` uses: the raw bodies
    // (31 KB and 90 KB on a canary tip, growing with every check) overran the 64 KB
    // probe capture, the runs body arrived cut in half, and #4706's exclusion never
    // applied: every node waited on the 44-73 min core-binaries legs.
    let read = |path: String, jq: &str| -> Result<Result<String, GhRunError>, ChecksFault> {
        let args = vec!["api".to_string(), path, "--jq".to_string(), jq.to_string()];
        match runtime.block_on(poll_gh_within(repo_dir, &args, GH_TIMEOUT)) {
            Err(GhRunError::Budget { args, why }) => Err(ChecksFault::Budget { args, why }),
            answered => Ok(answered),
        }
    };
    let check_runs = read(
        format!("repos/{repo}/commits/{tip}/check-runs?per_page=100"),
        "{check_runs: [.check_runs[] | {name, status, conclusion, check_suite: {id: .check_suite.id}}]}",
    )?;
    // The sha's workflow runs carry the triggering EVENT the check-runs body lacks;
    // without them a scheduled audit's failure reads as the tip's own (#4243).
    let runs = match &check_runs {
        Ok(_) => Some(read(
            format!("repos/{repo}/actions/runs?head_sha={tip}&per_page=100"),
            "{workflow_runs: [.workflow_runs[] | {event, path, check_suite_id}]}",
        )?),
        Err(_) => None,
    };
    let unread = [Some(&check_runs), runs.as_ref()].into_iter().flatten().find_map(|r| r.as_ref().err()).map(ToString::to_string);
    let read = judged(check_runs.as_deref().ok(), runs.as_ref().and_then(|r| r.as_deref().ok()));
    if read.excluded > 0 || !read.filtered {
        continuum_base::probe!(
            class = "deploy.tip.checks",
            tip = tip,
            checks = ?read.checks,
            total = read.total,
            excluded = read.excluded,
            filtered = read.filtered,
            unread = ?unread,
            "the tip's verdict is judged over its own push's suites; excluded = another event's check-runs on the same sha; unread = a read the budget held or gh failed, so the verdict is Unknown"
        );
    }
    Ok(read.checks)
}

/// A tip's verdict from its two reads: both must have answered, and the own-suite filter must
/// have applied, or it is Unknown. A green check-runs read with the workflow-runs read held back,
/// empty or malformed must not authorize a deploy, so the all-checks degradation of
/// [`parse_tip_checks`] never decides a deploy here. The counts of an unfiltered read are kept,
/// so the probe still says what was seen.
fn judged(check_runs: Option<&str>, workflow_runs: Option<&str>) -> TipChecks {
    match (check_runs, workflow_runs) {
        (Some(check_runs), Some(workflow_runs)) => match parse_tip_checks(check_runs, Some(workflow_runs)) {
            read if read.filtered => read,
            unfiltered => TipChecks { checks: Checks::Unknown, ..unfiltered },
        },
        _ => TipChecks { checks: Checks::Unknown, total: 0, excluded: 0, filtered: false },
    }
}

#[async_trait]
impl DeploySource for GitGhDeploySource {
    async fn build_key(&self, tip: &str) -> Option<String> {
        let tip = tip.to_string();
        tokio::task::spawn_blocking(move || {
            let dir = checkout_now().ok()?.to_string_lossy().into_owned();
            let mut args = vec!["-C".to_string(), dir];
            args.extend(continuum_cli_lifecycle::prebuilt_artifact::build_key_log_args(&tip));
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            crate::system_resources::bounded_command::probe("git", &args, GIT_TIMEOUT)
                .stdout_if_ok()
                .map(|out| out.trim().to_string())
                .filter(|key| !key.is_empty())
        })
        .await
        .ok()
        .flatten()
    }

    async fn tip(&self) -> Result<Option<(String, Checks)>, String> {
        let branch = self.branch.clone();
        let (repo_dir, tip) = tokio::task::spawn_blocking(move || {
            use crate::system_resources::bounded_command::probe;
            // The checkout, resolved for THIS tick: gone or not a repo is said by path.
            let repo_dir = checkout_now()?;
            let dir = repo_dir.to_string_lossy().into_owned();
            // Fetch (bounded); a fetch failure is a source outage, not a deploy trigger.
            let fetched = probe("git", &["-C", &dir, "fetch", "-q", "origin", &branch], GIT_TIMEOUT);
            if fetched.stdout_if_ok().is_none() && fetched.outcome() != "ok" {
                return Err(format!("git fetch {branch} {}", fetched.outcome()));
            }
            let tip_out = probe("git", &["-C", &dir, "rev-parse", &format!("origin/{branch}")], GIT_TIMEOUT);
            let Some(tip) = tip_out.stdout_if_ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
                return Err(format!("git rev-parse origin/{branch} {}", tip_out.outcome()));
            };
            Ok::<_, String>((repo_dir, tip))
        })
        .await
        .map_err(|e| format!("deploy-source task join error: {e}"))??;
        let newest_key = self.build_key(&tip).await.unwrap_or_else(|| tip.clone()); // unwrap_or_else: unresolved build key names only the fetched tip
        if continuum_cli_lifecycle::deploy_tracker::running_satisfies(running_sha(), &tip, Some(&newest_key)) {
            // up to date: the tip changed no build input. Said, so it never reads as a stall.
            continuum_base::probe!(class = "deploy.track.current", tip = %tip, build_key = %newest_key, running = running_sha(),
                "the running build already is the tip's newest build: nothing to deploy");
            return Ok(Some((tip, Checks::Unknown))); // equality satisfies without authorizing a different revision
        }
        let repo = repo_dir.clone();
        let target = tip.clone();
        let candidates = tokio::task::spawn_blocking(move ||
            super::deploy_candidate::deploy_candidates(&repo, Some(running_sha()), &target, &newest_key))
            .await.map_err(|e| format!("deploy-candidates task join error: {e}"))?;
        match super::deploy_candidate::deployable_candidate(&repo_dir, &candidates).await? {
            Some(candidate) => Ok(Some((candidate, Checks::Green))),
            None => {
                // waiting on CI to publish: named, with what was looked for (card 0129ec9e)
                continuum_base::probe!(class = "deploy.track.unpublished", tip = %tip, running = running_sha(),
                    candidates = %candidates.join(","), "no deploy candidate has a published, authorized build for this platform yet: waiting for CI");
                Ok(Some((tip, Checks::Unknown))) // no platform publication: wait
            }
        }
    }
}

/// The deploy hold, read as a substrate fact from `state/deploy-hold` — a JSON [`Hold`]
/// (new form, with a TTL), or, for a legacy bash-written text file, a TTL-LESS hold whose
/// reason is the file's text (so an old hold is still honored AND flagged stale by the
/// pure core, the ee76c0df fix). `None` = no hold.
fn read_hold(state_dir: &std::path::Path) -> Option<Hold> {
    continuum_cli_lifecycle::deploy_hold_file::read(state_dir).honored()
}

/// Atomically record the deploy request the supervisor consumes.
/// The recorded request, if one stands. The other half of [`write_deploy_request`] —
/// until this existed the seam was write-only and nothing ever learned whether what was
/// asked for arrived.
fn read_deploy_request(state_dir: &std::path::Path) -> Option<DeployRequest> {
    let text = std::fs::read_to_string(state_dir.join("deploy-request.json")).ok()?;
    serde_json::from_str::<DeployRequest>(&text).ok()
}

/// Retire a request the running build has satisfied. Removing the file IS the record
/// that it settled: a later tick finds nothing owed rather than re-deciding a deploy that
/// already happened, and an operator reading the state dir sees only what is outstanding.
fn clear_deploy_request(state_dir: &std::path::Path) {
    let _ = std::fs::remove_file(state_dir.join("deploy-request.json"));
}

/// Record `req` through the `state` disk class (`<continuum home>/state`, the directory
/// [`read_deploy_request`] reads and the consumer's `deploy_request_path` names): replaced whole, so
/// a reader sees the old request or the new one. A failed write is said; the next tick writes again.
fn write_deploy_request(req: &DeployRequest) {
    let written = serde_json::to_vec_pretty(req).map_err(std::io::Error::other).and_then(|bytes| {
        crate::system_resources::disk_reporters::ClassWriter::of("state")?
            .replace(std::path::Path::new("deploy-request.json"), &bytes)
    });
    if let Err(error) = written {
        continuum_base::probe!(
            class = "deploy.track.request_unwritten",
            tip = req.tip_sha.as_str(),
            error = %error,
            "the deploy request could not be recorded; the next tick records it again"
        );
    }
}

pub struct DeployTrackerModule {
    source: Box<dyn DeploySource>,
    root: PathBuf,
    /// `<root>/state` — joined once here, not twice per tick (card 948c30c2, row 14).
    state_dir: PathBuf,
    /// The tip last reported as stranded, so a durable condition is said ONCE rather than
    /// every tick — the chatty-floor failure that buries the line it exists to surface.
    stranded_reported: parking_lot::Mutex<Option<String>>,
    /// The ACTION half: launches the consumer on a request and keeps the receipt. `Arc`
    /// so the spawn runs off the tick (`spawn_blocking`).
    actuator: Arc<DeployActuator>,
    /// Serving's snapshot, for the one fact the action reads off it: whether live work holds the
    /// engine (`held_for`), the hold a consumer's handoff would refuse.
    serving: tokio::sync::watch::Receiver<crate::inference::llama_server::ServingSnapshot>,
}

impl DeployTrackerModule {
    pub fn new(serving: tokio::sync::watch::Receiver<crate::inference::llama_server::ServingSnapshot>) -> Self {
        let root = crate::paths::continuum_home().unwrap_or_else(|_| PathBuf::from(".")); // unwrap_or_else: no home = cwd; the deploy source degrades, never deploys on a guess
        let state_dir = root.join("state");
        let actuator = Arc::new(DeployActuator::new(root.clone()));
        Self {
            source: Box::new(GitGhDeploySource::from_env()),
            root,
            state_dir,
            stranded_reported: parking_lot::Mutex::new(None),
            actuator,
            serving,
        }
    }

    /// THE ACTION for a wanted deploy of `tip_sha`: not while live work holds the engine (the
    /// request stands for the first tick after the release), else the actuator's one decision.
    async fn actuate(&self, req: DeployRequest, tip_sha: &str, stranded: bool, now: u64) -> Result<(), String> {
        // NOT WHILE LIVE WORK HOLDS THE ENGINE. The consumer's handoff refuses then (no
        // attempt charged on its side), but each launch spends one of the actuator's: the
        // IntelMac, 2026-11-07, three launches behind genome-train f44eda06 and the tip was
        // given up for good after the run ended (card fd833a10). The request stands; the
        // first tick after the hold is released acts on it.
        let held = self.serving.borrow().held_for.as_ref().and_then(|hold| hold.live_work());
        if let Some(work) = held {
            continuum_base::probe!(
                class = "deploy.actuate.decision",
                verdict = "held",
                tip = tip_sha,
                work = work.as_str(),
                "a deploy is wanted and live work holds the engine: not launched, no attempt spent; the request stands"
            );
            return Ok(());
        }
        // THE ACTION, off the tick: the actuator defers to an installed owner,
        // launches the consumer once per request, and keeps the receipt.
        let actuator = self.actuator.clone();
        let outcome = tokio::task::spawn_blocking(move || actuator.on_deploy_wanted(&req, stranded, now))
            .await
            .map_err(|e| format!("deploy-actuator task join error: {e}"))?;
        // One row says what the ACTION did this tick, so a deploy that was
        // wanted but not taken is never silent: who owns the node instead, which
        // attempt was launched and how, or which guard skipped it.
        match outcome {
            ActuateOutcome::Deferred(owner) => continuum_base::probe!(
                class = "deploy.actuate.decision",
                verdict = "deferred",
                tip = tip_sha,
                owner = owner.name(),
                "a deploy is wanted and another owner acts on this node — the core stands down"
            ),
            ActuateOutcome::SpawnFailed { attempt, error } => continuum_base::probe!(
                class = "deploy.actuate.decision",
                verdict = "spawn_failed",
                tip = tip_sha,
                attempt = attempt as u64,
                error = error.as_str(),
                "the consumer could not be launched — see logs/deploy-actuate.log"
            ),
            ActuateOutcome::Skipped(decision) => continuum_base::probe!(
                class = "deploy.actuate.decision",
                verdict = "skipped",
                tip = tip_sha,
                decision = ?decision,
                "this request was not actuated again this tick — its own bound or attempt cap decided"
            ),
            ActuateOutcome::Spawned { attempt, pid, mode, child } => {
                continuum_base::probe!(
                    class = "deploy.actuate.decision",
                    verdict = "spawned",
                    tip = tip_sha,
                    attempt = attempt as u64,
                    pid = pid.unwrap_or(0), // unwrap_or: 0 reads as "a scheduler task ran it", which returns no pid
                    mode = mode.as_str(),
                    "the consumer was launched detached — this core has handed off its own replacement"
                );
                if let Some(mut child) = child {
                    // Reap the consumer off the tick and say how it exited — a consumer
                    // that exits before its reboot stops this core is a receipt worth having
                    // (NothingOwed, a refusal or a failed build: its log names which).
                    let tip = tip_sha.to_owned();
                    tokio::task::spawn_blocking(move || {
                        let status = child.wait();
                        continuum_base::probe!(
                            class = "deploy.actuate.consumer_exited",
                            tip = tip.as_str(),
                            pid = pid.unwrap_or(0), // unwrap_or: a child always has a pid; 0 cannot occur here
                            status = ?status,
                            "the consumer this core launched has exited — see logs/deploy-actuate.log and logs/deploy-consume.log"
                        );
                    });
                }
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ServiceModule for DeployTrackerModule {
    fn config(&self) -> ModuleConfig {
        ModuleConfig {
            name: "deploy_tracker",
            priority: ModulePriority::Background,
            command_prefixes: &["deploy/consumer-capability", "node/"],
            event_subscriptions: &[],
            needs_dedicated_thread: false,
            max_concurrency: 1,
            tick_interval: Some(DEPLOY_TRACK_INTERVAL),
        }
    }

    async fn initialize(&self, _ctx: &crate::runtime::ModuleContext) -> Result<(), String> {
        // The last actuation, graded against the build now running: landed / stale /
        // unknown, once per boot, on the receipt (`deploy.actuate.outcome`).
        // A pre-1970 clock reads 0 here: the decision degrades safely.
        self.actuator.report_boot_outcome(running_sha(), EpochMs::now().millis());
        // an older hold file becomes the typed form once, explicitly, said on its probe
        use continuum_cli_lifecycle::deploy_hold_file::{migrate, Migrated};
        match migrate(&self.state_dir) {
            Ok(Migrated::Nothing) => {}
            Ok(Migrated::Rewritten(hold)) => continuum_base::probe!(class = "deploy.hold.migrated", reason = %hold.reason, created_ms = hold.created_ms,
                "an older deploy hold was rewritten in the typed form as an operator's"),
            Ok(Migrated::Refused(why)) => continuum_base::probe!(class = "deploy.hold.migration_refused", why = %why,
                "the deploy hold file is neither typed nor an older form: left as it is, it holds"),
            Ok(Migrated::RefusedRereading { first, again }) => continuum_base::probe!(class = "deploy.hold.migration_refused",
                why = %first, again = ?again, "the deploy hold file could not be read again to migrate: left as it is, it holds"),
            // The tracker still starts: a hold file it cannot migrate reads as unreadable, and an
            // unreadable hold holds (deploy_hold_file::HoldRead::honored).
            Err(why) => continuum_base::probe!(class = "deploy.hold.migration_failed", state_dir = %self.state_dir.display(),
                error = %why, "the deploy hold could not be migrated: an unreadable hold holds, so the tracker waits on it"),
        }
        Ok(())
    }

    async fn tick(&self) -> Result<(), String> {
        let now = EpochMs::now().millis();
        let (tip_sha, source_error, checks) = match self.source.tip().await {
            Ok(Some((sha, checks))) => (Some(sha), None, checks),
            Ok(None) => (None, Some("branch has no tip".to_string()), Checks::Unknown),
            Err(e) => (None, Some(e), Checks::Unknown),
        };
        // a live owner excludes a new deploy even past its claim's expiry (card 634f644d)
        let deploy_gate = continuum_cli_lifecycle::deploy_claim::in_flight(&self.root, now);
        let build_in_flight = deploy_gate.excludes_deploy();
        let custody_reason = match &deploy_gate {
            continuum_cli_lifecycle::deploy_claim::DeployGate::Waiting { kind, .. } => match kind {
                Some(continuum_cli_lifecycle::deploy_claim::WaitKind::Publication) => "waiting_publication",
                Some(continuum_cli_lifecycle::deploy_claim::WaitKind::Admission) => "blocked_admission",
                None => "waiting_reason_unknown",
            },
            _ => "build_in_flight",
        };
        let tip_build_key = match &tip_sha {
            Some(tip) => self.source.build_key(tip).await,
            None => None,
        };
        let inputs = TickInputs {
            running_sha: Some(running_sha().to_string()),
            tip_sha,
            tip_build_key,
            source_error,
            checks,
            hold: read_hold(&self.state_dir),
            build_in_flight,
            now_ms: now,
        };

        // CLOSE THE LOOP BEFORE DECIDING THE NEXT ONE. `decide` writes a DeployRequest and
        // nothing ever read one back, so "the deploy I asked for has arrived" was not a
        // fact this node held — the only way to learn it was to poll `continuum ping`
        // until the sha changed (measured 2026-09-17: two hours of an operator
        // re-deriving by hand a comparison available from two values already in hand).
        // Both facts are right here in `inputs`; this just compares them.
        let state_dir = &self.state_dir;
        // Whether the standing request is stranded — the only condition under which the
        // actuator may launch the consumer a second time for one request.
        let mut stranded = false;
        let request = read_deploy_request(state_dir);
        // The request's own key: the same as this tick's when it asks for this tip.
        let request_build_key = match &request {
            Some(req) if inputs.tip_sha.as_deref() == Some(req.tip_sha.as_str()) => inputs.tip_build_key.clone(),
            Some(req) => self.source.build_key(&req.tip_sha).await,
            None => None,
        };
        match continuum_cli_lifecycle::deploy_tracker::reconcile_request(
            request.as_ref(),
            running_sha(),
            request_build_key.as_deref(),
            build_in_flight,
            now,
        ) {
            RequestOutcome::Settled { tip_sha, waited_ms } => {
                clear_deploy_request(state_dir);
                // The measured cost of this deploy lands on the actuation that produced it.
                self.actuator.record_settled(&tip_sha, waited_ms);
                continuum_base::probe!(
                    class = "deploy.settled",
                    tip = tip_sha.as_str(),
                    running = running_sha(),
                    waited_ms,
                    "the requested deploy is now the running build — request retired"
                );
            }
            RequestOutcome::Stranded { tip_sha, elapsed_ms } => {
                stranded = true;
                // Once per stranded tip, not every tick: the condition is durable and the
                // request file on disk is the standing evidence. A per-tick repeat is the
                // chatty-floor failure that buries the line it exists to surface.
                let mut last = self.stranded_reported.lock();
                if last.as_deref() != Some(tip_sha.as_str()) {
                    *last = Some(tip_sha.clone());
                    continuum_base::probe!(
                        class = "deploy.stranded",
                        tip = tip_sha.as_str(),
                        running = running_sha(),
                        elapsed_ms,
                        "a deploy was requested, nothing is building, and the tip is NOT \
                         running — the request did not take (a detached build that died, or \
                         a supervisor that never ran it)"
                    );
                }
            }
            RequestOutcome::InFlight { .. } | RequestOutcome::Nothing => {
                // In flight is already named by the BuildInFlight verdict below; nothing
                // owed is the quiet case and must stay quiet.
            }
        }

        let verdict = decide(&inputs);
        match &verdict {
            DeployVerdict::Deploy { tip_sha } => {
                // Write ONLY when the tip changed. An unchanged tip keeps its original
                // `requested_ms`, which is the only record of how long this deploy has been
                // owed — re-stamping it every tick pinned `elapsed_ms` at the tick period and
                // made every age-based decision downstream meaningless (card c48fc453). The
                // probe follows the write, so a standing request stops repeating itself too.
                let standing = read_deploy_request(state_dir);
                let persisted = continuum_cli_lifecycle::deploy_tracker::request_to_persist(
                    standing.as_ref(),
                    tip_sha,
                    now,
                );
                if let Some(req) = persisted.as_ref() {
                    write_deploy_request(req);
                    continuum_base::probe!(
                        class = "deploy.track.request_written",
                        tip = tip_sha.as_str(),
                        running = running_sha(),
                        "deploy wanted — recorded a DeployRequest; the actuator acts on it unless another owner is installed"
                    );
                }
                // The actuator acts on the request that STANDS for this tip, freshly written
                // or owed since an earlier tick — it bounds its own attempts, so a standing
                // request is exactly what a retry must be judged against.
                let req = persisted
                    .or(standing)
                    .unwrap_or_else(|| continuum_cli_lifecycle::deploy_tracker::DeployRequest::new(tip_sha, now)); // unwrap_or_else: no request stands for this tip, so this tick's new one is the request
                self.actuate(req, tip_sha, stranded, now).await?;
            }
            DeployVerdict::UpToDate => {}
            DeployVerdict::BuildInFlight { deployable_tip } => {
                // THE REQUEST FOLLOWS THE TIP, THE ACTUATION WAITS. A consumer in flight may
                // be waiting on CI for a tip that is now superseded (its run cancelled); the
                // request on disk is how it learns that. Recorded, never actuated here.
                if let Some(tip_sha) = deployable_tip {
                    let standing = read_deploy_request(state_dir);
                    if let Some(req) = continuum_cli_lifecycle::deploy_tracker::request_to_persist(standing.as_ref(), tip_sha, now) {
                        write_deploy_request(&req);
                        continuum_base::probe!(
                            class = "deploy.track.request_moved_in_flight",
                            tip = tip_sha.as_str(),
                            running = running_sha(),
                            "a newer green tip while a deploy is in flight — the request now names it; the consumer follows"
                        );
                    }
                }
                continuum_base::probe!(
                    class = "deploy.track.decision",
                    verdict = custody_reason,
                    deployable_tip = deployable_tip.as_deref().unwrap_or(""), // "" = not deployable yet
                    running = running_sha(),
                    "deploy not taken this tick — an existing consumer holds custody"
                );
            }
            DeployVerdict::Held { reason, stale } => {
                continuum_base::probe!(
                    class = "deploy.track.decision",
                    verdict = "held",
                    stale = *stale,
                    reason = reason.as_str(),
                    "deploy held — a hold stands (stale holds are flagged, never silent)"
                );
            }
            other => {
                continuum_base::probe!(
                    class = "deploy.track.decision",
                    verdict = ?other,
                    running = running_sha(),
                    "deploy not taken this tick — the guard that applied"
                );
            }
        }
        Ok(())
    }

    async fn handle_command(&self, command: &str, params: Value) -> Result<CommandResult, String> {
        if command == "deploy/consumer-capability" {
            return Ok(CommandResult::Json(serde_json::json!({
                "deployConsumerProtocol": continuum_cli_lifecycle::prebuilt_artifact::CONSUMER_LEASE_PROTOCOL,
                "deployConsumerCli": self.actuator.consumer_cli(),
            })));
        }
        if command == "node/deploy" {
            let tip = params.get("tip").and_then(|v| v.as_str()).ok_or(
                "invalid node/deploy parameters: missing or non-string 'tip' field. Expected { \"tip\": \"<40-char hex SHA>\" }.",
            )?;

            // Validate tip looks like a 40-char hex SHA.
            if tip.len() != 40 || !tip.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(CommandResult::Json(serde_json::json!({
                    "success": false,
                    "error": "invalid tip: expected 40-character hex SHA",
                    "tip_sha": tip,
                    "next_step": "Provide a full git commit SHA from the canary branch.",
                })));
            }

            // Check if a deploy claim is held — same guard as the actuator.
            let now = continuum_base::time::EpochMs::now().millis();
            let gate = continuum_cli_lifecycle::deploy_claim::in_flight(&self.root, now);
            if matches!(gate, continuum_cli_lifecycle::deploy_claim::DeployGate::InProgress { .. }) {
                return Ok(CommandResult::Json(serde_json::json!({
                    "success": false,
                    "error": "a deploy is already in flight",
                    "tip_sha": tip,
                    "next_step": "Wait for the current deploy to complete.",
                })));
            }

            // Check if tree is dirty.
            if self.tree_dirty() {
                return Ok(CommandResult::Json(serde_json::json!({
                    "success": false,
                    "error": "the deploy checkout has uncommitted changes",
                    "tip_sha": tip,
                    "next_step": "Run `git -C ~/.continuum/deploy-checkout clean -fd` or stage the changes.",
                })));
            }

            // Record the request — the actuator will validate green status on its next tick.
            let req = continuum_cli_lifecycle::deploy_tracker::DeployRequest::new(
                tip, now
            );
            write_deploy_request(&req);

            Ok(CommandResult::Json(serde_json::json!({
                "success": true,
                "tip_sha": tip,
                "next_step": "The actuator will build and deploy this tip when its checks are green.",
            })))
        } else {
            Err(format!("deploy-tracker command '{}' is unknown", command))
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (the IntelMac, 2026-11-07, card fd833a10): a deploy launched while live
    // work holds the engine. The consumer's handoff refuses then, but every launch spends one of
    // the actuator's three attempts, so three refusals behind a training run gave the tip up for
    // good after the run ended. While the hold names live work nothing is launched and no attempt
    // is recorded; the first action after the release launches attempt one.
    #[tokio::test]
    async fn a_held_engine_launches_nothing_and_its_release_launches_attempt_one() {
        use crate::inference::llama_server::serving_hold::{HeldWork, HoldCause, ServingHold};
        use crate::inference::llama_server::ServingSnapshot;
        use super::super::deploy_actuator::{DeploySpawner, RecordingSpawner, SpawnPlan, Spawned};
        let Ok(dir) = tempfile::tempdir() else { panic!("a temp dir") };
        let user_home = dir.path().join("home");
        let root = user_home.join(".continuum");
        assert!(std::fs::create_dir_all(&root).is_ok());
        let spawner = Arc::new(RecordingSpawner::new(Some(4242)));
        struct Shared(Arc<RecordingSpawner>);
        impl DeploySpawner for Shared {
            fn spawn(&self, plan: &SpawnPlan) -> Result<Spawned, String> {
                self.0.spawn(plan)
            }
        }
        let actuator = Arc::new(DeployActuator::with_spawner(user_home, root.clone(), None, Box::new(Shared(spawner.clone()))));
        let training = ServingHold {
            since_ms: 1,
            by: HoldCause::Resident {
                work: vec![HeldWork {
                    job: uuid::Uuid::from_u128(0xf44e),
                    consumer: "genome-train:f44eda06".into(),
                    base_model: "continuum-ai/qwen2.5-coder-1.5b-instruct-GGUF".into(),
                    engine_pid: 70964,
                    engine_started_s: 1,
                    port: 58057,
                }],
            },
        };
        let (serving_tx, serving) = tokio::sync::watch::channel(ServingSnapshot { held_for: Some(training), ..ServingSnapshot::empty() });
        let tracker = DeployTrackerModule {
            source: Box::new(GitGhDeploySource::from_env()),
            state_dir: root.join("state"),
            root,
            stranded_reported: parking_lot::Mutex::new(None),
            actuator: actuator.clone(),
            serving,
        };
        let tip = "aef1f6b362201e84000702fd9f74e9eab31defc8";
        let now = 1_794_000_000_000;
        for tick in 0..3 {
            assert!(tracker.actuate(DeployRequest::new(tip, now), tip, true, now + tick * 3_600_000).await.is_ok());
        }
        assert!(spawner.plans.lock().is_empty(), "held: nothing launched");
        assert!(actuator.receipt().is_none(), "held: no attempt recorded");
        serving_tx.send_modify(|snapshot| snapshot.held_for = None);
        assert!(tracker.actuate(DeployRequest::new(tip, now), tip, false, now + 4 * 3_600_000).await.is_ok());
        assert_eq!(spawner.plans.lock().len(), 1, "released: launched");
        assert_eq!(actuator.receipt().map(|receipt| receipt.attempt), Some(1), "the first launch is attempt one");
    }

    fn verdict(check_runs: &str, workflow_runs: Option<&str>) -> Checks {
        parse_tip_checks(check_runs, workflow_runs).checks
    }

    // what this catches: GitHub's check-runs body maps to the same verdict track-canary
    // used — a hard-failed run is red, a not-completed run is pending, all-completed is
    // green, and NO runs is unknown (a tip with no CI must WAIT, never deploy). With no
    // workflow-runs read the rule is the all-checks rule it always was.
    #[test]
    fn check_runs_map_to_the_same_verdict_as_the_shell_owner() {
        assert_eq!(verdict(r#"{"check_runs":[{"status":"completed","conclusion":"success"}]}"#, None), Checks::Green);
        assert_eq!(verdict(r#"{"check_runs":[{"status":"completed","conclusion":"success"},{"status":"in_progress"}]}"#, None), Checks::Pending);
        assert_eq!(verdict(r#"{"check_runs":[{"status":"completed","conclusion":"failure"}]}"#, None), Checks::Red);
        assert_eq!(verdict(r#"{"check_runs":[{"status":"completed","conclusion":"cancelled"}]}"#, None), Checks::Red);
        assert_eq!(verdict(r#"{"check_runs":[]}"#, None), Checks::Unknown, "no CI yet = wait, never green");
        assert_eq!(verdict("not json", None), Checks::Unknown);
    }

    // what this catches (card 2d333f25; the canary tip 6d342745b, 2026-09-20 00:06Z): a
    // weekly SCHEDULED audit failed and landed its check-run on the tip alongside the
    // push's three green suites. The all-checks rule read RED and every deploy on the
    // fleet refused. The tip's verdict is its OWN push's suites: the schedule's suite is
    // excluded, the tip is green. The same body with the runs read absent still reads red
    // (degraded, not a lie); a runs read that answers with NO own suite is unknown, never
    // green by absence; and a failure in an OWN suite is still red. The shape is the live
    // API's on that sha (7 check-runs, 4 workflow runs), abbreviated.
    #[test]
    fn a_scheduled_audits_failure_is_not_the_tips_verdict() {
        let checks = r#"{"check_runs":[
            {"name":"audit","status":"completed","conclusion":"failure","check_suite":{"id":96070172760}},
            {"name":"cargo test","status":"completed","conclusion":"success","check_suite":{"id":96068500514}},
            {"name":"drift guard","status":"completed","conclusion":"success","check_suite":{"id":96068500520}},
            {"name":"install smoke","status":"completed","conclusion":"success","check_suite":{"id":96068500507}}
        ]}"#;
        let runs = r#"{"workflow_runs":[
            {"id":35477870572,"event":"schedule","check_suite_id":96070172760},
            {"id":35477208032,"event":"push","check_suite_id":96068500520},
            {"id":35477208024,"event":"push","check_suite_id":96068500507},
            {"id":35477208029,"event":"push","check_suite_id":96068500514}
        ]}"#;
        let read = parse_tip_checks(checks, Some(runs));
        assert_eq!(read, TipChecks { checks: Checks::Green, total: 4, excluded: 1, filtered: true }, "the schedule's failure is excluded: green");
        assert_eq!(parse_tip_checks(checks, None), TipChecks { checks: Checks::Red, total: 4, excluded: 0, filtered: false }, "no runs read = every check counts, as before");
        assert_eq!(parse_tip_checks(checks, Some("not json")), TipChecks { checks: Checks::Red, total: 4, excluded: 0, filtered: false }, "an unparseable runs read = degraded, not green");
        assert_eq!(verdict(checks, Some(r#"{"workflow_runs":[{"id":1,"event":"schedule","check_suite_id":96070172760}]}"#)), Checks::Unknown, "only a schedule suite = no own suite yet = wait, never green by absence");
        let own_failure = r#"{"check_runs":[{"status":"completed","conclusion":"failure","check_suite":{"id":96068500514}}]}"#;
        assert_eq!(verdict(own_failure, Some(runs)), Checks::Red, "a failure in the tip's own suite is the tip's verdict");
        let pending = r#"{"check_runs":[{"status":"in_progress","check_suite":{"id":96068500514}},{"status":"completed","conclusion":"failure","check_suite":{"id":96070172760}}]}"#;
        assert_eq!(verdict(pending, Some(runs)), Checks::Pending, "the schedule's failure does not pre-empt the push's pending suite");
    }

    // what this catches: Codex on #6505: a green check-runs read whose workflow-runs read was held by
    // the GitHub budget (or failed) falling through to the all-checks rule and authorizing a deploy.
    // Any read that did not answer, or a runs body the own-suite filter could not apply to, is Unknown.
    #[test]
    fn a_held_read_is_unknown_never_a_deploy() {
        let green = r#"{"check_runs":[{"name":"build","status":"completed","conclusion":"success","check_suite":{"id":1}}]}"#;
        let runs = r#"{"workflow_runs":[{"event":"push","path":".github/workflows/ci.yml","check_suite_id":1}]}"#;
        assert_eq!(judged(Some(green), Some(runs)).checks, Checks::Green, "both answered: the verdict is read");
        assert_eq!(judged(Some(green), None).checks, Checks::Unknown, "green first, held second: wait");
        assert_eq!(judged(None, Some(runs)).checks, Checks::Unknown, "first held: wait");
        assert_eq!(judged(None, None).checks, Checks::Unknown);
        // Codex on 24a9e37e78: an answered but empty or malformed runs body leaves the filter unapplied
        let empty = judged(Some(green), Some("{}"));
        assert_eq!((empty.checks, empty.total, empty.filtered), (Checks::Unknown, 1, false), "an empty runs body: wait, counts kept");
        let malformed = judged(Some(green), Some("not json"));
        assert_eq!((malformed.checks, malformed.total, malformed.filtered), (Checks::Unknown, 1, false), "a malformed runs body: wait, counts kept");
    }

    // what this catches (card 7c0990b0): the promote-main workflow runs on the default
    // branch and can be started by hand — `workflow_dispatch`, an OWN-suite event — so the
    // event filter alone would let its failure read as the tip's. A run of that workflow
    // is excluded by PATH whatever its event; the push's own suites still decide, and a
    // sha whose only own suite is promote-main's is unknown, never green by absence.
    #[test]
    fn a_promote_main_run_is_never_the_tips_verdict_whatever_its_event() {
        let checks = r#"{"check_runs":[
            {"name":"promote-main","status":"completed","conclusion":"failure","check_suite":{"id":11}},
            {"name":"cargo test","status":"completed","conclusion":"success","check_suite":{"id":22}}
        ]}"#;
        let runs = r#"{"workflow_runs":[
            {"id":1,"event":"workflow_dispatch","path":".github/workflows/promote-main.yml","check_suite_id":11},
            {"id":2,"event":"push","path":".github/workflows/continuum-rust-tests.yml","check_suite_id":22}
        ]}"#;
        assert_eq!(parse_tip_checks(checks, Some(runs)), TipChecks { checks: Checks::Green, total: 2, excluded: 1, filtered: true }, "a dispatched promote-main failure is excluded by path: green");
        let in_flight = r#"{"check_runs":[
            {"name":"promote-main","status":"in_progress","check_suite":{"id":11}},
            {"name":"cargo test","status":"completed","conclusion":"success","check_suite":{"id":22}}
        ]}"#;
        assert_eq!(verdict(in_flight, Some(runs)), Checks::Green, "a promote-main run in flight is not a pending tip");
        let only_promote = r#"{"workflow_runs":[{"id":1,"event":"push","path":".github/workflows/promote-main.yml","check_suite_id":11}]}"#;
        assert_eq!(verdict(checks, Some(only_promote)), Checks::Unknown, "promote-main as the only suite = no own suite = wait, never green by absence");
        let own_failure = r#"{"check_runs":[{"name":"cargo test","status":"completed","conclusion":"failure","check_suite":{"id":22}}]}"#;
        assert_eq!(verdict(own_failure, Some(runs)), Checks::Red, "the push's own failure is still the tip's verdict");
    }

    // what this catches (M5 2026-10-04, 01:36Z-04:00Z): the core-binaries workflow (#4691)
    // runs 44-73 min per macOS leg on every canary push and cancels the previous tip's
    // run; counted as the tip's verdict it held the tracker at ChecksPending across five
    // merges and nothing deployed for 2.5 h. It publishes an artifact; it judges no code.
    // A tip whose own suites are green is green while core-binaries is in flight or
    // cancelled, and a sha whose only suite is core-binaries is unknown, never green.
    #[test]
    fn a_core_binaries_run_is_never_the_tips_verdict() {
        let runs = r#"{"workflow_runs":[
            {"id":1,"event":"push","path":".github/workflows/core-binaries.yml","check_suite_id":31},
            {"id":2,"event":"push","path":".github/workflows/continuum-rust-tests.yml","check_suite_id":22}
        ]}"#;
        let in_flight = r#"{"check_runs":[
            {"name":"core binaries (macos-arm64)","status":"in_progress","check_suite":{"id":31}},
            {"name":"core binaries (macos-x86_64)","status":"in_progress","check_suite":{"id":31}},
            {"name":"cargo test","status":"completed","conclusion":"success","check_suite":{"id":22}}
        ]}"#;
        assert_eq!(
            parse_tip_checks(in_flight, Some(runs)),
            TipChecks { checks: Checks::Green, total: 3, excluded: 2, filtered: true },
            "core-binaries in flight is not a pending tip"
        );
        let cancelled = r#"{"check_runs":[
            {"name":"core binaries (macos-arm64)","status":"completed","conclusion":"cancelled","check_suite":{"id":31}},
            {"name":"cargo test","status":"completed","conclusion":"success","check_suite":{"id":22}}
        ]}"#;
        assert_eq!(verdict(cancelled, Some(runs)), Checks::Green, "a cancelled core-binaries run (the next push superseded it) is not a red tip");
        let only_binaries = r#"{"workflow_runs":[{"id":1,"event":"push","path":".github/workflows/core-binaries.yml","check_suite_id":31}]}"#;
        assert_eq!(verdict(in_flight, Some(only_binaries)), Checks::Unknown, "core-binaries as the only suite = no own suite = wait, never green by absence");
    }

    // what this catches (card 28463ba7, enrico 2026-10-27): the cache warm-up cancelled when a
    // newer canary push queued behind it, read as a red commit, so a published build of it
    // (791328aab, 8d6656f11) could never be authorized and the node ran stale code. The warm-up
    // judges no code: a commit whose tests are green is green whether it is queued or cancelled.
    #[test]
    fn a_cancelled_cache_warm_up_is_never_the_tips_verdict() {
        let runs = r#"{"workflow_runs":[
            {"id":1,"event":"push","path":".github/workflows/rust-warm-cache.yml","check_suite_id":41},
            {"id":2,"event":"push","path":".github/workflows/continuum-rust-tests.yml","check_suite_id":22}
        ]}"#;
        let cancelled = r#"{"check_runs":[
            {"name":"Warm the shared Rust build cache","status":"completed","conclusion":"cancelled","check_suite":{"id":41}},
            {"name":"cargo test -p continuum-core --lib","status":"completed","conclusion":"success","check_suite":{"id":22}}
        ]}"#;
        assert_eq!(
            parse_tip_checks(cancelled, Some(runs)),
            TipChecks { checks: Checks::Green, total: 2, excluded: 1, filtered: true },
            "a superseded cache warm-up is not a red commit"
        );
        let queued = r#"{"check_runs":[
            {"name":"Warm the shared Rust build cache","status":"queued","check_suite":{"id":41}},
            {"name":"cargo test -p continuum-core --lib","status":"completed","conclusion":"success","check_suite":{"id":22}}
        ]}"#;
        assert_eq!(verdict(queued, Some(runs)), Checks::Green, "a queued cache warm-up is not a pending commit");
        // The exclusion is the warm-up's own suite only: a REAL test cancelled still reads red.
        let real_cancelled = r#"{"check_runs":[
            {"name":"Warm the shared Rust build cache","status":"completed","conclusion":"success","check_suite":{"id":41}},
            {"name":"cargo test -p continuum-core --lib","status":"completed","conclusion":"cancelled","check_suite":{"id":22}}
        ]}"#;
        assert_eq!(verdict(real_cancelled, Some(runs)), Checks::Red, "a cancelled real test is still a red commit");
        // Nothing gating left once the warm-up is excluded: wait, never green by absence.
        let warm_only = r#"{"workflow_runs":[{"id":1,"event":"push","path":".github/workflows/rust-warm-cache.yml","check_suite_id":41}]}"#;
        assert_eq!(verdict(cancelled, Some(warm_only)), Checks::Unknown, "the warm-up as the only suite = unknown");
    }
}
