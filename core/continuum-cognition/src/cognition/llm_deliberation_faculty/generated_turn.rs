//! Her generated turn, kept where she wrote it (CONTINUUM-ENGINE section 6, "An item carries its form"): what she
//! decoded is in her stream exactly as decoded, so her next act sends only what follows it and the engine appends
//! (`DispatchTerms::after`, `HeldViews::after`). Nothing she generated is rendered to text and encoded again.
//!
//! The M5, 2026-12-02 (303ef29327): about 290 tokens of each act's fresh prefill were her previous generation
//! re-encoded (median 213, p90 535), and 2 of 95 acts kept it, because her next prompt re-rendered her turn (her thinking as "(my own thought)" user
//! lines, her call without its thinking) after what had arrived since; 2 of 95 acts kept it.
//!
//! Her turn joins her view right after the tail it answered ([`View::generated`]); what her sources later make of
//! it is covered by it: her thought (by its occurrence, as it is recorded) and her call in her next act's tail (by
//! its tool-use ids). Her next act follows her turn only while it still stands where it was placed, her surface
//! (system and tool names) is the one it was written under, and the message at its place is that block; otherwise
//! her whole prompt is sent (a start), and the engine refuses a follow whose stream moved (`ContinuationLost`).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use continuum_context::epoch::SourceId;
use continuum_context::view::{Judged, Placed};
use continuum_persona_engine::protocol::ActivityId;

use super::LlmDeliberationFaculty;
use crate::ai::types::{DispatchTerms, TextGenerationRequest, TextGenerationResponse};

use crate::cognition::context_streams::native::NativePart;
use crate::cognition::context_streams::{element, thoughts, ContextMessage, Producer};
use crate::inference::llama_server::GenerationKey;

/// Her last generated turn in one activity: where her view holds it, which generation it is, the calls it made,
/// and the surface it was written under.
struct Turn {
    placed: Placed,
    generation: GenerationKey,
    calls: Vec<String>,
    surface: u64,
}

/// Her last generated turn per activity.
#[derive(Default)]
pub(super) struct Turns(parking_lot::Mutex<HashMap<ActivityId, Turn>>);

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
        let kept = |outcome: &'static str| continuum_base::probe!(class = "delib.act.turn_kept", persona = %self.persona_name, activity = %activity.0, outcome,
            calls = response.tool_calls.as_ref().map_or(0, |calls| calls.len() as u64), "her generated turn, kept in her view or not"); // map_or: no calls is none
        if spoke {
            kept("spoke");
            self.generated.0.lock().remove(&activity);
            return;
        }
        let Ok(block) = ContextMessage::assistant_turn(response.content.as_deref(), &response.text) else {
            kept("media");
            self.generated.0.lock().remove(&activity);
            return;
        };
        let id = SourceId(format!("generated/{}", response.request_id));
        let element = element(self.persona_id, Producer::Tail, id.0.as_bytes());
        // kept with her view at its next serve (`view_served`); a restart before it renders her next prompt whole
        let placed = self.views.with_mut(activity, |held| held.as_mut().map(|view| view.generated(id, element, block, continuum_context::perceived::Visibility::default())));
        let calls = response.tool_calls.iter().flatten().map(|call| call.id.clone()).collect();
        let mut turns = self.generated.0.lock();
        kept(if placed.is_some() { "kept" } else { "no_view" });
        match placed {
            Some(placed) => turns.insert(activity, Turn { placed, generation: GenerationKey::of(&response.request_id), calls, surface: written_under }),
            None => turns.remove(&activity),
        };
    }

    /// Her thought `occurrence`, just recorded from her last generation in `activity`, is in her view already as
    /// her turn: it never arrives from her thoughts.
    pub(super) fn thought_generated(&self, activity: ActivityId, occurrence: u64) {
        if !self.generated.0.lock().contains_key(&activity) {
            return;
        }
        let id = SourceId(format!("{}/{}", thoughts::NAME, thoughts::Thoughts::key_of(self.persona_id, occurrence)));
        self.views.with_mut(activity, |held| {
            if let Some(view) = held.as_mut() {
                view.cover(id);
            }
        });
    }

    /// The calls of her generated turn in `activity` her view holds, in her order: her next act's results answer them.
    pub(super) fn generated_calls(&self, activity: ActivityId) -> Vec<String> {
        match self.generated.0.lock().get(&activity) {
            Some(turn) => turn.calls.clone(),
            None => Vec::new(),
        }
    }

    /// Her next act's tail without the call her last generated turn made (its tool-use ids): that call is in her view
    /// already as her turn.
    pub(super) fn without_generated_call(&self, activity: ActivityId, judged: &mut Vec<Judged<ContextMessage>>) {
        let turns = self.generated.0.lock();
        let Some(turn) = turns.get(&activity).filter(|turn| !turn.calls.is_empty()) else { return };
        judged.retain(|item| {
            let ids: Vec<&String> = item.text.native.iter().flatten().filter_map(|part| match part {
                NativePart::ToolUse { id, .. } => Some(id),
                _ => None,
            }).collect();
            ids.is_empty() || !ids.iter().all(|id| turn.calls.contains(id))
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
        let turns = self.generated.0.lock();
        let Some(turn) = turns.get(&activity) else { return unfollowed("no_turn_kept") };
        if turn.surface != surface(request) {
            return unfollowed("surface_changed");
        }
        let at = self.views.with(activity, |view| {
            let view = view?;
            let block = view.block(&turn.placed)?;
            let at = view.message_at(&turn.placed);
            Some((at, request.messages.get(at).is_some_and(|sent| block.sent_as(sent))))
        });
        let at = match at {
            None => return unfollowed("turn_no_longer_stands"),
            Some((_, false)) => return unfollowed("message_at_place_differs"),
            Some((at, true)) => at,
        };
        let followed = at + 1;
        continuum_base::probe!(class = "delib.act.follows_generated", persona = %self.persona_name, messages = request.messages.len() as u64, appended = (request.messages.len() - followed) as u64,
            "her act follows her generated turn: only what came after it is sent");
        request.messages.drain(..followed);
        DispatchTerms { after: Some(turn.generation), ..terms }
    }

    /// Her stream no longer ends with her last generated turn in `activity` (the engine refused to follow it): her
    /// next prompt is sent whole.
    pub(super) fn generated_lost(&self, activity: ActivityId) {
        self.generated.0.lock().remove(&activity);
    }
}
