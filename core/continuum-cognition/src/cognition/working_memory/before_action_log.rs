//! MIGRATION, ONE RELEASE: a checkpoint written before the action log carried her results only as
//! `recent_results`, each `(seq, room, result)`. The M5 held nine such checkpoints on 2026-12-05 (dormant
//! residents, saved 2026-11-21); none decoded ("invalid length 3, expected a tuple of size 5"), so
//! eviction failed closed on every one of their saved outputs and none of them could be restored. Each
//! old entry is read as the record the ledger makes of a receipt with no typed call (`unrecorded`, no
//! handle), and [`records`] gives a checkpoint with no action log its results as action records, so
//! a restore keeps what she held. Her next checkpoint is written in the current shape; this file goes
//! when no checkpoint from before 2026-11-22 remains.

use serde::{Deserialize, Deserializer};
use uuid::Uuid;

use super::action_log::ActionRecord;

/// A retained result `(seq, room, result, operation, handle)`, the snapshot's shape.
pub(super) type Retained = (u64, Option<Uuid>, String, String, Option<String>);

#[derive(Deserialize)]
#[serde(untagged)]
enum Shape {
    Current(u64, Option<Uuid>, String, String, Option<String>),
    BeforeOperations(u64, Option<Uuid>, String),
}

/// `recent_results` in either shape; an old entry's operation is the ledger's `unrecorded`.
pub(crate) fn retained<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Retained>, D::Error> {
    Ok(Vec::<Shape>::deserialize(deserializer)?
        .into_iter()
        .map(|shape| match shape {
            Shape::Current(seq, room, result, operation, handle) => (seq, room, result, operation, handle),
            Shape::BeforeOperations(seq, room, result) => (seq, room, result, "unrecorded".to_owned(), None),
        })
        .collect())
}

/// A checkpoint with no action log: her retained results, as the records the ledger keeps.
pub(super) fn records(retained: &[Retained]) -> Vec<ActionRecord> {
    retained
        .iter()
        .map(|(seq, room, result, operation, handle)| ActionRecord {
            seq: *seq,
            room: *room,
            scope: None,
            operation: operation.clone(),
            head: None,
            summary: None,
            result: Some(result.clone()),
            handle: handle.clone(),
            stored_chars: None,
            stored_content: None,
            run: None,
            body: None,
            received_ms: None,
            act: None,
            verbs: Vec::new(),
        })
        .collect()
}
