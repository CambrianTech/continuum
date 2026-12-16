//! `sage/observe`: how closely one of the node's parts is watched (SAGE's inherited, switchable observation). `timing`
//! adds a probe line per input it handles; `kernels` also profiles, one kernel at a time, the device work a part runs
//! (the engine's timed steps, `persona.engine`): slower than production, so it is switched on to explain a step and
//! switched off after.

use async_trait::async_trait;
use continuum_sage::component::{observe_node_part, Observe};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sdk_codegen::{AccessLevel, ActionCommand, Category, CommandError, Ctx, NextMoves, NoMove, Refusal, RefusalCause};

/// How closely the part is watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/sage/ObserveLevel.ts")]
pub enum ObserveLevel {
    Off,
    Timing,
    Kernels,
}

impl From<ObserveLevel> for Observe {
    fn from(level: ObserveLevel) -> Self {
        match level {
            ObserveLevel::Off => Observe::Off,
            ObserveLevel::Timing => Observe::Timing,
            ObserveLevel::Kernels => Observe::Kernels,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/sage/SageObserveParams.ts")]
pub struct SageObserveParams {
    /// The part's name, as `sage/profile` lists it, or `persona.engine` for the engine's steps.
    pub part: String,
    pub level: ObserveLevel,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/sage/SageObserveResult.ts")]
pub struct SageObserveResult {
    pub part: String,
    pub level: ObserveLevel,
}

/// Why the switch was not set.
#[derive(Debug, thiserror::Error)]
pub enum ObserveRefusal {
    #[error("the observe switch of {part} has another writer on the node's bus; that writer sets it")]
    SwitchHeld { part: String },
}

impl RefusalCause for ObserveRefusal {
    fn category(&self) -> Category {
        Category::Denied
    }
}

#[derive(Default)]
pub struct SageObserve;

#[async_trait]
impl ActionCommand for SageObserve {
    const EFFECT: continuum_base::tool_effect::ToolEffect = continuum_base::tool_effect::ToolEffect::Changes;
    const NAME: &'static str = "sage/observe";
    // An operator diagnostic over the node's parts, never her tool surface.
    const NATIVE: bool = false;
    const ACCESS: AccessLevel = AccessLevel::Privileged;
    const DESCRIPTION: &'static str = "Set how closely one of the node's parts is watched: off, timing (a probe line per input it handles), or kernels (also its device work profiled one kernel at a time, e.g. part persona.engine: its steps just after a bind say each op's device time as persona.engine.step_op). Kernels slows that work; set it off after.";
    type Params = SageObserveParams;
    type Output = SageObserveResult;

    async fn run(&self, _ctx: &Ctx, p: Self::Params) -> Result<Self::Output, CommandError> {
        match observe_node_part(&p.part, p.level.into()) {
            Ok(()) => Ok(SageObserveResult { part: p.part, level: p.level }),
            Err(_taken) => Err(CommandError::Refused(std::sync::Arc::new(Refusal::new(ObserveRefusal::SwitchHeld { part: p.part }, NextMoves::None(NoMove::AwaitsAnother))))),
        }
    }
}

crate::register_stateless_command!(SageObserve);
