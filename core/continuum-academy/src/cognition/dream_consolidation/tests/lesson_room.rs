#![cfg(test)]

//! A distillation is sized from its own measured need (card cec2c526): the M5, 2026-11-29, ran 124
//! dream passes in 70 min that published nothing, every lesson cut or empty at her act's room.
use super::*;
use crate::ai::types::{FinishReason, TextGenerationResponse};
use crate::cognition::working_set::distillations;
use std::sync::Mutex;

/// A whole lesson as the engine returns one, and the same lesson cut at `max_tokens`.
async fn lesson_pair() -> (TextGenerationResponse, TextGenerationResponse) {
    let whole = HeuristicInferenceAdapter::new()
        .generate_text(
            TextGenerationRequest {
                messages: vec![ChatMessage::text("user", "a reusable observation")],
                response_format: Some(super::super::lesson::DistilledLesson::format(0).expect("test: the lesson schema serializes")),
                ..TextGenerationRequest::mint(Vec::new())
            },
            crate::ai::adapter::Dispatched::fixture(),
        )
        .await
        .expect("test: the heuristic adapter answers");
    let mut cut = whole.clone();
    cut.text.truncate(cut.text.len() / 2);
    cut.finish_reason = FinishReason::Length;
    (whole, cut)
}

/// A distiller over `responses`, recording every request it sends.
fn scripted(responses: Vec<TextGenerationResponse>) -> (SemanticDistiller, Arc<Mutex<Vec<TextGenerationRequest>>>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let adapter = HeuristicInferenceAdapter::new().with_responses(responses).with_request_recorder(Arc::clone(&sent));
    (SemanticDistiller::new(Arc::new(adapter), OBSERVATION_CHARS), sent)
}

fn cluster() -> Vec<Engram> {
    vec![episodic(Uuid::new_v4(), "the build cache lives per worktree", &["cache"])]
}

fn rooms(sent: &Mutex<Vec<TextGenerationRequest>>) -> Vec<u32> {
    sent.lock().expect("test: recorder lock").iter().map(|r| r.max_tokens.expect("test: a distillation is sized")).collect()
}

// what this catches: a lesson cut inside its answer at her act's room was dropped for a later dream
// sized the same, so it never fit; the cut is measured and the same dream retries at a larger room.
#[tokio::test]
async fn a_lesson_cut_in_its_answer_is_retried_in_the_same_dream_at_a_larger_room() {
    let persona = measured(Uuid::new_v4());
    let (whole, mut cut) = lesson_pair().await;
    cut.usage.output_tokens = 400; // her act room: 400 measured, the whole cap
    let (distiller, sent) = scripted(vec![cut, whole]);
    distiller.distill(Some(persona), &cluster()).await.expect("test: the retry fits the lesson");
    let rooms = rooms(&sent);
    assert_eq!(rooms.len(), 2, "one cut, one retry, in the same dream");
    assert!(rooms[1] > rooms[0], "the retry is sized past the cut: {rooms:?}");
}

// what this catches (Cormac on #6323): a lesson that never closes cuts every time and its measured
// room doubles; once the engine grants less than asked (it clamps to her window less the prompt), a
// larger request writes no more, so the retries end instead of looping.
#[tokio::test]
async fn a_lesson_that_never_closes_stops_retrying_once_the_engine_grants_less_than_asked() {
    let persona = measured(Uuid::new_v4());
    let (_, mut cut) = lesson_pair().await;
    cut.usage.output_tokens = 400; // the engine's clamp: every attempt writes 400, whatever it asks
    let (distiller, sent) = scripted(std::iter::repeat_n(cut, 3).collect());
    assert!(distiller.distill(Some(persona), &cluster()).await.is_err(), "the cluster stays for a later dream");
    let rooms = rooms(&sent);
    assert_eq!(rooms.len(), 2, "granted its room once, retried once; granted less, stopped: {rooms:?}");
    assert!(rooms[1] > 400, "the retry asked for more than the clamp gave");
}

// what this catches: a think-only cut retried at once would chase a thinking model that fills any
// room; it is recorded, the cluster kept, and the next dream's think bound is raised from it.
#[tokio::test]
async fn a_think_only_cut_is_recorded_not_retried_and_raises_the_next_think() {
    let persona = measured(Uuid::new_v4());
    let (_, mut cut) = lesson_pair().await;
    cut.text.clear();
    cut.reasoning = Some("weighing the observation ".repeat(40));
    cut.usage.output_tokens = 400;
    let before = super::super::lesson_room::LessonRoom::for_mind(Some(persona)).expect("test: her act need sizes it");
    let (distiller, sent) = scripted(vec![cut]);
    assert!(distiller.distill(Some(persona), &cluster()).await.is_err(), "the cluster stays for a later dream");
    assert_eq!(rooms(&sent).len(), 1, "a think-only cut is not retried in this dream");
    let after = super::super::lesson_room::LessonRoom::for_mind(Some(persona)).expect("test: still sized");
    assert!(after.think > before.think, "the cut raised her think bound: {} -> {}", before.think, after.think);
}

// what this catches: a cap stop whose lesson still reads whole is all she needed to write; counted
// as a cut it would raise the room for nothing (Cormac on cec2c526).
#[tokio::test]
async fn a_cap_stop_with_a_whole_lesson_lands() {
    let persona = measured(Uuid::new_v4());
    let (mut whole, _) = lesson_pair().await;
    whole.finish_reason = FinishReason::Length;
    let (distiller, sent) = scripted(vec![whole]);
    distiller.distill(Some(persona), &cluster()).await.expect("test: the lesson is whole");
    assert_eq!(rooms(&sent).len(), 1);
    let need = distillations().need_of(persona).expect("test: the landed lesson is measured");
    assert_eq!(need.answer_at_least, None, "no cut was recorded");
}

// what this catches: a distillation that never generated (the 5090's, cancelled while queued) has
// no emission; recorded as a cut or a zero it would move her lesson room on nothing (Codex, Cormac).
#[tokio::test]
async fn a_distillation_that_never_generated_records_nothing() {
    let persona = measured(Uuid::new_v4());
    let (distiller, _) = scripted(Vec::new());
    assert!(distiller.distill(Some(persona), &cluster()).await.is_err());
    assert_eq!(distillations().need_of(persona), None, "no emission, no measurement");
}
