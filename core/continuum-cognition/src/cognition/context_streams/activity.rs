//! Which activity a record of hers belongs to (THE-WHOLE-MIND.md §7, "Focus"): the one mapping, read
//! by the step that names its activity ([`of_step`]), by every source that scopes her
//! memory to the view it feeds, and by the drain that releases what a view folded, so what a view
//! shows and what it may release can never disagree.

use continuum_persona_engine::protocol::ActivityId;

/// The room a step of hers belongs to: her mind room when she thinks there (her private activity,
/// whose thoughts stay hers alone), otherwise the activity her hands resolved for the step
/// (`Workspace::activity_room_id`), where her acts and settlements land too. Her thoughts, her acts
/// and her view of the step are all keyed by this one room.
pub(crate) fn room_of_step(persona: uuid::Uuid, ws: &crate::cognition::workspace::Workspace) -> uuid::Uuid {
    if continuum_base::mind_room::is_private_room(persona, ws.room_id) {
        ws.room_id
    } else {
        ws.activity_room_id
    }
}

/// The activity a step of hers is in ([`room_of_step`]'s).
pub(crate) fn of_step(persona: uuid::Uuid, ws: &crate::cognition::workspace::Workspace) -> ActivityId {
    of_room(room_of_step(persona, ws))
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
