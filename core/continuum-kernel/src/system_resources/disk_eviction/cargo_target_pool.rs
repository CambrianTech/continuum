use super::*;

impl ResourcePool for CargoTargetPool {
    fn root(&self) -> Option<std::path::PathBuf> {
        Some(self.tracked.path().to_path_buf())
    }

    fn tier_name(&self) -> &str {
        &self.tier
    }

    fn capacity_bytes(&self) -> u64 {
        self.budget_for_volume((self.volume_sample)(self.tracked.path()).as_ref())
    }

    fn usage_bytes(&self) -> u64 {
        self.tracked.bytes()
    }

    /// Build output: cargo makes it again.
    fn recovery(&self) -> continuum_machine::paging::pool::Recovery {
        continuum_machine::paging::pool::Recovery::Remade
    }

    /// A CACHE ON A CRITICAL VOLUME IS A CRITICAL POOL. The broker relieves a pool
    /// only when ITS pressure crosses `act_above`; this pool's own pressure is
    /// usage over a budget derived from the volume's TOTAL, so it cannot see a
    /// volume filled by other classes. Measured 2026-09-18 on the 5090 the moment
    /// the disk daemon could see at all: volume `critical` (95 %+, 92 GB of
    /// 1.9 TB free), cargo-target 0.34 of budget, cargo-target-wt 0.65 — both
    /// below the act line, nothing evicted, the disk-root signal pool alerting
    /// "hot and stuck" every tick. A derived artifact cache is exactly what a
    /// critical volume should shed first, so the volume's pressure is this pool's
    /// floor: over budget OR on a hot volume, either one brings the broker.
    fn pressure(&self) -> f64 {
        self.pressure_for_volume((self.volume_sample)(self.tracked.path()).as_ref())
    }

    /// ONE FULL PASS PER MEASUREMENT (card b958bed4). A pass that declines, or runs its whole
    /// ladder without meeting its want, has done all it can with this observation of the root, and
    /// asking again before the scanner observes the root again repeats it unchanged: on the IntelMac
    /// (2026-11-04, a hot volume, 1.5 GiB of cargo caches) every 5 s broker tick ran two full
    /// process-table reads and freed nothing, ~1.5 cores of the core. A pass that stops because it
    /// met its want leaves the pool open: `record_freed` already made the size current. An image it
    /// found running under a profile is watched by identity: its exit reopens a settled pool at
    /// once, with the measurement unchanged.
    fn evict_at_least(&self, want_bytes: u64) -> u64 {
        let observation = self.tracked.observation();
        if self.settled.at(observation) && !self.a_watched_image_exited() {
            return self.declined(DeclinedEviction::AwaitingMeasurement);
        }
        let pass = self.evict_pass(want_bytes);
        if pass.settles {
            self.settled.settle(observation);
        }
        pass.freed
    }

    fn snapshot(&self) -> Vec<ResourcePoolEntry> {
        Vec::new()
    }
}

/// What one eviction pass did: the bytes it freed, and whether it settles the pool at this
/// observation. Only an outcome that depends on the measured tree settles (a missing root, an
/// unsafe path, a ladder run to the bottom with nothing reclaimable left). A decline whose cause
/// ends on its own (a turn, a build lock, a pinned artifact, a running image or compiler) never
/// latches to the observation: it is re-asked next pass, and a running process is re-asked by its
/// exact identity, not by a new read of the whole table (Codex on card b958bed4).
pub(super) struct PassEnd {
    pub(super) freed: u64,
    pub(super) settles: bool,
}

impl PassEnd {
    fn settled(freed: u64) -> Self {
        Self { freed, settles: true }
    }

    fn open(freed: u64) -> Self {
        Self { freed, settles: false }
    }
}

impl CargoTargetPool {
    /// Record a node that is not quiescent. A running compiler is remembered by its identity, so
    /// the next pass waits on that process ending, not on another read of the table.
    fn not_quiescent(&self, refusal: crate::system_resources::citizen_workspace_pool::NotQuiescent) -> u64 {
        use crate::system_resources::citizen_workspace_pool::NotQuiescent;
        let reason = DeclinedEviction::CitizenBusy(refusal.to_string());
        if let NotQuiescent::CompilerRunning(compiler) = refusal {
            *self.compiler_standing.lock() = Some((compiler, reason.clone()));
        }
        self.declined(reason)
    }

    /// The node-wide gate for a citizen's tree. A compiler this pool already found keeps it shut,
    /// asked by its identity without the gate's table read; once it exits the gate is asked again.
    fn citizen_quiet(
        &self,
        home: &Path,
        table: &mut crate::system_resources::process_tree::PassTable,
    ) -> Result<(), u64> {
        let compiler = self.compiler_standing.lock().clone();
        if let Some((process, reason)) = compiler {
            if (self.process_alive)(process.identity) {
                return Err(self.declined(reason));
            }
            *self.compiler_standing.lock() = None;
        }
        (self.citizen_quiescence)(home, table).map_err(|refusal| self.not_quiescent(refusal))
    }

    /// Whether an image this pool watches has exited: a one-process read each, never the table.
    /// A settled pool reopens on it, since the exit freed its profile with the tree unchanged.
    fn a_watched_image_exited(&self) -> bool {
        self.profile_images.lock().iter().any(|(_, process, _)| !(self.process_alive)(process.identity))
    }

    /// A process this pool found executing an image under `rung` (a profile), still running: that
    /// profile alone stands down, on a one-process read; every other rung still cuts (Fable and
    /// Codex on #5765: a long-lived release image must not block a regrown debug tree).
    fn image_running_under(&self, rung: &Path) -> Option<DeclinedEviction> {
        let mut images = self.profile_images.lock();
        let at = images.iter().position(|(pinned, _, _)| pinned == rung)?;
        if (self.process_alive)(images[at].1.identity) {
            return Some(images[at].2.clone());
        }
        images.remove(at);
        None
    }

    /// A root holding cargo trees it did not write itself holds one tree per worktree
    /// (`cargo-target-wt/<card>`, each built through its own `CARGO_TARGET_DIR`): each is cut
    /// under its own locks, the longest unbuilt first. On the IntelMac (2026-11-24) the pass
    /// laddered `cargo-target-wt/debug`, which no build writes, and freed 0 of 74 GB wanted on
    /// every relief pass while 60 GB of per-card trees sat below it.
    fn evict_pass(&self, want_bytes: u64) -> PassEnd {
        let mut table = crate::system_resources::process_tree::PassTable::new(self.process_table);
        let root = self.tracked.path().to_path_buf();
        if !root.exists() {
            return PassEnd::settled(self.declined(DeclinedEviction::NoSuchDirectory));
        }
        let trees = if is_cargo_target(&root) { Vec::new() } else { Self::trees_longest_unbuilt_first(&root) };
        if trees.is_empty() {
            return self.evict_tree(&root, want_bytes, &mut table);
        }
        let (mut freed, mut settles) = (0u64, true);
        for tree in trees {
            if freed >= want_bytes.max(1) {
                return PassEnd::open(freed);
            }
            let pass = self.evict_tree(&tree, want_bytes - freed, &mut table);
            freed = freed.saturating_add(pass.freed);
            settles &= pass.settles;
        }
        PassEnd { freed, settles: settles && freed < want_bytes.max(1) }
    }

    /// The cargo trees directly under a root that holds them, the one built longest ago first:
    /// a tree's last build touches its profile directories, so their newest mtime is its age.
    pub(super) fn trees_longest_unbuilt_first(root: &Path) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let built = |tree: &Path| {
            let profiles = profiles::found(tree).unwrap_or_default(); // unwrap_or_default: an unreadable tree is dated by its own mtime alone; its pass then names the fault
            std::iter::once(tree.to_path_buf())
                .chain(profiles.into_iter().map(|profile| profile.dir))
                .filter_map(|dir| std::fs::symlink_metadata(dir).and_then(|meta| meta.modified()).ok())
                .max()
        };
        let mut trees: Vec<(Option<std::time::SystemTime>, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .filter(|tree| is_cargo_target_under(root, tree))
            .map(|tree| (built(&tree), tree))
            .collect();
        trees.sort();
        trees.into_iter().map(|(_, tree)| tree).collect()
    }

    /// One cargo tree's ladder, under that tree's own locks.
    fn evict_tree(&self, root: &Path, want_bytes: u64, table: &mut crate::system_resources::process_tree::PassTable) -> PassEnd {
        let root = root.to_path_buf();
        // The cheap declines first: an unsafe path or a held lock never pays for the node's
        // quiescence (a table read).
        let citizen_custody = self.tracked.eviction_custody();
        let _hands = if let Some(peer) = *citizen_custody {
            let Some(hands) = PersonaHandsLease::try_take(peer) else {
                return PassEnd::open(self.declined(DeclinedEviction::CitizenBusy("hands are in use".into())));
            };
            let home = match crate::paths::continuum_home() {
                Ok(home) => home,
                Err(error) => return PassEnd::open(self.declined(DeclinedEviction::CitizenBusy(error.to_string()))),
            };
            Some((hands, home))
        } else { None };
        let profiles = match profiles::found(&root) {
            Ok(profiles) => profiles,
            Err(error) => return PassEnd::settled(self.declined(DeclinedEviction::UnsafePath(error.to_string()))),
        };
        // Validate lock locations before opening them: a profile or lock symlink
        // must not redirect custody to an unrelated file outside this cache.
        let custody_paths = [root.clone(), root.join(".cargo-lock")].into_iter().chain(profiles.iter().flat_map(|profile| [profile.dir.clone(), profile.lock()]));
        for path in custody_paths {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => if let Err(error) = Self::owned_metadata(&path, &root) {
                    return PassEnd::settled(self.declined(DeclinedEviction::UnsafePath(error)));
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return PassEnd::settled(self.declined(DeclinedEviction::UnsafePath(error.to_string()))),
            }
        }
        // The registry's exclusive side first (card ab539e70): no command or workspace of this core holds the
        // tree, and none is admitted until this pass returns. Cargo's lock files below guard every other writer.
        let physical = match std::fs::canonicalize(&root) {
            Ok(physical) => physical,
            Err(error) => return PassEnd::settled(self.declined(DeclinedEviction::UnsafePath(error.to_string()))),
        };
        let _evicting = match crate::system_resources::disk_reporters::evict_cargo_tree(&physical) {
            Ok(evicting) => evicting,
            Err(held) => return PassEnd::open(self.declined(DeclinedEviction::WriterHolds { commands: held.commands, workspaces: held.workspaces })),
        };
        // Safety invariant 1: hold cargo's lock files exclusively for the
        // whole eviction, or do nothing. Guards held in scope until return.
        let _root_lock = match try_exclusive_flock_detailed(&root.join(".cargo-lock")) {
            LockAttempt::Acquired(lock) => lock,
            LockAttempt::HeldByAnother => {
                return PassEnd::open(self.declined(DeclinedEviction::BuildHoldsRootLock))
            }
            LockAttempt::Unavailable(why) => {
                return PassEnd::open(self.declined(DeclinedEviction::LockUnavailable(why)))
            }
        };
        // Every profile's own lock, held for the whole pass: a build in any of them owns the tree.
        let mut profile_locks = Vec::new();
        for profile in &profiles {
            match try_exclusive_flock_detailed(&profile.lock()) {
                LockAttempt::Acquired(lock) => profile_locks.push(lock),
                LockAttempt::HeldByAnother => {
                    let held = DeclinedEviction::BuildHoldsProfileLock { profile: profile.dir.clone() };
                    return PassEnd::open(self.declined(held));
                }
                LockAttempt::Unavailable(why) => return PassEnd::open(self.declined(DeclinedEviction::LockUnavailable(why))),
            }
        }

        if let Some((_, home)) = &_hands {
            if let Err(declined) = self.citizen_quiet(home, table) {
                return PassEnd::open(declined);
            }
        }
        let mut freed = 0u64;
        let mut met = false;
        // A decline in the ladder whose cause ends on its own: the pass does not settle.
        let mut transient = false;
        let debug = root.join("debug");
        let release = root.join("release");
        for rung in profiles::ladder(&root, &profiles) {
            if let Some((_, home)) = &_hands {
                if self.citizen_quiet(home, table).is_err() {
                    transient = true;
                    break;
                }
            }
            if freed >= want_bytes.max(1) {
                met = true;
                break;
            }
            if !rung.exists() {
                continue;
            }
            // An in-memory pin, asked before the tree walk and the process table.
            if self.active_artifacts.protects(&rung) {
                self.declined(DeclinedEviction::ActiveArtifact { path: rung });
                transient = true;
                continue;
            }
            if let Err(error) = Self::validate_tree(&rung, &root) {
                self.declined(DeclinedEviction::UnsafePath(error));
                continue;
            }
            // Cargo releases its locks before running the produced image. Protect
            // the whole profile, including native build outputs/dependencies, while
            // any image from it executes; the same rule applies to both profiles.
            // An image already found here is asked by its identity; else both profiles ask
            // the pass's one table.
            if rung == debug || rung == release {
                // Watched by identity, so not transient: the gate reopens the pool when it exits.
                if let Some(reason) = self.image_running_under(&rung) {
                    self.declined(reason);
                    continue;
                }
                if let Some((process, exe)) = table.get().executing_under(&rung) {
                    let (process, exe) = (process.clone(), exe.display().to_string());
                    let reason = DeclinedEviction::ProfileInUse { pid: process.identity.pid, exe };
                    self.profile_images.lock().push((rung.clone(), process, reason.clone()));
                    self.declined(reason);
                    continue;
                }
            }
            freed = freed.saturating_add(Self::free_rung(&rung, &root));
            if rung == release && freed < want_bytes.max(1) {
                let bytes = dir_size_bytes(&release);
                if bytes > 0 { self.declined(DeclinedEviction::ReleaseInputsRetained { bytes }); }
            }
        }
        if freed > 0 {
            self.tracked.record_freed(freed);
            continuum_base::probe!(class = "disk.cargo.freed", tier = %self.tier, tree = %root.display(), freed, "a cargo tree gave back build output; the next build makes it again");
            self.note_eviction();
        }
        PassEnd { freed, settles: !met && !transient }
    }
}

/// Governed reserve on the serving-tier volume: the slice of the drive the
/// serving tier must never claim, so the OS + working set never starve
/// behind model artifacts. DERIVED from the volume (#287-style), never a
/// user-tuned knob: 10% of the volume, floored at 32 GiB (a small SSD
/// still keeps a real working margin; a 4 TB NVMe reserves 400 GB — the
/// tier is generous exactly where the drive is).
pub fn serving_tier_reserve_bytes(volume_total_bytes: u64) -> u64 {
    (volume_total_bytes / 10).max(32 * 1024 * 1024 * 1024)
}

/// The serving tier's byte budget on its volume: total − governed reserve.
/// Saturating: a volume smaller than the reserve yields 0 capacity (the
/// tier is not offered there — resolution degrades, never gates).
pub fn serving_tier_capacity_bytes(volume_total_bytes: u64) -> u64 {
    volume_total_bytes.saturating_sub(serving_tier_reserve_bytes(volume_total_bytes))
}

/// The set of artifact paths serving is ACTIVELY paging per-token (the
/// resident model's GGUF, its expert container dir, device-fit overrides).
/// The eviction pool consults this before every migration — the #302
/// safety invariant is that an actively-paged artifact is NEVER moved out
/// from under the engine. Serving's reconcile (her half's
/// `ensure_hot_resident`) registers paths on spawn and releases on lane
/// teardown; registration is path-prefix aware so marking a model DIR
/// protects everything inside it.
#[derive(Default)]
pub struct ActiveArtifactSet {
    pub(super) paths: RwLock<std::collections::HashMap<PathBuf, Option<PathBuf>>>,
}

impl ActiveArtifactSet {
    /// Raw identities without physical proof cannot authorize any reclamation.
    pub fn register(&self, path: PathBuf) {
        if let Ok(mut set) = self.paths.write() {
            set.insert(path, None);
        }
    }

    /// Resolve before the synchronous serving admission, through the shared bounded
    /// path worker. Failed resolution is published as unresolved custody, never guessed.
    pub async fn resolve(path: &Path) -> Option<PathBuf> {
        if !path.is_absolute() { return None; }
        match super::super::disk_reporters::resolve_existing_storage_path(path).await {
            Ok(physical) => Some(physical),
            Err(error) => {
                crate::clog_warn!("active artifact identity unresolved: {}", error);
                None
            }
        }
    }

    pub fn register_resolved(&self, path: PathBuf, physical: Option<PathBuf>) {
        if let Ok(mut set) = self.paths.write() {
            let physical = physical.filter(|resolved| path.is_absolute() && resolved.is_absolute());
            set.insert(path, physical);
        }
    }

    pub fn replace(&self, old: Option<&Path>, new: Option<(PathBuf, Option<PathBuf>)>) {
        if let Ok(mut set) = self.paths.write() {
            if let Some(old) = old { set.remove(old); }
            if let Some((raw, physical)) = new {
                let physical = physical.filter(|resolved| raw.is_absolute() && resolved.is_absolute());
                set.insert(raw, physical);
            }
        }
    }

    pub fn release(&self, path: &Path) {
        if let Ok(mut set) = self.paths.write() {
            set.remove(path);
        }
    }

    /// `candidate` must be resolved by its eviction owner before this lock-only check.
    /// Is `candidate` (an eviction target) protected? True when any
    /// registered active path IS the candidate, lives UNDER it, or the
    /// candidate lives under a registered dir — prefix containment both
    /// directions, so neither "marked the dir, evicting a file inside"
    /// nor "marked the file, evicting its parent dir" can slip through.
    pub fn protects(&self, candidate: &Path) -> bool {
        let Ok(set) = self.paths.read() else {
            // A poisoned lock means a panic mid-update — fail SAFE:
            // treat everything as protected rather than migrate blind.
            return true;
        };
        set.values().any(|physical| match physical {
            None => true,
            Some(active) => !active.is_absolute() || !candidate.is_absolute()
                || crate::paths::has_path_prefix(active, candidate)
                || crate::paths::has_path_prefix(candidate, active),
        })
    }
}

/// Process-wide active-artifact registry, one per process (same singleton
/// shape as `install_tracked_dirs`). Serving marks residency here; the
/// broker-registered pool reads it. Lazily created so tests and tools get
/// a working (empty) set without boot wiring.
pub(super) static SERVING_ACTIVE_ARTIFACTS: std::sync::OnceLock<Arc<ActiveArtifactSet>> =
    std::sync::OnceLock::new();

pub fn serving_active_artifacts() -> Arc<ActiveArtifactSet> {
    SERVING_ACTIVE_ARTIFACTS
        .get_or_init(|| Arc::new(ActiveArtifactSet::default()))
        .clone()
}

/// NVMe serving-tier eviction owner (#302) — the decided story for the
/// `genome-models` cache class. The class holds the HOT serving set:
/// served GGUFs, expert containers, device-fit overrides — the artifacts
/// the engine pages per-token, which is why this pool MIGRATES to the
/// COLD/frozen drive instead of deleting (a model is hours of download /
/// forge work, not a derived artifact like cargo-target), and why it
/// refuses to touch anything in [`ActiveArtifactSet`].
///
/// ## Safety invariants (each pinned by a test)
///
/// 1. **Never the actively-paged artifact.** Anything `protects()` says
///    serving holds is skipped, even if it is the coldest entry.
/// 2. **Migrate, never blind-delete.** An entry leaves the hot tier only
///    after a byte-verified copy exists on the cold drive (copy → fsync →
///    verify → delete). A digest-verified twin already on cold = pure
///    drop of the hot copy. Verify failure removes the partial COPY,
///    never the source.
/// 3. **No cold drive ⇒ free nothing.** With nowhere safe to migrate,
///    the pool reports 0 and logs loudly — pressure stays visible to the
///    broker/operator instead of being "relieved" by destroying models.
///    (Composes with device-fit one tier down: Unfittable routes to the
///    grid, LOUD — never a silent HDD stream. See
///    docs/architecture/STORAGE-SERVING-TIER-GOVERNOR.md.)
pub struct NvmeServingTierPool {
    pub(super) tracked: Arc<TrackedDir>,
    pub(super) capacity_bytes: u64,
    pub(super) cold_root: Option<PathBuf>,
    pub(super) active: Arc<ActiveArtifactSet>,
}

impl NvmeServingTierPool {
    /// `volume_total_bytes` is the TOTAL size of the volume holding the
    /// hot tier (capacity derives from it — never a hand-tuned budget).
    /// `cold_root` is the migration target directory on the COLD drive
    /// (`None` ⇒ this box has no cold tier; eviction refuses, invariant 3).
    pub fn new(
        tracked: Arc<TrackedDir>,
        volume_total_bytes: u64,
        cold_root: Option<PathBuf>,
        active: Arc<ActiveArtifactSet>,
    ) -> Self {
        Self {
            tracked,
            capacity_bytes: serving_tier_capacity_bytes(volume_total_bytes).max(1),
            cold_root,
            active,
        }
    }

    /// Eviction candidates: top-level entries of the hot root (a served
    /// GGUF file or a per-model directory), coldest-first by mtime.
    /// Artifact granularity is the top-level entry — a model's dir moves
    /// as a unit, never half its files.
    pub(super) fn candidates_coldest_first(root: &Path) -> Vec<(PathBuf, u64)> {
        let Ok(entries) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let mut list: Vec<(PathBuf, u64, std::time::SystemTime)> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                if meta.is_symlink() {
                    return None;
                }
                let path = e.path();
                let size = if meta.is_dir() {
                    dir_size_bytes(&path)
                } else {
                    meta.len()
                };
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH); // unwrap_or: a platform without mtime ages the entry as oldest, so eviction can still reclaim it
                Some((path, size, mtime))
            })
            .collect();
        list.sort_by_key(|(_, _, mtime)| *mtime);
        list.into_iter().map(|(p, s, _)| (p, s)).collect()
    }
}

/// Byte-level equality of two files, streamed — the "digest-verified"
/// primitive without a hash dependency (a full byte compare is strictly
/// as strong as comparing digests of both sides).
pub(super) fn files_identical(a: &Path, b: &Path) -> bool {
    use std::io::Read;
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    if ma.len() != mb.len() {
        return false;
    }
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    let mut ra = std::io::BufReader::new(fa);
    let mut rb = std::io::BufReader::new(fb);
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = match ra.read(&mut ba) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let nb = match rb.read(&mut bb) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// Recursive equality: files byte-compare; dirs compare entry sets then
/// recurse. Any unreadable piece = NOT identical (never "verified" on a
/// guess).
pub(super) fn entries_identical(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else {
        return false;
    };
    match (ma.is_dir(), mb.is_dir()) {
        (false, false) => files_identical(a, b),
        (true, true) => {
            let Ok(entries) = std::fs::read_dir(a) else {
                return false;
            };
            let names_a: Vec<std::ffi::OsString> =
                entries.flatten().map(|e| e.file_name()).collect();
            let Ok(entries_b) = std::fs::read_dir(b) else {
                return false;
            };
            let names_b: HashSet<std::ffi::OsString> =
                entries_b.flatten().map(|e| e.file_name()).collect();
            names_a.len() == names_b.len()
                && names_a
                    .iter()
                    .all(|n| names_b.contains(n) && entries_identical(&a.join(n), &b.join(n)))
        }
        _ => false,
    }
}

/// Copy `src` (file or tree) to `dst`, fsyncing every file — the durable
/// half of migrate-then-delete. Cross-device safe (plain read/write copy,
/// no rename tricks).
pub(super) fn copy_entry_durable(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = std::fs::metadata(src)?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)?.flatten() {
            copy_entry_durable(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dst)?;
        // Fenced writable (`durable::fence_path`): on Windows `FlushFileBuffers` refuses a
        // read-only handle, so every real migration once errored here and the serving tier could
        // only evict an artifact that already had a verified twin on cold.
        continuum_host::durable::fence_path(dst)?;
    }
    Ok(())
}

pub(super) fn remove_entry(path: &Path) -> std::io::Result<()> {
    if std::fs::metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

impl ResourcePool for NvmeServingTierPool {
    fn tier_name(&self) -> &str {
        "disk-serving-tier"
    }

    fn capacity_bytes(&self) -> u64 {
        self.capacity_bytes
    }

    fn usage_bytes(&self) -> u64 {
        self.tracked.bytes()
    }

    fn evict_at_least(&self, want_bytes: u64) -> u64 {
        let root = self.tracked.path().to_path_buf();
        if !root.exists() {
            return 0;
        }
        // Invariant 3: no cold tier ⇒ refuse loudly, never blind-delete.
        let Some(cold_root) = self.cold_root.as_deref() else {
            crate::clog_warn!(
                "💾 serving-tier over budget but this box has NO cold drive — refusing to \
                 delete model artifacts; resolve by adding a cold tier or dropping models \
                 explicitly (models are re-fetch-hours, not derived artifacts)"
            );
            return 0;
        };

        let mut freed = 0u64;
        for (path, size) in Self::candidates_coldest_first(&root) {
            if freed >= want_bytes.max(1) {
                break;
            }
            // Invariant 1: never the actively-paged artifact.
            let Ok(physical) = std::fs::canonicalize(&path) else { continue };
            if self.active.protects(&physical) {
                continue;
            }
            let Some(name) = path.file_name() else {
                continue;
            };
            let dest = cold_root.join(name);

            if dest.exists() {
                if entries_identical(&path, &dest) {
                    // Verified twin already frozen on cold: pure drop.
                    if remove_entry(&path).is_ok() {
                        freed = freed.saturating_add(size);
                    }
                } else {
                    // Name collision with DIFFERENT content — never
                    // clobber a cold artifact; skip and say so.
                    crate::clog_warn!(
                        "💾 serving-tier migrate skipped {:?}: cold copy exists with \
                         different content — refusing to overwrite",
                        name
                    );
                }
                continue;
            }

            // Invariant 2: copy → fsync → verify → delete source.
            if std::fs::create_dir_all(cold_root).is_err() {
                crate::clog_warn!(
                    "💾 serving-tier migrate failed: cannot create cold root {:?}",
                    cold_root
                );
                break;
            }
            match copy_entry_durable(&path, &dest) {
                Ok(()) if entries_identical(&path, &dest) => {
                    if remove_entry(&path).is_ok() {
                        freed = freed.saturating_add(size);
                    }
                }
                _ => {
                    // Verify failed or copy errored: remove the PARTIAL
                    // COPY, never the source.
                    let _ = remove_entry(&dest);
                    crate::clog_warn!(
                        "💾 serving-tier migrate of {:?} failed verification — hot copy \
                         kept, partial cold copy removed",
                        name
                    );
                }
            }
        }
        if freed > 0 {
            self.tracked.record_freed(freed);
            crate::clog_warn!(
                "💾 serving-tier migrated {} GB of frozen artifacts to cold storage \
                 (hot capacity {} GB) — nothing deleted without a verified cold copy",
                freed / (1024 * 1024 * 1024),
                self.capacity_bytes / (1024 * 1024 * 1024)
            );
        }
        freed
    }

    fn snapshot(&self) -> Vec<ResourcePoolEntry> {
        Vec::new()
    }
}
