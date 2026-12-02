//! Which activity a record of hers belongs to (THE-WHOLE-MIND.md §7, "Focus"): the one mapping, read
//! by the act that names its activity (`Workspace::activity`), by every source that scopes her
//! memory to the view it feeds, and by the drain that releases what a view folded, so what a view
//! shows and what it may release can never disagree.

use continuum_persona_engine::protocol::ActivityId;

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
