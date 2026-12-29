//! The embed lane's memory on the resource board: each embedding context's lease, and the lane's
//! standing floor, both in the pool the context resides in and both bounded by what the lane needs.
//!
//! Where a context resides is the backend's placement, never the machine's kind: with any layer
//! offloaded to a GPU it is device memory, otherwise host memory, even on a node with a dedicated
//! card (Joel, 2026-11-10: "It depends on where it's resident"). On unified memory both kinds are
//! views of one pool, so the charge lands on the same bytes either way.
//!
//! The lane's need ([`EmbedNeed`]) is its weights and the context its window allows: a request
//! larger than that is a typed refusal before anything is reserved. The floor keeps serving's plan
//! from taking the slice recall uses every turn (#225): it is [`EmbedResidency`], the whole need,
//! reserved while the embedder is loaded and cleared when it is unloaded, never moved by a lease.
//!
//! Two floors came before it. One was raised to every REQUEST with `fetch_max`, so a 13,547 MiB
//! request (the M5, 2026-11-14 03:35Z) reserved 13.5 GiB for the rest of the process (#5996 ended
//! it). The next fell to the weights between embeds, and the engine's pool took the gap: on the M5
//! (canary 7f875ccfd, -c 551865, 2026-11-14 07:52Z) the embed lane's 186,908,672 and 373,817,344 B
//! leases were refused at 0 available 13 times in 24 minutes, 11 recalls lost.

use std::fmt;
use std::sync::Arc;

use crate::inference::backends::llamacpp::ContextBytes;
use crate::resources::{LeaseError, LeaseGuard, LeaseRequest, ReclaimPolicy, ResourceDaemon, ResourceKind};

/// The embed lane's identity on the resource board: the consumer of its leases and its floors.
pub const EMBED_LANE_CONSUMER_ID: &str = "embed";

/// What the embed lane holds while it embeds, per pool: its loaded weights, and the context its
/// window allows (`backends::llamacpp::EmbedWindow`), the largest any request can allocate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EmbedNeed {
    pub weights: ContextBytes,
    pub context: ContextBytes,
}

/// Why an embedding context was not leased. Each one fails loud: never an allocation that would
/// decode to degenerate zeros.
#[derive(Debug)]
pub(crate) enum EmbedLeaseError {
    /// The request is larger than the context the lane's window allows: a caller that planned past
    /// the window. Refused before anything is reserved.
    Oversized { requested: ContextBytes, need: ContextBytes, texts: usize },
    /// The authority had no room for it, and its next published board still had none.
    Refused { pool: ResourceKind, requested: u64, available: u64 },
    /// The authority had no room for it, and closed while it waited: nothing will publish room.
    AuthorityClosed { pool: ResourceKind, requested: u64, available: u64 },
    /// The authority answered with something other than capacity.
    Ungoverned(LeaseError),
}

impl From<EmbedLeaseError> for crate::ai::embedding::EmbedUnavailable {
    fn from(error: EmbedLeaseError) -> Self {
        match error {
            EmbedLeaseError::Refused { pool, requested, available } => Self::Refused { pool, requested, available },
            other => Self::Failed(other.to_string()),
        }
    }
}

impl fmt::Display for EmbedLeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MIB: u64 = 1024 * 1024;
        match self {
            Self::Oversized { requested, need, texts } => write!(
                f,
                "embed: a {texts}-text request needs a {} MiB device / {} MiB host context, past the lane's window \
                 ({} / {} MiB): plan its texts in windows",
                requested.device / MIB,
                requested.host / MIB,
                need.device / MIB,
                need.host / MIB,
            ),
            Self::Refused { pool, requested, available } => write!(
                f,
                "embed: {pool:?} lease refused twice: {} MiB requested, {} MiB governed-available. Refusing to \
                 allocate an embedding context that would decode to degenerate zeros.",
                requested / MIB,
                available / MIB,
            ),
            Self::AuthorityClosed { pool, requested, available } => write!(
                f,
                "embed: {pool:?} lease refused ({} MiB requested, {} MiB governed-available) and the resource \
                 authority closed while it waited: refusing to embed ungoverned",
                requested / MIB,
                available / MIB,
            ),
            Self::Ungoverned(e) => write!(f, "embed: lease error ({e:?}): refusing to embed ungoverned"),
        }
    }
}

/// The embed lane's resident claim: its whole need (weights plus one window context) reserved in
/// each pool for as long as the embedder is loaded, so no other claim (the engine's pool, #5993's
/// `room_beside_others`) can take the room its next embed uses. The backend holds it; dropping it,
/// when the embedder unloads, clears the floor. Leases are granted inside it and never move it.
pub(crate) struct EmbedResidency {
    need: EmbedNeed,
    daemon: Option<Arc<ResourceDaemon>>,
    _claim: Option<crate::resources::ResidencyGuard<2>>,
}

impl EmbedResidency {
    /// Claim `need` on this process's resource authority; ungoverned (no claim, no lease) on a node
    /// with none, where the backend's own allocation is the only gate.
    pub(crate) fn claim(need: EmbedNeed) -> Self {
        Self::claim_on(ResourceDaemon::global(), need)
    }

    fn claim_on(daemon: Option<Arc<ResourceDaemon>>, need: EmbedNeed) -> Self {
        use crate::resources::ResidentFloor;
        let claim = daemon.as_ref().map(|owner| owner.hold_residency(EMBED_LANE_CONSUMER_ID, [
            ResidentFloor { kind: ResourceKind::Vram, resident: need.weights.device, headroom: need.context.device, fixed: need.weights.device },
            ResidentFloor { kind: ResourceKind::Ram, resident: need.weights.host, headroom: need.context.host, fixed: need.weights.host },
        ]));
        let residency = Self { need, daemon, _claim: claim };
        if residency.daemon.is_some() {
            continuum_base::probe!(
                class = "embed.residency.reserved",
                consumer = EMBED_LANE_CONSUMER_ID,
                weights_device_bytes = need.weights.device,
                weights_host_bytes = need.weights.host,
                window_device_bytes = need.context.device,
                window_host_bytes = need.context.host,
                "embedder reserved its weights and maximum embedding context in their respective pools"
            );
        }
        residency
    }

    /// Lease each pool's part of one embedding context of `texts` texts, inside the resident claim.
    pub(crate) async fn lease(&self, bytes: ContextBytes, texts: usize) -> Result<EmbedLease, EmbedLeaseError> {
        if bytes.device > self.need.context.device || bytes.host > self.need.context.host {
            return Err(EmbedLeaseError::Oversized { requested: bytes, need: self.need.context, texts });
        }
        let Some(daemon) = &self.daemon else { return Ok(EmbedLease { _guards: Vec::new() }) };
        let mut guards = Vec::with_capacity(2);
        for (pool, part) in [(ResourceKind::Vram, bytes.device), (ResourceKind::Ram, bytes.host)] {
            if part == 0 {
                continue;
            }
            // A refusal returns here; a pool already granted is released as `guards` drops.
            guards.push(lease_part(daemon, pool, part, texts).await?);
        }
        Ok(EmbedLease { _guards: guards })
    }
}

/// One embedding context's leases, held as custody until the context is gone.
pub(crate) struct EmbedLease {
    _guards: Vec<LeaseGuard>,
}

/// What the resource authority answered a refused lease's wait with. Only the authority decides
/// it; no elapsed time does (CONTINUUM-ENGINE.md, RTOS rule 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoomOutcome {
    /// The authority's board covers the need: `available` governed bytes for this consumer. The
    /// one outcome a second attempt runs on.
    Published { available: u64 },
    /// The authority's next published board still falls short: its answer is no. Terminal.
    StillShort { available: u64 },
    /// The authority's publisher is gone: nothing will ever publish room again. Terminal.
    AuthorityClosed,
}

/// The authority's answer to a refused lease: its current board if that already covers the need
/// (room published between the refusal and this call), else its NEXT publication, read for room
/// (`room` measures it: `available`, and whether it covers), or its closure. While the authority
/// publishes nothing this stays pending: the caller's own bound (her act) ends it, never a timer.
async fn await_room<T>(changes: &mut tokio::sync::watch::Receiver<T>, mut room: impl FnMut() -> (u64, bool)) -> RoomOutcome {
    // Read OUTSIDE any borrow of the board: the authority publishes while holding its governor
    // lock, which `room` takes.
    if let (available, true) = room() {
        return RoomOutcome::Published { available };
    }
    if changes.changed().await.is_err() {
        return RoomOutcome::AuthorityClosed;
    }
    match room() {
        (available, true) => RoomOutcome::Published { available },
        (available, false) => RoomOutcome::StillShort { available },
    }
}

/// One pool's lease. Refused, it waits for the authority's answer ([`await_room`]) and tries once
/// more only on published room; a still-short board or a closed authority is a typed refusal.
async fn lease_part(daemon: &Arc<ResourceDaemon>, pool: ResourceKind, bytes: u64, texts: usize) -> Result<LeaseGuard, EmbedLeaseError> {
    // derived-or-floor: a SIGKILL backstop only; the RAII guard frees the bytes on drop, and an
    // embedding finishes in under a second, so the TTL never decides a live lease.
    const LEASE_TTL_MS: u64 = 60_000;
    let request = LeaseRequest {
        consumer_id: EMBED_LANE_CONSUMER_ID.to_string(),
        kind: pool,
        bytes,
        ttl_ms: LEASE_TTL_MS,
        reclaim_policy: ReclaimPolicy::Pinned,
    };
    // Subscribed BEFORE the first attempt, so a release between its refusal and the wait below is
    // a change the wait still sees.
    let mut changes = daemon.subscribe();
    // Seen as of now: the authority hands out a clone of its stored receiver, which would count
    // every board since its start as new, and the wait would answer from a stale one.
    drop(changes.borrow_and_update());
    let attempt = |attempt: u8| match daemon.acquire_guarded(&request) {
        Ok(guard) => {
            continuum_base::probe!(
                class = "embed.vram.leased",
                consumer = EMBED_LANE_CONSUMER_ID,
                pool = ?pool,
                bytes = bytes,
                texts = texts,
                retried = (attempt > 0),
                "embedding lane leased its context in the pool it resides in"
            );
            Ok(Ok(guard))
        }
        Err(LeaseError::InsufficientCapacity { available, .. }) => {
            continuum_base::probe!(
                class = "embed.vram.refused",
                pool = ?pool,
                requested = bytes,
                available = available,
                attempt = attempt,
                "embedding lease refused: failing loud, never emitting degenerate zeros"
            );
            Ok(Err(available))
        }
        Err(e) => Err(EmbedLeaseError::Ungoverned(e)),
    };
    let refused_at = match attempt(0)? {
        Ok(guard) => return Ok(guard),
        Err(available) => available,
    };
    let waited = std::time::Instant::now();
    let outcome = await_room(&mut changes, || {
        let available = daemon.available_for(EMBED_LANE_CONSUMER_ID, pool);
        (available, available >= bytes)
    })
    .await;
    continuum_base::probe!(
        class = "embed.vram.room_wait",
        pool = ?pool,
        requested = bytes,
        refused_at = refused_at,
        outcome = ?outcome,
        waited_ms = waited.elapsed().as_millis() as u64,
        "a refused embedding lease waited on the authority's own answer"
    );
    match outcome {
        RoomOutcome::Published { .. } => attempt(1)?.map_err(|available| EmbedLeaseError::Refused { pool, requested: bytes, available }),
        RoomOutcome::StillShort { available } => Err(EmbedLeaseError::Refused { pool, requested: bytes, available }),
        RoomOutcome::AuthorityClosed => Err(EmbedLeaseError::AuthorityClosed { pool, requested: bytes, available: refused_at }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::{CapacitySource, DaemonConfig, MockCapacitySource};

    #[test]
    fn only_capacity_refusal_carries_a_waitable_embedding_request() {
        use crate::ai::embedding::EmbedUnavailable;
        for pool in [ResourceKind::Vram, ResourceKind::Ram] {
            let refusal = EmbedLeaseError::Refused { pool, requested: 352_387_328, available: 150_942_310 };
            assert_eq!(EmbedUnavailable::from(refusal), EmbedUnavailable::Refused { pool, requested: 352_387_328, available: 150_942_310 });
            let closed = EmbedLeaseError::AuthorityClosed { pool, requested: 352_387_328, available: 150_942_310 };
            assert!(matches!(EmbedUnavailable::from(closed), EmbedUnavailable::Failed(_)));
        }
    }

    // what this catches (timer audit row H17, 2026-11-14): a refused embed lease slept a fixed 2 s
    // ("one governor tick") before its one retry, so every recall that met a transient over-commit
    // paid the sleep even when the room came back at once. On a paused clock, the release that makes
    // room must admit the waiting lease at that very instant.
    #[tokio::test(start_paused = true)]
    async fn a_refused_embed_lease_is_granted_by_the_release_that_makes_room() {
        let source = Arc::new(MockCapacitySource::new(ResourceKind::Vram, 100));
        // A day between the authority's ticks, and its first tick published before anything is leased:
        // the waiting lease's next publication is then the release, never a tick (whose answer, still
        // short, is a refusal by design).
        let config = DaemonConfig { tick_interval: std::time::Duration::from_secs(24 * 3600), ..DaemonConfig::default() };
        let daemon = ResourceDaemon::start(vec![Arc::clone(&source) as Arc<dyn CapacitySource>], vec![], config);
        let mut board = daemon.subscribe();
        drop(board.borrow_and_update());
        board.changed().await.expect("test: the authority's tick publishes");
        let serving = LeaseRequest {
            consumer_id: "serving".to_string(),
            kind: ResourceKind::Vram,
            bytes: 60,
            ttl_ms: u64::MAX,
            reclaim_policy: ReclaimPolicy::Pinned,
        };
        let held = daemon.acquire_guarded(&serving).expect("test: serving leases 60 of 100");
        let waiting = tokio::spawn({
            let daemon = Arc::clone(&daemon);
            async move { lease_part(&daemon, ResourceKind::Vram, 50, 1).await }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished(), "50 bytes do not fit in the 40 free");
        let released_at = tokio::time::Instant::now();
        drop(held);
        // The bound only turns a missed wake into a failure instead of a hang.
        let leased = tokio::time::timeout(std::time::Duration::from_secs(60), waiting)
            .await
            .expect("test: the release wakes the lease")
            .expect("test: join");
        assert!(leased.is_ok(), "the room the release made is leased: {:?}", leased.err());
        assert_eq!(released_at.elapsed(), std::time::Duration::ZERO, "granted by the release itself, never a timer");
    }

    // The M5's receipts (canary 958ea3056 and 7f875ccfd, 2026-11-14): device 55,662,788,608 B
    // (`serving.vram_ceiling_prior.seeded`), the embed lane's 186,908,672 B context
    // (`embed.vram.refused`), its 14,205,059,072 B request beside 13,915,160,576 B (03:35Z).
    const DEVICE: u64 = 55_662_788_608;
    const CONTEXT: u64 = 186_908_672;
    const OVERSIZED: u64 = 14_205_059_072;
    const WEIGHTS: u64 = 639_150_592; // Qwen3-Embedding-0.6B Q8_0, ~0.6 GiB
    const WINDOW_CONTEXT: u64 = 1_495_269_376; // what a 2,048-token window allocates on the device

    fn device_need() -> EmbedNeed {
        EmbedNeed { weights: ContextBytes { device: WEIGHTS, host: 0 }, context: ContextBytes { device: WINDOW_CONTEXT, host: 0 } }
    }

    /// The embed lane's claim as serving's boot sizing sees it (`room_beside_others`).
    fn embed_claim(daemon: &ResourceDaemon) -> u64 {
        DEVICE - daemon.room_beside_others("serving", ResourceKind::Vram)
    }

    // BigMama's loaded weights and a training request competing with an unused embed window.
    #[tokio::test(start_paused = true)]
    async fn resident_weights_leave_only_the_unused_window_reserved() {
        let capacity = 34_190_917_632;
        let used = 33_542_897_664;
        let source = Arc::new(MockCapacitySource::new(ResourceKind::Vram, capacity));
        source.set_used(used);
        let daemon = ResourceDaemon::start(vec![source as Arc<dyn CapacitySource>], vec![], DaemonConfig::default());
        let need = EmbedNeed {
            weights: ContextBytes { device: 633_205_120, host: 0 },
            context: ContextBytes { device: 352_370_816, host: 0 },
        };
        let first = EmbedResidency::claim_on(Some(Arc::clone(&daemon)), need);
        let second = EmbedResidency::claim_on(Some(Arc::clone(&daemon)), need);
        assert_eq!(daemon.available_for("training", ResourceKind::Vram), 0);
        drop(first);
        let free = daemon.available_for("training", ResourceKind::Vram);
        assert!(free >= 12_058_624 && free <= capacity - used - need.context.device);
        drop(second);
        assert!(daemon.available_for("training", ResourceKind::Vram) > free);
    }
    /// The engine sized into everything the board lets it have.
    fn engine_fills(daemon: &Arc<ResourceDaemon>) -> LeaseGuard {
        let serving = LeaseRequest {
            consumer_id: "serving".to_string(),
            kind: ResourceKind::Vram,
            bytes: daemon.available_for("serving", ResourceKind::Vram),
            ttl_ms: u64::MAX,
            reclaim_policy: ReclaimPolicy::Pinned,
        };
        daemon.acquire_guarded(&serving).expect("test: serving takes every byte it may")
    }

    // what this catches (the M5, canary 7f875ccfd, 2026-11-14 07:52-08:16Z, engine -c 551865): a
    // floor that fell to the weights between embeds. The engine's pool took the idle context's room
    // and the next 186,908,672 B lease was refused at 0 available (13 refusals, 11 recalls lost). The
    // resident claim holds the whole need through the idle gap: with the engine sized to fill the
    // room, an embed after the gap is granted, up to the widest window, and the claim never moves.
    #[tokio::test(start_paused = true)]
    async fn an_embed_after_an_idle_gap_is_granted_beside_an_engine_that_fills_the_room() {
        let source = Arc::new(MockCapacitySource::new(ResourceKind::Vram, DEVICE));
        let daemon = ResourceDaemon::start(vec![Arc::clone(&source) as Arc<dyn CapacitySource>], vec![], DaemonConfig::default());
        let residency = EmbedResidency::claim_on(Some(Arc::clone(&daemon)), device_need());
        assert_eq!(embed_claim(&daemon), WEIGHTS + WINDOW_CONTEXT, "resident: weights plus one window context");
        let _engine = engine_fills(&daemon);
        let first = residency.lease(ContextBytes { device: CONTEXT, host: 0 }, 1).await.expect("test: the first embed");
        drop(first); // the idle gap
        assert_eq!(embed_claim(&daemon), WEIGHTS + WINDOW_CONTEXT, "the idle gap keeps the whole need");
        let after = residency.lease(ContextBytes { device: CONTEXT, host: 0 }, 1).await;
        assert!(after.is_ok(), "the embed after the gap is granted: {:?}", after.err());
        drop(after);
        let widest = residency.lease(device_need().context, 4).await;
        assert!(widest.is_ok(), "the widest window fits its own claim: {:?}", widest.err());
        const ENGINE_AT_661_410: u64 = 38_300_000_000; // dyno 14
        assert!(ENGINE_AT_661_410 + embed_claim(&daemon) < DEVICE, "the whole need fits beside the engine");
    }

    // what this catches (dyno, the M5's 03:35Z receipts): a floor moved by a request. A request past
    // the window's context is a typed refusal before any reservation; a capacity refusal (an engine
    // sized before the embedder loaded) leaves the claim where it was.
    #[tokio::test(start_paused = true)]
    async fn a_refused_request_leaves_the_floor_unchanged() {
        let source = Arc::new(MockCapacitySource::new(ResourceKind::Vram, DEVICE));
        let daemon = ResourceDaemon::start(vec![Arc::clone(&source) as Arc<dyn CapacitySource>], vec![], DaemonConfig::default());
        let _engine = engine_fills(&daemon);
        let residency = EmbedResidency::claim_on(Some(Arc::clone(&daemon)), device_need());
        let floor = embed_claim(&daemon);
        assert_eq!(floor, WEIGHTS + WINDOW_CONTEXT);
        let oversized = residency.lease(ContextBytes { device: OVERSIZED, host: 0 }, 1).await;
        assert!(matches!(oversized, Err(EmbedLeaseError::Oversized { .. })), "past the window: {:?}", oversized.err());
        assert_eq!(embed_claim(&daemon), floor, "an oversized request never reserves");
        let refused = residency.lease(ContextBytes { device: CONTEXT, host: 0 }, 1).await;
        assert!(refused.is_err(), "the engine took the device before the embedder loaded");
        assert_eq!(embed_claim(&daemon), floor, "a refusal never moves the claim");
    }

    /// The M5's host as `resources/board` and `vm_stat` read it at 16:12Z on 2026-12-22 (trial 949867bc44,
    /// Qwen4-35B-A3B): 64 GiB of RAM, Metal's 55,662,788,608 B working-set hint, and `free` as a scripted
    /// reading so a test moves the host from boot to the moment of the refusals.
    struct M5Host(Arc<std::sync::atomic::AtomicU64>);

    impl crate::resources::capacity::HostMemoryReader for M5Host {
        fn total_bytes(&self) -> u64 {
            68_719_476_736
        }
        fn frame(&self) -> Option<crate::system_resources::memory_pressure::HostFrame> {
            Some(crate::system_resources::memory_pressure::HostFrame {
                free: self.0.load(std::sync::atomic::Ordering::SeqCst),
                ours: crate::resources::Reading::Unavailable,
                observed: crate::resources::Observed::now(),
            })
        }
    }

    /// One reading of the M5's `resources/board` while embeds were refused, with what the learning seat
    /// held then. Replayed on the scripted unified host by [`M5Reading::replay`].
    struct M5Reading {
        /// `physicalUsedBytes`, both kinds (one pool).
        used: u64,
        /// The core's attribution per kind: (resident, fixed).
        core_vram: (u64, u64),
        core_ram: (u64, u64),
        /// The seat's weights and optimizer on the device, and its whole host part (its workspaces' host
        /// portions included): charged in every arm, the arms differ only in the device workspace.
        seat_optimizer_vram: u64,
        seat_ram: u64,
        /// The refused embed request.
        ask: u64,
    }

    const TOTAL: u64 = 68_719_476_736;
    const AT_BOOT_USED: u64 = 40_000_000_000; // before the core's KV and the seat's restore landed
    const SEAT: &str = "learning:75ece751:code/owner";

    /// The board of one reading with the seat booking a given device workspace: the authority, the
    /// embedder's floor claimed after the seat (lazily, on its first embed, as on the node), and the host.
    struct Replayed {
        daemon: Arc<ResourceDaemon>,
        residency: EmbedResidency,
        free: Arc<std::sync::atomic::AtomicU64>,
        tick: std::time::Duration,
        ask: u64,
        _held: (crate::resources::ResidencyGuard<2>, Vec<LeaseGuard>),
    }

    impl M5Reading {
        fn seat(kind: ResourceKind, bytes: u64) -> LeaseRequest {
            LeaseRequest { consumer_id: SEAT.into(), kind, bytes, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Pinned }
        }

        /// Boot with the seat booking `workspace` device bytes (0: none), then the host as the reading has it.
        async fn replay(&self, workspace: u64) -> Replayed {
            use crate::resources::ResidentFloor;
            let need = EmbedNeed {
                weights: ContextBytes { device: 633_205_056, host: 165_015_872 },
                context: ContextBytes { device: 352_387_328, host: 33_640_704 },
            };
            let free = Arc::new(std::sync::atomic::AtomicU64::new(TOTAL - AT_BOOT_USED));
            let host = Arc::new(crate::resources::capacity::UnifiedMemoryPool::new(M5Host(Arc::clone(&free)), DEVICE));
            let config = DaemonConfig { tick_interval: std::time::Duration::from_secs(24 * 3600), ..DaemonConfig::default() };
            let daemon = ResourceDaemon::start(host.views(), vec![], config);
            let core = daemon.hold_residency("core", [
                ResidentFloor { kind: ResourceKind::Vram, resident: self.core_vram.0, headroom: 0, fixed: self.core_vram.1 },
                ResidentFloor { kind: ResourceKind::Ram, resident: self.core_ram.0, headroom: 0, fixed: self.core_ram.1 },
            ]);
            let mut seat = vec![
                daemon.acquire_guarded(&Self::seat(ResourceKind::Vram, self.seat_optimizer_vram)).expect("test: the seat's optimizer at boot"),
                daemon.acquire_guarded(&Self::seat(ResourceKind::Ram, self.seat_ram)).expect("test: the seat's host part at boot"),
            ];
            if workspace > 0 {
                seat.push(daemon.acquire_guarded(&Self::seat(ResourceKind::Vram, workspace)).expect("test: the booked workspace at boot"));
            }
            let residency = EmbedResidency::claim_on(Some(Arc::clone(&daemon)), need);
            let replayed = Replayed { daemon, residency, free, tick: config.tick_interval, ask: self.ask, _held: (core, seat) };
            replayed.host_at(self.used).await;
            replayed
        }
    }

    impl Replayed {
        /// Move the host to `used` bytes and let the authority's next tick publish it.
        async fn host_at(&self, used: u64) {
            self.free.store(TOTAL - used, std::sync::atomic::Ordering::SeqCst);
            let mut board = self.daemon.subscribe();
            drop(board.borrow_and_update());
            tokio::time::advance(self.tick).await;
            board.changed().await.expect("test: the authority's tick publishes the new host reading");
        }

        fn ceiling(&self) -> Option<u64> {
            self.daemon.board().kinds.iter().find(|k| k.kind == ResourceKind::Ram).map(|k| k.ceiling_bytes)
        }

        async fn embed(&self) -> Result<EmbedLease, EmbedLeaseError> {
            self.residency.lease(ContextBytes { device: self.ask, host: 0 }, 1).await
        }
    }

    // what this catches (the M5, trial 949867bc44, 2026-12-22 14:22-16:12Z): 2,205 of 3,568 recall embeds
    // refused at 0 available, each a recall with no relevance. Aiko's learning seat restored at boot
    // (14:22:06.7Z) and leased its optimizer plus a 10,148,517,624 B `:workspace` pinned for the seat's
    // life, measured as the walk's shared compute growth, not bytes it holds. The embedder claimed its
    // floor later (lazily, on its first embed), so the floor met a pool already spent. The board then read
    // physical 60,348,989,440 B on one pool, ceiling 9,798,604,704 B, the seat's 10,181,285,688 B granted
    // over it, and every 39-44 MiB embed lease refused. Booking only what the seat holds leaves the embed
    // its room on the same physical reading; physical exhaustion still refuses it.
    #[tokio::test(start_paused = true)]
    async fn a_seats_booked_workspace_starves_the_embedder_on_one_unified_pool() {
        let reading = M5Reading {
            used: 60_348_989_440,
            core_vram: (22_130_086_560, 20_826_231_296),
            core_ram: (12_184_864_512, 12_060_602_368),
            seat_optimizer_vram: 2 * (4_096_000 + 12_288_032), // two genes' weights and optimizer
            seat_ram: 32 + 889_925_056 + 32 + 132_521_984,
            ask: 44_458_720, // the most frequent refused request
        };
        // as the M5 ran: the workspace booked for the seat's life
        let booked = reading.replay(10_148_517_624).await;
        assert_eq!(booked.ceiling(), Some(9_798_604_704), "the fixture reproduces the M5 board's ceiling");
        let refused = booked.embed().await;
        assert!(matches!(refused, Err(EmbedLeaseError::Refused { .. })), "a booked workspace spends the pool: {:?}", refused.err());
        drop(booked);

        // the same host, the seat booking only what it holds: the embed is granted inside its floor
        let holding = reading.replay(0).await;
        let held = holding.embed().await;
        assert!(held.is_ok(), "the seat books what it holds, the embed fits: {:?}", held.err());
        drop(held);

        // physical exhaustion still refuses: the host itself left with less than the request
        holding.host_at(TOTAL - reading.ask / 2).await;
        let exhausted = holding.embed().await;
        assert!(matches!(exhausted, Err(EmbedLeaseError::Refused { .. })), "no physical room is no room: {:?}", exhausted.err());
    }

    // what this catches (the M5 a boot later, build 3ab7ea5a14, 2026-12-23 12:54-16:42Z, card 713c22af): the
    // same seat, 1,415 embed leases refused against 148 granted. At boot+8,096 s one reply's graph QUOTED
    // 82,447,112,480 B of shared compute in a buffer that HELD 4,379,074,848 B, while the seat's lease was
    // the 10,148,517,624 B booked at boot (`learning.workspace.grew`); from that minute every embed was
    // refused (0 granted, 348 refused), the board reading physical 60,464,988,160 B, ceiling
    // 13,236,992,384 B, 10,164,901,656 B granted on the device. Three numbers, three different things: the
    // quote is a graph's ask and can never be a lease on this host; the booking refuses a 45,601,888 B
    // embed; charging what the buffer holds leaves the embed its room on the same physical reading.
    #[tokio::test(start_paused = true)]
    async fn a_workspace_quote_a_booking_and_what_the_buffer_holds_are_three_charges() {
        const QUOTED: u64 = 82_447_112_480;
        const BOOKED: u64 = 10_148_517_624;
        const HELD: u64 = 4_379_074_848;
        let reading = M5Reading {
            used: 60_464_988_160,
            core_vram: (25_622_969_536, 20_826_231_296),
            core_ram: (12_246_367_936, 12_060_602_368),
            seat_optimizer_vram: 4_096_000 + 12_288_032, // one gene's weights and optimizer
            seat_ram: 32 + 889_925_056,
            ask: 45_601_888,
        };
        let booked = reading.replay(BOOKED).await;
        assert_eq!(booked.ceiling(), Some(13_236_992_384), "the fixture reproduces the M5 board's ceiling");
        let refused = booked.embed().await;
        assert!(matches!(refused, Err(EmbedLeaseError::Refused { available: 0, .. })), "the booking spends the pool: {:?}", refused.err());
        let quote = booked.daemon.acquire_guarded(&M5Reading::seat(ResourceKind::Vram, QUOTED));
        assert!(matches!(quote, Err(LeaseError::InsufficientCapacity { .. })), "a graph's quote is never a lease on a 64 GiB host");
        drop(booked);

        let holding = reading.replay(HELD).await;
        assert_eq!(holding.ceiling(), Some(13_236_992_384), "the same physical reading");
        let granted = holding.embed().await;
        assert!(granted.is_ok(), "charged what the buffer holds, the embed fits: {:?}", granted.err());
    }

    // what this catches: a claim held past the embedder's life (nothing holds what it isn't using).
    // Unloading the embedder clears its floor; a release of a lease does not.
    #[tokio::test(start_paused = true)]
    async fn unloading_the_embedder_clears_its_floor() {
        let source = Arc::new(MockCapacitySource::new(ResourceKind::Vram, DEVICE));
        let daemon = ResourceDaemon::start(vec![Arc::clone(&source) as Arc<dyn CapacitySource>], vec![], DaemonConfig::default());
        let residency = EmbedResidency::claim_on(Some(Arc::clone(&daemon)), device_need());
        drop(residency.lease(ContextBytes { device: CONTEXT, host: 0 }, 1).await.expect("test: granted"));
        assert_eq!(embed_claim(&daemon), WEIGHTS + WINDOW_CONTEXT, "a release does not lower it");
        drop(residency);
        assert_eq!(embed_claim(&daemon), 0, "unloaded: no claim");
    }

    // what this catches (Codex on #5991): the wait advanced the lease on elapsed time (a timeout
    // whose expiry still ran the second attempt) and read the authority's closure as "published".
    // Closure is terminal and never room; a silent authority keeps the wait pending however long
    // the clock runs; the next publication answers, with room or without it.
    #[tokio::test(start_paused = true)]
    async fn the_room_wait_answers_only_the_authoritys_publication_or_its_closure() {
        let short = || (40, false);

        let (authority, mut changes) = tokio::sync::watch::channel(());
        drop(authority);
        assert_eq!(await_room(&mut changes, short).await, RoomOutcome::AuthorityClosed, "a closed authority is terminal, never room");

        let (authority, mut changes) = tokio::sync::watch::channel(());
        let silent = await_room(&mut changes, short);
        tokio::pin!(silent);
        assert!(futures::poll!(silent.as_mut()).is_pending());
        tokio::time::advance(std::time::Duration::from_secs(3600)).await;
        assert!(futures::poll!(silent.as_mut()).is_pending(), "a silent authority: no elapsed time answers for it");
        authority.send_replace(());
        assert_eq!(silent.await, RoomOutcome::StillShort { available: 40 }, "its next board, still short, is its answer");

        let room = std::sync::atomic::AtomicU64::new(40);
        let reads = || {
            let available = room.load(std::sync::atomic::Ordering::SeqCst);
            (available, available >= 50)
        };
        let mut changes = authority.subscribe();
        let waiting = await_room(&mut changes, reads);
        tokio::pin!(waiting);
        assert!(futures::poll!(waiting.as_mut()).is_pending());
        room.store(70, std::sync::atomic::Ordering::SeqCst);
        authority.send_replace(());
        assert_eq!(waiting.await, RoomOutcome::Published { available: 70 }, "the publication with room answers, with its measure");
    }
}
