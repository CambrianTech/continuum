//! What one act batch says in the room: her words, and one receipt per act she took. Pure.

use super::observation::Observation;

/// What an act batch publishes: her words are conversation, her acts a trace that wakes nobody (#6383), so they are
/// never one text.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct BatchLines {
    pub said: Option<String>,
    pub acts: Vec<String>,
}

/// The lines for an act batch: what she said beside the calls (without any call written in
/// it: the call is its own line, and in her words it would reach every roommate as a call to copy;
/// the IntelMac, 2026-11-22), then one `⚙ verb object mark` per act she took. A reported note (a
/// think-only turn, a cut) is the substrate describing her turn, not an act: hers to read next
/// turn, never a receipt in the room (Benchy, the M5 2026-12-01 13:31Z: "⚙ tools/<think-only turn>
/// ✗" posted to #general). Empty = nothing to publish.
pub(super) fn batch_lines(said: Option<&str>, acts: &[Observation]) -> BatchLines {
    let said = said
        .map(crate::ai::json_in_prompt_tools::without_calls)
        .filter(|said| !said.is_empty())
        .map(|said| crate::cognition::presence_glyph::said_line(&said));
    let taken = acts.iter().filter(|obs| !crate::cognition::tool_executor::command_executor::is_reported_sentinel(&obs.call.name));
    let acts = taken.map(|obs| {
        // The command's own word where it gave one; the transport bool only where it did not.
        let verdict = if obs.output.verdict == crate::sdk_codegen::ActVerdict::Unprojected && obs.output.result.is_error == Some(true) {
            crate::sdk_codegen::ActVerdict::Declared(crate::sdk_codegen::ToolVerdict::Failed)
        } else {
            obs.output.verdict
        };
        crate::cognition::presence_glyph::act_line(&obs.call.name, &super::apply::act_object(obs), verdict)
    }).collect();
    BatchLines { said, acts }
}

#[cfg(test)]
mod tests {
    use super::{batch_lines, BatchLines};
    use crate::ai::types::ResultCustody;
    use crate::cognition::act_observe::receipt_output::tests::act;
    use crate::cognition::tool_executor::command_executor::THINK_ONLY_SENTINEL;

    // what this catches: the substrate's note about a think-only turn published as if she acted
    // (Benchy on #general, 2026-12-01 13:31Z). A batch of only notes says nothing in the room.
    #[test]
    fn a_reported_note_never_reaches_the_room_as_a_receipt() {
        let note = act(THINK_ONLY_SENTINEL, serde_json::json!({}), "reported", ResultCustody::Refused);
        assert_eq!(batch_lines(None, std::slice::from_ref(&note)), BatchLines::default(), "only a note: nothing to publish");
        let read = act("code/read", serde_json::json!({"path": "src/lib.rs"}), "fn main() {}", ResultCustody::Refused);
        let lines = batch_lines(Some("checking the parser"), &[note, read]);
        assert!(lines.said.as_deref().is_some_and(|said| said.contains("checking the parser")), "{lines:?}");
        assert_eq!(lines.acts.len(), 1, "the one act she took: {lines:?}");
        assert!(lines.acts[0].starts_with("⚙ code/read"));
    }
}
