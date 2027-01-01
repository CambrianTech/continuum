#![cfg(test)]

// How long a pass lasts and when the same material is asked again.

use super::*;
use crate::inference::in_process_engine::ReadyEngine;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::watch;

/// One generation's time, longer than any wall a pass ever had (90 s), on the test's own clock.
fn slow() -> Duration {
    Duration::from_secs(600)
}

struct Dreamer {
    region: DreamConsolidationRegion,
    persona: Uuid,
    admission: Arc<AdmissionState>,
    host: Arc<StubHost>,
    engine: watch::Sender<Option<ReadyEngine>>,
    asked: Arc<AtomicUsize>,
}

impl Dreamer {
    /// Three fresh episodes sharing a key and one old belief, over `adapter`, engine 1 ready.
    fn over(adapter: HeuristicInferenceAdapter) -> Self {
        let persona = measured(Uuid::new_v4());
        let mut seeds: Vec<_> = (0..3).map(|n| episodic(Uuid::new_v4(), &format!("lived observation {n}"), &["work"])).collect();
        let mut belief = episodic(Uuid::new_v4(), "an old belief", &["elsewhere"]);
        belief.kind = EngramKind::Semantic;
        seeds.push(belief);
        let admission = seeded_admission(&seeds);
        let host = Arc::new(StubHost::hosting());
        let hosts: Arc<StubHost> = Arc::clone(&host);
        let engine = watch::Sender::new(Some(ReadyEngine::fixture(1).0));
        let asked = Arc::new(AtomicUsize::new(0));
        let source = StubReflectionSource {
            persona_id: persona,
            admission: admission.clone(),
            adapter: Arc::new(adapter.with_generate_observer(Arc::clone(&asked))),
            boundary_store: None,
            credit_unavailable: false,
        };
        let region = DreamConsolidationRegion::new(Arc::new(source), hosts, Some(engine.subscribe()), a_node());
        Self { region, persona, admission, host, engine, asked }
    }

    /// One governor tick, then every task it woke runs.
    async fn tick(&self) {
        self.region.consolidate(self.persona).await;
        self.settle().await;
    }

    /// Every task that can run now has run until it waits.
    async fn settle(&self) {
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
    }

    /// Time for every generation of a pass, one after another.
    async fn generations(&self) {
        for _ in 0..4 {
            tokio::time::advance(slow()).await;
            self.settle().await;
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    fn facts(&self) -> usize {
        self.admission.recall_recent(16).iter().filter(|e| e.kind == EngramKind::Semantic && e.content.contains("[heuristic:")).count()
    }
}

// what this catches (the M5, 2026-12-21: 29 of 29 boundary passes ended by a 90 s wall, each asked again
// 120 s later): a pass ended by a clock or by an engine reload instead of by its own answer, or asked
// again by the ticks that come round while it runs.
#[tokio::test(start_paused = true)]
async fn a_slow_generation_finishes_and_ticks_meanwhile_ask_nothing() {
    let her = Dreamer::over(HeuristicInferenceAdapter::new().with_delay_ms(slow().as_millis() as u64));
    let review = Uuid::new_v4();
    assert!(her.region.request_reviewed_boundary(her.persona, review));
    for _ in 0..10 {
        her.tick().await;
        tokio::time::advance(slow() / 20).await;
    }
    her.engine.send_replace(Some(ReadyEngine::fixture(2).0));
    her.settle().await;
    assert!(her.region.dreaming(), "still generating: neither a wall nor another engine ends it");
    assert_eq!(her.asked(), 1, "ten ticks, one request");
    tokio::time::advance(slow() * 3 / 4).await;
    her.settle().await;
    assert!(her.region.dreaming(), "optional work still holds the permit");
    assert!(!her.region.review_boundary_pending(her.persona, review), "the required cluster already settled");
    her.generations().await;
    assert!(!her.region.dreaming());
    assert_eq!(her.facts(), 1, "her episodes became a fact");
    assert!(!her.region.review_boundary_pending(her.persona, review), "and the boundary finished");
}

// what this catches: a departed mind's request generating on for nobody, a boundary or a belief lost with
// the pass, or a dream started for a mind not hosted here.
#[tokio::test(start_paused = true)]
async fn departure_drops_the_request_and_keeps_her_work_pending() {
    let her = Dreamer::over(HeuristicInferenceAdapter::new().with_delay_ms(slow().as_millis() as u64));
    let review = Uuid::new_v4();
    assert!(her.region.request_reviewed_boundary(her.persona, review));
    her.tick().await;
    assert!(her.region.dreaming());
    her.host.depart();
    her.settle().await;
    assert!(!her.region.dreaming(), "her pass ended with her stay");
    her.tick().await;
    her.generations().await;
    assert_eq!((her.asked(), her.facts()), (1, 0), "nothing answered, and nothing asked while she is away");
    assert!(her.region.review_boundary_pending(her.persona, review));
    assert!(!her.region.reviewed.lock().contains_key(&her.persona), "a belief no verdict reached stays unreviewed");
}

// what this catches: a pass of the slot she left ending the pass of the slot that replaced it, or two passes
// of hers at once.
#[tokio::test(start_paused = true)]
async fn a_rapid_rehost_gives_her_one_new_pass_the_old_one_cannot_end() {
    let her = Dreamer::over(HeuristicInferenceAdapter::new().with_delay_ms(slow().as_millis() as u64));
    her.tick().await;
    her.host.rehost();
    her.region.consolidate(her.persona).await; // before the old pass's task has run its end
    assert_eq!(her.asked(), 1, "never two of hers at once");
    her.settle().await;
    her.tick().await;
    assert_eq!(her.asked(), 2, "her new stay dreams");
    her.settle().await;
    assert!(her.region.dreaming(), "and the old pass's end left it running");
    her.generations().await;
    assert_eq!(her.facts(), 1);
}

// what this catches (the M5, 2027-01-01 13:54Z, card 27fa2c58): a dream pass admitted after the stop door closed,
// asking an engine that is handing its minds over. None is admitted and nothing is asked; what she would have
// dreamt over is untouched, so the same tick dreams once the door is open.
#[tokio::test(start_paused = true)]
async fn no_pass_is_admitted_once_the_node_is_stopping() {
    let mut her = Dreamer::over(HeuristicInferenceAdapter::new());
    let passes = std::mem::replace(&mut her.region.passes, Passes::new(None)).behind(|| true);
    her.region.passes = passes;
    her.tick().await;
    assert_eq!(her.asked(), 0, "a stopping node asks its engine nothing");
    assert!(!her.region.dreaming(), "and runs no pass");
    let passes = std::mem::replace(&mut her.region.passes, Passes::new(None)).behind(|| false);
    her.region.passes = passes;
    her.tick().await;
    let open = Dreamer::over(HeuristicInferenceAdapter::new());
    open.tick().await;
    assert!(open.asked() > 0, "the tick of a node that never stopped asks its engine");
    assert_eq!(her.asked(), open.asked(), "what she would have dreamt over was left whole for the next tick");
}

// what this catches: a quiet-day review pass erasing what a failed consolidation waits on, so its episodes are
// asked again by the next tick.
#[tokio::test(start_paused = true)]
async fn a_review_pass_keeps_what_a_failed_consolidation_waits_on() {
    let her = Dreamer::over(HeuristicInferenceAdapter::new().with_responses(Vec::new()));
    her.tick().await;
    let stay = her.host.stay(her.persona).expect("test: she is hosted");
    let asked = Asked { fresh: her.admission.recall_recent(16).iter().filter(|e| e.kind == EngramKind::Episodic).map(|e| e.id).collect(), ..Asked::default() };
    let permit = her.region.passes.admit(her.persona, stay).expect("test: nothing runs");
    assert!(her.region.passes.kept(&permit, &asked));
    her.region.passes.launch(permit, PassKind::Review, None, async { PassEnd::Finished });
    her.settle().await;
    her.tick().await;
    assert_eq!(her.asked(), 1, "the review answered nothing the consolidation was asked");
}

// What this catches: idle material held forever on a healthy engine after a transient refusal,
// or an old answer repeatedly releasing the same failure.
#[tokio::test(start_paused = true)]
async fn an_answer_after_refusal_releases_the_material_once() {
    let her = Dreamer::over(HeuristicInferenceAdapter::new().with_responses(Vec::new()));
    let (engine, answer) = ReadyEngine::fixture(1);
    her.engine.send_replace(Some(engine));
    answer();
    her.tick().await;
    her.tick().await;
    assert_eq!(her.asked(), 1);
    answer();
    her.settle().await;
    her.tick().await;
    her.tick().await;
    assert_eq!(her.asked(), 2);
}

// what this catches: a refused pass asked again by every tick, by the same engine saying it is ready again,
// or never again after a replacement whose model and geometry are the same (only its incarnation tells it).
#[tokio::test(start_paused = true)]
async fn a_replacement_engine_releases_a_failed_pass() {
    let her = Dreamer::over(HeuristicInferenceAdapter::new().with_responses(Vec::new())); // every call fails as an engine does
    for _ in 0..10 {
        her.tick().await;
    }
    her.engine.send_replace(Some(ReadyEngine::fixture(1).0));
    her.settle().await;
    her.tick().await;
    assert_eq!(her.asked(), 1);
    her.engine.send_replace(Some(ReadyEngine::fixture(3).0)); // 2 came and went unseen: readiness coalesces
    her.settle().await;
    her.tick().await;
    assert_eq!(her.asked(), 2);
    her.tick().await;
    assert_eq!(her.asked(), 2, "and the later engine's failure is kept in turn");
}
