//! Whether a model's chat handling reads back what its own template writes ([`llama::ChatTemplates::read_back`], the
//! check every model's templates pass when they load). Loads the vocabulary and template only, so it runs in under a
//! second beside a serving core: run it on a model before a node may select it.
//!
//! Usage: `chat_said <model.gguf>[=<template.jinja>]...` (a template in place of the GGUF's own, for a vocabulary file);
//! exits non-zero when any model's templates refuse.

use llama::{ChatTemplates, Model};

fn main() -> Result<(), String> {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        return Err("usage: chat_said <model.gguf>[=<template.jinja>]...".into());
    }
    let mut refused = 0usize;
    for path in &paths {
        let (gguf, template) = match path.split_once('=') {
            Some((gguf, template)) => (gguf, Some(std::fs::read_to_string(template).map_err(|e| format!("{template}: {e}"))?)),
            None => (path.as_str(), None),
        };
        let model = Model::load_vocab(gguf).map_err(|e| e.to_string())?;
        match ChatTemplates::new(&model, template.as_deref()) {
            Ok(templates) => match templates.read_back(&model) {
                Ok(read) => println!("reads back  {path} (reasons: {})", read.reasons),
                Err(refusal) => {
                    refused += 1;
                    println!("REFUSED     {path}: {refusal}");
                }
            },
            Err(refusal) => {
                refused += 1;
                println!("REFUSED     {path}: {refusal}");
            }
        }
    }
    match refused {
        0 => Ok(()),
        n => Err(format!("{n} of {} models refused", paths.len())),
    }
}
