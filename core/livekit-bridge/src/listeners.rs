//! Each call's listener room. The core's commands put one in and take one out; a room's own loop lets go of
//! its room when that room ends, and only of its own.
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use tokio::sync::RwLock;

pub(crate) struct Listeners<R>(RwLock<HashMap<String, Arc<R>>>);

impl<R> Default for Listeners<R> {
    fn default() -> Self {
        Self(RwLock::default())
    }
}

impl<R> Listeners<R> {
    /// Whether the call has a listener room: a start for it joins nothing.
    pub(crate) async fn holds(&self, call: &str) -> bool {
        self.0.read().await.contains_key(call)
    }

    /// Hold `room` as the call's listener. The answer is what the room's loop lets go with when it ends.
    pub(crate) async fn admit(&self, call: &str, room: R) -> Weak<R> {
        let room = Arc::new(room);
        let admitted = Arc::downgrade(&room);
        self.0.write().await.insert(call.to_string(), room);
        admitted
    }

    /// Take the call's room out, on the core's stop. The table is free again when this returns, before the
    /// caller closes the room and its loop comes to let go of it.
    pub(crate) async fn take(&self, call: &str) -> Option<Arc<R>> {
        self.0.write().await.remove(call)
    }

    /// A room that ended lets go of its call, so a later start joins anew. A newer room that holds the call by
    /// now is not this one's to let go of: it stays.
    pub(crate) async fn release(&self, call: &str, ended: &Weak<R>) {
        let mut held = self.0.write().await;
        if held
            .get(call)
            .is_some_and(|room| Weak::ptr_eq(&Arc::downgrade(room), ended))
        {
            held.remove(call);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: (1) a room that was lost staying in the table, so every later StartListener for its
    // call is answered "already active" by a dead room and the call stays deaf and blind; (2) a room's late
    // end letting go of the newer room that took its call, so the next start joins a second listener under
    // the same identity and the two replace each other in the room without end.
    #[tokio::test]
    async fn a_room_that_ended_lets_go_of_its_own_call_and_never_of_its_successor() {
        let listeners = Listeners::default();
        let lost = listeners.admit("call", "first").await;
        listeners.release("call", &lost).await;
        assert!(!listeners.holds("call").await, "its own end frees the call");

        let first = listeners.admit("call", "first").await;
        let stopped = listeners.take("call").await;
        assert!(stopped.is_some() && !listeners.holds("call").await);
        let second = listeners.admit("call", "second").await;
        drop(stopped);
        // the first room's end arrives after its successor was admitted
        listeners.release("call", &first).await;
        assert!(listeners.holds("call").await, "the successor stays");
        listeners.release("call", &second).await;
        assert!(!listeners.holds("call").await);
    }
}
