#![cfg(test)]

// What a dream has read, it does not read again: not after a restart, and not for its own afterthought.

use super::super::digested::DigestedEpisodes;
use super::*;

fn pair() -> Vec<Engram> {
    vec![episodic(Uuid::new_v4(), "the first raw episode", &["k"]), episodic(Uuid::new_v4(), "the second raw episode", &["k"])]
}

/// One finished pass over `cluster`, recording into `digested`; every request it made.
async fn dreamt(persona: Uuid, cluster: &[Engram], digested: &Arc<Digested>, adapter: HeuristicInferenceAdapter) -> Vec<TextGenerationRequest> {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reflector = PersonaReflector {
        admission: seeded_admission(cluster),
        adapter: Arc::new(adapter.with_request_recorder(Arc::clone(&asked))),
        model: None,
        window: std::num::NonZeroU32::MIN.saturating_add(8_191),
    };
    let distiller = SemanticDistiller::new(Arc::clone(&reflector.adapter), OBSERVATION_CHARS);
    let dream = Dream { reflector, distiller, persona_id: persona, digested: Arc::clone(digested), reviewed: Arc::default() };
    let end = dream_pass(dream, vec![cluster.to_vec()], None).await;
    assert!(matches!(end, PassEnd::Finished), "{end:?}");
    let mut asked = asked.lock().unwrap_or_else(std::sync::PoisonError::into_inner); // unwrap_or_else: a poisoned recorder still holds what was asked
    let requests = std::mem::take(&mut *asked);
    requests
}

// what this catches: every restart dreaming a mind's whole history again (the IntelMac, 2026-12-26 to 12-27, card
// 1920596a: one cluster of 213 to 218 observations put to the engine nine times), and the record growing with episodes
// she no longer holds.
#[tokio::test]
async fn what_a_dream_digested_is_still_digested_after_a_restart() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let open = || Arc::new(Digested::in_dir(Some(dir.path().to_path_buf())));
    let (persona, cluster) = (measured(Uuid::new_v4()), pair());
    dreamt(persona, &cluster, &open(), HeuristicInferenceAdapter::new()).await;
    let restarted = open();
    assert!(fresh_episodics(&restarted, persona, &cluster).is_empty(), "digested before the restart");
    assert_eq!(fresh_episodics(&restarted, Uuid::new_v4(), &cluster).len(), 2, "another mind's record is her own");
    let later = pair();
    dreamt(persona, &later, &restarted, HeuristicInferenceAdapter::new()).await; // she holds only the later pair now
    assert!(fresh_episodics(&open(), persona, &later).is_empty());
    assert_eq!(open().of(persona).len(), 2, "an episode she no longer holds is forgotten");
    Ok(())
}

// what this catches: the historian handed every episode the dream had just read (the M5, 2026-12-27: 955 observations,
// then 966 more minutes later in one uptime). It reads the facts distilled from them.
#[tokio::test]
async fn the_historian_reads_the_facts_and_never_the_episodes_again() {
    let cluster = pair();
    // a scripted lesson: unscripted, the fixture answers with the prompt it read, episodes and all
    let adapter = HeuristicInferenceAdapter::new().with_responses(vec![super::overflow::a_lesson().await]);
    let requests = dreamt(measured(Uuid::new_v4()), &cluster, &Arc::new(Digested::in_dir(None)), adapter).await;
    let reading = |purpose: &str| -> Vec<bool> {
        requests.iter().filter(|r| r.purpose.as_deref() == Some(purpose)).map(|r| format!("{:?}", r.messages).contains("raw episode")).collect()
    };
    assert_eq!(reading(LENS_CONSOLIDATOR.purpose), [true], "the dream reads her episodes once");
    assert_eq!(reading(LENS_HISTORIAN.purpose), [false], "the historian reads what it distilled");
}

// what this catches: a torn or foreign record read as digested episodes, for this kind.
#[test]
fn the_record_round_trips_and_any_other_file_is_a_typed_outcome() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    continuum_saved_state::round_trip::every_outcome::<DigestedEpisodes>(
        dir.path(), Uuid::from_u128(0x51), (), None, continuum_saved_state::Positional(HashSet::from([Uuid::from_u128(1), Uuid::from_u128(2)])),
    );
    Ok(())
}
