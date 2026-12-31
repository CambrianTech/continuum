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
// owed if the running build already is the tip → build from the substrate's own deploy
// worktree, never the main checkout (an operator's edits there block no deploy and are
// never stashed — review of #6365) → `reboot` (`--service` on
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

/// What a ledger read found beyond decoding it — the retirement of #6365's dirty-checkout
/// refusal is migrated away explicitly, never silently (card 61ba12dc).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LedgerRead {
    /// The receipt decoded as-is; there was nothing to migrate.
    Clean,
    /// Dropped a recorded refusal of wire kind `checkout_dirty`: the consumer builds from its
    /// own worktree (#6365), so no dirty main tree can refuse anymore, and holding the receipt
    /// reported Blocked for a cause nothing produces. The cleaned ledger is saved at once — or
    /// retired when wholly empty — so this drop happens once per stale file, never once per
    /// read. Every other entry survives: evidence is preserved; the dead refusal alone migrates.
    DroppedRetiredDirtyRefusal { request: String, build: String, reason: String },
}

/// The one part of an old receipt this migration needs to see, decoded by field name into a typed
/// shape at the seam — never read out of JSON as a spelling. `kind` decides whether the recorded
/// refusal is the retired one; request/build/reason are the facts its drop note names. Every field
/// defaults so a hand-edited receipt that omits some still migrates: the note then says what it has.
#[derive(serde::Deserialize)]
struct RetiredRefusalProbe {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    request: String,
    #[serde(default)]
    build: String,
    #[serde(default)]
    reason: String,
}

/// The ledger's outer shape as far as the probe is concerned. Serde ignores unknown fields; a
/// receipt whose `refusal` cannot be typed parses as None — migrating nothing, and letting the
/// strict decode judge it exactly as before.
#[derive(serde::Deserialize)]
struct ReceiptProbe {
    #[serde(default)]
    refusal: Option<RetiredRefusalProbe>,
}

impl ConsumeLedger {
    /// Only observed adoption resolves an incident. It never changes the newer
    /// request's selected build or forgives failures belonging to another build.
    pub(super) fn observe_running(&mut self, running: &str) -> bool {
        if self.refusal.as_ref().is_some_and(|r| r.resolved_by(running)) {
            self.refusal = None;
            // Clear orphaned failure/deferral records from prior builds.
            // Only retain entries keyed by the currently running sha.
            let kept: Vec<String> = self
                .failures
                .keys()
                .filter(|k| *k == running)
                .cloned()
                .collect();
            self.failures.retain(|k, _| kept.contains(k));
            let kept: Vec<String> = self
                .resource_deferrals
                .keys()
                .filter(|k| *k == running)
                .cloned()
                .collect();
            self.resource_deferrals.retain(|k, _| kept.contains(k));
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

    /// Decode the ledger. A recorded refusal of the retired dirty-checkout kind is migrated away
    /// on the way in ([`Self::read_migrating`] reports it); every other caller only wants the
    /// ledger itself.
    pub(super) fn read(path: &Path) -> Result<Self, String> {
        let (ledger, _) = Self::read_migrating(path)?;
        Ok(ledger)
    }

    /// Decode the ledger and report what migration found. A refusal of wire kind `checkout_dirty`
    /// is dropped before the strict decode — with that variant retired (#6365), keeping it would
    /// strand this node on "preserve evidence and repair" for a cause nothing can produce (card
    /// 61ba12dc) — and the cleaned ledger is saved at once, so the drop logs once per stale file.
    pub(super) fn read_migrating(path: &Path) -> Result<(Self, LedgerRead), String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((Self::default(), LedgerRead::Clean)),
            Err(error) => return Err(format!("cannot read deploy resource/failure ledger {}: {error}; preserved", path.display())),
        };
        let invalid = |error| format!("invalid deploy resource/failure ledger {}: {error}; preserve evidence and repair before retry", path.display());
        let mut value: Value = serde_json::from_str(&text).map_err(|error| invalid(format!("{error}")))?; // boundary: durable lifecycle receipt
        if value.get("failures_by_build").is_none() && value.get("resource_deferrals").is_none() {
            if value.get("tip").is_some_and(Value::is_string) && value.get("failures").and_then(Value::as_u64).is_some() {
                return Ok((Self::default(), LedgerRead::Clean)); // The documented old per-request shape attributes no build.
            }
            return Err(invalid("unrecognized receipt shape".into()));
        }
        // Migration point: the kind is checked on a typed probe of the raw JSON — decoded by field
        // name at the seam, never read out as a spelling (string-identities) — before a strict
        // decode that no longer knows the variant. The receipt stays owned by `value` so the
        // removal can take &mut value.
        let retired_refusal: Option<RetiredRefusalProbe> =
            serde_json::from_str::<ReceiptProbe>(&text).ok().and_then(|probe| probe.refusal);
        let dropped_facts = retired_refusal
            .filter(|r| r.kind == "checkout_dirty")
            .map(|r| (r.request, r.build, r.reason));
        if dropped_facts.is_some() {
            if let Some(receipt) = value.as_object_mut() { receipt.remove("refusal"); } // present: the probe typed it to reach here
        }
        let ledger: Self = serde_json::from_value(value).map_err(|error| invalid(format!("{error}")))?; // boundary: validated lifecycle receipt
        match dropped_facts {
            None => Ok((ledger, LedgerRead::Clean)),
            Some((request, build, reason)) => {
                // Persist the cleaned receipt at once — save retires it when nothing else remains —
                // so this drop is logged once per stale file. A failed rewrite leaves the stale
                // receipt for the next read to migrate again; this pass proceeds on the migrated
                // ledger either way, which is the whole point: a dead refusal must not strand one.
                let persisted = match ledger.save(path) {
                    Ok(()) => "the cleaned ledger replaces it on disk".to_string(),
                    Err(error) => format!("the cleaned ledger could not be written back ({error}); the next read migrates again"),
                };
                deploy_note(&format!(
                    "deploy-consume: migrated {}: dropped the recorded refusal of retired kind checkout_dirty (request {request}, build {build}: {}); every other entry is preserved, and {persisted}",
                    path.display(), reason,
                ));
                Ok((ledger, LedgerRead::DroppedRetiredDirtyRefusal { request, build, reason }))
            }
        }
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
/// ([`continuum_git::submodules::NO_RECURSION`]: `align` alone moves them). The step ends when its
/// process exits — no guessed timer (review of #6365: a 30 s cap answered "timed out" on `git fetch`
/// over a slow link and failed every deploy) — and a failure carries git's own words ([`capture_failure`]),
/// never a bare "unstartable or error" that drops the cause.
pub(super) fn git_in(repo: &Path, args: &[&str]) -> Result<String, String> {
    let repo_str = repo.to_string_lossy();
    // NO_RECURSION must come AFTER -C <repo> but BEFORE the subcommand.
    // `git fetch --quiet origin -c submodule.recurse=false` fails (unknown switch 'c').
    let mut all: Vec<&str> = vec!["-C", repo_str.as_ref()];
    all.extend_from_slice(&continuum_git::submodules::NO_RECURSION);
    all.extend_from_slice(args);
    git_outcome(&continuum_core::system_resources::bounded_command::run_to_exit("git", &all))
        .map_err(|why| format!("git {} — {why}", args.join(" ")))
}

/// A git step's outcome as its owner reads it: the trimmed stdout on a clean exit, and for every
/// other outcome the facts composed HERE — an exit code with git's own stderr (a signal named as
/// such), a timeout, an unstartable child with its error. Never a bare word that loses the cause
/// (Codex review of #6365, item 3). The match is exhaustive on purpose (Fable review): there is no
/// fallback arm answering for a case that cannot happen — [`capture_failure`] is DERIVED from this
/// function, and an answer to an impossible case becomes a silent lie the day the facts move.
pub(super) fn git_outcome(
    outcome: &continuum_core::system_resources::bounded_command::Captured,
) -> Result<String, String> {
    use continuum_core::system_resources::bounded_command::Captured;
    match outcome {
        Captured::Exited { code: Some(0), stdout, .. } => Ok(stdout.trim().to_string()),
        Captured::Exited { code, stderr, .. } => Err(format!(
            "git exited {}: {}",
            code.map_or_else(|| "by signal".to_string(), |c| c.to_string()),
            String::from_utf8_lossy(stderr.as_bytes()).trim()
        )),
        Captured::TimedOut => Err("git timed out".to_string()),
        Captured::Unstartable { error } => Err(format!("git could not run: {error}")),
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
/// DERIVED from [`git_outcome`] — the one exhaustive match owns every fact, so this cannot drift
/// into answering for a case that already has an arm there (Fable review of #6365).
pub(super) fn capture_failure(outcome: &continuum_core::system_resources::bounded_command::Captured) -> Option<String> {
    git_outcome(outcome).err()
}

/// Ensure a detached worktree exists at [continuum_core::runtime::tracked_checkout::deploy_worktree_path] for the given `tip`.
/// Creates it via `git worktree add --detach` from `repo`, or refreshes an existing one
/// if the tip changed. Returns the worktree path (which is always [continuum_core::runtime::tracked_checkout::deploy_worktree_path]).
pub(super) fn ensure_deploy_worktree(repo: &Path, tip: &str) -> Result<PathBuf, String> {
    let worktree = continuum_core::runtime::tracked_checkout::deploy_worktree_path()
        .ok_or_else(|| "deploy-consume: no continuum home to create the deploy worktree".to_string())?;
    ensure_deploy_worktree_at(repo, tip, &worktree)
}

/// The steps themselves, with the destination injected so a test can run them on a fixture tree
/// instead of this machine's real `<home>/cache/deploy-checkout` (Codex review of #6365, item 8).
/// Every git step here ends when its process exits — no guessed timer decides what "slow" means
/// (items 2 and 5) — every outcome is judged, clean exit only passes (item 1), and every failure
/// carries the path and git's own words (item 3).
pub(super) fn ensure_deploy_worktree_at(repo: &Path, tip: &str, worktree: &Path) -> Result<PathBuf, String> {
    let repo_str = repo.to_string_lossy();
    let worktree_str = worktree.to_string_lossy();

    // Check if a valid worktree already exists for this tip. A probe that cannot answer (nothing
    // there, not a repo) falls through to the remove-and-recreate below.
    if worktree.is_dir() {
        let head = continuum_core::system_resources::bounded_command::run_to_exit(
            "git",
            &["-C", worktree_str.as_ref(), "-c", "submodule.recurse=false", "rev-parse", "--short", "HEAD"],
        );
        // `tip.starts_with(short_head)` decides it alone. The old second half compared
        // `&tip[..current_head.len()]`, which panicked whenever the short HEAD was longer than the
        // tip (review of #6365, item 4); a full tip always starts with its own worktree's short
        // HEAD, and anything else is stale and gets recreated.
        if let continuum_core::system_resources::bounded_command::Captured::Exited { code: Some(0), stdout, .. } = &head {
            if tip.starts_with(stdout.trim()) {
                return Ok(worktree.to_path_buf());
            }
        }
        // Existing worktree points at a different commit — remove it to recreate. The removal is
        // best-effort by design: when the directory cannot be cleared, `worktree add` below refuses
        // with its own error — but the reason goes into the consumer's log now, so that refusal
        // arrives with a cause attached instead of bare.
        let removed = continuum_core::system_resources::bounded_command::run_to_exit(
            "git",
            &["-C", repo_str.as_ref(), "worktree", "remove", "--force", worktree_str.as_ref()],
        );
        if let Some(reason) = capture_failure(&removed) {
            deploy_note(&format!(
                "deploy-consume: could not clear the stale worktree at {} — {reason}; the recreate below decides whether that stops this deploy",
                worktree.display()
            ));
        }
    }

    // A worktree whose DIRECTORY was deleted from under its registration (eviction, an
    // operator's `rm -rf`) cannot simply be re-added: git answers "missing but already
    // registered" with exit 128, and then no later pass could ever recreate it either. Prune
    // clears registrations whose directory is gone — Fable ran exactly this sequence on a
    // scratch repo to prove both the failure and the fix (review of #6365). Unconditional: on
    // the healthy path it removes nothing and costs one clean exit.
    let pruned = continuum_core::system_resources::bounded_command::run_to_exit(
        "git",
        &["-C", repo_str.as_ref(), "worktree", "prune"],
    );
    if let Some(reason) = capture_failure(&pruned) {
        return Err(format!(
            "deploy-consume: cannot prune the stale worktree registrations of {}: {reason}",
            repo.display()
        ));
    }

    // Create the detached worktree. The refusal carries the path AND git's own words (item 3): the
    // old `"...at {}; check git logs".to_string()` never formatted and lost both.
    let created = continuum_core::system_resources::bounded_command::run_to_exit(
        "git",
        &["-C", repo_str.as_ref(), "worktree", "add", "--detach", "-q", worktree_str.as_ref(), tip],
    );
    if let Some(reason) = capture_failure(&created) {
        return Err(format!(
            "deploy-consume: cannot create the deploy worktree at {}: {reason}",
            worktree.display()
        ));
    }

    // Freshly created detached worktrees have empty submodule directories (no .git files).
    // `submodule update --init` alone only initializes already-registered submodules whose
    // .git file exists; it does not clone. We need sync to register all URLs from .gitmodules
    // into .git/config, then init+update to clone every submodule (including ones that were
    // present but never registered — the enrico case documented in card a1e1af51).
    let synced = continuum_core::system_resources::bounded_command::run_to_exit(
        "git",
        &["-C", worktree_str.as_ref(), "submodule", "sync"],
    );
    if let Some(reason) = capture_failure(&synced) {
        deploy_note(&format!(
            "deploy-consume: submodule sync in the new worktree failed ({reason}) — the update below decides whether that stops this deploy"
        ));
    }

    // Clone + checkout every registered submodule, ONE invocation per submodule with `--reference`
    // at the main checkout's copy of THAT submodule (CLAUDE.md's worktree rule): the clone reads
    // objects from local disk instead of over the network — 3.6 s on the M5 where a network clone
    // took minutes, and no guessed timer decides when slow becomes failed (items 1-2: every outcome
    // is judged here, clean exit only passes; `TimedOut`/`Unstartable` used to fall through to
    // success and build the worktree with empty engines). A submodule the main tree lacks checked
    // out gets a plain update. No `.gitmodules` in this tip's tree: nothing to enumerate, nothing
    // to do (the bulk no-op it replaces exited 0 the same way).
    if worktree.join(".gitmodules").exists() {
        let listed = continuum_core::system_resources::bounded_command::run_to_exit(
            "git",
            &["-C", worktree_str.as_ref(), "config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"],
        );
        let listing = git_outcome(&listed)
            .map_err(|why| format!("deploy-consume: cannot enumerate the submodules of {}: {why}", worktree.display()))?;
        for line in listing.lines() {
            // `git config --get-regexp` prints "<key> <value>" per submodule; the value is the path.
            let Some((_, raw)) = line.split_once(char::is_whitespace) else { continue };
            let path = raw.trim();
            if path.is_empty() {
                continue;
            }
            let reference = repo.join(path);
            let reference_str = reference.to_string_lossy();
            let mut args: Vec<&str> = vec!["-C", worktree_str.as_ref(), "submodule", "update", "--init", "--quiet", "--recursive"];
            if reference.join(".git").exists() {
                args.extend_from_slice(&["--reference", reference_str.as_ref()]);
            }
            args.push("--");
            args.push(path);
            let updated = continuum_core::system_resources::bounded_command::run_to_exit("git", &args);
            if let Some(reason) = capture_failure(&updated) {
                return Err(format!(
                    "deploy-consume: cannot init submodule {path} in the new worktree at {}: {reason}",
                    worktree.display()
                ));
            }
        }
    }

    // Align submodules in the new worktree (they share `.git/modules` with the main repo,
    // but the working trees need to be initialized). A failure carries git's own words, not a bare
    // "no output" (item 3).
    continuum_git::submodules::align(worktree, &|args: &[&str]| {
        let mut all: Vec<&str> = vec!["-C", worktree_str.as_ref(), "-c", "submodule.recurse=false"];
        all.extend_from_slice(args);
        git_outcome(&continuum_core::system_resources::bounded_command::run_to_exit("git", &all))
    })?;

    Ok(worktree.to_path_buf())
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::process::Command;

    /// Every git call this family makes carries `protocol.file.allow=always` per command — the fixtures clone from local paths, and a submodule's child clone does not read its superproject's config (measured on git 2.54 windows: an allow set locally was refused by the nested `submodule add`, while this flag carried it through; submodules.rs's runner passes the same per command). Harmless for calls that never touch file transport.
    fn run_git(cwd: &std::path::Path, args: &[&str]) -> String {
        let mut all = vec!["-c", "protocol.file.allow=always"];
        all.extend_from_slice(args);
        let out = Command::new("git").current_dir(cwd).args(&all).output().expect("git runs");
        assert!(out.status.success(), "git {args:?} in {} failed: {}", cwd.display(), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A one-commit fixture repo; returns its full HEAD sha. Every test gets this test's OWN tempdir —
    /// the fixed `temp_dir()/deploy_ledger_git_in_test` path collided between parallel runs (review of
    /// #6365, item 8).
    fn fixture_repo(dir: &std::path::Path) -> String {
        fs::create_dir_all(dir).expect("fixture repo dir");
        run_git(dir, &["init", "-q"]);
        run_git(dir, &["config", "user.email", "test@test.com"]);
        run_git(dir, &["config", "user.name", "Test User"]);
        let mut f = fs::File::create(dir.join("README.md")).expect("create fixture file");
        writeln!(f, "# fixture repo").expect("write fixture file");
        drop(f);
        run_git(dir, &["add", "README.md"]);
        run_git(dir, &["commit", "-qm", "initial commit"]);
        run_git(dir, &["rev-parse", "HEAD"])
    }

    // what this catches (Codex review of #6365): git_in's own contract — a clean run returns the
    // command's stdout, and a failing one returns an error carrying GIT'S WORDS. The old `_ =>` arm
    // answered a bare "unstartable or error" that dropped the cause (item 3), and the guessed 30 s cap
    // is gone with run_to_exit (items 2/5).
    #[test]
    fn git_in_returns_stdout_and_a_failing_step_keeps_its_words() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_sha = fixture_repo(dir.path());
        let sha = git_in(dir.path(), &["log", "-1", "--format=%H"]).expect("git log succeeds");
        assert_eq!(sha, repo_sha, "the fixture's one commit is what git reports");
        match git_in(dir.path(), &["log", "no-such-ref-6365"]) {
            Err(why) => assert!(why.contains("fatal"), "the error carries git's own words: {why}"),
            Ok(out) => panic!("a failing git step must not read as success: {out:?}"),
        }
    }

    // what this catches (Codex review of #6365, items 1 and 4): ensure_deploy_worktree's phases on a
    // fixture tree — fresh creates at the tip; an unchanged tip REUSES the worktree in place (the
    // planted marker survives); a new tip REMOVES and recreates it (marker gone, HEAD at the new
    // tip). The old tip check sliced `&tip[..current_head.len()]` and panicked on a short tip; the
    // last phase pins that this now refuses cleanly with git's words instead. A timed-out or
    // unstartable submodule step can no longer fall through to success: every outcome is judged, and
    // these phases run the whole path (sync → per-submodule update → align) on a real tree, and
    // a worktree DIRECTORY deleted from under its registration is pruned and recreated (#6365).
    #[test]
    fn ensure_deploy_worktree_is_fresh_reused_and_refreshed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_dir = dir.path().join("repo");
        fixture_repo(&repo_dir);
        let tip1 = run_git(&repo_dir, &["rev-parse", "HEAD"]);
        let worktree = dir.path().join("checkout");

        // Fresh: nothing there yet — created at the tip.
        assert_eq!(ensure_deploy_worktree_at(&repo_dir, &tip1, &worktree).expect("fresh worktree"), worktree);
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), tip1, "the worktree stands at the requested tip");

        // Same tip: reused in place — an untracked marker surviving proves no remove/recreate ran.
        fs::write(worktree.join("marker"), "planted").expect("plant marker");
        ensure_deploy_worktree_at(&repo_dir, &tip1, &worktree).expect("same tip");
        assert!(worktree.join("marker").exists(), "an unchanged tip must reuse the worktree in place");

        // New tip: the stale tree is removed and recreated at it.
        let mut f = fs::File::create(repo_dir.join("second.txt")).expect("create second file");
        writeln!(f, "a second commit").expect("write");
        drop(f);
        run_git(&repo_dir, &["add", "second.txt"]);
        run_git(&repo_dir, &["commit", "-qm", "second commit"]);
        let tip2 = run_git(&repo_dir, &["rev-parse", "HEAD"]);
        ensure_deploy_worktree_at(&repo_dir, &tip2, &worktree).expect("new tip");
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), tip2, "the worktree moved to the new tip");
        assert!(!worktree.join("marker").exists(), "a new tip must clear the stale tree, marker and all");

        // The directory deleted from under a registered worktree (eviction, an operator's rm): git
        // still holds the registration, so `worktree add` alone refuses with "missing but already
        // registered" — the prune before the add clears it and the recreate succeeds (review of
        // #6365: Fable ran exactly this sequence to prove both halves).
        fs::remove_dir_all(&worktree).expect("delete the worktree directory");
        ensure_deploy_worktree_at(&repo_dir, &tip2, &worktree).expect("a deleted worktree directory must be recreated");
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), tip2, "the recreated worktree stands at the tip");

        // A tip shorter than the worktree's HEAD used to panic in the comparison; it now refuses with
        // git's own words (item 4: no slice — `starts_with` alone decides).
        match ensure_deploy_worktree_at(&repo_dir, "", &worktree) {
            Err(why) => assert!(
                why.contains("invalid reference") || why.contains(worktree.display().to_string().as_str()),
                "the refusal names git's words or the path: {why}"
            ),
            Ok(path) => panic!("an empty tip must not read as a worktree, got {}", path.display()),
        }
    }

    // what this catches (Fable review of #6365): an operator's tracked edit in the MAIN tree
    // blocks no deploy and survives one — the consumer builds from its own worktree, so there
    // is nothing to protect that tree FROM a deploy. The old RefuseDirty verdict returned before
    // any of this ran, and the request then stood forever behind edits (the card's own receipt:
    // the main tree sat dirty since 2026-10-25).
    #[test]
    fn an_edit_in_the_main_tree_blocks_nothing_and_survives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_dir = dir.path().join("repo");
        fixture_repo(&repo_dir);
        let tip = run_git(&repo_dir, &["rev-parse", "HEAD"]);
        // A tracked edit, uncommitted: the operator's work in progress.
        fs::write(repo_dir.join("README.md"), "# fixture repo\nedited, not committed").expect("edit main tree");
        let worktree = dir.path().join("checkout");

        ensure_deploy_worktree_at(&repo_dir, &tip, &worktree).expect("a dirty main tree must not block the deploy worktree");
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), tip);
        assert_eq!(
            fs::read_to_string(repo_dir.join("README.md")).expect("read the edited file"),
            "# fixture repo\nedited, not committed",
            "the deploy leaves the operator's edit exactly as it found it"
        );
    }

    /// Identity for every fixture repo this test family creates — commits need an author.
    /// (File-transport permission lives in `run_git` itself as a per-command flag: an allow set
    /// locally does not reach a submodule's child clone, measured on git 2.54 windows.)
    fn prepare_repo(dir: &std::path::Path) {
        run_git(dir, &["config", "user.email", "test@test.com"]);
        run_git(dir, &["config", "user.name", "Test User"]);
    }

    /// The fixture's submodule remotes are local paths. Git ≥2.38 refuses them unless the
    /// transport is allowed, and `ensure_deploy_worktree_at`'s internal spawn runs through
    /// production code that takes no test-only flags — so the allowance rides on an env var,
    /// scoped to exactly that call (a real deploy never sets it; 9bb24964). RAII restore: a
    /// failing assert must not leak it into neighbouring tests.
    struct AllowFileTransport;
    impl AllowFileTransport {
        fn new() -> Self {
            std::env::set_var("GIT_ALLOW_PROTOCOL", "file");
            std::env::set_var("GIT_PROTOCOL_FROM_USER", "1"); // the var is honoured only when set by a user
            Self
        }
    }
    impl Drop for AllowFileTransport {
        fn drop(&mut self) {
            std::env::remove_var("GIT_ALLOW_PROTOCOL");
            std::env::remove_var("GIT_PROTOCOL_FROM_USER");
        }
    }

    // what this catches (card e2944d68, M5 2026-12-27/28): a deploy worktree made for a tip that
    // MOVED the engine pin must come up with its fork checked out at THAT pin — initialised by
    // reference from the main checkout's copy (CLAUDE.md phase 2), no hand step. On M5 the same
    // situation read "not initialized" in ~/.continuum/worktrees/g2-external; only a manual
    // `git -C core/vendor/llama.cpp checkout --detach <pin>` unblocked it, and skipping that step
    // compiled the previous fork under the new pin and reported success. The guard that now refuses
    // a mismatched checkout lives in install-llama-server.sh; this test pins its other half — that
    // the supported path never needs the hand move at all.
    #[test]
    fn a_deploy_worktree_initializes_its_fork_at_the_tips_pin() {
        let dir = tempfile::tempdir().expect("tempdir");

        // The engine remote: two published pins, old then new (both pushed — this is the normal case;
        // an unpublished pin has no deploy path and install-llama-server.sh refuses it by name).
        let engine_dir = dir.path().join("engine-remote");
        fs::create_dir_all(&engine_dir).expect("engine remote dir");
        run_git(&engine_dir, &["init", "-q"]);
        prepare_repo(&engine_dir);
        fs::write(engine_dir.join("a"), "one").expect("write engine file");
        run_git(&engine_dir, &["add", "a"]);
        run_git(&engine_dir, &["commit", "-qm", "old pin"]);
        let old_pin = run_git(&engine_dir, &["rev-parse", "HEAD"]);
        fs::write(engine_dir.join("a"), "two").expect("rewrite engine file");
        run_git(&engine_dir, &["commit", "-qam", "new pin"]);
        let new_pin = run_git(&engine_dir, &["rev-parse", "HEAD"]);

        // The superproject origin: pins the engine at tip1, moves it to a different commit at tip2.
        let origin = dir.path().join("origin");
        fs::create_dir_all(&origin).expect("origin dir");
        run_git(&origin, &["init", "-q"]);
        prepare_repo(&origin);
        run_git(&origin, &["submodule", "add", "-q", engine_dir.to_string_lossy().as_ref(), "core/vendor/llama.cpp"]);
        run_git(&origin.join("core/vendor/llama.cpp"), &["checkout", "-q", &old_pin]); // pin the OLD one first
        run_git(&origin, &["add", "core/vendor/llama.cpp"]);
        run_git(&origin, &["commit", "-qm", "tip on the old pin"]);
        let tip1 = run_git(&origin, &["rev-parse", "HEAD"]);
        run_git(&origin.join("core/vendor/llama.cpp"), &["checkout", "-q", &new_pin]);
        run_git(&origin, &["add", "core/vendor/llama.cpp"]);
        run_git(&origin, &["commit", "-qm", "tip on the new pin"]);
        let tip2 = run_git(&origin, &["rev-parse", "HEAD"]);

        // The node's main checkout at tip1 with its fork initialised — as nodes have it.
        let repo_dir = dir.path().join("main");
        run_git(dir.path(), &["clone", "-q", origin.to_string_lossy().as_ref(), "main"]);
        prepare_repo(&repo_dir); // no commits here; the file-transport flag covers its submodule clones
        run_git(&repo_dir, &["checkout", "-q", "--detach", &tip1]);
        run_git(&repo_dir, &["submodule", "update", "-q", "--init"]);

        // The deploy worktree for tip2: created by the supported path alone — no hand step.
        let worktree = dir.path().join("checkout");
        // The fixture's submodule remotes are local paths; only this call needs the transport allowed.
        let _allow_file_transport = AllowFileTransport::new();
        ensure_deploy_worktree_at(&repo_dir, &tip2, &worktree)
            .expect("a pin change must deploy from a fresh worktree without moving the fork by hand");
        assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), tip2, "the worktree stands at the requested tip");
        let engine_head = run_git(&worktree.join("core/vendor/llama.cpp"), &["rev-parse", "HEAD"]);
        assert_eq!(engine_head, new_pin, "the worktree's fork is checked out at the TIP'S pin, not the main checkout's old one");

        // The operator's own tree is untouched by its deploy: still tip1 with the old fork.
        assert_eq!(run_git(&repo_dir, &["rev-parse", "HEAD"]), tip1);
        assert_eq!(
            run_git(&repo_dir.join("core/vendor/llama.cpp"), &["rev-parse", "HEAD"]),
            old_pin,
            "deploying from the main checkout leaves its fork exactly where it stood"
        );
    }
}

