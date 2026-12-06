//! Her checkpoint's private part (CONTINUUM-ENGINE 5.1): what she did and thought in her mind room,
//! taken out of the shared checkpoint before it is written and put back, exactly where it was, when
//! she is restored. The checkpoint's writer seals this part under her key, so nothing private is
//! plaintext at rest; the shared part stays readable by whoever reads her activity.
//!
//! Each taken item keeps its position in the list it came from, so a merge reinserts them in
//! ascending position and the restored lists equal the ones snapshotted, order included (her view
//! orders by occurrence, and a receipt names the act before it).

use uuid::Uuid;

use super::action_log::ActionRecord;
use super::{ContextView, ThoughtRecord, VolatileSnapshot, WmEntry};

/// A retained result: `(seq, room, result, operation, handle)` (`VolatileSnapshot::recent_results`).
type RetainedResult = (u64, Option<Uuid>, String, String, Option<String>);

/// What she did and thought in her mind room, each item at the position it held.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PrivatePart {
    entries: Vec<(usize, WmEntry)>,
    action_statements: Vec<(usize, (usize, WmEntry))>,
    actions: Vec<(usize, ActionRecord)>,
    thoughts: Vec<(usize, ThoughtRecord)>,
    recent_results: Vec<(usize, RetainedResult)>,
    /// Her last act's label, when that act was private.
    last_action: Option<(u64, String)>,
    /// Each of her views that holds any private block, whole: a view is one FIFO and is never cut
    /// apart.
    #[serde(default, deserialize_with = "super::derived::or_empty")]
    context_views: Vec<(continuum_persona_engine::protocol::ActivityId, ContextView)>,
    /// A private part from before activities held one view: read only to be dropped with it
    /// (`VolatileSnapshot::legacy_view`).
    #[serde(default, skip_serializing, rename = "context_view", deserialize_with = "super::derived::or_none")]
    legacy_view: Option<ContextView>,
    /// Her mind cycle's whole memory (PRIVACY-OF-THOUGHT §7 1b: its own working memory, never her live one's): sealed
    /// here with the rest of her private part, so her mind room's view comes back exactly at her next life. Unsaved, every
    /// restart began that view blank and the engine re-prefilled all of it past its head (the M5, 2026-12-06 16:21Z and
    /// 16:55Z: Aiko's, Aris's and Benchy's mind rooms, 39k-98k tokens each after a divergence ~9.7k in).
    #[serde(default)]
    mind: Option<Box<VolatileSnapshot>>,
}

impl VolatileSnapshot {
    /// Take out everything she did or thought in a room `private` names; `None` when there is
    /// nothing private, so a mind that never thought alone writes no private part.
    pub(crate) fn split_private(&mut self, private: impl Fn(Uuid) -> bool) -> Option<PrivatePart> {
        let in_private = |room: Option<Uuid>| room.is_some_and(&private);
        let actions = take_where(&mut self.actions, |a| in_private(a.room));
        let last_action = match &self.last_action {
            Some((seq, _)) if actions.iter().any(|(_, a)| a.seq == *seq) => self.last_action.take(),
            _ => None,
        };
        let holds_private =
            |view: &ContextView| view.render_visible().any(|(_, seen)| seen == continuum_context::perceived::Visibility::Private);
        let context_views = take_where(&mut self.context_views, |(_, view)| holds_private(view)).into_iter().map(|(_, view)| view).collect();
        let part = PrivatePart {
            entries: take_where(&mut self.entries, |e| in_private(e.room)),
            action_statements: take_where(&mut self.action_statements, |(_, e)| in_private(e.room)),
            actions,
            thoughts: take_where(&mut self.thoughts, |t| in_private(t.room)),
            recent_results: take_where(&mut self.recent_results, |r| in_private(r.1)),
            last_action,
            context_views,
            legacy_view: None,
            mind: None,
        };
        (!part.is_empty()).then_some(part)
    }

    /// Nothing a restore would put back: a mind room she has not used carries no private part.
    pub(crate) fn holds_nothing(&self) -> bool {
        self.entries.is_empty()
            && self.action_statements.is_empty()
            && self.actions.is_empty()
            && self.thoughts.is_empty()
            && self.recent_results.is_empty()
            && self.last_action.is_none()
            && self.context_views.is_empty()
    }

    /// Put a private part back where [`Self::split_private`] took it from.
    pub(crate) fn merge_private(&mut self, part: PrivatePart) {
        put_back(&mut self.entries, part.entries);
        put_back(&mut self.action_statements, part.action_statements);
        put_back(&mut self.actions, part.actions);
        put_back(&mut self.thoughts, part.thoughts);
        put_back(&mut self.recent_results, part.recent_results);
        if let Some(last) = part.last_action {
            self.last_action = Some(last);
        }
        self.context_views.extend(part.context_views);
        if part.legacy_view.is_some() {
            self.legacy_view = part.legacy_view;
        }
    }
}

impl PrivatePart {
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
            && self.action_statements.is_empty()
            && self.actions.is_empty()
            && self.thoughts.is_empty()
            && self.recent_results.is_empty()
            && self.last_action.is_none()
            && self.context_views.is_empty()
            && self.mind.is_none()
    }

    /// A part holding only her mind cycle's memory: nothing else of hers was private this time.
    pub(crate) fn of_mind(mind: VolatileSnapshot) -> Self {
        Self { mind: Some(Box::new(mind)), ..Self::default() }
    }

    /// This part carrying her mind cycle's memory.
    pub(crate) fn with_mind(mut self, mind: VolatileSnapshot) -> Self {
        self.mind = Some(Box::new(mind));
        self
    }

    /// Her mind cycle's memory, taken out before the rest merges into her live memory.
    pub(crate) fn take_mind(&mut self) -> Option<VolatileSnapshot> {
        self.mind.take().map(|mind| *mind)
    }
}

/// The items `private` names, each with its position, taken out of `items` in one pass.
fn take_where<T>(items: &mut Vec<T>, private: impl Fn(&T) -> bool) -> Vec<(usize, T)> {
    let mut taken = Vec::new();
    let mut kept = Vec::with_capacity(items.len());
    for (at, item) in std::mem::take(items).into_iter().enumerate() {
        if private(&item) {
            taken.push((at, item));
        } else {
            kept.push(item);
        }
    }
    *items = kept;
    taken
}

/// Reinsert taken items in ascending position: each lands where it was, since every item before it
/// is already back.
fn put_back<T>(items: &mut Vec<T>, taken: Vec<(usize, T)>) {
    for (at, item) in taken {
        let at = at.min(items.len());
        items.insert(at, item);
    }
}

/// Her private part sealed under her key, carried INSIDE her checkpoint: one atomic write, no file
/// of its own (a content-addressed sidecar created and deleted a file every ~22 s per mind, the
/// file-event churn of the fsevents incident; Joel 2026-12-01). The seal's AEAD is its integrity.
/// The plain part is MessagePack (`rmp_serde`, the workspace's binary codec), never JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedPrivate(pub Vec<u8>);

impl serde::Serialize for SealedPrivate {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine;
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0)) // disk boundary: sealed bytes inside her checkpoint's on-disk JSON file
    }
}

impl<'de> serde::Deserialize<'de> for SealedPrivate {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use base64::Engine;
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD.decode(text).map(Self).map_err(serde::de::Error::custom) // disk boundary: sealed bytes read back from her checkpoint's on-disk JSON file
    }
}

impl PrivatePart {
    /// Her private part as bytes to seal: MessagePack, named fields (so skipped fields stay skipped).
    pub(crate) fn encode(&self) -> Result<Vec<u8>, rmp_serde::encode::Error> {
        rmp_serde::to_vec_named(self)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, rmp_serde::decode::Error> {
        rmp_serde::from_slice(bytes)
    }
}

/// MIGRATION, ONE RELEASE (remove once no node holds a checkpoint written by 717cefbd07..40a15a9a93,
/// card in the commit): those builds placed the private part in a sidecar file named by the SHA-256 of
/// its sealed bytes, JSON inside the seal, and the checkpoint named it here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
pub struct SidecarRef([u8; 32]);

impl SidecarRef {
    /// Its file beside the checkpoint named `checkpoint`: `<checkpoint>.private.<sha256>`.
    pub fn file_name(&self, checkpoint: &std::ffi::OsStr) -> std::ffi::OsString {
        let mut name = checkpoint.to_os_string();
        name.push(".private.");
        for byte in self.0 {
            name.push(format!("{byte:02x}"));
        }
        name
    }
}

#[cfg(test)]
mod tests {
    use super::super::WorkingMemory;
    use uuid::Uuid;

    // what this catches: her mind-room entries left in the shared checkpoint (plaintext at rest), a
    // shared entry swept into the private part, or a restore that puts her memory back in another
    // order (her view orders by occurrence; a settlement reads before the thought after it).
    #[test]
    fn a_split_holds_only_her_private_entries_and_a_merge_restores_her_memory_exactly() {
        let (shared, private) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let wm = WorkingMemory::new(16);
        wm.record_action_statement("I will review the PR", shared);
        wm.record_settlement("worried the review missed the base", Some(private));
        wm.record_action_statement("posting the verdict", shared);
        wm.record_action_statement("I doubt my own verdict", private);
        let whole = wm.snapshot();
        let mut split = whole.clone();
        let part = split.split_private(|room| room == private).expect("she thought in her mind room");
        let shared_text = serde_json::to_string(&split).expect("shared part");
        assert!(!shared_text.contains("worried") && !shared_text.contains("I doubt"), "nothing private in the shared part");
        assert!(shared_text.contains("I will review the PR") && shared_text.contains("posting the verdict"));
        split.merge_private(part);
        assert_eq!(serde_json::to_value(&split).expect("merged"), serde_json::to_value(&whole).expect("whole"), "restored exactly");
        assert!(whole.clone().split_private(|_| false).is_none(), "no private room: no private part");
    }
}
