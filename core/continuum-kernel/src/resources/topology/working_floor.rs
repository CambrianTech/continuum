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

use parking_lot::Mutex;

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

/// Every volume's working forms, as the one board's topology granted and released them.
#[derive(Debug, Default)]
pub struct WorkingFloor {
    held: Mutex<BTreeMap<Volume, Held>>,
}

impl WorkingFloor {
    /// The floor `volume` needs for a request of `bytes` on top of what is held: the measured floor, or the held
    /// bytes plus this request when that is more. Nothing is recorded: a refused request held nothing.
    pub(super) fn asking(&self, volume: Volume, bytes: u64) -> u64 {
        let held = self.held.lock().get(&volume).copied().unwrap_or_default(); // unwrap_or_default: no form was ever held here, so only this request counts
        held.floor().max(held.now.saturating_add(bytes))
    }

    /// `bytes` of working forms were granted on `volume`; the volume's floor now.
    pub(super) fn granted(&self, volume: Volume, bytes: u64) -> u64 {
        let mut all = self.held.lock();
        let held = all.entry(volume).or_default();
        held.now = held.now.saturating_add(bytes);
        held.this_window = held.this_window.max(held.now);
        held.floor()
    }

    /// `bytes` of working forms left `volume`. The floor stays until its window closes.
    pub(super) fn released(&self, volume: Volume, bytes: u64) {
        if let Some(held) = self.held.lock().get_mut(&volume) {
            held.now = held.now.saturating_sub(bytes);
        }
    }

    /// Close the service window: each volume's floor for the window that opens, which starts from what is held now.
    pub fn close_window(&self) -> Vec<(Volume, u64)> {
        let mut all = self.held.lock();
        all.iter_mut()
            .map(|(volume, held)| {
                held.last_window = held.this_window;
                held.this_window = held.now;
                (*volume, held.floor())
            })
            .collect()
    }
}
