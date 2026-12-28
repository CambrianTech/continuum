//! The episodes a mind's dreams have digested, as an ORM entity: one row per mind in her own store
//! (`engrams.sqlite`), beside the facts it names, written after each fact a dream admits and read at the first dream.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::orm::{BaseEntity, Entity, OrmStore, OrmStoreError};

/// Each digested episode with the fact it went into; `None` once a restart has found that fact kept.
pub type Digested = HashMap<Uuid, Option<Uuid>>;

/// One mind's digested episodes.
#[derive(Debug, Clone, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "digested_episodes")]
pub struct DigestedRecord {
    #[serde(flatten)]
    pub base: BaseEntity,

    /// Whose they are; also the row id, so there is one row per mind.
    #[entity(unique, indexed)]
    pub persona_id: Uuid,

    #[entity(json)]
    pub episodes: Digested,
}

/// Her row, by her persona id.
pub struct DigestedStore {
    store: Arc<OrmStore<DigestedRecord>>,
    persona_id: Uuid,
}

impl DigestedStore {
    pub fn new(store: Arc<OrmStore<DigestedRecord>>, persona_id: Uuid) -> Self {
        Self { store, persona_id }
    }

    /// What an earlier life digested; empty when none did.
    pub async fn load(&self) -> Result<Digested, OrmStoreError> {
        Ok(self.store.find_by_id(self.persona_id).await?.map_or_else(Digested::new, |record| record.episodes))
    }

    /// Keep `episodes` as her row.
    pub async fn keep(&self, episodes: &Digested) -> Result<(), OrmStoreError> {
        let mut base = BaseEntity::for_new_record();
        base.id = self.persona_id.to_string();
        let record = DigestedRecord { base, persona_id: self.persona_id, episodes: Digested::clone(episodes) };
        // `save` only inserts
        match self.store.find_by_id(self.persona_id).await? {
            Some(_) => self.store.update(self.persona_id, &record).await,
            None => self.store.save(self.persona_id, &record).await,
        }
    }
}
