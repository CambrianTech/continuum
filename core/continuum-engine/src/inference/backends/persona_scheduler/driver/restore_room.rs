//! The room a restore takes while it runs (UNIFIED-PAGING.md, "Restore is on demand for every stream", bytes).
//!
//! A preserved stream's stored bytes are already on the one authority: her files live in the disk class
//! `persona-blocks`, which the reporter weighs whether or not she is mapped. What a restore ADDS is not, until it
//! lands: the pages a clone of her file diverges by, a grown stream's fresh destination beside its source, and the
//! host pages a growth reads through both mappings. Those are one grant here, taken on the driver before her job is
//! dispatched and travelling with it, so it stands across every hop of the restore and is let go only when the
//! worker's own answer is dropped; a restore cancelled while its worker still runs keeps its room until then.
//!
//! No room is a fact about the node, never about her entry: the caller keeps her in line and looks again when the
//! authority says what is free changed ([`FreeWake`], always watching, so a change between a refusal and the next
//! look is never missed).

use std::sync::Arc;

use continuum_flow::dataflow::{OwnerId, Snapshot};
use continuum_flow::Qos;
use continuum_sage::component::{node, start, Component, Ctx, Key, Running, Wiring};
use continuum_types::volume::Volume;

use crate::resources::lease::{LeaseError, LeaseRequest, ReclaimPolicy};
use crate::resources::{Free, LeaseGuard, ResourceDaemon, ResourceKind, FREE};

/// The restores' identity on the resource board.
pub const RESTORE_CONSUMER_ID: &str = "persona-restore";

/// What one restore adds while it runs, beyond the stored bytes the disk class already weighs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Adds {
    /// New bytes on the store's volume: a clone's divergence at most, or a grown stream's destination.
    pub disk: u64,
    /// Host pages read before she binds: a growth's occupied runs in both mappings. A direct restore reads none.
    pub host: u64,
}

/// The grants one restore runs under. Dropped, they return to the board.
#[derive(Default)]
pub(super) struct Held {
    _disk: Option<LeaseGuard>,
    _host: Option<LeaseGuard>,
}

/// Why a restore has no room now.
#[derive(Debug, thiserror::Error)]
pub(super) enum NoRoom {
    /// The node is short: her entry stands, and she is looked at again when what is free changes.
    #[error("the node has {available} bytes of {kind:?} for a restore that adds {requested}")]
    Short { kind: ResourceKind, requested: u64, available: u64 },
    /// The board refused the lease for a reason that is not capacity.
    #[error("the resource board refused a restore's lease: {0:?}")]
    Board(LeaseError),
}

impl From<LeaseError> for NoRoom {
    fn from(refused: LeaseError) -> Self {
        match refused {
            LeaseError::InsufficientCapacity { kind, requested, available } => Self::Short { kind, requested, available },
            other => Self::Board(other),
        }
    }
}

/// What wakes the engine's queue when the board's free bytes change.
pub(super) type Wake = Box<dyn Fn() -> bool + Send>;

/// The part that hears the board and wakes the engine's queue: a watch, so many changes before it runs are one wake.
pub(super) struct FreeWake {
    wake: Wake,
}

pub(super) struct FreeSaid;

impl From<Snapshot<Free>> for FreeSaid {
    fn from(_: Snapshot<Free>) -> Self {
        Self
    }
}

impl Component for FreeWake {
    type Input = FreeSaid;
    const NAME: &'static str = "persona-restore-room-wake";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Free>(FREE, Key::ONE);
    }

    async fn handle(&mut self, _: FreeSaid, _: &mut Ctx<Self>) {
        (self.wake)(); // a queue already closed has nobody to wake
    }
}

/// Where restores take their room: the node's authority and the volume the store is on.
pub(super) struct Room {
    /// `None`: this process has no resource board, and governs nothing.
    daemon: Option<Arc<ResourceDaemon>>,
    volume: Volume,
    _wake: Option<Running<FreeWake>>,
}

impl Room {
    /// For the store at `dir`, waking the queue through `wake` at every change of what is free.
    pub(super) fn of(dir: &std::path::Path, wake: Wake, stages_on: &tokio::runtime::Handle) -> std::io::Result<Self> {
        let daemon = ResourceDaemon::global();
        let watching = daemon.as_ref().map(|_| {
            let _on = stages_on.enter();
            start(FreeWake { wake }, node(), OwnerId(uuid::Uuid::nil()), 0)
        });
        Ok(Self { daemon, volume: Volume::of(dir)?, _wake: watching })
    }

    /// The room for a restore that adds `adds`, or why there is none now. Both grants or neither.
    pub(super) fn take(&self, adds: Adds) -> Result<Held, NoRoom> {
        Self::take_on(self.daemon.as_ref(), self.volume, adds)
    }

    fn take_on(daemon: Option<&Arc<ResourceDaemon>>, volume: Volume, adds: Adds) -> Result<Held, NoRoom> {
        let Some(daemon) = daemon else { return Ok(Held::default()) };
        let grant = |kind: ResourceKind, bytes: u64| match bytes {
            0 => Ok(None),
            // held for the restore's whole length and never reclaimed from under its worker; a process that dies
            // takes its board with it
            bytes => daemon
                .acquire_guarded(&LeaseRequest { consumer_id: RESTORE_CONSUMER_ID.to_owned(), kind, bytes, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Pinned })
                .map(Some),
        };
        let disk = grant(ResourceKind::Disk(volume), adds.disk)?;
        let host = grant(ResourceKind::Ram, adds.host)?; // refused here, `disk` drops and returns
        Ok(Held { _disk: disk, _host: host })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::resources::{CapacitySource, DaemonConfig, MockCapacitySource};

    fn board(disk: u64, host: u64) -> (Arc<ResourceDaemon>, Volume) {
        let volume = Volume::of(&std::env::temp_dir()).expect("test: the temp directory is on a volume"); // expect: the test's own precondition
        let sources: Vec<Arc<dyn CapacitySource>> = vec![Arc::new(MockCapacitySource::new(ResourceKind::Disk(volume), disk)), Arc::new(MockCapacitySource::new(ResourceKind::Ram, host))];
        // no tick in the test's life: the board is what the leases below make it
        let daemon = ResourceDaemon::start(sources, vec![], DaemonConfig { tick_interval: Duration::from_secs(24 * 3600), ..DaemonConfig::default() });
        (daemon, volume)
    }

    fn granted(daemon: &ResourceDaemon, kind: ResourceKind) -> u64 {
        daemon.board().kinds.iter().filter(|ledger| ledger.kind == kind).map(|ledger| ledger.granted_bytes).sum()
    }

    // what this catches: a restore's room outliving it, a half-taken grant left on the board when the other half is
    // refused, or a short node read as a fault of her entry rather than a wait
    #[tokio::test]
    async fn a_restore_holds_both_grants_or_neither_and_returns_them_when_it_drops() {
        let (daemon, volume) = board(1 << 20, 64 << 10);
        let disk = ResourceKind::Disk(volume);
        let held = Room::take_on(Some(&daemon), volume, Adds { disk: 512 << 10, host: 48 << 10 });
        assert!(held.is_ok(), "the node has room for both");
        assert_eq!((granted(&daemon, disk), granted(&daemon, ResourceKind::Ram)), (512 << 10, 48 << 10));
        // a second restore fits on disk and not in host memory: it takes neither
        let short = Room::take_on(Some(&daemon), volume, Adds { disk: 256 << 10, host: 32 << 10 });
        assert!(matches!(short, Err(NoRoom::Short { kind: ResourceKind::Ram, .. })), "short of host pages is a wait, named by its kind");
        assert_eq!(granted(&daemon, disk), 512 << 10, "the disk half it was granted first went back");
        // a direct restore on a filesystem that moves her file adds nothing, and asks the board for nothing
        assert!(Room::take_on(Some(&daemon), volume, Adds { disk: 0, host: 0 }).is_ok());
        assert_eq!((granted(&daemon, disk), granted(&daemon, ResourceKind::Ram)), (512 << 10, 48 << 10));
        drop(held);
        assert_eq!((granted(&daemon, disk), granted(&daemon, ResourceKind::Ram)), (0, 0), "settled or cancelled, its room is the board's again");
    }
}
