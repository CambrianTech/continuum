//! The measured floor of working forms on a volume's disk axis (SHARED-RESOURCES.md, reservations): the room a turn's
//! forms need on the drive is kept for them, sized by what they held, never by a configured number.
//!
//! The M5, 2027-01-01 08:36Z: two minds parked an hour on forms of 39,898 and 45,888 bytes while the drive's last
//! bytes went to files nobody leased. A floor on the ledger is what a bulk writer's `available_for` stops short of.
//!
//! The floor of a volume is the most its working forms held at once over this service window and the one before it,
//! and a request larger than that counts before it is granted. It rises with the grant that exceeds it and falls at
//! the close of the window after need fell. A volume nothing was ever held on has no entry: unknown, not zero.

use std::collections::BTreeMap;

use std::sync::Arc;

use parking_lot::Mutex;

use super::WORKING_CONSUMER_ID;
use crate::resources::daemon::ResourceDaemon;
use crate::resources::lease::ResourceKind;
use crate::system_resources::volume::Volume;

/// What working forms hold on one volume now, and the most they held in each of the last two service windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Held {
    now: u64,
    this_window: u64,
    last_window: u64,
}

impl Held {
    fn floor(&self) -> u64 {
        self.this_window.max(self.last_window)
    }
}

/// Every volume's working forms, as the one board's topology granted and released them. Each change to a volume's
/// floor and its registration on the ledger is one operation under this lock (taken before the governor's, never
/// after), so a window closing beside a grant cannot register the older floor over the newer.
#[derive(Debug, Default)]
pub struct WorkingFloor {
    held: Mutex<BTreeMap<Volume, Held>>,
}

/// Working bytes counted on a volume from their grant until this drops, whatever became of the region they were for.
pub(super) struct Counted {
    daemon: Arc<ResourceDaemon>,
    volume: Volume,
    bytes: u64,
}

impl Drop for Counted {
    fn drop(&mut self) {
        if let Some(held) = self.daemon.working_floor().held.lock().get_mut(&self.volume) {
            held.now = held.now.saturating_sub(self.bytes); // the floor stays until its window closes
        }
    }
}

impl WorkingFloor {
    /// A request of `bytes` on `volume` is about to be asked: it counts toward this window's peak whether or not it
    /// is granted (a refused form still needs its room), and the floor is registered before the lease is asked for.
    pub(super) fn asking(&self, daemon: &ResourceDaemon, volume: Volume, bytes: u64) {
        let mut all = self.held.lock();
        let held = all.entry(volume).or_default();
        held.this_window = held.this_window.max(held.now.saturating_add(bytes));
        daemon.reserve(WORKING_CONSUMER_ID, ResourceKind::Disk(volume), held.floor());
    }

    /// `bytes` of working forms were granted on `volume`: counted from here until the returned count drops.
    pub(super) fn granted(&self, daemon: &Arc<ResourceDaemon>, volume: Volume, bytes: u64) -> Counted {
        let mut all = self.held.lock();
        let held = all.entry(volume).or_default();
        held.now = held.now.saturating_add(bytes);
        // two requests asked before either was granted each saw the other's bytes as not yet held
        if held.now > held.this_window {
            held.this_window = held.now;
            daemon.reserve(WORKING_CONSUMER_ID, ResourceKind::Disk(volume), held.floor());
        }
        Counted { daemon: Arc::clone(daemon), volume, bytes }
    }

    /// Close the service window on `daemon`'s board: each volume's floor for the window that opens, which starts
    /// from what is held now, registered as it is decided.
    pub(super) fn close_window(&self, daemon: &ResourceDaemon) {
        let mut all = self.held.lock();
        for (volume, held) in all.iter_mut() {
            held.last_window = held.this_window;
            held.this_window = held.now;
            daemon.reserve(WORKING_CONSUMER_ID, ResourceKind::Disk(*volume), held.floor());
        }
        all.retain(|_, held| *held != Held::default()); // nothing held for two windows: unknown again, not zero
    }
}
