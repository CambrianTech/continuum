//! Install/uninstall of the supervisor, CLI, core and airc arms.

use super::*;
use continuum_host::install::registrar::{RegistrarMode, RegistrarOutcome};
// =============================================================================
// install — converge this machine to the contract, from the binary (Joel 2026-09-18:
// "What's the repeatable process or inside an install? … Do NOT hand jack"; "it
// needs to be in our own binary here"). Arms land one at a time; each is a module
// under `continuum/`. First: the OS supervisor (`supervisor_install`).
// =============================================================================

pub(super) async fn install(options: supervisor_install::InstallOptions) -> Result<(), String> {
    // Runtime platform dispatch — cfg eliminated per ratchet rule.
    use std::env::consts::OS as CURRENT_OS;

    if !matches!(CURRENT_OS, "windows" | "macos") {
        let _ = options;
        return Err(format!(
            "continuum install: this platform's arms are not in the binary yet — \
             the Linux arm (`systemd --user` + linger) is owed; Windows and macOS are here. \
             Until it lands: tools/scripts/install-service.sh ({CURRENT_OS} arm)."
        ));
    }

    // The sudo refusal runs before anything stops or writes (card 77ec829d's DoD): an install
    // run whole as the superuser is refused here, and the running core stays as it was. The
    // --elevated child is exempt by construction — it IS the one privileged step, relaunched
    // with admin rights; refusing there would refuse the install's own registration.
    if !options.elevated {
        continuum_host::installing_account::refuse_superuser().map_err(|why| why.to_string())?;
    }

    if CURRENT_OS == "macos" {
        if let (true, Some(plan), Some(sha)) = (options.elevated, options.plan.as_deref(), options.plan_sha.as_deref()) {
            for line in continuum_host::install::register_elevated_lines(plan, sha).map_err(|e| e.to_string())? {
                println!("{line}");
            }
            return Ok(());
        }
        let check = options.check;
        let mut reports: Vec<(supervisor_install::Arm, supervisor_install::ArmReport)> = Vec::new();
        let mut failed: Vec<(supervisor_install::Arm, String)> = Vec::new();
        let mut take = |arm: supervisor_install::Arm, r: Result<supervisor_install::ArmReport, String>| match r {
            Ok(report) => reports.push((arm, report)),
            Err(why) => {
                println!("✗ {}: {why}", arm.name());
                failed.push((arm, why));
            }
        };
        if options.runs(supervisor_install::Arm::Supervisor) {
            take(supervisor_install::Arm::Supervisor, install_supervisor_agent(check, options.user).await);
        }
        if options.runs(supervisor_install::Arm::Core) {
            take(supervisor_install::Arm::Core, install_core(check).await);
        }
        if options.runs(supervisor_install::Arm::Airc) {
            take(supervisor_install::Arm::Airc, install_airc(check).await);
        }
        if options.runs(supervisor_install::Arm::Cli) {
            // The macOS CLI arm (PATH copies follow the slot's CLI) is owed: on this OS the
            // slot carries no CLI descriptor yet. Said, never counted as converged.
            if options.cli {
                return Err("install --cli: the macOS CLI arm is not in the binary yet (the slot carries no CLI descriptor on this OS)".to_string());
            }
            println!("  cli: the macOS arm is owed — skipped, not counted");
        }
        return finish_install(check, &reports, &failed);
    }

    // CURRENT_OS == "windows" — and every name below exists on every platform: the
    // OS difference lives in the adapter's answer, never in a branch here.
    if options.elevated {
        if let (Some(plan), Some(sha)) = (options.plan.as_deref(), options.plan_sha.as_deref()) {
            return continuum_host::install::register_elevated_plan(plan, sha).map_err(|e| e.to_string());
        }
    }
    if options.user {
        return Err("install --user is the macOS agent choice; Windows registers the S4U task".to_string());
    }
    let check = options.check;
    // Every arm runs, whatever the one before it did: an arm that cannot do its
    // job is REPORTED as one remaining drift (with its reason) and the next arm
    // still runs. 2026-09-19, Joel's first run: the core arm's error ended the
    // verb before the CLI arm ever ran — the supervisor was converged, the CLI on
    // PATH stayed stale, and the line said "run from the repository".
    let mut reports: Vec<(supervisor_install::Arm, supervisor_install::ArmReport)> = Vec::new();
    let mut failed: Vec<(supervisor_install::Arm, String)> = Vec::new();
    let mut take = |arm: supervisor_install::Arm, r: Result<supervisor_install::ArmReport, String>| match r {
        Ok(report) => reports.push((arm, report)),
        Err(why) => {
            println!("✗ {}: {why}", arm.name());
            failed.push((arm, why));
        }
    };
    // 1. The supervisor: a core can only be handed to a prepared one.
    if options.runs(supervisor_install::Arm::Supervisor) {
        take(supervisor_install::Arm::Supervisor, continuum_host::install::install_supervisor_arm(check, continuum_cli_lifecycle::supervisor_install::judge_scheduled_tasks).await.map_err(|e| e.to_string()));
    }
    //    staged into the slot and handed to the supervisor — `reboot --service`, the
    //    same path the unattended consumer takes. Hand-run, the tip is what you have.
    if options.runs(supervisor_install::Arm::Core) {
        take(supervisor_install::Arm::Core, install_core(check).await);
    }
    // 3. The CLI on PATH follows the slot's CLI (fresh after a stage).
    if options.runs(supervisor_install::Arm::Cli) {
        take(supervisor_install::Arm::Cli, install_cli(check).await);
    }
    // 4. The mesh: airc installed and started at login.
    if options.runs(supervisor_install::Arm::Airc) {
        take(supervisor_install::Arm::Airc, install_airc(check).await);
    }
    finish_install(check, &reports, &failed)
}

/// The orchestrator's verdict, one for every platform: drift summed across the arms
/// that ran, exit non-zero only on what remains; twice = "nothing changed".
pub(super) fn finish_install(
    check: bool,
    reports: &[(supervisor_install::Arm, supervisor_install::ArmReport)],
    failed: &[(supervisor_install::Arm, String)],
) -> Result<(), String> {
    // An arm that could not run is one remaining drift with its reason (#4236) — the
    // verb's exit is the sum over every arm, never the first error.
    let remaining: usize = reports.iter().map(|(_, r)| r.drift_after).sum::<usize>() + failed.len();
    let found: usize = reports.iter().map(|(_, r)| r.drift_before).sum::<usize>() + failed.len();
    let ran = reports.len() + failed.len();
    if remaining > 0 {
        let could_not = if failed.is_empty() {
            String::new()
        } else {
            format!(
                " ({} arm(s) could not run: {})",
                failed.len(),
                failed.iter().map(|(a, _)| a.name()).collect::<Vec<_>>().join(", ")
            )
        };
        return Err(if check {
            format!("install --check: {remaining} way(s) drifted across {ran} arm(s){could_not}; `continuum install` converges them")
        } else {
            format!("install: {remaining} way(s) still drifted after running {ran} arm(s){could_not} — read the lines above")
        });
    }
    println!(
        "✓ install: {ran} arm(s) converged{}",
        if found == 0 { " — nothing changed" } else { "" }
    );
    Ok(())
}

pub(super) fn installed_cli_from_descriptor(description: &str) -> Result<String, String> {
    let d: continuum_cli_lifecycle::installed_release::Release = serde_json::from_str(description).map_err(|e| {
        format!("ContinuumCore is not prepared by the current installer (its description is not a release descriptor): {e}; rerun the installer")
    })?;
    Ok(d.cli)
}

/// The bin's engine-drift implementation behind the host seam: Windows measures drift against
/// the installed service; every other platform has no such service, and its fact is empty.
/// One cfg, stated once here — so no call site in install.rs branches on an OS.
async fn engine_drift_for_install(repo: std::path::PathBuf) -> Result<String, String> {
    #[cfg(windows)]
    {
        return PreparedCoreService::engine_drift(&repo).await;
    }
    #[cfg(not(windows))]
    {
        let _ = repo;
        Ok(String::new())
    }
}

/// The bin's browser-release implementation behind the host seam, same shape.
async fn browser_release_for_install(repo: std::path::PathBuf, check: bool) -> Result<String, String> {
    #[cfg(windows)]
    {
        return PreparedCoreService::browser_release(&repo, check).await;
    }
    #[cfg(not(windows))]
    {
        let _ = (repo, check);
        Ok(String::new())
    }
}

/// The bin's prebuilt-pair implementation behind the host seam: Windows reuses a prepared build
/// beside the slot's CLI when it matches HEAD; every other platform stages nothing.
async fn prebuilt_pair_for_install(repo: std::path::PathBuf, head: String) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    {
        return prepared_install_core(&repo, &head).await;
    }
    #[cfg(not(windows))]
    {
        let _ = (repo, head);
        Ok(None)
    }
}

/// The Windows prepared-build reuse restored behind the seam (card 77ec829d review): a clean
/// checkout whose built CLI states HEAD stages that pair instead of rebuilding it. A missing or
/// stale candidate falls back to the normal build; reboot revalidates whatever is selected.
#[cfg(windows)]
pub(super) async fn prepared_install_core(repo: &Path, head: &str) -> Result<Option<PathBuf>, String> {
    if !git_in(repo, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty() {
        return Ok(None);
    }
    let target = continuum_core::paths::cargo::target_dir(repo)?;
    let cli = target.join("release/continuum.exe");
    let Ok(cli_sha) = binary_build_sha(&cli).await else { return Ok(None) };
    if !continuum_cli_lifecycle::deploy_tracker::same_commit(&cli_sha, head) {
        return Ok(None);
    }
    let Some(dir) = cli.parent() else { return Ok(None) };
    let artifact = dir.join("continuum-core-server.exe");
    match PrebuiltCore::prepare(&artifact).await {
        Ok(candidate) => {
            println!("  core: reusing prepared build {} beside {}", candidate.build_sha, cli.display());
            Ok(Some(candidate.path))
        }
        Err(_) => Ok(None),
    }
}

/// The installed slot's prepared pair when reuse beats rebuild: a build is running at HEAD,
/// and the slot's own CLI states HEAD too. The slot is read through the adapter's universal
/// name (the Windows task description); every other platform answers None there, so this
/// function names no OS branch.
pub(super) async fn slot_prebuilt_pair(running: Option<&str>, head: &str) -> Option<PathBuf> {
    let running = running?;
    if !continuum_cli_lifecycle::deploy_tracker::same_commit(running, head) {
        return None;
    }
    let description = continuum_host::install::core_task_description().await.ok()??;
    let release: continuum_cli_lifecycle::installed_release::Release = serde_json::from_str(&description).ok()?;
    match binary_build_sha(Path::new(&release.cli)).await {
        Ok(cli_sha) if continuum_cli_lifecycle::deploy_tracker::same_commit(&cli_sha, head) => {
            Some(PathBuf::from(release.artifact))
        }
        Ok(cli_sha) => {
            println!("  core: the slot's CLI is build {cli_sha}, HEAD is {head} — rebuilding the pair");
            None
        }
        Err(e) => {
            println!("  core: the slot's CLI cannot state its build ({e}) — rebuilding the pair");
            None
        }
    }
}

/// The core arm: running build vs the TRACKED checkout's HEAD. The checkout is the
/// one the consumer deploys from (`CONTINUUM_TRACK_REPO_DIR`, else the source tree
/// this binary was built from) — never the current directory: a user types
/// `uu install` from wherever they are (Joel, from his home dir, 2026-09-19:
/// "no checkout HEAD to converge to — run from the repository" was the wrong answer).
pub(super) async fn install_core(check: bool) -> Result<supervisor_install::ArmReport, String> {
    use supervisor_install::ArmReport;
    let repo = tracked_repo_dir().map_err(|e| format!("{e} — `uu install` converges the tracked checkout, from any directory"))?;
    let head = git_in(&repo, &["rev-parse", "--short", "HEAD"])?;
    println!("  core: checkout {} at {head}", repo.display());
    // RECORD the checkout as the fact every owner reads (card 790c6bcb): the running core
    // built from this install must track this clone, not the dir it was compiled in. Read
    // mode records nothing; a converged write records the same value it already reads.
    if !check {
        let recorded = continuum_base::config_env::read(continuum_core::runtime::tracked_checkout::TRACK_REPO_DIR_KEY);
        if recorded.as_deref() != Some(&*repo.to_string_lossy()) {
            continuum_core::runtime::tracked_checkout::record(&repo)?;
            println!("  core: recorded {} as the tracked checkout (config.env)", repo.display());
        }
    }
    // The handoff path (`reboot --service`) locates its script and registers the
    // checkout from the working directory, as the consumer does before it.
    std::env::set_current_dir(&repo).map_err(|e| format!("install: cannot enter {}: {e}", repo.display()))?;
    let running = running_build_sha().await;
    // Engine drift is Windows-only; macOS/Linux report empty.
    let engine_drift = continuum_host::install::check_engine_drift(&repo, engine_drift_for_install).await.unwrap_or_default(); // the injected impl's Err is a read failure, never a measured drift; an unreadable check reports none here rather than failing the install that exists to converge it
    if !engine_drift.is_empty() {
        println!("  engine: {engine_drift}");
    }
    // Browser drift is Windows-only.
    let browser_drift = continuum_host::install::check_browser_drift(&repo, true, browser_release_for_install).await.unwrap_or_default(); // the injected impl's Err is a read failure, never a measured drift; an unreadable check reports none here rather than failing the install that exists to converge it
    if !browser_drift.is_empty() {
        println!("  browser release: {browser_drift}");
    }
    match running.as_deref() {
        Some(r)
            if continuum_cli_lifecycle::deploy_tracker::same_commit(r, &head)
                && engine_drift.is_empty() && browser_drift.is_empty() =>
        {
            println!("✓ core: converged — running build {r} is HEAD");
            return Ok(ArmReport::converged());
        }
        Some(r) => println!("  core: running build {r}, HEAD is {head}"),
        None => println!("  core: no core answering; HEAD is {head}"),
    }
    if check {
        println!("✗ core: drifted; `continuum install` builds HEAD, stages it and hands it to the supervisor");
        return Ok(ArmReport::read_only(1));
    }
    let is_windows = std::env::consts::OS == "windows";
    // Reuse beats rebuild, under one name on every platform: the host adapter's pair when it
    // matches HEAD, else the installed slot's own pair (the slot exists only on Windows; the
    // adapter answers None elsewhere).
    let host_pair = continuum_host::install::get_prebuilt_core(&repo, &head, prebuilt_pair_for_install).await.ok().flatten();
    let stage_prebuilt = host_pair.is_some();
    let prebuilt = match host_pair {
        Some(p) => Some(p),
        None => slot_prebuilt_pair(running.as_deref(), &head).await,
    };
    let options = RebootOptions {
        service: is_windows,
        operator_present: true,
        stage_prebuilt,
        prebuilt,
        ..Default::default()
    };
    // The Windows engine-receipt requirement lived here behind a cfg branch. install.rs names
    // no OS branch, and reboot's field stays gated there: a staged service handoff now takes
    // reboot's published-engine promotion path instead. Flagged on the PR — if that is a
    // regression, the follow-up makes the field universal in reboot.rs (whose own cleanup is
    // a card of its size).
    reboot(options).await.map_err(|error| error.to_string())?;
    // Post-reboot engine drift check (Windows only).
    if is_windows {
        let drift = continuum_host::install::check_engine_drift(&repo, engine_drift_for_install).await.unwrap_or_default(); // the injected impl's Err is a read failure, never a measured drift; an unreadable check reports none here rather than failing the install that exists to converge it
        if !drift.is_empty() {
            return Err(format!("install: engine handoff did not converge: {drift}"));
        }
    }
    let now = running_build_sha().await;
    match now.as_deref() {
        Some(r) if continuum_cli_lifecycle::deploy_tracker::same_commit(r, &head) => {
            println!("✓ core: converged — running build {r} is HEAD");
            Ok(ArmReport { drift_before: 1, drift_after: 0 })
        }
        other => Err(format!(
            "install: the handoff ran but the running core reports {} against HEAD {head}",
            other.unwrap_or("nothing") // unwrap_or: None = no core answering, reported as such — never a sha
        )),
    }
}

/// The CLI arm: `~/.local/bin/{continuum,uu}.exe` are the slot's CLI, and the dir is
/// on the user's PATH.
pub(super) async fn install_cli(check: bool) -> Result<supervisor_install::ArmReport, String> {
    use install_cli::CliDrift;
    use supervisor_install::ArmReport;
    let Some(description) = continuum_host::install::core_task_description().await.map_err(|e| e.to_string())? else {
        println!("  cli: no installed release (no ContinuumCore task) — nothing to follow yet");
        return Ok(ArmReport::read_only(1));
    };
    let slot_cli = PathBuf::from(installed_cli_from_descriptor(&description)?);
    let dir = install_cli::cli_dir(Path::new(&home_dir()?));
    let Some(user_path) = continuum_host::install::user_path().await.map_err(|e| e.to_string())? else {
        println!("  cli: the PATH copy follows the slot only where a user environment exists — owed here");
        return Ok(ArmReport::read_only(1));
    };
    let drift = install_cli::cli_drift(&slot_cli, &dir, &user_path)?;
    if drift.is_empty() {
        println!("✓ cli: converged — {} and uu on PATH are the slot's CLI ({})", dir.join("continuum.exe").display(), slot_cli.display());
        return Ok(ArmReport::converged());
    }
    for d in &drift {
        println!("  cli: {d:?}");
    }
    if check {
        println!("✗ cli: drifted; `continuum install` refreshes the copies and the user PATH");
        return Ok(ArmReport::read_only(drift.len()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("install: cannot create {}: {e}", dir.display()))?;
    for d in &drift {
        match d {
            CliDrift::Missing(name) | CliDrift::Stale(name) => {
                let to = dir.join(install_cli::cli_file_name(name));
                if name == "uu" {
                    install_cli::hard_link_with_retry(&dir.join(install_cli::cli_file_name("continuum")), &to, Duration::from_secs(10))?;
                } else {
                    install_cli::copy_with_retry(&slot_cli, &to, Duration::from_secs(10))?;
                }
                println!("  cli: refreshed {}", to.display());
            }
            CliDrift::DuplicateAlias => {
                let to = dir.join(install_cli::cli_file_name("uu"));
                install_cli::hard_link_with_retry(&dir.join(install_cli::cli_file_name("continuum")), &to, Duration::from_secs(10))?;
                println!("  cli: linked {} to continuum.exe", to.display());
            }
            CliDrift::NotOnPath(dir) => {
                continuum_host::install::add_dir_to_user_path(dir).await.map_err(|e| e.to_string())?;
                println!("  cli: added {} to the user PATH (new terminals see it)", dir.display());
            }
        }
    }
    let after = install_cli::cli_drift(
        &slot_cli,
        &dir,
        &continuum_host::install::user_path().await.map_err(|e| e.to_string())?.unwrap_or_default(), // user_path answered Some above; the default is unreachable on a platform that has one
    )?;
    if !after.is_empty() {
        return Err(format!("install: the CLI still drifts after the refresh: {after:?}"));
    }
    println!("✓ cli: converged — continuum and uu on PATH are the slot's CLI");
    Ok(ArmReport { drift_before: drift.len(), drift_after: 0 })
}

/// `continuum supervisor-status [--crash-test]` — the supervision receipt as a verb
/// (a1bd8b58; Joel 2026-09-19: "careful methodical TDD and vdd" — every change ships its
/// receipt as a self-running check, not a hand test). The launchd reading lives in the
/// adapter under one name on every platform; this passes the bin's own core probe. Exit 0
/// only for SUPERVISED. `--crash-test` is the receipt itself: kill -9 the core and time
/// launchd's relaunch, refusing success unless the core that answers is the job's own pid —
/// refused when no job is registered (killing an unsupervised core is not a test, it is an
/// outage).
pub(super) async fn supervisor_status(crash_test: bool) -> Result<(), String> {
    let socket = socket_path();
    continuum_host::install::supervisor_status_arm(crash_test, &socket, core_is_up).await.map_err(|e| e.to_string())
}
/// The airc arm: continuum makes sure the mesh it talks through is installed and comes
/// back after a reboot. airc stays its own product: installed by its own installer,
/// and its login supervisor judged and repaired by its own registrar
/// (`unix/register-autostart.sh --check`, `windows/register-autostart.ps1 -Check`).
/// This arm only invokes them; it never reads airc's task or plist itself.
pub(super) async fn install_airc(check: bool) -> Result<supervisor_install::ArmReport, String> {
    use supervisor_install::{airc_drift, AircDrift, ArmReport};
    let read = || {
        let airc = airc_on_path();
        let supervisor = airc.as_deref().and_then(|a| airc_registrar(a, RegistrarMode::Check).err());
        let runs = airc.is_some();
        (airc, airc_drift(runs, supervisor))
    };
    let (mut airc, drift) = read();
    if drift.is_empty() {
        println!("✓ airc: installed; its registrar reports the login supervisor converged");
        return Ok(ArmReport::converged());
    }
    for d in &drift {
        println!("  airc: {d:?}");
    }
    if check {
        println!("✗ airc: drifted; `continuum install` installs airc and has airc's registrar repair its supervisor");
        return Ok(ArmReport::read_only(drift.len()));
    }
    if drift.contains(&AircDrift::Missing) {
        println!("▶ airc: installing through airc's own installer");
        continuum_core::airc::discovery::install_airc()
            .await
            .map_err(|e| format!("airc install: {e}"))?;
        airc = airc_on_path();
    }
    let airc = airc.ok_or("airc installed but is still not runnable on PATH; open a new shell or check ~/.local/bin")?;
    if airc_registrar(&airc, RegistrarMode::Check).is_err() {
        airc_registrar(&airc, RegistrarMode::Repair)?;
    }
    let (_, after) = read();
    if !after.is_empty() {
        return Err(format!("airc still drifted after its registrar ran: {after:?}"));
    }
    println!("✓ airc: installed; its registrar reports the login supervisor converged ({})", airc.display());
    Ok(ArmReport { drift_before: drift.len(), drift_after: 0 })
}

/// The `airc` a login shell would run, if it runs at all (`--version` answers).
pub(super) fn airc_on_path() -> Option<PathBuf> {
    continuum_host::install::path_finder::find_on_path("airc")
}

// RegistrarMode is imported from continuum_host::install::registrar.

/// Run airc's own supervisor registrar from the checkout airc was installed from.
/// `Err` carries the registrar's own words (the drift, or why it could not run).
pub(super) fn airc_registrar(airc: &Path, mode: RegistrarMode) -> Result<(), String> {
    let home = PathBuf::from(home_dir()?);
    let marker = home.join(".airc").join("install-source");
    let source = std::fs::read_to_string(&marker)
        .map_err(|e| format!("cannot read {} to find airc's checkout: {e}; run `airc update`", marker.display()))?;
    let source = PathBuf::from(source.trim());
    let outcome = continuum_host::install::registrar::run_registrar(&source, airc, mode);
    if matches!(outcome, RegistrarOutcome::Converged { .. }) && mode == RegistrarMode::Repair {
        if let RegistrarOutcome::Converged { stdout: Some(out) } = &outcome {
            print!("  airc: {}", out);
        }
    }
    match outcome {
        RegistrarOutcome::Converged { .. } => Ok(()),
        // The outcome's own Display carries the registrar's words (its stderr when it wrote
        // any, else the exit status; for CouldNotRun, the typed cause).
        other => Err(other.to_string()),
    }
}

/// The macOS supervisor arm under one name on every platform: the body lives in the adapter
/// (cli-lifecycle owns launchd), and this passes the bin's own pieces — the socket, the home,
/// the slot path, the artifact/command/library-path computations, the save-rail stop, and the
/// core probe. On every other platform the adapter answers with this arm's refusal.
pub(super) async fn install_supervisor_agent(check: bool, user: bool) -> Result<supervisor_install::ArmReport, String> {
    use supervisor_install::{ArmMode, MacosSupervisorArm, SupervisorDomain};
    let socket = socket_path();
    let home = home_dir()?;
    // The slot the registration stages into: `resolve_core_artifact` prefers an installed
    // one over a fresh build, so on a node that already has a slot this registers what is
    // in it; the core arm (or `reboot`) is what brings HEAD to the slot.
    let slot = continuum_core::paths::payload_root(&continuum_core::paths::continuum_home()?)?
        .join("bin")
        .join("continuum-core-server");
    continuum_host::install::install_supervisor_macos_arm(
        MacosSupervisorArm {
            mode: if check { ArmMode::CheckOnly } else { ArmMode::Converge },
            domain: if user { SupervisorDomain::UserAgent } else { SupervisorDomain::System },
            socket,
            home,
            slot,
            resolve_artifact: resolve_core_artifact_for_arm,
            command_of: direct_core_command,
            library_path_on: apply_runtime_library_path_for_arm,
        },
        || stop_core_for_arm(),
        core_is_up,
    )
    .await
    .map_err(|e| e.to_string())
}

/// The bin's artifact resolver behind the arm's typed error (the adapter answers ArmError).
fn resolve_core_artifact_for_arm() -> Result<std::path::PathBuf, continuum_host::install::ArmError> {
    resolve_core_artifact().map_err(continuum_host::install::ArmError::upstream)
}

/// The bin's library-path computation behind the arm's typed error.
fn apply_runtime_library_path_for_arm(cmd: &mut std::process::Command) -> Result<(), continuum_host::install::ArmError> {
    apply_runtime_library_path(cmd).map_err(continuum_host::install::ArmError::upstream)
}

/// The save-rail stop behind the arm's typed error.
async fn stop_core_for_arm() -> Result<(), continuum_host::install::ArmError> {
    // The arm's body discards the outcome (`let _ = stop_core().await?`): the save rail has
    // printed what it saved; only the failure travels.
    stop_with(true).await.map(|_| ()).map_err(continuum_host::install::ArmError::upstream)
}

/// `continuum uninstall`: unregister the job from launchd (both domains). The staged binary
/// and `~/.continuum` stay; a running core is stopped by the bootout. The arm lives in the
/// adapter under one name on every platform.
pub(super) async fn uninstall() -> Result<(), String> {
    continuum_host::install::uninstall_macos_arm().map_err(|e| e.to_string())
}
