//! Deploy-consume inputs: options, attempt ledger, request tip and the git helpers it uses.

use super::*;

// =============================================================================
// deploy-consume — the ACTION half of the deploy seam, on Windows (card 82af11f5)
// =============================================================================
//
// The DECISION half is Rust and runs on every node: `DeployTrackerModule` records a
// `DeployRequest` (state/deploy-request.json) when canary's tip is green and not the
// running build. The ACTION half was per-platform: on the Macs a launchd script
// consumes the request and runs `continuum reboot`; on Windows nothing did, so the
// 5090 ran whatever a hand last typed — every merged fix sat unfelt on the one seat
// that mattered (2026-09-18: five hand deploys in a day, Fable's count).
//
// This verb IS that consumer, in Rust, on EVERY platform: read the request → nothing
// owed if the running build already is the tip → refuse a dirty checkout (the same law
// the tracker's RefuseDirty applies; a consumer that stashes an operator's work is a
// consumer that loses it) → check the tip out detached → `reboot` (`--service` on
// Windows, where the handoff goes to the ContinuumCore supervisor, never a child of
// this process; on macOS a bare reboot hands the launch to a registered launchd job on
// its own; Linux has no service arm yet), which stops serving, builds dark and puts the
// previous build back if the build fails (`dark_build`). The deploy claim it takes is what the
// tracker's #4187 reconcile reads; `deploy.settled` on this node with no human in the
// loop is the receipt.
//
// WHO RUNS IT (2026-09-20): the core's own `DeployActuator` launches it, detached, the
// moment the tracker records a request — on Windows by firing the `ContinuumDeploy`
// task (the supervisor's sibling, still on its ten-minute schedule as the fallback), on
// Unix as a new process group — unless the bash tracker's agent still owns the node.

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct DeployConsumeOptions {
    pub(super) retry_resource: Option<(String, String)>,
    pub(super) protocol: bool,
}

impl DeployConsumeOptions {
    pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        if let Some(arg) = args.next() {
            if arg == "--protocol" && args.next().is_none() {
                return Ok(Self { protocol: true, ..Self::default() });
            }
            if arg == "--retry-resource" {
                let build = args.next().ok_or("--retry-resource requires exact build and saved-condition sha256")?;
                let digest = args.next().ok_or("--retry-resource requires saved-condition sha256")?;
                if args.next().is_some() || build.len() != 40 || !build.bytes().all(|byte| byte.is_ascii_hexdigit())
                    || digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err("--retry-resource requires exactly one full build SHA and condition SHA256".into());
                }
                return Ok(Self { retry_resource: Some((build, digest)), ..Self::default() });
            }
            if matches!(arg.as_str(), "--install" | "--uninstall") {
                // ONE registrar for the consumer's task: `continuum install --supervisor`
                // registers it S4U beside ContinuumCore. The unelevated `--install` of
                // 2026-09-18 made an Interactive task that died with the session.
                return Err(format!(
                    "deploy-consume {arg} is gone: the ContinuumDeploy task is registered by `continuum install --supervisor` (S4U, beside ContinuumCore)"
                ));
            }
            return Err(format!("unknown deploy-consume option {arg}"));
        }
        Ok(Self::default())
    }
}

/// What the consumer decided about one request — PURE, so the vocabulary is pinned by
/// a test without a checkout, a core, or a scheduler.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ConsumeVerdict {
    /// No request stands: nothing owed.
    NothingOwed,
    /// The running build already is the requested tip: the tracker retires it.
    AlreadyRunning,
    /// The checkout has uncommitted work: never stash an operator's tree.
    RefuseDirty,
    /// Check the tip out and hand it to `reboot --service`.
    Deploy,
    /// A deploy claim is live (its owner alive, under the ceiling): a build is in
    /// flight from an earlier tick. The task fires every 10 min and a build takes
    /// 50 on this box (70 on IntelMac); without this arm tick N+10 fired a second
    /// `reboot --service` into the first one's build — two builds racing one target
    /// dir, the second swap shipping whichever artifact it found (Cormac, review of
    /// #4208; `reboot` itself never consults the claim — `deploy_gate` is the START
    /// verb's). The fifth arm, mirroring `continuum_cli_lifecycle::deploy_tracker::decide`.
    BuildInFlight,
    /// This tip failed to build/hand off [`CONSUME_MAX_ATTEMPTS`] times here: a tip
    /// green on CI can still fail on THIS box (a Windows-only wall, a vendor drift).
    /// Without a bound the consumer would rebuild it every tick until the claim aged
    /// out (Fable, review of #4208). The tracker's `deploy.stranded` is the receipt.
    GaveUp,
}

/// What each attempt at a tip is for, in order. Past the last the consumer stops trying it
/// and lets `deploy.stranded` speak: another attempt would be a rebuild loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AttemptRole {
    /// A transient: a fetch hiccup, a RAM dip.
    Transient,
    /// Confirms the failure is not a transient.
    Confirm,
    /// The last, before giving the tip up.
    Last,
}

/// The attempts a tip gets here, by role.
pub(super) const ATTEMPT_ROLES: [AttemptRole; 3] = [AttemptRole::Transient, AttemptRole::Confirm, AttemptRole::Last];

/// Attempts per tip before the consumer gives it up: one per [`ATTEMPT_ROLES`].
pub(super) const CONSUME_MAX_ATTEMPTS: u32 = ATTEMPT_ROLES.len() as u32;

pub(super) fn consume_verdict(
    request_tip: Option<&str>,
    tip_build_key: Option<&str>,
    running_sha: Option<&str>,
    checkout_dirty: bool,
    build_in_flight: bool,
    prior_failures_for_tip: u32,
) -> ConsumeVerdict {
    let Some(tip) = request_tip else {
        return ConsumeVerdict::NothingOwed;
    };
    // ONE rule for "already running what the tip asks for", the tracker's: the tip itself
    // or its build key (a docs-only tip names the same core, card 9080ffb0).
    if running_sha.is_some_and(|running| {
        continuum_cli_lifecycle::deploy_tracker::running_satisfies(running, tip, tip_build_key)
    }) {
        return ConsumeVerdict::AlreadyRunning;
    }
    if build_in_flight {
        return ConsumeVerdict::BuildInFlight;
    }
    if checkout_dirty {
        return ConsumeVerdict::RefuseDirty;
    }
    if prior_failures_for_tip >= CONSUME_MAX_ATTEMPTS {
        return ConsumeVerdict::GaveUp;
    }
    ConsumeVerdict::Deploy
}

/// The consumer's own memory of a tip that would not land here: `{tip, failures}`
/// beside the request, cleared the moment the requested tip changes.
pub(super) fn consume_attempts_path() -> Result<PathBuf, String> {
    deploy_request_path().map(|p| p.with_file_name("deploy-consume-attempts.json"))
}

/// Failed handoffs on this box, per BUILD tried (the build key the pass deployed),
/// never per request. On 2026-10-13 the 5090's request for 34e8db15d spent all three
/// attempts installing the older published 254d11e1c, whose installer predated the fix,
/// and gave up on 34e8db15d minutes before its own artifact published (card f7826d97).
/// Charged to the build, a failing older core is skipped while the tip's is awaited, and
/// the tip is given up on only when ITS build failed here.
///
/// A ledger in the old per-request shape (`{tip, failures}`) names the request, not the
/// build that failed, so its failures cannot be attributed: it reads as none.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct ConsumeLedger {
    #[serde(default)]
    pub(super) selection: Option<continuum_cli_lifecycle::deploy_health::DeploySelection>,
    #[serde(default)]
    pub(super) refusal: Option<continuum_cli_lifecycle::deploy_health::DeployRefusal>,
    #[serde(default, rename = "failures_by_build")]
    pub(super) failures: std::collections::BTreeMap<String, u32>,
    #[serde(default)]
    pub(super) resource_deferrals: std::collections::BTreeMap<String, continuum_cli_lifecycle::prebuilt_artifact::ResourceDeferral>,
}

impl ConsumeLedger {
    /// Only observed adoption resolves an incident. It never changes the newer
    /// request's selected build or forgives failures belonging to another build.
    pub(super) fn observe_running(&mut self, running: &str) -> bool {
        if self.refusal.as_ref().is_some_and(|r| r.resolved_by(running)) {
            self.refusal = None;
            true
        } else {
            false
        }
    }

    pub(super) fn record_refusal(&mut self, request: &str, build: &str,
        kind: continuum_cli_lifecycle::deploy_health::RefusalKind, reason: &str) {
        self.refusal = Some(continuum_cli_lifecycle::deploy_health::DeployRefusal::observe(
            self.refusal.as_ref(), request, build, kind, reason,
            continuum_base::time::EpochMs::now().millis(),
        ));
    }
    /// The existing consumer owns its ledger for the command's lifetime. The OS
    /// releases this nonblocking lease on crash; cooperating retries cannot race
    /// its writer. Older binaries require the explicit rollout/quiescence guard.
    pub(super) fn take_lease(path: &Path) -> Result<continuum_host::durable::Lock, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| format!("create consumer ledger directory: {error}"))?;
        }
        continuum_host::durable::lock_path(&path.with_extension("lock"), false)
            .map_err(|error| format!("another deploy consumer/retry owns the ledger, or its lease is unavailable: {error}"))
    }

    pub(super) fn condition_digest(condition: &continuum_cli_lifecycle::prebuilt_artifact::ResourceDeferral) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(condition).map_err(|error| format!("encode resource condition: {error}"))?; // boundary: exact retry receipt digest
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Caller holds the consumer lease and has refused any older live deploy owner.
    /// Compare against a fresh disk read, then atomically preserve every other entry.
    pub(super) fn retry_resource(path: &Path, build: &str, expected: &str, owner_active: bool) -> Result<(), String> {
        if owner_active { return Err("a deploy owner is active; resource retry refused".into()); }
        let mut ledger = Self::read(path)?;
        let condition = ledger.resource_deferrals.get(build).ok_or("this exact build has no saved resource condition")?;
        if Self::condition_digest(condition)? != expected {
            return Err("saved resource condition changed; retry digest does not match".into());
        }
        ledger.resource_deferrals.remove(build);
        // Keep an explicit empty receipt rather than a remove: compare-and-clear is
        // one durable replacement even when this was the final resource condition.
        ledger.write(path)
    }

    pub(super) fn read(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(format!("cannot read deploy resource/failure ledger {}: {error}; preserved", path.display())),
        };
        let invalid = |error| format!("invalid deploy resource/failure ledger {}: {error}; preserve evidence and repair before retry", path.display());
        let value: Value = serde_json::from_str(&text).map_err(|error| invalid(format!("{error}")))?; // boundary: durable lifecycle receipt
        if value.get("failures_by_build").is_none() && value.get("resource_deferrals").is_none() {
            if value.get("tip").is_some_and(Value::is_string) && value.get("failures").and_then(Value::as_u64).is_some() {
                return Ok(Self::default()); // The documented old per-request shape attributes no build.
            }
            return Err(invalid("unrecognized receipt shape".into()));
        }
        serde_json::from_value(value).map_err(|error| invalid(format!("{error}"))) // boundary: validated lifecycle receipt
    }

    /// Staged beside the ledger, synced and renamed over it (`continuum_host::durable`): a
    /// crash leaves the old ledger or the new, never a torn one.
    pub(super) fn write(&self, path: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|error| format!("encode deploy ledger: {error}"))?; // boundary: durable lifecycle receipt
        continuum_host::durable::write_replace(path, &bytes).map_err(|error| format!("replace deploy ledger: {error}"))
    }

    pub(super) fn failures(&self, build: &str) -> u32 {
        self.failures.get(build).copied().unwrap_or(0) // unwrap_or: a build never tried here has no failures
    }

    pub(super) fn record_failure(&mut self, build: &str) -> u32 {
        let n = self.failures.entry(build.to_string()).or_insert(0);
        *n += 1;
        *n
    }

    /// The build a failed pass is charged to: the one it SELECTED (the tip's, or the
    /// older published core it fell back to), or the tip's build when none was selected
    /// yet (no artifact, a refused one, a failure before the CI wait ended).
    pub(super) fn charge_failure(&mut self, selected: Option<&str>, tip_build: &str) -> (String, u32) {
        let build = selected.unwrap_or(tip_build).to_string(); // unwrap_or: nothing selected yet = the tip's attempt
        let failures = self.record_failure(&build);
        (build, failures)
    }

    /// A build landed: forget ITS failures only. Another build that already failed here
    /// stays excluded (an exhausted newer build must not become eligible again because
    /// an older one deployed, Astra review of #5011).
    pub(super) fn landed(&mut self, build: &str) {
        self.failures.remove(build);
        self.resource_deferrals.remove(build); // Actual successful handoff supersedes only this build's condition.
    }

    /// Persist, or remove the file when nothing is left to remember.
    pub(super) fn save(&self, path: &Path) -> Result<(), String> {
        if *self == Self::default() {
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!("remove empty deploy ledger: {error}")),
            }
        } else {
            self.write(path)
        }
    }

    /// The candidates still worth a pass: the tip's own build always (whether to give it
    /// up is the verdict's call), and any older one that has not already failed here
    /// CONSUME_MAX_ATTEMPTS times.
    pub(super) fn admissible(&self, candidates: Vec<String>, tip_build: &str) -> Vec<String> {
        candidates
            .into_iter()
            .filter(|key| key == tip_build || self.failures(key) < CONSUME_MAX_ATTEMPTS)
            .collect()
    }
}

pub(super) fn deploy_request_path() -> Result<PathBuf, String> {
    // The same home the tracker writes under (`paths::continuum_root`: CONTINUUM_HOME
    // or ~/.continuum) — one resolver, so the consumer reads where the decision wrote.
    Ok(continuum_core::paths::continuum_root()
        .join("state")
        .join("deploy-request.json"))
}

pub(super) fn read_deploy_request_tip(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text)
        .ok()?
        .get("tip_sha")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// The checkout the tracker decides over — THE resolver the tracker itself uses
/// (`runtime::tracked_checkout`, card 790c6bcb): the recorded `CONTINUUM_TRACK_REPO_DIR`
/// else the build-time source root, resolved to the DURABLE main checkout of its repo, so
/// a binary built in a lease worktree deploys from the clone the lease came from.
pub(super) fn tracked_repo_dir() -> Result<PathBuf, String> {
    use continuum_core::runtime::tracked_checkout::{tracked_checkout, TRACK_REPO_DIR_KEY};
    match tracked_checkout() {
        Ok(Some(dir)) => Ok(dir),
        Ok(None) => Err(format!("deploy-consume: no checkout to deploy from (set {TRACK_REPO_DIR_KEY})")),
        Err(e) => Err(format!("deploy-consume: {e}")),
    }
}

/// `tip`'s build key in `repo` (`prebuilt_artifact::build_key_log_args`), or `None` if git
/// cannot say; `None` falls back to the tip itself.
pub(super) fn build_key_in(repo: &Path, tip: &str) -> Option<String> {
    let args = continuum_cli_lifecycle::prebuilt_artifact::build_key_log_args(tip);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    git_in(repo, &args).ok().map(|key| key.trim().to_string()).filter(|key| !key.is_empty())
}

/// Git in the deploy tree, never recursing into a submodule by itself
/// ([`continuum_git::submodules::NO_RECURSION`]: `align` alone moves them).
pub(super) fn git_in(repo: &Path, args: &[&str]) -> Result<String, String> {
    let repo_str = repo.to_string_lossy();
    // NO_RECURSION must come AFTER -C <repo> but BEFORE the subcommand.
    // `git fetch --quiet origin -c submodule.recurse=false` fails (unknown switch 'c').
    let mut all: Vec<&str> = vec!["-C", repo_str.as_ref()];
    all.extend_from_slice(&continuum_git::submodules::NO_RECURSION);
    all.extend_from_slice(args);
    let out = continuum_core::system_resources::bounded_command::capture(
        "git",
        &all,
        std::time::Duration::from_secs(30),
    );
    match out {
        continuum_core::system_resources::bounded_command::Captured::Exited { code, stdout: out_stdout, stderr: out_stderr, .. } => {
            if code != Some(0) {
                return Err(format!(
                    "git {} failed: {}",
                    args.join(" "),
                    String::from_utf8_lossy(out_stderr.as_bytes()).trim()
                ));
            }
            Ok(String::from_utf8_lossy(out_stdout.as_bytes()).trim().to_string())
        }
        continuum_core::system_resources::bounded_command::Captured::TimedOut => {
            Err(format!("git {} timed out", args.join(" ")))
        }
        _ => Err("git: unstartable or error".into()),
    }
}

/// The deploy tree's `index.lock`, judged and (when stale) removed. `Ok(true)` = the tree
/// may be deployed; `Ok(false)` = a lock that may be live stands, named in the deploy log,
/// retried next tick without spending one of the tip's attempts.
pub(super) fn settle_index_lock(repo: &Path) -> Result<bool, String> {
    use continuum_git::index_lock::{settle, Settled, STALE_INDEX_LOCK};
    match settle(repo, STALE_INDEX_LOCK) {
        Settled::Absent => Ok(true),
        Settled::Held { lock, age } => {
            deploy_note(&format!(
                "deploy-consume: {} is locked ({} s old, a git operation may hold it) — not deploying this tick; \
                 it is removed once it is {} s old with no git running in the tree",
                lock.display(),
                age.as_secs(),
                STALE_INDEX_LOCK.as_secs()
            ));
            Ok(false)
        }
        Settled::Cleared { lock, age } => {
            deploy_note(&format!(
                "deploy.tree.stale_lock_cleared: removed {} ({} s old, no git running in the tree) — a git process died mid-write",
                lock.display(),
                age.as_secs()
            ));
            Ok(true)
        }
        Settled::Failed { lock, error, .. } => Err(format!("deploy-consume: cannot remove stale {}: {error}", lock.display())),
    }
}

pub(super) async fn running_build_sha() -> Option<String> {
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        connection()
            .commands()
            .execute_value("ping", Value::Object(Default::default())),
    )
    .await
    .ok()?
    .ok()?;
    reply.get("buildSha").and_then(|v| v.as_str()).map(str::to_string)
}

/// The failure a best-effort capture reported, as words for the consumer log — `None` when it exited
/// clean. A step that only decides what comes next (`worktree remove`, `submodule sync`) does not
/// propagate; but a dropped failure is reported where its owner reads (swallowed_errors), so the
/// reason lands in the deploy note and any refusal that follows arrives with a cause attached.
pub(super) fn capture_failure(outcome: &continuum_core::system_resources::bounded_command::Captured) -> Option<String> {
    use continuum_core::system_resources::bounded_command::Captured;
    match outcome {
        Captured::Exited { code, stderr, .. } => (*code != Some(0)).then(|| {
            format!(
                "git exited {}: {}",
                code.map_or_else(|| "by signal".to_string(), |c| c.to_string()),
                String::from_utf8_lossy(stderr.as_bytes()).trim()
            )
        }),
        Captured::TimedOut => Some("git timed out".to_string()),
        Captured::Unstartable { error } => Some(format!("git could not run: {error}")),
    }
}

/// Ensure a detached worktree exists at [continuum_core::runtime::tracked_checkout::deploy_worktree_path] for the given `tip`.
/// Creates it via `git worktree add --detach` from `repo`, or refreshes an existing one
/// if the tip changed. Returns the worktree path (which is always [continuum_core::runtime::tracked_checkout::deploy_worktree_path]).
pub(super) fn ensure_deploy_worktree(repo: &Path, tip: &str) -> Result<PathBuf, String> {
    let worktree = continuum_core::runtime::tracked_checkout::deploy_worktree_path()
        .ok_or_else(|| "deploy-consume: no continuum home to create the deploy worktree".to_string())?;

    // Check if a valid worktree already exists for this tip.
    if worktree.is_dir() {
        // Verify it's actually a git worktree and points at the right commit.
        let head = continuum_core::system_resources::bounded_command::probe(
            "git",
            &["-C", worktree.to_string_lossy().as_ref(), "-c", "submodule.recurse=false", "rev-parse", "--short", "HEAD"]
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            std::time::Duration::from_secs(30),
        );
        if let Some(out) = head.stdout_if_ok() {
            let current_head = out.trim().to_string();
            // Compare against rev-parse --short HEAD (7+ chars).
            if tip.starts_with(&current_head) || current_head == &tip[..current_head.len()] {
                return Ok(worktree);
            }
        }
        // Existing worktree points at a different commit — remove it to recreate. The removal is
        // best-effort by design: when the directory cannot be cleared, `worktree add` below refuses
        // with its own error — but the reason goes into the consumer's log now, so that refusal
        // arrives with a cause attached instead of bare.
        let removed = continuum_core::system_resources::bounded_command::capture(
            "git",
            &["-C", repo.to_string_lossy().as_ref(), "worktree", "remove", "--force", worktree.to_string_lossy().as_ref()]
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            std::time::Duration::from_secs(30),
        );
        if let Some(reason) = capture_failure(&removed) {
            deploy_note(&format!(
                "deploy-consume: could not clear the stale worktree at {} — {reason}; the recreate below decides whether that stops this deploy",
                worktree.display()
            ));
        }
    }

    // Create the detached worktree.
    let result = continuum_core::system_resources::bounded_command::capture(
        "git",
        &[
            "-C", repo.to_string_lossy().as_ref(),
            "worktree", "add", "--detach",
            "-q"
        ]
            .iter()
            .copied()
            .chain(std::iter::once(worktree.to_string_lossy().as_ref()))
            .chain(std::iter::once(tip))
            .collect::<Vec<_>>(),
        std::time::Duration::from_secs(60),
    );
    match result {
                continuum_core::system_resources::bounded_command::Captured::Exited { code, .. } if code == Some(0) => {}
        _ => return Err("deploy-consume: cannot create the deploy worktree at {}; check git logs"
            .to_string()),
    }

    // Freshly created detached worktrees have empty submodule directories (no .git files).
    // `submodule update --init` alone only initializes already-registered submodules whose
    // .git file exists; it does not clone. We need sync to register all URLs from .gitmodules
    // into .git/config, then init+update to clone every submodule (including ones that were
    // present but never registered — the enrico case documented in card a1e1af51).
    let synced = continuum_core::system_resources::bounded_command::capture(
        "git",
        &[
            "-C", worktree.to_string_lossy().as_ref(),
            "submodule", "sync",
        ]
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        std::time::Duration::from_secs(60),
    );
    if let Some(reason) = capture_failure(&synced) {
        deploy_note(&format!(
            "deploy-consume: submodule sync in the new worktree failed ({reason}) — the update below decides whether that stops this deploy"
        ));
    }

    // Clone + checkout every registered submodule (quiet, recursive). This handles both:
    // - Fresh directories that need cloning (the enrico unregistered case)
    // - Directories whose .git file exists but point at the wrong commit
    let result = continuum_core::system_resources::bounded_command::capture(
        "git",
        &[
            "-C", worktree.to_string_lossy().as_ref(),
            "submodule", "update", "--quiet", "--recursive", "--init"
        ]
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        std::time::Duration::from_secs(120),
    );
    if let continuum_core::system_resources::bounded_command::Captured::Exited { code, .. } = &result {
        if *code != Some(0) {
            return Err("deploy-consume: cannot init submodules in the new worktree at {}; check git logs"
                .to_string());
        }
    }

    // Align submodules in the new worktree (they share `.git/modules` with the main repo,
    // but the working trees need to be initialized).
    continuum_git::submodules::align(&worktree, &|args: &[&str]| {
        let out = continuum_core::system_resources::bounded_command::probe(
            "git",
            &[
                "-C", worktree.to_string_lossy().as_ref(),
                "-c", "submodule.recurse=false"
            ]
                .iter()
                .copied()
                .chain(args.iter().copied())
                .collect::<Vec<_>>(),
            std::time::Duration::from_secs(60),
        );
                out.stdout_if_ok().map(|s| s.trim().to_string()).ok_or_else(|| "no output from submodule align".into())
    })?;

    Ok(worktree)
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::process::Command;

    /// Fixture test for git_in: creates a temp repo, makes one commit,
    /// calls git_in(repo, &["log", "-1", "--format=%H"]), asserts Ok and non-empty.
    #[test]
    fn test_git_in_fixture() {
        let tmp = std::env::temp_dir().join("deploy_ledger_git_in_test");
        // Clean up any leftover from prior runs
        let _ = fs::remove_dir_all(&tmp);
        
        // Create temp dir and init repo
        fs::create_dir_all(&tmp).unwrap();
        run_cmd(&tmp, "git", &["init"]);  // -q to suppress output
        run_cmd(&tmp, "git", &["config", "user.email", "test@test.com"]);
        run_cmd(&tmp, "git", &["config", "user.name", "Test User"]);
        
        // Create a file and commit it (one commit)
        let filepath = tmp.join("README.md");
        let mut f = fs::File::create(&filepath).unwrap();
        writeln!(f, "# Test repo for git_in fixture").unwrap();
        drop(f);
        run_cmd(&tmp, "git", &["add", "README.md"]);
        run_cmd(&tmp, "git", &["commit", "-m", "initial commit"]);
        
        // Now call git_in and verify it returns Ok with non-empty stdout
        let result = git_in(&tmp, &["log", "-1", "--format=%H"]);
        assert!(result.is_ok(), "git_in should succeed: {:?}", result.err());
        let sha = result.unwrap();
        assert!(!sha.is_empty(), "git log --format=%H should return non-empty SHA");
        assert_eq!(sha.len(), 40, "full git hash should be 40 chars");
        
        // Clean up
        let _ = fs::remove_dir_all(&tmp);
    }

    fn run_cmd<C: AsRef<std::ffi::OsStr>>(cwd: &PathBuf, cmd: C, args: &[&str]) {
        Command::new(cmd).current_dir(cwd).args(args).status().expect("command failed");
    }
}
