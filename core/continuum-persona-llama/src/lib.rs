//! The persona engine's [`Tier`](continuum_persona_engine::residency::Tier) over the fork's native
//! persona blocks: one libllama context, two execution streams, and every other mind's blocks held in
//! RAM as she left them. The pipeline ([`continuum_persona_engine::pipeline::Roles`]) decides when a
//! mind moves; this adapter only performs the move (a native save out, a native bind in) and reports
//! it landed.

mod unified_tier;
pub mod kv_pager;

pub use unified_tier::{HandOverCost, HandedOver, KeptAt, KeptBackRefusal, KeptContent, KeptKey, KeptRefusal, KeptSeal, KeptTake, Leaving, Lost, Restored, RowsDigest, Seal, SealedName, TakenBack};
pub use unified_tier::{Sight, SightError, SightStep, ViewInput};
pub use unified_tier::{base_genes, Blocks, Decoded, Genes, HandOverRefusal, KvCopied, KvHome, LiveFiles, GeneBlock, Held, LearnReply, Moved, Learns, Rebind, Step, Stream, Tokens, UnifiedTier, worth_a_row};
