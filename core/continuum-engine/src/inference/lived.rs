//! What a turn of hers was in tokens: the ids she was sent and the ids she wrote, exactly (card 28306011).
//!
//! A lesson from her own work is this and nothing rebuilt. Before it, a lesson was rendered again from the capture's
//! text, which is another conversation: her earlier turns without their reasoning, no tail tools, no images. On the M5
//! (2026-12-26 16:50Z) one shared 9,739 of its 198,313 context tokens with the stream it had come from, about nine and a
//! half hours of prefill before its first unit, and its targets were not known to be the tokens she wrote.
//!
//! A turn that follows a generation of hers sends only what is new, so only that is kept ([`Sent::After`]); a reader
//! walks back to a whole one and holds each step to the engine's own count ([`Served::prompt_tokens`]).
//!
//! Only the capture asks for one (`wire_tap::arm`), and says what may be kept of it: a prompt that carries a thought
//! from her mind room keeps where it was served, its lengths and what she wrote, never what she was sent
//! ([`Sent::Withheld`], PRIVACY-OF-THOUGHT §4).

use std::sync::Arc;

use crate::ai::RequestId;

/// Where and under what a turn of hers was served: what must agree before anything of it is reused.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Served {
    /// The stream it was served on: one activity of hers.
    pub stream: uuid::Uuid,
    /// The generation it made of that stream.
    pub generation: RequestId,
    /// The model, as the engine that served it names it.
    pub model: String,
    /// The vocabulary its ids are in: under another they mean nothing.
    pub vocabulary: u64,
    /// The genes it was served under, by their artifacts and scales; empty is the base model.
    pub genes: String,
    /// Her whole prompt's tokens, as the engine counted them.
    pub prompt_tokens: u64,
    /// What her stream held as the turn ended: her prompt, and what she wrote of which the engine decoded.
    pub held: u64,
}

/// How much of her prompt a captured request's messages hold. An act that follows a generation of hers sends only what is
/// new, so its messages are the tail alone, and what she answered stands in the turns before it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(export, export_to = "../../../protocol/typescript/genome/fine_tuning/PromptHeld.ts")]
#[serde(rename_all = "snake_case")]
pub enum PromptHeld {
    /// Nothing recorded says: captured or staged before it was asked.
    #[default]
    Unsaid,
    /// All of it.
    Whole,
    /// Only what followed a generation of hers.
    Tail,
}

/// What she was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// Her whole prompt.
    Whole(Arc<[i32]>),
    /// Only what follows a generation of hers: her prompt is all her stream held as that one ended, then this.
    After { generation: RequestId, tail: Arc<[i32]> },
    /// Her prompt carried what only she may keep: its ids are not here.
    Withheld,
}

/// One turn of hers in tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lived {
    pub served: Served,
    pub sent: Sent,
    /// Every id she wrote as it was sampled: her reasoning, her answer and the token that ended it.
    pub wrote: Arc<[i32]>,
}

impl Lived {
    /// This turn as a capture may keep it: without her prompt's ids when it carried what only she may keep.
    pub(crate) fn kept(&self, keep: Keep) -> Lived {
        let sent = match keep {
            Keep::Whole => self.sent.clone(), // cold: once for a captured act, a shared pointer
            Keep::WithoutPrompt => Sent::Withheld,
        };
        Lived { served: self.served.clone(), sent, wrote: Arc::clone(&self.wrote) } // cold: once for a captured act, two short names
    }

    /// What she wrote that the engine decoded, so what her stream holds past her prompt: a sampled end, or the token
    /// her cap cut at, is written and never decoded. `None` when the engine's own counts disagree with it.
    pub fn decoded(&self) -> Option<&[i32]> {
        let decoded = self.served.held.checked_sub(self.served.prompt_tokens)?;
        self.wrote.get(..usize::try_from(decoded).ok()?)
    }
}

/// What a capture may keep of a turn's tokens.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    #[default]
    Whole,
    /// Her prompt carries what only she may keep.
    WithoutPrompt,
}

/// A turn being served whose tokens are kept: its counts are the engine's to say, as it ends.
#[derive(Debug)]
pub struct Living {
    pub(crate) served: Served,
    /// Her whole prompt or its tail, never `Withheld`: what leaves for a capture is cut to what it may keep.
    pub(crate) sent: Sent,
    /// What the capture watching it may keep; `None` when none watches.
    pub(crate) capture: Option<Keep>,
    /// Her stream and whether its prompt was open, for who keeps her turns; `None` when no keeper is seated, and for a
    /// replay arm, which she did not live.
    pub(crate) hers: Option<(continuum_base::mind_room::Stream, super::kept_turns::Privacy)>,
}

impl Living {
    /// The turn ended: the engine counted `prompt_tokens`, her stream held `held`, and she wrote `ids`.
    pub(crate) fn ended(self, prompt_tokens: usize, held: usize, ids: &[i32]) -> Lived {
        Lived { served: Served { prompt_tokens: prompt_tokens as u64, held: held as u64, ..self.served }, sent: self.sent, wrote: ids.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: her journal is handed her whole prompt on every turn, so the copy a capture gets is cut here;
    // a capture told `WithoutPrompt` must get none of her prompt's ids, and all she wrote
    #[test]
    fn a_capture_that_may_not_keep_her_prompt_gets_none_of_its_ids() {
        let served = Served { stream: uuid::Uuid::nil(), generation: RequestId::mint(), model: "m".into(), vocabulary: 7, genes: String::new(), prompt_tokens: 3, held: 5 };
        let lived = Lived { served, sent: Sent::Whole([1, 2, 3].into()), wrote: [4, 5].into() };
        let cut = lived.kept(Keep::WithoutPrompt);
        assert_eq!(cut.sent, Sent::Withheld);
        assert_eq!((&cut.wrote[..], &cut.served), (&[4, 5][..], &lived.served));
        assert_eq!(lived.kept(Keep::Whole), lived, "a capture that may keep it gets the turn as it was");
    }
}
