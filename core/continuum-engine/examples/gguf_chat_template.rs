//! Repair a GGUF published without a chat template: write its base model's template into it
//! (`inference_capability::gguf_template`, card 5a8d3276). The weights' bytes are unchanged.
//!
//! Usage: `gguf_chat_template <src.gguf> <dest.gguf> <template.jinja>`

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [src, dest, template] = args.as_slice() else {
        return Err("usage: gguf_chat_template <src.gguf> <dest.gguf> <template.jinja>".into());
    };
    let template = std::fs::read_to_string(template).map_err(|e| format!("{template}: {e}"))?;
    let copied = continuum_engine::inference_capability::gguf_template::write_chat_template(
        std::path::Path::new(src),
        std::path::Path::new(dest),
        &template,
    )
    .map_err(|e| e.to_string())?;
    println!("{dest}: tokenizer.chat_template ({} bytes) written; {copied} data bytes copied unchanged", template.len());
    Ok(())
}
