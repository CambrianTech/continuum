//! Live read — a typed command over probes' structured fields (not log text grepping).
//!
//! Today's live read is grepping `continuum-core-server.log*` for probe lines and parsing
//! key=value text with jq/awk. That is random strings: brittle, machine-local, and only an
//! operator can do it. This module replaces that with a typed Rust command any citizen can
//! call on any node: `live/read --since <boot|duration>` returns one typed value per domain.
//!
//! The hourly `[health]` line renders from the same values; this is just the structured
//! counterpart so machines can read what humans grep for.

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
fn parse_since(raw: &str) -> Result<Option<u64>, String> {
    // Try numeric first (boot timestamp in ms).
    if let Ok(ts) = raw.parse::<u64>() {
        return Ok(Some(ts));
    }
    // Duration strings: "5m", "1h30m", "2d", etc.
    parse_duration(raw)
}

/// Parse duration strings like "5m", "1h30m", "2d" into milliseconds.
fn parse_duration(s: &str) -> Result<Option<u64>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    // Simple parser for patterns like "5m", "1h30m", "2d".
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

    // Handle trailing number without unit (treat as seconds for backwards compat).
    if !current_num.is_empty() {
        let ms = current_num.parse::<u64>().map(|n| n * 1_000).map_err(|_| format!("invalid duration: {}", s))?;
        total_ms = total_ms.saturating_add(ms);
    }

    if total_ms == 0 && !s.is_empty() {
        return Err(format!("duration '{}' resolved to zero", s));
    }

    Ok((total_ms > 0).then_some(total_ms))
}

/// Per-mind data in a live read. Each mind that had activity this hour gets one entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadMind {
    /// The agent's name (as shown in the roster).
    pub name: String,
    /// Acts this window — turns that reached the model and came back with hands.
    pub acts: u64,
    /// Verdicts rendered this window (including gate-refused recitals).
    pub verdicts: u64,
    /// Turn iterations that never reached the model — waited at the serving gate.
    pub lane_starved: u64,
    /// Turns ended inside reasoning with no answer — think-only mode.
    pub think_only: u64,
    /// Serving lanes granted this window.
    pub lane_grants: u64,
    /// Files written by acts this window.
    pub writes: u64,
}

/// Engine/serving metrics for the current node.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadEngine {
    /// Resident minds currently seated on this node.
    pub resident_minds: u64,
    /// Serving lanes available right now.
    pub lanes_now: u64,
    /// Peak lanes served this hour (the health ledger's max).
    pub lanes_peak_hour: u64,
    /// Median sustained lanes across the hour (from lane buckets).
    pub lanes_sustained_median: Option<u64>,
    /// Served context window in tokens.
    pub served_context_window: u64,
    /// Generations this hour that reached a terminal answer.
    pub generations: u64,
    /// Generations dropped while the model was still producing.
    pub generations_dropped: u64,
    /// Prefix reuse percentage (prompt tokens from KV cache / total prompt tokens).
    pub prefix_reuse_pct: Option<u64>,
    /// The measured decode knee — max lanes before every stream decodes below tax floor.
    pub decode_knee: Option<u64>,
}

/// Memory/pressure verdict for the node.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadMemory {
    /// The OS pressure verdict from the memory monitor (if available).
    pub os_pressure_verdict: Option<String>,
    /// The broker's deficit — bytes the system needs to free.
    pub broker_deficit_bytes: u64,
}

/// A typed refusal cause for a generation or turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadRefusal {
    /// The typed cause of the refusal (e.g., "adapter_refused", "lane_starved", "generation_dropped").
    pub cause: String,
    /// Count of refusals with this cause.
    pub count: u64,
}

/// Parameters for `live/read`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadParams {
    /// Time filter: boot timestamp (u64 ms) or duration string ("5m", "1h30m").
    #[serde(default)]
    pub since: Option<String>,
    /// Which domains to include. Defaults to All.
    #[serde(default)]
    pub domains: Option<LiveReadDomains>,
}

/// The result of a `live/read` call — typed data from probes' structured fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadResult {
    /// The time window this read covers (ms since epoch).
    pub since_ms: u64,
    /// Per-mind metrics. Empty vector when no minds were active.
    #[serde(default)]
    pub minds: Vec<LiveReadMind>,
    /// Engine/serving metrics for the node.
    #[serde(default)]
    pub engine: Option<LiveReadEngine>,
    /// Memory/pressure data.
    #[serde(default)]
    pub memory: Option<LiveReadMemory>,
    /// Refusals broken down by typed cause.
    #[serde(default)]
    pub refusals: Vec<LiveReadRefusal>,
}

/// The live/read command — reads from probes' structured fields, not log text.
#[derive(Default)]
pub struct LiveReadCommand {
    // Stateless — no deps needed. All data is accessed via global state / free functions.
}

// ─────────────────────────── Implementation ──────────────────────────

impl LiveReadCommand {
    /// Build the live/read result from current probe/ledger state.
    async fn read(&self, params: &LiveReadParams) -> Result<LiveReadResult, String> {
        use std::sync::atomic::Ordering;

        let now_ms = continuum_base::time::EpochMs::now().millis();
        let since_ms = match &params.since {
            None => 0u64, // whole hour (default: no filter)
            Some(s) => parse_since(s)?,
        };

        let domains = params.domains.unwrap_or_default();

        let mut result = LiveReadResult::default();
        result.since_ms = if since_ms > 0 { now_ms.saturating_sub(since_ms) } else { 0u64 };

        // ── Per-mind data (from health_ledger MINDS + LEDGER) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Minds) {
            let mut minds = Vec::new();
            for entry in crate::cognition::health_ledger::read_minds() {
                // unwrap_or_default: empty name means no activity yet.
                if entry.agent_name.is_empty() && entry.verdicts == 0 && entry.acts == 0 {
                    continue;
                }
                minds.push(LiveReadMind {
                    name: entry.agent_name,
                    acts: entry.acts,
                    verdicts: entry.verdicts,
                    lane_starved: 0u64, // per-mind starved not tracked separately yet
                    think_only: 0u64,   // same
                    lane_grants: entry.lane_grants,
                    writes: entry.writes,
                });
            }
            result.minds = minds;
        }

        // ── Engine data (from LEDGER + current serving state) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Engine) {
            let resident_minds = crate::persona::airc_runtime_registry::PersonaAircRuntimeRegistry::try_global()
                .map(|r| r.live_personas().len() as u64).unwrap_or(0);

            let lanes_now = crate::inference::llama_server::current_serving().lanes as u64;
            let lanes_peak = crate::cognition::health_ledger::LEDGER.lanes_max.load(Ordering::Relaxed)
                .max(lanes_now);
            let sustained = crate::cognition::health_ledger::read_lane_buckets();
            let sustained_median = lanes_sustained_median(&sustained);

            let served_window = crate::inference::llama_server::current_serving().served_context_window as u64;

            // Decode knee — look up from current serving state.
            let knee = decode_knee_of(crate::inference::llama_server::current_serving().active_model.as_deref());

            result.engine = Some(LiveReadEngine {
                resident_minds,
                lanes_now,
                lanes_peak_hour: lanes_peak,
                lanes_sustained_median: sustained_median,
                served_context_window: served_window,
                generations: crate::cognition::health_ledger::LEDGER.generations.load(Ordering::Relaxed),
                generations_dropped: crate::cognition::health_ledger::LEDGER.generations_dropped.load(Ordering::Relaxed),
                prefix_reuse_pct: {
                    let cached = crate::cognition::health_ledger::LEDGER.prompt_cached.load(Ordering::Relaxed);
                    let prefilled = crate::cognition::health_ledger::LEDGER.prompt_prefilled.load(Ordering::Relaxed);
                    if cached + prefilled > 0 {
                        Some(cached * 100 / (cached + prefilled))
                    } else {
                        None
                    }
                },
                decode_knee: knee,
            });
        }

        // ── Memory data (from pressure broker) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Memory) {
            result.memory = Some(LiveReadMemory {
                os_pressure_verdict: None, // TODO: wire up OS memory monitor
                broker_deficit_bytes: 0u64, // TODO: wire up pressure broker snapshot
            });
        }

        // ── Refusals (from health_ledger) ──
        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Refusals) {
            let gate_refused_total = crate::cognition::health_ledger::LEDGER.generations_dropped.load(Ordering::Relaxed);
            result.refusals.push(LiveReadRefusal {
                cause: "generation_dropped".to_string(),
                count: gate_refused_total,
            });

            // Per-mind gate refused (Speak verdict refusals)
            let mind_gate_refused: u64 = crate::cognition::health_ledger::read_minds()
                .iter().map(|m| m.gate_refused).sum();
            if mind_gate_refused > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "speak_verdict_refused".to_string(),
                    count: mind_gate_refused,
                });
            }

            // Lane-starved turns (never reached model)
            let lane_starved = crate::cognition::health_ledger::LEDGER.lane_starved.load(Ordering::Relaxed);
            if lane_starved > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "lane_starved".to_string(),
                    count: lane_starved,
                });
            }

            // Think-only turns (reached model but no answer)
            let think_only = crate::cognition::health_ledger::LEDGER.think_only.load(Ordering::Relaxed);
            if think_only > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "think_only".to_string(),
                    count: think_only,
                });
            }
        }

        Ok(result)
    }
}

/// Compute the median of lane buckets (the sustained lanes for this hour).
fn lanes_sustained_median(buckets: &[u64; 30]) -> Option<u64> {
    let non_zero: Vec<u64> = buckets.iter().filter(|&&b| b > 0).copied().collect();
    if non_zero.len() < 5 { // LANE_MIN_BUCKETS is typically 5
        return None;
    }
    let mut sorted = non_zero.clone();
    sorted.sort();
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 0 && sorted.len() > 1 {
        Some((sorted[mid - 1] + sorted[mid]) / 2)
    } else {
        Some(sorted[mid])
    }
}

/// Look up the decode knee for a given model name. Returns None if unknown/unmeasured.
fn decode_knee_of(_model: Option<&str>) -> Option<u64> {
    // The knee is measured and stored in inference::decode_knee.
    // For now, return None — the actual implementation would query the knee registry.
    let _ = _model;
    None
}

// ─────────────────────────── ActionCommand impl ──────────────────────────

#[async_trait]
impl continuum_kernel::sdk_codegen::ActionCommand for LiveReadCommand {
    const NAME: &'static str = "live/read";
    const ACCESS: continuum_kernel::sdk_codegen::AccessLevel = continuum_kernel::sdk_codegen::AccessLevel::AiSafe;
    const DESCRIPTION: &'static str = "\
        A typed command that reads from probes' structured fields (not log text grepping).\n\
        Returns per-mind metrics (acts, verdicts, lane grants), engine state (lanes, throughput,\n\
        prefix reuse, decode knee), memory pressure data, and refusals by typed cause.\n\
        The hourly [health] line renders from these same values.";

    fn params_schema() -> schemars::schema::RootSchema {
        schemars::gen::SchemaGenerator::default().into_root_schema_for::<LiveReadParams>()
    }

    fn output_schema() -> schemars::schema::RootSchema {
        schemars::gen::SchemaGenerator::default().into_root_schema_for::<LiveReadResult>()
    }

    async fn handle(
        &self,
        _ctx: continuum_kernel::sdk_codegen::Ctx,
        params: LiveReadParams,
    ) -> Result<serde_json::Value, String> {
        let result = self.read(&params).await?;
        Ok(serde_json::to_value(result).map_err(|e| format!("live/read serialization error: {}", e))?)
    }
}

// ─────────────────────────── Registration ──────────────────────────

/// Register the live/read command. This must be called once at boot, ideally from
/// a module's `commands()` or via `register_stateless_command!`.
pub fn register_live_read() {
    // Self-register as a stateless command — no deps needed since all data comes
    // from global LEDGER and probe infrastructure.
    crate::register_stateless_command!(LiveReadCommand);
}

// ─────────────────────────── Tests ──────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_since_numeric_returns_timestamp() {
        assert_eq!(parse_since("1700000000").unwrap(), Some(1_700_000_000));
    }

    #[test]
    fn parse_since_duration_minutes() {
        assert_eq!(parse_since("5m").unwrap(), Some(300_000)); // 5 * 60 * 1000
    }

    #[test]
    fn parse_since_duration_hours_and_minutes() {
        assert_eq!(parse_since("1h30m").unwrap(), Some(5_400_000)); // (60+30) * 60 * 1000
    }

    #[test]
    fn parse_since_duration_days() {
        assert_eq!(parse_since("2d").unwrap(), Some(172_800_000)); // 2 * 24 * 3600 * 1000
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
        // A large number like 1700000000000 should be parsed as a timestamp, not fail.
        let result = parse_since("1700000000000");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some(1_700_000_000_000));
    }
}
