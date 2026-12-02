//! Which activity a record of hers belongs to (THE-WHOLE-MIND.md §7, "Focus"): the one mapping, read
//! by the step that names its activity ([`of_step`]), by every source that scopes her
//! memory to the view it feeds, and by the drain that releases what a view folded, so what a view
//! shows and what it may release can never disagree.

use continuum_persona_engine::protocol::ActivityId;

/// The activity a step of hers is in: the room her step's owner resolved for it
/// (`persona_workspace::activity_room_for`, the one owner: her mind room for a private turn, whatever
/// her hands hold; otherwise the room of the card her hands work, else the wake room). Her thoughts,
/// her acts, her settlements and her view of the step are all keyed by it, so no record of a private
/// turn lands in a shared activity (Codex on 303ef29327: a second rule here disagreed with it).
pub(crate) fn of_step(ws: &crate::cognition::workspace::Workspace) -> ActivityId {
    of_room(ws.activity_room_id)
}

/// The activity a room's records belong to: anchored to the room until an activity carries its own
/// anchors (a card, a thread).
pub(crate) fn of_room(room: uuid::Uuid) -> ActivityId {
    ActivityId(room)
}

/// Whether a record made in `room` belongs to `activity`. A record of no room (one checkpointed
/// before rooms were kept) belongs to no activity: it is her history, reachable by its handle, and
/// never piles into a view.
pub(crate) fn holds(activity: ActivityId, room: Option<uuid::Uuid>) -> bool {
    room.is_some_and(|room| of_room(room) == activity)
}
