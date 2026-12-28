//! The tool set her head holds across her view's turnovers (`llm_deliberation_faculty/prompt/tools_epoch.rs`),
//! checkpointed with the view it heads. The served template renders her tool schemas first, so the head is part of
//! the bytes her engine's saved state holds: a restart that resumed her view but re-chose her head rewrote every
//! token after the schemas (the 5090, 2026-12-03 #2524 on 6c4b9d162f: Kimi and Sahar both diverged at token 1,445, the
//! held schemas at summary, the re-chosen at whole; 18,205 and 16,610 tokens prefilled again). A restart now resumes
//! the head the way it resumes the view: exactly like a swap.
//!
//! One head PER STREAM ([`ActivityHeads`], card 0ca40589). Each activity of a mind is its own engine stream, and each
//! stream's saved state begins with the head text THAT stream was last sent. While one head was kept for the whole
//! mind, a stream laid under earlier text was sent the mind's newest head at its first bytes and re-read whole (the
//! M5, 2026-12-28 11:59Z on 55f52d15ce: one stream held 501,246 tokens, shared 2,252, rewrote 498,994, about 23
//! minutes of the Core, while 20 other streams reused what they held).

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

/// One stream's head as her working memory keeps it between acts: the tool set it holds and the text it was sent
/// with. Either is absent before the stream's first act holds one.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KeptHead {
    pub(crate) tools: Option<HeldTools>,
    pub(crate) sent: Option<SentHead>,
}

impl SentHead {
    /// The same sent text again: two shared handles, not a copy of the text.
    pub(crate) fn shared(&self) -> Self {
        Self { system: Arc::clone(&self.system), specs: Arc::clone(&self.specs) }
    }
}

/// Her heads, one per activity: the head each of her streams was last sent. An activity holds an entry from its
/// stream's first sent head for as long as her working memory keeps that activity's view; nothing retires either
/// when an activity ends for good (card 19bf3e91 names that owner).
pub(crate) type ActivityHeads = std::collections::HashMap<continuum_persona_engine::protocol::ActivityId, KeptHead>;

impl KeptHead {
    /// This head again: its tool set, and its sent text as the same two shared handles, never a copy of the text.
    /// For a reader that needs the whole head (a resume, a checkpoint write, a rollback); a reader of one part reads
    /// it in place (`LlmDeliberationFaculty::held_tools_of`).
    pub(crate) fn again(&self) -> Self {
        Self { tools: self.tools.clone(), sent: self.sent.as_ref().map(SentHead::shared) } // cold: a resume, a checkpoint write or a rollback, never an act's read of one part
    }

    /// Nothing is held: neither a tool set nor sent text. Such a head is no entry of her heads at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.tools.is_none() && self.sent.is_none()
    }

    /// The text it was sent with, when an act sends this same head again: these verbs, at these levels, under this menu.
    pub(crate) fn text_for(&self, names: &[String], levels: &[usize], menu: &BTreeSet<String>) -> Option<SentHead> {
        let held = self.tools.as_ref()?;
        if held.names != names || held.levels != levels || held.menu != *menu {
            return None;
        }
        self.sent.as_ref().map(SentHead::shared)
    }
}

/// Her heads as a checkpoint restores them: `kept`, one per stream.
///
/// MIGRATION (card 0ca40589), the one read of the older shape: a checkpoint written before her heads were kept per
/// stream holds ONE head for the whole mind (`one`). It seats every activity whose view that checkpoint kept
/// (`viewed`), which is what every stream was sent until now: a stream that holds that text resumes warm, and one that
/// does not re-reads once, as it would have, and keeps its own head from then. Dropping it instead would re-choose
/// every stream's head at the deploy and re-read every stream of every mind whole (the 2026-12-27 lesson: 700k tokens).
pub(crate) fn restored(kept: ActivityHeads, one: KeptHead, viewed: impl Iterator<Item = continuum_persona_engine::protocol::ActivityId>) -> ActivityHeads {
    if !kept.is_empty() || one.is_empty() {
        return kept;
    }
    viewed.map(|activity| (activity, one.again())).collect() // cold: once per restore, the migration above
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
