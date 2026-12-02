//! `vitals/window` and `vitals/compare`: a run's account of any window, and two windows side by side with every way
//! they differ, read from the node's one account (OBSERVABILITY-AS-SUBSTRATE.md, "A run's account"). The plan's rule 3
//! (exact 15-minute windows before and after a change) is this call, never a script over probe text (Joel, 2026-11-30:
//! "the hand calculation is the issue").

use std::any::Any;

use continuum_base::time::EpochMs;
use serde::Deserialize;
use serde_json::Value;

use crate::cognition::account::{compare, store, Window};
use crate::runtime::{CommandResult, CommandSchema, ModuleConfig, ModulePriority, ParamSchema, ServiceModule};

/// The window asked for: both ends required, in milliseconds since the epoch (a caller's default, such as "the last
/// fifteen minutes", is resolved by the caller).
#[derive(Debug, Deserialize)]
struct WindowParams {
    from_ms: u64,
    to_ms: u64,
}

impl WindowParams {
    fn window(&self, command: &str) -> Result<Window, String> {
        Window::new(self.from_ms, self.to_ms).ok_or_else(|| format!("{command}: [{}, {}) holds no time", self.from_ms, self.to_ms))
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
        match command {
            "vitals/window" => {
                let asked: WindowParams = serde_json::from_value(params).map_err(|error| format!("{command}: {error}: from_ms and to_ms are required"))?; // command boundary: the caller's params arrive as JSON over IPC
                let window = asked.window(command)?;
                let read = store().write().read(window, EpochMs::now().millis());
                CommandResult::json(&read)
            }
            "vitals/compare" => {
                let asked: CompareParams = serde_json::from_value(params).map_err(|error| format!("{command}: {error}: before and after, each {{from_ms, to_ms}}, are required"))?; // command boundary: the caller's params arrive as JSON over IPC
                let (before, after) = (asked.before.window(command)?, asked.after.window(command)?);
                let now = EpochMs::now().millis();
                let mut store = store().write();
                let (before, after) = (store.read(before, now), store.read(after, now));
                CommandResult::json(&compare(before, after))
            }
            other => Err(format!("vitals_account: unknown command '{other}': try 'vitals/window' or 'vitals/compare'")),
        }
    }

    fn command_schemas(&self) -> Vec<CommandSchema> {
        vec![
            CommandSchema {
                name: "vitals/window",
                description: "The node's account of a window [from_ms, to_ms): completions, residents, occupancy, turns unfinished at each edge, turn/prefill/decode spreads, prompt, reused, fresh and generated tokens, swaps, divergences, rewritten tokens and inflations, with how much of the window the account covers",
                params: vec![
                    ParamSchema { name: "from_ms", param_type: "number", required: true, description: "window start, ms since the epoch (inclusive)" },
                    ParamSchema { name: "to_ms", param_type: "number", required: true, description: "window end, ms since the epoch (exclusive)" },
                ],
            },
            CommandSchema {
                name: "vitals/compare",
                description: "Two windows' accounts side by side, before and after a change, with every way they differ in what ran: residents, length, coverage, turns running at the edges",
                params: vec![
                    ParamSchema { name: "before", param_type: "object", required: true, description: "{from_ms, to_ms} of the baseline window" },
                    ParamSchema { name: "after", param_type: "object", required: true, description: "{from_ms, to_ms} of the window after the change" },
                ],
            },
        ]
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
