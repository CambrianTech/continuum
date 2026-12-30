#![cfg(test)]
//! What a camera shows is what the model answers about, on whatever device this node runs its projector.
use super::*;
use continuum_frame_block::{delivery::Binding, fixture::Camera};
use std::num::NonZeroU32;

const WHITE: u8 = 235;
const BLACK: u8 = 16;

/// The model under test on this node's device, with `eye` if it starts with one.
fn config(path: PathBuf, eye: Option<PathBuf>) -> LlamaCppConfig {
    LlamaCppConfig { model_path: path, mmproj_path: eye, n_gpu_layers: -1, ..Default::default() }
}

fn projector_beside(path: &Path) -> PathBuf {
    let projector = path.with_file_name("mmproj.gguf");
    assert!(projector.exists(), "no projector at {}", projector.display());
    projector
}

// what this catches (Joel, 2026-12-29: "Minds can see!"): a device on which a camera's frame does not reach the model:
// refused, uploaded late, or landed as another picture. Two scenes on one camera, asked the same words, so an answer
// the model would give without looking fails one of them.
//     cargo test -p continuum-engine --features metal --lib a_mind_sees -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model, and its projector mmproj.gguf beside it); run explicitly"]
async fn a_mind_says_what_the_camera_shows_on_this_nodes_device() {
    started_with_its_eye().await;
}

// what this catches (card 4b7d1845): an engine recreated in a living process whose turns wait on a part that went with
// the engine before. One runtime for both, as a core has: the node's KV pager is started once and lives on it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model, and its projector mmproj.gguf beside it); run explicitly"]
async fn a_second_engine_in_the_same_process_sees_too() {
    started_with_its_eye().await;
    let left = tokio::task::block_in_place(crate::inference::backends::persona_scheduler::engines_left);
    left.expect("test: the first engine ended whole");
    handed_its_eye_while_it_serves().await;
}

async fn started_with_its_eye() {
    let path = test_model();
    let eye = projector_beside(&path);
    let (backend, allocation, _started) = serving_as(config(path, Some(eye)), 4096, NonZeroU32::MIN).await;
    says_what_it_is_shown(&backend, allocation).await;
}

// what this catches (card 35e11ad2): a projector fetched while minds are served that waits for a restart, starts
// another engine, or is announced by an engine that then cannot read a picture.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs on real weights (test_model, and its projector mmproj.gguf beside it); run explicitly"]
async fn a_projector_that_comes_while_an_engine_serves_gives_it_sight() {
    handed_its_eye_while_it_serves().await;
}

async fn handed_its_eye_while_it_serves() {
    let path = test_model();
    let eye = projector_beside(&path);
    let (backend, allocation, mut started) = serving_as(config(path, None), 4096, NonZeroU32::MIN).await;
    let before = started.state.now().incarnation();
    assert_eq!(started.state.now().native_projection(), None, "it started without one");
    tokio::task::block_in_place(|| backend.see(&eye)).expect("test: the engine takes it");
    started.state.wait_for(|state| state.native_projection().is_some()).await.expect("test: it says it sees");
    assert_eq!(started.state.now().incarnation(), before, "the same engine");
    says_what_it_is_shown(&backend, allocation).await;
    tokio::task::block_in_place(|| backend.see(&eye)).expect("test: a second one changes nothing");
}

async fn says_what_it_is_shown(backend: &LlamaCppBackend, allocation: GenerationAllocation) {
    let size = NonZeroU32::new(320).zip(NonZeroU32::new(240)).expect("test: nonzero");
    let mut camera = Camera::new(continuum_frame::SourceId(1), size, 3).expect("test: a camera");
    let binding = Binding::new(1);
    let mut answers = Vec::new();
    for (seq, luma) in [(1, WHITE), (2, BLACK)] {
        let lease = camera.shoot(seq, luma).expect("test: a frame");
        let view = continuum_frame::FrameView { surface: lease.frame().desc, region: continuum_frame::Region::WHOLE, size };
        let (hold, framed) = lease.for_fit(view.region).expect("test: a held range");
        let frame = crate::inference::llamacpp_adapter::frames::native_input(view, framed, hold);
        let text = |text| llama::VisualPart::Text { text, parse_special: true };
        let parts = vec![
            text("<|im_start|>user\n"),
            llama::VisualPart::Frame(frame),
            text("Is this picture black or white? Answer with one word.<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n"),
        ];
        let turn = TurnPrompt {
            privacy: crate::inference::kept_turns::Privacy::Private,
            text: super::PromptText::Visual { permits: vec![binding.permit(&1).expect("test: open")], parts, add_special: true },
            urgency: continuum_sage::component::Urgency::Want,
            request: continuum_types::ai::types::RequestId::mint(),
        };
        let mut greedy = crate::inference::backends::SamplingConfig::chat();
        greedy.temperature = 0.0;
        let sampler = backend.turn_sampler(None, &greedy, None).expect("test: a sampler");
        let asked = tokio::task::block_in_place(|| {
            backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::OneOff, turn, 8, sampler, &["<|im_end|>"], Vec::new())
        });
        let answer = answered(asked.expect("test: the lane takes a picture"), "a turn with a picture").await;
        eprintln!("luma {luma}: {:?} in {:?}", answer.text, answer.facts.elapsed);
        answers.push(answer.text.to_lowercase());
    }
    assert!(answers[0].contains("white") && !answers[0].contains("black"), "shown white, said {:?}", answers[0]);
    assert!(answers[1].contains("black") && !answers[1].contains("white"), "shown black, said {:?}", answers[1]);
}
