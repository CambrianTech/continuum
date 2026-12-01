//! What one act batch says in the room: her words, then one receipt per act she took. Pure.

use super::observation::Observation;

/// The receipt lines for an act batch: what she said beside the calls (without any call written in
/// it: the call is its own line, and in her words it would reach every roommate as a call to copy;
/// the IntelMac, 2026-11-22), then one `⚙ verb object mark` per act she took. A reported note (a
/// think-only turn, a cut) is the substrate describing her turn, not an act: hers to read next
/// turn, never a receipt in the room (Benchy, the M5 2026-12-01 13:31Z: "⚙ tools/<think-only turn>
/// ✗" posted to #general). Empty = nothing to publish.
pub(super) fn receipt_lines(said: Option<&str>, acts: &[Observation]) -> Vec<String> {
    let mut lines = Vec::with_capacity(acts.len() + 1);
    let said = said.map(crate::ai::json_in_prompt_tools::without_calls);
    if let Some(said) = said.filter(|said| !said.is_empty()) {
        lines.push(crate::cognition::presence_glyph::said_line(&said));
    }
    let taken = acts.iter().filter(|obs| !crate::cognition::tool_executor::command_executor::is_reported_sentinel(&obs.call.name));
    lines.extend(taken.map(|obs| {
        // The command's own word where it gave one; the transport bool only where it did not.
        let verdict = if obs.output.verdict == crate::sdk_codegen::ActVerdict::Unprojected && obs.output.result.is_error == Some(true) {
            crate::sdk_codegen::ActVerdict::Declared(crate::sdk_codegen::ToolVerdict::Failed)
        } else {
            obs.output.verdict
        };
        crate::cognition::presence_glyph::act_line(&obs.call.name, &super::apply::act_object(obs), verdict)
    }));
    lines
}

#[cfg(test)]
mod tests {
    use super::receipt_lines;
    use crate::ai::types::ResultCustody;
    use crate::cognition::act_observe::receipt_output::tests::act;
    use crate::cognition::tool_executor::command_executor::THINK_ONLY_SENTINEL;

    // what this catches: the substrate's note about a think-only turn published as if she acted
    // (Benchy on #general, 2026-12-01 13:31Z). A batch of only notes says nothing in the room.
    #[test]
    fn a_reported_note_never_reaches_the_room_as_a_receipt() {
        let note = act(THINK_ONLY_SENTINEL, serde_json::json!({}), "reported", ResultCustody::Refused);
        assert!(receipt_lines(None, std::slice::from_ref(&note)).is_empty(), "only a note: nothing to publish");
        let read = act("code/read", serde_json::json!({"path": "src/lib.rs"}), "fn main() {}", ResultCustody::Refused);
        let lines = receipt_lines(Some("checking the parser"), &[note, read]);
        assert_eq!(lines.len(), 2, "her words and the one act she took: {lines:?}");
        assert!(lines[1].starts_with("⚙ code/read"));
    }
}
