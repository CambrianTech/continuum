//! One form a block holds: made once under a revision, placed in its home's region, served as long as that revision is
//! current, gone only with its block. A read is one wait-free load of the published form. No lock is held while a form
//! is made: a brief lock claims the making, the maker makes outside it and publishes, and a reader that arrives
//! meanwhile waits on that one making's completion (a page fault on in-flight I/O), never on a lock.

use std::convert::Infallible;
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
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

/// A making in flight: its revision and the cell its maker publishes into (`None`: it was refused).
type Making<E> = (Revision, Arc<OnceLock<Option<Made<E>>>>);

pub(crate) struct Form<E> {
    held: ArcSwapOption<Made<E>>,
    /// Held only to claim or clear a making, never across it.
    making: Mutex<Option<Making<E>>>,
}

impl<E: bytemuck::Pod> Form<E> {
    pub(crate) fn empty() -> Self {
        Self { held: ArcSwapOption::empty(), making: Mutex::new(None) }
    }

    fn current(&self, revision: Revision) -> Option<Made<E>> {
        self.held.load().as_ref().filter(|held| held.revision == revision).map(|held| Made::clone(held))
    }

    /// The form under `revision`: the one held, or made now by `make`, placed by `place` and published. A refusal
    /// publishes nothing; a reader that waited on it makes its own attempt.
    pub(crate) fn get_or_make<X>(
        &self,
        revision: Revision,
        make: impl FnOnce() -> Result<Arc<[E]>, X>,
        place: impl FnOnce(&[E]) -> Result<Stored<E>, PlaceRefused>,
    ) -> Result<(Made<E>, Fresh), Unmade<X>> {
        loop {
            if let Some(held) = self.current(revision) {
                return Ok((held, Fresh::Held));
            }
            let cell = Arc::new(OnceLock::new());
            let theirs = {
                let mut making = self.making.lock();
                match making.as_ref() {
                    Some((at, theirs)) if *at == revision => Some(Arc::clone(theirs)),
                    Some(_) | None => {
                        *making = Some((revision, Arc::clone(&cell)));
                        None
                    }
                }
            };
            match theirs {
                Some(theirs) => match theirs.wait() {
                    Some(made) => return Ok((made.clone(), Fresh::Held)),
                    None => continue, // their making was refused: try ours
                },
                None => return self.make(revision, &cell, make, place),
            }
        }
    }

    /// Make it outside any lock, publish it, and tell anyone waiting on this making.
    fn make<X>(
        &self,
        revision: Revision,
        cell: &Arc<OnceLock<Option<Made<E>>>>,
        make: impl FnOnce() -> Result<Arc<[E]>, X>,
        place: impl FnOnce(&[E]) -> Result<Stored<E>, PlaceRefused>,
    ) -> Result<(Made<E>, Fresh), Unmade<X>> {
        let started = Instant::now();
        let made = make().map_err(Unmade::Maker).and_then(|items| Ok(Made::new(revision, place(&items).map_err(Unmade::Place)?)));
        if let Ok(made) = &made {
            self.held.store(Some(Arc::new(Made::clone(made))));
        }
        let _told = cell.set(made.as_ref().ok().cloned()); // the only setter of its own cell
        {
            let mut making = self.making.lock();
            if making.as_ref().is_some_and(|(_, ours)| Arc::ptr_eq(ours, cell)) {
                *making = None;
            }
        }
        made.map(|made| (made, Fresh::Made(started.elapsed())))
    }

    /// Whether the form is held under `revision` now, without making it.
    pub(crate) fn holds(&self, revision: Revision) -> bool {
        self.current(revision).is_some()
    }
}
