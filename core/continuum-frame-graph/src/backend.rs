//! Source selection precedes native import. Neither the graph nor the
//! compositor needs a common raw pointer type or a full mosaic allocation.

use crate::Batch;
use continuum_frame::{PixelCrop, Region, SurfaceDesc};

/// One synchronized publication. T is a backend-specific source token, such
/// as a capture slot with its generation, completion event and calibration.
/// Bounds are conservative, normalized on the upright virtual canvas.
/// Include overlap and any source sampling halo needed by the mapping.
pub struct Tile<T> {
    pub bounds: Region,
    pub source: T,
}

/// One contribution to a virtual canvas. Preserve the entire placement
/// when sampling a partial intersection so the crop does not stretch it.
pub struct Input<T> {
    pub placement: PixelCrop,
    pub source: T,
}

fn overlaps(a: PixelCrop, b: PixelCrop) -> bool {
    a.left < b.left + b.width.get()
        && b.left < a.left + a.width.get()
        && a.top < b.top + b.height.get()
        && b.top < a.top + a.height.get()
}

/// An adapter for a native queue. Import only selected sources and validate
/// their generations, permissions, synchronization and coverage before use.
/// Keep acquired leases in the completion owner through the final device
/// read, even on cancellation or partial submission. A ticket may be dropped
/// without waiting. It must never be the only owner of in-flight storage.
pub trait Backend<K, F, T> {
    type Ticket;
    type Error;

    /// Encode once for all outputs. Copy descriptors as needed before
    /// returning; the graph can immediately plan the next capture.
    fn submit(
        &mut self,
        batch: &Batch<'_, K, F>,
        inputs: impl Iterator<Item = Input<T>>,
    ) -> Result<Self::Ticket, Self::Error>;
}

impl<K, F> Batch<'_, K, F> {
    /// A logical surface for the whole publication, including its identity.
    pub fn canvas(&self) -> Option<SurfaceDesc> {
        self.views.first().map(|v| v.input.surface)
    }

    /// Reuse the same filter chains for one native plane set or N tiles.
    /// An idle batch never enters the backend. A demanded but absent source
    /// set reaches the backend for its explicit missing-data policy.
    pub fn submit<T, B: Backend<K, F, T>>(
        &self,
        backend: &mut B,
        tiles: impl IntoIterator<Item = Tile<T>>,
    ) -> Result<Option<B::Ticket>, B::Error> {
        let Some(canvas) = self.canvas() else {
            return Ok(None);
        };
        let size = canvas.upright_size();
        let inputs = tiles.into_iter().filter_map(|tile| {
            let placement = tile.bounds.pixels(size);
            self.views
                .iter()
                .any(|v| overlaps(v.crop(), placement))
                .then_some(Input {
                    placement,
                    source: tile.source,
                })
        });
        backend.submit(self, inputs).map(Some)
    }
}
