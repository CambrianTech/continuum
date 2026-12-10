//! `journal/search` — find journal entries by persona_id with optional filters.
//!
//! Returns entries matching the given criteria, sorted newest-first. The caller
//! can filter by entry_type (note/hypothesis/lesson), tag inclusion/exclusion,
//! and a keyword that must appear in title or content for an entry to match.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::persona_db_handle;
use crate::sdk_codegen::CommandError;
use crate::state::MemoryState;

/// Params for `journal/search`. All filters are optional — omitting one means
/// "match any."
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/memory/JournalSearchParams.ts"
)]
pub struct JournalSearchParams {
    /// Which persona's journals to search.
    pub persona_id: crate::identity::PersonaRef,

    /// If present, only return entries of this type.
    #[serde(default)]
    pub entry_type: Option<String>,

    /// If present, only return entries that contain ALL these tags.
    #[serde(default)]
    pub tags: Vec<String>,

    /// If present, only return entries whose title or content contains this
    /// substring (case-insensitive).
    #[serde(default)]
    pub keyword: Option<String>,

    /// Maximum number of results to return. Defaults to 50 if omitted.
    #[serde(default = "default_limit")]
    pub limit: u32,
}

fn default_limit() -> u32 {
    50
}

/// A single journal entry returned by search.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
pub struct JournalSearchResultEntry {
    /// The entry's UUID.
    pub id: String,
    /// ISO 8601 timestamp when the entry was written.
    pub timestamp: String,
    /// Optional title.
    #[serde(default)]
    pub title: Option<String>,
    /// Full content text.
    pub content: String,
    /// Entry type (note | hypothesis | lesson).
    pub entry_type: String,
    /// Tags attached to this entry.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// The response shape for `journal/search`.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
pub struct JournalSearchResult {
    /// Matching entries, newest first.
    pub entries: Vec<JournalSearchResultEntry>,
    /// Total count of matching entries (may exceed limit if pagination is added later).
    pub total: usize,
}

const JOURNALS_COLLECTION: &str = "journals";

crate::action_command! {
    /// Search a persona's journal entries. Returns entries sorted newest-first,
    /// optionally filtered by entry_type, tags, and keyword.
    pub struct JournalSearch { state: Arc<MemoryState> }
    name: "journal/search",
    access: AiSafe,
    params: JournalSearchParams,
    output: JournalSearchResult,
    run(this, _ctx, p) => {
        let executor = this.state.executor().map_err(|_| {
            CommandError::Internal("journal/search: data module not available".into())
        })?;

        // Build the filter object — always include persona_id.
        let mut filter = serde_json::json!({ "persona_id": p.persona_id.to_string() });

        if let Some(ref entry_type) = p.entry_type {
            filter["entry_type"] = entry_type.clone().into();
        }
        // data/list supports a simple equality filter; for tag/keyword we fetch
        // all matching persona entries and do client-side filtering.

        let listed = executor.execute_json(
            "data/list",
            serde_json::json!({
                "collection": JOURNALS_COLLECTION,
                "dbPath": persona_db_handle(&p.persona_id),
                "filter": filter,
                // Request more than limit so we can apply tag/keyword filters server-side.
                "limit": p.limit * 4 + 100,
            }),
        ).await.map_err(|e| {
            CommandError::Internal(format!("journal/search: data/list failed: {e}"))
        })?;

        let items = listed.get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        // Filter and collect.
        let mut entries: Vec<JournalSearchResultEntry> = Vec::new();
        for item in &items {
            let Some(data) = item.get("data") else { continue; };
            let Some(obj) = data.as_object() else { continue; };

            // Tag filter: ALL requested tags must be present.
            if !p.tags.is_empty() {
                let entry_tags: Vec<String> = obj.get("tags")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str()).map(String::from).collect())
                    .unwrap_or_default();
                if !p.tags.iter().all(|t| entry_tags.contains(&t)) {
                    continue;
                }
            }

            // Keyword filter: must appear in title or content (case-insensitive).
            if let Some(ref keyword) = p.keyword {
                let title = obj.get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let content = obj.get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !title.to_lowercase().contains(&keyword.to_lowercase())
                    && !content.to_lowercase().contains(&keyword.to_lowercase())
                {
                    continue;
                }
            }

            entries.push(JournalSearchResultEntry {
                id: obj.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                timestamp: obj.get("timestamp")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                title: obj.get("title").map(|v| {
                    v.as_str().map(String::from).or_else(|| v.as_str().map(String::from))
                }).flatten(),
                content: obj.get("content")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                entry_type: obj.get("entry_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("note")
                    .to_string(),
                tags: obj.get("tags")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                    .unwrap_or_default(),
            });
        }

        // Sort newest first by timestamp.
        entries.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

        let total = entries.len();
        entries.truncate(p.limit as usize);

        Ok(JournalSearchResult { entries, total })
    }
}
