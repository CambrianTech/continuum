//! The substrate's registered disk classes: one row per directory it fills, each with an
//! eviction decision (`disk_eviction`). A new class is a row here, beside its writer's migration
//! onto [`super::ClassWriter`].

use super::*;

/// The substrate's known cache classes, rooted under `home` (normally the
/// user's home directory). These are exactly the directories that produced
/// the 2026-07-13 creep, each of which needs an eviction owner (wire 2):
///
/// | class | grows by | owner (planned) |
/// |---|---|---|
/// | cargo-target | every cargo build/test | age-based sweeper |
/// | genome-models | model downloads/forges | model-store LRU |
/// | hf-hub | HF downloads | hub LRU |
/// | citizens | persona workspaces/stores | WorkspaceResolver CoW fix |
/// | forge | export intermediates | export trimmer |
///
/// Paths that the operator can RELOCATE are resolved through the same authority the rest of the
/// substrate uses, never re-derived from `home`. A tracked dir that points somewhere the artifacts
/// are not is worse than no tracking at all: the scanner reports a reassuring 0 bytes, the class
/// looks governed, and the real bytes accumulate unwatched and unowned by any eviction pool —
/// which is precisely the 2026-07-13 shape this registry exists to prevent, one level up.
///
/// MEASURED on BigMama 2026-08-05: `hf-hub` tracked `~/.cache/huggingface` (0 bytes) while the
/// cold-storage installer had pointed `HF_HOME` at `D:\continuum-cold\huggingface` holding
/// **2.48 TB** — Kimi-K3 at 1.45 TB, Kimi-K2.7 at 430 GB, GLM-5.2 at 375 GB. Entirely invisible to
/// the disk governor.
///
/// `home` is the user's home, where airc keeps its own state. `continuum` is the continuum home,
/// resolved once by `paths::continuum_home` (card 4dedb177), so `$CONTINUUM_HOME` and a test's
/// home hold for every continuum class instead of a hand-built `~/.continuum`.
pub fn standard_tracked_dirs(home: &std::path::Path, continuum: &std::path::Path) -> Vec<Arc<TrackedDir>> {
    // The HF cache is relocatable (HF_HOME / config.env, set by the cold-storage installer), so ask
    // the resolver instead of assuming the default. `huggingface_cache_root()` returns `<root>/hub`;
    // track the PARENT so the class covers the whole cache (blobs, snapshots, locks, refs), which is
    // what actually consumes the volume.
    // NOT `.unwrap_or_else(|| home.join(".cache/huggingface"))`. That fallback is a FABRICATION in
    // the sense swallow-audit.py means: it substitutes a plausible path for an unknown one, and the
    // scanner then reports a confident 0 bytes for a class whose real bytes are elsewhere. That is
    // the exact defect this function was changed to fix — 2.48 TB invisible because the tracked path
    // was not the real one — so silently re-introducing it as the failure branch would be the same
    // bug wearing a fallback's clothes.
    //
    // If the resolver cannot answer, the honest outcome is to say so and NOT claim the class is
    // tracked. A missing hf-hub row is visibly missing; a wrong one looks governed.
    let hf_root = match crate::paths::huggingface::huggingface_cache_root()
        .and_then(|hub| hub.parent().map(|p| p.to_path_buf()))
    {
        Some(root) => Some(root),
        None => {
            tracing::warn!(
                probe_class = "disk.tracked_dirs",
                "hf-hub cache root could not be resolved (no HF_HOME, no config.env entry, no home \
                 dir) — the hf-hub class is NOT being tracked this boot. Not defaulting to \
                 ~/.cache/huggingface: a tracked dir pointing at the wrong place reports a \
                 reassuring zero and is worse than an absent one."
            );
            None
        }
    };

    let mut dirs = vec![
        // Retain the historical root when configuration moves future writes.
        // Boot and later writers register configured roots in this same registry.
        cached(continuum, "cargo-target"),
        // THE CACHE I INVENTED IS A CACHE THE SUBSTRATE OWNS (Joel, 2026-09-08: "the
        // system is supposed to manage disk; you've been defying design principles so it
        // can't"). Worktree builds must not write into the shared target — a worktree
        // build once latched its CARGO_MANIFEST_DIR into it and broke the main checkout
        // (card d2cda466) — so every agent building in a worktree exports
        // CARGO_TARGET_DIR=cargo-target-wt. That directory reached 87 GB unseen, because
        // it was never registered: the 2026-07-13 law says a new directory the substrate
        // writes unbounded data into gets a TrackedDir row and an eviction decision, and
        // hand-sweeping it is exactly the compensation the law exists to end.
        cached(continuum, "cargo-target-wt"),
        // THE THIRD CARGO TREE, unregistered until now (2026-09-21, the M5 at 97%: this
        // directory held 9.8 GB that no reporter could see and no pool could evict). The
        // airc build gets its own target dir for the same reason worktree builds do —
        // sharing one target across differently-configured builds is what card d2cda466
        // was — and the row was simply never added when it appeared. Identical class to
        // its two siblings: derived artifacts, re-creatable by definition, so it takes
        // the SAME `CargoTargetPool` owner by being named in the registration loop
        // (`ipc/mod.rs`) rather than getting a second pool type.
        //
        // This is the 2026-07-13 law's own failure mode repeating: `cargo-target-wt`
        // reached 87 GB unseen because it had no row, the law was written, and then the
        // next cargo tree to appear went unregistered anyway. A row is not remembered by
        // a doc; it is remembered by the class-coverage test below refusing an unlisted
        // class, which is why this lands with its eviction entry in the same change.
        cached(continuum, "cargo-target-airc"),
        // The eye's browser profiles. Playwright defaults them into the OS temp dir,
        // where nothing of ours can see or evict them: 337 leaked profiles from 31
        // orphaned browsers accumulated there over a week (card de9b8876). A directory
        // under our own cache root is one the monitor can weigh and the reaper can clear.
        cached(continuum, "eye-profiles"),
        // CI-built cores the deploy consumer downloads instead of compiling (card 50ca737e):
        // Legacy placement remains observable after configured storage redirects future writes.
        TrackedDir::derived("core-artifacts", continuum.join("cache/artifacts")),
        // The served-weights store. UNTRACKED until 2026-09-06 — the largest class on the
        // volume (360 GB on the M5 that day: Flash-Next 123, Kimi-Linear 95, DeepSeek-V4-Flash
        // 91, Qwen3.8-27B 20, Ornith 20) and invisible to both halves of the governed-disk
        // contract while the disk went from 46 GB free to ZERO under a test build. 186 GB of
        // it was weights on NO serving path (two concluded experiments), which is exactly the
        // sub-class an owner evicts: not in the catalog, not the active or pinned model.
        TrackedDir::derived("models", continuum.join("models")),
        TrackedDir::new("genome-models", continuum.join("genome/models")),
        kept(continuum, "citizens"),
        // Development worktrees, one checkout per branch an agent works on: 40 GB untracked on the M5
        // (2026-11-22). Measured, and evicted by nothing until a lifecycle owner records custody (card 8f4d85b9).
        kept(continuum, "worktrees"),
        // Per-persona durable mind state: longterm.db + working-set.json, one dir per uuid.
        // UNTRACKED until 2026-08-20, which made it invisible to BOTH halves of the governed-
        // disk contract — no size report, and the eviction guard could not flag a missing
        // decision because that guard iterates THIS list. Exactly the silent-class shape the
        // 2026-07-13 incident was about, found at 295 dirs / 18 MB with 286 of them under
        // 100 KB — spawn ghosts (#437), not minds.
        kept(continuum, "personas"),
        kept(continuum, "forge"),
        // Benchmark working set: per-instance repo clones + per-instance venvs. Grows LINEARLY
        // with instances graded — a full SWE-bench Lite sweep is 300 repos, and one sympy
        // checkout is ~240 MB. Entirely re-creatable (git + uv), which is what makes it a
        // cache class rather than data.
        kept(continuum, "benchmarks"),
        // The retired benchmark harness's state, moved here once at boot (card c4f4b8cd
        // step 2; `harness_archive`). Written once, never grown.
        TrackedDir::new("benchmark-harness-archive", continuum.join("archive/benchmark-harness")),
        // Managed clones of repos a citizen claimed a card for when this node had no
        // checkout (`card_staging::ensure_managed_clone`). One full clone per repo, and
        // every per-card worktree for that repo is cut from it.
        TrackedDir::derived("repos", continuum.join("repos")),
        // THE LARGEST THING ON THE 5090'S SYSTEM VOLUME WAS INVISIBLE (2026-09-18, the
        // day it hit 0 bytes free): the Kimi K3 expert-bank container, 760 GB, plus
        // 25 GB of MoE probe runs — both written under the home by the K3 pager work
        // and registered nowhere, so the daemon weighed 200 GB of caches on a 1.9 TB
        // volume that was 1.8 TB used and could not say where the rest went. Same law
        // as every row above: a directory the substrate writes unbounded data into gets
        // a row and an eviction decision (deferred, named, in `disk_eviction.rs`).
        TrackedDir::derived("k3-container", continuum.join("kimi-k3-container")),
        // The cognition capture glass box: per-persona prompt captures and workspace traces
        // (and the replay fixtures beside them). UNTRACKED until card 75dd8bfe, the day the
        // 5090's C: reached 98% with a 3.0 GB workspace trace in it; IntelMac held 1.3 GB
        // across 76 trace files. Its writers now bound each persona's files; the total still
        // scales with persona count, which is why the class needs this row and an owner.
        kept(continuum, "fixtures"),
        // Every decider's decision log (continuum-capture decision_frames): issue and outcome frames in sealed windows,
        // what a decider is judged by and the offline race replays. Its own class (Joel, 2026-11-29: it takes care of its
        // own disk like any resource): under prompt-captures it was evicted with them under pressure, the receipts with it.
        kept(continuum, "decisions"),
        // Outside agents' calls through the gateway (continuum-capture `capture::external_class`): one directory of
        // frames per driver session. Its own class since 2026-12-24, when a driver's calls were found filed in
        // `fixtures/prompt-captures` beside residents', one flag from a training dataset.
        kept(continuum, "external-captures"),
        kept(continuum, "moe-probe"),
        // The substrate's OWN rotation-generation dirs. Registered
        // 2026-08-06 — they had been the two directories continuum
        // writes to most continuously and the only ones the disk
        // monitor could not see, because the writer
        // (`routing::capped_appender`) bounded itself with a private
        // constant and nobody treated that as a governed class. A
        // writer that caps itself is not governance: the broker can't
        // claw bytes back under real disk pressure, and a
        // still-unbounded writer (the probe sink booted through
        // `tracing_init` was exactly that until today) accumulates
        // invisibly. Owner: `RotationLogPool` — see
        // `super::rotation_log_pool`.
        // airc's transcript-projection snapshots for the OPERATOR scope (each persona's ride
        // inside her airc home under `citizens`): the work board's (shipped untracked, card
        // 1291173d) and the wall's (airc#1390, 2026-09-06). One JSON per room; the wall one
        // holds every post on the room, the board one the folded projection. Registered on
        // the pin bump that adopted the wall cache, on the reviewer's point that a cache
        // growing with room depth on 200k–470k-event rooms is exactly the class the
        // 2026-07-13 rule exists to catch before it is the incident.
        TrackedDir::derived("airc-board-cache", home.join(".airc/work-board-cache")),
        TrackedDir::derived("airc-wall-cache", home.join(".airc/wall-cache")),
        // airc's own durable state on the machine-account scope, unweighed until card
        // 0af5d5ec. Measured IntelMac 2026-10-15T22:28Z: worktrees 103 GB (one per claimed
        // card, never drained), events.sqlite 678 MiB, the daemon log 523 MiB (written into
        // whichever scope spawned the daemon, here the project's `.airc`). airc owns every
        // byte (its worktrees drain through `airc work cleanup`); continuum weighs them.
        TrackedDir::new("airc-worktrees", home.join(".airc/worktrees")),
        // File roots with the companions they own: the store's WAL and shared-memory
        // index, the log's one rotated predecessor (airc 551fe5ae).
        TrackedDir::with_companions("airc-store", home.join(".airc/events.sqlite"), &["-wal", "-shm"]),
        TrackedDir::with_companions("airc-daemon-log", home.join(".airc/airc-daemon.log"), &[".1"]),
        // The node's bare repo mirrors that residents' card clones borrow objects from
        // (card d166e4f2). One per repo; it grows with the repo's history and is never
        // pruned (preciousObjects), so its size is the class to watch.
        TrackedDir::derived("airc-mirrors", home.join(".airc/mirrors")),
        TrackedDir::derived("logs", continuum.join("logs")),
        // Every module's log (`modules::logger`): 8.0 GB on the M5 (2026-12-17) in no class, two files dead since
        // November, while the pool meant for it watched `jtag/logs/probes`, a directory nothing writes.
        TrackedDir::derived("module-logs", continuum.join("jtag/logs")),
        // What agents keep by hand to prove a finding: 46 GB on the M5 (2026-12-17) in no class.
        kept(continuum, "evidence"),
        // Run ledgers (`<continuum>/progress/<kind>/<run>.json`): a detached job's live progress
        // row and its terminal result, read by `*/status` across processes. Written through the
        // class (genome::teach::progress::write_teach_ledger for teach runs).
        kept(continuum, "progress"),
        TrackedDir::derived("probes", continuum.join("probes")),
        // Every tool result, saved whole under its content address, one directory per persona
        // (`cognition::result_store`), written through this class; and each persona's
        // archive of acts that left RAM (`<persona>/archive/`, `cognition::working_memory::archive`).
        TrackedDir::derived("tool-output", continuum.join("tool-output")),
        // #312 ephemeral exam worlds: one CoW clone of the checkout per eval run
        // (~31 GB logical each). RAII drop removes them on every in-process return
        // path, and the provision-time orphan sweep (`cognition/eval.rs::
        // sweep_orphan_eval_roots`) owns the crash path a SIGTERM'd reboot leaves
        // behind — registered 2026-08-23 after exactly that: a mid-run reboot
        // orphaned a full clone that no reporter could see, the silent-class shape
        // the 2026-07-13 incident was about.
        TrackedDir::derived("eval-roots", std::env::temp_dir().join("continuum-eval")),
        // KV disk pages (restore economy): one file per activity, overwritten on
        // each save, under one subdir per MODEL (any window restores from it).
        // Bounded by residents × rooms per model, and by the save-side store
        // budget (`inference::slots::trim_page_store_after_save`, oldest pages
        // first, never one younger than a day). A page at 20-40k tokens of q8_0
        // KV is hundreds of MB, so the class is small in COUNT but real in
        // bytes — exactly what must never be an untracked writer.
        cached(continuum, "kv-pages"),
        // A mind's preserved blocks (CONTINUUM-ENGINE 4.16, restore is the norm): the persona
        // engine's stop writes each mind's raw rows and token history, one generation per mind,
        // replaced at every stop. Bounded by residents x their window; a file is her only copy.
        // Kept, never a cache: a mind's file is her only copy across a restart (its eviction is the manifest's, in
        // eviction_decisions). Registered at `cache/persona-blocks` until 2026-12-05 while the engine wrote here, so the
        // reporter weighed an empty directory and 11 GB of minds went unweighed.
        kept(continuum, "persona-blocks"),
        // A mind's own record of her turns in tokens (`continuum_lived`): one sealed file per chain of turns, what a lesson
        // from her own work is read from. Kept: a file a lesson names is its only copy (`eviction_decisions`).
        kept(continuum, "lived"),
        // In-place learning's files: each bucket's shadow in flight and her learned generations
        // (`<stem>-<id>.gguf.checkpoint`, the newest named by her LearnCheckpoint row). Kept, never a
        // cache: a generation is the only copy of what she learned. Registered at `cache/engine-train`
        // until 2026-12-08, so the reporter tagged it CACHEDIR and backups skipped it (the M5, Fable);
        // boot moves the old directory here once (`relocate_class`).
        kept(continuum, "engine-train"),
        // Saved state (`continuum_saved_state`): each kind's envelope files, one per key, bounded
        // by the keys its Retention names. `state/` holds the node's measured serving state
        // (decode knee, prefill rate, serving rates, lane footprint) beside the other node state
        // written there; training demand is one file per persona, the training rate one file.
        // Written for months without a row (docs/architecture/SAVED-STATE.md, inventory 1a/1c).
        kept(continuum, "state"),
        TrackedDir::new("training-demand", continuum.join("genome/training-demand")),
        // Camera frames as the bridge names them (card c59ab199): each camera binding's block and luma ring is a
        // mapped file in its bridge's own directory, and its name is removed when the core answers that it mapped
        // it. So the class holds names in flight and what a bridge that died left; weighed here so that
        // remainder is never an unseen writer. Derived: a frame is never a copy worth a backup.
        TrackedDir::derived("frame-blocks", continuum_base::home::frames_under(continuum)),
        // The deploy consumer's own checkout: a detached worktree the substrate creates
        // via `git worktree add --detach`, so the main tracked tree is never moved by deploys.
        // Every deploy builds from this worktree; the main checkout stays clean for agents.
        cached(continuum, "deploy-checkout"),
        TrackedDir::with_companions("training-rate", continuum.join("genome/training-rate.json"), &[]),
    ];
    // Present only when its real location is KNOWN (see the warn above). Kept
    // CONDITIONAL rather than defaulted: fabricating a path here is how a class
    // gets "tracked" at a location nothing writes to, which reads as an empty
    // cache forever.
    // Preserve the historical cache; relocation changes future writes only.
    match crate::paths::artifacts::root_under(continuum) {
        Ok(root) if root != continuum.join("cache/artifacts") => {
            dirs.push(TrackedDir::derived("core-artifacts-configured", root));
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(probe_class = "disk.tracked_dirs", %error, "configured artifact root unavailable"),
    }
    // Artifacts written before the home moved stay where they were written: tracked, once, while
    // they exist, so relocating `$CONTINUUM_HOME` never hides bytes already on disk (card 4dedb177).
    let legacy = crate::paths::artifacts::legacy_root(home);
    if legacy.is_dir() && dirs.iter().all(|tracked| tracked.path() != legacy.as_path()) {
        dirs.push(TrackedDir::derived("core-artifacts-legacy", legacy));
    }
    if let Some(root) = hf_root {
        dirs.push(TrackedDir::derived("hf-hub", root));
    }
    dirs
}

/// A durable class's default root: its name under the continuum home. A row spells a path only
/// where it differs (a relocatable cache, airc's own home, the system temp dir).
fn kept(continuum: &std::path::Path, name: &'static str) -> Arc<TrackedDir> {
    TrackedDir::new(name, continuum.join(name))
}

/// A rebuildable class's default root: its name under `cache/`, where everything the substrate
/// can regenerate lives together; derived, so kept out of backups and indexers.
fn cached(continuum: &std::path::Path, name: &'static str) -> Arc<TrackedDir> {
    TrackedDir::derived(name, continuum.join("cache").join(name))
}

/// Why a root-level stray scan could not see the root. Each variant names the home it failed at and
/// carries the TYPED io cause (the stringly_errors ratchet: a failure the caller can match, never text
/// read back as words); the reporter's row turns whichever variant it got into its detail line.
#[derive(Debug)]
pub enum RootStrayScanError {
    /// `read_dir` on the home failed with something other than absence — absence is an empty, not this.
    ReadRoot { home: std::path::PathBuf, source: std::io::Error },
    /// The directory yielded an unreadable entry mid-scan: name nothing, claim nothing.
    ScanEntries { home: std::path::PathBuf, source: std::io::Error },
    /// An entry's own type could not be stat'd to tell a stray FILE from its lookalike.
    StatEntry { home: std::path::PathBuf, source: std::io::Error },
}

impl std::fmt::Display for RootStrayScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReadRoot { home, source } => write!(f, "cannot read {}: {source}", home.display()),
            Self::ScanEntries { home, source } => write!(f, "cannot scan within {}: {source}", home.display()),
            Self::StatEntry { home, source } => write!(f, "cannot stat an entry within {}: {source}", home.display()),
        }
    }
}

impl std::error::Error for RootStrayScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReadRoot { source, .. } | Self::ScanEntries { source, .. } | Self::StatEntry { source, .. } =>
                Some(source),
        }
    }
}

/// Loose top-level files at the CONTINUUM home root that match an observed stray shape and belong to no
/// tracked class. The 2026-11-14 inventory (card 12ad2a0a) measured twelve `config.env.bak-*`
/// and ten `last*.jsonl` at the M5's home root: hand-made backups of the continuum config
/// (`~/.continuum/config.env`) and stale captures, written by no code in this repo (git grep on canary
/// finds no writer), invisible to every TrackedDir row because those track directories UNDER a home.
/// The scan is pure over `home`, so its verdict comes from what it is given and never from whichever
/// host runs it — the unit test that read the real home was red on every used node and green on CI
/// whatever the code said (Fable on 5210d414). Extending the rule is one pattern in [`is_stray_shape`]
/// plus its fixture in disk_eviction's tests.
///
/// A missing root is a real empty (a fresh runner has no `~/.continuum` yet); ANY OTHER read error is
/// returned, never read as "no strays" — a scan that could not see the root says so instead of reporting
/// a reassuring zero (review of 36a700fe). Only regular files are named: a directory or symlink wearing
/// the shape holds no loose bytes and belongs to whatever owns that name.
pub fn root_level_stray_files(home: &std::path::Path) -> Result<Vec<String>, RootStrayScanError> {
    let entries = match std::fs::read_dir(home) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(RootStrayScanError::ReadRoot { home: home.to_path_buf(), source: error }),
    };
    let mut found = Vec::new();
    for entry in entries {
        // An unreadable entry says the same as an unreadable root: name nothing, claim nothing.
        let entry =
            entry.map_err(|source| RootStrayScanError::ScanEntries { home: home.to_path_buf(), source })?;
        let file_type = entry.file_type().map_err(|source| RootStrayScanError::StatEntry {
            home: home.to_path_buf(),
            source,
        })?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_stray_shape(&name) {
            found.push(name);
        }
    }
    // read_dir yields filesystem-native order; sorted so a reporter row and a test see one order.
    found.sort();
    Ok(found)
}

/// The two measured stray shapes, nothing more: `config.env.bak-*` (hand-made backups of the continuum
/// config) and `last*.jsonl` (stale captures). The open `last*` prefix is deliberate even though no
/// writer in this repo produces it: the scan runs at the CONTINUUM HOME ROOT, where every class lives in
/// a named subdirectory — a loose top-level file belongs to NO class by construction, so naming anything
/// capture-shaped there cannot charge bytes to a writer that owns them. If a legitimate root-level writer
/// ever appears with such a name, this row over-names it visibly (a report, never a deletion) and the
/// pattern narrows here — versus today, where these bytes are named by nobody at all.
fn is_stray_shape(name: &str) -> bool {
    name.starts_with("config.env.bak-") || (name.starts_with("last") && name.ends_with(".jsonl"))
}

/// The runtime half of card 12ad2a0a's stray rule (review of 36a700fe: a scan with no caller outside its
/// tests is not kept): one [`DiskReporter`] row, registered beside `standard_tracked_dirs` in the core's
/// boot reporter list, weighs every loose top-level file at the continuum home root matching an observed
/// stray shape — so these bytes are NAMED on every monitor poll instead of accumulating unseen. The row
/// removes nothing: removal stays an operator's decision, recorded as a deferred entry in disk_eviction's
/// decided list, because a hand-made backup may hold config edited by hand. Cost is one `read_dir` of a
/// root holding tens of entries per 30 s poll — far inside the reporter budget — and no scanner walk:
/// a stray is a file AT the root, not a tree under it.
pub struct RootStrayFilesReporter {
    home: std::path::PathBuf,
}

impl RootStrayFilesReporter {
    pub fn new(home: &std::path::Path) -> Arc<Self> {
        Arc::new(Self { home: home.to_path_buf() })
    }
}

/// The class name the row reports under and disk_eviction's decided list carries.
const ROOT_STRAY_CLASS: &str = "root-strays";

impl DiskReporter for RootStrayFilesReporter {
    fn name(&self) -> &'static str {
        ROOT_STRAY_CLASS
    }

    fn report(&self) -> DiskPathReport {
        match root_level_stray_files(&self.home) {
            // A scan that could not see the root says so; bytes 0 here is labeled, never a clean bill.
            Err(error) => DiskPathReport {
                name: ROOT_STRAY_CLASS.to_string(),
                path: self.home.clone(),
                bytes: 0,
                detail: format!("stray scan failed — strays NOT ruled out: {error}"),
            },
            Ok(names) => {
                let mut bytes = 0u64;
                let mut named = Vec::new();
                for name in &names {
                    // Weighed from what is on disk now; a stray that vanished between scan and weigh is
                    // simply gone, which the row does not pretend otherwise about.
                    if let Ok(meta) = std::fs::symlink_metadata(self.home.join(name)) {
                        bytes = bytes.saturating_add(meta.len());
                        named.push(format!("{name} ({} B)", meta.len()));
                    }
                }
                DiskPathReport {
                    name: ROOT_STRAY_CLASS.to_string(),
                    path: self.home.clone(),
                    bytes,
                    detail: if names.is_empty() {
                        "no loose top-level stray files at the home root".to_string()
                    } else {
                        format!("loose top-level strays no class owns: {}", named.join("; "))
                    },
                }
            }
        }
    }
}

/// Where build trees no writer announced are found: continuum's cache, and airc's own (an airc
/// worktree's `CARGO_TARGET_DIR`: 38 GB in one tree no pool held on the M5, 2026-12-16).
pub fn build_tree_roots() -> Result<Vec<std::path::PathBuf>, String> {
    let continuum = crate::paths::continuum_home()?;
    let home = crate::paths::home_dir().ok_or_else(|| "no user home to find airc's cache under".to_string())?;
    Ok(vec![continuum.join("cache"), home.join(".airc").join("cache")])
}
