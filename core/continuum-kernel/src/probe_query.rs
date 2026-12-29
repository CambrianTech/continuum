//! `debug/probes/query` — read the HISTORICAL probe ledger off disk (#235).
//!
//! ## Why this exists
//!
//! `ProbeStreamModule` already serves `debug/probes/{open,next,close}`: a
//! handle-based subscriber on the **live in-process broadcast**. Nothing read the
//! **on-disk ledger** that [`JsonlProbeFileSink`] has been writing all along. So every
//! post-hoc question — *did she actually call that verb?*, *how many turns rendered a
//! zero budget?* — was answered by shelling out to `grep`/`jq` against
//! `~/.continuum/probes/continuum-probes.jsonl` and hand-rolling the class filter.
//!
//! That gap has a cost beyond ergonomics, and it is the reason this verb exists rather
//! than a shell alias. Per
//! [[a-citizen-saying-i-have-nothing-to-contribute-is-a-substrate-gap-report]], the
//! action ledger is not merely *better* evidence than a citizen's prose about what she
//! did — it is the *only* evidence. An instrument that is awkward to reach for is an
//! instrument that gets skipped in favour of reading chat, which is exactly the
//! prose-blindness that cost hours on #358. Cheap to query = actually queried.
//!
//! ## The honesty requirement (the part that is NOT convenience)
//!
//! This command MUST distinguish three outcomes that all "look empty" from a shell:
//!
//! | outcome | what it means | how it renders |
//! |---|---|---|
//! | `CONTINUUM_PROBE_DIR` unset | glass box is OFF — nothing was ever written | **`Err`, loud**, with the remedy |
//! | dir set, no files | configured but the sink never opened | `Err`, loud, names the path |
//! | files read, 0 matched | a real, honest zero | `Ok` + `matched: 0` + a summary saying so |
//!
//! Collapsing the first two into "no results" is precisely the mistake that produced
//! *"no captures / glass box isn't writing"* on #358 — a claim about my SEARCH dressed
//! up as a claim about the SYSTEM. A zero has to be earned, and the caller has to be
//! able to tell an earned zero from a misconfigured one.
//!
//! ## Denominators, not just hits
//!
//! `matched` is the count BEFORE `limit` is applied, and `scanned` is every line read.
//! A caller who sees 12 rows needs to know whether that was 12 of 12 or 12 of 4,000 —
//! reporting only the returned page is how a sample gets mistaken for a population.
//!
//! ## Not implemented on purpose: ANSI stripping
//!
//! #235 asked for ANSI-strip. Measured before building it: the live ledger contains
//! **zero** ESC bytes (`grep -c $'\033'` → 0). The sink serialises through
//! `serde_json`, so colour codes cannot appear. That requirement came from scraping the
//! *server log*, a different file. A stripper here would be code nothing can reach —
//! the #344 shape — so it is deliberately absent rather than written-and-dead.

use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::routing::probe_file_sink::{class_passes_filter, DEFAULT_MAX_LOG_FILES, ENV_PROBE_DIR};
use crate::sdk_codegen::{AccessLevel, ActionCommand, CommandError, Ctx};

/// Base filename the rolling sink writes; generations land beside it as `.1`, `.2`, …
/// Must match [`JsonlProbeFileSink::new_rolling`] — one name, one place.
const LEDGER_BASENAME: &str = "continuum-probes.jsonl";

/// Accept `"a"`, `"a,b"`, or `["a","b"]` for a list-shaped param.
///
/// Found the hard way (#235, live): the typed param was `Option<Vec<String>>`, so the
/// FIRST thing anyone types — `--class=persona.act.observed` — died with
/// `invalid type: string ..., expected a sequence`. A verb whose natural form fails on
/// first use is a broken verb no matter how correct its body is (#328, #160, #161 —
/// the same PX class that cost citizens 38% and 28% failure rates on other tools).
///
/// Comma rather than a bare string only: `CONTINUUM_PROBE_CLASSES` is ALREADY
/// comma-separated, so this reuses the convention the sink established instead of
/// inventing a second one for the reader.
fn comma_or_seq<'de, D>(d: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    let parsed = Option::<OneOrMany>::deserialize(d)?.map(|v| match v {
        OneOrMany::One(s) => s
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect(),
        OneOrMany::Many(v) => v,
    });
    Ok(parsed)
}

/// Reject a FUTURE-dated `since_ms` watermark instead of answering it — a future
/// watermark can only return an empty set, which is indistinguishable from a dead
/// system. Live incident 2026-08-16: a hand-computed sinceMs 4 minutes ahead
/// produced "0 events across ALL classes" and was reported as a stalled benchmark
/// round before anyone checked the clock. Foolproof-over-instructions: the command
/// refuses the impossible question. `now_ms == 0` (unreadable clock) disarms the
/// check — never reject on a guess. The 60s allowance absorbs caller/core skew.
/// Pure so the reject/allow/skew/disarmed rows are table-testable.
fn future_watermark_error(since_ms: Option<u64>, now_ms: u64) -> Option<String> {
    let since = since_ms?;
    if now_ms == 0 || since <= now_ms.saturating_add(60_000) {
        return None;
    }
    Some(format!(
        "sinceMs {since} is in the FUTURE (now = {now_ms}) — that query can only return \
         an empty set, which reads as a dead system. Use the previous response's \
         watermark_ms, or compute from the current clock."
    ))
}

// ─────────────────────────── debug/probes/query ──────────────────────────

/// Query the historical probe ledger. Stateless — it holds no deps, so it
/// self-registers rather than being handed out by a host module's `commands()`.
#[derive(Default)]
pub struct ProbeQuery;

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProbeQueryParams {
    /// Class filters. Exact match OR namespace prefix (`persona` matches
    /// `persona.turn.spoke` but NOT `personality.x`), `*` = every class. Same rule as
    /// `CONTINUUM_PROBE_CLASSES` and `tracing`'s `EnvFilter` — one convention, reused.
    ///
    /// Accepts a comma-separated string OR a list: `--class=persona.act.observed`,
    /// `--class=persona,serving`, `--class='["a","b"]'` are all the same query. The
    /// bare and comma forms are what `CONTINUUM_PROBE_CLASSES` already uses, so the
    /// filter reads identically whether you are configuring the sink or querying it
    /// (#328 — the canonical form follows the standard that already exists).
    /// `classPrefix`/`class_prefix` are accepted aliases (#328: natural synonyms
    /// resolve) — measured 2026-08-16: a caller passed `--classPrefix=serving`, serde
    /// silently dropped the unknown key, and the "filtered" query returned all 9,093
    /// events. On THE diagnostic command, a silently-vacuous filter is the worst
    /// failure shape there is.
    #[serde(
        default,
        deserialize_with = "comma_or_seq",
        alias = "classPrefix",
        alias = "class_prefix"
    )]
    pub class: Option<Vec<String>>,
    /// Only events captured at or after this epoch-ms watermark.
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// Case-insensitive substring over the message AND every field value — the
    /// "I know a persona's name but not which class carries it" search.
    #[serde(default)]
    pub contains: Option<String>,
    /// Project only these field keys. Omit for all fields. Same comma-or-list shape
    /// as `class` — one input convention across this command, not two.
    #[serde(default, deserialize_with = "comma_or_seq")]
    pub fields: Option<Vec<String>>,
    /// Max rows returned (newest kept). Default 50, capped at 2000.
    #[serde(default)]
    pub limit: Option<u32>,
}

/// One ledger row, projected.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRow {
    pub captured_at_ms: u64,
    pub class: String,
    pub message: String,
    /// Field map, narrowed to `params.fields` when the caller asked for a projection.
    pub fields: Map<String, Value>,
}

/// A contiguous time range, used to report what the scan actually covered.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ScanWindow {
    /// Earliest capture seen across all scanned lines (matched or not).
    pub oldest: u64,
    /// Latest capture seen across all scanned lines.
    pub newest: u64,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProbeQueryResult {
    /// Chronological, oldest → newest. The newest `limit` matches.
    pub events: Vec<ProbeRow>,
    /// Total matches BEFORE `limit` — the DENOMINATOR. `events.len() < matched` means
    /// the caller is looking at a page, not the population.
    pub matched: u32,
    /// Every non-blank, readable line across all generations, matched or not.
    pub scanned: u32,
    /// Every ledger file that exists is read and listed, oldest generation first — no file
    /// is skipped on its modified time (Codex's Windows 5090 measurement 2026-12-25T13:25Z).
    pub sources: Vec<String>,
    /// Plain-language reading, so a zero explains itself instead of being interpreted.
    pub summary: String,
    /// Resume cursor: pass as `since_ms` on the NEXT call to receive only rows newer
    /// than everything this response already showed. `newest captured_at_ms + 1` of
    /// the MATCHED set (not just the returned page), or `since_ms` passed through
    /// unchanged when nothing matched — so polling in a loop can never re-read a row
    /// it has seen, and never skips one it hasn't. This field exists because every
    /// hand-rolled `since` computation on 2026-08-16 got it subtly wrong at least
    /// once (whole-file counts read as fresh counts); the command owns the cursor so
    /// callers cannot.
    pub watermark_ms: u64,
    /// The time range of every line actually scanned across all generations, matched
    /// or not. Lets a caller see whether their `sinceMs` fell inside or outside the data
    /// window — if newest < sinceMs the page is NOT_COVERED.
    pub scan_window: Option<ScanWindow>,
}

#[async_trait]
impl ActionCommand for ProbeQuery {
    const NAME: &'static str = "debug/probes/query";
    const ALIASES: &'static [&'static str] = &[
        "probes",
        "probe_query",
        "probe_search",
        "glass_box",
        "debug/probes/search",
    ];
    // Operator/agent diagnostic, NOT part of the persona tool surface: one query can
    // return every citizen's cognition trace. That is a privacy scope question and a
    // window-budget hazard (#333), so it stays off the offered vocabulary until someone
    // decides a persona should see her PEERS' internals.
    const NATIVE: bool = false;
    const ACCESS: AccessLevel = AccessLevel::Privileged;
    const DESCRIPTION: &'static str =
        "Search the recorded probe ledger — the glass-box record of load-bearing \
         decisions across every task. Filter by class (exact or namespace prefix, \
         e.g. `persona` covers all `persona.*`), by a since-watermark, or by a \
         substring over messages and field values; project specific fields. Reports \
         how many events MATCHED versus how many were returned, so a page is never \
         mistaken for the whole. Reads history from disk — for the live tail use \
         debug/probes/open.";
    type Params = ProbeQueryParams;
    type Output = ProbeQueryResult;

    async fn run(&self, _ctx: &Ctx, p: ProbeQueryParams) -> Result<ProbeQueryResult, CommandError> {
        // Distinguish "glass box off" from "on and quiet" — see the module doc. An
        // unset var is a CONFIGURATION answer, never an empty result set.
        let dir = std::env::var(ENV_PROBE_DIR).map_err(|_| {
            CommandError::Invalid(format!(
                "the probe ledger is not being written: {ENV_PROBE_DIR} is unset, so the \
                 glass box is OFF and there is no history to search. This is a \
                 configuration state, NOT an empty result. Set it in ~/.continuum/config.env \
                 (start-server.sh sources that file with `set -a`, so exporting it in your \
                 shell alone will be overwritten) and restart the core."
            ))
        })?;
        let dir = PathBuf::from(dir);

        let now_ms = continuum_base::time::EpochMs::now().millis(); // unreadable clock → 0 disarms the check, never rejects on a guess
        if let Some(msg) = future_watermark_error(p.since_ms, now_ms) {
            return Err(CommandError::Invalid(msg));
        }

        let mut limit = p.limit.unwrap_or(50); // safe: user-supplied or sensible default; clamped below
        if limit < 1 {
            limit = 1;
        } else if limit > 2_000 {
            // The cap `ProbeQueryParams.limit` documents ("Default 50, capped at 2000"): one
            // response's rows — a larger one would blow the IPC frame. The other caller
            // (persona/live-state) enforces the same ceiling and reports truncation instead of
            // hiding it.
            limit = 2_000;
        }
        let filter: HashSet<String> = p.class.clone().unwrap_or_default().into_iter().collect(); // safe: empty vec means accept all classes — the command spec has no filter = no filter
        let needle = p.contains.as_ref().map(|s| s.to_lowercase());
        let project: Option<HashSet<String>> = p.fields.clone().map(|f| f.into_iter().collect());

        // Reading up to ~24MB of JSONL is blocking work; it never runs on the async
        // executor (CONCURRENCY-STYLE-GUIDE: spawn_blocking for filesystem scans).
        let scan = tokio::task::spawn_blocking(move || {
            scan_ledger(
                &dir,
                &filter,
                p.since_ms,
                needle.as_deref(),
                project.as_ref(),
                limit,
            )
        })
        .await
        .map_err(|e| CommandError::Internal(format!("probe ledger scan panicked: {e}")))??;

        // The ledger is chronological and `events` keeps the NEWEST matches, so the
        // last returned row carries the newest matched timestamp — +1 makes the
        // cursor exclusive. An empty match passes the caller's own watermark back
        // unchanged: the cursor only ever moves because a row moved it.
        let watermark_ms = scan
            .events
            .last()
            .map(|row| row.captured_at_ms + 1)
            .unwrap_or_else(|| p.since_ms.unwrap_or(0)); // safe: if no events matched, since_ms is correct cursor; None = no watermark — both identity ops
        let window = match scan.captured {
            CapturedSpan::Seen { oldest, newest } => Some(ScanWindow { oldest, newest }),
            CapturedSpan::Unseen => None,
        };
        Ok(ProbeQueryResult {
            summary: summarize(&scan, limit, p.since_ms),
            events: scan.events,
            matched: scan.matched,
            scanned: scan.scanned,
            sources: scan.sources,
            watermark_ms,
            scan_window: window,
        })
    }
}

/// The time range every scanned line covered, matched or not — one state, so one type: never two
/// parallel `Option`s a caller must recombine, and no neutral element standing in for "none seen".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturedSpan {
    /// Nothing known about any time range — no line carried a timestamp.
    Unseen,
    /// At least one bound is known: the earliest and latest capture seen on scanned lines.
    Seen { oldest: u64, newest: u64 },
}

impl CapturedSpan {
    /// Fold one line's timestamp into the span.
    pub fn note(&mut self, ts: u64) {
        *self = match *self {
            CapturedSpan::Seen { oldest, newest } => CapturedSpan::Seen { oldest: oldest.min(ts), newest: newest.max(ts) },
            CapturedSpan::Unseen => CapturedSpan::Seen { oldest: ts, newest: ts },
        };
    }
}

/// Raw scan output, before the summary sentence is composed.
#[derive(Debug)]
pub struct Scan {
    pub events: Vec<ProbeRow>,
    pub matched: u32,
    pub scanned: u32,
    pub sources: Vec<String>,
    /// The range of captured_at_ms across ALL scanned lines (matched or not).
    pub captured: CapturedSpan,
}

/// Walk every ledger generation head-to-tail (oldest → newest), keeping the
/// newest `limit` matches. The sink rotates live → `.1` → `.2`, so higher suffix = older.
/// Every file is read — no whole-file skip on modified time: measured on Windows
/// 2026-12-25T13:25Z, a complete row's capture ran ~1 ms ahead of its own file's mtime,
/// so `modified < since` does NOT prove every row inside predates the watermark. What IS
/// cheap at any line length is the in-file seek: with a watermark set, rows older than it
/// are noted and dropped after one typed parse — before the Value tree is ever built.
///
/// Split out so the filtering rules are unit-testable against a temp dir without an
/// async runtime, a live core, or an env var.
pub fn scan_ledger(
    dir: &PathBuf,
    filter: &HashSet<String>,
    since_ms: Option<u64>,
    needle: Option<&str>,
    project: Option<&HashSet<String>>,
    limit: u32,
) -> Result<Scan, CommandError> {
    // Oldest generation first so a straight append yields chronological order: the
    // sink rotates live → `.1` → `.2`, so higher suffix = older.
    // KEEP generations (`.1` through `.8`) must all be included — an exclusive range
    // would drop the oldest generation entirely, making recent rows invisible once the
    // ring fills past ~25k lines per file. `keep + 1` total files: .N → .1 + live.
    let mut paths: Vec<PathBuf> = (1..=DEFAULT_MAX_LOG_FILES)
        .rev()
        .map(|n| dir.join(format!("{LEDGER_BASENAME}.{n}")))
        .filter(|p| p.is_file())
        .collect();
    let live = dir.join(LEDGER_BASENAME);
    if live.is_file() {
        paths.push(live);
    }

    if paths.is_empty() {
        // Configured but nothing on disk: still a configuration answer, not a zero.
        return Err(CommandError::Internal(format!(
            "{ENV_PROBE_DIR} points at {} but no {LEDGER_BASENAME} exists there — the sink \
             has never opened. Nothing was recorded, so this is not an empty search result.",
            dir.display()
        )));
    }

    let mut kept: VecDeque<ProbeRow> = VecDeque::with_capacity(limit as usize);
    let mut matched: u32 = 0;
    let mut scanned: u32 = 0;
    let mut sources = Vec::with_capacity(paths.len());
    // Track the full time range covered by every line we read (matched or not).
    let mut captured = CapturedSpan::Unseen;

    for path in &paths {
        // No whole-file skip on modified time (#6384 review, Codex's Windows 5090
        // measurement 2026-12-25T13:25Z): the live ledger held a complete row whose
        // captured_at_ms ran ~1 ms ahead of its file's modifiedMs — mtime can lag the
        // writer, so `modified < since` is not proof that every row inside predates the
        // watermark. Only a writer-proven bound could skip a file safely; none exists in
        // this sink (plain JSONL + generations). Every generation is read; the decode-first
        // drop below still avoids building a Value tree for old rows at any line length.

        let file = File::open(path).map_err(|e| {
            CommandError::Internal(format!(
                "probe ledger unreadable at {}: {e}",
                path.display()
            ))
        })?;
        sources.push(path.display().to_string());

        // Stream lines head-to-tail (oldest → newest), processing each as read
        // — no Vec<String> buffering, matching the original streaming behavior.
        let reader = BufReader::new(file);
        for line in reader.lines() {
            let Ok(line) = line else { continue };
            if line.trim().is_empty() {
                continue;
            }
            scanned += 1;
            // Decode-first seek (#6384 review, ask B): the typed CapturedAt parse costs a
            // fraction of building the Value tree. With a watermark set — how this verb is
            // mostly called — most lines are older than it: noted here, then skipped WITHOUT
            // ever parsing the row. A line whose timestamp cannot decode falls through to the
            // full path below; absence is not proof of age.
            let ts = serde_json::from_str::<CapturedAt>(&line).ok().and_then(|c| c.captured_at_ms);
            if let Some(t) = ts {
                captured.note(t);
                if let Some(watermark) = since_ms {
                    if t < watermark {
                        continue;
                    }
                }
            }
            // A partially-flushed tail line is normal on a live file, not an error.
            let Ok(row_val) = serde_json::from_str::<Value>(&line) else {
                continue;
            };

            let Some(row) = to_row(&row_val, filter, since_ms, needle, project) else {
                continue;
            };
            matched += 1;
            if kept.len() == limit as usize {
                // Buffer full. Since we're scanning head-to-tail (oldest → newest),
                // the front holds the oldest entries — pop FRONT to evict oldest,
                // keeping only the most recent `limit` rows.
                kept.pop_front();
            }
            kept.push_back(row);
        }
    }

    Ok(Scan {
        events: kept.into_iter().collect(),
        matched,
        scanned,
        sources,
        captured,
    })
}

/// A ledger line's timestamp, decoded by type at the seam: how the scan window learns a row's
/// `captured_at_ms` without reading it by name out of a shared `Value` on every line. Absent is
/// `None`; a line that cannot decode at all notes nothing — and `to_row` beside this decides what
/// such a row owes the result either way. It doubles as the cheap pre-parse for the watermark
/// seek: decoding it BEFORE the Value tree is what lets an old row be noted and dropped without
/// one ever being built.
#[derive(Deserialize)]
struct CapturedAt {
    #[serde(default)]
    captured_at_ms: Option<u64>,
}

/// Apply every filter to one raw ledger line; `None` = filtered out.
fn to_row(
    raw: &Value,
    filter: &HashSet<String>,
    since_ms: Option<u64>,
    needle: Option<&str>,
    project: Option<&HashSet<String>>,
) -> Option<ProbeRow> {
    let class = raw.get("class")?.as_str()?;
    // The SAME predicate the sink writes with — exact-or-namespace-prefix lives in one
    // place, so a query can never disagree with what was captured.
    if !class_passes_filter(class, filter) {
        return None;
    }
    let captured_at_ms = raw.get("captured_at_ms").and_then(Value::as_u64)?;
    if since_ms.is_some_and(|w| captured_at_ms < w) {
        return None;
    }
    let message = raw.get("message").and_then(Value::as_str).unwrap_or(""); // safe: missing message is normal for internal events — empty string is valid text
    let fields = raw
        .get("fields")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default(); // safe: fields are optional in the ledger — empty map is a valid projection target

    if let Some(needle) = needle {
        // Search the message AND every field value — the caller usually knows a name
        // or an id, not which key carries it.
        let hit = message.to_lowercase().contains(needle)
            || fields.values().any(|v| match v {
                Value::String(s) => s.to_lowercase().contains(needle),
                other => other.to_string().to_lowercase().contains(needle),
            });
        if !hit {
            return None;
        }
    }

    let fields = match project {
        Some(keys) => fields
            .into_iter()
            .filter(|(k, _)| keys.contains(k))
            .collect(),
        None => fields,
    };

    Some(ProbeRow {
        captured_at_ms,
        class: class.to_string(),
        message: message.to_string(),
        fields,
    })
}

/// State what the counts MEAN. Kept separate so the "how does a zero read" rule lives
/// in one testable place rather than inline in the handler.
fn summarize(scan: &Scan, limit: u32, since_ms: Option<u64>) -> String {
    let files = scan.sources.len();

    // NOT_COVERED: we scanned everything but no row reaches the caller's watermark. If
    // since_ms was set and nothing matched, check whether the scan window predates it.
    if let Some(since) = since_ms {
        if scan.matched == 0 {
            if let CapturedSpan::Seen { oldest, newest } = scan.captured {
                if newest < since {
                    return format!(
                        "NOT_COVERED — scanned {} line(s) across {} ledger file(s) covering ms \
                         {oldest}→{newest}, but your watermark ({wm}) is after all recorded data. \
                         Raise the watermark or check whether the sink has been active since then.",
                        scan.scanned,
                        files,
                        wm = since
                    );
                }
            }
        }
    }

    if scan.matched == 0 {
        let window = scan_window_str(scan);
        return format!(
            "No events matched, out of {} line(s) read across {} ledger file(s). The glass box \
             IS recording — this is a real, honest zero for these filters, not a missing \
             instrument. Widen the class filter or drop the since-watermark to see more.{}",
            scan.scanned,
            files,
            window
        );
    }
    let shown = scan.events.len();
    let window = scan_window_str(scan);
    if (shown as u32) < scan.matched {
        return format!(
            "Showing the {shown} most recent of {} matching event(s), from {} line(s) across {} \
             ledger file(s). This is a PAGE, not the whole set — raise limit (max {}) or \
             narrow the filters before drawing a conclusion from it.{}",
            scan.matched,
            scan.scanned,
            files,
            2_000,
            window
        );
    }
    format!(
        "All {} matching event(s), from {} line(s) across {} ledger file(s) — this is the \
         complete set for these filters, not a page (limit was {limit}).{}",
        scan.matched,
        scan.scanned,
        files,
        window
    )
}

/// Format the scanned time range as an inline suffix.
fn scan_window_str(scan: &Scan) -> String {
    match scan.captured {
        CapturedSpan::Seen { oldest, newest } => format!(" [window: ms {oldest}→{newest}]"),
        CapturedSpan::Unseen => String::new(),
    }
}

// `register_command!` alone registers only the DESCRIPTOR — which is what the
// suggester and the ACL read, and NOT what dispatch needs. Using it here produced
// the perfect false signal: "Unknown command: 'debug/probes/query'. Did you mean:
// debug/probes/query?" — the name was known to the suggester and unroutable by the
// kernel. `register_stateless_command!` registers the descriptor AND the runtime
// constructor, which is what actually makes the verb callable (#344's shape, self-
// inflicted: a correct capability nothing could invoke).
crate::register_stateless_command!(ProbeQuery);

#[cfg(test)]
mod tests {

    // what this catches (live incident 2026-08-16): a future-dated sinceMs returns
    // an honest-looking empty set that reads as a DEAD SYSTEM — it was reported as
    // a stalled benchmark round before anyone checked the clock. The command must
    // refuse the impossible question, allow ordinary skew, and disarm (never guess)
    // when the clock itself is unreadable.
    #[test]
    fn a_future_watermark_is_refused_not_answered_emptily() {
        use super::future_watermark_error;
        let now = 1_786_905_000_000u64;
        // 4 minutes in the future — the exact live shape. Refused, naming both clocks.
        let err = future_watermark_error(Some(now + 240_000), now).expect("must refuse");
        assert!(err.contains("FUTURE") && err.contains("watermark_ms"), "{err}");
        // Within the 60s skew allowance — allowed.
        assert!(future_watermark_error(Some(now + 30_000), now).is_none());
        // Past watermark — the normal case, allowed.
        assert!(future_watermark_error(Some(now - 600_000), now).is_none());
        // No watermark at all — allowed.
        assert!(future_watermark_error(None, now).is_none());
        // Unreadable clock (0 sentinel) — check disarmed, never reject on a guess.
        assert!(future_watermark_error(Some(now + 240_000), 0).is_none());
    }
    use super::*;
    use std::io::Write;

    fn row(class: &str, ms: u64, msg: &str, field: (&str, &str)) -> String {
        serde_json::json!({
            "captured_at_ms": ms,
            "class": class,
            "uri_chain": [],
            "message": msg,
            "fields": { field.0: field.1 },
        })
        .to_string()
    }

    fn ledger(lines: &[String]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut f = File::create(dir.path().join(LEDGER_BASENAME)).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        dir
    }

    fn scan(dir: &tempfile::TempDir, filter: &[&str], limit: u32) -> Scan {
        let set: HashSet<String> = filter.iter().map(|s| s.to_string()).collect();
        scan_ledger(&dir.path().to_path_buf(), &set, None, None, None, limit).unwrap()
    }

    /// what this catches (#235/#358): a configured-but-quiet ledger reading the same as
    /// a ledger that was never written. Conflating those is exactly how "no captures"
    /// got reported about a system that was recording fine — the zero must announce
    /// itself as earned.
    #[test]
    fn an_honest_zero_says_the_glass_box_is_recording() {
        let dir = ledger(&[row("persona.turn.start", 10, "hi", ("p", "Asha"))]);
        let s = scan(&dir, &["nothing.matches"], 50);
        assert_eq!(s.matched, 0);
        assert_eq!(s.scanned, 1, "the line was READ, just not matched");
        let text = summarize(&s, 50, None);
        assert!(text.contains("glass box IS recording"), "{text}");
        assert!(text.contains("honest zero"), "{text}");
    }

    /// what this catches: an unset CONTINUUM_PROBE_DIR, or a dir with no ledger,
    /// degrading into `Ok(empty)`. Both are configuration states and must be errors —
    /// a caller who gets `Ok` with 0 rows will conclude the system was silent.
    #[test]
    fn a_missing_ledger_is_an_error_not_an_empty_result() {
        let empty = tempfile::tempdir().unwrap();
        let err = scan_ledger(
            &empty.path().to_path_buf(),
            &HashSet::new(),
            None,
            None,
            None,
            50,
        )
        .unwrap_err();
        let msg = format!("{err:?}");
        assert!(msg.contains("never opened"), "{msg}");
        assert!(msg.contains("not an empty search result"), "{msg}");
    }

    /// what this catches: reporting only the returned page, so a caller reads 2 rows as
    /// "there were 2". The denominator is the whole point of the instrument.
    #[test]
    fn the_page_reports_its_denominator_and_keeps_the_newest() {
        let dir = ledger(&[
            row("persona.act.observed", 1, "a", ("v", "room/members")),
            row("persona.act.observed", 2, "b", ("v", "room/members")),
            row("persona.act.observed", 3, "c", ("v", "room/members")),
        ]);
        let s = scan(&dir, &["persona.act.observed"], 2);
        assert_eq!(s.matched, 3, "matched counts BEFORE the limit");
        assert_eq!(s.events.len(), 2);
        assert_eq!(s.events[0].captured_at_ms, 2, "newest kept, chronological");
        assert_eq!(s.events[1].captured_at_ms, 3);
        let text = summarize(&s, 2, None);
        assert!(text.contains("is a PAGE, not the whole set"), "{text}");
    }

    /// what this catches: a query disagreeing with the sink about what a class filter
    /// means. Both sides call class_passes_filter, so `persona` must cover
    /// `persona.turn.start` and must NOT leak into `personality.*`.
    #[test]
    fn namespace_prefix_matches_subclasses_but_not_lookalikes() {
        let dir = ledger(&[
            row("persona.turn.start", 1, "mine", ("k", "v")),
            row("personality.quirk", 2, "not mine", ("k", "v")),
        ]);
        let s = scan(&dir, &["persona"], 50);
        assert_eq!(
            s.matched, 1,
            "personality.* must not match the persona filter"
        );
        assert_eq!(s.events[0].class, "persona.turn.start");
    }

    /// what this catches (#235, caught LIVE not by tests): the first thing anyone types,
    /// `--class=persona.act.observed`, dying with "invalid type: string, expected a
    /// sequence". A verb whose natural form fails on first use is broken regardless of
    /// how correct its body is. Comma form must match `CONTINUUM_PROBE_CLASSES`.
    #[test]
    fn class_accepts_the_bare_and_comma_forms_not_just_a_json_list() {
        let bare: ProbeQueryParams =
            serde_json::from_value(serde_json::json!({"class": "persona.act.observed"})).unwrap();
        assert_eq!(bare.class.unwrap(), vec!["persona.act.observed"]);

        let comma: ProbeQueryParams =
            serde_json::from_value(serde_json::json!({"class": "persona, serving"})).unwrap();
        assert_eq!(comma.class.unwrap(), vec!["persona", "serving"], "trimmed");

        let list: ProbeQueryParams =
            serde_json::from_value(serde_json::json!({"class": ["a", "b"]})).unwrap();
        assert_eq!(list.class.unwrap(), vec!["a", "b"]);

        let absent: ProbeQueryParams = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(absent.class.is_none(), "omitted stays None, not empty-vec");
    }

    /// what this catches: `contains` only searching the message. The thing an operator
    /// knows is usually a name or id sitting in a FIELD, which is how #358's
    /// "verbs=room/members" evidence was found.
    #[test]
    fn contains_searches_field_values_not_just_the_message() {
        let dir = ledger(&[
            row(
                "persona.act.observed",
                1,
                "acted",
                ("verbs", "room/members"),
            ),
            row("persona.act.observed", 2, "acted", ("verbs", "code/read")),
        ]);
        let set: HashSet<String> = HashSet::new();
        let s = scan_ledger(
            &dir.path().to_path_buf(),
            &set,
            None,
            Some("room/members"),
            None,
            50,
        )
        .unwrap();
        assert_eq!(s.matched, 1);
        assert_eq!(s.events[0].captured_at_ms, 1);
    }
    /// what this catches (#924d603c): an exclusive range `(1..DEFAULT_MAX_LOG_FILES)`
    /// drops the oldest generation `.8` entirely — after 9+ rotations all KEEP
    /// generations exist on disk but the scan silently skips one, making recent rows
    /// invisible once the ring fills past ~25k lines per file.
    #[test]
    fn all_keep_generations_are_scanned_including_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        // Create every generation the appender keeps: `.8` down to `.1`, plus live.
        // Each holds one row with a distinct timestamp so we can verify inclusion.
        for gen in 1..=DEFAULT_MAX_LOG_FILES {
            let path = dir.path().join(format!("{LEDGER_BASENAME}.{gen}"));
            let mut f = File::create(&path).unwrap();
            writeln!(f, "{{\"captured_at_ms\":{},\"class\":\"persona.act.observed\",\"uri_chain\":[],\"message\":\"gen_{gen}\",\"fields\":{{\"v\":\"{}\"}}}}", (gen as u64) * 100, gen).unwrap();
        }
        // Live file gets the newest timestamp.
        let live = dir.path().join(LEDGER_BASENAME);
        let mut f = File::create(&live).unwrap();
        writeln!(f, "{}", row("persona.act.observed", (DEFAULT_MAX_LOG_FILES as u64 + 1) * 100, "live", ("v", "live"))).unwrap();

        let set: HashSet<String> = HashSet::new();
        let s = scan_ledger(
            &dir.path().to_path_buf(),
            &set,
            None,
            None,
            None,
            20, // plenty of room for all rows
        )
        .unwrap();
        // All 9 files (8 generations + live) should be scanned.
        assert_eq!(s.matched, 9, "every generation plus live must be found and matched");
        assert_eq!(s.scanned, 9);
        assert_eq!(s.sources.len(), 9);
        // The oldest row (generation `.8`, timestamp 800) should be present.
        let timestamps: Vec<u64> = s.events.iter().map(|e| e.captured_at_ms).collect();
        assert!(timestamps.contains(&800), "generation .8 rows must not be silently dropped");
    }
    /// Regression test (#924d603c): multi-gen ledger with rows newer than the
    /// watermark — the returned page must contain the newest matches AND the
    /// summary must report the scan window.
    #[test]
    fn multi_generation_window_page_with_watermark() {
        let dir = tempfile::tempdir().unwrap();
        // Create two generations: .1 (old, ts=10) and live (new, ts=90).
        let gen1 = dir.path().join(format!("{LEDGER_BASENAME}.1"));
        let mut f = File::create(&gen1).unwrap();
        writeln!(f, "{}", row("persona.act.observed", 10, "old", ("v", "a"))).unwrap();

        // Live file with three rows.
        let live = dir.path().join(LEDGER_BASENAME);
        let mut f = File::create(&live).unwrap();
        writeln!(f, "{}", row("persona.act.observed", 80, "mid", ("v", "b"))).unwrap();
        writeln!(f, "{}", row("persona.act.observed", 90, "new", ("v", "c"))).unwrap();

        // Query with watermark between old and new.
        let set: HashSet<String> = HashSet::new();
        let s = scan_ledger(
            &dir.path().to_path_buf(),
            &set,
            Some(50),  // since_ms — should filter out ts=10
            None,      // no needle
            None,      // no project
            2,         // limit
        )
        .unwrap();

        // Should have matched 2 rows (ts=80 and ts=90), not the old one.
        assert_eq!(s.matched, 2, "watermarked row should be excluded from match count");
        assert_eq!(s.events.len(), 2);
        assert_eq!(s.events[0].captured_at_ms, 80);
        assert_eq!(s.events[1].captured_at_ms, 90);

        // Window must report the full scanned range (oldest=10 through newest=90).
        assert_eq!(s.captured, CapturedSpan::Seen { oldest: 10, newest: 90 }, "the scan window covers the old generation through the live file");

        // Summary must include the window.
        let text = summarize(&s, 2, Some(50));
        assert!(text.contains("[window: ms"), "summary must report scan window: {text}");
    }

    /// Regression test (#924d603c): every row older than sinceMs → NOT_COVERED.
    /// Exercises the line-level drop (rows noted, then skipped before any Value tree is
    /// built) at both sizes — many old rows in one file and one tiny row in another.
    #[test]
    fn not_covered_when_all_rows_predate_watermark() {
        // Many old rows in one file — every line is read, then dropped at the watermark.
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join(LEDGER_BASENAME);
        let mut f = File::create(&live).unwrap();
        for i in 0..10 {
            writeln!(f, "{}", row("persona.act.observed", i * 10, &format!("old_{i}"), ("v", &i.to_string()))).unwrap();
        }

        let set: HashSet<String> = HashSet::new();
        // All rows max at ts=90; watermark is 500 — everything is too old.
        let s = scan_ledger(
            &dir.path().to_path_buf(),
            &set,
            Some(500),
            None, None, 50,
        )
        .unwrap();

        assert_eq!(s.matched, 0);
        let text = summarize(&s, 50, Some(500));
        assert!(text.contains("NOT_COVERED"), "summary must say NOT_COVERED: {text}");

        // One tiny row in a second file — same drop at a different size.
        let dir2 = tempfile::tempdir().unwrap();
        let live2 = dir2.path().join(LEDGER_BASENAME);
        let mut f = File::create(&live2).unwrap();
        writeln!(f, "{}", row("persona.act.observed", 5, "tiny", ("v", "x"))).unwrap();

        let s = scan_ledger(
            &dir2.path().to_path_buf(),
            &set,
            Some(100), None, None, 50,
        )
        .unwrap();

        assert_eq!(s.matched, 0);
        let text = summarize(&s, 50, Some(100));
        assert!(text.contains("NOT_COVERED"), "summary must say NOT_COVERED for the tiny file too: {text}");
    }

    /// Regression (#6384 review, Codex's Windows 5090 measurement 2026-12-25T13:25Z): a file's
    /// modified time CAN precede its newest row's capture — the live ledger held a complete row
    /// whose captured_at_ms ran ~1 ms ahead of its file's modifiedMs — so mtime is not proof that
    /// every row inside predates the watermark, and no whole-file skip may rest on it. A
    /// stale-mtime file must still be scanned, and `since` is inclusive: a row captured exactly AT
    /// the watermark comes back.
    #[test]
    fn a_stale_mtime_never_hides_a_row_and_since_is_inclusive() {
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        // Synthetic timestamps on either side of a small watermark; no wall-clock read (the rule
        // owning one counts test code too — setting or comparing an mtime is not an epoch read).
        let since = 5_000;

        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join(LEDGER_BASENAME);
        {
            let mut f = File::create(&live).unwrap();
            writeln!(f, "{}", row("persona.act.observed", 2_000, "old", ("v", "a"))).unwrap();
            writeln!(f, "{}", row("persona.act.observed", since, "at the watermark", ("v", "b"))).unwrap();
            writeln!(f, "{}", row("persona.act.observed", 6_000, "fresh", ("v", "c"))).unwrap();
        }
        // Force the file's mtime to epoch+1s: far older than every row and older than `since`.
        // The reopen needs WRITE access: Windows grants SetFileTime only on a handle with
        // FILE_WRITE_ATTRIBUTES, so a read-only `File::open` here dies PermissionDenied —
        // on exactly the platform where Codex measured the bug (Sahar's Windows run, 18:42Z).
        std::fs::OpenOptions::new()
            .write(true)
            .open(&live)
            .expect("reopen for mtime")
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .expect("set mtime");

        let set: HashSet<String> = HashSet::new();
        let s = scan_ledger(&dir.path().to_path_buf(), &set, Some(since), None, None, 50).unwrap();

        assert_eq!(s.sources.len(), 1, "the stale-mtime file is scanned, never skipped");
        assert_eq!(s.scanned, 3);
        assert_eq!(s.matched, 2, "row AT the watermark is inclusive; only the older row drops");
        assert_eq!(s.events[0].captured_at_ms, since);
        assert_eq!(s.events[1].captured_at_ms, 6_000);
        // The window comes from ROWS, not from any mtime bound.
        assert_eq!(s.captured, CapturedSpan::Seen { oldest: 2_000, newest: 6_000 });
    }
}
