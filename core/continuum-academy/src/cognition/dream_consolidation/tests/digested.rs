#![cfg(test)]

// What a dream has read, it does not read again: not after a restart, and not for its own afterthought.

use super::*;
use crate::cognition::digested_episodes::DigestedRecord;
use crate::cognition::home::PersonaHome;
use crate::cognition::recall_metadata::RecallMetadataRegistry;
use crate::orm::OrmStoreError;

fn pair() -> Vec<Engram> {
    vec![episodic(Uuid::new_v4(), "the first raw episode", &["k"]), episodic(Uuid::new_v4(), "the second raw episode", &["k"])]
}

/// Her mind as a start opens it from her own store in `home`, once it holds `engrams`: they are saved by tasks of their own.
async fn started(home: &std::path::Path, engrams: usize) -> Result<Arc<AdmissionState>, OrmStoreError> {
    let home = PersonaHome::for_persona(home, "dreamer");
    loop {
        let mind = AdmissionState::for_persona(&home, Arc::new(RecallMetadataRegistry::new())).await?;
        if mind.engram_count() >= engrams {
            return Ok(Arc::new(mind));
        }
        tokio::task::yield_now().await;
    }
}

/// One finished pass over `cluster`; every request it made.
async fn dreamt(persona: Uuid, mind: &Arc<AdmissionState>, cluster: &[Engram], adapter: HeuristicInferenceAdapter) -> Vec<TextGenerationRequest> {
    dreamt_by((super::super::reader::Reader::OneOff, adapter), persona, mind, cluster).await
}

/// [`dreamt`], each generation `reader`'s own turn.
pub(super) async fn dreamt_by((reader, adapter): (super::super::reader::Reader, HeuristicInferenceAdapter), persona: Uuid, mind: &Arc<AdmissionState>, cluster: &[Engram]) -> Vec<TextGenerationRequest> {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reflector = PersonaReflector {
        admission: Arc::clone(mind),
        adapter: Arc::new(adapter.with_request_recorder(Arc::clone(&asked))),
        model: None,
        window: std::num::NonZeroU32::MIN.saturating_add(8_191),
    };
    let distiller = SemanticDistiller::new(Arc::clone(&reflector.adapter), OBSERVATION_CHARS).read_by(reader);
    let dream = Dream { reflector, distiller, persona_id: persona, node: crate::identity::PeerId::from_u128(1), digested: Arc::default(), reviewed: Arc::default() };
    let end = dream_pass(dream, vec![cluster.to_vec()], None).await;
    assert!(matches!(end, PassEnd::Finished), "{end:?}");
    let mut asked = asked.lock().unwrap_or_else(std::sync::PoisonError::into_inner); // unwrap_or_else: a poisoned recorder still holds what was asked
    std::mem::take(&mut *asked)
}

// what this catches: every restart dreaming a mind's whole history again (the IntelMac, 2026-12-26 to 12-27, card
// 1920596a: one cluster of 213 to 218 observations put to the engine nine times).
#[tokio::test]
async fn what_a_dream_digested_is_still_digested_after_a_restart() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let (persona, cluster) = (measured(Uuid::new_v4()), pair());
    let mind = started(home.path(), 0).await?;
    for episode in cluster.iter().cloned() {
        mind.admit_reflection(episode)?;
    }
    dreamt(persona, &mind, &cluster, HeuristicInferenceAdapter::new()).await;
    let restarted = started(home.path(), mind.engram_count()).await?;
    assert!(fresh_episodics(&Digested::default(), persona, &restarted, &cluster).await.is_empty(), "digested before the restart");
    assert_eq!(fresh_episodics(&Digested::default(), Uuid::new_v4(), &restarted, &cluster).await.len(), 2, "another mind's record is her own");
    Ok(())
}

// what this catches (Fable on #6664): a lesson lost for good, its episodes recorded as digested while the fact they went
// into was never saved. They are fresh after the restart that does not find it; once found, the fact may fade. An episode
// she let go of is forgotten here too (Codex on #6664).
#[tokio::test]
async fn episodes_whose_fact_did_not_survive_are_fresh_again() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let (persona, cluster, gone) = (Uuid::new_v4(), pair(), pair());
    let fact = Uuid::new_v4();
    let mind = started(home.path(), 0).await?;
    cluster.iter().cloned().for_each(|episode| mind.push_for_test(episode));
    let known = || async { Digested::default().of(persona, &mind).await.map(|episodes| episodes.len()) };
    let told = Digested::default();
    told.mark(persona, &[cluster.as_slice(), gone.as_slice()].concat(), fact, &mind).await?;
    assert_eq!(told.of(persona, &mind).await?, cluster.iter().map(|e| e.id).collect::<HashSet<_>>());
    assert_eq!(known().await?, 0, "a restart does not find the fact: dreamed again");
    mind.push_for_test(episodic(fact, "the fact", &["k"]));
    let found = Digested::default();
    assert_eq!(found.of(persona, &mind).await?.len(), 2, "the fact is there");
    found.mark(persona, &[], fact, &mind).await?;
    let faded = started(home.path(), 0).await?;
    assert_eq!(Digested::default().of(persona, &faded).await?.len(), 2, "found once, it may fade");
    Ok(())
}

// what this catches (Codex on #6664): episodes hidden for the whole process, or recorded by a later mark, after the write
// of her row was refused.
#[tokio::test]
async fn a_refused_write_leaves_its_episodes_fresh() -> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let (persona, refused, later, fact) = (Uuid::new_v4(), pair(), pair(), Uuid::new_v4());
    let mind = started(home.path(), 0).await?;
    refused.iter().chain(&later).cloned().for_each(|episode| mind.push_for_test(episode));
    let store = mind.digested().ok_or("test: a mind with a home has a store")?;
    // one row per mind is the table's own rule: hers under another id refuses every insert
    let blocking = Uuid::new_v4();
    let base = crate::orm::BaseEntity { id: blocking.to_string(), ..crate::orm::BaseEntity::for_new_record() };
    store.save(blocking, &DigestedRecord { base, persona_id: persona, episodes: HashMap::new() }).await?;
    let digested = Digested::default();
    assert!(digested.mark(persona, &refused, fact, &mind).await.is_err(), "the write is refused");
    assert_eq!(fresh_episodics(&digested, persona, &mind, &refused).await.len(), 2, "so they are still fresh");
    store.delete(blocking).await?;
    digested.mark(persona, &later, fact, &mind).await?;
    assert_eq!(digested.of(persona, &mind).await?, later.iter().map(|e| e.id).collect::<HashSet<_>>(), "a later mark records its own only");
    Ok(())
}

// what this catches: the historian handed every episode the dream had just read (the M5, 2026-12-27: 955 observations,
// then 966 more minutes later in one uptime). It reads the facts distilled from them.
#[tokio::test]
async fn the_historian_reads_the_facts_and_never_the_episodes_again() {
    let cluster = pair();
    // a scripted lesson: unscripted, the fixture answers with the prompt it read, episodes and all
    let adapter = HeuristicInferenceAdapter::new().with_responses(vec![super::overflow::a_lesson().await]);
    let requests = dreamt(measured(Uuid::new_v4()), &seeded_admission(&cluster), &cluster, adapter).await;
    let reading = |purpose: &str| -> Vec<bool> {
        requests.iter().filter(|r| r.purpose.as_deref() == Some(purpose)).map(|r| format!("{:?}", r.messages).contains("raw episode")).collect()
    };
    assert_eq!(reading(LENS_CONSOLIDATOR.purpose), [true], "the dream reads her episodes once");
    assert_eq!(reading(LENS_HISTORIAN.purpose), [false], "the historian reads what it distilled");
}
