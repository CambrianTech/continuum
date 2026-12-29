//! THE FLOOR FETCHER — a node with no serveable coder model pulls the ladder floor,
//! instead of stranding on whatever junk is on disk.
//!
//! Joel, 2026-09-17: "add the 1.5B to the downloads manifest, find it, the 0.5 is
//! useless" — and the close on deleting the 0.5B. #4154 put the 1.5B
//! (`bartowski/Qwen2.5-Coder-1.5B-Instruct-GGUF`) in the coder ladder, and
//! `provision_model` can download it, but NOTHING ever called it: at boot the core only
//! REPORTS the artifact cache, and when no model is serveable the serving daemon just
//! goes `degraded` and sits. So a weak node that had its 0.5B removed fell back to an
//! on-disk 4B whose window could not hold a turn (the Intel tier, 2026-09-17, down).
//!
//! This module is the missing wire. It watches the serving snapshot; when serving reports
//! no model it can serve (the snapshot's typed `no_model`) for a debounce of ticks, it climbs the
//! coder ladder top-down via [`provision_model`] (idempotent — a present file is a
//! cache-hit) and downloads the largest rung that fits, which on a tiny box is the 1.5B
//! floor. The fetch runs OFF the tick in a spawned task (models are GB, minutes) with an
//! in-flight guard; once a model lands the serving daemon adopts it on its next reconcile,
//! no restart.
//!
//! The host's own rate-limit headers are honored through `continuum_fetch::rate_limit` (the
//! one primitive): a `CatalogError::RateLimited` carries HF's `Retry-After`, the module
//! records it, and [`should_fetch_floor`] refuses to hit the network again until it
//! elapses — never a retry loop that earns a ban (Joel: "they give these for your own
//! good"). Between attempts a cooldown keeps a genuinely-cannot-host node (even the 1.5B
//! refused) from hammering HF every tick — it stays degraded, which is the honest state
//! (a weak node hosts orchestration, not a coder — [[weak-nodes-host-orchestration-phenotypes]]).

//!
//! It brings the embedding model the same way, on every node: recall, gene choice and work grouping compare meanings with
//! it, and nothing fetched it, so a node without it had its chat model's vectors under its name (card 7e2fdf7e).

use continuum_base::time::EpochMs;
use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::watch;

use crate::inference::llama_server::ServingSnapshot;
use crate::provisioning::model_catalog::{CatalogError, ModelFamily, PowerMode, ProvisionModelError};
use continuum_fetch::rate_limit::RateLimitTracker;
use crate::runtime::{CommandResult, ModuleConfig, ModulePriority, ServiceModule};
use crate::system_resources::SystemResourceMonitor;

/// How often the module checks whether the node has a serveable model.
pub const FLOOR_FETCH_TICK: Duration = Duration::from_secs(120);
/// The floor-serving state must persist this many consecutive ticks before a fetch — a
/// boot transient (the daemon momentarily degraded while the first plan settles) is not
/// a missing model.
pub const NO_CANDIDATE_DEBOUNCE: u32 = 2;
/// At most one fetch ATTEMPT per this long — so a node that genuinely cannot host even the
/// 1.5B (fetched, still refused) does not hit HF every tick. The rate-limit tracker is the
/// host-driven bound ON TOP of this steady floor.
pub const FLOOR_FETCH_COOLDOWN: Duration = Duration::from_secs(15 * 60);

/// The pure gate: fetch only when the no-candidate state has held the debounce, no fetch
/// is already running, the host has not asked us to wait, and the steady cooldown has
/// elapsed.
pub fn should_fetch_floor(
    no_candidate_streak: u32,
    in_flight: bool,
    rate_limit_waiting: bool,
    cooldown_elapsed: bool,
) -> bool {
    no_candidate_streak >= NO_CANDIDATE_DEBOUNCE && !in_flight && !rate_limit_waiting && cooldown_elapsed
}

/// What this node lacks and this module fetches.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Missing {
    /// A model that can serve her mind.
    Floor,
    /// The embedding model, from this repository.
    Embedder(&'static str),
    /// The sight of the model that serves: its projector is not on this node.
    Projector(Blind),
}

/// A model that serves here with no projector beside its weights.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Blind {
    model: String,
    /// Where its weights were published.
    repo: String,
    weights: std::path::PathBuf,
}

/// The model `snap` serves, when its weights are here and no projector is.
fn blind(snap: &ServingSnapshot, models: &crate::model_registry::live::ModelCatalog) -> Option<Blind> {
    use crate::model_registry::artifacts::{resolve_gguf_for_model, resolve_mmproj_for_model};
    let id = snap.active_model.as_deref().filter(|_| snap.ready)?;
    let snapshot = models.snapshot();
    let live = snapshot.get(id)?;
    match resolve_mmproj_for_model(&live.model) {
        Some(_) => None,
        None => Some(Blind {
            model: id.to_owned(),
            repo: live.model.gguf_hint.clone().unwrap_or_else(|| id.to_owned()), // unwrap_or_else: a row with no hint is published under its own id
            weights: resolve_gguf_for_model(&live.model)?,
        }),
    }
}

/// What to fetch first: a mind, then her sight, then what she remembers with.
fn missing(no_candidate: bool, blind: Option<Blind>, embedder: Option<&'static str>) -> Option<Missing> {
    match (no_candidate, blind, embedder) {
        (true, _, _) => Some(Missing::Floor),
        (false, Some(blind), _) => Some(Missing::Projector(blind)),
        (false, None, Some(repo)) => Some(Missing::Embedder(repo)),
        (false, None, None) => None,
    }
}

/// Whether the live snapshot says the node has no serveable model.
fn snapshot_has_no_candidate(snap: &ServingSnapshot) -> bool {
    !snap.ready && snap.no_model.is_some()
}

pub struct FloorFetchModule {
    serving_rx: watch::Receiver<ServingSnapshot>,
    system: Arc<SystemResourceMonitor>,
    client: reqwest::Client,
    tracker: Arc<parking_lot::Mutex<RateLimitTracker>>,
    in_flight: Arc<AtomicBool>,
    last_attempt_ms: Arc<AtomicU64>,
    streak: AtomicU32,
    models: Arc<crate::model_registry::live::ModelCatalog>,
    /// Models no projector is published for, as the host answered: not asked again while this core runs.
    sightless: Arc<parking_lot::Mutex<std::collections::HashSet<String>>>,
}

impl FloorFetchModule {
    pub fn new(
        serving_rx: watch::Receiver<ServingSnapshot>,
        system: Arc<SystemResourceMonitor>,
        models: Arc<crate::model_registry::live::ModelCatalog>,
    ) -> Self {
        Self {
            serving_rx,
            system,
            client: reqwest::Client::new(),
            tracker: Arc::new(parking_lot::Mutex::new(RateLimitTracker::default())),
            in_flight: Arc::new(AtomicBool::new(false)),
            last_attempt_ms: Arc::new(AtomicU64::new(0)),
            streak: AtomicU32::new(0),
            models,
            sightless: Arc::default(),
        }
    }

}

#[async_trait]
impl ServiceModule for FloorFetchModule {
    fn config(&self) -> ModuleConfig {
        ModuleConfig {
            name: "floor_fetch",
            priority: ModulePriority::Background,
            command_prefixes: &[],
            event_subscriptions: &[],
            needs_dedicated_thread: false,
            max_concurrency: 1,
            tick_interval: Some(FLOOR_FETCH_TICK),
        }
    }

    async fn initialize(&self, _ctx: &crate::runtime::ModuleContext) -> Result<(), String> {
        Ok(())
    }

    async fn tick(&self) -> Result<(), String> {
        let snap = self.serving_rx.borrow().clone();
        let blind = blind(&snap, &self.models).filter(|blind| !self.sightless.lock().contains(&blind.model));
        let lacking = missing(snapshot_has_no_candidate(&snap), blind, crate::ai::embedding::embedder_to_fetch());
        let Some(lacking) = lacking else {
            self.streak.store(0, Ordering::Relaxed);
            return Ok(());
        };
        let streak = self.streak.fetch_add(1, Ordering::Relaxed).saturating_add(1);

        let now = EpochMs::now().millis();
        let wait_ms = self.tracker.lock().wait_ms(now);
        let cooldown_elapsed =
            now.saturating_sub(self.last_attempt_ms.load(Ordering::Relaxed)) >= FLOOR_FETCH_COOLDOWN.as_millis() as u64;
        let in_flight = self.in_flight.load(Ordering::Relaxed);

        if !should_fetch_floor(streak, in_flight, wait_ms > 0, cooldown_elapsed) {
            continuum_base::probe!(
                class = "provisioning.floor_fetch.holding",
                streak = streak as u64,
                in_flight,
                rate_limit_wait_ms = wait_ms,
                cooldown_elapsed,
                lacking = ?lacking,
                reason = ?snap.degraded_reason,
                "this node lacks a model but a fetch is not warranted this tick"
            );
            return Ok(());
        }

        // Fire the fetch OFF the tick — it is GB and minutes. The in-flight flag is the
        // one-at-a-time guard; the spawned task clears it in a drop guard.
        self.in_flight.store(true, Ordering::Relaxed);
        self.last_attempt_ms.store(now, Ordering::Relaxed);
        let total_memory = self.system.memory().total_bytes;
        let client = self.client.clone();
        let tracker = self.tracker.clone();
        let in_flight = self.in_flight.clone();
        let (models, sightless) = (Arc::clone(&self.models), Arc::clone(&self.sightless));

        tokio::spawn(async move {
            struct Clear(Arc<AtomicBool>);
            impl Drop for Clear {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Relaxed);
                }
            }
            let _clear = Clear(in_flight);
            let from = Source { downloader: continuum_fetch::Downloader::new(client.clone()), client, total_memory, tracker };
            match lacking {
                Missing::Floor => fetch_floor(&from).await,
                Missing::Embedder(repo) => fetch_embedder(&from, repo).await,
                Missing::Projector(blind) => {
                    if fetch_projector(&from, &blind, &models).await == Sight::Unpublished {
                        sightless.lock().insert(blind.model);
                    }
                }
            }
        });
        Ok(())
    }

    async fn handle_command(&self, command: &str, _params: Value) -> Result<CommandResult, String> {
        Err(format!("floor-fetch has no command surface; '{command}' is unknown"))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// What every fetch here needs: the way out, the machine it must fit, and the host's word on when to ask again.
struct Source {
    client: reqwest::Client,
    downloader: continuum_fetch::Downloader,
    total_memory: u64,
    tracker: Arc<parking_lot::Mutex<RateLimitTracker>>,
}

/// Bring the embedding model from `repo` into its own directory, where its row is looked for. It is used from the next
/// time an embedder is resolved: a mind already awake keeps the space her vectors are in until this node restarts.
async fn fetch_embedder(from: &Source, repo: &str) {
    let fetched = match crate::paths::ContinuumLayout::home() {
        Ok(layout) => {
            crate::provisioning::model_catalog::provision_model(
                &from.client,
                &from.downloader,
                repo,
                from.total_memory,
                PowerMode::Comfort,
                &layout.genome_models().join(crate::ai::embedding::CANONICAL_EMBED_MODEL),
                &continuum_fetch::NoopProgress,
            )
            .await
            .map_err(|error| {
                if let ProvisionModelError::Catalog(CatalogError::RateLimited { wait_ms, .. }) = &error {
                    from.tracker.lock().observe_wait_ms(*wait_ms, EpochMs::now().millis());
                }
                error.to_string()
            })
        }
        Err(no_home) => Err(no_home.to_string()),
    };
    continuum_base::probe!(
        class = "provisioning.embedder_fetch",
        repo = repo,
        placed = ?fetched.as_ref().ok(),
        error = ?fetched.as_ref().err(),
        "the embedding model was missing: fetched, or why not"
    );
}

/// How a projector's fetch ended, as the next tick needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sight {
    Placed,
    /// The host answered that none is published: asking again changes nothing.
    Unpublished,
    /// Not this time: asked again after the cooldown.
    Failed,
}

/// Bring the projector of the model that serves, beside its weights under their name, and hand it to the engine, which
/// opens it between two steps. The lane serves all the while.
async fn fetch_projector(from: &Source, blind: &Blind, models: &crate::model_registry::live::ModelCatalog) -> Sight {
    use crate::provisioning::model_catalog::{provision_projector, Placed};
    let Some(dest) = crate::model_registry::artifacts::projector_of(&blind.weights) else { return Sight::Failed };
    let fetched = provision_projector(&from.client, &from.downloader, Placed { repo: &blind.repo, dest }, &continuum_fetch::NoopProgress).await;
    let ended = match &fetched {
        Ok(path) => {
            // charged to its lane first (the row's bytes), then opened by the engine that serves it
            models.attach_local_artifact(&blind.model, blind.weights.clone(), Some(path.clone()));
            crate::inference::in_process_engine::projector_came(&blind.model, path.clone()).await;
            Sight::Placed
        }
        Err(ProvisionModelError::Catalog(CatalogError::NoProjector { .. })) => Sight::Unpublished,
        Err(ProvisionModelError::Catalog(CatalogError::RateLimited { wait_ms, .. })) => {
            from.tracker.lock().observe_wait_ms(*wait_ms, EpochMs::now().millis());
            Sight::Failed
        }
        Err(_) => Sight::Failed,
    };
    continuum_base::probe!(
        class = "provisioning.projector_fetch",
        model = blind.model.as_str(),
        ended = ?ended,
        placed = ?fetched.as_ref().ok(),
        error = ?fetched.as_ref().err().map(ToString::to_string),
        "the model that serves had no projector: her sight was fetched, or why not"
    );
    ended
}

/// Climb the coder ladder top-down, downloading the largest rung that fits (the 1.5B floor
/// on a tiny box), honoring the host's rate-limit headers. `provision_model` is idempotent,
/// so a present file is a cache-hit. Standalone (not a method) so the spawned task owns no
/// `&self`.
async fn fetch_floor(from: &Source) {
    let Source { client, downloader, total_memory, tracker } = from;
    let total_memory = *total_memory;
    let Some(dest_dir) = crate::paths::ContinuumLayout::home().ok().map(|l| l.genome_models()) else {
        continuum_base::probe!(class = "provisioning.floor_fetch.no_home", "no home dir — cannot place a fetched model");
        return;
    };
    let progress = continuum_fetch::NoopProgress;
    let family = ModelFamily::coder();

    continuum_base::probe!(
        class = "provisioning.floor_fetch.started",
        family = family.name,
        rungs = family.ladder.len() as u64,
        total_gb = total_memory / 1_000_000_000,
        "no serveable model — climbing the coder ladder for the fitting floor"
    );

    // Largest first (the ladder is ascending); the first that FITS wins. `NoneFit` = too
    // big for this box, try the next-smaller. `RateLimited` = the host asked us to wait,
    // so stop and honor it (the next tick re-checks after the recorded wait).
    for repo in family.ladder.iter().rev() {
        match crate::provisioning::model_catalog::provision_model(
            client,
            downloader,
            repo,
            total_memory,
            PowerMode::Comfort,
            &dest_dir,
            &progress,
        )
        .await
        {
            Ok(path) => {
                continuum_base::probe!(
                    class = "provisioning.floor_fetch.placed",
                    repo = *repo,
                    path = %path.display(),
                    "floor model placed — serving adopts it on the next reconcile"
                );
                return;
            }
            Err(ProvisionModelError::Catalog(
                crate::provisioning::model_catalog::CatalogError::RateLimited { repo: r, wait_ms },
            )) => {
                // Honor the host's own signal — record it so `should_fetch_floor` sits out
                // the window and we never earn a ban.
                tracker
                    .lock()
                    .observe_wait_ms(wait_ms, EpochMs::now().millis());
                continuum_base::probe!(
                    class = "provisioning.floor_fetch.rate_limited",
                    repo = r.as_str(),
                    wait_ms,
                    "host rate-limited the fetch — honoring its Retry-After, will retry after it elapses"
                );
                return;
            }
            Err(ProvisionModelError::Catalog(
                crate::provisioning::model_catalog::CatalogError::NoneFit { .. },
            )) => {
                continue; // too big for this box — try the next-smaller rung
            }
            Err(e) => {
                continuum_base::probe!(
                    class = "provisioning.floor_fetch.failed",
                    repo = *repo,
                    error = %e,
                    "a ladder rung failed to provision — trying the next"
                );
                continue;
            }
        }
    }
    continuum_base::probe!(
        class = "provisioning.floor_fetch.none_fit",
        family = family.name,
        total_gb = total_memory / 1_000_000_000,
        "no coder rung fits this box — it cannot host a coder (orchestration tier); staying degraded"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::llama_server::{NoModel, Unserved};

    // what this catches (Joel 2026-09-17, the Intel tier down): the module fetches only
    // when the node has held a no-serveable-model state past the debounce, nothing is
    // already fetching, the host has not asked us to wait, and the steady cooldown has
    // elapsed — so a boot transient, an in-flight fetch, an honored Retry-After, or a
    // just-attempted fetch all correctly hold.
    #[test]
    fn the_gate_fetches_only_when_the_node_truly_needs_it_and_the_host_permits() {
        assert!(should_fetch_floor(NO_CANDIDATE_DEBOUNCE, false, false, true));
        assert!(!should_fetch_floor(NO_CANDIDATE_DEBOUNCE - 1, false, false, true), "a boot transient waits out the debounce");
        assert!(!should_fetch_floor(NO_CANDIDATE_DEBOUNCE, true, false, true), "one fetch at a time");
        assert!(!should_fetch_floor(NO_CANDIDATE_DEBOUNCE, false, true, true), "an honored Retry-After holds");
        assert!(!should_fetch_floor(NO_CANDIDATE_DEBOUNCE, false, false, false), "the steady cooldown holds between attempts");
    }

    // what this catches (card 7e2fdf7e): a node serving a model and lacking the embedder fetched nothing, ever.
    #[test]
    fn a_node_that_serves_a_model_still_lacks_its_embedder() {
        let blind = || Some(Blind { model: "m".into(), repo: "org/m".into(), weights: "/m/m.gguf".into() });
        assert_eq!(missing(false, None, Some("org/embedder")), Some(Missing::Embedder("org/embedder")));
        assert_eq!(missing(true, blind(), Some("org/embedder")), Some(Missing::Floor), "a mind first");
        assert_eq!(missing(false, blind(), Some("org/embedder")), blind().map(Missing::Projector), "then her sight");
        assert_eq!(missing(false, None, None), None);
    }

    // what this catches: the fetch trigger reading a sentence again, or firing on a degrade
    // that is not about the node's models (a missing binary, an empty completion).
    #[test]
    fn only_a_node_without_a_model_triggers() {
        let without = ServingSnapshot::unserved(Unserved { no_model: Some(NoModel::NoWeights), reason: String::from("no weights") });
        assert!(snapshot_has_no_candidate(&without));
        assert!(!snapshot_has_no_candidate(&ServingSnapshot::degraded(String::from("no servable model on disk"))), "the sentence decides nothing");
        assert!(!snapshot_has_no_candidate(&ServingSnapshot::empty()));
    }
}
