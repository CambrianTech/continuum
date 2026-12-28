//! [`Hold`]: a claim on a tier's memory for bytes a device adapter allocates itself (a discrete device's
//! upload of a frame, a submission's workspace, pinned staging). It carries no host bytes and no address: the
//! adapter owns the allocation, the hold owns its place on the one grant owner (SHARED-RESOURCES.md). Taken
//! BEFORE the device allocates and dropped AFTER the device has freed, so the board never counts memory as
//! free that a device still holds. Nothing can demote it: it is outside the pager, and its only relief is
//! its holder letting go.

use crate::TierKind;

/// A claim of `bytes` on `tier`, released when it drops. Shared by wrapping it (`Arc<Hold>`): the claim
/// goes back when the last holder does.
pub struct Hold {
    tier: TierKind,
    bytes: usize,
    /// What the grant owner gave: dropped with the hold, which is what releases it.
    _claim: Box<dyn std::any::Any + Send + Sync>,
}

impl Hold {
    /// A hold of `bytes` on `tier` that keeps `claim` until it drops.
    pub fn of(tier: TierKind, bytes: usize, claim: impl std::any::Any + Send + Sync) -> Self {
        Self { tier, bytes, _claim: Box::new(claim) }
    }

    pub fn tier(&self) -> TierKind {
        self.tier
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold").field("tier", &self.tier).field("bytes", &self.bytes).finish_non_exhaustive()
    }
}

/// One native allocation, charged once. The cache and each outstanding
/// submission keep an Arc until their own completion (including cancellation).
/// A cache eviction drops only its own Arc. The adapter must retire any
/// asynchronous device work before dropping the last submission reference.
pub struct HeldForm<T> {
    // Declaration order is essential. Return capacity only after native free.
    allocation: T,
    claim: Hold,
}

impl Hold {
    /// Allocate with an existing grant. Refusal returns the claim immediately.
    pub fn allocate<T, E>(self, make: impl FnOnce(&Hold) -> Result<T, E>) -> Result<HeldForm<T>, E> {
        let allocation = make(&self)?;
        Ok(HeldForm { allocation, claim: self })
    }
}

impl<T> HeldForm<T> {
    pub fn allocation(&self) -> &T {
        &self.allocation
    }

    /// Called by the completion owner once it owns the last reference.
    /// A busy device returns the allocation intact. Keep the whole form
    /// until the next completion event, including its original charge.
    #[must_use = "a busy allocation must remain with the completion owner"]
    pub fn try_release(self, release: impl FnOnce(T) -> Result<(), T>) -> Result<(), Self> {
        let Self { allocation, claim } = self;
        release(allocation).map_err(|allocation| Self { allocation, claim })
    }

    pub fn claim(&self) -> &Hold {
        &self.claim
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};

    struct Signal(mpsc::Sender<&'static str>, &'static str);
    impl Drop for Signal {
        fn drop(&mut self) {
            self.0.send(self.1).expect("receiver lives through release");
        }
    }

    #[test]
    fn eviction_and_one_cancel_leave_the_other_reader_charged() {
        let (tx, rx) = mpsc::channel();
        let grant = Hold::of(TierKind::Vram, 4096, Signal(tx.clone(), "returned"));
        let cached = Arc::new(grant.allocate(|_| Ok::<_, ()>(Signal(tx, "freed"))).expect("allocation"));
        let cancelled = cached.clone();
        let pending = cached.clone();
        drop(cached);
        drop(cancelled);
        assert_eq!(pending.claim().bytes(), 4096);
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        std::thread::spawn(move || drop(pending)).join().expect("last completion");
        assert_eq!(rx.into_iter().collect::<Vec<_>>(), ["freed", "returned"]);
    }

    #[test]
    fn device_refusal_keeps_the_form_and_its_original_charge() {
        let (tx, rx) = mpsc::channel();
        let grant = Hold::of(TierKind::Vram, 256, Signal(tx.clone(), "returned"));
        let form = grant.allocate(|_| Ok::<_, ()>(Signal(tx, "freed"))).expect("allocation");
        let pending = form.try_release(Err).expect_err("device still reading");
        assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(pending.claim().bytes(), 256);
        assert!(pending.try_release(|native| { drop(native); Ok(()) }).is_ok());
        assert_eq!(rx.into_iter().collect::<Vec<_>>(), ["freed", "returned"]);
    }

    #[test]
    fn refused_allocation_leaves_nothing_charged() {
        let (tx, rx) = mpsc::channel();
        let grant = Hold::of(TierKind::Unified, 4096, Signal(tx, "returned"));
        assert!(grant.allocate::<(), _>(|_| Err("no room")).is_err());
        assert_eq!(rx.try_recv(), Ok("returned"));
    }
}
