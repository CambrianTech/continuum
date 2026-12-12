//! Whether a model's chat parser reads her turn the way she wrote it: her reasoning, her answer and her call, from her
//! text as the engine decodes it (pieces without specials) and her ids. Loads the vocabulary and template only, so it
//! runs in seconds beside a serving core. Qwen4 made its markers (`</think>`, `<tool_call>`) control tokens; the parse
//! dropped them and read every turn as reasoning (the M5 on 4cbe6dfb52, 2026-12-11: think-ended 123 of 123 turns).
//!
//! Usage: `chat_said <model.gguf>`; exits non-zero unless the reasoning, answer and call come back apart.

use llama::{ChatTemplates, Model, ReasoningFormat, Said};

const REASONING: &str = "The file is long; read its head first.";
const ANSWER: &str = "Reading the registry.";
const CALL: &str = "code_read";

fn main() -> Result<(), String> {
    let path = std::env::args().nth(1).ok_or("usage: chat_said <model.gguf>")?;
    let model = Model::load_vocab(&path).map_err(|e| e.to_string())?;
    let templates = ChatTemplates::new(&model, None).map_err(|e| e.to_string())?;
    let tools = format!(r#"[{{"type":"function","function":{{"name":"{CALL}","description":"Read a file.","parameters":{{"type":"object","properties":{{"path":{{"type":"string"}}}},"required":["path"]}}}}}}]"#);
    let asked = r#"{"role":"user","content":"Read the registry."}"#;
    let request = format!(r#"{{"messages":[{asked}],"tools":{tools},"tool_choice":"auto","enable_thinking":true}}"#);
    let render = templates.render(&request, ReasoningFormat::Auto).map_err(|e| e.to_string())?;
    // What the model writes after the generation prompt, in its template's own layout for a finished turn: the
    // template renders an assistant turn with this reasoning, answer and call, and her words are what follows the
    // generation prompt there.
    let answered = format!(r#"{{"role":"assistant","content":"{ANSWER}","reasoning_content":"{REASONING}","tool_calls":[{{"type":"function","function":{{"name":"{CALL}","arguments":{{"path":"registry.rs"}}}}}}]}}"#);
    let finished = format!(r#"{{"messages":[{asked},{answered}],"tools":{tools},"enable_thinking":true,"add_generation_prompt":false}}"#);
    let whole = templates.render(&finished, ReasoningFormat::Auto).map_err(|e| e.to_string())?;
    let held = render.held().ok_or("the prompt does not end in its generation prompt")?;
    let written = whole.prompt().strip_prefix(held).and_then(|rest| rest.strip_prefix(render.generation_prompt()))
        .ok_or("the finished turn does not extend the prompt")?;
    let written = written.trim_end().strip_suffix("<|im_end|>").ok_or("the finished turn does not end her turn")?;
    let ids = model.tokenize(written, false, true)?;
    let text = model.pieces_text(&ids).map_err(|e| e.to_string())?.text;
    println!("wrote {} ids; her text as the engine decodes it ({} bytes): {text:?}", ids.len(), text.len());
    let message = render.finish(Said::new(&text, &ids)).map_err(|e| e.to_string())?;
    let calls: Vec<_> = message.calls().map(|call| format!("{}({})", call.name, call.arguments)).collect();
    println!("reasoning {:?}\nanswer    {:?}\ncalls     {calls:?}", message.reasoning(), message.content());
    match (message.reasoning().trim() == REASONING, message.content().trim() == ANSWER, calls.len() == 1 && calls[0].starts_with(CALL)) {
        (true, true, true) => Ok(()),
        (reasoning, answer, call) => Err(format!("misread: reasoning {reasoning}, answer {answer}, call {call}")),
    }
}
