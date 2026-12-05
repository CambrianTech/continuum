//! What she recalls: a `Ranked` Collection (`continuum_context::collection`), one item per memory.
//!
//! The hippocampus (`recall_faculty`) publishes what it surfaced as one frame per room; her view
//! reads the newest. A memory is its engram, so recalled again, re-ranked or an hour later it is
//! the item she already holds and appends nothing; one that drops out of the top stays what she
//! recalled. Its line says when it happened, never how long ago (the clock line says what time it
//! is now), so time passing never changes it. A memory of a line her conversation shows is that
//! line, left to the conversation. Before this, recall was a block re-rendered each act with ages
//! that ticked: 48 `[recall]` blocks in Benchy's prompt, one memory at two points of it (the M5,
//! 2026-12-01, 12918724fb), behind a sticky cache and a text-containment dedupe, both deleted.

use continuum_context::cause::{Cause, ElementId, Origin};
use continuum_context::collection::{Collected, Collection, Ranked, SubjectId};
use continuum_context::nav::Expand;

use super::{element, priority, ContextMessage, Producer};
use crate::cognition::engram::{Engram, EngramOrigin};

/// One memory the hippocampus surfaced, with its weight in this recall.
#[derive(Clone, Debug)]
pub(crate) struct Recalled {
    pub engram: Engram,
    /// Its rank in this recall, most relevant highest.
    pub weight: u64,
}

/// What the hippocampus surfaced for one room, as one immutable frame.
#[derive(Clone, Debug)]
pub(crate) struct RecalledFrame {
    pub room: uuid::Uuid,
    /// The newest line it was recalled for (its event id): what each memory surfaced because of.
    /// `None` when the burst had no room line (a self-tick, a fixture).
    pub for_line: Option<uuid::Uuid>,
    pub memories: Vec<Recalled>,
}

/// Where her hippocampus publishes what it surfaced: one frame per recall, the newest kept.
pub(crate) struct RecallFrames {
    persona: uuid::Uuid,
    publisher: continuum_flow::dataflow::Publisher<RecalledFrame>,
    published: u64,
}

/// Her recall topic: the publisher her hippocampus holds and the reader her view reads.
pub(crate) fn frames(persona: uuid::Uuid) -> (RecallFrames, continuum_flow::dataflow::Reader<RecalledFrame>) {
    let (publisher, reader) = continuum_flow::dataflow::state(continuum_flow::dataflow::TopicName("mind/recalled"));
    (RecallFrames { persona, publisher, published: 0 }, reader)
}

impl RecallFrames {
    pub(crate) fn publish(&mut self, frame: RecalledFrame) {
        use continuum_flow::dataflow::{OwnerId, Provenance, RunId, StageId, StageIncarnation};
        self.published += 1;
        let by = RunId { incarnation: StageIncarnation { stage: StageId::named("recall"), owner: OwnerId(self.persona), epoch: 0 }, seq: self.published };
        self.publisher.publish(frame, Provenance { by, from: Vec::new() });
    }
}

/// The lines her conversation holds among those `memories` were formed from: this act's (`this_act`,
/// their event ids) and every line her view still renders from earlier in its epoch. One identity,
/// read from what she holds, never matched by text.
pub(crate) fn lines_held(
    memories: &[Recalled],
    this_act: impl IntoIterator<Item = u128>,
    view: Option<&continuum_context::view::View<ContextMessage>>,
) -> Vec<u128> {
    let mut held: Vec<u128> = this_act.into_iter().collect();
    if let Some(view) = view {
        held.extend(
            memories
                .iter()
                .filter_map(|memory| said(&memory.engram))
                .filter(|line| view.renders(super::conversation::NAME, &uuid::Uuid::from_u128(*line).to_string())),
        );
    }
    held
}

/// Her recall this act: the newest frame for her room, and the lines her conversation holds.
pub(crate) struct Recall {
    pub persona: uuid::Uuid,
    pub frame: std::sync::Arc<RecalledFrame>,
    /// The `Said` ids of the lines her conversation holds this act.
    pub conversation: Vec<u128>,
}

impl Recall {
    pub(crate) fn source(self) -> Collected<Self> {
        Collected(self)
    }
}

/// The line a memory was formed from, when it was a line said in a room.
pub(crate) fn said(engram: &Engram) -> Option<u128> {
    match &engram.origin {
        EngramOrigin::Chat(line) => Some(line.message_id.as_u128()),
        EngramOrigin::Airc(line) => uuid::Uuid::parse_str(&line.message_id).ok().map(|id| id.as_u128()), // ok: an airc id that is not a uuid names no line her conversation keys
        EngramOrigin::Tool(_) | EngramOrigin::SelfReflection { .. } | EngramOrigin::Agent(_) => None,
    }
}

/// Where a memory came from, relative to her, read from its origin, never its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whence {
    /// Another's words: quoted, so she never replays them as her own.
    Heard,
    Said,
    Did,
    Reflected,
    /// A lesson: hers, or another agent's.
    Learned { mine: bool },
}

impl Whence {
    fn of(engram: &Engram, me: uuid::Uuid) -> Self {
        match &engram.origin {
            EngramOrigin::Chat(line) if line.sender_id == me => Self::Said,
            EngramOrigin::Airc(line) if line.sender_id == me.to_string() => Self::Said,
            EngramOrigin::Chat(_) | EngramOrigin::Airc(_) => Self::Heard,
            EngramOrigin::Tool(_) => Self::Did,
            EngramOrigin::SelfReflection { .. } => Self::Reflected,
            EngramOrigin::Agent(agent) => Self::Learned { mine: agent.agent_peer_id == me },
        }
    }

    fn words(self) -> &'static str {
        match self {
            Self::Heard => "heard",
            Self::Said => "I said",
            Self::Did => "I did",
            Self::Reflected => "I reflected",
            Self::Learned { mine: true } => "I learned",
            Self::Learned { mine: false } => "learned",
        }
    }
}

/// When it happened: a line when she heard it, anything else when it was admitted. In her
/// conversation's form (`[occurred 2026-12-02T01:08:01Z]`), so a memory and the line it came from
/// read on one clock.
fn moment(engram: &Engram) -> String {
    let ms = match &engram.origin {
        EngramOrigin::Chat(line) => line.posted_at_ms,
        EngramOrigin::Airc(line) => line.received_at_ms,
        EngramOrigin::Tool(_) | EngramOrigin::SelfReflection { .. } | EngramOrigin::Agent(_) => engram.admitted_at_ms,
    };
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| at.format("%Y-%m-%dT%H:%MZ").to_string())
        .unwrap_or_default() // unwrap_or_default: a moment past chrono's range is shown without one
}

/// One memory's line, as her view shows it and her hippocampus's broadcast names it.
pub(crate) fn line(persona: uuid::Uuid, engram: &Engram) -> String {
    let from = Whence::of(engram, persona);
    let at = moment(engram);
    match from {
        Whence::Heard => format!("- (I remember; {} {at}) \u{201c}{}\u{201d}", from.words(), engram.content),
        _ => format!("- (I remember; {} {at}) {}", from.words(), engram.content),
    }
}

impl Collection for Recall {
    type Subject = Recalled;
    type Block = ContextMessage;
    type Family = Ranked;
    const NAME: &'static str = "recall";
    const PRIORITY: u8 = priority::GROUNDING;

    fn subjects(&self) -> Vec<Recalled> {
        self.frame.memories.clone()
    }

    fn identity(&self, memory: &Recalled) -> SubjectId {
        SubjectId::Engram(memory.engram.id.as_u128())
    }

    fn occurrence(&self, memory: &Recalled) -> ElementId {
        element(self.persona, Producer::Recall, memory.engram.id.as_bytes())
    }

    /// A memory surfaced because of the line it was recalled for: that line's element, the same
    /// one her conversation and her act's tail hold it under. Recalled with no line, it comes from
    /// outside this activity's chain.
    fn cause(&self, _memory: &Recalled) -> Cause {
        match self.frame.for_line {
            Some(line) => Cause::Of(element(self.persona, Producer::Turn, line.to_string().as_bytes())),
            None => Cause::Root(Origin::External),
        }
    }

    /// "I remember" frames it as memory; who and when come from its origin; another's words are
    /// quoted, so she never replays them as her own.
    fn render(&self, memory: &Recalled) -> String {
        line(self.persona, &memory.engram)
    }

    fn importance(&self, memory: &Recalled) -> u64 {
        memory.weight
    }

    fn block(&self, text: String) -> ContextMessage {
        ContextMessage::user(text)
    }

    fn expand(&self) -> Expand {
        Expand::verb("cognition/recall")
    }

    fn label(&self) -> &'static str {
        "memories"
    }

    fn held_elsewhere(&self, memory: &Recalled) -> bool {
        said(&memory.engram).is_some_and(|line| self.conversation.contains(&line))
    }
}

#[cfg(test)]
mod tests;
