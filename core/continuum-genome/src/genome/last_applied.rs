//! The genes a stream of hers last ran under by her own measured choice, kept across restarts.
//!
//! The composer keeps her scales against what her blocks hold (`applied_basis`). A restart that does not resume her
//! blocks, or an activity whose blocks were let go, leaves nothing held, and a turn whose perception does not embed
//! then has nothing to keep and runs the base alone. This is the record such a turn reads instead.
//!
//! One writer ([`Recorder`], a part on the node's bus) and one rule ([`judged`]): an application is recorded only
//! when the engine says the request that made it, that request said it carried a set the composer routed by a
//! MEASURED perception (`carried`), the two name the same genes at the same scales, and the engine read every gene's
//! artifact. A measured choice of no genes, applied, is her retiring them and is recorded as empty. A set kept from
//! her blocks, an exam's set, a set standing in for a missing perception, a mind resumed from disk and a mind said
//! cold record nothing and erase nothing.
//!
//! The reader ([`LastApplied::of`]) trusts no part of the record without checking it against her genome now: every
//! gene still hers on this base and allowed to run, and the file it names still the bytes that were applied. One
//! gene failing fails the set: she never runs part of what she chose.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::ai::types::ActiveAdapterRequest;
use crate::ai::RequestId;
use crate::genome::carried::{Carried, Why};
use crate::genome::composer::{Perception, Phenotype};
use crate::inference::applied_basis::{AppliedBasis, HeldBasis};
use crate::inference::backends::persona_scheduler::Artifact;
use crate::orm::{BaseEntity, Entity, OrmStore, OrmStoreError};

mod recorder;
pub use recorder::{start_node, Outcome, OUTCOME};

pub(crate) use recorder::NODE_STORE as NODE;

/// One gene as it was applied: where it was loaded from, what it was, how strongly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedGeneRecord {
    pub path: PathBuf,
    pub artifact: Artifact,
    pub scale: f32,
}

/// The row: one per stream and base model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Entity)]
#[serde(rename_all = "camelCase")]
#[entity(collection = "genome_last_applied")]
pub struct LastAppliedRecord {
    #[serde(flatten)]
    pub base: BaseEntity,
    /// The stream whose blocks ran under these genes (`mind_room::Stream::id`).
    #[entity(indexed)]
    pub stream: Uuid,
    /// The base model they were applied on, as serving names it: a gene is an adapter of one base.
    #[entity(indexed)]
    pub base_model: String,
    /// The request whose turn applied them.
    pub request: RequestId,
    /// Counts this row's writes: a write that is not newer than the row is refused by the store.
    pub revision: u64,
    #[entity(json)]
    pub genes: Vec<AppliedGeneRecord>,
}

/// Which record: a stream of hers, on one base model.
#[derive(Debug, Clone, Copy)]
pub struct Row<'a> {
    pub stream: Uuid,
    pub base: &'a str,
}

/// The row of `stream` on `base`: one id for the pair, so another base's record is another row.
fn row_id(stream: Uuid, base: &str) -> Uuid {
    Uuid::new_v5(&stream, base.as_bytes())
}

/// What to keep of one application: the request that made it and the genes as they ran.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    pub request: RequestId,
    pub genes: Vec<AppliedGeneRecord>,
}

/// Why an application was not recorded.
#[derive(Debug, Clone, PartialEq)]
pub enum Unrecorded {
    /// She holds no blocks here: nothing was applied.
    Cold,
    /// She resumed her blocks from disk: no request of this process applied them.
    Resumed,
    /// No request on her stream said what it carried.
    Unsaid,
    /// The newest request said on her stream is not the one the engine applied.
    AnotherRequest { applied: RequestId, carried: RequestId },
    /// The request carried a set nobody chose by measuring: kept, an exam's, or standing in for a missing perception.
    NotChosen(Why),
    /// The engine applied other genes or scales than the request said it carried.
    Differs,
    /// The engine did not read what each applied gene is.
    ArtifactsUnread,
    /// The request could not say what it carried: another writer held its stream's topic (`Carrying::refused`).
    Refused,
}

/// PURE: what to record of one saying, given what the newest request on its stream carried.
pub fn judged(held: &HeldBasis, carried: Option<&Carried>) -> Result<Kept, Unrecorded> {
    let HeldBasis::Held(AppliedBasis { genes, artifacts, request }) = held else {
        return Err(Unrecorded::Cold);
    };
    let applied = (*request).ok_or(Unrecorded::Resumed)?;
    let carried = carried.ok_or(Unrecorded::Unsaid)?;
    if carried.request != applied {
        return Err(Unrecorded::AnotherRequest { applied, carried: carried.request });
    }
    if carried.why != Why::Composed(Perception::Measured) {
        return Err(Unrecorded::NotChosen(carried.why));
    }
    // the engine compares a gene by its path and the f32 scale it applies, in any order, each as often as it is worn
    let mut asked: Vec<(&Path, u32)> = carried.genes.iter().map(|gene| (Path::new(&gene.path), (gene.scale as f32).to_bits())).collect();
    let mut ran: Vec<(&Path, u32)> = genes.iter().map(|gene| (gene.path.as_path(), gene.scale.to_bits())).collect();
    asked.sort_unstable();
    ran.sort_unstable();
    if asked != ran {
        return Err(Unrecorded::Differs);
    }
    // one artifact per gene, in the genes' order, or the engine did not read what they are
    let Some(artifacts) = artifacts.as_deref().filter(|artifacts| artifacts.len() == genes.len()) else {
        return Err(Unrecorded::ArtifactsUnread);
    };
    let genes = genes.iter().zip(artifacts).map(|(gene, artifact)| AppliedGeneRecord { path: gene.path.clone(), artifact: *artifact, scale: gene.scale }).collect();
    Ok(Kept { request: applied, genes })
}

/// Why a recorded gene may not run now.
#[derive(Debug, Clone, PartialEq)]
pub enum Unfit {
    /// It is no longer a gene of hers on this base, or it may not run (`Standing::may_run`).
    NotHers,
    /// The file it was loaded from could not be read.
    Unreadable(std::io::ErrorKind),
    /// The file now holds other bytes than were applied.
    Changed,
}

/// What a stream last ran under, as far as it can be trusted now.
#[derive(Debug, Clone, PartialEq)]
pub enum LastApplied {
    /// Nothing was recorded for this stream on this base.
    Unobserved,
    /// What she chose and ran, every gene checked: empty is her having retired them.
    Applied(Phenotype),
    /// A recorded gene may not run now, so none of the set does.
    Unverified { gene: PathBuf, why: Unfit },
}

/// The node's store, or `None` before the genome module opened it (`start_node`; a core without the data layer).
pub fn node() -> Option<&'static LastAppliedStore> {
    NODE.get()
}

/// The store of the record, and its reader.
#[derive(Clone)]
pub struct LastAppliedStore {
    store: Arc<OrmStore<LastAppliedRecord>>,
}

impl LastAppliedStore {
    pub fn new(store: Arc<OrmStore<LastAppliedRecord>>) -> Self {
        Self { store }
    }

    /// Keep `genes` as what `stream` last ran under on `base`. Returns the revision written, or `None` when the row
    /// already held one at least as new (a second writer: there is one, so this is said by the caller).
    pub async fn keep(&self, at: Row<'_>, kept: Kept) -> Result<Option<u64>, OrmStoreError> {
        let Kept { request, genes } = kept;
        let Row { stream, base } = at;
        let id = row_id(stream, base);
        let revision = match self.store.find_by_id(id).await? {
            Some(row) => row.revision.saturating_add(1),
            None => 1,
        };
        let row = LastAppliedRecord { base: BaseEntity::for_new_record_at(id), stream, base_model: base.to_owned(), request, revision, genes };
        Ok(self.store.save_monotonic(id, &row, "revision").await?.then_some(revision))
    }

    /// What was recorded for `at`, unchecked: [`Recorded::checked`] is what may be trusted.
    pub async fn of(&self, at: Row<'_>) -> Result<Option<Recorded>, OrmStoreError> {
        Ok(self.store.find_by_id(row_id(at.stream, at.base)).await?.map(|row| Recorded { genes: row.genes }))
    }
}

/// A stream's record as it was kept. Nothing in it is trusted until [`Self::checked`].
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    genes: Vec<AppliedGeneRecord>,
}

impl Recorded {
    /// The record checked against `pool` (her genes on this base that may run) and the files as they are now.
    /// READS EACH RECORDED GENE'S FILE WHOLE, once: its caller runs it off the async workers (a component's
    /// `Ctx::off`), and only when a turn has no perception and her blocks hold nothing, where the engine is about to
    /// load those files anyway; never on a turn that holds.
    pub fn checked(self, pool: &[ActiveAdapterRequest]) -> LastApplied {
        let mut genes = Vec::with_capacity(self.genes.len());
        for recorded in self.genes {
            let Some(hers) = pool.iter().find(|gene| Path::new(&gene.path) == recorded.path.as_path()) else {
                return LastApplied::Unverified { gene: recorded.path, why: Unfit::NotHers };
            };
            match Artifact::of_file(&recorded.path) {
                Ok(artifact) if artifact == recorded.artifact => {}
                Ok(_) => return LastApplied::Unverified { gene: recorded.path, why: Unfit::Changed },
                Err(error) => return LastApplied::Unverified { gene: recorded.path, why: Unfit::Unreadable(error.kind()) },
            }
            genes.push(ActiveAdapterRequest { name: hers.name.clone(), path: hers.path.clone(), domain: hers.domain.clone(), scale: f64::from(recorded.scale) });
        }
        LastApplied::Applied(Phenotype { genes })
    }
}

/// What a missing record reads as: nothing was recorded.
pub fn checked(recorded: Option<Recorded>, pool: &[ActiveAdapterRequest]) -> LastApplied {
    match recorded {
        Some(recorded) => recorded.checked(pool),
        None => LastApplied::Unobserved,
    }
}

#[cfg(test)]
#[path = "last_applied/tests.rs"]
mod tests;
