//! The tool set her head holds across her view's turnovers (`llm_deliberation_faculty/prompt/tools_epoch.rs`),
//! checkpointed with the view it heads. The served template renders her tool schemas first, so the head is part of
//! the bytes her engine's saved state holds: a restart that resumed her view but re-chose her head rewrote every
//! token after the schemas (the 5090, 2026-12-03 #2524 on 6c4b9d162f: Kimi and Sahar both diverged at token 1,445, the
//! held schemas at summary, the re-chosen at whole; 18,205 and 16,610 tokens prefilled again). A restart now resumes
//! the head the way it resumes the view: exactly like a swap.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::ai::types::NativeToolSpec;
use crate::cognition::tool_surface::SurfaceReason;

/// What her head holds for its epoch: her verbs as canonical names in the order sent, each at its level, why, the
/// held-card moves they were selected for, the moves waiting for her head's next epoch, and her menu's expanded
/// categories.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct HeldTools {
    pub(crate) names: Vec<String>,
    /// Each verb's level, in sent order (`tool_surface::VerbLevels`: 0 whole).
    pub(crate) levels: Vec<usize>,
    pub(crate) reason: SurfaceReason,
    /// The held-card moves it was selected for (`HeldWork::move_commands`).
    pub(crate) moves: Vec<String>,
    /// Moves that changed since and whose set waits for her head's next epoch: said once.
    pub(crate) waiting: Vec<String>,
    /// The menu categories her framing shows expanded (`framing.rs`).
    pub(crate) menu: BTreeSet<String>,
    /// The verbs her menu lists, as her head's epoch began: a rebuild that registers a verb under a held head lists
    /// it at her head's next epoch, never by rewriting the head she holds (the M5, 2026-12-15 02:34Z on 0e6f524bf2:
    /// one new `sage/observe` in an expanded category rewrote 181k, 276k and 365k tokens of three residents' heads).
    pub(crate) listed: Vec<String>,
}

/// Her head's text exactly as her engine holds it: the system message and each of [`HeldTools`]'s verbs, in its
/// order. A build that changes a description, adds a parameter or removes a verb renders other text for the same
/// held set, at the first bytes of her prompt: one optional field on one verb made five residents re-read 1.05M
/// tokens (the M5, 2026-12-17 17:20Z, all five at token 2,252). So the text is held too, and changes only at her
/// head's next epoch; until then each change reaches her as a block of her view (`ToolSurface::changes_since`).
/// Shared: a checkpoint and a request point at the same text.
#[derive(Clone, Debug, PartialEq)]
pub struct SentHead {
    pub(crate) system: Arc<str>,
    pub(crate) specs: Arc<[NativeToolSpec]>,
}

/// Her head as her working memory keeps it between acts: the tool set it holds and the text it was sent with. Either
/// is absent before her first act holds one.
#[derive(Debug, Default, PartialEq)]
pub struct KeptHead {
    pub(crate) tools: Option<HeldTools>,
    pub(crate) sent: Option<SentHead>,
}

impl serde::Serialize for SentHead {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (&*self.system, &*self.specs).serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for SentHead {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (system, specs) = <(String, Vec<NativeToolSpec>)>::deserialize(deserializer)?;
        Ok(Self { system: system.into(), specs: specs.into() })
    }
}
