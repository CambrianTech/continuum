//! The one connection to the bridge, and the one start of it under way (Codex on #6601, 2026-12-26).
//!
//! Every command that needs a bridge while none is up waits for the same start and is told the same outcome. Nobody
//! holds a lock while waiting, so a bridge that never connects holds up only those that asked for it. The last call to end
//! gives the start up ([`Link::give_up`]): its owner is told, the helper is ended, and every waiting command hears that
//! there is no bridge. What asks after that starts another.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use tokio::sync::{oneshot, watch};

use super::bridge_process::NoBridge;
use super::Connection;

/// What came of a start: the connection, or why there is none. Everyone who waited is told the same one.
pub(super) type Came = Result<Arc<Connection>, Arc<NoBridge>>;

/// A start under way.
struct Start {
    came: watch::Receiver<Option<Came>>,
    /// Dropped, the start is given up: its owner hears that at once.
    _wanted: oneshot::Sender<()>,
}

/// What this core has of a bridge.
#[derive(Default)]
enum State {
    #[default]
    Nothing,
    Starting(Start),
    /// The connection made last, which may have ended since.
    Connected(Arc<Connection>),
}

/// The owner's side of a start: hears that it is given up, and says once what came of it.
pub(super) struct Owned {
    pub(super) given_up: oneshot::Receiver<()>,
    says: watch::Sender<Option<Came>>,
    link: Weak<Mutex<State>>,
}

impl Owned {
    /// Tell everyone waiting. A connection nobody wants any more is ended here, and its bridge with it. Whether the
    /// connection was kept.
    pub(super) fn tell(self, came: Result<Arc<Connection>, NoBridge>) -> bool {
        // still this start's to end: not given up, nor another's since
        let ours = |state: &State| matches!(state, State::Starting(start) if self.says.subscribe().same_channel(&start.came));
        let kept = match self.link.upgrade() {
            Some(link) => {
                let mut state = link.lock();
                match (ours(&state), &came) {
                    (true, Ok(opened)) => {
                        *state = State::Connected(Arc::clone(opened));
                        true
                    }
                    (true, Err(_)) => {
                        *state = State::Nothing;
                        false
                    }
                    (false, _) => false,
                }
            }
            None => false,
        };
        let came = match came {
            Ok(opened) if kept => Ok(opened),
            Ok(opened) => {
                opened.end();
                Err(Arc::new(NoBridge::GivenUp))
            }
            Err(why) => Err(Arc::new(why)),
        };
        self.says.send_replace(Some(came));
        kept
    }
}

impl Drop for Owned {
    /// An owner gone without a word leaves no start under way: what asks next begins its own, and only then do those who
    /// waited hear (Codex on #6601: every later command joined the dead start until the last call ended).
    fn drop(&mut self) {
        let Some(link) = self.link.upgrade() else { return };
        let mut state = link.lock();
        if matches!(&*state, State::Starting(start) if self.says.subscribe().same_channel(&start.came)) {
            let ended = std::mem::take(&mut *state);
            drop(state);
            drop(ended); // outside the lock: what it wakes may take it
        }
    }
}

#[derive(Default)]
pub(super) struct Link(Arc<Mutex<State>>);

impl Link {
    /// The live connection, or none.
    pub(super) fn live(&self) -> Option<Arc<Connection>> {
        match &*self.0.lock() {
            State::Connected(last) if last.alive() => Some(Arc::clone(last)),
            State::Connected(_) | State::Starting(_) | State::Nothing => None,
        }
    }

    /// The live connection, or what comes of the start under way, or of the one `begin` makes.
    ///
    /// A bridge that ended before it answered any command would end so again, and its end is itself what asks for it
    /// next (`Changed`): it is not started again until a call's session begins or ends ([`Self::forget_ended`]).
    pub(super) async fn connected(&self, begin: impl FnOnce(Owned) -> Result<(), NoBridge>) -> Came {
        let (mut came, owned) = {
            let mut state = self.0.lock();
            match &*state {
                State::Connected(live) if live.alive() => return Ok(Arc::clone(live)),
                State::Connected(last) if !last.answered.load(Ordering::Acquire) => return Err(Arc::new(NoBridge::Unanswering)),
                State::Starting(start) => (start.came.clone(), None),
                State::Connected(_) | State::Nothing => {
                    let (says, came) = watch::channel(None);
                    let (wanted, given_up) = oneshot::channel();
                    *state = State::Starting(Start { came: came.clone(), _wanted: wanted });
                    (came, Some(Owned { given_up, says, link: Arc::downgrade(&self.0) }))
                }
            }
        };
        if let Some(owned) = owned {
            begin(owned).map_err(Arc::new)?; // off the lock: it starts a thread
        }
        let told = came.wait_for(Option::is_some).await;
        match told.as_deref() {
            Ok(Some(came)) => came.clone(),
            Ok(None) | Err(_) => Err(Arc::new(NoBridge::OwnerGone)),
        }
    }

    /// Give up the start under way, if there is one.
    pub(super) fn give_up(&self) {
        let mut state = self.0.lock();
        let given = match &*state {
            State::Starting(_) => std::mem::take(&mut *state),
            State::Connected(_) | State::Nothing => return,
        };
        drop(state);
        drop(given); // outside the lock: what it wakes may take it
    }

    /// Hold nothing of a connection that ended against the next one.
    pub(super) fn forget_ended(&self) {
        let mut state = self.0.lock();
        if matches!(&*state, State::Connected(last) if !last.alive()) {
            *state = State::Nothing;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A start whose bridge stays up and never connects: its owner waits to be told it is given up.
    fn never_connects(owned: Owned) -> Result<(), NoBridge> {
        let mut owned = owned;
        std::thread::spawn(move || {
            let _ = futures::executor::block_on(&mut owned.given_up);
            owned.tell(Err(NoBridge::GivenUp))
        });
        Ok(())
    }

    // what this catches (Codex on #6601): a bridge that stays up and never connects holding every command that needs one,
    // for good; or a waiter told there is none that starts the next, which hangs as the first did.
    #[tokio::test]
    async fn a_start_given_up_tells_everyone_waiting_and_begins_no_other() {
        let link = Arc::new(Link::default());
        let begun = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ask = || {
            let (link, begun) = (Arc::clone(&link), Arc::clone(&begun));
            async move {
                link.connected(|owned| {
                    begun.fetch_add(1, Ordering::SeqCst);
                    never_connects(owned)
                }).await
            }
        };
        let waiting = futures::future::join_all((0..8).map(|_| ask()));
        tokio::pin!(waiting);
        assert!(futures::poll!(&mut waiting).is_pending(), "nothing has connected");
        link.give_up();
        assert!(waiting.await.iter().all(|came| matches!(came, Err(why) if matches!(**why, NoBridge::GivenUp))));
        assert_eq!(begun.load(Ordering::SeqCst), 1, "eight commands, one start");

        let next = ask();
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending(), "what asks afterwards has a start of its own");
        assert_eq!(begun.load(Ordering::SeqCst), 2);
        link.give_up();
        assert!(next.await.is_err());
    }

    // what this catches (Codex on #6601): one of two calls ending as their shared start is under way, and taking it from
    // the other; or the last one ending and leaving it.
    #[tokio::test]
    async fn a_start_lasts_until_the_last_call_that_wants_it_ends() {
        let manager = super::super::LiveKitAgentManager::new();
        let mut waiting = Box::pin(manager.link.connected(never_connects));
        assert!(futures::poll!(&mut waiting).is_pending());
        let shared = || matches!(&*manager.link.0.lock(), State::Starting(_));
        manager.session_ended("a", &std::collections::HashSet::from(["b".to_string()]));
        assert!(shared() && futures::poll!(&mut waiting).is_pending(), "the other call still wants it");
        manager.session_ended("b", &std::collections::HashSet::new());
        assert!(!shared());
        assert!(waiting.await.is_err(), "nobody does now");
    }

    // what this catches (Codex on #6601): an owner that ends without a word, its dead start joined by everyone who asks
    // after; or one that ends late and takes the start made since with it.
    #[tokio::test]
    async fn an_owner_gone_without_a_word_leaves_the_next_to_begin_afresh() {
        let link = Link::default();
        for _ in 0..2 {
            let gone = link.connected(|owned| {
                drop(owned);
                Ok(())
            }).await;
            assert!(matches!(gone, Err(why) if matches!(*why, NoBridge::OwnerGone)));
        }
        let held = std::cell::RefCell::new(Vec::new());
        let hold = |owned| {
            held.borrow_mut().push(owned);
            Ok(())
        };
        let mut first = Box::pin(link.connected(hold));
        assert!(futures::poll!(&mut first).is_pending());
        link.give_up();
        let mut second = Box::pin(link.connected(hold));
        assert!(futures::poll!(&mut second).is_pending());
        drop(held.borrow_mut().remove(0));
        assert!(first.await.is_err());
        let opened = Connection::unconnected().0;
        assert!(held.borrow_mut().remove(0).tell(Ok(Arc::clone(&opened))), "the late one took nothing of the next's");
        assert!(second.await.is_ok());
    }

    // what this catches: a bridge that connects just as its start is given up, kept though nobody wants it, or taking the
    // place of the start made since.
    #[tokio::test]
    async fn a_connection_that_comes_after_its_start_was_given_up_is_not_kept() {
        let link = Link::default();
        let held = std::cell::RefCell::new(Vec::new());
        let hold = |owned| {
            held.borrow_mut().push(owned);
            Ok(())
        };
        let mut first = Box::pin(link.connected(hold));
        assert!(futures::poll!(&mut first).is_pending());
        link.give_up();
        let mut second = Box::pin(link.connected(hold));
        assert!(futures::poll!(&mut second).is_pending());
        let late = held.borrow_mut().remove(0);
        assert!(!late.tell(Ok(Connection::unconnected().0)), "nobody wants it");
        assert!(first.await.is_err());
        assert!(futures::poll!(&mut second).is_pending(), "the start made since is still under way");
        let opened = Connection::unconnected().0;
        assert!(held.borrow_mut().remove(0).tell(Ok(Arc::clone(&opened))));
        assert!(Arc::ptr_eq(&second.await.expect("test: connected"), &opened));
    }
}
