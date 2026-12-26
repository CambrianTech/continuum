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

use super::Connection;

/// What came of a start: the connection, or why there is none.
pub(super) type Came = Result<Arc<Connection>, String>;

/// A start under way.
struct Start {
    came: watch::Receiver<Option<Came>>,
    /// Dropped, the start is given up: its owner hears that at once.
    _wanted: oneshot::Sender<()>,
}

#[derive(Default)]
struct State {
    connection: Option<Arc<Connection>>,
    starting: Option<Start>,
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
    pub(super) fn tell(self, came: Came) -> bool {
        let came = match (came, self.link.upgrade()) {
            (Ok(opened), Some(link)) => {
                let mut state = link.lock();
                if state.starting.as_ref().is_some_and(|start| self.says.subscribe().same_channel(&start.came)) {
                    *state = State { connection: Some(Arc::clone(&opened)), starting: None };
                    Ok(opened)
                } else {
                    drop(state);
                    opened.end();
                    Err("the start was given up as the bridge connected".to_string())
                }
            }
            (Ok(opened), None) => {
                opened.end();
                Err("nothing wants a bridge any more".to_string())
            }
            (Err(why), link) => {
                if let Some(link) = link {
                    let mut state = link.lock();
                    if state.starting.as_ref().is_some_and(|start| self.says.subscribe().same_channel(&start.came)) {
                        state.starting = None;
                    }
                }
                Err(why)
            }
        };
        let kept = came.is_ok();
        self.says.send_replace(Some(came));
        kept
    }
}

#[derive(Default)]
pub(super) struct Link(Arc<Mutex<State>>);

impl Link {
    /// The live connection, or none.
    pub(super) fn live(&self) -> Option<Arc<Connection>> {
        self.0.lock().connection.as_ref().filter(|connection| connection.alive()).map(Arc::clone)
    }

    /// The live connection, or what comes of the start under way, or of the one `begin` makes.
    ///
    /// A bridge that ended before it answered any command would end so again, and its end is itself what asks for it
    /// next (`Changed`): it is not started again until a call's session begins or ends ([`Self::forget_ended`]).
    pub(super) async fn connected(&self, begin: impl FnOnce(Owned) -> Result<(), String>) -> Came {
        let mut came = {
            let mut state = self.0.lock();
            match (&state.connection, &state.starting) {
                (Some(live), _) if live.alive() => return Ok(Arc::clone(live)),
                (_, Some(start)) => start.came.clone(),
                (Some(last), None) if !last.answered.load(Ordering::Acquire) => {
                    return Err("the bridge ended before it answered anything: it is started again when a call begins or ends".to_string());
                }
                (_, None) => {
                    let (says, came) = watch::channel(None);
                    let (wanted, given_up) = oneshot::channel();
                    begin(Owned { given_up, says, link: Arc::downgrade(&self.0) })?;
                    state.starting = Some(Start { came: came.clone(), _wanted: wanted });
                    came
                }
            }
        };
        let told = came.wait_for(Option::is_some).await;
        match told.as_deref() {
            Ok(Some(came)) => came.clone(),
            Ok(None) | Err(_) => Err("the bridge's owner ended before it said what came of the start".to_string()),
        }
    }

    /// Give up the start under way, if there is one.
    pub(super) fn give_up(&self) {
        let start = self.0.lock().starting.take();
        drop(start); // dropped outside the lock: what it wakes may take it
    }

    /// Hold nothing of a connection that ended against the next one.
    pub(super) fn forget_ended(&self) {
        let mut state = self.0.lock();
        if state.connection.as_ref().is_some_and(|last| !last.alive()) {
            state.connection = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A start whose bridge stays up and never connects: its owner waits to be told it is given up.
    fn never_connects(owned: Owned) -> Result<(), String> {
        std::thread::spawn(move || {
            let Owned { mut given_up, says, link } = owned;
            let _ = futures::executor::block_on(&mut given_up);
            Owned { given_up, says, link }.tell(Err("given up".to_string()))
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
        assert!(waiting.await.iter().all(|came| matches!(came, Err(why) if why == "given up")));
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
        let shared = || manager.link.0.lock().starting.is_some();
        manager.session_ended("a", &std::collections::HashSet::from(["b".to_string()]));
        assert!(shared() && futures::poll!(&mut waiting).is_pending(), "the other call still wants it");
        manager.session_ended("b", &std::collections::HashSet::new());
        assert!(!shared());
        assert!(waiting.await.is_err(), "nobody does now");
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
