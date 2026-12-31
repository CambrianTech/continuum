#![cfg(test)]
//! A head an act sends is hers from then, not from when its answer lands (card 257bec05; Aiko, the M5, 2026-12-27: a
//! head turned at 02:27Z was unanswered at two restarts, each asked for the head before it, and the engine read her
//! 900k-token prompt from its first bytes again, 291k and then 166k tokens thrown away).

use super::*;
use crate::cognition::tool_head::Unmet;
use crate::cognition::working_memory::held_tools::{HeldTools, KeptHead};
use crate::cognition::working_memory::WorkingMemory;

/// Her working memory after a restart: what its checkpoint kept, decoded into a new one.
fn restarted(prior: &WorkingMemory) -> Arc<WorkingMemory> {
    let next = Arc::new(WorkingMemory::new(8));
    let bytes = serde_json::to_vec(&prior.snapshot()).expect("encode checkpoint");
    next.restore(serde_json::from_slice(&bytes).expect("decode checkpoint"));
    next
}

/// Whether two views send the engine the same request, as the wire carries it: her system text, her tool schemas and
/// every message, in order.
fn same_request(one: &DeliberationPromptView, other: &DeliberationPromptView) -> bool {
    let encoded = |message| serde_json::to_string(message).expect("a message encodes");
    one.system == other.system
        && wire(&one.tools) == wire(&other.tools)
        && one.messages.len() == other.messages.len()
        && one.messages.iter().map(encoded).eq(other.messages.iter().map(encoded))
}

/// What a checkpoint written now would keep of her head and of her views.
#[derive(Debug, PartialEq)]
struct Checkpointed {
    head: KeptHead,
    views: String,
}

impl Checkpointed {
    fn of(memory: &WorkingMemory) -> Self {
        let snapshot = memory.snapshot();
        let views = serde_json::to_string(&snapshot.context_views).expect("her views encode");
        assert!(snapshot.heads.len() <= 1, "these fixtures run in one activity");
        let head = match snapshot.heads.into_iter().next() {
            Some((_, head)) => head,
            None => KeptHead::default(),
        };
        Self { head, views }
    }
}

/// Her first act held a head; then the build changed, her call met the change, and the act that turned her head was
/// handed to the engine and not answered.
struct Unanswered {
    ws: Workspace,
    /// Her memory as the unanswered act left it.
    memory: Arc<WorkingMemory>,
    /// The faculty that sent it.
    faculty: LlmDeliberationFaculty,
    /// The head her first act held, and the schemas it was sent with.
    held: HeldTools,
    first_specs: Option<Arc<[NativeToolSpec]>>,
    /// Her checkpoint as it stood with that act rendered and not yet handed over.
    unsent: Checkpointed,
    /// The act that turned her head, as sent.
    turned: DeliberationPromptView,
}

impl Unanswered {
    fn new() -> Self {
        let ws = Workspace::new("what changed on the board?");
        let before = Arc::new(WorkingMemory::new(8));
        let first = served_tools_view(&asha_with_hands().with_working_memory(Arc::clone(&before)), &ws, 200_000);
        let Some(held) = before.held_tools() else { panic!("her first act held a head") };
        let memory = restarted(&before);
        let faculty = Self::rebuilt(&memory, &held);
        memory.tool_head().refused_for(continuum_base::time::EpochMs::now(), Some(crate::cognition::context_streams::activity::of_step(&ws)), &Unmet { verb: held.names[0].as_str().into(), field: "added_by_this_build".into() });
        let mut turned = faculty.prompt_view_within(&ws, 200_000);
        assert!(turned.capacity_error.is_none() && turned.budget_fault.is_none());
        assert_ne!(turned.tools.specs, first.tools.specs, "her refused call turned her head");
        let unsent = Checkpointed::of(&memory);
        faculty.view_offered(turned.activity, &mut turned);
        Self { ws, memory, faculty, held, first_specs: first.tools.specs, unsent, turned }
    }

    /// Asha on `memory`, in a build that requires of the first verb `held` names a field its text never declared.
    fn rebuilt(memory: &Arc<WorkingMemory>, held: &HeldTools) -> LlmDeliberationFaculty {
        let mut faculty = asha_with_hands().with_working_memory(Arc::clone(memory));
        faculty.surface = faculty.surface.rebuilt_for_test(&held.names[0], None, crate::cognition::tool_surface::AddedByBuild::Required);
        faculty
    }

    /// The same build after a restart: her record of the refusal is gone with the process, her checkpoint is not.
    fn after_restart(&self) -> (Arc<WorkingMemory>, LlmDeliberationFaculty) {
        let memory = restarted(&self.memory);
        let faculty = Self::rebuilt(&memory, &self.held);
        (memory, faculty)
    }
}

// what this catches (card 257bec05; Aiko, the M5, 2026-12-27): a head turned by an act that was handed to the engine and
// never answered was held only once the answer landed, so a restart in the middle of its read asked for the head before
// it and the engine read her 900k-token prompt from its first bytes again, twice (291k and 166k tokens thrown away). The
// head is hers from when it is sent: after a restart her next act asks for the same head and the same view, and holds
// it as kept. An engine that refused the prompt before holding any of it never read that head: the one before it is back.
#[test]
fn a_head_turned_by_an_unanswered_act_is_the_one_asked_for_after_a_restart() {
    let sent = Unanswered::new();
    let said = |view: &DeliberationPromptView| view.messages.iter().map(|m| m.content_text()).collect::<Vec<_>>().join("\n");
    let (memory, faculty) = sent.after_restart();
    let again = faculty.prompt_view_within(&sent.ws, 200_000);
    assert_eq!(again.tools.specs, sent.turned.tools.specs, "the head the engine was reading is asked for again");
    assert_eq!(said(&again), said(&sent.turned), "and behind it the view as it was sent");
    assert_eq!(memory.held_tools(), sent.memory.held_tools(), "held as it was sent: no head is turned a second time");
    // refused before the engine held any of it: the head it was sent behind was never read
    sent.faculty.view_withdrawn(sent.turned.activity);
    assert_eq!(sent.memory.held_tools().as_ref(), Some(&sent.held), "the head she held before the offer is hers again");
    assert_eq!(sent.memory.sent_head().map(|head| head.specs), sent.first_specs, "with the text it was sent in");
}

// what this catches (Codex on #6630): the test above compares her messages' text joined with newlines, which two requests
// that differ on the wire can share, and equal schemas alone cannot tell a kept head from one turned over a second time to
// the same text (which still costs the engine her whole read). Here the request itself, byte for byte as the wire carries
// it (system text, tool schemas, every message) with the same prompt identity, and her hands say the head is KEPT.
// Not proven here: the token prefix the engine holds at its checkpoint; cognition has no tokens. That receipt is live,
// `persona.engine.diverged` on the first restart that meets a turned head.
#[test]
fn the_act_after_a_restart_sends_the_request_the_engine_was_reading_and_keeps_its_head() {
    let sent = Unanswered::new();
    let (_memory, faculty) = sent.after_restart();
    assert!(faculty.hands(&sent.ws).kept(), "her head is the one she holds: nothing is selected again");
    let again = faculty.prompt_view_within(&sent.ws, 200_000);
    assert!(same_request(&again, &sent.turned), "the bytes the engine was reading are the bytes it is sent");
    assert_eq!(again.input_identity, sent.turned.input_identity, "one prompt, by its identity");
    // and the act after that one, with nothing answered still: the same again, no head turned by asking twice
    let twice = faculty.prompt_view_within(&sent.ws, 200_000);
    assert!(same_request(&twice, &sent.turned));
}

// what this catches (Codex on #6636 at 861ef686d6): her head's tools and its text sat under two locks and her tail under a
// third, each published on its own, so a checkpoint written between them kept the tools of one head with the text of
// another, or a head beside the tail sent behind a different one. They are one change: a checkpoint after an offer
// keeps the offered head AND its tail, one after the engine refused it before holding any keeps neither, and a prompt
// offered and refused twice leaves her exactly where the first refusal did.
#[test]
fn a_checkpoint_keeps_an_offered_head_with_its_tail_and_a_refused_one_with_neither() {
    let sent = Unanswered::new();
    let offered = Checkpointed::of(&sent.memory);
    assert_eq!(offered.head.sent.as_ref().map(|head| &head.specs), sent.turned.tools.specs.as_ref(), "the head it was sent behind");
    assert_ne!(offered.head, sent.unsent.head);
    assert_ne!(offered.views, sent.unsent.views, "and the tail sent behind it");
    sent.faculty.view_withdrawn(sent.turned.activity);
    assert_eq!(Checkpointed::of(&sent.memory), sent.unsent, "refused before the engine held any: as if never handed over");
    // the same act again, refused again
    let mut again = sent.faculty.prompt_view_within(&sent.ws, 200_000);
    let unsent = Checkpointed::of(&sent.memory);
    assert_eq!(unsent.head, sent.unsent.head, "rendering holds no head");
    sent.faculty.view_offered(again.activity, &mut again);
    assert_eq!(Checkpointed::of(&sent.memory).head, offered.head, "the head her refused call turned is offered again");
    sent.faculty.view_withdrawn(again.activity);
    assert_eq!(Checkpointed::of(&sent.memory), unsent, "and withdrawn to the one she began with");
}

// what this catches (card 0ca40589; the M5, 2026-12-28 11:59Z on 55f52d15ce): one head was kept for the whole mind, and
// each activity of a mind is its own engine stream holding the head text IT was last sent. A head turned by an act in
// one activity became the head of every activity, so a stream laid under the earlier text was sent other text at its
// first bytes and the engine re-read it whole (one stream: held 501,246 tokens, shared 2,252, rewrote 498,994, about 23
// minutes of the Core; 20 other streams reused what they held). Each stream keeps its own head: after one stream's head
// turns and the core restarts, the other stream is sent the head it holds, byte for byte, and the turned stream its own.
// Not proven here: the token prefix the engine holds; that receipt is live (`persona.engine.diverged` joined to the
// `head` of `delib.prompt.seams` per stream).
#[test]
fn each_stream_of_a_mind_is_sent_the_head_it_holds_after_another_streams_head_turned() {
    let here = Workspace::new("what changed on the board?");
    let mut there = Workspace::new("what changed on the board?");
    there.activity_room_id = uuid::Uuid::new_v4();
    let before = Arc::new(WorkingMemory::new(8));
    let first = asha_with_hands().with_working_memory(Arc::clone(&before));
    let here_first = served_tools_view(&first, &here, 200_000);
    let there_first = served_tools_view(&first, &there, 200_000);
    assert_ne!(here_first.activity, there_first.activity, "fixture: two streams of one mind");
    let kept = before.snapshot().heads;
    assert_eq!(kept.len(), 2, "her checkpoint keeps a head for each stream");
    let Some(held) = kept.into_iter().find(|(activity, _)| *activity == here_first.activity).and_then(|(_, head)| head.tools) else {
        panic!("her first act here held a head")
    };
    // the build changes; her call here meets the change and turns THIS stream's head
    let memory = restarted(&before);
    let faculty = Unanswered::rebuilt(&memory, &held);
    memory.tool_head().refused_for(continuum_base::time::EpochMs::now(), Some(here_first.activity), &Unmet { verb: held.names[0].as_str().into(), field: "added_by_this_build".into() });
    let here_turned = served_tools_view(&faculty, &here, 200_000);
    assert_ne!(here_turned.tools.specs, here_first.tools.specs, "her refused call turned this stream's head");
    // a restart: her record of the refusal is gone with the process, her checkpoint is not
    let memory = restarted(&memory);
    let faculty = Unanswered::rebuilt(&memory, &held);
    assert!(faculty.hands(&there).kept(), "the other stream's head is the one it holds: nothing is selected again");
    let there_again = faculty.prompt_view_within(&there, 200_000);
    assert_eq!(there_again.system, there_first.system, "the other stream's system message as it was sent");
    assert_eq!(wire(&there_again.tools), wire(&there_first.tools), "and its tools as they were sent: the stream reuses what it holds");
    assert!(faculty.hands(&here).kept());
    let here_again = faculty.prompt_view_within(&here, 200_000);
    assert_eq!(wire(&here_again.tools), wire(&here_turned.tools), "the turned stream is sent the head it turned to");
}
