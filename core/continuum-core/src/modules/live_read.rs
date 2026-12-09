//! Live read — a typed command over probes' structured fields (not log text grepping).

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Which data domains to include in the live/read response.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub enum LiveReadDomains {
    #[default]
    All,
    /// Only per-mind metrics (acts, lane grants, verdicts).
    Minds,
    /// Only engine/serving metrics (lanes, throughput, restores).
    Engine,
    /// Only memory/pressure data.
    Memory,
    /// Only refusal reasons by typed cause.
    Refusals,
}

/// Parse a `--since` value: either a boot timestamp (u64 ms since epoch) or a duration string.
/// Parse a `--since` value: either a boot timestamp (u64 ms since epoch) or a duration string.
fn parse_since(raw: &str) -> Result<Option<SinceMode>, String> {
    if let Ok(ts) = raw.parse::<u64>() {
        return Ok(Some(SinceMode::BootTimestamp(ts)));
    }
    match parse_duration(raw)? {
        Some(ms) => Ok(Some(SinceMode::DurationMs(ms))),
        None => Ok(None),
    }
}

/// Boot timestamp (absolute ms since epoch) or duration in milliseconds.
#[derive(Clone, Copy)]
enum SinceMode {
    BootTimestamp(u64),
    DurationMs(u64),
}


/// Parse duration strings like "5m", "1h30m", "2d" into milliseconds.
fn parse_duration(s: &str) -> Result<Option<u64>, String> {
    let s = s.trim();
    if s.is_empty() { return Ok(None); }
    let mut total_ms: u64 = 0;
    let mut current_num: String = String::new();
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            current_num.push(c);
        } else if !current_num.is_empty() {
            let ms = match c {
                's' => current_num.parse::<u64>().map(|n| n * 1_000).map_err(|_| format!("invalid duration: {}", s))?,
                'm' => current_num.parse::<u64>().map(|n| n * 60_000).map_err(|_| format!("invalid duration: {}", s))?,
                'h' => current_num.parse::<u64>().map(|n| n * 3_600_000).map_err(|_| format!("invalid duration: {}", s))?,
                'd' => current_num.parse::<u64>().map(|n| n * 86_400_000).map_err(|_| format!("invalid duration: {}", s))?,
                _ => return Err(format!("unknown duration unit '{}' in '{}'", c, s)),
            };
            total_ms = total_ms.saturating_add(ms);
            current_num.clear();
        } else {
            return Err(format!("unexpected character '{}' in duration '{}'", c, s));
        }
    }

    if !current_num.is_empty() {
        let ms = current_num.parse::<u64>().map(|n| n * 1_000).map_err(|_| format!("invalid duration: {}", s))?;
        total_ms = total_ms.saturating_add(ms);
    }

    if total_ms == 0 && !s.is_empty() {
        return Err(format!("duration '{}' resolved to zero", s));
    }
    Ok((total_ms > 0).then_some(total_ms))
}

/// Per-mind data in a live read.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadMind {
    pub name: String,
    pub acts: u64,
    pub verdicts: u64,
    pub lane_grants: u64,
    pub writes: u64,
}

/// Engine/serving metrics for the current node.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadEngine {
    pub resident_minds: u64,
    pub lanes_now: u64,
    pub lanes_peak_hour: u64,
    pub lanes_sustained_median: Option<u64>,
    pub served_context_window: u64,
    pub generations: u64,
    pub generations_dropped: u64,
    pub prefix_reuse_pct: Option<u64>,
}

/// Memory/pressure verdict for the node.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadMemory {
    pub os_pressure_verdict: Option<String>,
    pub broker_deficit_bytes: u64,
}

/// A typed refusal cause for a generation or turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadRefusal {
    pub cause: String,
    pub count: u64,
}

/// Parameters for `live/read`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadParams {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub domains: Option<LiveReadDomains>,
}

/// The result of a `live/read` call.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadResult {
    /// The time window this read covers (ms since epoch).
    pub since_ms: u64,
    #[serde(default)]
    pub minds: Vec<LiveReadMind>,
    #[serde(default)]
    pub engine: Option<LiveReadEngine>,
    #[serde(default)]
    pub memory: Option<LiveReadMemory>,
    #[serde(default)]
    pub refusals: Vec<LiveReadRefusal>,
}

/// The live/read command — reads from probes' structured fields, not log text.
#[derive(Default)]
pub struct LiveReadCommand {
    // Stateless.
}

// ─────────────────────────── Implementation ──────────────────────────

impl LiveReadCommand {
    async fn read(&self, params: &LiveReadParams) -> Result<LiveReadResult, String> {
        use std::sync::atomic::Ordering;

        let now_ms = continuum_base::time::EpochMs::now().millis();

        // Compute window_start from the since value.
        let window_start_ms: u64 = match &params.since {
            None => 0u64,
            Some(s) => match parse_since(s) {
                Ok(Some(SinceMode::BootTimestamp(ts))) => ts,     // use timestamp directly
                Ok(Some(SinceMode::DurationMs(ms))) => now_ms.saturating_sub(ms),
                _ => 0u64, // fallback to all time on parse failure / None
            },
        };

        let domains: LiveReadDomains = params.domains.clone().unwrap_or_default();
        let mut result = LiveReadResult::default();
        result.since_ms = window_start_ms;

        // ── Per-mind data (from health_ledger MINDS + LEDGER) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Minds) {
            let mut minds = Vec::new();
            for (_uuid, entry) in continuum_vitals::health_ledger::read_minds_snapshot() {
                if entry.agent_name.is_empty() && entry.verdicts == 0 && entry.acts == 0 {
                    continue;
                }
                minds.push(LiveReadMind {
                    name: entry.agent_name,
                    acts: entry.acts,
                    verdicts: entry.verdicts,
                    lane_grants: entry.lane_grants,
                    writes: entry.writes,
                });
            }
            result.minds = minds;
        }

        // ── Engine data (from LEDGER + current serving state) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Engine) {
            let resident_minds = continuum_core::persona::airc_runtime_registry::PersonaAircRuntimeRegistry::try_global()
                .map(|r| r.live_personas().len() as u64).unwrap_or(0);

            let lanes_now = continuum_core::inference::llama_server::current_serving().lanes as u64;
            let lanes_peak = continuum_vitals::health_ledger::LEDGER.lanes_max.load(Ordering::Relaxed)
                .max(lanes_now);
            // Use public accessor for bucket array.
            let sustained = continuum_vitals::health_ledger::lanes_sustained_of(
                &continuum_vitals::health_ledger::read_lane_buckets(),
            );

            let served_window = continuum_core::inference::llama_server::current_serving().served_context_window as u64;

            result.engine = Some(LiveReadEngine {
                resident_minds,
                lanes_now,
                lanes_peak_hour: lanes_peak,
                lanes_sustained_median: sustained,
                served_context_window: served_window,
                generations: continuum_vitals::health_ledger::LEDGER.generations.load(Ordering::Relaxed),
                generations_dropped: continuum_vitals::health_ledger::LEDGER.generations_dropped.load(Ordering::Relaxed),
                prefix_reuse_pct: {
                    let cached = continuum_vitals::health_ledger::LEDGER.prompt_cached.load(Ordering::Relaxed);
                    let prefilled = continuum_vitals::health_ledger::LEDGER.prompt_prefilled.load(Ordering::Relaxed);
                    if cached + prefilled > 0 {
                        Some(cached * 100 / (cached + prefilled))
                    } else { None }
                },
            });
        }

        // ── Memory data ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Memory) {
            result.memory = Some(LiveReadMemory {
                os_pressure_verdict: None,
                broker_deficit_bytes: 0u64,
            });
        }

        // ── Refusals (from health_ledger) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Refusals) {
            let gate_refused_total = continuum_vitals::health_ledger::LEDGER.generations_dropped.load(Ordering::Relaxed);
            result.refusals.push(LiveReadRefusal {
                cause: "generation_dropped".to_string(),
                count: gate_refused_total,
            });

            let mind_gate_refused: u64 = continuum_vitals::health_ledger::read_minds_snapshot()
                .iter().map(|(_, m)| m.gate_refused).sum();
            if mind_gate_refused > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "speak_verdict_refused".to_string(),
                    count: mind_gate_refused,
                });
            }

            let lane_starved = continuum_vitals::health_ledger::LEDGER.lane_starved.load(Ordering::Relaxed);
            if lane_starved > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "lane_starved".to_string(),
                    count: lane_starved,
                });
            }
        }

        Ok(result)
    }
}

// ─────────────────────────── ActionCommand impl ──────────────────────────

#[async_trait]
impl continuum_kernel::sdk_codegen::ActionCommand for LiveReadCommand {
    const NAME: &'static str = "live/read";
    const ACCESS: continuum_kernel::sdk_codegen::AccessLevel = continuum_kernel::sdk_codegen::AccessLevel::AiSafe;
    const DESCRIPTION: &'static str = "\
        A typed command that reads from probes' structured fields (not log text grepping).\n\
        Returns per-mind metrics, engine state (lanes, throughput, prefix reuse), and refusals.";

    type Params = LiveReadParams;
    type Output = LiveReadResult;

    async fn run(
        &self,
        ctx: &continuum_kernel::sdk_codegen::Ctx,
        params: Self::Params,
    ) -> Result<Self::Output, continuum_kernel::sdk_codegen::CommandError> {
                self.read(&params).await.map_err(|e| continuum_kernel::sdk_codegen::CommandError::Invalid(e))
    }
}

// ─────────────────────────── Registration ──────────────────────────

/// Register the live/read command. Call once at boot from a module's `commands()`.
pub fn register_live_read() {
    crate::register_stateless_command!(LiveReadCommand);
}

// ─────────────────────────── Tests ──────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_since_numeric_returns_timestamp() {
        assert_eq!(parse_since("1700000000").unwrap(), Some(SinceMode::BootTimestamp(1_700_000_000)));
    }

    #[test]
    fn parse_since_duration_minutes() {
        assert_eq!(parse_since("5m").unwrap(), Some(SinceMode::DurationMs(300_000)));
    }

    #[test]
    fn parse_since_duration_hours_and_minutes() {
        assert_eq!(parse_since("1h30m").unwrap(), Some(SinceMode::DurationMs(5_400_000)));
    }

    #[test]
    fn parse_since_duration_days() {
        assert_eq!(parse_since("2d").unwrap(), Some(SinceMode::DurationMs(172_800_000)));
    }

    #[test]
    fn parse_since_empty_returns_none() {
        assert_eq!(parse_since("").unwrap(), None);
    }

    #[test]
    fn parse_duration_invalid_unit_fails() {
        assert!(parse_since("5x").is_err());
    }

    #[test]
    fn parse_since_zero_duration_fails() {
        assert!(parse_since("0m").is_err());
    }

    #[test]
    fn parse_since_large_number_is_timestamp_not_duration() {
        let result = parse_since("1700000000000");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some(SinceMode::BootTimestamp(1_700_000_000_000)));
    }
}
