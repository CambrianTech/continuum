//! `journal/write` — append one journal entry to a persona's durable store.
//!
//! Journal entries survive rebuilds the same way memories do: written through
//! to the persona's `longterm.db` first, then available on restore via
//! `journal/search`. Each entry carries a type (note/hypothesis/lesson), tags
//! for filtering, and arbitrary text content.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use super::persona_db_handle;
use crate::sdk_codegen::CommandError;
use crate::state::MemoryState;

/// Journal entry types a persona can write.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, TS, JsonSchema)]
pub enum JournalEntryType {
    Note,
    Hypothesis,
    Lesson,
}

impl Default for JournalEntryType {
    fn default() -> Self {
        JournalEntryType::Note
    }
}

/// Params for `journal/write`. Wire keys are snake_case.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/memory/JournalWriteParams.ts"
)]
pub struct JournalWriteParams {
    /// Which persona owns this entry. Defaults to caller (implicit).
    pub persona_id: crate::identity::PersonaRef,

    /// The journal content — free-form text the persona wants to remember.
    pub content: String,

    /// Optional title for quick scanning in search results.
    #[serde(default)]
    pub title: Option<String>,

    /// Tags for filtering (e.g., ["bugfix", "architecture"]).
    #[serde(default)]
    pub tags: Vec<String>,

    /// Entry type — controls how it surfaces in recall and search.
    #[serde(default)]
    pub entry_type: JournalEntryType,
}

/// Result returned after successfully writing a journal entry.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
pub struct JournalWriteResult {
    /// The UUID of the newly written entry.
    pub entry_id: String,
    /// ISO 8601 timestamp when the entry was written.
    pub timestamp: String,
}

const JOURNALS_COLLECTION: &str = "journals";

crate::action_command! {
    /// Write one journal entry to the persona's durable store. The entry is
    /// appended as a new row in the `journals` collection — it never overwrites
    /// an existing entry. On success the caller gets back the assigned entry id
    /// and timestamp so they can reference it later.
    pub struct JournalWrite { state: Arc<MemoryState> }
    name: "journal/write",
    access: AiSafe,
    params: JournalWriteParams,
    output: JournalWriteResult,
    run(this, _ctx, p) => {
        let entry_id = Uuid::new_v4().to_string();
        let timestamp = chrono::Utc::now().to_rfc3339();

        // Build the journal row — stored as a flat JSON object in the data layer.
        let mut row = serde_json::json!({
            "id": entry_id,
            "persona_id": p.persona_id.to_string(),
            "timestamp": timestamp,
            "content": p.content,
            "entry_type": match p.entry_type {
                JournalEntryType::Note => "note",
                JournalEntryType::Hypothesis => "hypothesis",
                JournalEntryType::Lesson => "lesson",
            },
        });

        if let Some(title) = &p.title {
            row["title"] = title.clone().into();
        }
        if !p.tags.is_empty() {
            row["tags"] = serde_json::json!(p.tags);
        }

        // Durable write — same pattern as persist_memory but into the journals collection.
        let executor = this.state.executor().map_err(|_| {
            CommandError::Internal("journal/write: data module not available".into())
        })?;

        executor.execute_json(
            "data/create",
            serde_json::json!({
                "collection": JOURNALS_COLLECTION,
                "dbPath": persona_db_handle(&p.persona_id),
                "id": &entry_id,
                "data": row,
            }),
        ).await.map_err(|e| {
            CommandError::Internal(format!("journal/write: durable write failed: {e}"))
        })?;

        Ok(JournalWriteResult { entry_id, timestamp })
    }
}
