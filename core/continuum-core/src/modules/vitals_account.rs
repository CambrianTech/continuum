//! `vitals/window` and `vitals/compare`: a run's account of any window, and two windows side by side with every way
//! they differ, read from the node's one account (OBSERVABILITY-AS-SUBSTRATE.md, "A run's account"). The plan's rule 3
//! (exact 15-minute windows before and after a change) is this call, never a script over probe text (Joel, 2026-11-30:
//! "the hand calculation is the issue").

use std::any::Any;

use continuum_base::time::EpochMs;
use serde::Deserialize;
use serde_json::Value;

use crate::cognition::account::{compare, store, Comparison, Window, WindowRead};
use crate::runtime::arguments::ArgumentsRefusal;
use crate::runtime::{CommandRequest, CommandResult, CommandSchema, ModuleConfig, ModulePriority, ParamSchema, ServiceModule};

/// The window asked for: both ends required, in milliseconds since the epoch (a caller's default, such as "the last
/// fifteen minutes", is resolved by the caller).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WindowParams {
    from_ms: u64,
    to_ms: u64,
}

impl WindowParams {
    fn window(&self) -> Result<Window, Refused> {
        match Window::new(self.from_ms, self.to_ms) {
            Some(window) => Ok(window),
            None => Err(Refused::Empty { from_ms: self.from_ms, to_ms: self.to_ms }),
        }
    }
}

/// Why a vitals call was refused: typed, and rendered once, where the module's string seam asks.
#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("{0}")]
    Arguments(ArgumentsRefusal),
    #[error("[{from_ms}, {to_ms}) holds no time")]
    Empty { from_ms: u64, to_ms: u64 },
    /// A command this module does not answer: its callers read the commands it does from the command list.
    #[error("no vitals command answers that name")]
    Unknown,
}

/// What a vitals call answers.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Answer {
    Window(WindowRead),
    Compare(Comparison),
}

/// The call's params, decoded by the one envelope decoder (its own fields kept apart).
fn asked<P: serde::de::DeserializeOwned>(params: &Value) -> Result<P, Refused> {
    CommandRequest::<P>::decode(params).map(|request| request.params).map_err(Refused::Arguments)
}

fn answer(command: &str, params: &Value) -> Result<Answer, Refused> {
    let now = EpochMs::now().millis();
    match command {
        "vitals/window" => {
            let window = asked::<WindowParams>(params)?.window()?;
            Ok(Answer::Window(store().write().read(window, now)))
        }
        "vitals/compare" => {
            let asked: CompareParams = asked(params)?;
            let (before, after) = (asked.before.window()?, asked.after.window()?);
            let mut store = store().write();
            let (before, after) = (store.read(before, now), store.read(after, now));
            Ok(Answer::Compare(compare(before, after)))
        }
        _ => Err(Refused::Unknown),
    }
}

/// Two windows to compare: the baseline before a change and the window after it, each with both ends required.
#[derive(Debug, Deserialize)]
struct CompareParams {
    before: WindowParams,
    after: WindowParams,
}

pub struct VitalsAccountModule;

#[async_trait::async_trait]
impl ServiceModule for VitalsAccountModule {
    fn config(&self) -> ModuleConfig {
        ModuleConfig {
            name: "vitals_account",
            priority: ModulePriority::Normal,
            command_prefixes: &["vitals"],
            event_subscriptions: &[],
            needs_dedicated_thread: false,
            max_concurrency: 0,
            tick_interval: None,
        }
    }

    async fn initialize(&self, _ctx: &crate::runtime::ModuleContext) -> Result<(), String> {
        Ok(())
    }

    async fn handle_command(&self, command: &str, params: Value) -> Result<CommandResult, String> {
        let answer = answer(command, &params).map_err(|refused| refused.to_string())?; // command boundary: ServiceModule's refusal channel is text
        CommandResult::json(&answer)
    }

    fn command_schemas(&self) -> Vec<CommandSchema> {
        vec![
            CommandSchema {
                name: "vitals/window",
                description: "The node's account of a window [from_ms, to_ms): completions, residents, occupancy, turns unfinished at each edge, turn/prefill/decode spreads, prompt, reused, fresh and generated tokens, swaps, divergences, rewritten tokens and inflations, with how much of the window the account covers",
                params: vec![
                    ParamSchema { name: "fromMs", param_type: "number", required: true, description: "window start, ms since the epoch (inclusive)" },
                    ParamSchema { name: "toMs", param_type: "number", required: true, description: "window end, ms since the epoch (exclusive)" },
                ],
            },
            CommandSchema {
                name: "vitals/compare",
                description: "Two windows' accounts side by side, before and after a change, with every way they differ in what ran: residents, length, coverage, turns running at the edges",
                params: vec![
                    ParamSchema { name: "before", param_type: "object", required: true, description: "{fromMs, toMs} of the baseline window" },
                    ParamSchema { name: "after", param_type: "object", required: true, description: "{fromMs, toMs} of the window after the change" },
                ],
            },
        ]
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
