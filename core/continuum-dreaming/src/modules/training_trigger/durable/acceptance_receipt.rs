use super::*;



#[derive(Debug, Clone, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "training_trigger_submissions")]
// Both hold every column a count reads (the store's own columns included), so a count is answered from the index alone:
// `batch` is megabytes and stands before the counters in the row, and reaching them there reads all of it (card 1d43006d,
// the 5090: 2.0-3.7 s for one row between two lessons).
#[entity(index(name = "idx_training_submission_bucket_counts", fields = ["personaId", "traitKind", "baseModel", "isPending", "sequence", "learned", "exampleCount", "id", "createdAt", "updatedAt", "version"]))]
#[entity(index(name = "idx_training_submission_pending_counts", fields = ["isPending", "sequence", "personaId", "traitKind", "baseModel", "learned", "exampleCount", "id", "createdAt", "updatedAt", "version"]))]
pub(in crate::modules::training_trigger) struct Submission {
    #[serde(flatten)]
    pub(super) base: BaseEntity,
    /// Destination-local accepted order, restored from the indexed maximum.
    #[entity(indexed)]
    pub(super) sequence: u64,
    pub(super) persona_id: Uuid,
    pub(super) trait_kind: String,
    pub(super) base_model: String,
    #[entity(json)]
    pub(super) batch: PendingBatch,
    pub(super) is_pending: bool,
    pub(super) dispatch_id: Option<Uuid>,
    /// Withdrawn before any dispatch by `genome/training-trigger/retire`: the
    /// [`Retirement`] receipt that names why. Such a row is never pending again:
    /// the producer's retry of the same submission id replays as accepted and
    /// appends nothing (see [`TrainingTriggerState::accept`]). Absent on every
    /// row written before the verb existed.
    #[serde(default)]
    pub(super) retirement_id: Option<Uuid>,
    /// How many of `batch.examples`, in order, were learned in place: each counted only when the
    /// engine committed its update with certain effects (card 4114a2c6). The row leaves pending when
    /// every example is. Absent on rows written before in-place learning: none learned.
    #[serde(default)]
    pub(super) learned: u32,
    /// How many examples `batch` holds, written with the row, so a reader counts a bucket's pending
    /// examples from this column and never decodes a batch to count (card d1e5675c: on the 5090,
    /// decoding Kimi's 784 rows took 34.7 s and freeing them 340.4 s, under her bucket's gate).
    /// Absent only on a row written before the column: the first count of it reads its batch once
    /// and writes the count back ([`DurableStore::pending_counts`]).
    #[serde(default)]
    pub(super) example_count: Option<u64>,
    /// The row her outstanding examples were carried to, on another base
    /// (`genome/training-trigger/transfer`). A carried row keeps what it learned here, leaves pending
    /// and is never pending again: only a pending row is carried, and a pending row names no dispatch, so
    /// reclaim never returns it. Absent on every row not carried.
    #[serde(default)]
    pub(super) carried_to: Option<Uuid>,
    /// The submission this row's examples were carried from: they are its examples from
    /// `carried_offset` on, its batch otherwise the same, so whatever this row learns names its
    /// origin. Absent on every row submitted directly.
    #[serde(default)]
    pub(super) carried_from: Option<Uuid>,
    /// The first of the origin's examples this row carries (its learned position when carried).
    #[serde(default)]
    pub(super) carried_offset: u32,
}

/// The journaled withdrawal of bucket-pending submissions: what was pulled back
/// before it could train, and why. One row per `retire` call; the rows it covers
/// point back at it through `Submission::retirement_id`. Written BEFORE the rows
/// flip, so a crash between the two leaves a receipt that names rows a rerun
/// finishes (a rerun of the same selection reports them `already_retired`).
#[derive(Debug, Clone, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "training_trigger_retirements")]
#[entity(index(name = "idx_training_retirement_card", fields = ["cardId"]))]
pub(in crate::modules::training_trigger) struct Retirement {
    #[serde(flatten)]
    pub(super) base: BaseEntity,
    /// The card whose settled turns were withdrawn, when the selection was by card.
    #[entity(indexed)]
    pub(super) card_id: Option<Uuid>,
    /// The bucket the rows left.
    pub(super) persona_id: Uuid,
    pub(super) trait_kind: String,
    pub(super) base_model: String,
    /// Every submission this receipt withdrew, in the order they were flipped.
    pub(super) submission_ids: Vec<Uuid>,
    /// Examples those submissions carried: what the next job will NOT train on.
    pub(super) examples: u32,
    pub(super) reason: String,
    /// The caller's peer id, when the command carried one.
    pub(super) retired_by: Option<Uuid>,
    pub(super) retired_at_ms: u64,
}


#[derive(Debug, Clone, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "training_trigger_dispatches")]
#[entity(index(name = "idx_training_dispatch_bucket", fields = ["personaId", "traitKind", "baseModel", "isActive"]))]
#[entity(index(name = "idx_training_dispatch_active", fields = ["isActive", "id"]))]
pub(in crate::modules::training_trigger) struct DispatchIntent {
    #[serde(flatten)]
    pub(super) base: BaseEntity,
    pub(super) persona_id: Uuid,
    pub(super) trait_kind: String,
    pub(super) base_model: String,
    pub(super) submission_ids: Vec<Uuid>,
    /// The batch path's dispatch phase, kept opaque: only the migration reads these rows now.
    #[entity(json)]
    pub(super) phase: serde_json::Value,
    pub(super) is_active: bool,
    /// The attempt this intent is in (card 55d4b9e3): minted durably when it enters
    /// `Dispatching`, BEFORE job-create runs, so recovery can ask the selection owner about
    /// exactly this attempt instead of inferring from a board that only learns of a job after
    /// `create_job` returns. `None` = written before attempts existed: its outcome is unknown,
    /// and a stranded one is surfaced as unknown, never auto-retried.
    pub(super) attempt: Option<Uuid>,
}


pub(in crate::modules::training_trigger) struct DurableStore {
    pub(super) submissions: OrmStore<Submission>,
    pub(super) dispatches: OrmStore<DispatchIntent>,
    pub(super) retirements: OrmStore<Retirement>,
    pub(super) policy_corrections: OrmStore<policy::PolicyCorrection>,
    pub(super) learn_checkpoints: OrmStore<super::learn_checkpoint::LearnCheckpoint>,
    pub(super) set_aside: OrmStore<super::set_aside::SetAside>,
    pub(super) adapter: Arc<dyn StorageAdapter>,
}

/// The store of one kind of row over `adapter`, its collection made ready.
async fn opened<T: OrmEntity + Serialize + serde::de::DeserializeOwned>(adapter: &Arc<dyn StorageAdapter>) -> Result<OrmStore<T>, String> {
    OrmStore::new(adapter.clone()).await.map_err(|e| e.to_string())
}

impl DurableStore {
    pub(in crate::modules::training_trigger) async fn new(adapter: Arc<dyn StorageAdapter>) -> Result<Self, String> {
        Ok(Self {
            submissions: opened(&adapter).await?,
            dispatches: opened(&adapter).await?,
            retirements: opened(&adapter).await?,
            policy_corrections: opened(&adapter).await?,
            learn_checkpoints: opened(&adapter).await?,
            set_aside: opened(&adapter).await?,
            adapter,
        })
    }

    pub(super) async fn next_sequence(&self) -> Result<u64, String> {
        let result = self
            .adapter
            .query(
                QueryBuilder::new(Submission::COLLECTION)
                    .sort_desc("sequence")
                    .limit(1)
                    .select(vec!["sequence".into()])
                    .build(),
            )
            .await;
        if !result.success {
            return Err(result
                .error
                .unwrap_or_else(|| "training sequence query refused".into())); // The query explicitly failed; missing diagnostics still return an error.
        }
        let rows = result.data.ok_or("training sequence query omitted rows")?;
        let last = rows
            .first()
            .map(|row| {
                row.data
                    .get("sequence")
                    .and_then(|s| s.as_u64())
                    .ok_or("training submission has invalid sequence")
            })
            .transpose()?
            .unwrap_or(0); // A successful empty table starts at sequence one; malformed stored sequences already return Err above.
        last.checked_add(1)
            .ok_or_else(|| "training submission sequence exhausted".into())
    }

    pub(super) async fn pending_page(
        &self,
        key: &BucketKey,
        after: u64,
        limit: usize,
    ) -> Result<Vec<Submission>, String> {
        let result = self
            .adapter
            .query(
                key.query(Submission::COLLECTION)
                    .filter_eq("isPending", true)
                    .filter("sequence", QueryOperator::Gt(after.into()))
                    .sort_asc("sequence")
                    .limit(limit)
                    .build(),
            )
            .await;
        if !result.success {
            return Err(result
                .error
                .unwrap_or_else(|| "training pending query refused".into())); // The query explicitly failed; this supplies its missing diagnostic, never rows.
        }
        result
            .data
            .ok_or("training pending query omitted rows")?
            .into_iter()
            .map(|row| row.decode().map_err(|error| error.to_string())) // Decode persisted ORM rows into the typed submission owner; no transcript re-encoding.
            .collect()
    }

    /// Every pending submission, in any bucket, whose examples carry this card: the
    /// producer stamps `metadata.cardId` on each example it settles from a card. Pages
    /// the pending index (bounded by what is waiting to train, never by history).
    pub(super) async fn pending_rows_on_card(&self, card: Uuid) -> Result<Vec<Submission>, String> {
        const PAGE: usize = 256;
        let card = card.to_string();
        let mut after = 0u64;
        let mut found = Vec::new();
        loop {
            let result = self
                .adapter
                .query(
                    QueryBuilder::new(Submission::COLLECTION)
                        .filter_eq("isPending", true)
                        .filter("sequence", QueryOperator::Gt(after.into()))
                        .sort_asc("sequence")
                        .limit(PAGE)
                        .build(),
                )
                .await;
            if !result.success {
                return Err(result
                    .error
                    .unwrap_or_else(|| "training pending query refused".into())); // The query explicitly failed; this supplies its missing diagnostic, never rows.
            }
            let rows = result.data.ok_or("training pending query omitted rows")?;
            let page = rows.len();
            for row in rows {
                let row: Submission = row.decode().map_err(|error| error.to_string())?; // Decode persisted ORM rows into the typed submission owner; no transcript re-encoding.
                after = after.max(row.sequence);
                let on_card = row.batch.examples.iter().any(|example| {
                    example
                        .metadata
                        .as_ref()
                        .and_then(|m| m.get("cardId"))
                        .and_then(|c| c.as_str())
                        .is_some_and(|c| c == card)
                });
                if on_card {
                    found.push(row);
                }
            }
            if page < PAGE {
                return Ok(found);
            }
        }
    }


}

impl Submission {
    pub(super) fn key(&self) -> BucketKey {
        BucketKey {
            persona_id: self.persona_id,
            trait_kind: self.trait_kind.clone(),
            base_model: self.base_model.clone(),
        }
    }
}


impl BucketKey {
    pub(super) fn query(&self, collection: &str) -> QueryBuilder {
        QueryBuilder::new(collection)
            .filter_eq("personaId", self.persona_id.to_string())
            .filter_eq("traitKind", self.trait_kind.clone())
            .filter_eq("baseModel", self.base_model.clone())
    }
}


pub(super) fn entity_id(base: &BaseEntity) -> Result<Uuid, String> {
    Uuid::parse_str(&base.id).map_err(|e| format!("invalid training entity identity: {e}"))
}

impl PendingBatch {
    /// THE fields a bucket pins at first arrival and every later batch must agree on.
    pub(crate) fn policy(&self) -> super::super::BucketPolicy {
        super::super::BucketPolicy {
            source: self.source.clone(),
            lora: self.lora.clone(),
            schedule: self.schedule.clone(),
            validation_split: self.validation_split,
            local_artifact_dir: self.local_artifact_dir.clone(),
            preferred_provider: self.preferred_provider.clone(),
            eval_set: self.eval_set.clone(),
        }
    }

    pub(crate) fn same_policy(&self, other: &Self) -> bool {
        self.policy() == other.policy()
    }

    pub(super) fn same_submission(&self, other: &Self) -> bool {
        self.same_policy(other)
            && self.persona_name == other.persona_name
            && self.examples.len() == other.examples.len()
            && self.examples.iter().zip(&other.examples).all(|(a, b)| {
                a.prompt == b.prompt && a.completion == b.completion && a.metadata == b.metadata
            })
    }
}



/// Her measured verdict surprise when it is BELOW the floor: the room confirms her
/// expectations, memories suffice, and the bucket holds (`Took::Unsurprised`). `None`
/// when she is surprised enough, or not yet judged at all (unknown never halts
/// training), or no mind of hers is resident on this core. One in-memory read of her
/// strip; the same number job-create decides on, read here so a fill that would only
/// come back unsurprised is never dispatched.
pub(super) fn unsurprised(persona: Uuid) -> Option<f32> {
    let now_ms = continuum_base::time::EpochMs::now().millis(); // pre-epoch clock: every tally reads outside its window = not measured
    crate::persona::senses::of(persona).and_then(|senses| senses.awareness(now_ms))
        .and_then(|a| a.verdict_surprise())
        .map(|v| v.s)
        .filter(|s| *s < crate::genome::competence::SURPRISE_FLOOR)
}
