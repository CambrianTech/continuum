//! Generations she learns into no more and keeps: each named by a record of its own, so no sweep of her bucket takes the
//! files and whoever wants what it held can find it.
//!
//! One is set aside when its adapter names no lineage: nothing says whether she already wears a version of it, so learning
//! into it could give her one gene twice. Its lessons return to pending in the same commit.

use super::learn_checkpoint::{checkpoint_id, Forgotten, GenerationsRefused, LearnCheckpoint, Position};
use super::*;
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "training_trigger_generations_set_aside")]
pub(crate) struct SetAside {
    #[serde(flatten)]
    pub(super) base: BaseEntity,
    pub(crate) persona_id: Uuid,
    pub(crate) trait_kind: String,
    pub(crate) base_model: String,
    pub(crate) name: String,
    /// Its directory, where it was and stays.
    pub(crate) path: String,
    pub(crate) steps: i64,
    /// What it had learned.
    #[entity(json)]
    pub(crate) positions: Vec<Position>,
}

/// Ids one query names: a bucket has a few generations, and a query's length stays bounded.
const ASKED: usize = 256;

impl DurableStore {
    /// `key`'s newest generation `name` is hers to keep and not to learn into: a record of its own names it, the lessons it
    /// counted return to pending, and she has no newest generation, in one commit. Only while the row still names it, so
    /// told again, or late, it does nothing. A submission another owner holds keeps its state.
    pub(in crate::modules::training_trigger) async fn set_aside(&self, key: &BucketKey, name: &str) -> Result<Forgotten, GenerationsRefused> {
        let Some(row) = self.checkpoint_of(key).await.map_err(GenerationsRefused::Store)?.filter(|row| row.name == name) else {
            return Ok(Forgotten::default());
        };
        let id = set_aside_id(key, name);
        let mut base = BaseEntity::for_new_record();
        base.id = id.to_string();
        let LearnCheckpoint { persona_id, trait_kind, base_model, name, path, steps, positions, .. } = row.clone();
        let kept = SetAside { base, persona_id, trait_kind, base_model, name, path, steps, positions };
        self.release(&row, Some(self.set_aside.create_op(id, &kept)?)).await
    }

    /// Which of `records` ([`set_aside_id`]) stand: their ids alone are read, never what they had learned.
    pub(in crate::modules::training_trigger) async fn set_aside_among(&self, records: &[Uuid]) -> Result<HashSet<Uuid>, crate::orm::store::OrmStoreError> {
        let mut stand = HashSet::new();
        for asked in records.chunks(ASKED) {
            let these = QueryOperator::In(asked.iter().map(|id| id.to_string().into()).collect());
            let query = QueryBuilder::new(SetAside::COLLECTION).filter("id", these).limit(asked.len()).select(vec!["id".into()]);
            let found: Vec<(Uuid, serde::de::IgnoredAny)> = self.set_aside.find_projected(query.build()).await?;
            stand.extend(found.into_iter().map(|(id, _)| id));
        }
        Ok(stand)
    }
}

/// The one id of the record of `key`'s generation `name`.
pub(in crate::modules::training_trigger) fn set_aside_id(key: &BucketKey, name: &str) -> Uuid {
    Uuid::new_v5(&checkpoint_id(key), name.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::super::learn_checkpoint::Generation;
    use super::*;

    impl DurableStore {
        pub(in crate::modules::training_trigger) async fn is_set_aside(&self, key: &BucketKey, name: &str) -> bool {
            !self.set_aside_among(&[set_aside_id(key, name)]).await.expect("test: read").is_empty()
        }
    }

    // what this catches (Codex): one asked about past the first query's worth read as not set aside, and so deleted.
    #[tokio::test]
    async fn one_past_the_first_query_is_still_found() {
        let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
        let store = DurableStore::new(adapter).await.expect("test: store");
        let key = BucketKey { persona_id: Uuid::from_u128(7), trait_kind: "code".into(), base_model: "qwen".into() };
        let generation = Generation { name: "g1".into(), path: "/train/g1.checkpoint".into(), binding: "b".into(), steps: 8, provenance: serde_json::json!({}), persona_name: "Kimi".into(), signature: None };
        store.commit_checkpoint(&key, generation, &[]).await.expect("test: g1");
        store.set_aside(&key, "g1").await.expect("test: set aside");
        let kept = set_aside_id(&key, "g1");
        let asked: Vec<Uuid> = (0..ASKED).map(|other| set_aside_id(&key, &format!("other-{other}"))).chain([kept]).collect();
        assert_eq!(asked.len(), ASKED + 1, "the last alone is in a second query");
        assert_eq!(store.set_aside_among(&asked).await.expect("test: read"), HashSet::from([kept]));
    }

    // what this catches (Codex): an old generation's only record gone with its row, so the next sweep deletes the one copy
    // of what she learned; its lessons lost, or returned to one who learns them already; a second telling, or one that comes
    // after a newer generation, taking that one's lessons back; and another bucket's generation kept or taken for hers.
    #[tokio::test]
    async fn a_generation_set_aside_is_kept_and_its_lessons_are_pending_once() {
        let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
        let store = DurableStore::new(adapter).await.expect("test: store");
        let bucket = |trait_kind: &str| BucketKey { persona_id: Uuid::from_u128(7), trait_kind: trait_kind.into(), base_model: "qwen".into() };
        let generation = |name: &str| Generation { name: name.into(), path: format!("/train/{name}.checkpoint"), binding: "b".into(), steps: 8, provenance: serde_json::json!({}), persona_name: "Kimi".into(), signature: None };
        let (key, other) = (bucket("code"), bucket("speech"));
        let (hers, row) = super::super::arrivals::tests::submission(1, 2);
        let (retired, mut retired_row) = super::super::arrivals::tests::submission(2, 1);
        retired_row.retirement_id = Some(Uuid::new_v4());
        store.submissions.save(hers, &row).await.expect("test: saved");
        store.submissions.save(retired, &retired_row).await.expect("test: saved");
        let positions = [(hers, 2), (retired, 1)].map(|(submission, learned)| Position { submission, learned });
        store.commit_checkpoint(&key, generation("g1"), &positions).await.expect("test: g1");
        store.commit_checkpoint(&other, generation("s1"), &[]).await.expect("test: s1");

        assert_eq!(store.set_aside(&key, "g0").await.expect("test: not hers"), Forgotten::default());
        assert_eq!(store.set_aside(&key, "g1").await.expect("test: set aside"), Forgotten { row: true, returned: 1, purged: 0, owned_elsewhere: 1 });
        let pending = store.submissions.find_by_id(hers).await.expect("test: read").expect("test: row");
        assert_eq!((pending.learned, pending.is_pending), (0, true));
        assert!(store.is_set_aside(&key, "g1").await);
        assert!(!store.is_set_aside(&other, "g1").await, "another bucket has none of that name");
        assert!(store.checkpoint_of(&key).await.expect("test: read").is_none(), "she seats fresh");

        store.commit_checkpoint(&key, generation("g2"), &[Position { submission: hers, learned: 1 }]).await.expect("test: g2");
        assert_eq!(store.set_aside(&key, "g1").await.expect("test: told again, late"), Forgotten::default());
        assert_eq!(store.checkpoint_of(&key).await.expect("test: read").expect("test: g2").name, "g2");
        assert!(store.is_set_aside(&key, "g1").await, "still kept beside her new one");
        assert!(!store.is_set_aside(&key, "g2").await);
    }
}
