#![cfg(test)]

// A cluster or a belief list larger than one generation: only what the generation was shown is marked.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Two of [`episodes`]' lines fit, a third does not.
const TWO_EPISODES: usize = 230;

fn episodes() -> Vec<Engram> {
    (0..4u8).map(|n| episodic(Uuid::new_v4(), &char::from(b'a' + n).to_string().repeat(100), &["k"])).collect()
}

/// One lesson as the fixture writes it, for a scripted answer.
async fn a_lesson() -> crate::ai::types::TextGenerationResponse {
    HeuristicInferenceAdapter::new()
        .generate_text(
            TextGenerationRequest {
                messages: vec![ChatMessage::text("user", "a reusable observation")],
                response_format: Some(super::super::lesson::DistilledLesson::format(0).expect("the lesson schema serializes")),
                ..TextGenerationRequest::mint(Vec::new())
            },
            crate::ai::adapter::Dispatched::fixture(),
        )
        .await
        .expect("test: the fixture answers")
}

struct Marks {
    end: PassEnd,
    consolidated: Arc<Mutex<HashMap<Uuid, HashSet<Uuid>>>>,
    reviewed: HashSet<Uuid>,
    persona: Uuid,
}

/// One pass over `cluster`, with `beliefs` already hers, each generation reading [`TWO_EPISODES`].
async fn dreamt(cluster: &[Engram], beliefs: &[Engram], adapter: HeuristicInferenceAdapter) -> Marks {
    let persona = measured(Uuid::new_v4());
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(adapter);
    let distiller = SemanticDistiller::new(Arc::clone(&adapter), TWO_EPISODES);
    let reflector = PersonaReflector { admission: seeded_admission(&[cluster, beliefs].concat()), adapter, model: None };
    let (consolidated, reviewed) = (Arc::default(), Arc::default());
    let dream = Dream { reflector, distiller, persona_id: persona, consolidated: Arc::clone(&consolidated), reviewed: Arc::clone(&reviewed) };
    let end = dream_pass(dream, vec![cluster.to_vec()], cluster.to_vec()).await;
    let reviewed = reviewed.lock().remove(&persona).into_iter().flatten().collect();
    Marks { end, consolidated, reviewed, persona }
}

// what this catches (Codex, 2026-12-21, reproduced on f86d7d15a4): four episodes, two shown, all four marked
// digested, so the unread two never reached a lesson.
#[tokio::test]
async fn episodes_no_generation_was_shown_stay_undigested() {
    let cluster = episodes();
    let marks = dreamt(&cluster, &[], HeuristicInferenceAdapter::new().with_responses(vec![a_lesson().await])).await;
    assert!(matches!(marks.end, PassEnd::Incomplete(_)), "the second half met a failing engine: {:?}", marks.end);
    let pending: Vec<_> = fresh_episodics(&marks.consolidated, marks.persona, &cluster).iter().map(|e| e.id).collect();
    assert_eq!(pending, [cluster[2].id, cluster[3].id]);
}

// what this catches: a pass that finishes (and so finishes her review boundary) with part of a cluster unread.
#[tokio::test]
async fn a_cluster_larger_than_one_generation_is_read_to_its_end() {
    let (cluster, asked) = (episodes(), Arc::new(AtomicUsize::new(0)));
    let marks = dreamt(&cluster, &[], HeuristicInferenceAdapter::new().with_generate_observer(Arc::clone(&asked))).await;
    assert!(matches!(marks.end, PassEnd::Finished), "{:?}", marks.end);
    assert!(fresh_episodics(&marks.consolidated, marks.persona, &cluster).is_empty());
    assert!(asked.load(Ordering::SeqCst) >= 2, "two at a time");
}

// what this catches: a rotating belief marked reviewed though the list had no room for it.
#[tokio::test]
async fn a_belief_never_listed_is_not_reviewed() {
    let mut belief = episodic(Uuid::new_v4(), &"z".repeat(500), &["elsewhere"]);
    belief.kind = EngramKind::Semantic;
    let marks = dreamt(&episodes()[..2], &[belief], HeuristicInferenceAdapter::new().with_responses(vec![a_lesson().await])).await;
    assert!(marks.reviewed.is_empty(), "{:?}", marks.reviewed);
}
