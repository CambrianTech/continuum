//! `--engine-cost --model <model> <volatile.json>...`: each mind's saved act-time fit on `model`, priced from her
//! own acts alone and from the engine's cost pooled over every mind given (`continuum_context::price::EngineCost`).
//! What it proves: a mind her own acts leave unpriced is priced by the engine the others measured, and what a held
//! token then costs her (the collapse decision's `hold`).

use continuum_context::price::{ActTimeFit, ContextPrice, EngineCost};

pub fn main(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut args = args.into_iter();
    let (mut model, mut paths) = (None, Vec::new());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--model" => model = Some(args.next().ok_or("--model needs a model id")?),
            flag if flag.starts_with("--") => return Err(format!("--engine-cost does not take {flag}").into()),
            _ => paths.push(arg),
        }
    }
    let model = model.ok_or("--engine-cost needs --model <model>")?;
    let mut minds: Vec<(String, ActTimeFit)> = Vec::new();
    for path in &paths {
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        let fits = saved["wm"]["act_times"].as_array().ok_or_else(|| format!("{path}: no act times"))?;
        let found = fits.iter().find(|pair| pair[0]["model"].as_str() == Some(model.as_str()));
        match found {
            Some(pair) => minds.push((path.clone(), serde_json::from_value(pair[1].clone())?)),
            None => println!("{path}: no fit on {model}"),
        }
    }
    let engine = EngineCost::pooled(minds.iter().map(|(_, fit)| fit));
    println!("mind | acts | alone | pooled | measured contexts | s/act at mid | held token s/act (1k appended)");
    for (path, fit) in &minds {
        let name: String = std::path::Path::new(path).parent().and_then(|dir| dir.file_name()).map_or_else(|| path.clone(), |dir| dir.to_string_lossy().chars().take(8).collect()); // map_or_else: a path with no parent is its own name
        let alone = fit.price(&EngineCost::pooled([fit]));
        let pooled = fit.price(&engine);
        let state = |price: &ContextPrice| match price {
            ContextPrice::Measured(_) => "measured",
            ContextPrice::Unmeasured => "unmeasured",
        };
        let detail = match pooled {
            ContextPrice::Measured(time) => {
                let (low, high) = time.measured();
                let mid = (f64::from(low) + f64::from(high)) / 2.0;
                let held = time.seconds_per_held_token(1_000.0).map_or_else(|| "whole-act curve".to_string(), |s| format!("{s:.2e}")); // map_or_else: the whole-act curve cannot separate holding
                format!("{low}..{high} | {:.1} | {held}", time.seconds(mid))
            }
            ContextPrice::Unmeasured => "- | - | -".to_string(),
        };
        println!("{name} | {} | {} | {} | {detail}", fit.acts(), state(&alone), state(&pooled));
    }
    Ok(())
}
