//! Her whole prompt with her own turns as her ids (CONTINUUM-ENGINE.md §6, "Generated: the view appends after it and
//! never re-renders it"). Each turn she wrote on this engine carries its span; the text around the spans is rendered by
//! the same two renders her stream was built from: the messages before her first turn with the generation prompt (what
//! she was prompted with), and after each turn the messages that follow it as a continuation's tail (`tail_of`, what a
//! follow appended). So a whole send is the sequence her stream already holds, and the engine reuses it to the end.

use serde_json::Value;

use super::chat_turn::{continuation_request, tail_of, thinking_request_of, ChatTurnError};
use crate::ai::types::TextGenerationRequest;
use crate::inference::backends::persona_scheduler::PromptPart;

/// Her prompt as parts, and the render of its last part: its generation prompt, grammar and parser are her turn's.
pub(super) struct Spliced {
    pub parts: Vec<PromptPart>,
    pub render: llama::ChatRender,
}

/// Her prompt spliced around her spans decoded in `vocabulary` (the loaded model's); `None` when no message of hers
/// carries one. A span decoded in another vocabulary means nothing here: its turn renders from its text.
pub(super) fn spliced(
    request: &TextGenerationRequest,
    thinking: bool,
    vocabulary: crate::inference::backends::llamacpp::Vocabulary<'_>,
    render: impl Fn(&Value) -> Result<llama::ChatRender, ChatTurnError>,
) -> Result<Option<Spliced>, ChatTurnError> {
    let messages = &request.messages;
    let spans: Vec<(usize, &crate::ai::generated_span::GeneratedSpan)> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == "assistant")
        .filter_map(|(at, message)| message.generated.as_ref().filter(|span| span.vocabulary() == vocabulary.revision).map(|span| (at, span)))
        .collect();
    let Some(&(first, _)) = spans.first() else { return Ok(None) };
    // her settled front, in messages: what her next epoch start renders again (`View::settled_front`)
    let settled = request.settled_messages.and_then(|at| usize::try_from(at).ok()).filter(|&at| at > 0);
    let mut parts = Vec::with_capacity(2 * spans.len() + 3);
    let head = render(&thinking_request_of(request, &messages[..first], thinking)?)?.prompt().to_owned();
    match settled.filter(|&at| at <= first) {
        Some(at) => parts.extend(settled_within(head, render(&thinking_request_of(request, &messages[..at], thinking)?)?.held(), at, vocabulary.model)),
        None => parts.push(PromptPart::Text(head)),
    }
    let mut last = None;
    for (k, &(at, span)) in spans.iter().enumerate() {
        parts.push(PromptPart::Span(span.clone()));
        let next = spans.get(k + 1).map_or(messages.len(), |(next, _)| *next);
        // a front settled past her first turn ends after her last span before it: everything to there her next start keeps
        if settled.is_some_and(|front| at < front && front <= next && front > first) {
            parts.push(PromptPart::Settled);
        }
        let rendered = render(&continuation_request(request, &messages[at + 1..next], thinking)?)?;
        parts.push(PromptPart::Text(tail_of(rendered.prompt())?.to_owned()));
        last = Some(rendered);
    }
    Ok(last.map(|render| Spliced { parts, render }))
}

/// Her first piece split where her settled front ends: the front's own render without its generation prompt, when the
/// piece begins with it and what follows opens with a control token of the served model, is the text before the seam
/// (the two sides then tokenize apart exactly as the whole, on any model's template and vocabulary). Anywhere else no
/// seam is placed, and that is said: her prompt is unchanged, only the checkpoint a collapse would rewind to is missing.
fn settled_within(head: String, front: Option<&str>, messages: usize, model: &llama::Model) -> Vec<PromptPart> {
    let split = front.and_then(|front| Some((front, head.strip_prefix(front)?))).filter(|(front, rest)| !front.is_empty() && !rest.is_empty());
    let split = match split.map(|(front, rest)| (front, rest, model.opens_with_control(rest))) {
        Some((front, rest, Ok(true))) => Some((front, rest)),
        Some((_, _, Ok(false))) | None => None,
        Some((_, _, Err(refused))) => {
            continuum_base::probe!(class = "inference.submit.settled_unplaced", messages = messages as u64, refused = %refused,
                "her prompt after her settled front could not be read for a control token: no seam");
            None
        }
    };
    match split {
        Some((front, _)) => {
            // her head begins with the front: the front stays in `head` and only what follows it is split off
            let at = front.len();
            let mut head = head;
            let rest = head.split_off(at);
            vec![PromptPart::Text(head), PromptPart::Settled, PromptPart::Text(rest)]
        }
        None => {
            continuum_base::probe!(class = "inference.submit.settled_unplaced", messages = messages as u64, head_chars = head.len() as u64,
                front_chars = ?front.map(str::len), "her settled front does not render as the start of her prompt: no seam where a collapse keeps her");
            vec![PromptPart::Text(head)]
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use continuum_tool_protocol::GenerationEnd;

    use super::*;
    use crate::ai::generated_span::GeneratedSpan;
    use crate::ai::types::{ChatMessage, ContentPart, MessageContent};
    use crate::inference::backends::llamacpp::{TurnBlocks, Vocabulary};
    use crate::inference::backends::persona_scheduler::HeldViews;
    use crate::inference::llamacpp_adapter::chat_turn::{parse_turn, tests::recorded, thinking_request, ParsedTurn};

    /// Host memory for a test's blocks, a page per region at least.
    struct Heap;

    impl continuum_blocks::Regions for Heap {
        fn region(&self, bytes: usize) -> Result<continuum_blocks::Region, continuum_blocks::RegionRefusal> {
            continuum_blocks::Region::host(continuum_blocks::TierKind::Ram, bytes.next_multiple_of(4096), 4096)
        }
    }

    // what this catches: her prompt re-encoding her own turn. Sent whole after a generation of hers, her turn was
    // rendered from text without the reasoning the engine held (the template drops it before her last query), so her
    // next prompt diverged at `<think>` and everything from her last answer on was prefilled again (the M5, 2026-12-07,
    // persona.engine.diverged at `assistant\n`: 23,817 and 26,883 tokens at single acts). Her turn kept as her span is
    // sent as her ids: her next prompt begins with exactly what her stream holds (her prompt, then what she wrote).
    // what this catches: a seam that changes her tokens on some model's template. Every template the fork ships (DeepSeek,
    // Kimi, Inkling, Qwen, Llama, Gemma and the rest) either keeps her settled seam with her tokens exactly as unsplit, or
    // keeps none and leaves them as they are. A template that cannot render this conversation is counted, never a pass.
    /// The fork's vocabulary for a template's family, when the fork ships one; the qwen35 vocabulary stands in otherwise,
    /// which reads the template's text but not its special tokens.
    fn vocabulary_of(template: &str) -> &'static str {
        let family = [("meta-llama-Llama-3", "llama-bpe"), ("google-gemma-4", "gemma-4")];
        family.iter().find(|(prefix, _)| template.starts_with(prefix)).map_or("qwen35", |(_, vocab)| *vocab)
    }

    // what this catches: a seam that changes her tokens on some model's template. Every template the fork ships (DeepSeek,
    // Kimi, Inkling, Qwen, Llama, Gemma and the rest) either keeps her settled seam with her tokens exactly as unsplit, or
    // keeps none and leaves them as they are. Each is read with its own family's vocabulary where the fork has one.
    #[test]
    fn a_settled_seam_never_changes_her_tokens_on_any_template() {
        let models_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models");
        let mut loaded: std::collections::HashMap<&str, (Arc<llama::Model>, TurnBlocks)> = std::collections::HashMap::new();
        let dir = models_dir.join("templates");
        let Ok(entries) = std::fs::read_dir(&dir) else { panic!("{}", dir.display()) };
        let (mut placed, mut unplaced, mut refused) = (Vec::new(), Vec::new(), Vec::new());
        for path in entries.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|ext| ext == "jinja")) {
            let Some(name) = path.file_name().map(|name| name.to_string_lossy().into_owned()) else { panic!("a template has a name") };
            let vocab = vocabulary_of(&name);
            if !loaded.contains_key(vocab) {
                let file = models_dir.join(format!("ggml-vocab-{vocab}.gguf"));
                let Ok(model) = llama::Model::load_vocab(&file) else { panic!("{}", file.display()) };
                let model = Arc::new(model);
                let Ok(blocks) = TurnBlocks::with(Arc::clone(&model), Arc::new(Heap)) else { panic!("her spans have a runtime") };
                loaded.insert(vocab, (model, blocks));
            }
            let Some((model, blocks)) = loaded.get(vocab) else { panic!("{vocab} is loaded") };
            let Ok(written) = model.tokenize("I read the file; the bug is on line 12.", false, true) else { panic!("her turn tokenizes") };
            let span = GeneratedSpan::saved(crate::ai::RequestId::mint(), blocks.revision(), written.as_slice().into());
            let mut request = TextGenerationRequest::mint(vec![
                ChatMessage::text("system", "You are Aiko, a resident of this room."),
                ChatMessage::text("user", "Fix the failing test in parser.rs."),
                ChatMessage::text("user", "[result] parser.rs: 40 lines"),
                ChatMessage { role: "assistant".into(), content: MessageContent::Text("I read the file; the bug is on line 12.".into()), name: None, generated: Some(span) },
                ChatMessage::text("user", "[result] the edit applied"),
            ]);
            let vocabulary = Vocabulary { revision: blocks.revision(), model };
            let Ok(template) = std::fs::read_to_string(&path) else { panic!("{name} reads") };
            let templates = match llama::ChatTemplates::new(model, Some(&template)) {
                Ok(templates) => templates,
                Err(why) => {
                    refused.push(format!("{name} ({vocab}): {why}"));
                    continue;
                }
            };
            let render = |body: &Value| Ok(templates.render(&body.to_string(), llama::ReasoningFormat::Auto)?);
            let whole = match spliced(&request, true, vocabulary, render) {
                Ok(Some(whole)) => whole,
                Ok(None) => panic!("{name}: her turn is her span"),
                Err(why) => {
                    refused.push(format!("{name} ({vocab}): {why}"));
                    continue;
                }
            };
            request.settled_messages = Some(3);
            let Ok(Some(seamed)) = spliced(&request, true, vocabulary, render) else { panic!("{name}: her settled prompt renders where her whole one did") };
            let stream = uuid::Uuid::from_u128(9);
            let (Ok((unsplit, _)), Ok((split, seams))) = (
                HeldViews::default().spliced(model, blocks, Some(stream), &whole.parts, 1),
                HeldViews::default().spliced(model, blocks, Some(stream), &seamed.parts, 2),
            ) else { panic!("{name}: both tokenize") };
            assert_eq!(split, unsplit, "{name} ({vocab}): a seam, kept or not, never changes her tokens");
            match seams.settled {
                Some(at) => {
                    assert!(model.is_control_token(split[at]), "{name}: her seam is followed by a special token");
                    placed.push(format!("{name} ({vocab})"));
                }
                None => {
                    assert!(!seamed.parts.contains(&PromptPart::Settled), "{name}: no seam kept means no seam sent");
                    unplaced.push(format!("{name} ({vocab})"));
                }
            }
        }
        // a template the splice's read-back refuses (before any seam) serves her prompt whole, as before seams existed
        eprintln!("settled seam placed: {placed:?}\nunplaced: {unplaced:?}\nsplice refused, served whole: {refused:?}");
        for family in ["meta-llama-Llama-3", "google-gemma-4", "Qwen4-35B-A3B", "Qwen3-Coder"] {
            assert!(placed.iter().any(|name| name.starts_with(family)), "{family} keeps her seam on its own vocabulary: {placed:?}");
        }
    }

    // on every model her residents are served (the M5 serves Qwen4-35B-A3B since 2026-12-11): the qwen35 vocabulary
    // tokenizes each template's text, the template decides whether her front renders as her prompt's start
    #[test]
    fn her_next_whole_prompt_holds_her_last_turn_as_her_own_ids() {
        her_next_prompt_on(include_str!("../../../fixtures/chat_turn/qwen3.6-35b-a3b.chat_template.jinja"));
        her_next_prompt_on(include_str!("../../../fixtures/chat_turn/qwen4-35b-a3b.chat_template.jinja"));
    }

    fn her_next_prompt_on(template: &str) {
        let recorded = recorded();
        let vocab = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-qwen35.gguf");
        let model = match llama::Model::load_vocab(&vocab) {
            Ok(model) => Arc::new(model),
            Err(refused) => panic!("{}: {refused}", vocab.display()),
        };
        let templates = match llama::ChatTemplates::new(&model, Some(template)) {
            Ok(templates) => templates,
            Err(refused) => panic!("templates: {refused}"),
        };
        let render = |body: &Value| Ok(templates.render(&body.to_string(), llama::ReasoningFormat::Auto)?);
        let (Ok(first), Ok(written)) = (thinking_request(&recorded.request, true).and_then(|body| render(&body)), model.tokenize(&recorded.written, false, true)) else {
            panic!("her recorded prompt renders and her turn tokenizes")
        };
        let Ok(mut held) = model.tokenize(first.prompt(), true, true) else { panic!("her prompt tokenizes") };
        held.extend_from_slice(&written);

        let Ok(ParsedTurn { text, tool_calls: Some(calls), .. }) = parse_turn(first, llama::Said::new(&recorded.written, &written), GenerationEnd::Finished) else {
            panic!("her recorded turn reads as a call")
        };
        let Ok(blocks) = TurnBlocks::with(Arc::clone(&model), Arc::new(Heap)) else { panic!("her spans have a runtime") };
        let act = crate::ai::RequestId::mint();
        let Ok(span) = blocks.generated(act, &written, 1) else { panic!("her span is held") };
        // a restart: her view saved her span as its ids, and restored it in their vocabulary
        let held_span = GeneratedSpan::held(act, blocks.revision(), span);
        let Ok(saved) = serde_json::to_vec(&held_span) else { panic!("her span saves") };
        let Ok(restored) = serde_json::from_slice::<GeneratedSpan>(&saved) else { panic!("her span restores") };
        let mut parts: Vec<ContentPart> = (!text.is_empty()).then_some(ContentPart::Text { text }).into_iter().collect();
        parts.extend(calls.into_iter().map(|call| ContentPart::ToolUse { id: call.id, name: call.name, input: call.input }));
        let mut next = recorded.request.clone();
        next.messages.push(ChatMessage { role: "assistant".into(), content: MessageContent::Parts(parts), name: None, generated: Some(restored) });
        next.messages.push(ChatMessage::text("user", "[result] the edit applied"));

        let other = continuum_context::block::Revision(blocks.revision().0 ^ 1);
        assert!(matches!(spliced(&next, true, Vocabulary { revision: other, model: &model }, render), Ok(None)), "her ids mean nothing in another vocabulary");
        let Ok(Some(spliced)) = spliced(&next, true, Vocabulary { revision: blocks.revision(), model: &model }, render) else { panic!("her next prompt splices around her span") };
        let stream = uuid::Uuid::from_u128(7);
        let Ok((prompt, seam)) = HeldViews::default().spliced(&model, &blocks, Some(stream), &spliced.parts, 2) else { panic!("her spliced prompt tokenizes") };
        assert_eq!(prompt.get(..held.len()), Some(held.as_slice()), "restored, her next prompt holds her prompt and her turn as her stream does");
        assert_eq!(seam.view, Some(held.len()), "her next act holds her through her turn");
        assert!(prompt.len() > held.len() && model.is_eog_token(prompt[held.len()]), "what follows opens with her turn's end");

        // what this catches: a collapse kept byte for byte re-prefilling her from 0, because the engine was told only
        // where her view ends and her hybrid state rewinds only to a checkpoint (the M5, 2026-12-13 19:10Z: Benchy,
        // `Restart(Diverged)`, 0 of 83,242 reused). Her settled front is a seam: the same tokens, split where her next
        // start keeps her, so the engine checkpoints her there.
        let front: usize = 1;
        let mut settling = next.clone();
        settling.settled_messages = Some(1);
        let Ok(Some(settled)) = super::spliced(&settling, true, Vocabulary { revision: blocks.revision(), model: &model }, render) else { panic!("her settled prompt splices") };
        let Ok((same, seams)) = HeldViews::default().spliced(&model, &blocks, Some(stream), &settled.parts, 4) else { panic!("it tokenizes") };
        assert_eq!(same, prompt, "a seam is a position, never a change to her tokens");
        let front_request = TextGenerationRequest { messages: next.messages[..front].to_vec(), ..next.clone() };
        let Ok(front_render) = thinking_request(&front_request, true).and_then(|body| render(&body)) else { panic!("her front renders") };
        let Some(Ok(front_tokens)) = front_render.held().map(|text| model.tokenize(text, true, true)) else { panic!("her front tokenizes") };
        assert_eq!(seams.settled, Some(front_tokens.len()), "her settled seam ends where her front's own tokens do");
        assert_eq!(seams.view, seam.view, "her view's seam is unchanged");

        // what this catches: a span whose block the board refused, lost, so her turn rendered from text and her stream
        // diverged there at every whole send after (the M5, 2026-12-09 22:01Z: Aris re-prefilled 99,120 tokens).
        // Born saved, it is sent as the same ids.
        let mut refused = next.clone();
        let turn = refused.messages.len() - 2;
        refused.messages[turn].generated = Some(GeneratedSpan::saved(act, blocks.revision(), written.as_slice().into()));
        let Ok(Some(born_saved)) = super::spliced(&refused, true, Vocabulary { revision: blocks.revision(), model: &model }, render) else { panic!("a saved span splices") };
        let Ok((again, _)) = HeldViews::default().spliced(&model, &blocks, Some(stream), &born_saved.parts, 3) else { panic!("it tokenizes") };
        assert_eq!(again, prompt, "a span the board refused is sent as the ids a held one is");

        let Ok(whole) = thinking_request(&next, true).and_then(|body| render(&body)) else { panic!("her next prompt renders whole") };
        let Ok(rendered) = model.tokenize(whole.prompt(), true, true) else { panic!("it tokenizes") };
        let agreed = rendered.iter().zip(&held).take_while(|(a, b)| a == b).count();
        assert!(agreed < held.len(), "rendered from text, her turn diverges where she wrote it ({agreed} of {} agree)", held.len());
    }
}
