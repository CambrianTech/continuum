//! One form a block holds: made once under a revision, served as long as that revision is current, gone only with its
//! block. The slot's lock is held while the form is made, so two readers asking at once share one
//! making instead of making it twice.

use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::encoders::Revision;

/// A form and the revision it was made under.
#[derive(Clone, Debug, PartialEq)]
pub struct Made<T> {
    pub revision: Revision,
    pub value: T,
}

/// Whether a read found the form held or made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fresh {
    Held,
    /// Made by this read, taking this long.
    Made(Duration),
}

pub(crate) struct Form<T> {
    slot: Mutex<Option<Made<T>>>,
}

impl<T: Clone> Form<T> {
    pub(crate) fn empty() -> Self {
        Self { slot: Mutex::new(None) }
    }

    /// The form under `revision`: the one held, or made now by `make` and kept.
    pub(crate) fn get_or_make(&self, revision: Revision, make: impl FnOnce() -> T) -> (Made<T>, Fresh) {
        let mut slot = self.slot.lock();
        match slot.as_ref() {
            Some(held) if held.revision == revision => (held.clone(), Fresh::Held),
            Some(_) | None => {
                let started = Instant::now();
                let made = Made { revision, value: make() };
                *slot = Some(made.clone());
                (made, Fresh::Made(started.elapsed()))
            }
        }
    }

    /// As [`Self::get_or_make`], for a form whose making can be refused: a refusal keeps nothing.
    pub(crate) fn try_get_or_make<E>(&self, revision: Revision, make: impl FnOnce() -> Result<T, E>) -> Result<(Made<T>, Fresh), E> {
        let mut slot = self.slot.lock();
        match slot.as_ref() {
            Some(held) if held.revision == revision => Ok((held.clone(), Fresh::Held)),
            Some(_) | None => {
                let started = Instant::now();
                let made = Made { revision, value: make()? };
                *slot = Some(made.clone());
                Ok((made, Fresh::Made(started.elapsed())))
            }
        }
    }

    /// Whether the form is held under `revision` now, without making it.
    pub(crate) fn holds(&self, revision: Revision) -> bool {
        self.slot.lock().as_ref().is_some_and(|held| held.revision == revision)
    }

}
