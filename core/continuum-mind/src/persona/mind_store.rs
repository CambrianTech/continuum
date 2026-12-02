//! Her sealed mind store, reached through her own airc runtime so the core never holds her
//! key: where her private continuation (sink 10 of `cognition::mind_room`) is kept across a
//! restart.

use uuid::Uuid;

use crate::persona::PersonaAircRuntimeRegistry;

/// Seal her private continuation into her mind store (`Some`), or clear it (`None`).
/// Goes through her own runtime's `Airc::mind_store()`, so the core never holds her key.
/// `Ok(false)` = she has no resident airc runtime here; nothing was written.
pub fn seal_continuation(
    persona: Uuid,
    continuation: Option<&crate::cognition::attention::Continuation>,
) -> Result<bool, String> {
    let Some(runtime) = PersonaAircRuntimeRegistry::try_global().and_then(|r| r.get(persona)) else {
        return Ok(false);
    };
    let store = runtime.airc().mind_store().map_err(|e| e.to_string())?;
    let id = crate::cognition::mind_room::continuation_record_id(persona);
    match continuation {
        Some(c) => {
            let json = serde_json::to_string(c).map_err(|e| e.to_string())?; // disk boundary: her continuation as a sealed record in her mind store
            store.put_at(id, &json).map_err(|e| e.to_string())?;
        }
        None => store.remove(id).map_err(|e| e.to_string())?,
    }
    Ok(true)
}

/// Her sealed private continuation, if she left one: read back at boot so a Resume wake
/// continues her private thread after a restart. A store that will not open or a record
/// that will not parse is probed and read as none: her open state boots regardless.
pub fn sealed_continuation(persona: Uuid) -> Option<crate::cognition::attention::Continuation> {
    let runtime = PersonaAircRuntimeRegistry::try_global()?.get(persona)?;
    let store = match runtime.airc().mind_store() {
        Ok(store) => store,
        Err(e) => {
            continuum_base::probe!(class = "mind.private.store_unopened", persona = %persona, error = %e.to_string(), "her mind store did not open at boot; no private continuation restored");
            return None;
        }
    };
    let id = crate::cognition::mind_room::continuation_record_id(persona);
    if !store.list().ok()?.contains(&id) {
        return None;
    }
    match store.get(id).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) { // disk boundary: read back from her sealed mind store
        Ok(c) => Some(c),
        Err(e) => {
            continuum_base::probe!(class = "mind.private.continuation_unreadable", persona = %persona, error = %e, "her sealed continuation did not read back; not restored");
            None
        }
    }
}

/// Her mind store as the seal cognition asks for her private state at rest (`cognition::mind_seal`):
/// opened once when she is seated, so her key is unsealed once per life, and every open of a state
/// leaves a receipt she can read.
struct MindStoreSeal(airc_identity::mind::MindStore);

impl continuum_saved_state::Seal for MindStoreSeal {
    fn seal(&self, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, continuum_saved_state::SealError> {
        self.0.seal_state(binding, plain).map_err(continuum_saved_state::SealError::of)
    }
    fn open(&self, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, continuum_saved_state::SealError> {
        self.0.open_state(binding, sealed).map_err(continuum_saved_state::SealError::of)
    }
}

/// Seat her seal from her airc runtime before her memory is restored, so a private part she saved
/// opens. A store that does not open seats nothing and says so: a checkpoint with a private part
/// then refuses to restore, never restores without it.
pub fn seat_seal(persona: Uuid) {
    let Some(runtime) = PersonaAircRuntimeRegistry::try_global().and_then(|r| r.get(persona)) else {
        continuum_base::probe!(class = "mind.private.seal_unseated", persona = %persona, error = "no resident airc runtime", "she has no airc runtime here: no seal seated");
        return;
    };
    match runtime.airc().mind_store() {
        Ok(store) => crate::cognition::mind_seal::seat(persona, std::sync::Arc::new(MindStoreSeal(store))),
        Err(e) => continuum_base::probe!(
            class = "mind.private.seal_unseated",
            persona = %persona,
            error = %e.to_string(),
            "her mind store did not open: no seal seated; her private state is neither written nor read"
        ),
    }
}
