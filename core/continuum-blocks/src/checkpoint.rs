//! The name of a checkpoint file (#6791) and the place it names — ONE owner of both, below engine AND its
//! persona-llama example, so production's hand-over and any exercise of it cannot drift apart (Codex on #6794).

/// Where a checkpoint lives in her history (engine driver/history.rs): one of her kept boundaries, or a rung of
/// her ladder. Lives here — not inside engine — because the checkpoint_handoff example must name files exactly as
/// production does, and engine depends on persona-llama: a type above both is the only home they can share.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CheckpointSlot {
    View,
    PreviousView,
    Learned,
    EarliestLearned,
    Settled,
    Rung,
}

impl CheckpointSlot {
    /// The number a seal carries for this place (card ef91d28c): declaration order, and once issued never renumbered —
    /// a digest covers it, so an existing number keeps its meaning across versions.
    pub fn index(self) -> u32 {
        match self {
            Self::View => 0,
            Self::PreviousView => 1,
            Self::Learned => 2,
            Self::EarliestLearned => 3,
            Self::Settled => 4,
            Self::Rung => 5,
        }
    }

    /// The place a seal's number names, when it is one of ours.
    pub fn from_index(index: u32) -> Option<Self> {
        match index {
            0 => Some(Self::View),
            1 => Some(Self::PreviousView),
            2 => Some(Self::Learned),
            3 => Some(Self::EarliestLearned),
            4 => Some(Self::Settled),
            5 => Some(Self::Rung),
            _ => None,
        }
    }
}

/// One checkpoint file's name in a stop's generation (#6791): her persona, the generation, the END a place holds,
/// and the PLACE itself. ONE owner of the convention — engine's production hand-over names every file through it
/// (preserve::Generation::checkpoint delegates here), and any exercise of it goes through the same call, so an
/// exercise cannot stay green while production names differently. Removing the slot from this format collapses two
/// places holding one end onto one file: the engine naming test AND the checkpoint_handoff example both fail
/// (Codex on #6794 — "prove that removing the slot there fails the regression").
pub fn checkpoint_file_name(persona: uuid::Uuid, generation: u64, end: usize, slot: CheckpointSlot) -> String {
    format!("{persona}.{generation:016x}.{end}.{}.ckp", slot.index())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex on #6794): the place numbers are the interchange a seal and a manifest carry, so a
    // renumbering would silently rename every checkpoint already on disk — once issued, never renumbered, pinned here
    // at source-check level where CI holds it without any model.
    #[test]
    fn slot_numbers_are_pinned_once_issued() {
        assert_eq!(CheckpointSlot::View.index(), 0);
        assert_eq!(CheckpointSlot::PreviousView.index(), 1);
        assert_eq!(CheckpointSlot::Learned.index(), 2);
        assert_eq!(CheckpointSlot::EarliestLearned.index(), 3);
        assert_eq!(CheckpointSlot::Settled.index(), 4);
        assert_eq!(CheckpointSlot::Rung.index(), 5);
        for slot in [
            CheckpointSlot::View,
            CheckpointSlot::PreviousView,
            CheckpointSlot::Learned,
            CheckpointSlot::EarliestLearned,
            CheckpointSlot::Settled,
            CheckpointSlot::Rung,
        ] {
            assert_eq!(CheckpointSlot::from_index(slot.index()), Some(slot), "a place round-trips through its number");
        }
        assert_eq!(CheckpointSlot::from_index(6), None, "a number none of ours issued names no place");
    }

    // what this catches (#6791 — the harm this convention answers): two places holding one end named by their end
    // alone were ONE file; the second hand-over replaced the first's. Through the ONE owner of the naming, both pairs
    // the request named are four files. Removing the slot from checkpoint_file_name collapses them and fails here —
    // which is the mutation Codex on #6794 asked to see proven red.
    #[test]
    fn two_places_holding_one_end_are_two_files() {
        let persona = uuid::Uuid::new_v4();
        let view = checkpoint_file_name(persona, 0x5ace, 40, CheckpointSlot::View);
        let settled = checkpoint_file_name(persona, 0x5ace, 40, CheckpointSlot::Settled);
        let learned = checkpoint_file_name(persona, 0x5ace, 71, CheckpointSlot::Learned);
        let rung = checkpoint_file_name(persona, 0x5ace, 71, CheckpointSlot::Rung);
        assert_ne!(view, settled, "View + Settled at one end are two files");
        assert_ne!(learned, rung, "Learned + Rung at the other shared end are two files");
        let names = [view.clone(), settled, learned.clone(), rung];
        let mut unique: Vec<&str> = names.iter().map(String::as_str).collect();
        unique.sort_unstable();
        let before = unique.len();
        unique.dedup();
        assert_eq!(unique.len(), before, "no two of the four places share a file");
        // and the name still carries its end and generation: one place at another end is another file again.
        assert_ne!(view, checkpoint_file_name(persona, 0x5ace, 41, CheckpointSlot::View));
        assert_ne!(view, checkpoint_file_name(persona, 0x5acf, 40, CheckpointSlot::View));
    }
}