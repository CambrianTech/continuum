//! One engine after another in one process: which engine a stop suspends, and when the next may start.
//!
//! An engine is its driver thread, and the driver is its store's one writer until it ends (`preserve::Preserved::at`).
//! So the next engine in this process starts only after the last one's thread has ended, on that thread's end and
//! nothing else; and the engine a stop suspends is the last one that STARTED, never one whose start was refused
//! (Codex on #6543 at a782474ece: the stop's target was replaced by every spawn and held the last engine alive, so a
//! dropped engine never closed and a refused one took the running engine's place as the stop's target).

use std::thread::JoinHandle;

use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

/// The engines of this process, in order: the one a stop reaches, and the thread of the last one spawned.
pub(super) struct Handoff<T> {
    /// The last engine that started, held weakly: it ends when its own last handle is dropped, never kept by this.
    started: Option<WeakUnboundedSender<T>>,
    /// The last engine spawned, until the next spawn has waited for it.
    thread: Option<JoinHandle<()>>,
}

/// Why the next engine cannot start yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StillRunning {
    /// The last engine still has a handle: it is serving, and it is its store's writer. Whoever holds it drops it first.
    #[error("the last engine in this process is still held and running: it is dropped before the next starts")]
    Held,
    /// The last engine's thread ended by a panic: what it left is not known to be whole.
    #[error("the last engine's thread panicked as it ended")]
    Panicked,
}

impl<T> Handoff<T> {
    pub(super) const fn new() -> Self {
        Self { started: None, thread: None }
    }

    /// The last engine's thread to wait for before the next is spawned, when it is ending: every handle of it is
    /// gone, so it is closing its minds or has. `Held` when it is not ending. Nothing to wait for when no engine ran
    /// or the last one was already waited for.
    pub(super) fn leaving(&mut self) -> Result<Leaving, StillRunning> {
        if self.thread.is_none() {
            return Ok(Leaving(None));
        }
        if self.started.as_ref().is_some_and(|last| last.upgrade().is_some()) {
            return Err(StillRunning::Held);
        }
        Ok(Leaving(self.thread.take()))
    }

    /// The thread of the engine just spawned.
    pub(super) fn spawned(&mut self, thread: JoinHandle<()>) {
        self.thread = Some(thread);
    }

    /// This engine started (its store is open, its minds resumed): it is the one a stop suspends from here.
    pub(super) fn started(&mut self, engine: WeakUnboundedSender<T>) {
        self.started = Some(engine);
    }

    /// The engine a stop suspends, while it runs.
    pub(super) fn suspends(&self) -> Option<UnboundedSender<T>> {
        self.started.as_ref().and_then(WeakUnboundedSender::upgrade)
    }
}

/// The last engine on its way out: its thread, when there is one still to wait for.
pub(super) struct Leaving(Option<JoinHandle<()>>);

impl Leaving {
    /// Wait for its thread to end: the event the next engine's start hangs on. Taken outside the handoff's lock.
    pub(super) fn ended(self) -> Result<(), StillRunning> {
        match self.0.map(JoinHandle::join) {
            Some(Err(_panic)) => Err(StillRunning::Panicked),
            Some(Ok(())) | None => Ok(()),
        }
    }

    #[cfg(test)]
    fn waits(&self) -> bool {
        self.0.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine as the handoff sees one: a thread that holds something until its last handle is dropped.
    fn engine(handoff: &parking_lot::Mutex<Handoff<()>>, closed: std::sync::Arc<std::sync::atomic::AtomicBool>) -> UnboundedSender<()> {
        let (handle, mut requests) = tokio::sync::mpsc::unbounded_channel::<()>();
        let weak = handle.downgrade();
        let (up, is_up) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            up.send(()).ok();
            while requests.blocking_recv().is_some() {}
            closed.store(true, std::sync::atomic::Ordering::SeqCst); // its close: the last thing it does
        });
        is_up.recv().expect("test: the engine came up"); // expect: the test's own precondition
        let mut handoff = handoff.lock();
        handoff.spawned(thread);
        handoff.started(weak);
        handle
    }

    // what this catches (Codex on #6543 at a782474ece): the next engine in a process starting while the last one is
    // still closing its store (it would be refused as a second writer, or worse, race the close); the stop's target
    // keeping a dropped engine alive so it never closes; and a held engine being waited on forever instead of refused.
    #[test]
    fn the_next_engine_waits_for_the_last_ones_end_and_a_held_one_is_refused() {
        let handoff = parking_lot::Mutex::new(Handoff::<()>::new());
        assert!(handoff.lock().leaving().is_ok_and(|leaving| !leaving.waits()), "no engine ran: nothing to wait for");
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let first = engine(&handoff, std::sync::Arc::clone(&closed));
        assert!(handoff.lock().suspends().is_some(), "a stop reaches the running engine");
        assert_eq!(handoff.lock().leaving().err(), Some(StillRunning::Held), "held and running: refused, never waited on");
        assert!(handoff.lock().suspends().is_some(), "and a refused start leaves the stop's target as it was");
        drop(first); // its last handle: the handoff's own is weak, so the engine ends
        let leaving = handoff.lock().leaving().expect("test: it is leaving"); // expect: the test's own precondition
        assert!(leaving.waits(), "its thread is waited for");
        assert_eq!(leaving.ended(), Ok(()));
        assert!(closed.load(std::sync::atomic::Ordering::SeqCst), "the wait ended on its close, not before");
        assert!(handoff.lock().suspends().is_none(), "an ended engine is no stop's target");
        assert!(handoff.lock().leaving().is_ok_and(|leaving| !leaving.waits()), "waited for once");
    }
}
