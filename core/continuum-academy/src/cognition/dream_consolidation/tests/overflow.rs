#![cfg(test)]

// A cluster or a belief list larger than one generation: only what the generation was shown is marked.

use super::*;
use crate::identity::PeerId;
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
    let dream = Dream { reflector, distiller, persona_id: persona, node: PeerId::from_u128(1), digested: Arc::clone(&digested), reviewed: Arc::clone(&reviewed) };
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
    let on = |adapter: &Arc<dyn AIProviderAdapter>, model: Option<&str>| PersonaReflector { admission: seeded_admission(&[]), adapter: Arc::clone(adapter), model: model.map(str::to_owned), window: std::num::NonZeroU32::new(8192).expect("test: nonzero fixture") };
    let asked = std::cell::RefCell::new(Vec::new());
    let served = |model: &str| {
        asked.borrow_mut().push(model.to_owned());
        (super::super::part::tests::intel_mac(), super::super::reader::Reader::OneOff)
    };
    assert!(distiller_by(&on(&adapter, Some("a/served-model")), served).is_some());
    assert!(distiller_by(&on(&adapter, None), served).is_some());
    let peers: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new().on_a_peer());
    assert!(distiller_by(&on(&peers, Some("a/served-model")), served).is_some());
    assert_eq!(*asked.borrow(), ["a/served-model"], "her model, nothing for an adapter that names none, and nothing for a lane on a peer that serves the same model");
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
    assert!(review_pass(&reflector, (persona, PeerId::from_u128(1)), vec![held.clone()], &reviewed).await.is_ok());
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

// what this catches: a dream reading her newest part first, so an old episode's fact supersedes a newer one's (the lens
// tells her the observations are in order); and an arrival moving where a dream begins, so what a stopped one had read
// is read again: past the budget the newest were kept, and each arrival pushed the oldest out (card dd55afa6).
#[test]
fn a_dream_begins_where_the_last_one_did_whatever_has_arrived_since() {
    let one = std::mem::size_of::<Engram>() + std::mem::size_of::<String>() + 101;
    let (reading, alone) = (episodes(), episodic(Uuid::new_v4(), "said once", &["alone"]));
    let earlier = [std::slice::from_ref(&alone), &reading].concat();
    let all: Vec<Uuid> = reading.iter().map(|e| e.id).collect();
    assert_eq!(asked(&earlier, usize::MAX), (vec![all.clone()], false), "as she lived them, and nothing said once");
    // since then: another of the same, and a new pair whose key sorts first
    let since = [episodic(Uuid::new_v4(), &"z".repeat(100), &["k"]), episodic(Uuid::new_v4(), &"y".repeat(100), &["a"]), episodic(Uuid::new_v4(), &"x".repeat(100), &["a"])];
    let now = [earlier.as_slice(), &since].concat();
    let (clusters, limited) = asked(&now, usize::MAX);
    assert!(!limited && clusters.len() == 2 && clusters[0].starts_with(&all) && clusters[0].last() == Some(&since[0].id), "it joins the end: {clusters:?}");
    assert_eq!(asked(&now, 3 * one), (vec![all[..3].to_vec()], true), "within a budget, the oldest");
}

/// The clusters a dream over `lived` is given within `budget`, by id, and whether it was cut.
fn asked(lived: &[Engram], budget: usize) -> (Vec<Vec<Uuid>>, bool) {
    let (clusters, limited) = seeded_admission(lived).recall_clusters(&HashSet::new(), budget);
    (clusters.iter().map(|cluster| cluster.iter().map(|e| e.id).collect()).collect(), limited)
}

// what this catches (Codex and Fable on #6746): several things lived in turn and a budget that holds one episode of
// each, so no cluster is chosen, nothing is digested, and the same choice is made forever; or a cluster whose second
// episode never fits holding the budget from the ones after it.
#[test]
fn a_cluster_that_fits_is_chosen_whatever_was_lived_between() {
    let one = std::mem::size_of::<Engram>() + std::mem::size_of::<String>() + 11;
    let lived: Vec<Engram> = ["a", "b", "c", "a", "b", "c"].iter().zip('0'..).map(|(key, said)| episodic(Uuid::new_v4(), &said.to_string().repeat(10), &[key])).collect();
    let id = |n: usize| lived[n].id;
    assert_eq!(asked(&lived, 2 * one), (vec![vec![id(0), id(3)]], true));
    assert_eq!(asked(&lived, 3 * one), (vec![vec![id(0), id(3)]], true), "one alone is not taken with what is left");
    assert_eq!(asked(&lived, 4 * one), (vec![vec![id(0), id(3)], vec![id(1), id(4)]], true));
    let mut heavy = lived.clone();
    heavy[3].content = "x".repeat(8 * one);
    assert_eq!(asked(&heavy, 2 * one), (vec![vec![id(1), id(4)]], true), "its partner never fits: the next pair is read");
}

#[test]
fn an_oversized_episode_does_not_block_the_smaller_ones_of_its_cluster() {
    let a = episodic(Uuid::new_v4(), "one", &["k"]);
    let large = episodic(Uuid::new_v4(), &"a".repeat(4096), &["k"]);
    let b = episodic(Uuid::new_v4(), "two", &["k"]);
    let lived = [a.clone(), large.clone(), b.clone()];
    let budget = 2 * (std::mem::size_of::<Engram>() + std::mem::size_of::<String>() + 4);
    assert_eq!(asked(&lived, budget), (vec![vec![a.id, b.id]], true));
    let (rest, limited) = seeded_admission(&lived).recall_clusters(&HashSet::from([b.id]), usize::MAX);
    assert!(!limited);
    assert_eq!(rest.iter().flatten().map(|e| e.id).collect::<Vec<_>>(), [a.id, large.id]);
}
