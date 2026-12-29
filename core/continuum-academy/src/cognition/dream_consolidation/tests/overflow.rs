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
pub(super) async fn a_lesson() -> crate::ai::types::TextGenerationResponse {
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
    digested: Arc<Digested>,
    admission: Arc<AdmissionState>,
    reviewed: HashSet<Uuid>,
    persona: Uuid,
}

/// One pass over `cluster`, with `beliefs` already hers, each generation reading [`TWO_EPISODES`].
async fn dreamt(cluster: &[Engram], beliefs: &[Engram], adapter: HeuristicInferenceAdapter) -> Marks {
    dreamt_in(cluster, beliefs, adapter, (TWO_EPISODES, super::super::part::Parts::Window)).await
}

/// One pass over `cluster` with `beliefs` already hers, each generation reading `parts` of at most `window` bytes.
async fn dreamt_in(cluster: &[Engram], beliefs: &[Engram], adapter: HeuristicInferenceAdapter, (window, parts): (usize, super::super::part::Parts)) -> Marks {
    let persona = measured(Uuid::new_v4());
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(adapter);
    let distiller = SemanticDistiller::new(Arc::clone(&adapter), window).in_parts(parts);
    let admission = seeded_admission(&[cluster, beliefs].concat());
    let reflector = PersonaReflector { admission: Arc::clone(&admission), adapter, model: None, window: std::num::NonZeroU32::new(8192).expect("test: nonzero fixture") };
    let (digested, reviewed) = (Arc::default(), Arc::default());
    let dream = Dream { reflector, distiller, persona_id: persona, digested: Arc::clone(&digested), reviewed: Arc::clone(&reviewed) };
    let end = dream_pass(dream, vec![cluster.to_vec()], None).await;
    let reviewed = reviewed.lock().remove(&persona).into_iter().flatten().collect();
    Marks { end, digested, admission, reviewed, persona }
}

// what this catches (Codex, 2026-12-21, reproduced on f86d7d15a4): four episodes, two shown, all four marked
// digested, so the unread two never reached a lesson.
#[tokio::test]
async fn episodes_no_generation_was_shown_stay_undigested() {
    let cluster = episodes();
    let marks = dreamt(&cluster, &[], HeuristicInferenceAdapter::new().with_responses(vec![a_lesson().await])).await;
    assert!(matches!(marks.end, PassEnd::Incomplete(_)), "the second half met a failing engine: {:?}", marks.end);
    let pending: Vec<_> = fresh_episodics(&marks.digested, marks.persona, &marks.admission, &cluster).await.iter().map(|e| e.id).collect();
    assert_eq!(pending, [cluster[2].id, cluster[3].id]);
}

// what this catches: a pass that finishes (and so finishes her review boundary) with part of a cluster unread.
#[tokio::test]
async fn a_cluster_larger_than_one_generation_is_read_to_its_end() {
    let (cluster, asked) = (episodes(), Arc::new(AtomicUsize::new(0)));
    let marks = dreamt(&cluster, &[], HeuristicInferenceAdapter::new().with_generate_observer(Arc::clone(&asked))).await;
    assert!(matches!(marks.end, PassEnd::Finished), "{:?}", marks.end);
    assert!(fresh_episodics(&marks.digested, marks.persona, &marks.admission, &cluster).await.is_empty());
    assert!(asked.load(Ordering::SeqCst) >= 2, "two at a time");
}

// what this catches: the part's size computed and not used (278k tokens in one read for one fact, the M5, 2026-12-29),
// or a cluster left with a part unread.
#[tokio::test]
async fn a_cluster_is_read_to_its_end_in_the_parts_the_engine_measured() {
    let cluster: Vec<Engram> = (0..40u8).map(|n| episodic(Uuid::new_v4(), &char::from(b'0' + n).to_string().repeat(4_000), &["k"])).collect();
    let asked = Arc::new(AtomicUsize::new(0));
    let marks = dreamt_in(&cluster, &[], HeuristicInferenceAdapter::new().with_generate_observer(Arc::clone(&asked)), (400_000, super::super::part::tests::intel_mac())).await;
    assert!(matches!(marks.end, PassEnd::Finished), "{:?}", marks.end);
    assert!(fresh_episodics(&marks.digested, marks.persona, &marks.admission, &cluster).await.is_empty());
    assert!((3..=8).contains(&asked.load(Ordering::SeqCst)), "40k tokens in parts of 8k to 16k, and the historian's look: {asked:?}");
}

// what this catches: a mind on the node's own engine given the whole window. Her adapter runs in process, so it is no
// shared pool, and her parts were asked for on that branch only (the M5 at decb5d9f6b, 2026-12-29: 7 of 7 by Window).
#[test]
fn the_nodes_own_engine_is_asked_for_her_parts() {
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    assert!(!adapter.serves_on_shared_pool());
    let reflector = |model: Option<&str>| PersonaReflector { admission: seeded_admission(&[]), adapter: Arc::clone(&adapter), model: model.map(str::to_owned), window: std::num::NonZeroU32::new(8192).expect("test: nonzero fixture") };
    let asked = std::cell::RefCell::new(Vec::new());
    let served = |model: &str| {
        asked.borrow_mut().push(model.to_owned());
        super::super::part::tests::intel_mac()
    };
    assert!(distiller_by(&reflector(Some("a/served-model")), served).is_some());
    assert!(distiller_by(&reflector(None), served).is_some());
    assert_eq!(*asked.borrow(), ["a/served-model"], "her model, and nothing for an adapter that names none");
}

// what this catches: a small cluster whose part is its own bytes, so the numbers listed beside the episodes push the last
// one out into a generation of its own.
#[tokio::test]
async fn a_cluster_worth_one_part_is_read_in_one() {
    let (cluster, asked) = (episodes(), Arc::new(AtomicUsize::new(0)));
    let marks = dreamt_in(&cluster, &[], HeuristicInferenceAdapter::new().with_generate_observer(Arc::clone(&asked)), (400_000, super::super::part::tests::intel_mac())).await;
    assert!(matches!(marks.end, PassEnd::Finished), "{:?}", marks.end);
    assert_eq!(asked.load(Ordering::SeqCst), 2, "the cluster once, and the historian's look");
}

// what this catches: a rotating belief marked reviewed though the list had no room for it.
#[tokio::test]
async fn a_belief_never_listed_is_not_reviewed() {
    let mut belief = episodic(Uuid::new_v4(), &"z".repeat(500), &["elsewhere"]);
    belief.kind = EngramKind::Semantic;
    let marks = dreamt(&episodes()[..2], &[belief], HeuristicInferenceAdapter::new().with_responses(vec![a_lesson().await])).await;
    assert!(marks.reviewed.is_empty(), "{:?}", marks.reviewed);
}

fn belief(content: &str) -> Engram {
    let mut belief = episodic(Uuid::new_v4(), content, &["belief"]);
    belief.kind = EngramKind::Semantic;
    belief
}

// what this catches (Codex on efc3d0287d): a belief too large to list beside its own reading stalls the
// oldest-first review queue forever, or is marked reviewed though no verdict named it.
#[test]
fn a_belief_no_review_can_list_is_passed_over() {
    let (big, small) = (belief(&"z".repeat(500)), belief("a small belief"));
    let admission = seeded_admission(&[big, small.clone()]);
    let distiller = SemanticDistiller::new(Arc::new(HeuristicInferenceAdapter::new()), TWO_EPISODES);
    let picked: Vec<_> = reviewable(&admission, &distiller, &HashSet::new(), BELIEF_REVIEW_BATCH).iter().map(|b| b.id).collect();
    assert_eq!(picked, [small.id]);
}

// what this catches (Codex on efc3d0287d): a review whose restatement duplicates a belief demoting that very
// belief, the one fact that holds what the verdict kept.
#[tokio::test]
async fn a_restatement_never_demotes_the_belief_it_duplicates() {
    let persona = measured(Uuid::new_v4());
    let held = belief("the restated belief.");
    let admission = seeded_admission(&[held.clone()]);
    let mut answer = a_lesson().await;
    answer.text = r#"{"sentences":["the restated belief."],"supersedes":[1]}"#.to_owned();
    let reflector = PersonaReflector { admission: Arc::clone(&admission), adapter: Arc::new(HeuristicInferenceAdapter::new().with_responses(vec![answer])), model: None, window: std::num::NonZeroU32::new(8192).expect("test: nonzero fixture") };
    let salience = || admission.recall_metadata().get(held.id).map(|m| m.salience);
    let before = salience();
    let reviewed = Arc::default();
    assert!(review_pass(&reflector, persona, vec![held.clone()], &reviewed).await.is_ok());
    assert_eq!(salience(), before, "the surviving belief keeps its standing");
    assert!(reviewed.lock()[&persona].contains(&held.id), "the verdict named it");
}

// what this catches (Codex on 02060287eb): two beliefs each listable alone, together not. The reading took both
// within its three quarters, the list then had no room for the first, so nothing was judged and the same batch
// came back every review.
#[tokio::test]
async fn a_review_lists_each_belief_once_and_credits_only_that_list() {
    let (first, second) = (belief(&"x".repeat(346)), belief(&"y".repeat(346)));
    let adapter = HeuristicInferenceAdapter::new().with_responses(vec![a_lesson().await]);
    let distiller = SemanticDistiller::new(Arc::new(adapter), 1_000);
    assert!(distiller.can_review(&first) && distiller.can_review(&second));
    let third = belief(&"z".repeat(346));
    assert_eq!(distiller.review_fit(&[first.clone(), second.clone(), third.clone()]), 2);
    let fact = distiller.review(LENS_REVIEWER, Some(measured(Uuid::new_v4())), &[first.clone(), second.clone(), third]).await;
    let judged = fact.as_ref().map(|fact| (fact.source_ids.as_slice(), fact.reviewed.as_slice()));
    assert!(matches!(judged, Ok((read, listed)) if read == [first.id, second.id] && listed == read), "{fact:?}");
}

// what this catches: a dream reading her newest part first, so an old episode's fact supersedes a newer one's
// (recall is newest first, and the lens tells her the observations are in order).
#[test]
fn a_dream_reads_her_episodes_as_she_lived_them() {
    let cluster = episodes();
    let (lived, limited) = super::super::lived(&seeded_admission(&cluster), &HashSet::new(), usize::MAX);
    assert!(!limited);
    assert_eq!(lived.iter().map(|e| e.id).collect::<Vec<_>>(), cluster.iter().map(|e| e.id).collect::<Vec<_>>());
}

#[test]
fn oversized_episode_does_not_block_smaller_fresh_experience() {
    let a = episodic(Uuid::new_v4(), "one", &["k"]);
    let b = episodic(Uuid::new_v4(), "two", &["k"]);
    let large = episodic(Uuid::new_v4(), &"a".repeat(4096), &["k"]);
    let admission = seeded_admission(&[a.clone(), b.clone(), large.clone()]);
    let budget = 2 * (std::mem::size_of::<Engram>() + std::mem::size_of::<String>() + 4);
    let (episodes, limited) = admission.recall_episodes(None, budget);
    assert!(limited);
    assert_eq!(episodes.iter().map(|e| e.id).collect::<Vec<_>>(), [b.id, a.id]);
    let (rest, limited) = admission.recall_episodes(Some(&HashSet::from([b.id])), usize::MAX);
    assert!(!limited);
    assert_eq!(rest.iter().map(|e| e.id).collect::<Vec<_>>(), [large.id, a.id]);
}
