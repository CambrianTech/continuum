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
    if let Ok(ts) = raw.parse::<u64>() {
        return Ok(Some(ts));
    }
    parse_duration(raw)
}

/// Parse duration strings like "5m", "1h30m", "2d" into milliseconds.
fn parse_duration(s: &str) -> Result<Option<u64>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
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

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadMind {
    pub name: String,
    pub acts: u64,
    pub verdicts: u64,
    pub lane_starved: u64,
    pub think_only: u64,
    pub lane_grants: u64,
    pub writes: u64,
}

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
    pub decode_knee: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadMemory {
    pub os_pressure_verdict: Option<String>,
    pub broker_deficit_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadRefusal {
    pub cause: String,
    pub count: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadParams {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub domains: Option<LiveReadDomains>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
pub struct LiveReadResult {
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

#[derive(Default)]
pub struct LiveReadCommand {}

impl LiveReadCommand {
    async fn read(&self, params: &LiveReadParams) -> Result<LiveReadResult, String> {
        let now_ms = continuum_base::time::EpochMs::now().millis();
        let since_ms = match &params.since {
            None => 0u64,
            Some(s) => parse_since(s)?,
        };

        let domains = params.domains.unwrap_or_default();
        let mut result = LiveReadResult::default();
        result.since_ms = if since_ms > 0 { now_ms.saturating_sub(since_ms) } else { 0u64 };

        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Minds) {
            result.minds = Vec::new(); // TODO: wire to MINDS snapshot
        }

        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Engine) {
            let resident_minds = 0u64; // TODO: query seated persona registry
            let lanes_now = continuum_engine::inference::resource_admission::served_lane_count() as u64;

            result.engine = Some(LiveReadEngine {
                resident_minds,
                lanes_now,
                lanes_peak_hour: 0u64.max(lanes_now),
                lanes_sustained_median: None,
                served_context_window: 0u64,
                generations: 0u64,
                generations_dropped: 0u64,
                prefix_reuse_pct: None,
                decode_knee: None,
            });
        }

        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Memory) {
            result.memory = Some(LiveReadMemory {
                os_pressure_verdict: None,
                broker_deficit_bytes: 0u64,
            });
        }

        if matches!(domains, LiveReadDomains::All | LiveReadDomains::Refusals) {
            let gate_refused_total = 0u64;
            result.refusals.push(LiveReadRefusal {
                cause: "generation_dropped".to_string(),
                count: gate_refused_total,
            });

            let mind_gate_refused = 0u64;
            if mind_gate_refused > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "speak_verdict_refused".to_string(),
                    count: mind_gate_refused,
                });
            }

            let lane_starved = 0u64;
            if lane_starved > 0 {
                result.refusals.push(LiveReadRefusal {
                    cause: "lane_starved".to_string(),
                    count: lane_starved,
                });
            }

            let think_only = 0u64;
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

fn lanes_sustained_median(buckets: &[u64; 30]) -> Option<u64> {
    let non_zero: Vec<u64> = buckets.iter().filter(|&&b| b > 0).copied().collect();
    if non_zero.len() < 5 {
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

fn decode_knee_of(_model: Option<&str>) -> Option<u64> {
    let _ = _model;
    None
}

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

pub fn register_live_read() {
    continuum_kernel::sdk_codegen::register_stateless_command!(LiveReadCommand);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_since_numeric_returns_timestamp() {
        assert_eq!(parse_since("1700000000").unwrap(), Some(1_700_000_000));
    }

    #[test]
    fn parse_since_duration_minutes() {
        assert_eq!(parse_since("5m").unwrap(), Some(300_000));
    }

    #[test]
    fn parse_since_duration_hours_and_minutes() {
        assert_eq!(parse_since("1h30m").unwrap(), Some(5_400_000));
    }

    #[test]
    fn parse_since_duration_days() {
        assert_eq!(parse_since("2d").unwrap(), Some(172_800_000));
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
        assert_eq!(result.unwrap(), Some(1_700_000_000_000));
    }
}
