//! One form a block holds: made once under a revision, placed in its home's region, served as long as that revision is
//! current, gone only with its block. The slot's lock is held while the form is made, so two readers asking at once
//! share one making instead of making it twice.

use std::convert::Infallible;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::encoders::Revision;
use super::home::{PlaceRefused, Stored};

/// A form and the revision it was made under, read where it lies.
pub struct Made<E> {
    pub revision: Revision,
    stored: Stored<E>,
    kind: PhantomData<fn() -> E>,
}

impl<E> Clone for Made<E> {
    fn clone(&self) -> Self {
        Self { revision: self.revision, stored: self.stored.clone(), kind: PhantomData }
    }
}

impl<E: bytemuck::Pod> Made<E> {
    pub(crate) fn new(revision: Revision, stored: Stored<E>) -> Self {
        Self { revision, stored, kind: PhantomData }
    }

    /// Read its items where they lie.
    pub fn read<R>(&self, read: impl FnOnce(&[E]) -> R) -> R {
        self.stored.read(read)
    }

    /// The bytes it holds.
    pub fn bytes(&self) -> usize {
        self.stored.bytes()
    }
}

/// Whether a read found the form held or made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fresh {
    Held,
    /// Made by this read, taking this long (making and placing).
    Made(Duration),
}

/// Why a form was not made: its maker refused, or it found no place.
#[derive(Clone, Debug)]
pub(crate) enum Unmade<X> {
    Maker(X),
    Place(PlaceRefused),
}

impl Unmade<Infallible> {
    pub(crate) fn place(self) -> PlaceRefused {
        match self {
            Unmade::Maker(never) => match never {},
            Unmade::Place(refused) => refused,
        }
    }
}

pub(crate) struct Form<E> {
    slot: Mutex<Option<Made<E>>>,
}

impl<E: bytemuck::Pod> Form<E> {
    pub(crate) fn empty() -> Self {
        Self { slot: Mutex::new(None) }
    }

    /// The form under `revision`: the one held, or made now by `make`, placed by `place` and kept. A refusal keeps
    /// nothing.
    pub(crate) fn get_or_make<X>(
        &self,
        revision: Revision,
        make: impl FnOnce() -> Result<Arc<[E]>, X>,
        place: impl FnOnce(&[E]) -> Result<Stored<E>, PlaceRefused>,
    ) -> Result<(Made<E>, Fresh), Unmade<X>> {
        let mut slot = self.slot.lock();
        match slot.as_ref() {
            Some(held) if held.revision == revision => Ok((held.clone(), Fresh::Held)),
            Some(_) | None => {
                let started = Instant::now();
                let items = make().map_err(Unmade::Maker)?;
                let made = Made::new(revision, place(&items).map_err(Unmade::Place)?);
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
