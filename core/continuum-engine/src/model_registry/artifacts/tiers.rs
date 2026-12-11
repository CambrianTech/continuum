//! The quant tiers of one model that this node holds: a Held fact
//! (docs/cognition/DYNAMIC-PERSONA-AND-MODEL.md, section 0, slice 1).
//!
//! A publisher ships one model at several quantizations in one repository, and a node can hold more
//! than one. Which of them is served is chosen by the planner against the node's budget; this module
//! only says what is on disk, each tier named by what its own header declares and sized by all of
//! its shards. The file's modification time is never read: Q8_0 arriving after Q4_K_M made the M5's
//! Qwen4 a 49 GB model it could not serve (2026-12-10).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use candle_core::quantized::gguf_file::Content;

/// A quantization tier as the artifact declares it: `general.file_type`, llama.cpp's `llama_ftype`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct QuantTier(pub u32);

impl std::fmt::Display for QuantTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The names of `enum llama_ftype` (vendor/llama.cpp/include/llama.h), the ones publishers put
        // in file names. A value this table does not name prints as its number.
        let name = match self.0 {
            0 => "F32",
            1 => "F16",
            2 => "Q4_0",
            3 => "Q4_1",
            7 => "Q8_0",
            8 => "Q5_0",
            9 => "Q5_1",
            10 => "Q2_K",
            11 => "Q3_K_S",
            12 => "Q3_K_M",
            13 => "Q3_K_L",
            14 => "Q4_K_S",
            15 => "Q4_K_M",
            16 => "Q5_K_S",
            17 => "Q5_K_M",
            18 => "Q6_K",
            19 => "IQ2_XXS",
            20 => "IQ2_XS",
            21 => "Q2_K_S",
            22 => "IQ3_XS",
            23 => "IQ3_XXS",
            24 => "IQ1_S",
            25 => "IQ4_NL",
            26 => "IQ3_S",
            27 => "IQ3_M",
            28 => "IQ2_S",
            29 => "IQ2_M",
            30 => "IQ4_XS",
            31 => "IQ1_M",
            32 => "BF16",
            36 => "TQ1_0",
            37 => "TQ2_0",
            other => return write!(f, "ftype {other}"),
        };
        f.write_str(name)
    }
}

/// One tier of a model on this node's disk.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HeldTier {
    /// What the artifact declares; `None` when its header states no file type (a hand-made GGUF).
    pub tier: Option<QuantTier>,
    /// The file a loader is given: the first shard of a split set, or the single file.
    pub first: PathBuf,
    /// Every shard's bytes on disk.
    pub bytes: u64,
}

/// Why a file among a model's GGUFs could not be placed in a tier.
#[derive(Debug, thiserror::Error)]
pub enum TierUnread {
    #[error("{path}: {why}")]
    Header { path: PathBuf, why: String },
}

/// The tiers held among `files`, the main-model GGUFs found for one model (every shard of every
/// set may be listed; a set counts once). Largest first: for one model, more bytes are more of its
/// weights' precision kept, so the order is the order a planner tries them in. A tier found twice (the
/// same quant in two snapshots) is held once, at its first path, so a tier names one artifact.
pub fn held_tiers(files: &[PathBuf]) -> Result<Vec<HeldTier>, TierUnread> {
    let firsts: BTreeSet<PathBuf> = files.iter().filter_map(|file| super::shard_set(file).into_iter().next()).collect();
    let mut held = Vec::with_capacity(firsts.len());
    for first in firsts {
        let tier = declared_tier(&first)?;
        let bytes = super::total_gguf_bytes(&first);
        held.push(HeldTier { tier, first, bytes });
    }
    held.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.first.cmp(&b.first)));
    let mut seen = BTreeSet::new();
    held.retain(|tier| seen.insert(tier.tier));
    Ok(held)
}

/// A header read once per file as it is on disk (its length and modified time): a model's rows are
/// resolved on every plan, and a GGUF header carries its whole vocabulary.
pub(super) fn declared_tier(first: &Path) -> Result<Option<QuantTier>, TierUnread> {
    type Read = (u64, std::time::SystemTime, Option<QuantTier>);
    static READ: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<PathBuf, Read>>> = std::sync::OnceLock::new();
    let unread = |why: String| TierUnread::Header { path: first.to_path_buf(), why };
    let on_disk = std::fs::metadata(first).map_err(|e| unread(e.to_string()))?;
    let modified = on_disk.modified().map_err(|e| unread(e.to_string()))?;
    let read = READ.get_or_init(Default::default);
    if let Some((len, at, tier)) = read.lock().get(first) {
        if (*len, *at) == (on_disk.len(), modified) {
            return Ok(*tier);
        }
    }
    let mut file = std::fs::File::open(first).map_err(|e| unread(e.to_string()))?;
    let content = Content::read(&mut file).map_err(|e| unread(e.to_string()))?;
    let tier = crate::inference_capability::gguf_keys::file_type(&content).map(QuantTier);
    read.lock().insert(first.to_path_buf(), (on_disk.len(), modified, tier));
    Ok(tier)
}

/// The tier of each model this node serves. The serving plan chooses among held tiers and the serving
/// daemon alone writes its choice here, at launch; the resolver reads it, so every reader of a model's
/// file (a catalog row, the registry's row, a lane) resolves the one tier served. Latest wins.
static SERVING: std::sync::OnceLock<parking_lot::RwLock<std::collections::HashMap<String, Option<QuantTier>>>> = std::sync::OnceLock::new();

/// This node serves `model_id` at `tier`.
pub fn serve(model_id: &str, tier: Option<QuantTier>) {
    SERVING.get_or_init(Default::default).write().insert(model_id.to_owned(), tier);
}

/// The tier of `model_id` this node serves: `None` until its first launch chose one.
pub fn serving(model_id: &str) -> Option<Option<QuantTier>> {
    SERVING.get_or_init(Default::default).read().get(model_id).copied()
}

/// The planned tier is not among the tiers the row holds.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("model {model} holds no tier {tier:?} on this node (held: {held:?})")]
pub struct TierNotHeld {
    pub model: String,
    pub tier: Option<QuantTier>,
    pub held: Vec<Option<QuantTier>>,
}

impl crate::model_registry::types::Model {
    /// The tier this row resolves to: the held tier its path names. `None` for a row that lists no tier
    /// or whose path is none of them, and for a held artifact that declares no file type.
    pub fn served_tier(&self) -> Option<QuantTier> {
        let path = self.gguf_local_path.as_deref()?;
        self.held_tiers.iter().find(|held| held.first == path).and_then(|held| held.tier)
    }

    /// This row as served at `tier`, among the tiers on disk now: its path and weight bytes become that
    /// tier's. A row that holds no tier (a cloud model) is served as it resolves.
    pub fn serve_tier(&mut self, tier: Option<QuantTier>) -> Result<(), TierNotHeld> {
        self.held_tiers = super::held_tiers_for(self);
        if self.held_tiers.is_empty() {
            return Ok(());
        }
        let Some(held) = self.held_tiers.iter().find(|held| held.tier == tier) else {
            return Err(TierNotHeld { model: self.id.clone(), tier, held: self.held_tiers.iter().map(|held| held.tier).collect() });
        };
        self.gguf_local_path = Some(held.first.clone());
        self.weights_bytes = Some(held.bytes);
        Ok(())
    }
}
