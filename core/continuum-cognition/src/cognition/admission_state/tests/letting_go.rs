#![cfg(test)]
use super::*;
use crate::cognition::home::PersonaHome;
use crate::cognition::admission_persistence::AdmissionPersistenceSink;
use crate::cognition::recall_metadata::{RecallMetadata, RecallMetadataRegistry};
use crate::cognition::redaction::{RedactionPolicy, SecretDetector};
use crate::orm::OrmStoreError;

type Checked = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";

async fn started(home: &PersonaHome) -> Result<AdmissionState, OrmStoreError> {
    AdmissionState::for_persona(home, Arc::new(RecallMetadataRegistry::new())).await
}

fn secrets() -> RedactionPolicy {
    RedactionPolicy::new(vec![Box::new(SecretDetector::new())])
}

/// Two memories, the first of an episode; the admissions are still on their way to disk.
fn admitted(mind: &AdmissionState, episode: Uuid) -> Checked {
    let mut first = semantic_reflection(&format!("the key was {SECRET} and it worked"), Uuid::new_v4());
    first.context_id = Some(episode);
    mind.admit_reflection(first)?;
    mind.admit_reflection(semantic_reflection("a memory of another day, kept", Uuid::new_v4()))?;
    Ok(())
}

// what this catches (card 1a581e4f): the scrub was an insert of a row that exists, so the secret was back at the next
// start; and a scrub that overtakes the admission it scrubs.
#[tokio::test]
async fn a_scrubbed_secret_stays_scrubbed_after_a_restart() -> Checked {
    let dir = tempfile::tempdir()?;
    let home = PersonaHome::for_persona(dir.path(), "Paige");
    let mind = started(&home).await?;
    admitted(&mind, Uuid::new_v4())?;
    assert_eq!(mind.redact(&secrets()).await?.total(), 1);
    drop(mind);
    let mind = started(&home).await?;
    let memories = mind.recall_recent(9);
    assert_eq!(memories.len(), 2, "both memories are kept");
    assert!(memories.iter().all(|m| !m.content.contains(SECRET)), "and neither holds the secret");
    Ok(())
}

// what this catches (card 1a581e4f): forgetting was in memory only.
#[tokio::test]
async fn a_forgotten_episode_stays_forgotten_after_a_restart() -> Checked {
    let dir = tempfile::tempdir()?;
    let home = PersonaHome::for_persona(dir.path(), "Paige");
    let (mind, episode) = (started(&home).await?, Uuid::new_v4());
    admitted(&mind, episode)?;
    assert_eq!(mind.forget_context(episode).await?, 1);
    drop(mind);
    let mind = started(&home).await?;
    assert_eq!(mind.recall_recent(9).iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), ["a memory of another day, kept"]);
    Ok(())
}

/// A disk that refuses what is let go of.
struct Refusing;

#[async_trait::async_trait]
impl AdmissionPersistenceSink for Refusing {
    fn name(&self) -> &'static str {
        "refusing"
    }
    fn observe_admission(&self, _: &Engram, _: RecallMetadata) {}
    fn observe_metadata_update(&self, _: Uuid, _: RecallMetadata) {}
    async fn rewrite(&self, _: &[Engram]) -> Result<(), OrmStoreError> {
        Err(full())
    }
    async fn remove(&self, _: &[Uuid]) -> Result<(), OrmStoreError> {
        Err(full())
    }
}

fn full() -> OrmStoreError {
    OrmStoreError::AdapterFailed { operation: "batch", collection: "engrams".to_string(), detail: "the disk is full".to_string() }
}

// what this catches: memory changed before the write was refused, so the caller was told it was done and asking again
// found nothing left to write.
#[tokio::test]
async fn a_refused_write_changes_nothing_and_can_be_asked_again() -> Checked {
    let dir = tempfile::tempdir()?;
    let home = PersonaHome::for_persona(dir.path(), "Paige");
    let (mind, episode) = (started(&home).await?, Uuid::new_v4());
    admitted(&mind, episode)?;
    let disk = mind.swap_persistence(Arc::new(Refusing));
    assert!(mind.redact(&secrets()).await.is_err());
    assert!(mind.forget_context(episode).await.is_err());
    assert_eq!(mind.engram_count(), 2, "a refusal lets nothing go");
    mind.swap_persistence(disk);
    assert_eq!(mind.redact(&secrets()).await?.total(), 1, "so the secret is still there to scrub");
    assert_eq!(mind.forget_context(episode).await?, 1);
    Ok(())
}
