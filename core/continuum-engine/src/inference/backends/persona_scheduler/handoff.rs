//! One engine after another in one process: when the next one's thread may be made, and which engine a stop suspends.
//!
//! An engine is its driver thread, and the driver is its store's one writer until the thread ends
//! (`preserve::Preserved::at`); the store's own lock is what refuses a second writer, for whichever store an engine
//! opens. This owner adds only order: a start that follows an engine every handle of which is gone waits for that
//! engine's thread to end, so it does not race the close; a start beside an engine that is still held waits for
//! nothing (the store decides between them); starts are one at a time; and a stop suspends the last engine that
//! STARTED, held weakly, never one that was only spawned (Codex on #6543 at a782474ece and bc7e9151: the stop's
//! target kept a dropped engine alive and was replaced by a refused one; a start joined an engine still starting).

use std::thread::JoinHandle;

use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

/// The engines of this process, in order.
pub(super) struct Handoff<T> {
    /// Held by the one start in progress, from its look at the last engine to its own thread being recorded.
    starting: parking_lot::Mutex<()>,
    engines: parking_lot::Mutex<Engines<T>>,
}

struct Engines<T> {
    /// The last engine spawned: its queue, held weakly (it lives while a handle of it does), and its thread.
    last: Option<(WeakUnboundedSender<T>, JoinHandle<()>)>,
    /// The last engine that started (its store open, its minds resumed): the one a stop suspends.
    started: Option<WeakUnboundedSender<T>>,
}

/// The last engine's thread ended by a panic: the next start is refused, since what that engine left is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the last engine's thread panicked as it ended")]
pub struct LastEnginePanicked;

/// A start in progress: no other start looks at the last engine or records a thread until this is dropped.
pub(super) struct Starting<'a, T> {
    of: &'a Handoff<T>,
    _one_at_a_time: parking_lot::MutexGuard<'a, ()>,
}

impl<T> Handoff<T> {
    pub(super) const fn new() -> Self {
        Self { starting: parking_lot::Mutex::new(()), engines: parking_lot::Mutex::new(Engines { last: None, started: None }) }
    }

    /// Begin a start: the one start in progress from here. A start already in progress is waited for (its own end
    /// releases this), so two never look at one predecessor or record over each other's thread.
    pub(super) fn begin(&self) -> Starting<'_, T> {
        Starting { _one_at_a_time: self.starting.lock(), of: self }
    }

    /// This engine started: a stop suspends it from here.
    pub(super) fn started(&self, engine: WeakUnboundedSender<T>) {
        self.engines.lock().started = Some(engine);
    }

    /// The engine a stop suspends, while it runs.
    pub(super) fn suspends(&self) -> Option<UnboundedSender<T>> {
        self.engines.lock().started.as_ref().and_then(WeakUnboundedSender::upgrade)
    }
}

impl<T> Starting<'_, T> {
    /// Wait for the last engine's thread to end when every handle of it is gone: it is closing, or has, and its end
    /// is the event. An engine that still has a handle (serving, or itself still starting) is not waited for.
    pub(super) fn after_a_leaving_engine(&self) -> Result<(), LastEnginePanicked> {
        let leaving = {
            let mut engines = self.of.engines.lock();
            match engines.last.take() {
                Some((alive, thread)) if alive.upgrade().is_some() => {
                    engines.last = Some((alive, thread));
                    None
                }
                Some((_gone, thread)) => Some(thread),
                None => None,
            }
        }; // the wait is outside the lock: the leaving engine and a stop still reach this owner
        match leaving.map(JoinHandle::join) {
            Some(Err(_panic)) => Err(LastEnginePanicked),
            Some(Ok(())) | None => Ok(()),
        }
    }

    /// This start's engine exists: its queue and its thread are the last engine's from here.
    pub(super) fn spawned(self, alive: WeakUnboundedSender<T>, thread: JoinHandle<()>) {
        self.of.engines.lock().last = Some((alive, thread));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// An engine as this owner sees one: a thread that lives until its last handle is dropped, then closes. It says it
    /// started only when `start` is released, so a test can hold it in its startup.
    fn engine(handoff: &'static Handoff<()>, start: std::sync::mpsc::Receiver<()>, closed: Arc<AtomicBool>) -> UnboundedSender<()> {
        let (handle, mut requests) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (alive, stop_target) = (handle.downgrade(), handle.downgrade());
        let starting = handoff.begin();
        starting.after_a_leaving_engine().expect("test: the last engine ended whole"); // expect: the test's own precondition
        let thread = std::thread::spawn(move || {
            if start.recv().is_ok() {
                handoff.started(stop_target);
            }
            while requests.blocking_recv().is_some() {}
            closed.store(true, Ordering::SeqCst); // its close: the last thing it does
        });
        starting.spawned(alive, thread);
        handle
    }

    // what this catches (Codex on #6543 at a782474ece, bc7e9151): the stop's target keeping a dropped engine alive so
    // it never closes; a start that follows a closing engine racing its close; a start beside an engine still in its
    // own startup joining that live thread forever; an engine that only spawned becoming the stop's target; and two
    // starts at once both acting on one predecessor.
    #[test]
    fn a_start_waits_only_for_an_engine_that_is_leaving_and_a_stop_reaches_only_one_that_started() {
        static HANDOFF: Handoff<()> = Handoff::new();
        let flag = || Arc::new(AtomicBool::new(false));
        // A is spawned and held in its startup
        let (start_a, a_starts) = std::sync::mpsc::channel();
        let closed_a = flag();
        let a = engine(&HANDOFF, a_starts, Arc::clone(&closed_a));
        assert!(HANDOFF.suspends().is_none(), "spawned is not started: no stop targets it yet");
        // B starts beside it: A has a handle, so B waits for nothing and returns
        let (start_b, b_starts) = std::sync::mpsc::channel();
        let closed_b = flag();
        let b = engine(&HANDOFF, b_starts, Arc::clone(&closed_b));
        assert!(!closed_a.load(Ordering::SeqCst), "B did not wait on A, which is alive");
        start_a.send(()).expect("test: A is released into its start"); // expect: the test's own precondition
        drop(a); // A's last handle: it starts, finds its queue closed, and closes
        // B never started (its store was A's): dropped, it ends, and the next start waits for that end
        drop(start_b);
        drop(b);
        let (start_c, c_starts) = std::sync::mpsc::channel();
        let closed_c = flag();
        let c = engine(&HANDOFF, c_starts, Arc::clone(&closed_c));
        assert!(closed_b.load(Ordering::SeqCst), "C's start waited for the leaving engine's close");
        assert!(HANDOFF.suspends().is_none(), "neither an ended engine nor one that never started is a stop's target");
        // two starts at once: the second waits for the first's to finish, and neither loses its thread
        let starting = HANDOFF.begin();
        let (began, has_begun) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            let starting = HANDOFF.begin();
            began.send(()).ok();
            drop(starting);
        });
        assert!(has_begun.try_recv().is_err(), "another start is held while this one is in progress");
        drop(starting);
        has_begun.recv().expect("test: the other start then begins"); // expect: the test's own precondition
        other.join().expect("test: the other start ended"); // expect: the test's own precondition
        // C starts, and is the stop's target until it ends
        start_c.send(()).expect("test: C is released into its start"); // expect: the test's own precondition
        while HANDOFF.suspends().is_none() {
            std::thread::yield_now(); // C's thread reaches its start
        }
        drop(c);
        HANDOFF.begin().after_a_leaving_engine().expect("test: C ended whole"); // expect: the test's own precondition
        assert!(closed_c.load(Ordering::SeqCst) && HANDOFF.suspends().is_none(), "ended: waited for, and no stop's target");
    }
}
