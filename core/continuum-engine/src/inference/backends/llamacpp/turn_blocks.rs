//! Her turns as blocks (CONTINUUM-ENGINE.md §6, "An item carries its form"): the ids she generated are born as one
//! block in token form, shared by content on this node's library, and decoded to text only when a reader asks. The
//! engine reads its ids back when her turn is sent again, so her own generation is never re-rendered from text.

use std::num::NonZeroUsize;
use std::sync::{Arc, Weak};

use continuum_context::block::{Birth, Change, EmbedRefused, Encoders, Embed, Kind, Library, MemoryBlock, Origin, Revision, Watch};
use continuum_context::cause::ElementId;
use llama::Model;

use super::ModelEncoder;

/// How many of a generated span's recent states it keeps: its tokens and, once read, its text.
const KEEP: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1);

/// The node's runtime for her generated spans under one loaded model.
pub struct TurnBlocks {
    library: Library,
    encoders: Encoders,
    regions: Arc<dyn continuum_blocks::Regions>,
    cache: Arc<dyn Watch>,
    /// Rendered pieces that arrived under this runtime: each arrival's occurrence id.
    arrivals: std::sync::atomic::AtomicU64,
}

/// Why her turn could not be held as a block.
#[derive(Debug, Clone)]
pub enum TurnBlockRefused {
    /// The node has no resource board to lease a block's region on (a process with no daemon).
    NoBoard,
    /// The model's tokenizer could not name its vocabulary.
    Encoder(String),
    /// The board gave no place for the span's forms.
    Place(continuum_context::block::PlaceRefused),
    /// The flash tier's directory could not be made.
    Flash(continuum_kernel::resources::topology::NoScratch),
}

impl std::fmt::Display for TurnBlockRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBoard => f.write_str("no resource board to lease a block's region on"),
            Self::Encoder(why) => write!(f, "the model's tokenizer: {why}"),
            Self::Place(why) => write!(f, "no place for her span's forms: {why:?}"),
            Self::Flash(why) => write!(f, "the flash tier's directory: {why}"),
        }
    }
}

/// A form that found no place, as the request it refused: the board's `NoRoom` is a wait for room, typed; any
/// other refusal is a fault of the request.
pub(crate) fn place_refused(refused: &continuum_context::block::PlaceRefused) -> continuum_types::ai::inference_error::InferenceError {
    use continuum_blocks::RegionRefusal;
    use continuum_context::block::PlaceRefused;
    match refused {
        PlaceRefused::Region(region) => match region.as_ref() {
            RegionRefusal::NoRoom { bytes, tier } => continuum_types::ai::inference_error::InferenceError::NoPlace {
                bytes: *bytes,
                tier: *tier,
                consumer: continuum_kernel::resources::topology::region_consumer(*tier),
            },
            RegionRefusal::Empty | RegionRefusal::Layout { .. } | RegionRefusal::OutOfMemory { .. } | RegionRefusal::NotHost { .. } | RegionRefusal::Mapping(_) => {
                continuum_types::ai::inference_error::InferenceError::Transient(format!("no place for her prompt's forms: {region}"))
            }
        },
        PlaceRefused::Unfit(unfit) => continuum_types::ai::inference_error::InferenceError::Transient(format!("no place for her prompt's forms: {unfit:?}")),
    }
}

impl From<TurnBlockRefused> for continuum_types::ai::inference_error::InferenceError {
    fn from(refused: TurnBlockRefused) -> Self {
        match &refused {
            TurnBlockRefused::Place(place) => place_refused(place),
            TurnBlockRefused::NoBoard | TurnBlockRefused::Encoder(_) | TurnBlockRefused::Flash(_) => Self::Transient(refused.to_string()), // cold: refusal path
        }
    }
}

impl TurnBlocks {
    /// The runtime for `model`'s spans. Token ids are host bytes the CPU reads into each batch, so their forms live on
    /// host memory (`Ram`) whatever the device; a region the board cannot keep in memory goes to the flash scratch.
    pub fn of(model: Arc<Model>) -> Result<Self, TurnBlockRefused> {
        use continuum_kernel::resources::topology::{NoNode, Topology};
        let topology = Topology::node(continuum_blocks::TierKind::Ram).map_err(|no| match no {
            NoNode::Board => TurnBlockRefused::NoBoard,
            NoNode::Flash(why) => TurnBlockRefused::Flash(why),
        })?;
        Self::with(model, Arc::new(topology))
    }

    /// The runtime for `model`'s spans with their forms in `regions` (the node's board in [`Self::of`]).
    pub(crate) fn with(model: Arc<Model>, regions: Arc<dyn continuum_blocks::Regions>) -> Result<Self, TurnBlockRefused> {
        let encode = ModelEncoder::of(model).map_err(|refused| TurnBlockRefused::Encoder(refused.0.to_string()))?; // cold: refusal path of the engine's one block runtime build
        Ok(Self { library: Library::default(), encoders: Encoders { encode: Arc::new(encode), embed: Arc::new(NoEmbedder) }, regions, cache: Arc::new(Told), arrivals: std::sync::atomic::AtomicU64::new(0) })
    }

    /// The loaded model's vocabulary: the revision her spans' ids are decoded in.
    pub fn revision(&self) -> Revision {
        self.encoders.encode.revision()
    }

    /// Her generated `ids` for the act `generation`, at engine frame `frame`: the block alive for those ids under this
    /// tokenizer, else a new one in token form.
    pub fn generated(&self, generation: continuum_types::ai::types::RequestId, ids: &[i32], frame: u64) -> Result<Arc<MemoryBlock>, TurnBlockRefused> {
        let id = generation.as_uuid();
        let birth = Birth {
            id: ElementId::of(&[b"generated", id.as_bytes()]),
            origin: Origin { kind: Kind::Generated, from: ElementId::of(&[b"act", id.as_bytes()]) },
            under: None,
            encoders: Encoders { encode: Arc::clone(&self.encoders.encode), embed: Arc::clone(&self.encoders.embed) },
            regions: Arc::clone(&self.regions),
            cache: Arc::clone(&self.cache),
            frame,
            keep: KEEP,
        };
        let (block, found) = self.library.tokens(birth, ids).map_err(TurnBlockRefused::Place)?;
        continuum_base::probe!(class = "blocks.generated.held", generation = %generation, tokens = ids.len() as u64, shared = ?found, "her generated span held as a block in token form");
        Ok(block)
    }
}

impl TurnBlocks {
    /// A rendered piece of her prompt (the text a splice holds between her spans): the block alive for those bytes,
    /// else a new one. Its tokens are made once, the first time the engine reads it, and kept while a stream holds it,
    /// so the same head sent again is never tokenized again.
    pub fn rendered(&self, text: &str, frame: u64) -> Result<Arc<MemoryBlock>, TurnBlockRefused> {
        // this arrival is its own occurrence; the library shares one block per content among them
        let birth = Birth {
            id: ElementId::of(&[b"rendered", &self.arrivals.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_le_bytes()]),
            origin: Origin { kind: Kind::Message, from: ElementId::of(&[b"rendered"]) },
            under: None,
            encoders: Encoders { encode: Arc::clone(&self.encoders.encode), embed: Arc::clone(&self.encoders.embed) },
            regions: Arc::clone(&self.regions),
            cache: Arc::clone(&self.cache),
            frame,
            keep: KEEP,
        };
        self.library.bytes(birth, text.as_bytes()).map(|(block, _)| block).map_err(TurnBlockRefused::Place)
    }
}

/// No embedder serves her generated spans yet: an embedding asked of one is refused by name, never zeros.
struct NoEmbedder;

impl Embed for NoEmbedder {
    fn revision(&self) -> Revision {
        Revision(0)
    }
    fn embed(&self, _bytes: &[u8]) -> Result<Arc<[f32]>, EmbedRefused> {
        Err(EmbedRefused::Unloaded)
    }
}

/// The cache her spans tell their changes to: none schedules their forms yet, so a change is heard by nobody.
struct Told;

impl Watch for Told {
    fn changed(&self, _block: Weak<MemoryBlock>, _change: Change) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_blocks::{RegionRefusal, TierKind};
    use continuum_context::block::PlaceRefused;
    use std::sync::Arc;

    // what this catches: the 5090 (2026-12-14), the board's NoRoom stringified into a deliberation fault 1,238
    // times. It reaches the caller typed, so the turn parks on room; any other refusal stays the request's fault.
    #[test]
    fn a_board_with_no_room_is_a_typed_wait_and_any_other_refusal_a_fault() {
        let no_room = PlaceRefused::Region(Arc::new(RegionRefusal::NoRoom { bytes: 52_651, tier: TierKind::Flash }));
        assert_eq!(
            continuum_types::ai::inference_error::InferenceError::from(TurnBlockRefused::Place(no_room)),
            continuum_types::ai::inference_error::InferenceError::NoPlace { bytes: 52_651, tier: TierKind::Flash, consumer: continuum_kernel::resources::topology::WORKING_CONSUMER_ID }
        );
        let empty = PlaceRefused::Region(Arc::new(RegionRefusal::Empty));
        assert!(matches!(
            continuum_types::ai::inference_error::InferenceError::from(TurnBlockRefused::Place(empty)),
            continuum_types::ai::inference_error::InferenceError::Transient(_)
        ));
    }
}
