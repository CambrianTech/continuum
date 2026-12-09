//! Training leases share the resource authority used by live serving: an engine concern
//! (the lease and the serving gate it reads under), so the genome's trainers and the forge
//! both admit through it here.
use crate::inference::serving_lifecycle::{Admission, GateRefusal};
use crate::resources::{
    LeaseError, LeaseGuard, LeaseRequest, ReclaimPolicy, ResourceDaemon, ResourceKind,
};

/// A training lease of `bytes` in `kind`: the memory the lane it trains in holds its weights
/// in (a GPU lane's VRAM, a CPU lane's host RAM).
pub fn request(consumer: &str, kind: ResourceKind, bytes: u64) -> LeaseRequest {
    LeaseRequest {
        consumer_id: consumer.to_owned(),
        kind,
        bytes,
        ttl_ms: u64::MAX,
        reclaim_policy: ReclaimPolicy::Pinned,
    }
}

/// Why a training lease is not granted on this attempt, and what to wait for before the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrainingWait {
    /// The serving lifecycle refuses admission now (a boot or relaunch window, a core handoff).
    Serving(GateRefusal),
    /// Governed capacity in `kind` is short for `consumer`: resumable once that much is free.
    Capacity {
        consumer: String,
        kind: ResourceKind,
        needed: u64,
        available: u64,
    },
}

impl std::fmt::Display for TrainingWait {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Serving(refusal) => write!(
                f,
                "the serving lifecycle refuses training admission now ({})",
                refusal.name()
            ),
            Self::Capacity {
                consumer,
                kind,
                needed,
                available,
            } => write!(
                f,
                "{consumer}: {available} of {needed} governed {kind:?} bytes are free"
            ),
        }
    }
}

/// One training lease attempt under the serving lifecycle gate, never waiting: a caller holding a
/// mind's serving resources (her act gate, a lane, a slot) tries here, and on a [`TrainingWait`]
/// lets them all go and ends its pass; its next pass asks again (#5925). Same authority, same
/// gate, no capacity made up.
pub fn try_training_memory(
    daemon: &std::sync::Arc<ResourceDaemon>,
    admission: Admission<'_>,
    consumer: &str,
    kind: ResourceKind,
    bytes: u64,
) -> Result<Result<LeaseGuard, TrainingWait>, String> {
    if bytes == 0 {
        return Err("training memory requirement must be measured before admission".into());
    }
    let decided = match admission {
        Admission::Free(gate) => gate.hold_for_admission().map(Some),
        Admission::Within(gate, operation) => gate.admit_within(operation).map(|()| None),
    };
    let hold = match decided {
        Ok(hold) => hold,
        Err(refusal) => return Ok(Err(TrainingWait::Serving(refusal))),
    };
    // a step runs long on this grant: decide it on physical use measured now, not the last tick's sample
    let attempt = daemon.acquire_measured_now(&request(consumer, kind, bytes));
    drop(hold);
    match attempt {
        Ok(guard) => Ok(Ok(guard)),
        Err(LeaseError::InsufficientCapacity { available, .. }) => {
            continuum_base::probe!(
                class = "training.admission.waiting",
                consumer = consumer,
                footprint_bytes = bytes,
                available_bytes = available,
                "a training lease waits for governed capacity, holding no serving resource"
            );
            Ok(Err(TrainingWait::Capacity {
                consumer: consumer.to_owned(),
                kind,
                needed: bytes,
                available,
            }))
        }
        Err(error) => Err(format!("training memory admission failed: {error:?}")),
    }
}

/// Ask the authority for `bytes` of `kind` for `consumer`: granted now, or waiting as a ticket the caller
/// keeps until a release grants it (never refused for pressure, only past what the memory could ever
/// hold). The serving gate is not held while waiting; what is granted is spent through [`try_carve`],
/// which checks it.
pub fn ask_training_memory(
    daemon: &std::sync::Arc<ResourceDaemon>,
    consumer: &str,
    kind: ResourceKind,
    bytes: u64,
) -> Result<crate::resources::Ask, LeaseError> {
    daemon.ask(&request(consumer, kind, bytes))
}

/// [`try_training_memory`], spent from `reserve` (a granted ask its owner keeps) instead of asked for:
/// the bytes move from the reserve to the new lease in one transition. A serving gate that refuses now
/// leaves the reserve as it was, for the caller to try again or let go.
pub fn try_carve(
    daemon: &std::sync::Arc<ResourceDaemon>,
    admission: Admission<'_>,
    stage: Carve<'_>,
) -> Result<Result<LeaseGuard, TrainingWait>, crate::resources::CarveError> {
    let Carve {
        reserve,
        consumer,
        bytes,
    } = stage;
    let decided = match admission {
        Admission::Free(gate) => gate.hold_for_admission().map(Some),
        Admission::Within(gate, operation) => gate.admit_within(operation).map(|()| None),
    };
    let hold = match decided {
        Ok(hold) => hold,
        Err(refusal) => return Ok(Err(TrainingWait::Serving(refusal))),
    };
    let Some(kind) = reserve.kind() else {
        return Err(LeaseError::MissingLease {
            lease_id: reserve.lease_id().to_owned(),
        }
        .into());
    };
    let carved = daemon.carve(reserve, &request(consumer, kind, bytes));
    drop(hold);
    carved.map(Ok)
}

/// A stage to spend from a reserve: `bytes` of it, as `consumer`'s own lease.
pub struct Carve<'a> {
    pub reserve: &'a LeaseGuard,
    pub consumer: &'a str,
    pub bytes: u64,
}

/// The caller retains this guard through child exit/reap. This non-expiring, pinned lease cannot be
/// reclaimed while the child runs: the lifetime of the process, not a timer, owns release.
pub fn acquire_training_memory(
    consumer: &str,
    kind: ResourceKind,
    bytes: u64,
) -> Result<LeaseGuard, String> {
    if bytes == 0 {
        return Err("training memory requirement must be measured before admission".into());
    }
    let daemon =
        ResourceDaemon::global().ok_or("training requires the resource governor to be running")?;
    let guard = daemon
        .acquire_guarded(&request(consumer, kind, bytes))
        .map_err(|error| format!("training memory admission refused: {error:?}"))?;
    continuum_base::probe!(
        class = "training.admission",
        consumer = consumer,
        footprint_bytes = bytes,
        "governor granted a training lease"
    );
    Ok(guard)
}
