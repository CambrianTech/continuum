//! `window-replay`: a window of the node's live traffic replayed through the real engine, offline, on a clone of the
//! node's state (CONTINUUM-ENGINE §11, "The live form"). Joel, 2026-12-12: "replay or simulate the live form and not
//! some dumbed down low resources simple model, so we could iterate quickly and solve misses, vacancies, drops,
//! rejects, stalls".
//!
//! The live core is stopped first (its stop preserves every mind). The node's home is cloned copy-on-write (no disk
//! until written), and the engine starts on the clone exactly as the core starts it: the same model, window and
//! adapter, resuming every mind from her preserved files at her real depth. Each mind's captured calls in the window
//! are sent under their captured terms at their recorded offsets, one at a time per mind as she sent them live. Her
//! context is a FIFO, so an earlier window's prompts are prefixes of her preserved state: after her first act she
//! appends as she did live.
//!
//! It measures nothing itself. The clone carries the node's account log, so the one account store holds the live
//! window and the replay's, and `vitals::account::compare` judges them: one algorithm for both.
//!
//! `window-replay --from <epoch ms> --to <epoch ms> --model-id <id> --gguf <path> --context <tokens> [--source <home>]`

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod calls;
mod home;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_base::time::EpochMs;
use continuum_engine::ai::adapter::{AIProviderAdapter, DispatchTermsPolicy};
use continuum_engine::inference::LlamaCppAdapter;
use continuum_vitals::account::{compare, store, Account, Window};

struct Args {
    window: Window,
    model_id: String,
    gguf: PathBuf,
    context: u32,
    source: PathBuf,
}

#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("{0}\nusage: window-replay --from <epoch ms> --to <epoch ms> --model-id <id> --gguf <path> --context <tokens> [--source <home>]")]
    Usage(String),
    #[error("{0} was not given\nusage: window-replay --from <epoch ms> --to <epoch ms> --model-id <id> --gguf <path> --context <tokens> [--source <home>]")]
    Unset(&'static str),
    #[error("the host has {available} bytes available and the model alone maps {model}: stop the live core first (two engines do not fit)")]
    NoRoom { available: u64, model: u64 },
    #[error("the host's memory could not be read, so whether the engine fits is unknown")]
    Unmeasured,
    #[error(transparent)]
    Home(#[from] home::HomeRefused),
    #[error(transparent)]
    Calls(#[from] calls::CallsRefused),
    #[error("the engine did not start: {0}")]
    Engine(String),
    #[error("the replay's runtime did not start: {0}")]
    Runtime(std::io::Error),
    #[error("the account did not cover a window: {0}")]
    Account(String),
}

fn args() -> Result<Args, Refused> {
    let mut given = std::env::args().skip(1);
    let (mut from, mut to, mut model_id, mut gguf, mut context, mut source) = (None, None, None, None, None, None);
    while let Some(flag) = given.next() {
        let value = given.next().ok_or_else(|| Refused::Usage(format!("{flag} needs a value")))?;
        let number = |what: &str| value.parse::<u64>().map_err(|_| Refused::Usage(format!("{what} is not a number: {value}")));
        match flag.as_str() {
            "--from" => from = Some(number("--from")?),
            "--to" => to = Some(number("--to")?),
            "--model-id" => model_id = Some(value),
            "--gguf" => gguf = Some(PathBuf::from(value)),
            "--context" => context = Some(u32::try_from(number("--context")?).map_err(|_| Refused::Usage("--context is past u32".into()))?),
            "--source" => source = Some(PathBuf::from(value)),
            other => return Err(Refused::Usage(format!("unknown flag {other}"))),
        }
    }
    let missing = Refused::Unset;
    let (from, to) = (from.ok_or_else(|| missing("--from"))?, to.ok_or_else(|| missing("--to"))?);
    let source = match source {
        Some(source) => source,
        None => continuum_base::home::continuum_home().map_err(Refused::Usage)?,
    };
    Ok(Args {
        window: Window::new(from, to).ok_or_else(|| Refused::Usage("--from must be before --to".into()))?,
        model_id: model_id.ok_or_else(|| missing("--model-id"))?,
        gguf: gguf.ok_or_else(|| missing("--gguf"))?,
        context: context.ok_or_else(|| missing("--context"))?,
        source,
    })
}

fn main() -> Result<(), Refused> {
    let args = args()?;
    let model = std::fs::metadata(&args.gguf).map_err(|why| Refused::Usage(format!("{}: {why}", args.gguf.display())))?.len();
    let available = continuum_host::host_memory::read().ok_or(Refused::Unmeasured)?.available_bytes();
    if available < model {
        return Err(Refused::NoRoom { available, model });
    }
    // read from the source before the clone is made the home: the captures are the node's record of what happened
    std::env::set_var("CONTINUUM_HOME", &args.source);
    let calls = calls::in_window(args.window)?;
    let clone = home::clone_of(&args.source)?;
    eprintln!("window-replay: {} calls of {} minds, on {}", calls.calls(), calls.minds(), clone.display());
    // every owner below resolves the home once, from here: the engine, its preserved minds, the account's log
    std::env::set_var("CONTINUUM_HOME", &clone);
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(Refused::Runtime)?;
    runtime.block_on(replay(args, calls))
}

async fn replay(args: Args, calls: calls::Calls) -> Result<(), Refused> {
    let mut parts = continuum_sage::component::Owner::of_node(continuum_flow::dataflow::OwnerId(uuid::Uuid::nil()), 0);
    parts.start(Account::start("window-replay"));
    let mut adapter = LlamaCppAdapter::with_model_id(args.gguf.clone(), args.model_id.clone()).with_context_length(args.context);
    adapter.initialize().await.map_err(Refused::Engine)?;
    let adapter = Arc::new(adapter);
    let started = Instant::now();
    let from_ms = EpochMs::now().millis();
    // one chain per mind: her next call goes at its recorded offset, never before her previous answer (live, it never did)
    let chains = calls.by_mind().into_iter().map(|(mind, list)| {
        let adapter = Arc::clone(&adapter);
        let window_from = args.window.from;
        async move {
            let mut ended = calls::Ended::default();
            for call in list {
                let due = started + Duration::from_millis(call.started_at_ms.saturating_sub(window_from));
                tokio::time::sleep_until(due.into()).await;
                ended.count(adapter.generate_under(call.request, call.terms).await);
            }
            (mind, ended)
        }
    });
    for (mind, ended) in futures::future::join_all(chains).await {
        eprintln!("window-replay: {mind} {ended}");
    }
    let to_ms = EpochMs::now().millis();
    let replayed = Window::new(from_ms, to_ms).ok_or_else(|| Refused::Account("the replay took no time".into()))?;
    let (live, replay) = {
        let mut store = store().write();
        (store.read(args.window, to_ms), store.read(replayed, to_ms))
    };
    let compared = compare(live, replay);
    let report = serde_json::to_string_pretty(&compared).map_err(|why| Refused::Account(why.to_string()))?; // BOUNDARY: the tool's stdout, the comparison its operator reads
    println!("{report}");
    Ok(())
}
