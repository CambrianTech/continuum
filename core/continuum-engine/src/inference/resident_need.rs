//! Each resident's need, as her mind says it, and the one coalesced wake that tells the lane's intake it changed
//! (THE-LANE-ON-SAGE, "A resident is always on the horizon"; Codex's review 14:37Z).
//!
//! A resident is a lane candidate at all times: a mind that never submitted a turn is still one, so the intake must
//! be able to see her. Her mind writes her latest hosting (her need, or unhosted) here; the latest value per resident
//! is authoritative. A change never queues an event per write (the engine's request queue is unbounded): it marks her
//! dirty and arms ONE wake, sent through the registered engine incarnation's own submission channel. The intake
//! drains the dirty keys and disarms the wake under the same lock, so a writer racing the drain arms the next wake.

use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

use continuum_sage::component::Urgency;
use parking_lot::Mutex;
use uuid::Uuid;

/// Whether a mind is hosted here, and her need now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hosting {
    Hosted { need: Urgency },
    Unhosted,
}

/// Which write of a resident's hosting a value is: rises with each write of hers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct NeedRevision(pub u64);

/// Which hosting of a resident a value belongs to: rises each time she is hosted after being unhosted (or first), so
/// an unhost and rehost between two drains is never folded as a need change of the old hosting (Codex, d050a6b2a8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostEpoch(pub u64);

/// One resident's latest hosting, as the intake drains it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changed {
    pub persona: Uuid,
    pub hosting: Hosting,
    pub revision: NeedRevision,
    pub epoch: HostEpoch,
}

/// What wakes the registered engine incarnation: sends one coalesced change notice on its own submission channel.
/// `false` when that channel is closed (the incarnation is gone).
pub type Wake = Box<dyn Fn() -> bool + Send>;

#[derive(Default)]
struct Inner {
    latest: HashMap<Uuid, (Hosting, NeedRevision, HostEpoch)>,
    dirty: BTreeSet<Uuid>,
    wake: Option<(u64, Wake)>,
    armed: bool,
    incarnations: u64,
}

/// The node's residents and their needs.
#[derive(Default)]
pub struct Residents {
    inner: Mutex<Inner>,
}

/// An engine incarnation's registration; dropping it releases the wake.
pub struct Registration<'a> {
    residents: &'a Residents,
    incarnation: u64,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut inner = self.residents.inner.lock();
        if inner.wake.as_ref().is_some_and(|(incarnation, _)| *incarnation == self.incarnation) {
            inner.wake = None;
            inner.armed = false;
        }
    }
}

impl Residents {
    /// The node's one registry.
    pub fn node() -> &'static Residents {
        static NODE: OnceLock<Residents> = OnceLock::new();
        NODE.get_or_init(Residents::default)
    }

    /// Her mind says her hosting. Arms the one wake if none is pending.
    pub fn say(&self, persona: Uuid, hosting: Hosting) {
        let mut inner = self.inner.lock();
        let held = inner.latest.get(&persona).copied();
        if held.is_some_and(|(was, _, _)| was == hosting) {
            return; // unchanged: nothing for the intake to fold
        }
        let revision = held.map_or(NeedRevision(1), |(_, NeedRevision(r), _)| NeedRevision(r + 1));
        // a new hosting begins when she was unhosted or never said: a need change keeps the hosting it changes
        let epoch = match (held, hosting) {
            (Some((Hosting::Hosted { .. }, _, epoch)), _) | (Some((_, _, epoch)), Hosting::Unhosted) => epoch,
            (Some((Hosting::Unhosted, _, HostEpoch(e))), Hosting::Hosted { .. }) => HostEpoch(e + 1),
            (None, _) => HostEpoch(1),
        };
        inner.latest.insert(persona, (hosting, revision, epoch));
        inner.dirty.insert(persona);
        if !inner.armed {
            if let Some((_, wake)) = &inner.wake {
                // A closed channel means the incarnation is gone; its registration's drop clears it.
                inner.armed = wake();
            }
        }
    }

    /// An engine incarnation registers its wake and takes every resident's latest hosting, atomically: a write after
    /// this snapshot is dirty and arms the wake.
    pub fn register(&self, wake: Wake) -> (Registration<'_>, Vec<Changed>) {
        let mut inner = self.inner.lock();
        inner.incarnations += 1;
        let incarnation = inner.incarnations;
        inner.wake = Some((incarnation, wake));
        inner.armed = false;
        inner.dirty.clear();
        let snapshot = inner.latest.iter().map(|(persona, (hosting, revision, epoch))| Changed { persona: *persona, hosting: *hosting, revision: *revision, epoch: *epoch }).collect();
        (Registration { residents: self, incarnation }, snapshot)
    }

    /// The intake takes what changed since its last drain and disarms the wake, under one lock.
    pub fn drain(&self) -> Vec<Changed> {
        let mut inner = self.inner.lock();
        inner.armed = false;
        let dirty = std::mem::take(&mut inner.dirty);
        dirty
            .into_iter()
            .filter_map(|persona| inner.latest.get(&persona).map(|(hosting, revision, epoch)| Changed { persona, hosting: *hosting, revision: *revision, epoch: *epoch }))
            .collect()
    }

    /// The personas whose latest hosting here says `Hosted`: who this node hosts now, as minds' own registrations
    /// stand, before any drain (relief's Tier A asks this at removal: a mind still resident is never retired against;
    /// card c80f527e).
    pub fn hosted(&self) -> Vec<Uuid> {
        self.inner.lock().latest.iter().filter_map(|(persona, (hosting, _, _))| matches!(hosting, Hosting::Hosted { .. }).then_some(*persona)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn counting() -> (Arc<AtomicUsize>, Wake) {
        let woken = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&woken);
        (woken, Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            true
        }))
    }

    const AIKO: Uuid = Uuid::from_u128(1);
    const BENCHY: Uuid = Uuid::from_u128(2);

    // what this catches: a resident the engine cannot see because she never submitted (the M5, 2026-12-01: minds
    // with nothing queued parked for hours), or a wake per write into an unbounded queue. Writes before the engine
    // registers are in its snapshot; many writes before a drain are one wake; a write racing past a drain arms the
    // next; unchanged writes wake nothing; a released registration wakes nothing.
    #[test]
    fn needs_are_latest_state_and_wake_the_intake_once_per_drain() {
        let residents = Residents::default();
        residents.say(AIKO, Hosting::Hosted { need: Urgency::Content });
        let (woken, wake) = counting();
        let (registration, snapshot) = residents.register(wake);
        assert_eq!(snapshot, vec![Changed { persona: AIKO, hosting: Hosting::Hosted { need: Urgency::Content }, revision: NeedRevision(1), epoch: HostEpoch(1) }]);

        residents.say(AIKO, Hosting::Hosted { need: Urgency::Want });
        residents.say(BENCHY, Hosting::Hosted { need: Urgency::Content });
        assert_eq!(woken.load(Ordering::SeqCst), 1, "two writes before a drain: one wake");
        let drained = residents.drain();
        assert_eq!(drained.len(), 2);
        assert!(drained.contains(&Changed { persona: AIKO, hosting: Hosting::Hosted { need: Urgency::Want }, revision: NeedRevision(2), epoch: HostEpoch(1) }));

        residents.say(BENCHY, Hosting::Hosted { need: Urgency::Content });
        assert_eq!(woken.load(Ordering::SeqCst), 1, "an unchanged write wakes nothing");
        residents.say(BENCHY, Hosting::Unhosted);
        assert_eq!(woken.load(Ordering::SeqCst), 2, "a write after the drain arms the next wake");
        assert_eq!(residents.drain(), vec![Changed { persona: BENCHY, hosting: Hosting::Unhosted, revision: NeedRevision(2), epoch: HostEpoch(1) }], "an unchanged write takes no revision");

        drop(registration);
        residents.say(AIKO, Hosting::Hosted { need: Urgency::Urgent });
        assert_eq!(woken.load(Ordering::SeqCst), 2, "a released incarnation is never woken");
        let (_again, snapshot) = residents.register(counting().1);
        assert!(snapshot.contains(&Changed { persona: AIKO, hosting: Hosting::Hosted { need: Urgency::Urgent }, revision: NeedRevision(3), epoch: HostEpoch(1) }), "the next incarnation starts from the latest");
        residents.say(BENCHY, Hosting::Hosted { need: Urgency::Want });
        assert_eq!(residents.drain()[0].epoch, HostEpoch(2), "hosted again after an unhost: a new hosting");
    }

    // what this catches (card c80f527e): relief's Tier A asking who is resident and being answered from a stale or
    // drained view — hosted() reads the latest hosting as it stands, before any drain, updated at every say.
    #[test]
    fn hosted_names_the_personas_whose_latest_hosting_is_here() {
        let residents = Residents::default();
        residents.say(AIKO, Hosting::Hosted { need: Urgency::Content });
        residents.say(BENCHY, Hosting::Unhosted);
        assert_eq!(residents.hosted(), vec![AIKO], "before any drain, from the latest hosting");
        residents.say(AIKO, Hosting::Unhosted);
        assert!(residents.hosted().is_empty(), "her unhosting is the latest word");
    }
}
