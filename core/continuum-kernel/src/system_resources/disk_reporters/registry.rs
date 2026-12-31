//! The existing measurement registry also admits roots selected by later writers.
//! Registration and boot binding share one lock; no writer can fall between them.
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};

use super::{TrackedDir, CARGO_TARGET_CLASSES};
use crate::orm::{adapter::StorageAdapter, OrmStore};
use continuum_machine::paging::PressureBroker;
use crate::system_resources::{CargoTargetPool, DiskPressureMonitor};
use futures::FutureExt;
use parking_lot::Mutex;
mod record;
use record::RootRecord;
mod tree_use;
pub use tree_use::{BuildStamp, Evicting, TreeHeld};
#[cfg(any(test, feature = "test-fixtures"))]
pub use tree_use::{admit_fixture_writer, fixture_tree_held};

pub(super) static TRACKED_DIRS: OnceLock<Registry> = OnceLock::new();

#[cfg(any(test, feature = "test-fixtures"))]
static TEST_OWNERSHIP: tokio::sync::OnceCell<(Registry, tempfile::TempDir)> =
    tokio::sync::OnceCell::const_new();

/// Explicit command-fixture setup, without installing a monitor or altering
/// unrelated module tests' production boot registration state.
#[cfg(any(test, feature = "test-fixtures"))]
pub async fn prepare_writer_fixture() {
    TEST_OWNERSHIP
        .get_or_init(|| async {
            let (adapter, directory) = crate::orm::store::fresh_adapter().await;
            // The real class layout, rooted in this fixture's own temporary home, so a test of any
            // crate resolves `ClassWriter::of` / `tracked_dir` exactly as boot would, never a
            // per-crate fallback directory; boot's set-once TRACKED_DIRS stays untouched.
            let home = directory.path();
            let registry = Registry::new(super::standard_tracked_dirs(home, &home.join(".continuum"))).await;
            registry
                .open_records(adapter)
                .await
                .expect("writer fixture ownership");
            (registry, directory)
        })
        .await;
}

/// How long an ADMISSION (a shell's cargo-root grant, a configured root at startup) waits for
/// one filesystem resolution before it is refused with a named outcome: the one launch-path
/// filesystem bound ([`crate::runtime::daemon::LAUNCH_PATH_FS_BOUND`], measured there).
pub(crate) const ADMISSION_BOUND: std::time::Duration = crate::runtime::daemon::LAUNCH_PATH_FS_BOUND;

pub(super) fn writer_registry() -> Result<&'static Registry, String> {
    if let Some(registry) = TRACKED_DIRS.get() {
        return Ok(registry);
    }
    #[cfg(any(test, feature = "test-fixtures"))]
    if let Some((registry, _)) = TEST_OWNERSHIP.get() {
        return Ok(registry);
    }
    Err("Cargo writer has no installed disk ownership registry".to_string())
}

struct Consumers {
    monitor: Weak<DiskPressureMonitor>,
    broker: Weak<PressureBroker>,
}
struct State {
    dirs: Vec<Arc<TrackedDir>>,
    unresolved_boot: Vec<Arc<TrackedDir>>,
    boot_reporters: usize,
    consumers: Option<Consumers>,
    active: std::collections::HashMap<std::path::PathBuf, usize>,
    permanent: std::collections::HashSet<std::path::PathBuf>,
    /// Open workspaces with the trees their builds hold, and the trees an eviction holds (`tree_use`).
    workspaces: std::collections::HashMap<std::path::PathBuf, tree_use::OpenWorkspace>,
    evicting: std::collections::HashSet<std::path::PathBuf>,
    /// Published when an eviction ends: a writer waiting on that tree rechecks.
    eviction_ended: Arc<tokio::sync::Notify>,
}
#[derive(Clone, Debug)]
struct Observation {
    path: std::path::PathBuf,
    volume: Option<u64>,
    empty_custody: Option<Arc<Vec<continuum_host::durable::Lock>>>,
}
type Resolution =
    futures::future::Shared<futures::future::BoxFuture<'static, Result<Observation, String>>>;
#[derive(Clone, PartialEq, Eq, Hash)]
enum PathWork {
    Resolve,
    ResolveExisting,
    Validate(crate::system_resources::confinement::Confinement),
    Prepare(crate::system_resources::confinement::Confinement),
    Observe,
    Empty,
}
pub(super) struct Registry(
    Arc<Mutex<State>>,
    tokio::sync::Mutex<Option<DurableRoots>>,
    Mutex<std::collections::HashMap<(std::path::PathBuf, PathWork), (Arc<()>, Resolution)>>,
);

struct DurableRoots {
    store: OrmStore<RootRecord>,
    saved: std::collections::HashMap<std::path::PathBuf, RootRecord>,
}

/// The registry's writer hold starts before durable admission and is retained by
/// the existing child-process authority until termination is confirmed.
pub struct CargoAdmission {
    grant: Option<crate::system_resources::confinement::CargoTargetGrant>,
    lease: Arc<RootLease>,
    /// The tree's build stamp when this command was admitted (`tree_use`).
    before: BuildStamp,
}
impl CargoAdmission {
    pub fn grant(&self) -> Option<&crate::system_resources::confinement::CargoTargetGrant> {
        self.grant.as_ref()
    }
    pub fn kept(&self) -> super::Kept {
        self.lease.clone()
    }
}
struct RootLease {
    state: Arc<Mutex<State>>,
    path: std::path::PathBuf,
}
impl std::fmt::Debug for RootLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CargoRootLease").field(&self.path).finish()
    }
}
impl Drop for RootLease {
    fn drop(&mut self) {
        let mut state = self.state.lock();
        if let Some(count) = state.active.get_mut(&self.path) {
            *count -= 1;
            if *count == 0 {
                state.active.remove(&self.path);
            }
        }
    }
}

/// Why a stored root cannot be owned by this build.
#[derive(Debug, thiserror::Error)]
enum Unownable {
    #[error("no cache class here has its name")]
    Class,
    #[error("its path does not decode")]
    Path,
    #[error("its path is not absolute")]
    Relative,
}

async fn forget(store: &OrmStore<RootRecord>, record: &RootRecord) -> Result<(), String> {
    let id = uuid::Uuid::parse_str(&record.base.id).map_err(|error| error.to_string())?;
    store.delete(id).await.map(drop).map_err(|error| error.to_string())
}

/// The physical root `record` names.
fn root_of(record: &RootRecord) -> Result<std::path::PathBuf, Unownable> {
    if !CARGO_TARGET_CLASSES.contains(&record.class.as_str()) {
        return Err(Unownable::Class);
    }
    let path = record.path.decode().map_err(|_undecodable| Unownable::Path)?;
    if path.is_absolute() { Ok(path) } else { Err(Unownable::Relative) }
}

impl Registry {
    pub(super) async fn new(dirs: Vec<Arc<TrackedDir>>) -> Self {
        let registry = Self(
            Arc::new(Mutex::new(State {
                dirs: Vec::new(),
                unresolved_boot: Vec::new(),
                boot_reporters: 0,
                consumers: None,
                active: Default::default(),
                permanent: Default::default(),
                workspaces: Default::default(),
                evicting: Default::default(),
                eviction_ended: Default::default(),
            })),
            tokio::sync::Mutex::new(None),
            Mutex::new(Default::default()),
        );
        let mut physical_roots = std::collections::HashSet::new();
        for dir in dirs {
            let dir = if CARGO_TARGET_CLASSES.contains(&dir.class()) {
                match registry.resolve(dir.path()).await {
                    Ok(root) if physical_roots.insert(root.clone()) => {
                        TrackedDir::new(dir.class(), root)
                    }
                    Ok(_) => continue,
                    Err(error) => {
                        crate::clog_warn!("Cargo ownership retains unavailable root: {error}");
                        registry.0.lock().unresolved_boot.push(dir);
                        continue;
                    }
                }
            } else {
                dir
            };
            registry.0.lock().dirs.push(dir);
        }
        {
            let mut state = registry.0.lock();
            state.boot_reporters = state.dirs.len();
            state.permanent = state
                .dirs
                .iter()
                .filter(|dir| CARGO_TARGET_CLASSES.contains(&dir.class()))
                .map(|dir| dir.path().to_path_buf())
                .collect();
        }
        registry
    }

    /// A reporter's read of a root: the pressure-reporter budget, never a launch path's.
    async fn resolve(&self, path: &Path) -> Result<std::path::PathBuf, String> {
        self.resolve_within(path, super::super::disk_pressure::REPORTER_TIMEOUT).await
    }
    async fn resolve_within(&self, path: &Path, bound: std::time::Duration) -> Result<std::path::PathBuf, String> {
        Ok(self.path_work_within(path, PathWork::Resolve, bound).await?.path)
    }
    /// Reporter-bounded, see [`Self::path_work_within`].
    async fn path_work(&self, path: &Path, work: PathWork) -> Result<Observation, String> {
        self.path_work_within(path, work, super::super::disk_pressure::REPORTER_TIMEOUT).await
    }
    /// One filesystem resolution of `path`, shared with every other request for the same
    /// work while it is in flight, waited for at most `bound`. A reporter tick waits the
    /// 100 ms reporter budget and reads "still pending" as its named outcome; an ADMISSION
    /// (a citizen's shell, a configured root at startup) waits [`ADMISSION_BOUND`]: on the
    /// M5 at 91% swap (2026-10-16) the reporter budget on a shell's cargo-root grant refused
    /// three of Benchy's commands outright, none of which touched cargo, with "Cargo cache
    /// ownership: Cargo root resolution is still pending" (shell_session.rs fails the whole
    /// command before any child exists).

    async fn path_work_within(&self, path: &Path, work: PathWork, bound: std::time::Duration) -> Result<Observation, String> {
        use crate::runtime::daemon::{guarded, Guarded};
        let key = (path.to_path_buf(), work.clone());
        let (identity, request) = {
            let mut pending = self.2.lock();
            pending
                .entry(key.clone())
                .or_insert_with(|| {
                    let path = path.to_path_buf();
                    let kind = match &work {
                        PathWork::Resolve => "resolve",
                        PathWork::ResolveExisting => "resolve_existing",
                        PathWork::Observe => "observe",
                        PathWork::Empty => "empty",
                        PathWork::Validate(_) => "validate",
                        PathWork::Prepare(_) => "prepare",
                    };
                    let request = async move {
                        // Queue vs work: a refusal at the bound says which was slow, so the
                        // bound can be checked against a number (Cormac on #5112).
                        let queued = std::time::Instant::now();
                        let probe_path = path.clone();
                        let outcome = tokio::task::spawn_blocking(move || {
                            let started = std::time::Instant::now();
                            let result = (|| {
                            if let PathWork::Prepare(policy) = &work {
                                policy.validate_cargo_target(&path)?;
                            }
                            if matches!(work, PathWork::Prepare(_)) {
                                std::fs::create_dir_all(&path).map_err(|error| {
                                    format!(
                                        "cannot prepare configured Cargo root {}: {error}",
                                        path.display()
                                    )
                                })?;
                            }
                            let physical = match &work {
                                PathWork::ResolveExisting => std::fs::canonicalize(&path)
                                    .map_err(|error| format!("cannot resolve existing storage path: {error}")),
                                PathWork::Resolve | PathWork::Observe | PathWork::Empty => {
                                    crate::paths::cargo::physical_root(&path)
                                }
                                PathWork::Validate(policy) | PathWork::Prepare(policy) => {
                                    policy.validate_cargo_target(&path)
                                }
                            }?;
                            let volume = if matches!(work, PathWork::Observe | PathWork::Empty) {
                                Some(if matches!(work, PathWork::Empty) {
                                    crate::paths::cargo::volume_id(&path)?
                                } else {
                                    crate::paths::cargo::existing_volume_id(&path)?
                                })
                            } else {
                                None
                            };
                            let empty_custody = if matches!(work, PathWork::Empty) {
                                if physical != path {
                                    return Err("stored physical root was redirected".into());
                                }
                                CargoTargetPool::empty_root_custody(&path)?.map(Arc::new)
                            } else {
                                None
                            };
                            Ok(Observation {
                                path: physical,
                                volume,
                                empty_custody,
                            })
                            })();
                            (result, started.elapsed())
                        })
                        .await
                        .map_err(|error| format!("Cargo root resolution worker failed: {error}"))?;
                        let (result, worked) = outcome;
                        // Said when a root's outcome changes or a resolution was slow; an unchanged, quick
                        // one is known (the M5, 2026-11-22: ~250 identical lines a minute for absent roots).
                        let queue_ms = (queued.elapsed().saturating_sub(worked)).as_millis() as u64;
                        let work_ms = worked.as_millis() as u64;
                        if resolution_is_news(&probe_path, &kind.to_string(), result.is_ok(), queue_ms + work_ms) {
                            continuum_base::probe!(
                                class = "disk.root.resolution",
                                path = %probe_path.display(),
                                kind = %kind,
                                queue_ms,
                                work_ms,
                                ok = result.is_ok(),
                                "one filesystem resolution of a tracked root changed outcome or was slow"
                            );
                        }
                        result
                    }
                    .boxed()
                    .shared();
                    (Arc::new(()), request)
                })
                .clone()
        };
        match guarded(bound, request).await {
            Guarded::Completed(result) => {
                let mut pending = self.2.lock();
                if pending
                    .get(&key)
                    .is_some_and(|(current, _)| Arc::ptr_eq(current, &identity))
                {
                    pending.remove(&key);
                }
                result
            }
            Guarded::Panicked => Err(format!(
                "Cargo root resolution panicked: {}",
                path.display()
            )),
            // Keep the shared in-flight worker: another request must not create
            // another stuck filesystem thread for the same unavailable root.
            Guarded::TimedOut => {
                continuum_base::probe!(
                    class = "disk.root.resolution.pending",
                    path = %path.display(),
                    bound_ms = bound.as_millis() as u64,
                    "a tracked root did not resolve inside this caller's bound; the shared worker stays"
                );
                Err(format!(
                    "Cargo root resolution is still pending: {}",
                    path.display()
                ))
            }
        }
    }
    pub(super) fn snapshot(&self) -> Vec<Arc<TrackedDir>> {
        self.0.lock().dirs.clone()
    }
    async fn register(&self, path: &Path) -> Result<Arc<TrackedDir>, String> {
        let physical = match self.resolve_within(path, ADMISSION_BOUND).await {
            Ok(physical) => physical,
            Err(error) => {
                let mut state = self.0.lock();
                if !state.unresolved_boot.iter().any(|dir| dir.path() == path) {
                    state
                        .unresolved_boot
                        .push(TrackedDir::new("cargo-target", path.to_path_buf()));
                }
                return Err(error);
            }
        };
        self.0.lock().permanent.insert(physical.clone());
        self.register_resolved(physical, None)
    }

    /// A tree found on disk joins its owner like any observed root: not permanent, so once it is gone
    /// it retires.
    async fn adopt(&self, path: &Path) -> Result<Arc<TrackedDir>, String> {
        let physical = self.resolve_within(path, ADMISSION_BOUND).await?;
        self.register_resolved(physical, None)
    }

    fn register_resolved(&self, physical: std::path::PathBuf, citizen: Option<uuid::Uuid>) -> Result<Arc<TrackedDir>, String> {
        let mut state = self.0.lock();
        if let Some(dir) = state
            .dirs
            .iter()
            .find(|dir| CARGO_TARGET_CLASSES.contains(&dir.class()) && dir.path() == physical)
        {
            if let Some(peer) = citizen {
                dir.bind_citizen(peer)?;
                if let Some(monitor) = state.consumers.as_ref().and_then(|consumers| consumers.monitor.upgrade()) {
                    let reporter: Arc<dyn super::super::disk_pressure::DiskReporter> = dir.clone();
                    monitor.remove_reporter(&reporter);
                }
            }
            return Ok(dir.clone());
        }
        let dir = TrackedDir::new("cargo-target", physical);
        if let Some(peer) = citizen { dir.bind_citizen(peer)?; }
        if let Some(consumers) = &state.consumers {
            if let Some(monitor) = consumers.monitor.upgrade().filter(|_| citizen.is_none()) {
                monitor.add_reporter(dir.clone());
            }
            if let Some(broker) = consumers.broker.upgrade() {
                register_pool(&broker, dir.clone());
            }
        }
        state.dirs.push(dir.clone());
        Ok(dir)
    }

    async fn open_records(&self, adapter: Arc<dyn StorageAdapter>) -> Result<(), String> {
        // Retry unresolved boot configuration in the existing owner's tick. It
        // remains pending, never persisted or pooled as a guessed physical root.
        // Known durable roots below can be restored even while a mount is offline.
        let pending = self.0.lock().unresolved_boot.clone();
        for dir in pending {
            if let Ok(physical) = self.resolve(dir.path()).await {
                self.0.lock().permanent.insert(physical.clone());
                self.register_resolved(physical, dir.citizen())?;
                self.0
                    .lock()
                    .unresolved_boot
                    .retain(|entry| !Arc::ptr_eq(entry, &dir));
            }
        }
        // A root already recorded keeps its recorded device (below): observing it again every
        // tick walked the filesystem for a result nothing read (the M5, 2026-11-10: ~270
        // resolutions a minute over 29 roots, 78% of the core's log lines).
        let recorded: Option<std::collections::HashSet<std::path::PathBuf>> =
            self.1.lock().await.as_ref().map(|records| records.saved.keys().cloned().collect());
        let mut observations = Vec::new();
        for dir in self
            .snapshot()
            .into_iter()
            .filter(|dir| CARGO_TARGET_CLASSES.contains(&dir.class()))
            .filter(|dir| recorded.as_ref().is_none_or(|recorded| !recorded.contains(dir.path())))
        {
            let volume = self
                .path_work(dir.path(), PathWork::Observe)
                .await
                .ok()
                .and_then(|observation| observation.volume);
            observations.push((dir, volume));
        }
        let mut durable = self.1.lock().await;
        if let Some(records) = durable.as_mut() {
            for (dir, volume) in observations {
                // Historical roots retain their recorded device; only an actual
                // writer admission can replace that ownership observation.
                if !records.saved.contains_key(dir.path()) {
                    records.remember(dir.class(), dir.path(), volume).await?;
                }
            }
            return Ok(());
        }
        let store = OrmStore::<RootRecord>::new(adapter)
            .await
            .map_err(|error| error.to_string())?;
        let mut saved = std::collections::HashMap::new();
        for (_, record) in store.find_all().await.map_err(|error| error.to_string())? { // bounded: one record per tracked cargo root, retired when it empties
            let path = match root_of(&record) {
                Ok(path) => path,
                Err(why) => {
                    // Refusing here refused every writer on the node, on every tick, for one row (IntelMac, 2026-12-20 to
                    // 12-26: no resident had a shell), and so would refusing because the row will not go. What it recorded
                    // is derived: a writer that uses the root is admitted and recorded again.
                    let kept = forget(&store, &record).await.err();
                    continuum_base::probe!(class = "disk.root_record.unusable", record_class = %record.class, path = ?record.path, why = %why, kept = ?kept,
                        "a stored cache root nothing here can own was left out, and dropped unless `kept` says why not; the others are restored");
                    continue;
                }
            };
            // Stored paths already name physical roots. Offline volumes do not
            // need a filesystem probe to recover their durable ownership.
            self.register_resolved(path.clone(), record.citizen)?;
            saved.insert(path, record);
        }
        let mut records = DurableRoots { store, saved };
        for (dir, volume) in observations {
            if !records.saved.contains_key(dir.path()) {
                records.remember(dir.class(), dir.path(), volume).await?;
            }
        }
        *durable = Some(records);
        Ok(())
    }

    /// Reporter-bounded, see [`Self::admit_within`].
    async fn admit(&self, path: &Path) -> Result<Arc<RootLease>, String> {
        self.admit_within(path, super::super::disk_pressure::REPORTER_TIMEOUT).await
    }
    async fn admit_within(&self, path: &Path, bound: std::time::Duration) -> Result<Arc<RootLease>, String> {
        let observation = self.path_work_within(path, PathWork::Observe, bound).await?;
        let physical = observation.path;
        // The writer's hold first, before the durable lock: an eviction of this tree in flight is waited out here
        // without holding up any other tree's admission (`tree_use`).
        let lease = self.writer(&physical).await;
        let mut durable = self.1.lock().await;
        let records = durable
            .as_mut()
            .ok_or_else(|| "disk root ownership has not restored yet".to_string())?;
        records
            .remember("cargo-target", &physical, observation.volume)
            .await?;
        self.register_resolved(physical, None)?;
        Ok(lease)
    }

    async fn observe_citizen_target(&self, path: &Path, peer: uuid::Uuid) -> Result<Arc<TrackedDir>, String> {
        let observation = self.path_work(path, PathWork::Observe).await?;
        let mut durable = self.1.lock().await;
        let records = durable.as_mut().ok_or("disk root ownership has not restored yet")?;
        let _hands = crate::system_resources::hands_lease::PersonaHandsLease::try_take(peer)
            .ok_or("citizen hands are busy; Cargo observation deferred")?;
        // Binding is conservative even if persistence fails: an already exposed
        // generic pool must stop using generic custody before the durable write.
        let dir = self.register_resolved(observation.path.clone(), Some(peer))?;
        records.remember_owned("cargo-target", &observation.path, observation.volume, Some(peer)).await?;
        Ok(dir)
    }

    async fn retire_empty(&self) -> Result<(), String> {
        let candidates = {
            let durable = self.1.lock().await;
            let Some(records) = durable.as_ref() else {
                return Ok(());
            };
            let state = self.0.lock();
            records
                .saved
                .iter()
                .filter(|(path, record)| {
                    record.volume_id.is_some()
                        && !state.permanent.contains(*path)
                        && !state.active.contains_key(*path)
                        && state
                            .dirs
                            .iter()
                            .any(|dir| dir.path() == path.as_path() && dir.bytes() == 0)
                })
                .map(|(path, record)| (path.clone(), record.clone()))
                .collect::<Vec<_>>()
        };
        for (path, before) in candidates {
            // A root whose directory is gone owns nothing: no custody to take, no device to compare.
            // It retires; a writer that recreates it is admitted again and discovery finds it again
            // (the M5, 2026-12-16: ~60 vanished roots asked by every relief pass, each giving 0).
            let _observation = match self.path_work(&path, PathWork::Empty).await {
                Ok(observation) if observation.empty_custody.is_some() && observation.volume == before.volume_id => Some(observation),
                Ok(_) => continue,
                Err(_) if std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) => None,
                Err(_) => continue,
            };
            // The filesystem custody guards stay in observation through the
            // transaction. Admission takes this same durable lock before its hold.
            let mut durable = self.1.lock().await;
            let Some(records) = durable.as_mut() else {
                continue;
            };
            if !records.saved.get(&path).is_some_and(|record| {
                record.base.id == before.base.id && record.volume_id == before.volume_id
            }) {
                continue;
            }
            {
                let state = self.0.lock();
                if state.active.contains_key(&path) || state.permanent.contains(&path) {
                    continue;
                }
            }
            forget(&records.store, &before).await?;
            records.saved.remove(&path);
            let mut state = self.0.lock();
            if let Some(index) = state.dirs.iter().position(|dir| dir.path() == path) {
                let dir = state.dirs.remove(index);
                if let Some(consumers) = &state.consumers {
                    if let Some(monitor) = consumers.monitor.upgrade() {
                        let reporter: Arc<
                            dyn crate::system_resources::disk_pressure::DiskReporter,
                        > = dir.clone();
                        monitor.remove_reporter(&reporter);
                    }
                    if let Some(broker) = consumers.broker.upgrade() {
                        let pool = CargoTargetPool::new(dir, 0);
                        broker.unregister(continuum_machine::paging::ResourcePool::tier_name(&pool));
                    }
                }
            }
        }
        Ok(())
    }
}

impl DurableRoots {
    async fn remember(
        &mut self,
        class: &str,
        path: &Path,
        volume_id: Option<u64>,
    ) -> Result<(), String> {
        self.remember_owned(class, path, volume_id, None).await
    }

    async fn remember_owned(&mut self, class: &str, path: &Path, volume_id: Option<u64>, citizen: Option<uuid::Uuid>) -> Result<(), String> {
        // Boot/replay retain unavailable volumes as named ownership. New writes
        // already require successful physical resolution in admit().
        let physical = path.to_path_buf();
        if !physical.is_absolute() {
            return Err("cache ownership requires an absolute root".into());
        }
        if self
            .saved
            .get(&physical)
            .is_some_and(|record| record.volume_id == volume_id && (citizen.is_none() || record.citizen == citizen))
        {
            return Ok(());
        }
        let mut record = self
            .saved
            .get(&physical)
            .cloned()
            .unwrap_or_else(|| RootRecord::new(class, &physical)); // unwrap_or_else: a root with no saved record starts one
        record.volume_id = volume_id;
        if let Some(peer) = citizen {
            if record.citizen.is_some_and(|prior| prior != peer) {
                return Err("stored Cargo root belongs to another citizen".into());
            }
            record.citizen = Some(peer);
        }
        let id = uuid::Uuid::parse_str(&record.base.id).map_err(|error| error.to_string())?;
        // save creates a row; a newly observed volume updates the existing owner
        // rather than trying to insert its stable identity a second time.
        if self.saved.contains_key(&physical) {
            self.store.update(id, &record).await
        } else {
            self.store.save(id, &record).await
        }
        .map_err(|error| error.to_string())?;
        self.saved.insert(physical, record);
        Ok(())
    }
}

pub async fn restore_cargo_roots(adapter: Arc<dyn StorageAdapter>) -> Result<(), String> {
    if let Some(registry) = TRACKED_DIRS.get() {
        registry.open_records(adapter).await?;
        registry.retire_empty().await?;
    }
    Ok(())
}

/// Existing-path custody uses the registry's bounded, retained path worker;
/// an unavailable mount cannot create a new orphan worker on every request.
pub async fn resolve_existing_storage_path(path: &Path) -> Result<std::path::PathBuf, String> {
    Ok(writer_registry()?.path_work(path, PathWork::ResolveExisting).await?.path)
}

/// Durable admission before a writer can launch. Failure to save refuses that
/// write rather than produce an unowned tree after the next restart.
pub async fn admit_cargo_target(
    path: &Path,
    cwd: &Path,
    confinement: Option<&crate::system_resources::confinement::Confinement>,
) -> Result<CargoAdmission, String> {
    let registry = writer_registry()?;
    let policy = match confinement {
        Some(policy) => policy.clone(),
        None => crate::system_resources::confinement::Confinement::for_caller(
            &dirs::home_dir()
                .ok_or_else(|| "Cargo target validation requires the native home".to_string())?,
            &crate::paths::continuum_home()?,
            "",
            cwd,
        ),
    };
    registry
        .path_work_within(path, PathWork::Validate(policy.clone()), ADMISSION_BOUND)
        .await?;
    let lease = registry.admit_within(path, ADMISSION_BOUND).await?;
    // Only operator configuration grants creation outside a citizen workspace.
    // Session overrides acquire ownership but gain no filesystem privileges.
    let configured = crate::paths::cargo::target_dir(cwd)?;
    if registry.resolve_within(path, ADMISSION_BOUND).await? == registry.resolve_within(&configured, ADMISSION_BOUND).await? {
        let prepared = registry
            .path_work_within(path, PathWork::Prepare(policy.clone()), ADMISSION_BOUND)
            .await?;
        return Ok(CargoAdmission {
            grant: Some(crate::system_resources::confinement::CargoTargetGrant::admitted(
                prepared.path,
                policy,
            )),
            before: BuildStamp::read(&lease.path).await,
            lease,
        });
    }
    Ok(CargoAdmission { grant: None, before: BuildStamp::read(&lease.path).await, lease })
}

/// The eviction of the cargo tree at `tree`, or who holds it (`tree_use`). No registry is installed only before
/// boot binds one, and then no writer has been admitted to anything: `None`, and cargo's locks are the guard.
pub(crate) fn evict_cargo_tree(tree: &Path) -> Result<Option<Evicting>, TreeHeld> {
    match writer_registry() {
        Ok(registry) => registry.evicting(tree).map(Some),
        Err(_) => Ok(None),
    }
}

/// Hands opened on `workspace` (`tree_use`). Before boot binds a registry there is nothing to record into.
pub fn cargo_workspace_opened(workspace: &Path) {
    if let Ok(registry) = writer_registry() {
        registry.workspace_opened(workspace);
    }
}

/// Hands on `workspace` were released: with its last hands its builds hold no cargo tree any more.
pub fn cargo_workspace_released(workspace: &Path) {
    if let Ok(registry) = writer_registry() {
        registry.workspace_released(workspace);
    }
}

fn register_pool(broker: &PressureBroker, dir: Arc<TrackedDir>) {
    let budget = DiskPressureMonitor::volume_for(dir.path())
        .map(|volume| super::super::cargo_target_budget_bytes(volume.total_bytes))
        .unwrap_or(super::super::DEFAULT_CARGO_TARGET_BUDGET_BYTES); // unwrap_or: a root whose volume does not read takes the default budget until it does
    broker.register(Arc::new(CargoTargetPool::new(dir, budget)));
}

/// Connect the existing boot consumers once. Monitor already owns the boot
/// reporters; roots registered before binding are included in the same snapshot.
pub fn bind_cargo_owners(
    monitor: &Arc<DiskPressureMonitor>,
    broker: &Arc<PressureBroker>,
) -> Result<(), String> {
    let Some(registry) = TRACKED_DIRS.get() else {
        return Err("Cargo owners have no installed measurement registry".into());
    };
    let mut state = registry.0.lock();
    if let Some(consumers) = &state.consumers {
        if Weak::ptr_eq(&consumers.monitor, &Arc::downgrade(monitor))
            && Weak::ptr_eq(&consumers.broker, &Arc::downgrade(broker))
        {
            return Ok(());
        }
        return Err("Cargo roots already belong to different monitor/broker owners".into());
    }
    for (index, dir) in state.dirs.iter().enumerate() {
        if dir.citizen().is_some() {
            let reporter: Arc<dyn super::super::disk_pressure::DiskReporter> = dir.clone();
            monitor.remove_reporter(&reporter);
        } else if index >= state.boot_reporters {
            monitor.add_reporter(dir.clone());
        }
        if CARGO_TARGET_CLASSES.contains(&dir.class()) {
            register_pool(broker, dir.clone());
        } else if dir.class() == "airc-worktrees" {
            broker.register(Arc::new(super::super::airc_worktree_pool::AircWorktreePool::new(Arc::clone(dir))));
        }
    }
    state.consumers = Some(Consumers {
        monitor: Arc::downgrade(monitor),
        broker: Arc::downgrade(broker),
    });
    Ok(())
}

/// Tools without the running substrate do not create a second registry/scanner.
/// Their path is resolved identically; the running core registers configured roots
/// at boot and all later in-process writer overrides here before launching work.
pub async fn register_cargo_target(path: &Path) -> Result<(), String> {
    if let Some(registry) = TRACKED_DIRS.get() {
        registry.register(path).await?;
    }
    Ok(())
}

/// Build trees agents named for themselves under continuum's cache and airc's (`CARGO_TARGET_DIR` per
/// session; airc's own cache held 38 GB in one unseen tree on the M5, 2026-12-16), found by
/// what cargo wrote, never by name, and registered with the same owner so pressure can evict them. Run
/// at boot AND on every scanner tick: a tree made after boot was never registered, so on the M5
/// (2026-12-15) an 85 GB `cache/cargo-target-flash-volumes` filled the disk while relief asked only the
/// trees boot had found, and the core's logs, saves and a resident's board cache failed for 2.5 h.
/// Only trees the registry does not hold are resolved (a resolution per known root per tick was 78% of
/// the core's log lines on 2026-11-10).
pub async fn adopt_discovered_cargo_trees() {
    let Some(registry) = TRACKED_DIRS.get() else {
        return;
    };
    let roots = match super::build_tree_roots() {
        Ok(roots) => roots,
        Err(error) => {
            continuum_base::probe!(class = "disk.cargo.discovery_failed", %error, "no home to discover build trees under; the registered trees stand");
            return;
        }
    };
    let found = match tokio::task::spawn_blocking(move || {
        roots.iter().flat_map(|root| super::super::cargo_discovery::cargo_targets_under(root)).collect::<Vec<_>>()
    })
    .await
    {
        Ok(found) => found,
        Err(error) => {
            continuum_base::probe!(class = "disk.cargo.discovery_failed", %error, "build-tree discovery did not finish; the registered trees stand");
            return;
        }
    };
    let known: std::collections::HashSet<std::path::PathBuf> =
        registry.snapshot().iter().map(|dir| dir.path().to_path_buf()).collect();
    for tree in found.into_iter().filter(|tree| !known.contains(tree)) {
        let refused = match registry.adopt(&tree).await {
            Ok(_) => None,
            Err(error) => Some(error),
        };
        let outcome = if refused.is_none() { "adopted" } else { "refused" };
        continuum_base::probe!(class = "disk.cargo.adoption", path = %tree.display(), outcome, refused = ?refused,
            "a discovered build tree joined the eviction owner, or was refused and is tried again by the next scan");
    }
}

pub(super) async fn observe_citizen_target(path: &Path, peer: uuid::Uuid) -> Result<Arc<TrackedDir>, String> {
    writer_registry()?.observe_citizen_target(path, peer).await
}

/// Called while holding this citizen's hands, which also excludes discovery's
/// ownership publication. A whole-workspace owner must not bypass child pools.
pub(crate) fn citizen_has_cargo_owner(peer: uuid::Uuid) -> Result<bool, String> {
    Ok(writer_registry()?.snapshot().iter().any(|dir| dir.citizen() == Some(peer)))
}

#[cfg(test)]
mod tests;

/// Whether one root's resolution is worth a probe: its outcome (kind, ok) differs from the last one
/// said for that root, or it took long enough to be felt. The bound is the disk monitor's own poll
/// cadence: a resolution that holds a poll back is news.
fn resolution_is_news(path: &std::path::Path, kind: &str, ok: bool, elapsed_ms: u64) -> bool {
    static SAID: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<std::path::PathBuf, (String, bool)>>> =
        std::sync::LazyLock::new(Default::default);
    let slow = elapsed_ms >= super::super::disk_pressure::POLL_INTERVAL.as_millis() as u64;
    let outcome = (kind.to_owned(), ok);
    let mut said = SAID.lock();
    let changed = said.get(path) != Some(&outcome);
    if changed {
        said.insert(path.to_path_buf(), outcome);
    }
    changed || slow
}
