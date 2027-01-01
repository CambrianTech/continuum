#![cfg(test)]
//! A camera coming on and going off within one epoch of her head (card 8575088b; Codex on #6743). The camera is one
//! way the look is in her hands, not the only one: off, it stops asking for it, and a head or a tail that holds the
//! look for another reason keeps it. That she sees nothing with no camera is the look's own answer
//! (`PerceptionBuffer::look`), never the tool list's.

use super::*;
use crate::cognition::workspace::InView;

const LOOK: &str = <crate::perception::look::LookCommand as crate::sdk_codegen::ActionCommand>::NAME;

/// Asha on `adapter`, her registry holding the look, and her acts with nothing and with a camera before her.
fn asha_who_may_look(adapter: HeuristicInferenceAdapter) -> (LlmDeliberationFaculty, Workspace, Workspace) {
    let faculty = asha_with_hands_on(adapter);
    assert!(faculty.tool_surface().names().iter().any(|name| name == LOOK), "fixture: the look is in her registry");
    let seeing = |in_view| declaring_one_hand(&faculty).in_view(in_view);
    let (dark, lit) = (seeing(InView::Nothing), seeing(InView::Camera));
    (faculty, dark, lit)
}

/// Whether a view's request can call the look, and whether its text says so.
fn offered(faculty: &LlmDeliberationFaculty, view: &DeliberationPromptView) -> (bool, bool) {
    let surface = faculty.tool_surface();
    let look = surface.names().iter().find(|name| *name == LOOK).expect("test: her registry holds the look");
    let spec = &surface.retained(std::slice::from_ref(look), view.tools.reason, None).specs.expect("test: the look has a schema")[0];
    let said = view.messages.iter().any(|message| message.content_text().contains(&format!("\"name\":\"{}\"", spec.name)));
    (view.tools.tail.iter().any(|tail| tail.name == spec.name), said)
}

// what this catches: a camera rewriting her head mid-epoch (every token behind it re-read), a look she can call and
// is never told of, and a camera that went off still asking for the look: riding her tail, or in the set her next
// epoch adopts.
#[test]
fn a_camera_puts_the_look_on_her_tail_and_takes_its_ask_back_when_it_goes_off() {
    let (faculty, dark, lit) = asha_who_may_look(HeuristicInferenceAdapter::new().with_tail_tools());
    let before = served_tools_view(&faculty, &dark, 200_000);
    let epoch = view_epoch(&faculty);
    assert!(!faculty.tool_surface().names_of(&before.tools).iter().any(|name| name == LOOK), "precondition: her head lacks the look");
    assert_eq!(offered(&faculty, &before), (false, false));

    let on = served_tools_view(&faculty, &lit, 200_000);
    assert_eq!((wire(&on.tools), view_epoch(&faculty)), (wire(&before.tools), epoch), "her head holds");
    assert_eq!(offered(&faculty, &on), (true, true), "the look is callable at once, and she is told");

    let off = served_tools_view(&faculty, &dark, 200_000);
    assert_eq!((wire(&off.tools), view_epoch(&faculty)), (wire(&before.tools), epoch), "her head holds again");
    assert!(!offered(&faculty, &off).0, "no camera asks for it: nothing rides");
    let (choice, _) = tools_within(&faculty, &dark, 200_000);
    let (sent, _, _) = faculty.prepare_tools(choice, false, true);
    assert!(!faculty.tool_surface().names_of(&sent).iter().any(|name| name == LOOK), "nor does her next epoch take it");
}

// what this catches: a server that takes no tail re-reading her whole context for a camera, or a camera's look never
// reaching her there. It is no card's deciding move, so it waits for her head's next epoch and is adopted then.
#[test]
fn with_no_tail_a_camera_waits_for_her_heads_next_epoch() {
    let (faculty, dark, lit) = asha_who_may_look(HeuristicInferenceAdapter::new());
    let before = served_tools_view(&faculty, &dark, 200_000);
    let on = served_tools_view(&faculty, &lit, 200_000);
    assert_eq!(wire(&on.tools), wire(&before.tools), "her head holds");
    assert!(!offered(&faculty, &on).1, "a look she cannot call yet is not said to be hers");
    let (choice, _) = tools_within(&faculty, &lit, 200_000);
    let (sent, _, _) = faculty.prepare_tools(choice, false, true);
    assert!(faculty.tool_surface().names_of(&sent).iter().any(|name| name == LOOK), "her next epoch takes it");
}
