//! Each call's listener room. The core's commands put one in and take one out; a room's own loop lets go of
//! its room when that room ends, and only of its own.
use continuum_bridge_protocol::ListenerJoin;
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use tokio::sync::RwLock;

pub(crate) struct Listeners<R>(RwLock<Table<R>>);

struct Table<R> {
    held: HashMap<String, Held<R>>,
    /// Rooms admitted since this bridge started: the next one's number.
    admitted: u64,
}

struct Held<R> {
    room: Arc<R>,
    join: ListenerJoin,
}

/// A room as admitted: what its loop lets go with when it ends, and which join it is.
pub(crate) struct Admitted<R> {
    pub(crate) room: Weak<R>,
    pub(crate) join: ListenerJoin,
}

impl<R> Default for Listeners<R> {
    fn default() -> Self {
        Self(RwLock::new(Table { held: HashMap::new(), admitted: 0 }))
    }
}

impl<R> Listeners<R> {
    /// Whether the call has a listener room: a start for it joins nothing. `say` is told which join that room
    /// is while the table still holds it. A room's loop lets go of it here before it says the room ended, so
    /// what `say` says of the room is said before its end.
    pub(crate) async fn if_held(&self, call: &str, say: impl FnOnce(ListenerJoin)) -> bool {
        let table = self.0.read().await;
        let held = table.held.get(call);
        if let Some(held) = held {
            say(held.join);
        }
        held.is_some()
    }

    /// Hold `room` as the call's listener, under the next join number.
    pub(crate) async fn admit(&self, call: &str, room: R) -> Admitted<R> {
        let room = Arc::new(room);
        let admitted = Arc::downgrade(&room);
        let mut table = self.0.write().await;
        table.admitted += 1;
        let join = ListenerJoin(table.admitted);
        table.held.insert(call.to_string(), Held { room, join });
        Admitted { room: admitted, join }
    }

    /// Take the call's room out, on the core's stop. The table is free again when this returns, before the
    /// caller closes the room and its loop comes to let go of it.
    pub(crate) async fn take(&self, call: &str) -> Option<Arc<R>> {
        self.0.write().await.held.remove(call).map(|held| held.room)
    }

    /// A room that ended lets go of its call, so a later start joins anew. A newer room that holds the call by
    /// now is not this one's to let go of: it stays.
    pub(crate) async fn release(&self, call: &str, ended: &Weak<R>) {
        let mut table = self.0.write().await;
        if table
            .held
            .get(call)
            .is_some_and(|held| Weak::ptr_eq(&Arc::downgrade(&held.room), ended))
        {
            table.held.remove(call);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl<R> Listeners<R> {
        async fn holds(&self, call: &str) -> bool {
            self.if_held(call, |_| ()).await
        }
    }

    // what this catches: (1) a room that was lost staying in the table, so every later StartListener for its
    // call is answered "already active" by a dead room and the call stays deaf and blind; (2) a room's late
    // end letting go of the newer room that took its call, so the next start joins a second listener under
    // the same identity and the two replace each other in the room without end.
    #[tokio::test]
    async fn a_room_that_ended_lets_go_of_its_own_call_and_never_of_its_successor() {
        let listeners = Listeners::default();
        let lost = listeners.admit("call", "first").await;
        listeners.release("call", &lost.room).await;
        assert!(!listeners.holds("call").await, "its own end frees the call");

        let first = listeners.admit("call", "first").await;
        let stopped = listeners.take("call").await;
        assert!(stopped.is_some() && !listeners.holds("call").await);
        let second = listeners.admit("call", "second").await;
        drop(stopped);
        // the first room's end arrives after its successor was admitted
        listeners.release("call", &first.room).await;
        assert!(listeners.holds("call").await, "the successor stays");
        listeners.release("call", &second.room).await;
        assert!(!listeners.holds("call").await);
    }

    // what this catches: (1) two rooms of one call under one number, so the core takes the late end of the
    // first for the end of the second and joins a room the bridge is in; (2) a held room said ready after the
    // table let go of it, so its "ready" can follow its own end and the core keeps a room that is gone.
    #[tokio::test]
    async fn each_room_has_its_own_join_number_and_a_held_one_is_said_while_it_is_held() {
        let listeners = Listeners::default();
        let first = listeners.admit("call", "first").await;
        listeners.release("call", &first.room).await;
        let second = listeners.admit("call", "second").await;
        assert_ne!(first.join, second.join);

        let mut said = None;
        let held = listeners
            .if_held("call", |join| {
                // a room's loop cannot let go of it (and so cannot say its end) until this returns
                assert!(listeners.0.try_write().is_err());
                said = Some(join);
            })
            .await;
        assert!(held);
        assert_eq!(said, Some(second.join));
        assert!(!listeners.if_held("another call", |_| panic!("no room is held for it")).await);
    }
}
