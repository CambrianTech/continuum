//! The filters one backend runs, each named by a compact id a plan carries.
//!
//! An id names ONE immutable stage: a compiled filter with one set of parameters. The planner shares a step between
//! chains when their filter ids and inputs are equal, so equal ids must mean equal bytes, and they do: new
//! parameters are a new stage under a new id ([`Filters::tuned`]), never a change behind an id a chain already
//! holds. A retired id is refused, and its place is reused under a new generation so an old id never names a
//! newer filter.

use std::sync::Arc;

use continuum_pass::filter::stage::Stage;
use continuum_pass::{Device, Refused};

/// One stage of one backend. Only the backend that gave it resolves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterId {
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
    places: Vec<Place<D>>,
}

/// One place an id can name: how many filters have been retired from it, and its stage while one is there.
struct Place<D: Device> {
    generation: u32,
    stage: Option<Arc<dyn Stage<D>>>,
}

impl<D: Device> Default for Filters<D> {
    fn default() -> Self {
        Self { places: Vec::new() }
    }
}

impl<D: Device> Filters<D> {
    pub(crate) fn add(&mut self, stage: Arc<dyn Stage<D>>) -> FilterId {
        match self.places.iter_mut().enumerate().find(|(_, place)| place.stage.is_none()) {
            Some((place, free)) => {
                free.stage = Some(stage);
                FilterId { place, generation: free.generation }
            }
            None => {
                self.places.push(Place { generation: 0, stage: Some(stage) });
                FilterId { place: self.places.len() - 1, generation: 0 }
            }
        }
    }

    pub(crate) fn get(&self, id: FilterId) -> Option<&Arc<dyn Stage<D>>> {
        self.places.get(id.place).filter(|place| place.generation == id.generation).and_then(|place| place.stage.as_ref())
    }

    pub(crate) fn tuned(&mut self, id: FilterId, params: &[u8]) -> Result<FilterId, Untuned> {
        let stage = self.get(id).ok_or(Untuned::NoFilter(id))?.tuned(params)?;
        Ok(self.add(stage))
    }

    /// Whether `id` named a filter until now. A submission in flight keeps the stage it holds.
    pub(crate) fn retire(&mut self, id: FilterId) -> bool {
        match self.places.get_mut(id.place) {
            Some(place) if place.generation == id.generation && place.stage.is_some() => {
                place.stage = None;
                place.generation = place.generation.wrapping_add(1);
                true
            }
            _ => false,
        }
    }
}
