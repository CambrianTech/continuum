//! The durable cursor of in-place learning (card 4114a2c6): one row per bucket naming the newest
//! checkpoint generation the engine confirmed, and the journal positions that generation holds.
//!
//! An update the engine committed lives only in its memory until a generation holding it is
//! published; so the cursor moves only with a confirmed generation (Codex on 608651e77). The
//! submissions' `learned` counts and `pending` flags are this row's projection, applied after it is
//! written and re-applied on start; both are monotonic, so a crash between the two is repaired by
//! applying again. Progress since the newest generation is volatile: after a restart the bucket's
//! shadow is restored from the generation and the examples past its positions are learned again.

use super::*;

/// Where one submission stands in a generation: its first `learned` examples are in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Position {
    pub(crate) submission: Uuid,
    pub(crate) learned: u32,
}

/// A bucket's newest confirmed checkpoint generation.
#[derive(Debug, Clone, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "training_trigger_learn_checkpoints")]
pub(crate) struct LearnCheckpoint {
    #[serde(flatten)]
    pub(super) base: BaseEntity,
    pub(crate) persona_id: Uuid,
    pub(crate) trait_kind: String,
    pub(crate) base_model: String,
    /// The bare name it was saved under; the generation is `<name>.checkpoint` in the engine's
    /// train dir.
    pub(crate) name: String,
    pub(crate) binding: String,
    /// Optimizer updates the generation holds, as the engine counted them.
    pub(crate) steps: i64,
    #[entity(json)]
    pub(crate) provenance: serde_json::Value,
    #[entity(json)]
    pub(crate) positions: Vec<Position>,
    /// The generation's directory, as the engine published it: the candidate gene is its
    /// `adapter.gguf`.
    pub(crate) path: String,
    /// Her name, for the candidate's provenance.
    pub(crate) persona_name: String,
    /// The competence's signature (a fork's parent on it), stamped on each candidate.
    #[entity(json)]
    pub(crate) signature: Option<crate::genome::signature::GeneSignature>,
    /// The newest candidate's trial, and how many examples the generations held when it was taken:
    /// durable, so a candidate interrupted after its generation is taken again, and a restart never
    /// opens a second trial beside a settling one.
    pub(crate) candidate_trial: Option<Uuid>,
    pub(crate) candidate_at: u32,
}

impl LearnCheckpoint {
    /// This row's id, the cursor a page of generations continues after.
    pub(crate) fn cursor(&self) -> &str {
        &self.base.id
    }

    /// How many examples the generation holds, over every submission it consumed.
    pub(crate) fn learned(&self) -> u32 {
        self.positions.iter().map(|position| position.learned).sum()
    }
}

/// Why `forget_lost` or `relocate_generation` wrote nothing.
#[derive(Debug, thiserror::Error)]
pub(crate) enum GenerationsRefused {
    /// The store's own reads answer in text.
    #[error("the trainer's store failed: {0}")]
    Store(String),
    #[error("the trainer's rows could not be read or written: {0}")]
    Orm(#[from] crate::orm::store::OrmStoreError),
    #[error("{0} is not UTF-8, and a generation's path is stored as text")]
    NotUtf8(std::path::PathBuf),
}

/// What `forget_lost` did: whether it removed her row, and of the submissions the row counted, how many returned to
/// pending, how many were purged, and how many another owner holds (retired, carried, dispatched).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Forgotten {
    pub(crate) row: bool,
    pub(crate) returned: u32,
    pub(crate) purged: u32,
    pub(crate) owned_elsewhere: u32,
}

/// What a confirmed generation is, as the learner that published it describes it.
pub(crate) struct Generation {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) binding: String,
    pub(crate) steps: i64,
    pub(crate) provenance: serde_json::Value,
    pub(crate) persona_name: String,
    pub(crate) signature: Option<crate::genome::signature::GeneSignature>,
}

/// The one row id of `key`'s checkpoint: a bucket has exactly one, replaced by each newer generation.
pub(super) fn checkpoint_id(key: &BucketKey) -> Uuid {
    Uuid::new_v5(&key.persona_id, format!("learn-checkpoint:{}:{}", key.trait_kind, key.base_model).as_bytes())
}

impl DurableStore {
    /// `key`'s newest confirmed generation, if it has one.
    pub(in crate::modules::training_trigger) async fn checkpoint_of(&self, key: &BucketKey) -> Result<Option<LearnCheckpoint>, String> {
        self.learn_checkpoints.find_by_id(checkpoint_id(key)).await.map_err(|e| e.to_string())
    }

    /// Record generation `name` (confirmed by the engine) as `key`'s newest, holding `positions`,
    /// then project the positions onto the submissions. Positions merge with the previous
    /// generation's: a submission it does not name keeps where it stood.
    pub(in crate::modules::training_trigger) async fn commit_checkpoint(&self, key: &BucketKey, generation: Generation, positions: &[Position]) -> Result<(), String> {
        let id = checkpoint_id(key);
        let previous = self.checkpoint_of(key).await?;
        let (candidate_trial, candidate_at) = previous.as_ref().map_or((None, 0), |row| (row.candidate_trial, row.candidate_at)); // a bucket's first generation has had no candidate
        let mut merged = previous.map(|row| row.positions).unwrap_or_default(); // a bucket's first generation starts from no positions
        for position in positions {
            match merged.iter_mut().find(|held| held.submission == position.submission) {
                Some(held) => held.learned = held.learned.max(position.learned),
                None => merged.push(*position),
            }
        }
        let mut base = BaseEntity::for_new_record();
        base.id = id.to_string();
        let row = LearnCheckpoint {
            base,
            persona_id: key.persona_id,
            trait_kind: key.trait_kind.clone(),
            base_model: key.base_model.clone(),
            name: generation.name,
            binding: generation.binding,
            steps: generation.steps,
            provenance: generation.provenance,
            positions: merged,
            path: generation.path,
            persona_name: generation.persona_name,
            signature: generation.signature,
            candidate_trial,
            candidate_at,
        };
        match self.learn_checkpoints.find_by_id(id).await.map_err(|e| e.to_string())? {
            Some(_) => self.learn_checkpoints.update(id, &row).await.map_err(|e| e.to_string())?,
            None => self.learn_checkpoints.save(id, &row).await.map_err(|e| e.to_string())?,
        }
        self.project(&row).await
    }

    /// Up to `limit` buckets' newest generations with an id after `after`, in id order: the
    /// candidates the snapshot sweep pages through (one row per bucket).
    pub(in crate::modules::training_trigger) async fn checkpoints(&self, after: Option<&str>, limit: usize) -> Result<Vec<LearnCheckpoint>, String> {
        let mut query = QueryBuilder::new(LearnCheckpoint::COLLECTION).sort_asc("id").limit(limit);
        if let Some(after) = after {
            query = query.filter("id", QueryOperator::Gt(after.into()));
        }
        let result = self.adapter.query(query.build()).await;
        if !result.success {
            return Err(result.error.unwrap_or_else(|| "learn checkpoint query refused".into())); // the query failed; this supplies its missing diagnostic, never rows
        }
        result
            .data
            .ok_or("learn checkpoint query omitted rows")?
            .into_iter()
            .map(|row| row.decode().map_err(|e| e.to_string())) // decode the persisted ORM row into its typed owner
            .collect()
    }

    /// Record that `checkpoint`'s generation was adopted as candidate `trial`: only the candidate's
    /// two fields, on the row as it is now, so a newer generation committed meanwhile keeps its own
    /// name, path, steps and positions (Codex on bdebe70f5).
    pub(in crate::modules::training_trigger) async fn record_candidate(&self, checkpoint: &LearnCheckpoint, trial: Uuid) -> Result<(), String> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Candidate {
            candidate_trial: Uuid,
            candidate_at: u32,
        }
        let id = entity_id(&checkpoint.base)?;
        let fields = Candidate { candidate_trial: trial, candidate_at: checkpoint.learned() };
        self.learn_checkpoints.update_fields(id, &fields).await.map_err(|e| e.to_string())
    }

    /// `key`'s newest generation `lost` is gone from disk: what it held is learning she no longer has. Every submission
    /// it counted returns to pending with nothing learned (no generation of the bucket survives it: each replaces the
    /// last), and the row naming it is removed, in one commit, so her next generation never merges the lost positions
    /// and a restart never skips the lessons. Only while the row still names `lost`: a newer generation is left alone.
    /// A submission retired, carried to another base or dispatched keeps its state; its owner is not this bucket's
    /// learning. Refused without a write if any read fails, so it is tried again at her next seat.
    pub(in crate::modules::training_trigger) async fn forget_lost(&self, key: &BucketKey, lost: &str) -> Result<Forgotten, GenerationsRefused> {
        let Some(row) = self.checkpoint_of(key).await.map_err(GenerationsRefused::Store)? else { return Ok(Forgotten::default()) };
        if row.name != lost {
            return Ok(Forgotten::default()); // a newer generation was committed: it is hers
        }
        self.release(&row, None).await
    }

    /// `row` is her newest generation no more: what it counted returns to pending and the row goes, with `beside` in the one
    /// commit.
    pub(super) async fn release(&self, row: &LearnCheckpoint, beside: Option<crate::orm::types::BatchOperation>) -> Result<Forgotten, GenerationsRefused> {
        let mut forgotten = Forgotten { row: true, ..Forgotten::default() };
        let mut operations: Vec<_> = beside.into_iter().collect();
        for position in &row.positions {
            let Some(mut submission) = self.submissions.find_by_id(position.submission).await? else {
                forgotten.purged += 1; // purged: its examples are gone with it
                continue;
            };
            if submission.retirement_id.is_some() || submission.carried_to.is_some() || submission.dispatch_id.is_some() {
                forgotten.owned_elsewhere += 1;
                continue;
            }
            if submission.learned == 0 {
                continue;
            }
            submission.learned = 0;
            submission.is_pending = !submission.batch.examples.is_empty();
            operations.push(self.submissions.update_op(position.submission, &submission)?);
            forgotten.returned += 1;
        }
        operations.push(self.learn_checkpoints.delete_op(entity_id(&row.base).map_err(GenerationsRefused::Store)?));
        crate::orm::store::commit(&self.adapter, operations).await?;
        Ok(forgotten)
    }

    /// Point `key`'s generation `name` at `moved`, where its files are now (its class moved: engine-train left `cache/` on
    /// 2026-12-08, and boot moved the files). Only while the row still names it; returns the row as it now stands.
    pub(in crate::modules::training_trigger) async fn relocate_generation(&self, key: &BucketKey, name: &str, moved: &std::path::Path) -> Result<Option<LearnCheckpoint>, GenerationsRefused> {
        #[derive(Serialize)]
        struct Moved {
            path: String,
        }
        let Some(mut row) = self.checkpoint_of(key).await.map_err(GenerationsRefused::Store)?.filter(|row| row.name == name) else {
            return Ok(None); // a newer generation was committed: it is hers
        };
        row.path = moved.to_str().ok_or_else(|| GenerationsRefused::NotUtf8(moved.to_path_buf()))?.to_owned();
        self.learn_checkpoints.update_fields(entity_id(&row.base).map_err(GenerationsRefused::Store)?, &Moved { path: row.path.clone() }).await?;
        Ok(Some(row))
    }

    /// Apply `checkpoint`'s positions to its submissions (monotonic, so applying again is harmless).
    pub(in crate::modules::training_trigger) async fn project(&self, checkpoint: &LearnCheckpoint) -> Result<(), String> {
        for position in &checkpoint.positions {
            let Some(row) = self.submissions.find_by_id(position.submission).await.map_err(|e| e.to_string())? else {
                continue; // a retired or purged submission: nothing left to project onto
            };
            if row.learned < position.learned {
                self.record_learned(position.submission, position.learned).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation(name: &str) -> Generation {
        Generation { name: name.into(), path: format!("/train/{name}.checkpoint"), binding: "her:code:qwen".into(), steps: 8, provenance: serde_json::json!({}), persona_name: "Kimi".into(), signature: None }
    }

    // what this catches: a candidate interrupted after its generation (a failed provenance write, a
    // refused adoption, a stopped process) never taken again, or taken twice (Codex on 5f26871bc).
    // The generation is due on the durable row, across a reopen, until its candidate is recorded;
    // then the next is due only after a competence's worth more.
    #[tokio::test]
    async fn a_due_candidate_survives_a_reopen_until_it_is_recorded() {
        let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
        let key = BucketKey { persona_id: Uuid::new_v4(), trait_kind: "code".into(), base_model: "qwen".into() };
        let competence = crate::genome::competence::MIN_EXAMPLES as u32;
        let positions = [Position { submission: Uuid::new_v4(), learned: competence }];
        DurableStore::new(adapter.clone()).await.expect("test: store").commit_checkpoint(&key, generation("g1"), &positions).await.expect("test: committed");
        let reopened = DurableStore::new(adapter.clone()).await.expect("test: reopened"); // the process stopped before the candidate
        let rows = reopened.checkpoints(None, 8).await.expect("test: rows");
        assert_eq!(rows.len(), 1);
        assert!(super::super::super::in_place::snapshot_due(&rows[0]), "still due after the reopen");
        reopened.record_candidate(&rows[0], Uuid::new_v4()).await.expect("test: recorded");
        let rows = reopened.checkpoints(None, 8).await.expect("test: rows");
        assert!(!super::super::super::in_place::snapshot_due(&rows[0]), "taken: not due again until more is learned");
        let more = [Position { submission: Uuid::new_v4(), learned: competence }];
        reopened.commit_checkpoint(&key, generation("g2"), &more).await.expect("test: committed");
        let rows = reopened.checkpoints(None, 8).await.expect("test: rows");
        assert_eq!((rows[0].candidate_at, rows[0].learned()), (competence, 2 * competence), "the candidate's place carries to the next generation");
        assert!(super::super::super::in_place::snapshot_due(&rows[0]));
    }

    // what this catches: a candidate's receipt, written after its adoption awaited, putting a stale
    // generation back over a newer one committed meanwhile (Codex on bdebe70f5). Only the candidate's
    // fields change; the newer generation's name and positions stay.
    #[tokio::test]
    async fn a_late_candidate_receipt_keeps_the_newer_generation() {
        let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
        let store = DurableStore::new(adapter).await.expect("test: store");
        let key = BucketKey { persona_id: Uuid::new_v4(), trait_kind: "code".into(), base_model: "qwen".into() };
        let competence = crate::genome::competence::MIN_EXAMPLES as u32;
        store.commit_checkpoint(&key, generation("g1"), &[Position { submission: Uuid::new_v4(), learned: competence }]).await.expect("test: g1");
        let g1 = store.checkpoint_of(&key).await.expect("test: read").expect("test: g1 row"); // the sweep read g1
        store.commit_checkpoint(&key, generation("g2"), &[Position { submission: Uuid::new_v4(), learned: 2 }]).await.expect("test: g2"); // learning committed g2 meanwhile
        let trial = Uuid::new_v4();
        store.record_candidate(&g1, trial).await.expect("test: g1's receipt");
        let now = store.checkpoint_of(&key).await.expect("test: read").expect("test: row");
        assert_eq!((now.name.as_str(), now.learned(), now.candidate_trial, now.candidate_at), ("g2", competence + 2, Some(trial), competence));
    }

    // what this catches: a lost generation's lessons never relearned (her journal still counted them learned, so the
    // seat started past them), her next generation merging the lost positions as if it held them, the loss reported at
    // every reseat because the row stayed, and a loss resetting a newer generation or a row another owner holds
    #[tokio::test]
    async fn a_lost_generation_returns_its_lessons_to_pending_once() {
        let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
        let store = DurableStore::new(adapter).await.expect("test: store");
        let key = BucketKey { persona_id: Uuid::new_v4(), trait_kind: "code".into(), base_model: "qwen".into() };
        let (whole, whole_row) = super::super::arrivals::tests::submission(1, 2);
        let (part, part_row) = super::super::arrivals::tests::submission(2, 3);
        let (retired, mut retired_row) = super::super::arrivals::tests::submission(3, 1);
        retired_row.retirement_id = Some(Uuid::new_v4());
        for (id, row) in [(whole, &whole_row), (part, &part_row), (retired, &retired_row)] {
            store.submissions.save(id, row).await.expect("test: saved");
        }
        let purged = Uuid::new_v4(); // counted by the generation, gone from the journal since
        let positions = [(whole, 2), (part, 1), (retired, 1), (purged, 2)].map(|(submission, learned)| Position { submission, learned });
        store.commit_checkpoint(&key, generation("g1"), &positions).await.expect("test: g1");
        assert!(!store.submissions.find_by_id(whole).await.expect("test: read").expect("test: row").is_pending, "projected: all learned");

        assert_eq!(store.forget_lost(&key, "g0").await.expect("test: not hers"), Forgotten::default(), "a name the row does not hold forgets nothing");
        let forgotten = store.forget_lost(&key, "g1").await.expect("test: forgotten");
        assert_eq!(forgotten, Forgotten { row: true, returned: 2, purged: 1, owned_elsewhere: 1 });
        for id in [whole, part] {
            let row = store.submissions.find_by_id(id).await.expect("test: read").expect("test: row");
            assert_eq!((row.learned, row.is_pending), (0, true), "her lost lessons are pending again");
        }
        assert_eq!(store.submissions.find_by_id(retired).await.expect("test: read").expect("test: row").learned, 1, "a retired row keeps its state");
        assert!(store.checkpoint_of(&key).await.expect("test: read").is_none(), "the pointer is cleared");
        assert_eq!(store.forget_lost(&key, "g1").await.expect("test: again"), Forgotten::default(), "a second loss report is nothing");

        store.commit_checkpoint(&key, generation("g2"), &[Position { submission: part, learned: 1 }]).await.expect("test: g2");
        let g2 = store.checkpoint_of(&key).await.expect("test: read").expect("test: g2 row");
        assert_eq!(g2.positions, vec![Position { submission: part, learned: 1 }], "her next generation claims only what it holds");
        assert_eq!(store.forget_lost(&key, "g1").await.expect("test: stale"), Forgotten::default(), "a stale loss never resets a newer generation");
        assert!(store.checkpoint_of(&key).await.expect("test: read").is_some());
    }

    // what this catches: her generation's row pointing into the cache root after the class moved (every seat then read
    // it lost and forgot her learning though its files stood in the new root), and a stale relocation moving a newer row
    #[tokio::test]
    async fn a_moved_generation_is_relocated_only_while_it_is_hers() {
        let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
        let store = DurableStore::new(adapter).await.expect("test: store");
        let key = BucketKey { persona_id: Uuid::new_v4(), trait_kind: "code".into(), base_model: "qwen".into() };
        store.commit_checkpoint(&key, generation("g1"), &[]).await.expect("test: g1");
        let moved = std::path::Path::new("/home/engine-train/g1.checkpoint");
        let row = store.relocate_generation(&key, "g1", moved).await.expect("test: relocated").expect("test: hers");
        assert_eq!(row.path, "/home/engine-train/g1.checkpoint");
        assert_eq!(store.checkpoint_of(&key).await.expect("test: read").expect("test: row").path, row.path, "durable");
        store.commit_checkpoint(&key, generation("g2"), &[]).await.expect("test: g2");
        assert!(store.relocate_generation(&key, "g1", moved).await.expect("test: stale").is_none());
        assert_eq!(store.checkpoint_of(&key).await.expect("test: read").expect("test: row").path, "/train/g2.checkpoint", "a newer row is left");
    }
}
