//! A state with one writer, said on the bus at every change: the one owner of "something anyone may read, and react to
//! when it turns". The writer changes the value and says it under one lock, so the bus's order is the order of the
//! changes; readers read the topic (`Bus::reader`), newest by handle, and a wait for a condition is
//! [`Reader::wait_for`](continuum_flow::dataflow::Reader::wait_for): it ends when the writer says what it waits for.
//! Nothing beside it holds a private copy (a `tokio::sync::watch` per owner, a task per reaction), so every state gets
//! the topic's revisions, provenance and observation once.

use std::sync::Arc;

use continuum_flow::dataflow::{Ended, Reader};

use super::Source;

/// The one writer of a state topic, and its value now. Cloned by handle: every clone writes the same topic.
pub struct State<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for State<T> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

struct Inner<T> {
    /// The writer and the value it said last, held across every change and its saying: the bus's order is the order of
    /// the changes, and the value now is the handle the readers hold.
    said: parking_lot::Mutex<Said<T>>,
    readers: Reader<T>,
}

struct Said<T> {
    source: Source<T>,
    now: Arc<T>,
}

impl<T: Clone + Send + Sync + 'static> State<T> {
    /// The state `source` (its topic's one writer, [`Source::on`]) says, starting at `initial`. `initial` is said
    /// before this returns, so a reader that arrives at any time reads a value, never an empty topic.
    pub fn of(mut source: Source<T>, initial: T) -> Self {
        let readers = source.reader();
        let now = Arc::new(initial);
        source.say_shared(Arc::clone(&now));
        Self { inner: Arc::new(Inner { said: parking_lot::Mutex::new(Said { source, now }), readers }) }
    }

    /// The value now, by handle.
    pub fn now(&self) -> Arc<T> {
        Arc::clone(&self.inner.said.lock().now)
    }

    /// A reader of the value now and of every change, that cannot write it.
    pub fn reader(&self) -> StateReader<T> {
        StateReader { state: self.clone(), changes: self.inner.readers.clone() }
    }

    /// Replace the value; returns the one it replaced.
    pub fn replace(&self, next: T) -> Arc<T> {
        let mut said = self.inner.said.lock();
        let next = Arc::new(next);
        said.source.say_shared(Arc::clone(&next));
        std::mem::replace(&mut said.now, next)
    }

    /// Change the value; said only when `change` says it changed it. Returns whether it did.
    pub fn change(&self, change: impl FnOnce(&mut T) -> bool) -> bool {
        let mut said = self.inner.said.lock();
        let mut next = T::clone(&said.now);
        let changed = change(&mut next);
        if changed {
            let next = Arc::new(next);
            said.source.say_shared(Arc::clone(&next));
            said.now = next;
        }
        changed
    }
}

/// A state's reader: its value now (never empty: the writer said one before handing out any reader) and a wait for the
/// value a condition accepts. It cannot write.
pub struct StateReader<T> {
    state: State<T>,
    changes: Reader<T>,
}

impl<T> Clone for StateReader<T> {
    fn clone(&self) -> Self {
        Self { state: self.state.clone(), changes: self.changes.clone() }
    }
}

impl<T: Clone + Send + Sync + 'static> StateReader<T> {
    /// The value now, by handle.
    pub fn now(&self) -> Arc<T> {
        self.state.now()
    }

    /// The first value, the current one included, that `wanted` accepts; [`Ended`] when the writer goes away first.
    pub async fn wait_for(&mut self, wanted: impl Fn(&T) -> bool) -> Result<Arc<T>, Ended> {
        self.changes.wait_for(wanted).await.map(|snapshot| snapshot.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::{Bus, Key};
    use continuum_flow::dataflow::TopicName;

    const TOPIC: TopicName = TopicName("test/state");

    // what this catches: a state whose readers see a different order or value than its writer made, a wait that
    // misses a value said before it began, or a second writer on one state.
    #[tokio::test]
    async fn readers_see_every_change_in_order_and_a_wait_ends_on_the_value_it_waits_for() {
        let bus = Bus::new();
        let state = State::of(Source::on(&bus, TOPIC, Key::ONE, "test-state").expect("test: the first claim"), 1u32);
        assert!(Source::<u32>::on(&bus, TOPIC, Key::ONE, "second").is_err(), "one writer");
        let mut reader = state.reader();
        assert_eq!(*state.replace(2), 1);
        assert!(!state.change(|_| false), "an unchanged value is not said");
        assert!(state.change(|value| { *value += 1; true }));
        let three = reader.wait_for(|value| *value == 3).await.expect("test: the writer lives");
        assert_eq!((*three, *reader.now()), (3, 3));
        let waiter = tokio::spawn({
            let mut reader = state.reader();
            async move { reader.wait_for(|value| *value >= 5).await.map(|five| *five) }
        });
        state.replace(5);
        assert_eq!(waiter.await.expect("test: joined"), Ok(5));
    }
}
