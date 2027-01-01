//! An audience binding belongs to one viewer of one publication inside an activity.
//! Device lifetime is independent. A permit never retains the surface or its owner.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug)]
pub struct Binding<K> {
    key: K,
    live: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct Delivery(Arc<AtomicBool>, Option<Arc<dyn Fn() -> bool + Send + Sync>>, Option<Consumption>);

/// One notice across refits. Carries no lease, subscriber or frame bytes.
#[derive(Clone, Default)]
pub struct Consumption(Arc<AtomicBool>);

impl Consumption {
    pub fn observed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl std::fmt::Debug for Delivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Delivery").field("live", &self.0).finish_non_exhaustive()
    }
}

impl<K: Eq> Binding<K> {
    pub fn new(key: K) -> Self {
        Self {
            key,
            live: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Called under the publication owner's existing mutation guard.
    pub fn replace(&mut self, next: K) {
        if self.key != next {
            *self = Self::new(next);
        }
    }

    pub fn permit(&self, key: &K) -> Option<Delivery> {
        (&self.key == key).then(|| Delivery(self.live.clone(), None, None))
    }
}

impl<K> Drop for Binding<K> {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}

impl Delivery {
    /// `observed` is told when this permit's frame is consumed; its owner keeps reading it.
    pub fn tracked(mut self, observed: &Consumption) -> Self {
        self.2 = Some(Consumption(Arc::clone(&observed.0)));
        self
    }

    /// Said by the consumer when its work on the frame has landed: the notice this permit was tracked under is seen.
    pub fn consumed(&self) {
        if let Some(receipt) = &self.2 {
            receipt.0.store(true, Ordering::Release);
        }
    }

    /// Narrow an existing permit without changing the shared publication.
    /// The guard must read live authority and retain no device resources.
    pub fn restricted(mut self, check: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        let previous = self.1.take();
        self.1 = Some(Arc::new(move || previous.as_ref().is_none_or(|p| p()) && check()));
        self
    }

    pub fn current(&self) -> bool {
        self.0.load(Ordering::Acquire) && self.1.as_ref().is_none_or(|check| check())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settling_one_notice_cannot_acknowledge_the_next_or_another_viewer() {
        let binding = Binding::new(7);
        let permit = binding.permit(&7).unwrap();
        let seen = Consumption::default();
        let later = Consumption::default();
        let other = Consumption::default();
        let first = permit.clone().tracked(&seen);
        let _newer = permit.clone().tracked(&later);
        let _peer = permit.tracked(&other);
        {
            let _copy = first.clone();
        }
        assert!(!seen.observed());
        first.clone().consumed();
        first.consumed();
        assert!(seen.observed());
        assert!(!later.observed());
        assert!(!other.observed());
    }

    #[test]
    fn restrictions_can_only_narrow_a_permit() {
        let binding = Binding::new(1);
        let original = binding.permit(&1).unwrap();
        let open = Arc::new(AtomicBool::new(true));
        let active = open.clone();
        let view = original.clone().restricted(move || active.load(Ordering::Acquire));
        let queued = view.clone().restricted(|| true);
        assert!(queued.current());
        open.store(false, Ordering::Release);
        assert!(!view.current());
        assert!(!queued.current());
        assert!(original.current());
        let sibling = original.restricted(|| true);
        drop(binding);
        assert!(!sibling.current());
    }

    #[test]
    fn viewer_leaves_during_shared_work() {
        let a = Binding::new(8);
        let b = Binding::new(8);
        let surface = Arc::new(42u32);
        let held = Arc::downgrade(&surface);
        let readers = [a.permit(&8).unwrap(), b.permit(&8).unwrap()];
        let (done, resume) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            resume.recv().unwrap();
            readers.map(|r| r.current().then_some(*surface))
        });
        drop(a);
        assert!(held.upgrade().is_some());
        done.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), [None, Some(42)]);
        assert!(held.upgrade().is_none());
        assert!(b.permit(&8).unwrap().current());
    }
    #[test]
    fn same_opening_survives_new_frames_but_reopening_never_revives_old_permits() {
        let mut active = Binding::new(10);
        let old = active.permit(&10).unwrap();
        active.replace(10);
        assert!(old.current());
        active.replace(11);
        assert!(!old.current());
        assert!(active.permit(&10).is_none());
        active.replace(10);
        assert!(!old.current());
        assert!(active.permit(&10).unwrap().current());
    }
}
