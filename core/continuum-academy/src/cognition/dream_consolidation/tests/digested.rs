#![cfg(test)]

// What a dream has read, it does not read again: not after a restart, and not for its own afterthought.

use super::super::digested::DigestedEpisodes;
use super::*;

fn pair() -> Vec<Engram> {
    vec![episodic(Uuid::new_v4(), "the first raw episode", &["k"]), episodic(Uuid::new_v4(), "the second raw episode", &["k"])]
}

/// One finished pass over `cluster`, recording into `digested`; every request it made.
async fn dreamt(persona: Uuid, admission: &Arc<AdmissionState>, cluster: &[Engram], digested: &Arc<Digested>, adapter: HeuristicInferenceAdapter) -> Vec<TextGenerationRequest> {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reflector = PersonaReflector {
        admission: Arc::clone(admission),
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
    let mind = seeded_admission(&cluster);
    dreamt(persona, &mind, &cluster, &open(), HeuristicInferenceAdapter::new()).await;
    let restarted = open();
    assert!(fresh_episodics(&restarted, persona, &mind, &cluster).await.is_empty(), "digested before the restart");
    assert_eq!(fresh_episodics(&restarted, Uuid::new_v4(), &mind, &cluster).await.len(), 2, "another mind's record is her own");
    let (later, mind) = (pair(), seeded_admission(&[])); // she let the first pair go
    for episode in &later {
        mind.push_for_test(episode.clone());
    }
    dreamt(persona, &mind, &later, &restarted, HeuristicInferenceAdapter::new()).await;
    assert_eq!(open().of(persona, &mind).await, later.iter().map(|e| e.id).collect::<HashSet<_>>(), "an episode she no longer holds is forgotten");
    Ok(())
}

// what this catches (Fable on #6664): a lesson lost for good, its episodes recorded as digested while the fact they went
// into was never saved. They are fresh after the restart that does not find it; once found, the fact may fade.
#[tokio::test]
async fn episodes_whose_fact_did_not_survive_are_fresh_again() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let open = || Digested::in_dir(Some(dir.path().to_path_buf()));
    let (persona, cluster) = (Uuid::new_v4(), pair());
    let fact = episodic(Uuid::new_v4(), "the fact", &["k"]);
    let (with, without) = (seeded_admission(&[cluster.clone(), vec![fact.clone()]].concat()), seeded_admission(&cluster));
    open().mark(persona, &cluster, fact.id, &with).await;
    assert!(open().of(persona, &without).await.is_empty(), "the fact was not saved: dreamed again");
    let found = open();
    assert_eq!(found.of(persona, &with).await.len(), 2, "the fact is there");
    found.mark(persona, &[], fact.id, &with).await;
    assert_eq!(open().of(persona, &without).await.len(), 2, "found once, it may fade");
    Ok(())
}

// what this catches (Codex on #6664): one mind's slow disk holding every mind's dream, and a save that waited there
// writing over a later one. An episode let go of while the dream read it is not recorded either.
#[tokio::test(flavor = "multi_thread")]
async fn one_minds_slow_disk_holds_no_other_and_loses_nothing() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let digested = Arc::new(Digested::in_dir(Some(dir.path().to_path_buf())));
    let (slow, other, cluster) = (Uuid::new_v4(), Uuid::new_v4(), pair());
    let (held, fact) = (seeded_admission(&cluster), Uuid::new_v4());
    assert!(digested.of(slow, &held).await.is_empty());
    let disk = digested.slow_disk(slow);
    let marks: Vec<_> = cluster.iter().cloned().map(|episode| {
        let (digested, held) = (Arc::clone(&digested), Arc::clone(&held));
        tokio::spawn(async move { digested.mark(slow, &[episode], fact, &held).await })
    }).collect();
    digested.mark(other, &cluster, fact, &held).await;
    assert_eq!(digested.of(other, &held).await.len(), 2, "the other mind read and saved meanwhile");
    while digested.of(slow, &held).await.len() < 2 {
        tokio::task::yield_now().await; // her own reads answer from what she knows, before the disk does
    }
    assert!(marks.iter().all(|mark| !mark.is_finished()), "her saves are still waiting");
    drop(disk);
    for mark in marks {
        mark.await?;
    }
    let restarted = Digested::in_dir(Some(dir.path().to_path_buf()));
    let after = seeded_admission(&[cluster.clone(), vec![episodic(fact, "the fact", &["k"])]].concat());
    assert_eq!(restarted.of(slow, &after).await.len(), 2, "both of her marks are on the disk");
    assert_eq!(restarted.of(other, &after).await.len(), 2);
    digested.mark(slow, &pair(), fact, &held).await;
    assert_eq!(digested.of(slow, &held).await.len(), 2, "episodes she does not hold are not recorded");
    Ok(())
}

// what this catches: the historian handed every episode the dream had just read (the M5, 2026-12-27: 955 observations,
// then 966 more minutes later in one uptime). It reads the facts distilled from them.
#[tokio::test]
async fn the_historian_reads_the_facts_and_never_the_episodes_again() {
    let cluster = pair();
    // a scripted lesson: unscripted, the fixture answers with the prompt it read, episodes and all
    let adapter = HeuristicInferenceAdapter::new().with_responses(vec![super::overflow::a_lesson().await]);
    let requests = dreamt(measured(Uuid::new_v4()), &seeded_admission(&cluster), &cluster, &Arc::new(Digested::in_dir(None)), adapter).await;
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
        dir.path(), Uuid::from_u128(0x51), (), None, continuum_saved_state::Positional(HashMap::from([(Uuid::from_u128(1), None), (Uuid::from_u128(2), Some(Uuid::from_u128(3)))])),
    );
    Ok(())
}
