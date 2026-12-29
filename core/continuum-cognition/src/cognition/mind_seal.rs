//! Her seal, by persona (CONTINUUM-ENGINE 5.1): the one way cognition seals what is hers alone at
//! rest. The mind layer hands it in when her airc runtime is seated (her mind store, opened once);
//! cognition never holds her key, only this handle, and a mind with no seal here (an eval mind, a
//! replay) has none: a private part it would need to write or open is refused, never written plain.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use continuum_saved_state::Seal;
use parking_lot::RwLock;
use uuid::Uuid;

fn seals() -> &'static RwLock<HashMap<Uuid, Arc<dyn Seal>>> {
    static SEALS: OnceLock<RwLock<HashMap<Uuid, Arc<dyn Seal>>>> = OnceLock::new();
    SEALS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Seat her seal; a later seat (a respawn) replaces the earlier.
pub fn seat(persona: Uuid, seal: Arc<dyn Seal>) {
    seals().write().insert(persona, seal);
}

/// Her seal, when she has one on this node.
pub fn of(persona: Uuid) -> Option<Arc<dyn Seal>> {
    seals().read().get(&persona).cloned()
}

/// Why her private part could not be sealed or opened.
#[derive(Debug, thiserror::Error)]
pub enum SealRefusal {
    #[error("she has private state and no seal on this node; it is never written or read plain")]
    NoSeal,
    #[error("her seal refused: {0}")]
    Refused(#[source] continuum_saved_state::SealError),
}

impl From<SealRefusal> for std::io::Error {
    fn from(refusal: SealRefusal) -> Self {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, refusal)
    }
}

/// Seal `plain` as hers under `binding`.
pub fn seal(persona: Uuid, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, SealRefusal> {
    of(persona).ok_or(SealRefusal::NoSeal)?.seal(binding, plain).map_err(SealRefusal::Refused)
}

/// Open what [`seal`] sealed under the same `binding`.
pub fn open(persona: Uuid, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, SealRefusal> {
    of(persona).ok_or(SealRefusal::NoSeal)?.open(binding, sealed).map_err(SealRefusal::Refused)
}
