//! One publication's authorized, due views before a producer allocates or moves pixels.
//!
//! Invariant: a second consumer adds no work for an identical resolved view.
//! A rare detail request never raises the cost of every preview. Camera and
//! renderer adapters supply the same descriptors. SAGE owns placement, cadence,
//! access, allocation and completion. See SAGE-MEDIA-ENDPOINTS.md.

#![doc = include_str!("../README.md")]

mod backend;
pub use backend::{Backend, Input, Tile};
mod graph;
pub use graph::{Applied, Batch, FrameGraph, Pipeline, Port};

use continuum_frame::{FrameView, PixelCrop, Pixels, Preview, Region, SurfaceDesc};
use std::num::NonZeroU32;

/// Limit the upright crop before a transfer. Native resolution is explicit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    Within(Preview),
    Native,
    /// A caller with an exact output contract, independent of layout changes.
    Requested(NonZeroU32, NonZeroU32),
}

impl Scale {
    /// Single-view path. Resolve only after acquiring the current surface.
    pub fn view(self, surface: SurfaceDesc, region: Region) -> FrameView {
        self.resolve(surface, region).0
    }

    fn resolve(self, surface: SurfaceDesc, region: Region) -> (FrameView, PixelCrop) {
        let crop = region.pixels(surface.upright_size());
        let native = (crop.width, crop.height);
        let size = match self {
            Self::Within(limit) => limit.fit(native),
            Self::Native => native,
            Self::Requested(width, height) => (width, height),
        };
        (
            FrameView {
                surface,
                region,
                size,
            },
            crop,
        )
    }
}

/// Source planes required by a pass. Packed sources need a shader for luma.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    Luma,
    Color,
}

/// K identifies compatible output semantics within one authorized sharing group.
/// Include transforms beyond the source rotation, filter, redaction, color
/// conversion and model revisions whenever they affect the requested result.
#[derive(Debug, Clone, Copy)]
pub struct Request<K> {
    pub region: Region,
    pub scale: Scale,
    pub channels: Channels,
    pub output: K,
}

/// An operation on a particular capture. This is neither a grant nor a lease.
#[derive(Debug, PartialEq)]
pub struct View<K> {
    pub input: FrameView,
    pub channels: Channels,
    pub output: K,
    crop: PixelCrop,
}

impl<K> View<K> {
    /// Upright coordinates. The adapter applies the source rotation once.
    pub fn crop(&self) -> PixelCrop {
        self.crop
    }

    /// How many input planes must be bound. Limited-range Y may still
    /// require normalization even when no chroma plane is needed.
    pub fn planes(&self) -> usize {
        match (self.channels, self.input.surface.pixels) {
            (Channels::Luma, Pixels::Nv12(_) | Pixels::I420(_)) => 1,
            (_, pixels) => pixels.planes(),
        }
    }

    /// Output samples per channel, excluding stride, scratch and codec storage.
    pub fn area(&self) -> u64 {
        let (w, h) = self.input.size;
        u64::from(w.get()) * u64::from(h.get())
    }
}

/// Reusable descriptor scratch for one producer. No frame-sized storage,
/// handle table, locks, per-viewer buffers or retained source references.
pub struct Planner<K> {
    views: Vec<View<K>>,
}

impl<K> Default for Planner<K> {
    fn default() -> Self {
        Self { views: Vec::new() }
    }
}

impl<K: Eq> Planner<K> {
    /// Plan one capture. The caller associates each due consumer with a slot
    /// in the returned slice using the callback. Slots expire with this batch.
    /// A small linear scan touches only distinct views for this source.
    pub fn plan<I, R>(
        &mut self,
        source: SurfaceDesc,
        due: I,
        mut bind: impl FnMut(R, usize),
    ) -> &[View<K>]
    where
        I: IntoIterator<Item = (R, Request<K>)>,
    {
        self.views.clear();
        for (reader, request) in due {
            bind(reader, self.slot(source, request));
        }
        &self.views
    }

    /// The slot of one request in the capture being planned: an equal view already asked for, or a new one.
    pub(crate) fn slot(&mut self, source: SurfaceDesc, request: Request<K>) -> usize {
        let (input, crop) = request.scale.resolve(source, request.region);
        let existing = self.views.iter().position(|view| {
            view.crop == crop
                && view.input.size == input.size
                && view.channels == request.channels
                && view.output == request.output
        });
        match existing {
            Some(slot) => slot,
            None => {
                self.views.push(View {
                    input,
                    crop,
                    channels: request.channels,
                    output: request.output,
                });
                self.views.len() - 1
            }
        }
    }
}

#[cfg(test)]
mod tests;
