//! The filters one backend runs, each named by a compact id a plan carries.
//!
//! An id names ONE immutable stage: a compiled filter with one set of parameters. The planner shares a step between
//! chains when their filter ids and inputs are equal, so equal ids must mean equal bytes, and they do: new
//! parameters are a new stage under a new id ([`Filters::tuned`]), never a change behind an id a chain already
//! holds.
//!
//! An id is its registry's alone. Each registry takes its own number when it is made and stamps it in every id it
//! gives, so an id another backend gave (or this backend's predecessor, before it was made again) names nothing
//! here: it is refused where it is run, tuned or retired, never resolved to whatever sits at the same place. A
//! retired id is refused, and its place is reused under the next generation so an old id never names a newer
//! filter; a place whose generations are spent is never reused.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use continuum_pass::filter::stage::Stage;
use continuum_pass::{Device, Refused};

/// The number the next registry takes. Counted, never reused: a process cannot make 2^64 backends.
static REGISTRIES: AtomicU64 = AtomicU64::new(0);

/// One stage of one backend. Only the registry that gave it resolves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FilterId {
    registry: u64,
    place: usize,
    generation: u32,
}

/// Why a filter was not tuned.
#[derive(Debug, thiserror::Error)]
pub enum Untuned {
    #[error("{0:?} names no filter of this backend: it was retired, or another backend gave it")]
    NoFilter(FilterId),
    #[error(transparent)]
    Params(#[from] Refused),
}

pub(crate) struct Filters<D: Device> {
    registry: u64,
    places: Vec<Place<D>>,
}

/// One place an id can name: the generation its next filter takes (`None` once every generation was given and
/// retired: the place is spent), and its stage while one is there.
struct Place<D: Device> {
    generation: Option<u32>,
    stage: Option<Arc<dyn Stage<D>>>,
}

impl<D: Device> Default for Filters<D> {
    fn default() -> Self {
        Self { registry: REGISTRIES.fetch_add(1, Ordering::Relaxed), places: Vec::new() }
    }
}

impl<D: Device> Filters<D> {
    pub(crate) fn add(&mut self, stage: Arc<dyn Stage<D>>) -> FilterId {
        let registry = self.registry;
        for (place, at) in self.places.iter_mut().enumerate() {
            let empty = at.stage.is_none();
            if let (Some(generation), true) = (at.generation, empty) {
                at.stage = Some(stage);
                return FilterId { registry, place, generation };
            }
        }
        self.places.push(Place { generation: Some(0), stage: Some(stage) });
        FilterId { registry, place: self.places.len() - 1, generation: 0 }
    }

    /// The place `id` names, when this registry gave it and its filter is still there.
    fn place(&mut self, id: FilterId) -> Option<&mut Place<D>> {
        let own = id.registry == self.registry;
        self.places.get_mut(id.place).filter(|place| own && place.generation == Some(id.generation) && place.stage.is_some())
    }

    pub(crate) fn get(&self, id: FilterId) -> Option<&Arc<dyn Stage<D>>> {
        let own = id.registry == self.registry;
        self.places.get(id.place).filter(|place| own && place.generation == Some(id.generation)).and_then(|place| place.stage.as_ref())
    }

    pub(crate) fn tuned(&mut self, id: FilterId, params: &[u8]) -> Result<FilterId, Untuned> {
        let stage = self.get(id).ok_or(Untuned::NoFilter(id))?.tuned(params)?;
        Ok(self.add(stage))
    }

    /// Whether `id` named a filter until now. A submission in flight keeps the stage it holds.
    pub(crate) fn retire(&mut self, id: FilterId) -> bool {
        match self.place(id) {
            Some(place) => {
                place.stage = None;
                place.generation = id.generation.checked_add(1);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_pass::Cpu;
    use continuum_pass::filter::convolve::{Convolve3, Weights};
    use continuum_pass::filter::stage::Tuned;
    use continuum_pass::filter::Filtered;

    fn soft() -> Arc<dyn Stage<Cpu>> {
        match Filtered::<Convolve3, Cpu>::on(&Cpu) {
            Ok(compiled) => Arc::new(Tuned::new(Arc::new(compiled), Weights::SOFT)),
            Err(refused) => panic!("test: the reference device compiles its own body: {refused}"),
        }
    }

    // what this catches: an id resolved by a registry that never gave it (Codex on #6768: two backends each give
    // place 0 generation 0 to their first filter, so one ran, tuned and retired the other's stage, and a backend
    // made again resolved its predecessor's ids), and a place whose generations wrapped handing an old id a newer
    // filter.
    #[test]
    fn an_id_is_its_registrys_alone_and_a_spent_place_is_never_reused() {
        let (mut ours, mut theirs) = (Filters::<Cpu>::default(), Filters::<Cpu>::default());
        let (mine, other) = (ours.add(soft()), theirs.add(soft()));
        assert_ne!(mine, other, "the first filter of two registries");
        assert!(ours.get(other).is_none() && theirs.get(mine).is_none(), "neither runs the other's");
        assert!(matches!(ours.tuned(other, &[]), Err(Untuned::NoFilter(id)) if id == other), "nor tunes it");
        assert!(!ours.retire(other) && !theirs.retire(mine), "nor retires it");
        assert!(ours.get(mine).is_some() && theirs.get(other).is_some(), "each still has its own");
        // a backend made again: its predecessor's id names nothing in it, though the place is taken again
        let mut again = Filters::<Cpu>::default();
        let fresh = again.add(soft());
        assert!(again.get(mine).is_none() && again.get(fresh).is_some());
        // the last generation of a place: retired, the place is spent and the next filter takes a new place
        let Some(place) = ours.places.first_mut() else { panic!("test: the first filter has a place") };
        place.generation = Some(u32::MAX);
        let last = FilterId { generation: u32::MAX, ..mine };
        assert!(ours.get(last).is_some() && ours.retire(last) && !ours.retire(last));
        let next = ours.add(soft());
        assert!(next.place != last.place && ours.get(last).is_none() && ours.get(next).is_some(), "a spent place is never given again");
    }
}
