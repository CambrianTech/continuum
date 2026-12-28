#![cfg(test)]
use super::*;
use crate::inference::learning::{
    Fit, GenerationOutcome, LearnPort, Learning, Lesson, Measure, Said, Seat, SeatId, SeatState, ShadowSource, StepId, StepOutcome, Told, LEARNING_SAID,
};
use continuum_flow::dataflow::Event;
use continuum_flow::{Qos, Stage};
use std::sync::atomic::{AtomicU64, Ordering};

/// Room for any seat: a fit that never collapses a lesson.
const ROOM: Fit = Fit { vram: u64::MAX, ram: u64::MAX };

/// What the test hears on learning/said, handed to its channel.
struct Heard(tokio::sync::mpsc::UnboundedSender<Arc<Said>>);

impl Stage for Heard {
    type Input = Event<Said>;
    const QOS: Qos = Qos::Background;
    async fn handle(&mut self, event: Event<Said>) {
        if self.0.send(event.value).is_err() {
            eprintln!("the test stopped hearing learning/said");
        }
    }
}

#[derive(Default)]
struct Counted(Arc<AtomicU64>);
impl llama::OptimizerLease for Counted {
    fn admit(&self, _: llama::Slot, bytes: u64) -> bool {
        self.0.fetch_add(bytes, Ordering::SeqCst);
        true
    }
    fn release(&self, _: llama::Slot, bytes: u64) {
        self.0.fetch_sub(bytes, Ordering::SeqCst);
    }
}

struct Open;
impl llama::ReplyAdmission for Open {
    fn walk_host(&self) -> Option<std::num::NonZeroUsize> { Some(std::num::NonZeroUsize::MAX) }

    fn workspace(&self, _: llama::BufferType, _: u64, _: u64) -> bool {
        true
    }
}

/// The next thing the engine said that is not a cost (`Said::Walked`, `Said::Worked`).
async fn next(heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>) -> Said {
    loop {
        match next_said(heard).await {
            Said::Walked { .. } | Said::Worked { .. } => {}
            said => return said,
        }
    }
}

async fn next_said(heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>) -> Said {
    Arc::unwrap_or_clone(tokio::time::timeout(std::time::Duration::from_secs(120), heard.recv()).await.expect("test: the engine says within 120 s").expect("test: the stream is open"))
}

fn lesson() -> Lesson {
    lesson_answering("Topeka.")
}

/// Her lesson with `answer` as the reply it teaches.
fn lesson_answering(answer: &str) -> Lesson {
    Lesson::Told(Told {
        // her framing is the system message her prompt carries: with none, the template adds its own default
        // and the lesson would share one token with what she holds
        messages: vec![serde_json::json!({"role": "system", "content": "You are Benchy."}), serde_json::json!({"role": "user", "content": "What is the capital of Kansas?"}), serde_json::json!({"role": "assistant", "content": answer})],
        tools: None,
    })
}

// what this catches: in-place learning that never reaches the engine serving her (the M5 and
// the 5090 learned nothing: the trainer spoke HTTP to an engine that is in-process), a seat
// that skips its measure before it allocates, a lesson that does not train, or a resident
// whose next turn fails after she learned.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model); run explicitly"]
async fn a_resident_learns_between_her_turns_through_the_learn_port() {
    let path = test_model();
    let (backend, allocation, _started) = serving(&path, 2048, std::num::NonZeroU32::MIN).await;

    let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero")));
    let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero"));

    let her = uuid::Uuid::new_v4(); // only her turn says where she is, as in production
    let turn = |text: &'static str| {
        let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler");
        backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(her, uuid::Uuid::nil())), TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() }, 8, sampler, &[], Vec::new())
    };
    let prompt = "<|im_start|>system\nYou are Benchy.<|im_end|>\n<|im_start|>user\nWhat is the capital of Kansas?<|im_end|>\n<|im_start|>assistant\n";
    asked(&backend, allocation, her, prompt).await;

    let seat = SeatId(uuid::Uuid::new_v4());
    let fresh = crate::inference::learning::FreshShadow { name: "validator".into(), rank: 8, alpha: 16.0, targets: vec!["attn_q".into(), "attn_v".into()], top_layers: 0, seed: 42 };
    let optimizer = llama::Optimizer::AdamW { learning_rate: 5e-3, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 };
    let port: &dyn LearnPort = &*backend;
    assert!(port.tell(Learning::Measure(Measure { seat, mind: continuum_persona_engine::persona::PersonaId(her), shadow: ShadowSource::Fresh(fresh), optimizer, sized_for: lesson() })).is_ok());
    match next(&mut heard).await {
        Said::Seat { state: SeatState::Measured { weights }, .. } => assert!(weights.iter().map(|row| row.bytes).sum::<u64>() > 0, "the weights are measured"),
        other => panic!("expected Measured, heard {other:?}"),
    }
    // Out of order: a Seat before its Load is rejected, and the seat keeps what it holds.
    assert!(port.tell(Learning::Seat(Seat { seat, lease: Box::new(Counted::default()) })).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Kept { .. }, .. }), "a Seat before its Load is kept, never ended");
    assert!(port.tell(Learning::Load { seat, fit: ROOM }).is_ok());
    let (within, tile) = match next(&mut heard).await {
        Said::Seat { state: SeatState::Loaded { price, lesson_rows, .. }, .. } => {
            assert!(!price.optimizer.is_empty() && !price.workspace.is_empty(), "optimizer and workspace measured");
            (lesson_rows, price.tile)
        }
        other => panic!("expected Loaded, heard {other:?}"),
    };
    // told again (a smaller fit, when what it measured no longer leases), it is measured again and never reloaded
    assert!(port.tell(Learning::Load { seat, fit: ROOM }).is_ok());
    match next(&mut heard).await {
        Said::Seat { state: SeatState::Loaded { price, .. }, .. } => assert_eq!(price.tile, tile, "the same fit is the same tile"),
        other => panic!("expected Loaded again, heard {other:?}"),
    }
    let charged = Arc::new(AtomicU64::new(0));
    assert!(port.tell(Learning::Seat(Seat { seat, lease: Box::new(Counted(Arc::clone(&charged))) })).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Seated { .. }, .. }), "seated");

    let mut losses = Vec::new();
    for _ in 0..4 {
        let step = StepId(uuid::Uuid::new_v4());
        assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step, lesson: lesson(), within, tile, admission: Box::new(Open) })).is_ok());
        match next(&mut heard).await {
            Said::Step { step: said, outcome: StepOutcome::Learned { loss, .. }, .. } if said == step => losses.push(loss.expect("test: a learned step reports its loss")),
            other => panic!("expected Learned, heard {other:?}"),
        }
    }
    eprintln!("losses through the port: {losses:?}");
    assert!(losses[losses.len() - 1] < losses[0], "the lesson trains through the port: {losses:?}");
    assert!(charged.load(Ordering::SeqCst) > 0, "the optimizer's bytes were charged to its lease view");

    let answer = turn(prompt).expect("test: her next turn submits").collect().await.expect("test: her next turn answers after she learned");
    eprintln!("her turn after learning: {:?}", answer.text);

    let generation = || std::env::temp_dir().join(format!("learn-port-validator-{}", seat.0));
    assert!(port.tell(Learning::Checkpoint { seat, into: generation(), binding: "validator".into() }).is_ok());
    match next(&mut heard).await {
        Said::Generation { outcome: GenerationOutcome::Saved { steps, .. }, .. } => assert!(steps >= 4, "the generation holds every step: {steps}"),
        other => panic!("expected Saved, heard {other:?}"),
    }
    assert!(port.tell(Learning::Release { seat }).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Released, .. }), "released");
    // A shadow loaded but never seated is released whole, and a seat never told is released too.
    let loaded = SeatId(uuid::Uuid::new_v4());
    let fresh = crate::inference::learning::FreshShadow { name: "loaded".into(), rank: 4, alpha: 8.0, targets: vec!["attn_q".into()], top_layers: 0, seed: 7 };
    assert!(port.tell(Learning::Measure(Measure { seat: loaded, mind: continuum_persona_engine::persona::PersonaId(her), shadow: ShadowSource::Fresh(fresh), optimizer, sized_for: lesson() })).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Measured { .. }, .. }));
    // what this catches (the 5090, 2026-11-26: a lesson measured past the whole device was parked; Codex
    // 2026-12-08: a zero fit kept the whole tile): a seat with no room beside its weights learns her reply
    // in one-row tiles, her whole lesson still read, and the trainer's hold decides what that costs.
    assert!(port.tell(Learning::Load { seat: loaded, fit: Fit { vram: 0, ram: 0 } }).is_ok());
    match next(&mut heard).await {
        Said::Seat { state: SeatState::Loaded { price, lesson_rows, .. }, .. } => {
            assert_eq!(price.tile.get(), 1, "no room: her reply learns one row per tile");
            assert!(lesson_rows > price.tile, "no room: her whole lesson is still read");
        }
        other => panic!("expected Loaded, heard {other:?}"),
    }
    // A repeated Measure whose lesson cannot render (no reply of hers) on that loaded seat keeps it.
    let unrenderable = Lesson::Told(Told { messages: vec![serde_json::json!({"role": "user", "content": "no reply"})], tools: None });
    let refit = crate::inference::learning::FreshShadow { name: "loaded".into(), rank: 4, alpha: 8.0, targets: vec!["attn_q".into()], top_layers: 0, seed: 7 };
    assert!(port.tell(Learning::Measure(Measure { seat: loaded, mind: continuum_persona_engine::persona::PersonaId(her), shadow: ShadowSource::Fresh(refit), optimizer, sized_for: unrenderable })).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Kept { .. }, .. }), "a malformed repeat Measure on a loaded seat keeps it, never ends it");
    assert!(port.tell(Learning::Release { seat: loaded }).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Released, .. }), "a loaded shadow is released");
    assert!(port.tell(Learning::Release { seat: SeatId(uuid::Uuid::new_v4()) }).is_ok());
    assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Released, .. }), "a seat never told holds nothing");
    if let Err(kept) = std::fs::remove_dir_all(generation()) {
        eprintln!("the validator's generation stays at {}: {kept}", generation().display());
    }
}

// what this catches (Codex on c2d7a457 and 67af8fb2): a learn step that re-decoded her served tail
// under the shadow, so she then served from KV it computed; a hybrid's learn refused because her
// recurrent state was past the served prefix; and her prefix prefilled again under genes she was
// not served with. She serves under a learned gene that changes her answers, her history runs on
// past an older lesson, she learns it (Learned twice), and her next turn under the same gene
// answers exactly as a mind that never learned answers the same history along her resume path (greedy). She reuses her
// served prefix, more than nothing: never a cold replay. (How much the mind that never learned
// reuses differs by architecture: a hybrid resumes only at a checkpoint.)
//     cargo test -p continuum-engine --features metal --lib an_older_lesson -- --ignored --nocapture
//     CONTINUUM_TEST_MODEL=<another GGUF> for another architecture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model); run explicitly"]
async fn an_older_lesson_learned_under_her_genes_leaves_her_answering_as_a_mind_that_never_learned() {
    let path = test_model();
    eprintln!("model: {}", path.display());
    let (backend, allocation, started) = serving(&path, 4096, std::num::NonZeroU32::MIN).await;
    let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero")));
    let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero"));
    let port: &dyn LearnPort = &*backend;

    // a serving gene that changes answers: a shadow learned for a throwaway mind, saved. She has one turn first:
    // a lesson binds the stream she is on, and a mind no turn has come from has none
    let gene_dir = std::env::temp_dir().join(format!("served-gene-{}", uuid::Uuid::new_v4()));
    let throwaway = uuid::Uuid::new_v4();
    let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler");
    let hello = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text: "<|im_start|>user\nHello.<|im_end|>\n<|im_start|>assistant\n", stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
    backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(throwaway, uuid::Uuid::nil())), hello, 4, sampler, &[], Vec::new())
        .expect("test: the throwaway mind's turn submits").collect().await.expect("test: the throwaway mind's turn answers"); // cold: awaits the fixture's one turn, no copy
    learned(port, &mut heard, Learns { mind: throwaway, steps: 3, into: Some(&gene_dir) }).await;
    let served = backend
        .wear_gene(&crate::inference::backends::persona_scheduler::Gene { id: "served".to_string(), path: gene_dir.join("adapter.gguf"), scale: 1.0 })
        .expect("test: the gene loads");

    // her view as the lesson renders it (they share a prefix), then a view sharing nothing with it
    // (Codex on #6260: a served prefix of 0 with no checkpoint there)
    for (view, shares) in [("<|im_start|>user\nWhat is the capital of Kansas?<|im_end|>\n", true), ("Notes on the river and the mill beside it.\n", false)] {
        // greedy, under the gene, her view kept as a checkpoint at its end
        let turn = |who: uuid::Uuid, text: &str| {
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler");
            let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text, stable_prefix: Some(view), settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
            backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(who, uuid::Uuid::nil())), prompt, 16, sampler, &[], vec![served.clone()]).expect("test: the turn submits")
        };
        let (her, never) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let ask = |history: &str, said: &str, question: &str| format!("{history}{said}<|im_end|>\n<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n");
        let first = format!("{view}<|im_start|>user\nAnswer in one word.<|im_end|>\n<|im_start|>assistant\n");
        let a1 = turn(her, &first).collect().await.expect("test: her first turn answers");
        let _ = turn(never, &first).collect().await.expect("test: the other mind's first turn answers");
        let second = ask(&first, &a1.text, "And of Kentucky?");
        let a2 = turn(her, &second).collect().await.expect("test: her second turn answers");
        let _ = turn(never, &second).collect().await.expect("test: the other mind's second turn answers");

        // she learns the older lesson while her history has run on past it
        learned(port, &mut heard, Learns { mind: her, steps: 2, into: None }).await;

        let third = ask(&second, &a2.text, "And of Ohio?");
        let hers = turn(her, &third).collect().await.expect("test: her next turn answers");
        let theirs = turn(never, &third).collect().await.expect("test: the other mind's next turn answers");
        // A mind that never learned, brought down her resume path, answers as she does. On a hybrid
        // a re-prefill from a checkpoint is not bit-identical to a history decoded token by token,
        // so a greedy answer can differ by a token between the two paths (the M5's Qwen3.6-35B,
        // 2026-11-26: "<think>\n\nTopeka" re-prefilled from the view against "<think>Topeka"
        // appended); the control takes her path. Sharing the view, she rewinds to its checkpoint, as
        // a mind does after a detour that keeps only the view; sharing nothing, she restarts cold.
        let control = uuid::Uuid::new_v4();
        if shares {
            let _ = turn(control, &first).collect().await.expect("test: the control's first turn answers");
            let detour = format!("{view}<|im_start|>user\nSomething else.<|im_end|>\n<|im_start|>assistant\n");
            let _ = turn(control, &detour).collect().await.expect("test: the control's detour answers");
        }
        let same_path = turn(control, &third).collect().await.expect("test: the control's next turn answers");
        eprintln!("view {view:?}: after learning {:?} (reused {} of {}); never learned, her path {:?} (reused {}); never learned, appended {:?} (reused {})", hers.text, hers.facts.reused_tokens, hers.facts.prompt_tokens, same_path.text, same_path.facts.reused_tokens, theirs.text, theirs.facts.reused_tokens);
        assert_eq!(hers.text, same_path.text, "under the same gene she answers as a mind that never learned");
        // sharing a prefix with the lesson, she resumes from it: never a cold replay. (On the single
        // Core an attention-only mind keeps the tail she held past the lesson and reuses it too; a
        // hybrid resumes at her served prefix and prefills the rest under her genes.)
        assert!(!shares || hers.facts.reused_tokens > 0, "she reuses her served prefix when she has one");
    }
    if let Err(kept) = std::fs::remove_dir_all(&gene_dir) {
        eprintln!("the served gene stays at {}: {kept}", gene_dir.display());
    }
}

// what this catches (the M5, 2026-12-25 15:47Z): a seat whose load, seating and lessons wait for a Core with no
// generation on it. Two minds decode in one batch and each begins her next turn as she ends the last, so there is
// always one; the seat is loaded, seated, learns and is released beside them, and both go on answering.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model); run explicitly"]
async fn a_seat_learns_beside_minds_who_never_stop_generating() {
    let (backend, allocation, _started) = serving(&test_model(), 2048, std::num::NonZeroU32::MIN.saturating_add(2)).await;
    let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero"))); // expect: a nonzero literal
    let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero")); // expect: a nonzero literal
    let (one, other) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let turn = |who: uuid::Uuid| {
        let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler"); // expect: the test's own precondition
        let text = super::PromptText::Whole { text: "<|im_start|>user\nTell me about rivers.<|im_end|>\n<|im_start|>assistant\n", stable_prefix: None, settled_prefix: None };
        let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
        backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(who, uuid::Uuid::nil())), prompt, 64, sampler, &[], Vec::new()).expect("test: the turn submits") // expect: the test's own precondition
    };
    answered(turn(one), "her first turn").await;
    let learning = std::sync::atomic::AtomicBool::new(true);
    let goes_on = |who: uuid::Uuid| {
        let (turn, learning) = (&turn, &learning);
        async move {
            let mut answered = 0;
            while learning.load(Ordering::SeqCst) {
                super::answered(turn(who), "her turn beside the seat").await;
                answered += 1;
            }
            answered
        }
    };
    let began = std::time::Instant::now();
    let seat = async {
        learned(&*backend, &mut heard, Learns { mind: one, steps: 3, into: None }).await;
        learning.store(false, Ordering::SeqCst);
        began.elapsed()
    };
    let (hers, others, took) = tokio::join!(goes_on(one), goes_on(other), seat);
    eprintln!("three steps learned in {took:?} beside {hers} and {others} turns");
    assert!(hers > 0 && others > 0, "both minds went on answering: {hers} and {others}");
}

// what this catches (the M5, 2026-12-25 18:07Z and 18:32Z: one lesson held the Core 241.7 s and 246.3 s, a turn
// waiting 265.6 s behind it): a walk that cannot leave the Core between its units, or one that learns another
// step when it does. On a Core with fewer streams than minds, her reply of several tiles learns three steps alone, then three
// more on a fresh shadow of the same seed while two minds never stop asking: their turns
// move the lesson's sequence out and its next unit binds it back, on whichever stream is free. The walk says it ran in more than one
// visit, the other mind was answered while it was open, and each step's loss is the lone walk's: the second
// and third losses are read after the earlier updates, so equal losses are equal updates.
// The engine is the one production starts, its minds learning as they serve, and the other mind's turns are
// what she lived (each appended to her last generation), so her rows are ones in-work learning labels (the
// M5, 2026-12-25 19:04Z, acf45af96f: a labelled step between two units reselected the context's shadow under
// the open walk; found by reading, before any walk ran).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model); run explicitly"]
async fn a_walk_pauses_for_every_turn_and_learns_the_step_it_learns_alone() {
    let in_work = crate::inference::learning::InWorkPolicy { rank: 4, alpha: 8.0, targets: vec!["attn_q".into(), "attn_v".into()], top_layers: 0, optimizer: llama::Optimizer::AdamW { learning_rate: 1e-4, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 } };
    let config = LlamaCppConfig { model_path: test_model(), in_work: Some(in_work), ..Default::default() };
    // two streams and four minds (her, two others, the lesson's own stream), as a node with fewer streams than
    // minds runs: a turn takes the stream the lesson left, and the lesson returns on the other one
    // (the M5, 2026-12-25 19:22Z, bd744bcdcd: rebind=OtherSequence under an open reply that still named its
    // first sequence; "inconsistent sequence positions", the seat quarantined. One stream never showed it.)
    let (backend, allocation, _started) = serving_as(config, 8192, std::num::NonZeroU32::new(2).expect("test: nonzero")).await; // expect: a nonzero literal
    let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
    let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero"))); // expect: a nonzero literal
    let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero")); // expect: a nonzero literal
    let (her, other, third) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
    let hers = "<|im_start|>system\nYou are Benchy.<|im_end|>\n<|im_start|>user\nWhat is the capital of Kansas?<|im_end|>\n<|im_start|>assistant\n";
    let theirs = RIVERS;
    asked(&backend, allocation, her, hers).await;
    let first = asked(&backend, allocation, other, theirs).await;
    // her answers are two tokens, so her turns are mostly the rows she lived: prefill between the walk's units
    let follows = |generation| Ask { who: other, text: super::PromptText::After { generation, tail: "<|im_end|>\n<|im_start|>user\nAnd lakes?<|im_end|>\n<|im_start|>assistant\n" }, most: 2 };
    let long = || lesson_answering("Topeka is the capital of Kansas. It sits on the Kansas River in Shawnee County, in the northeast of the state, and has been the capital since statehood in 1861.");
    let port: &dyn LearnPort = &*backend;
    let tile = std::num::NonZeroU32::new(8).expect("test: nonzero"); // expect: a nonzero literal
    // three steps of the long lesson on a fresh shadow of one seed, in tiles of eight rows: each step's loss and
    // what its walk cost
    async fn three(port: &dyn LearnPort, heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>, taught: Taught<'_>) -> Vec<(f64, crate::inference::learning::Walked)> {
        let Seating { seat, within, .. } = seated(port, heard, taught.mind, (taught.lesson)()).await;
        let mut steps = Vec::new();
        while steps.len() < 3 {
            let step = StepId(uuid::Uuid::new_v4());
            assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step, lesson: (taught.lesson)(), within, tile: taught.tile, admission: Box::new(Open) })).is_ok());
            let mut cost = None;
            loop {
                match next_said(heard).await {
                    Said::Walked { walked, .. } => cost = Some(walked),
                    Said::Step { outcome: StepOutcome::Learned { loss, .. }, .. } => {
                        steps.push((loss.expect("test: a learned step reports its loss"), cost.expect("test: a walk says its cost before its outcome"))); // expect: the test's own precondition
                        break;
                    }
                    // a turn waited between two batches of its context: told again
                    Said::Step { outcome: StepOutcome::Unchanged, .. } => break,
                    Said::Worked { .. } => {} // the seat's own, said just after its Seated
                    other => panic!("expected Walked then Learned, heard {other:?}"),
                }
            }
        }
        assert!(port.tell(Learning::Release { seat }).is_ok());
        assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Released, .. }));
        steps
    }
    let taught = || Taught { mind: her, lesson: &long, tile };
    let alone = three(port, &mut heard, taught()).await;
    let learning = std::sync::atomic::AtomicBool::new(true);
    let asks = async {
        let (mut turns, mut last) = (0, first);
        while learning.load(Ordering::SeqCst) {
            last = put(&backend, allocation, follows(last)).await;
            asked(&backend, allocation, her, hers).await;
            asked(&backend, allocation, third, theirs).await;
            turns += 3;
        }
        turns
    };
    let beside = async {
        let steps = three(port, &mut heard, taught()).await;
        learning.store(false, Ordering::SeqCst);
        steps
    };
    let (answered, beside) = tokio::join!(asks, beside);
    assert!(alone.iter().all(|(_, walked)| walked.units > 3), "her reply walks in several units: {alone:?}");
    assert!(answered > 0, "the other mind was answered while the seat learned");
    assert!(beside.iter().any(|(_, walked)| walked.visits > 1 && walked.beside > 0), "turns stepped between a walk's units: {beside:?}");
    assert!(alone.iter().all(|(_, walked)| walked.beside == 0), "no turn steps beside a walk alone: {alone:?}");
    for ((lone, _), (shared, _)) in alone.iter().zip(&beside) {
        assert!((lone - shared).abs() <= 1e-4 * lone.abs(), "the same step beside turns as alone: {alone:?} against {beside:?}");
    }
    // what this catches (Cormac on #6591 at 666c2d718f): a Release told while the walk is parked with its
    // stream out drained it and then bound it. Native code had ended the reply at the drain, the next step
    // failed, and the context was quarantined: no seat learned again until the engine restarted. Each round
    // tells a lesson to an idle engine (its walk opens), three minds ask at once on the two streams (the
    // walk parks and its stream is taken), and its seat's Release is told once one of them is answered;
    // rounds go on until one walk was cancelled with its stream out (Refused: nothing applied). Then a fresh
    // seat learns the lone walk's three steps. (A Release told with the lesson cancels it bound: Unchanged.)
    let (mut away, mut ends) = (false, Vec::new());
    for _ in 0..16 {
        let Seating { seat, within, .. } = seated(port, &mut heard, her, long()).await;
        assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step: StepId(uuid::Uuid::new_v4()), lesson: long(), within, tile, admission: Box::new(Open) })).is_ok());
        let first_answered = async {
            asked(&backend, allocation, other, theirs).await;
            assert!(port.tell(Learning::Release { seat }).is_ok());
        };
        let asks = async { tokio::join!(first_answered, asked(&backend, allocation, her, hers), asked(&backend, allocation, third, theirs)) };
        let released = async {
            loop {
                match next_said(&mut heard).await {
                    Said::Seat { state: SeatState::Released, .. } => break,
                    Said::Walked { .. } | Said::Worked { .. } => {}
                    Said::Step { outcome, .. } => ends.push(outcome),
                    other => panic!("a released walk ends and its seat is released, heard {other:?}"),
                }
            }
        };
        tokio::join!(asks, released);
        away = ends.iter().any(|outcome| matches!(outcome, StepOutcome::Refused { .. }));
        if away {
            break;
        }
    }
    assert!(away, "a Release found a walk parked with its stream out: {ends:?}");
    let after = three(port, &mut heard, taught()).await;
    for ((lone, _), (later, _)) in alone.iter().zip(&after) {
        assert!((lone - later).abs() <= 1e-4 * lone.abs(), "a seat learns after a walk was released parked: {alone:?} against {after:?}");
    }
}

/// What a shadow learns: whose, how many steps (each must say Learned), and where its generation
/// is saved, when it is.
struct Learns<'a> {
    mind: uuid::Uuid,
    steps: usize,
    into: Option<&'a std::path::Path>,
}

const RIVERS: &str = "<|im_start|>user\nTell me about rivers.<|im_end|>\n<|im_start|>assistant\n";

/// One resident's whole turn on `text`, asked as her room asks it with no genes worn, and answered.
async fn asked(backend: &Serving, allocation: GenerationAllocation, who: uuid::Uuid, text: &str) -> continuum_types::ai::types::RequestId {
    put(backend, allocation, Ask { who, text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, most: 48 }).await
}

/// A turn a test asks: whose, its prompt, and the most tokens she answers in.
struct Ask<'a> {
    who: uuid::Uuid,
    text: super::PromptText<'a>,
    most: usize,
}

/// One turn of a resident in her room, answered: the request it was, for the turn that follows it.
async fn put(backend: &Serving, allocation: GenerationAllocation, ask: Ask<'_>) -> continuum_types::ai::types::RequestId {
    let Ask { who, text, most } = ask;
    let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler"); // expect: the test's own precondition
    let request = continuum_types::ai::types::RequestId::mint();
    let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text, urgency: continuum_sage::component::Urgency::Want, request };
    let stream = crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(who, uuid::Uuid::nil()));
    let turn = backend.submit_for_persona(allocation, stream, prompt, most, sampler, &[], Vec::new()).expect("test: the turn submits"); // expect: the test's own precondition
    turn.collect().await.expect("test: the turn is answered"); // expect: the test's own precondition
    request
}

/// Whose lesson a walk teaches, and the rows a tile of its reply learns at once.
struct Taught<'a> {
    mind: uuid::Uuid,
    lesson: &'a dyn Fn() -> Lesson,
    tile: std::num::NonZeroU32,
}

/// A fresh shadow of one seed measured for `sized_for`, loaded and seated for `mind`.
async fn seated(port: &dyn LearnPort, heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>, mind: uuid::Uuid, sized_for: Lesson) -> Seating {
    let seat = SeatId(uuid::Uuid::new_v4());
    let fresh = crate::inference::learning::FreshShadow { name: format!("shadow-{}", seat.0), rank: 8, alpha: 16.0, targets: vec!["attn_q".into(), "attn_v".into()], top_layers: 0, seed: 42 };
    let optimizer = llama::Optimizer::AdamW { learning_rate: 5e-3, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 };
    assert!(port.tell(Learning::Measure(Measure { seat, mind: continuum_persona_engine::persona::PersonaId(mind), shadow: ShadowSource::Fresh(fresh), optimizer, sized_for })).is_ok());
    assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Measured { .. }, .. }));
    assert!(port.tell(Learning::Load { seat, fit: ROOM }).is_ok());
    let Said::Seat { state: SeatState::Loaded { lesson_rows: within, price, .. }, .. } = next(heard).await else { panic!("expected Loaded") };
    assert!(port.tell(Learning::Seat(Seat { seat, lease: Box::new(Counted::default()) })).is_ok());
    assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Seated { .. }, .. }));
    Seating { seat, within, tile: price.tile }
}

/// A seat a test seated: the lesson rows it was measured for and the tile it was priced at.
struct Seating {
    seat: SeatId,
    within: std::num::NonZeroU32,
    tile: std::num::NonZeroU32,
}

/// A fresh shadow seated, learned and saved as `learns` says, then released.
async fn learned(port: &dyn LearnPort, heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>, learns: Learns<'_>) {
    let Learns { mind, steps, into } = learns;
    let Seating { seat, within, tile } = seated(port, heard, mind, lesson()).await;
    let mut committed = 0;
    while committed < steps {
        let step = StepId(uuid::Uuid::new_v4());
        assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step, lesson: lesson(), within, tile, admission: Box::new(Open) })).is_ok());
        match next(heard).await {
            Said::Step { outcome: StepOutcome::Learned { .. }, .. } => committed += 1,
            // a turn waits: one visit's rows of its context are kept on its stream, and it is told again
            Said::Step { outcome: StepOutcome::Unchanged, .. } => {}
            other => panic!("expected Learned, heard {other:?}"),
        }
    }
    if let Some(into) = into {
        assert!(port.tell(Learning::Checkpoint { seat, into: into.to_path_buf(), binding: "served".into() }).is_ok());
        assert!(matches!(next(heard).await, Said::Generation { outcome: GenerationOutcome::Saved { .. }, .. }), "the gene is saved");
    }
    assert!(port.tell(Learning::Release { seat }).is_ok());
    assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Released, .. }));
}
