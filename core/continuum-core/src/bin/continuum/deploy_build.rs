//! The deploy build, run BESIDE serving: the residents keep acting while it compiles, and only the stop and start of
//! the core are dark (Joel, 2026-12-06: "Our goal is zero downtime for persona. We were waiting before and it's not
//! really necessary."). A failed build never touches the serving core, so it needs no way back.
//!
//! It runs below the foreground (`continuum_host::process_class`), the class every child of a mind already runs in:
//! it takes every core the engine is not using and yields the moment the engine wants one. Memory is not what it
//! competes for on a node with today's engine: on the M5 (2026-12-06, build 9875d1a5c8) a release build beside four
//! serving residents peaked at 4.8 GB in its largest rustc and the machine never went below 25% free; what it took
//! was CPU, at the foreground's priority, so her decode fell from 55-63 to 15-20 tok/s. The 2026-10-23 Metal
//! out-of-memory that made the build dark ("Take down serving while building", 10-24) was a check at the engine's
//! priority before swaps were planned; under memory pressure the build is outside pressure on the engine's holding
//! (SHARED-RESOURCES.md, "One authority, one ledger").

use super::*;

/// The build receipt is the installer's contract, owned with the prebuilt artifact (card dd66e5e0).
pub(super) use continuum_cli_lifecycle::prebuilt_artifact::build_receipt::BuildReceipt;

/// The build that was serving when a deploy stopped it: what a failed handoff after the stop (staging, an engine
/// phase, a launch) puts back, so the node never stays dark.
pub(super) enum PreviousCore {
    /// The supervisor's slot still holds it: a build is staged into the slot only after it
    /// succeeds, so restoring is the supervisor starting the slot it already has.
    Supervised(PreparedCoreService, PrebuiltCore),
    /// A directly launched core, copied aside BEFORE the build, which writes the same cargo
    /// path the running core was exec'd from and may leave a half-built file there.
    Direct(PrebuiltCore),
}

impl PreviousCore {
    /// Read before the stop. `None` = no core was serving, so nothing can be left dark.
    /// An error refuses the reboot while the core still serves: without a way back, a
    /// failed build would leave the node down.
    pub(super) async fn capture(old: &[i32], service: bool, socket: &str) -> Result<Option<Self>, String> {
        if old.is_empty() {
            return Ok(None);
        }
        if service {
            return match PreparedCoreService::for_start(socket).await? {
                Some((supervisor, core)) => Ok(Some(Self::Supervised(supervisor, core))),
                None => Err("no registered supervisor holds the serving build; nothing could restore it if the build failed".to_string()),
            };
        }
        let exe = running_core_exe(old)?;
        let kept_dir = continuum_core::paths::continuum_home()?.join("state").join("reboot-previous-core");
        std::fs::create_dir_all(&kept_dir).map_err(|e| format!("cannot create {}: {e}", kept_dir.display()))?;
        let name = exe.file_name().ok_or_else(|| format!("serving core path {} has no file name", exe.display()))?;
        let kept = kept_dir.join(name);
        std::fs::copy(&exe, &kept).map_err(|e| format!("cannot keep the serving build {} aside: {e}", exe.display()))?;
        let sha = binary_build_sha(&kept).await?;
        Ok(Some(Self::Direct(PrebuiltCore::from_report(kept, sha, None)?)))
    }

    /// Start the previous build again and say what is serving. Always returns the report
    /// the caller fails with: `failed` first, then the restore's outcome.
    pub(super) async fn restore(self, failed: String, old: &[i32]) -> String {
        eprintln!("⚠ {failed}\n▶ restarting the previous build so the node does not stay dark");
        let (launched, core) = match self {
            Self::Supervised(supervisor, core) => (supervisor.launch(old).await, core),
            Self::Direct(core) => (launch_core(old, LaunchSource::Prebuilt(&core)).await, core),
        };
        match launched {
            Err(again) => format!("{failed}; the previous build {} did not come back either, the node is DARK: {again}", core.build_sha),
            Ok(secs) => match restored_build_identity(&core.path).await {
                Ok(sha) => format!("{failed}; rolled back: the previous build {sha} is serving again ({secs}s to answer)"),
                Err(why) => format!("{failed}; the previous build was restarted but what answers is unproven: {why}"),
            },
        }
    }
}

/// A failure after the stop: restart the previous build when there is one, and report both,
/// keeping the failure's class (a deploy consumer retries a resource deferral, never a broken
/// build).
pub(super) async fn restore_or_report(previous: Option<PreviousCore>, failed: PublishedCoreError, old: &[i32]) -> PublishedCoreError {
    let Some(previous) = previous else {
        return failed;
    };
    let report = previous.restore(failed.to_string(), old).await;
    match failed {
        PublishedCoreError::Artifact(_) => PublishedCoreError::Artifact(report),
        PublishedCoreError::SourcePending(_) => PublishedCoreError::SourcePending(report),
        PublishedCoreError::CapabilityDeferred(_) => PublishedCoreError::CapabilityDeferred(report),
        PublishedCoreError::OperationalBlocked(_) => PublishedCoreError::OperationalBlocked(report),
        PublishedCoreError::Held(_) => PublishedCoreError::Held(report),
        PublishedCoreError::ResourceDeferred(deferral) => PublishedCoreError::ResourceDeferred(
            continuum_cli_lifecycle::prebuilt_artifact::ResourceDeferral { reason: report, ..deferral },
        ),
    }
}

/// The executable of the serving core, from the process itself (never re-resolved from a
/// path guess, which could name a different file than the one that is running).
pub(super) fn running_core_exe(old: &[i32]) -> Result<PathBuf, String> {
    let pids: Vec<u32> = old.iter().map(|pid| *pid as u32).collect();
    continuum_kernel::system_resources::process_tree::ProcessTable::read()
        .exe_of(&pids)
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("cannot read the executable of serving core pid(s) {old:?}"))
}

/// How long the node was dark, by phase, printed into the deploy log every reboot: the stop and the start, the only
/// time no core serves her.
pub(super) struct DarkWindow {
    stopping: std::time::Instant,
    stopped: Option<Duration>,
}

impl DarkWindow {
    pub(super) fn start() -> Self {
        Self { stopping: std::time::Instant::now(), stopped: None }
    }
    pub(super) fn stopped(&mut self) {
        self.stopped = Some(self.stopping.elapsed());
    }
    /// The receipt once the new core answers.
    pub(super) fn receipt(&self) -> String {
        let total = self.stopping.elapsed();
        let stop = self.stopped.unwrap_or(total); // unwrap_or: a stop never recorded never ended, so the whole window was the stop
        let start = total.saturating_sub(stop);
        format!("dark window {}s: stop {}s, start to answering {}s", total.as_secs(), stop.as_secs(), start.as_secs())
    }
}

/// Build through the start script's own definition (`CONTINUUM_BUILD_ONLY=1`) while the core serves, below the
/// foreground (module doc). The exact artifact the script reports is validated before anything stops.
pub(super) async fn build_beside_serving(mut cmd: std::process::Command) -> Result<PrebuiltCore, String> {
    let receipt = BuildReceipt::create()?;
    cmd.env("CONTINUUM_BUILD_ONLY", "1")
        .env("CONTINUUM_BUILD_RECEIPT", &receipt.0)
        .stdin(Stdio::null());
    // Under the deploy consumer there is no terminal: the build's output goes to the
    // consumer's log, or a failing build leaves no reason anywhere (2026-09-19, the
    // 5090's first unattended deploy: 30 minutes of rustc, then nothing to read). A log
    // named and not openable is a refused build, never a build into the terminal.
    let outputs = match DEPLOY_LOG.get() {
        Some(path) => {
            let stdout = open_log_for_child(path).map_err(|e| format!("the build could not open its log {}: {e}", path.display()))?;
            let stderr = stdout.try_clone().map_err(|e| format!("the build could not share its log {}: {e}", path.display()))?;
            continuum_host::owned_launch::Outputs::Files { stdout, stderr }
        }
        None => continuum_host::owned_launch::Outputs::Inherited,
    };
    // An owned tree: cancelling the deploy ends bash, cargo and rustc together (orphan compilers
    // on the 5090, 2026-10-01). Lowered right after its spawn, so every compiler it starts runs below the engine.
    let status = match continuum_host::owned_launch::launch(&mut cmd, outputs) {
        Ok(tree) => {
            continuum_kernel::system_resources::child_class::lower(Some(tree.id()), "deploy build");
            tree.wait().await
        }
        Err(error) => Err(error),
    };
    let status = status.map_err(|e| {
        format!("the build could not start: {e}")
    })?;
    if !status.success() {
        // Say WHAT ran. Three consumer attempts on the 5090 (2026-09-19) each died
        // in one second with nothing in the log; the exit code alone named nothing.
        return Err(format!("the build exited {status}\n{}", describe(&cmd)));
    }
    PrebuiltCore::prepare(&receipt.artifact()?).await
}

/// What ran, for a failed build's error: the program, its arguments, its directory and the NAMES of the
/// environment it was given, never their values. A value can be a credential: GH_TOKEN and HF_TOKEN reached
/// reboot's output this way on the M5 2026-11-28 14:52Z (card 6d377bf1). `Command`'s own Debug prints the
/// values it was given too, so it is never formatted here.
fn describe(cmd: &std::process::Command) -> String {
    let args: Vec<String> = cmd.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect();
    let env_keys: Vec<String> = cmd
        .get_envs()
        .map(|(key, value)| match value {
            Some(_) => key.to_string_lossy().into_owned(),
            None => format!("{} (removed)", key.to_string_lossy()),
        })
        .collect();
    let cwd = cmd.get_current_dir().map(|dir| dir.to_path_buf()).or_else(|| std::env::current_dir().ok());
    format!(
        "  program: {}\n  args: {args:?}\n  env set (keys only; values are never printed): {env_keys:?}\n  cwd: {cwd:?}",
        cmd.get_program().to_string_lossy()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (card 6d377bf1; the M5 2026-11-28 14:52Z: a failed canary build printed GH_TOKEN and
    // HF_TOKEN in plain text): a failed build's description carrying an environment value. It names every
    // key it was given, and no value.
    #[test]
    fn a_failed_build_names_its_env_keys_and_never_their_values() {
        let mut cmd = std::process::Command::new("cargo");
        cmd.args(["build", "--release"]).env("GH_TOKEN", "ghp_a-secret-never-printed").env("CARGO_TARGET_DIR", "/tmp/target").env_remove("RUSTFLAGS");
        let described = describe(&cmd);
        assert!(described.contains("GH_TOKEN") && described.contains("CARGO_TARGET_DIR"), "{described}");
        assert!(described.contains("RUSTFLAGS (removed)"), "{described}");
        assert!(!described.contains("ghp_a-secret-never-printed"), "a value reached the description: {described}");
        assert!(!described.contains("/tmp/target"), "no env value at all, a path included: {described}");
        assert!(described.contains("cargo") && described.contains("--release"), "{described}");
    }
}
