//! What leaves a mind's memory on request: a whole episode forgotten, or a class of content scrubbed out of the engrams
//! that keep it. Her disk changes first and her memory only once it has, so nothing let go of returns at a restart, and
//! a refused write leaves both as they were: asking again asks for the same thing.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::AdmissionState;
use crate::cognition::engram::Engram;
use crate::cognition::redaction::{RedactionPolicy, RedactionReport};
use crate::orm::OrmStoreError;

impl AdmissionState {
    /// Drop every engram of the episode `context_id`; returns how many. A proctored exam's episode goes this way: she
    /// sits it with her whole memory, and its answer key stays out of what she carries on.
    pub async fn forget_context(&self, context_id: Uuid) -> Result<usize, OrmStoreError> {
        let _turn = self.letting_go.lock().await;
        let ids: Vec<Uuid> = self.engrams.lock().iter().filter(|e| e.context_id == Some(context_id)).map(|e| e.id).collect();
        if ids.is_empty() {
            return Ok(0);
        }
        let sink = self.persistence.read().clone();
        sink.remove(&ids).await?;
        // The membership set is built before the lock is taken (card 328b8ad8): retain used to scan a Vec per engram
        // under the engrams lock, O(n·m) work while every recall waits on that same lock.
        let doomed: HashSet<Uuid> = ids.iter().copied().collect();
        self.engrams.lock().retain(|engram| !doomed.contains(&engram.id));
        Ok(ids.len())
    }

    /// Scrub what `policy` detects out of every engram's content and recall keys. The engram stays, with its id,
    /// salience and history: she remembers having answered, and no longer the answer key, the secret, the address.
    ///
    /// The `seen_content` hash of the old text stays: that text is gone, and admitting it again is not a duplicate of
    /// the memory that no longer holds it.
    pub async fn redact(&self, policy: &RedactionPolicy) -> Result<RedactionReport, OrmStoreError> {
        let mut total = RedactionReport::default();
        if policy.is_noop() {
            return Ok(total);
        }
        let _turn = self.letting_go.lock().await;
        let scrubbed: Vec<Engram> = self.engrams.lock().iter().filter_map(|engram| scrub(engram, policy, &mut total)).collect();
        if scrubbed.is_empty() {
            return Ok(total);
        }
        let sink = self.persistence.read().clone();
        sink.rewrite(&scrubbed).await?;
        let mut scrubbed: HashMap<Uuid, Engram> = scrubbed.into_iter().map(|engram| (engram.id, engram)).collect();
        for engram in self.engrams.lock().iter_mut() {
            if let Some(clean) = scrubbed.remove(&engram.id) {
                engram.content = clean.content;
                engram.recall_keys = clean.recall_keys;
            }
        }
        Ok(total)
    }
}

/// `engram` without what `policy` detects, counted into `total`; None when it holds none of it.
fn scrub(engram: &Engram, policy: &RedactionPolicy, total: &mut RedactionReport) -> Option<Engram> {
    let (content, mut found) = policy.redact(&engram.content);
    let recall_keys = engram
        .recall_keys
        .iter()
        .map(|key| {
            let (key, in_key) = policy.redact(key);
            found.merge(&in_key);
            key
        })
        .collect();
    if found.is_empty() {
        return None;
    }
    total.merge(&found);
    Some(Engram { content, recall_keys, ..engram.clone() })
}
