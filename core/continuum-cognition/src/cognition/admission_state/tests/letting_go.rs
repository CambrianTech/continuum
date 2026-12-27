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

/// Her disk, its first scrub held until released, and the order what is let go of reached it.
struct Held {
    disk: Arc<dyn AdmissionPersistenceSink>,
    reached: Mutex<Vec<&'static str>>,
    scrubbing: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl AdmissionPersistenceSink for Held {
    fn name(&self) -> &'static str {
        "held"
    }
    fn observe_admission(&self, engram: &Engram, metadata: RecallMetadata) {
        self.disk.observe_admission(engram, metadata);
    }
    fn observe_metadata_update(&self, engram: Uuid, metadata: RecallMetadata) {
        self.disk.observe_metadata_update(engram, metadata);
    }
    async fn rewrite(&self, engrams: &[Engram]) -> Result<(), OrmStoreError> {
        self.reached.lock().push("scrub");
        self.scrubbing.notify_one();
        self.release.notified().await;
        self.disk.rewrite(engrams).await
    }
    async fn remove(&self, engram_ids: &[Uuid]) -> Result<(), OrmStoreError> {
        self.reached.lock().push("forget");
        self.disk.remove(engram_ids).await
    }
}

// what this catches (Codex and Fable on #6669): a scrub that read an episode before it was forgotten wrote it back after.
#[tokio::test]
async fn a_scrub_under_way_does_not_bring_back_what_is_forgotten_beside_it() -> Checked {
    let dir = tempfile::tempdir()?;
    let home = PersonaHome::for_persona(dir.path(), "Paige");
    let (mind, episode) = (started(&home).await?, Uuid::new_v4());
    admitted(&mind, episode)?;
    let disk = mind.persistence.read().clone();
    let held = Arc::new(Held { disk, reached: Mutex::default(), scrubbing: Default::default(), release: Default::default() });
    let sink: Arc<dyn AdmissionPersistenceSink> = Arc::<Held>::clone(&held);
    mind.swap_persistence(sink);
    let policy = secrets();
    let forget = async {
        held.scrubbing.notified().await;
        let forgetting = mind.forget_context(episode);
        tokio::pin!(forgetting);
        assert!(futures::poll!(&mut forgetting).is_pending(), "it waits its turn");
        assert_eq!(*held.reached.lock(), ["scrub"], "and has not reached her disk");
        held.release.notify_one();
        forgetting.await
    };
    let (scrubbed, forgotten) = tokio::join!(mind.redact(&policy), forget);
    assert_eq!((scrubbed?.total(), forgotten?), (1, 1));
    drop(mind);
    let mind = started(&home).await?;
    assert_eq!(mind.recall_recent(9).iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), ["a memory of another day, kept"]);
    Ok(())
}

/// What her memory held at the moment each admission's write was counted.
#[derive(Default)]
struct Watching {
    mind: std::sync::OnceLock<std::sync::Weak<AdmissionState>>,
    held: Mutex<Vec<usize>>,
}

#[async_trait::async_trait]
impl AdmissionPersistenceSink for Watching {
    fn name(&self) -> &'static str {
        "watching"
    }
    fn observe_admission(&self, _: &Engram, _: RecallMetadata) {
        let mind = self.mind.get().and_then(std::sync::Weak::upgrade);
        self.held.lock().extend(mind.map(|mind| mind.engram_count()));
    }
    fn observe_metadata_update(&self, _: Uuid, _: RecallMetadata) {}
    async fn rewrite(&self, _: &[Engram]) -> Result<(), OrmStoreError> {
        Ok(())
    }
    async fn remove(&self, _: &[Uuid]) -> Result<(), OrmStoreError> {
        Ok(())
    }
}

// what this catches (Codex on #6669): a message's memory was visible before its write was counted, so a forget between
// the two waited for nothing and the write landed after the delete.
#[test]
fn a_memory_is_seen_only_once_its_write_is_counted() -> Checked {
    let watching = Arc::new(Watching::default());
    let sink: Arc<dyn AdmissionPersistenceSink> = Arc::<Watching>::clone(&watching);
    let mind = Arc::new(AdmissionState::new_with_persistence(Arc::default(), sink));
    watching.mind.set(Arc::downgrade(&mind)).map_err(|_| "test: set once")?;
    mind.admit(&synthetic_human_message("a message worth keeping, said once"), None)?;
    mind.admit_reflection(semantic_reflection("and a thought about it", Uuid::new_v4()))?;
    assert_eq!(*watching.held.lock(), [0, 1], "neither was in memory yet when its write was counted");
    Ok(())
}
