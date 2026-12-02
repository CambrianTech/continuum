//! What a stop says it did: each module's drain, save and join, and the custody each stop participant left.

use super::*;

/// What one module did when the node was told to stop.
///
/// Three phases, in the order the runtime broadcasts them, each with its own outcome —
/// because they fail differently and a caller that only learns "shutdown finished" cannot
/// tell a clean stop from one that abandoned a half-written turn.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/ModuleStopOutcome.ts"
)]
pub enum ModuleStopOutcome {
    /// Drained, saved and joined within the bound.
    Clean,
    /// `save_state` did not finish inside its bound. THE STATE IS UNKNOWN, not merely
    /// old: the write may have been half-applied. This is the case a caller must not
    /// report as success.
    SaveTimedOut,
    /// `save_state` returned an error and said why.
    SaveFailed { error: String },
    /// Saved, but `shutdown` did not return inside its bound. Its final flush is
    /// unconfirmed, so the receipt cannot claim durable state.
    JoinTimedOut,
    /// `shutdown` returned an error after a successful save.
    JoinFailed { error: String },
    /// Its `initialize` never returned (it was degraded at boot and still is), so it holds no
    /// loaded state and was neither drained nor saved: a save could overwrite good durable state
    /// with an uninitialized module's.
    NeverInitialized,
}

impl ModuleStopOutcome {
    /// Did EVERY phase this module ran complete? The only outcome that can support a
    /// durability claim.
    ///
    /// An earlier version answered `true` for `JoinTimedOut` and `JoinFailed`, on the
    /// reasoning that a module which saved and then failed to let go is untidy rather
    /// than lossy. **That was wrong, and the trait's own contract says so:** `shutdown`
    /// is documented as "release resources, FLUSH BUFFERS", and the logger's
    /// implementation is literally `flush_all`. A module whose join failed is a module
    /// whose final flush may not have happened, so its last writes are exactly as gone as
    /// a failed save's. Found by Astra, who read the contract I had written and I had not.
    ///
    /// The phase distinction is still carried in the variant, because it tells a reader
    /// WHERE the stop broke. It just cannot decide whether the state is on disk.
    pub fn completed(&self) -> bool {
        matches!(self, ModuleStopOutcome::Clean)
    }
}

/// What the DRAIN phase achieved, kept separate from the save/join outcome.
///
/// These were one enum and it lost information: an incomplete drain followed by a join
/// timeout produced `JoinTimedOut`, the drain result was discarded, and the module then
/// reported its state durable — a save taken mid-turn, described as clean. They are
/// orthogonal facts about the same module and neither may overwrite the other.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/DrainOutcome.ts"
)]
pub enum DrainOutcome {
    /// Nothing was in flight when the module stopped taking work.
    Drained,
    /// The bound expired with work outstanding, so whatever was saved next is a snapshot
    /// taken mid-turn.
    Incomplete { in_flight: u32 },
    /// `drain` itself errored or timed out. How much was in flight is UNKNOWN — which is
    /// why this is not `Incomplete { in_flight: 0 }`, a number nobody measured.
    Unknown { reason: String },
}

impl DrainOutcome {
    /// Did the module stop taking work with nothing outstanding? Anything else means the
    /// save that followed may be torn.
    pub fn is_quiet(&self) -> bool {
        matches!(self, DrainOutcome::Drained)
    }
}

/// One module's line in the receipt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/ModuleStop.ts"
)]
pub struct ModuleStop {
    pub module: String,
    pub drain: DrainOutcome,
    pub outcome: ModuleStopOutcome,
    #[ts(type = "number")]
    pub ms: u64,
}

impl ModuleStop {
    /// Did this module's state reach disk INTACT? Both halves must hold: every phase
    /// completed, AND the module was quiet when its state was taken.
    ///
    /// A save that succeeded over a still-running turn wrote something — it just did not
    /// write a consistent something. A join that failed may have skipped the flush that
    /// puts the save on disk. Either way the answer is no, and reporting either as
    /// durable is the failure this whole receipt exists to prevent.
    pub fn state_is_durable(&self) -> bool {
        self.outcome.completed() && self.drain.is_quiet()
    }
}

/// WHAT ACTUALLY HAPPENED when the node stopped.
///
/// `Runtime::shutdown` used to return `()`. It logged non-ok modules to the core's own
/// log and told the caller nothing, so `continuum stop` printed a success line and exited
/// 0 whether every module had saved or none had. A stop whose result only exists in the
/// log of the process that just exited is not a result anybody can act on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/ShutdownReceipt.ts"
)]
pub struct ShutdownReceipt {
    pub modules: Vec<ModuleStop>,
    #[ts(type = "number")]
    pub total_ms: u64,
    // What each stop-settle participant left in custody, per process it covers.
    pub custody: Vec<SettledCustody>,
}

/// What a stop-settle participant left in custody at ONE endpoint: the participant, the endpoint,
/// the exact process incarnation its outcome was sealed against (absent when it could not be
/// bound), and the state. Bound to that incarnation, so a receipt can never authorize ending
/// another process (a reused pid, a replaced engine); only a bound `Saved` lets a stop end one.
/// An unbound `Retained` still makes the stop not durable.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/SettledCustody.ts"
)]
pub struct SettledCustody {
    pub participant: String,
    pub endpoint: String,
    pub process: Option<SettledProcess>,
    pub state: CustodyState,
}

/// What one stop participant reports holding at one endpoint. The kernel stamps the participant's
/// own name on it (`SettleBeforeStop::name`), so no participant spells its identity twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldCustody {
    pub endpoint: String,
    pub process: Option<SettledProcess>,
    pub state: CustodyState,
}

impl HeldCustody {
    /// As settled by the participant named `participant`.
    pub fn settled_by(self, participant: &'static str) -> SettledCustody {
        SettledCustody { participant: participant.to_owned(), endpoint: self.endpoint, process: self.process, state: self.state }
    }
}

/// One process incarnation: its pid and OS start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/SettledProcess.ts"
)]
pub struct SettledProcess {
    #[ts(type = "number")]
    pub pid: u32,
    #[ts(type = "number")]
    pub started_s: u64,
}

/// What a participant's process holds after the settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, ts_rs::TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/CustodyState.ts"
)]
pub enum CustodyState {
    /// Every resident it held was saved, each save confirmed (holding none is saved too).
    Saved,
    /// Not saved, or not proven saved (refused, failed, uncertain, no paging): the live process
    /// may keep the only copy, and ending it would lose that copy.
    Retained,
}

impl CustodyState {
    /// Whether ending the process loses nothing the participant was responsible for.
    pub fn ends_safely(self) -> bool {
        matches!(self, Self::Saved)
    }

    /// Two participants' custody of one process: retained by either is retained.
    pub fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Saved, Self::Saved) => Self::Saved,
            (Self::Retained, _) | (_, Self::Retained) => Self::Retained,
        }
    }
}

impl ShutdownReceipt {
    /// The custody the receipt records for exactly this process at this endpoint: every
    /// participant's entry for it, combined. `None` means no participant spoke for it, which
    /// authorizes nothing.
    pub fn custody_of(&self, endpoint: &str, pid: u32, started_s: u64) -> Option<CustodyState> {
        self.custody
            .iter()
            .filter(|c| c.endpoint == endpoint && c.process == Some(SettledProcess { pid, started_s }))
            .map(|c| c.state)
            .reduce(CustodyState::combine)
    }

    /// Modules whose durable state did NOT reach disk intact. Empty is the only value
    /// that justifies reporting a clean stop.
    pub fn unsaved(&self) -> Vec<&ModuleStop> {
        self.modules
            .iter()
            .filter(|m| !m.state_is_durable())
            .collect()
    }

    /// Every module drained, saved, and completed its final shutdown flush.
    pub fn state_is_durable(&self) -> bool {
        self.unsaved().is_empty() && self.retained().is_empty()
    }

    /// Processes whose custody a participant retained: state the stop did not prove saved and
    /// that only the live process still holds (CONTINUUM-ENGINE 4.9, I1; Codex on #6042).
    pub fn retained(&self) -> Vec<&SettledCustody> {
        self.custody.iter().filter(|c| !c.state.ends_safely()).collect()
    }

    /// One line a human can act on, without reading the process's log after it exited.
    pub fn summary(&self) -> String {
        let unsaved = self.unsaved();
        let retained = self.retained();
        if unsaved.is_empty() && retained.is_empty() {
            return format!(
                "{} modules stopped, all state durable, {}ms",
                self.modules.len(),
                self.total_ms
            );
        }
        let mut lines: Vec<String> = Vec::new();
        if !unsaved.is_empty() {
            let names: Vec<String> = unsaved
                .iter()
                .map(|m| format!("{} (drain {:?}, save {:?})", m.module, m.drain, m.outcome))
                .collect();
            lines.push(format!("{} of {} modules did NOT save: {}", unsaved.len(), self.modules.len(), names.join(", ")));
        }
        if !retained.is_empty() {
            let held: Vec<String> = retained
                .iter()
                .map(|c| match c.process {
                    Some(process) => format!("{} at {} (pid {})", c.participant, c.endpoint, process.pid),
                    None => format!("{} at {} (process unidentified)", c.participant, c.endpoint),
                })
                .collect();
            lines.push(format!("state NOT saved, still held only by the live process: {}", held.join(", ")));
        }
        lines.join("; ")
    }
}
