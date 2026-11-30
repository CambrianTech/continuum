//! `vitals/window`: a run's account of any window, read from the node's one account (OBSERVABILITY-AS-SUBSTRATE.md, "A
//! run's account"). The plan's rule 3 (exact 15-minute windows before and after a change) is this call, never a script
//! over probe text (Joel, 2026-11-30: "the hand calculation is the issue").

use std::any::Any;

use continuum_base::time::EpochMs;
use serde::Deserialize;
use serde_json::Value;

use crate::cognition::account::{store, Window};
use crate::runtime::{CommandResult, CommandSchema, ModuleConfig, ModulePriority, ParamSchema, ServiceModule};

/// The window asked for: both ends required, in milliseconds since the epoch (a caller's default, such as "the last
/// fifteen minutes", is resolved by the caller).
#[derive(Debug, Deserialize)]
struct WindowParams {
    from_ms: u64,
    to_ms: u64,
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
                let asked: WindowParams = serde_json::from_value(params).map_err(|error| format!("vitals/window: {error}: from_ms and to_ms are required"))?;
                let window = Window::new(asked.from_ms, asked.to_ms).ok_or_else(|| format!("vitals/window: [{}, {}) holds no time", asked.from_ms, asked.to_ms))?;
                let read = store().write().read(window, EpochMs::now().millis());
                CommandResult::json(&read)
            }
            other => Err(format!("vitals_account: unknown command '{other}': try 'vitals/window'")),
        }
    }

    fn command_schemas(&self) -> Vec<CommandSchema> {
        vec![CommandSchema {
            name: "vitals/window",
            description: "The node's account of a window [from_ms, to_ms): completions, residents, occupancy, turns unfinished at each edge, turn/prefill/decode spreads, prompt, reused, fresh and generated tokens, swaps, divergences, rewritten tokens and inflations, with how much of the window the account covers",
            params: vec![
                ParamSchema { name: "from_ms", param_type: "number", required: true, description: "window start, ms since the epoch (inclusive)" },
                ParamSchema { name: "to_ms", param_type: "number", required: true, description: "window end, ms since the epoch (exclusive)" },
            ],
        }]
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
