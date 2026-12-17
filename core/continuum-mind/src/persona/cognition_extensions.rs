//! Persona fills cognition's extension slots (`cognition::extensions`) at boot: the verbs
//! cognition calls that persona owns. One list, so the core's boot and a test that drives a
//! real turn install the same set. Each install replaces a previous one; installing twice is
//! harmless.

use std::sync::Arc;

use uuid::Uuid;

use crate::cognition::extensions::{self as ext, CreditSink, FleetLease, SlotFuture};
use crate::persona::PersonaAircRuntimeRegistry;

/// Install every slot.
pub fn install() {
    ext::install_room_voice(room_voice);
    ext::install_room_event(room_event);
    ext::install_card_carry(crate::persona::card_carry::request);
    ext::install_credit_sink(Arc::new(TrainingCredit));
    ext::install_cognition_pulse(crate::persona::cognition_pulse::touch);
    ext::install_mark_perceived(crate::persona::senses::mark_perceived);
    ext::install_remote_binding(|root, name| {
        crate::persona::remote_lane_factory::is_remote_bound(root, name).map_err(|e| e.to_string())
    });
    ext::install_quiesce_fleet(quiesce_fleet);
    ext::install_card_room(card_room);
    ext::install_held_work(held_work);
    crate::cognition::dream_consolidation::install_resident_review_boundaries(|persona| {
        crate::persona::training_producer::reviewed::boundaries::ReviewBoundaryStore::resident(persona)
            .map(|store| Arc::new(store) as Arc<dyn crate::cognition::dream_consolidation::ReviewBoundaryLedger>)
    });
    ext::install_lived_turn_settled(crate::cognition::experience::record_lived_turn);
    ext::install_pinned_workspace_map(|persona, root| {
        Arc::new(crate::persona::workspace_map_source::WorkspaceMapSource::for_pinned_root(persona, root.to_path_buf()))
    });
}

/// Her room voice is her airc citizen; no runtime on this node means nothing to speak through.
fn room_voice(receipt: ext::RoomReceipt) -> SlotFuture<Option<Result<(), ext::InRoomError>>> {
    Box::pin(async move {
        let runtime = PersonaAircRuntimeRegistry::try_global()?.get(receipt.persona)?;
        Some(
            crate::persona::airc_citizen::publish_text_in_room(runtime.airc(), receipt.room, &receipt.text)
                .await
                .map(|_| ())
                // The airc failure is typed and carried: the said-line probe fires with its cause.
                .map_err(ext::InRoomError::Publish),
        )
    })
}

/// Her room event: the telemetry / receipt plane — ONE Event frame carrying the node's telemetry
/// hint (publish_telemetry_in_room owns it), so act receipts never ride the conversational plane.
pub fn room_event(receipt: ext::RoomReceipt) -> SlotFuture<Option<Result<(), ext::InRoomError>>> {
    Box::pin(async move {
        let runtime = PersonaAircRuntimeRegistry::try_global()?.get(receipt.persona)?;
        match crate::persona::airc_citizen::publish_telemetry_in_room(runtime.airc(), receipt.room, &receipt.text).await {
            Ok(_) => Some(Ok(())),
            // The failure is the receipt's: typed and carried, so apply.rs's failed probe fires.
            Err(e) => Some(Err(ext::InRoomError::Publish(e))),
        }
    })
}

/// The room whose board holds `card`, by the one definition (`work_board::horizon`).
fn card_room(persona: Uuid, card: Uuid) -> SlotFuture<Option<Uuid>> {
    Box::pin(async move {
        let runtime = PersonaAircRuntimeRegistry::try_global()?.get(persona)?;
        crate::persona::work_board::horizon::room_holding_card(runtime.airc(), airc_lib::WorkCardId::from_uuid(card))
            .await
            .map(|room| room.channel.as_uuid())
    })
}

/// Her held work as her board shows it now (`persona::held_work`).
fn held_work(persona: Uuid) -> SlotFuture<Option<crate::cognition::workspace::HeldWork>> {
    Box::pin(crate::persona::held_work::read(persona))
}

fn quiesce_fleet() -> Option<FleetLease> {
    let lease = PersonaAircRuntimeRegistry::try_global()?.quiesce_all();
    Some(FleetLease::new(lease.count(), Box::new(lease)))
}

/// Cognition's credit judgments land in persona's training producer.
struct TrainingCredit;

impl CreditSink for TrainingCredit {
    fn speech_discipline(&self, persona_id: Uuid, persona_name: String, base_model: String, burst: String, marker: &'static str) {
        crate::persona::training_producer::produce_speech_discipline(persona_id, persona_name, base_model, burst, marker);
    }

    fn settle_instance(&self, instance: &str, passed: bool) {
        crate::persona::training_producer::settle_instance_credit(instance, passed);
    }

    fn settle_card(&self, card: Uuid, passed: bool) -> SlotFuture<()> {
        Box::pin(crate::persona::training_producer::settle_card_credit(card, passed))
    }
}

#[cfg(test)]
mod tests {
    // what this catches (Cormac on #5380): the settle driver recording her lived turns through a
    // slot nothing fills. The boot install must fill it, or every turn settles with no record in
    // her curriculum while she visibly deliberates.
    #[test]
    fn install_fills_the_lived_turn_slot() {
        super::install();
        assert!(crate::cognition::extensions::lived_turn_settled_installed());
    }
}
