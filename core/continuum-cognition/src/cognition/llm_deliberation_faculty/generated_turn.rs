//! Her generated turn, kept where she wrote it (CONTINUUM-ENGINE section 6, "An item carries its form"): what she
//! decoded is in her stream exactly as decoded, so her next act sends only what follows it and the engine appends
//! (`DispatchTerms::after`, `HeldViews::after`). Nothing she generated is rendered to text and encoded again.
//!
//! Her view is the one owner (`View::generated`, `View::her_turn`): her turn joins it right after the tail it
//! answered, with its span, and is saved with it, so a restart resumes it as the engine's saved page holds it. What
//! her sources later make of it is covered by it: her thought (by its occurrence, as it is recorded) and her call in
//! her next act's tail (by its tool-use ids, read from her turn's block). Her next act follows her turn only while it
//! still stands, her surface (system and tool names) is the one it was written under, and the message at its place
//! is that block; otherwise her whole prompt is sent, her turns spliced in as her ids (`spliced`), and the engine
//! refuses a follow whose stream moved (`ContinuationLost`).
//!
//! Before this a side table here held her turn per activity, in memory only: a restart lost it and her next prompt
//! re-rendered her turn without its reasoning (the M5, 2026-12-09 15:19Z, `no_turn_kept`: four residents rewrote
//! 790 to 31,099 tokens each).

use std::hash::{Hash, Hasher};

use continuum_context::epoch::SourceId;
use continuum_context::view::Judged;
use continuum_persona_engine::protocol::ActivityId;

use super::LlmDeliberationFaculty;
use crate::ai::types::{DispatchTerms, TextGenerationRequest, TextGenerationResponse};

use crate::cognition::context_streams::native::NativePart;
use crate::cognition::context_streams::{element, thoughts, ContextMessage, Producer};
use crate::ai::RequestId;

/// The tool-use ids her turn's block carries: the calls it made.
fn calls(turn: &ContextMessage) -> impl Iterator<Item = &String> {
    turn.native.iter().flatten().filter_map(|part| match part {
        NativePart::ToolUse { id, .. } => Some(id),
        _ => None,
    })
}

/// What her turn was written under: her system prompt and the names of the tools she was offered. A change of
/// either is in the head of her stream, so a turn under another surface is never followed.
pub(super) fn surface(request: &TextGenerationRequest) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    request.system_prompt.hash(&mut hasher);
    for tool in request.tools.iter().flat_map(|tools| tools.iter()) {
        tool.name.hash(&mut hasher);
    }
    hasher.finish()
}

impl LlmDeliberationFaculty {
    /// Her answer to `request` was served: her turn joins her view of `activity` as she wrote it, its words and its
    /// calls (media her view never holds: such a turn is not kept, and her next act sends her whole prompt).
    pub(super) fn turn_generated(&self, activity: ActivityId, written_under: u64, response: &TextGenerationResponse) {
        // A turn that speaks comes back from the room as her own line, under the room event's id, which is not known
        // here: it is not kept, so her next prompt is sent whole and shows her words once. An act (her calls) or a
        // turn that says nothing is kept: her calls and thinking are what her next act re-encoded.
        let spoke = response.tool_calls.as_ref().is_none_or(|calls| calls.is_empty())
            && !response.text.trim().is_empty()
            && !crate::cognition::prompt_assembly::looks_like_silence_token(&response.text);
        // absent when the provider reported no call list at all (an empty list is Some(0))
        let call_count = response.tool_calls.as_ref().map(Vec::len);
        let kept = |outcome: &'static str| continuum_base::probe!(class = "delib.act.turn_kept", persona = %self.persona_name, activity = %activity.0, outcome,
            calls = ?call_count, "her generated turn, kept in her view or not");
        let block = match spoke {
            true => Err("spoke"),
            false => ContextMessage::assistant_turn(response.content.as_deref(), &response.text, response.generated.as_ref()).map_err(|_| "media"),
        };
        let memory = self.working_memory.as_deref();
        let outcome = self.views.with_mut(activity, |held| {
            let Some(view) = held.as_mut() else { return "no_view" };
            let outcome = match block {
                Ok(block) => {
                    let id = SourceId::new("generated", &response.request_id.to_string());
                    let element = element(self.persona_id, Producer::Tail, id.to_string().as_bytes());
                    view.generated(id, element, block, continuum_context::perceived::Visibility::default(), written_under);
                    "kept"
                }
                Err(not_kept) => {
                    view.no_turn();
                    not_kept
                }
            };
            // saved with her view, so a restart follows it
            if let Some(memory) = memory {
                memory.keep_view(activity, held.as_ref());
            }
            outcome
        });
        kept(outcome);
    }

    /// Her thought `occurrence`, just recorded from her last generation in `activity`, is in her view already as
    /// her turn: it never arrives from her thoughts.
    pub(super) fn thought_generated(&self, activity: ActivityId, occurrence: u64) {
        let id = SourceId::new(thoughts::NAME, &thoughts::Thoughts::key_of(self.persona_id, occurrence));
        self.views.with_mut(activity, |held| {
            if let Some(view) = held.as_mut().filter(|view| view.her_turn().is_some()) {
                view.cover(id);
            }
        });
    }

    /// Her next act's tail without the call her last generated turn made (its tool-use ids): that call is in her view
    /// already as her turn.
    pub(super) fn without_generated_call(&self, activity: ActivityId, judged: &mut Vec<Judged<ContextMessage>>) {
        self.views.with(activity, |view| {
            let Some(turn) = view.and_then(|view| view.her_turn()) else { return };
            if calls(turn.block).next().is_none() {
                return;
            }
            judged.retain(|item| {
                let mut ids = calls(&item.text).peekable();
                ids.peek().is_none() || !ids.all(|id| calls(turn.block).any(|made| made == id))
            });
        });
    }

    /// `terms` for `request` in `activity`, following her last generated turn when it still stands: `request`'s
    /// messages become only those after it and `terms.after` names it. Anything else leaves both whole.
    pub(super) fn follow_generated(&self, activity: ActivityId, follows: bool, request: &mut TextGenerationRequest, terms: DispatchTerms) -> DispatchTerms {
        let unfollowed = |why: &'static str| {
            continuum_base::probe!(class = "delib.act.whole", persona = %self.persona_name, activity = %activity.0, why, "her act sends her whole prompt");
            terms
        };
        if !follows {
            return unfollowed("adapter_holds_no_stream");
        }
        if request.needs_visual_render() {
            return unfollowed("visual_occurrence");
        }
        let written = surface(request);
        let turn = self.views.with(activity, |view| {
            let turn = view?.her_turn()?;
            Some((turn.message_at, turn.generation.parse::<RequestId>(), turn.written_under == written, request.messages.get(turn.message_at).is_some_and(|sent| turn.block.sent_as(sent))))
        });
        let (at, generation) = match turn {
            None => return unfollowed("no_turn_stands"),
            Some((_, Err(_), _, _)) => return unfollowed("turn_key_is_not_a_request"),
            Some((_, _, false, _)) => return unfollowed("surface_changed"),
            Some((_, _, true, false)) => return unfollowed("message_at_place_differs"),
            Some((at, Ok(generation), true, true)) => (at, generation),
        };
        let followed = at + 1;
        continuum_base::probe!(class = "delib.act.follows_generated", persona = %self.persona_name, messages = request.messages.len() as u64, appended = (request.messages.len() - followed) as u64,
            "her act follows her generated turn: only what came after it is sent");
        request.messages.drain(..followed);
        DispatchTerms { after: Some(generation), ..terms }
    }

    /// Her stream no longer ends with her last generated turn in `activity` (the engine refused to follow it): her
    /// next prompt is sent whole.
    pub(super) fn generated_lost(&self, activity: ActivityId) {
        self.views.with_mut(activity, |held| {
            if let Some(view) = held.as_mut() {
                view.no_turn();
            }
        });
    }
}
