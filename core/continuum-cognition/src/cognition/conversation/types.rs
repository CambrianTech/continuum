//! Persona Cognition Types
//!
//! Single source of truth for persona state and queue types
//! Exported to TypeScript via ts-rs

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use ts_rs::TS;
use uuid::Uuid;

//=============================================================================
// SENDER & MODALITY TYPES
//=============================================================================

/// Type of entity sending a message
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/persona/SenderType.ts"
)]
pub enum SenderType {
    Human,
    Persona,
    Agent,
    System,
}

/// Input modality for messages
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, TS, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../../../protocol/typescript/persona/Modality.ts")]
pub enum Modality {
    Chat,
    Voice,
}

//=============================================================================
// INBOX MESSAGE
//=============================================================================

#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/persona/InboxMessage.ts"
)]
pub struct InboxMessage {
    #[ts(type = "string")]
    pub id: Uuid,
    #[ts(type = "string")]
    pub room_id: Uuid,
    #[ts(type = "string")]
    pub sender_id: Uuid,
    pub sender_name: String,
    pub sender_type: SenderType,
    pub content: String,
    pub timestamp: u64,
    pub priority: f32,
    #[ts(optional)]
    pub source_modality: Option<Modality>,
    #[ts(optional, type = "string")]
    pub voice_session_id: Option<Uuid>,
}

impl PartialEq for InboxMessage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for InboxMessage {}

impl PartialOrd for InboxMessage {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

// Binary heap is max-heap - higher priority pops first
impl Ord for InboxMessage {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .partial_cmp(&other.priority)
            .unwrap_or(Ordering::Equal)
    }
}

//=============================================================================
// INBOX TASK
//=============================================================================

/// Task item for the persona inbox
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/persona/InboxTask.ts"
)]
pub struct InboxTask {
    #[ts(type = "string")]
    pub id: Uuid,
    pub domain: String,
    pub description: String,
    #[ts(type = "string")]
    pub assigned_by: Uuid,
    pub timestamp: u64,
    pub priority: f32,
    pub deadline: Option<u64>,
}

impl PartialEq for InboxTask {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for InboxTask {}

impl PartialOrd for InboxTask {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for InboxTask {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .partial_cmp(&other.priority)
            .unwrap_or(Ordering::Equal)
    }
}

//=============================================================================
// QUEUE ITEM (Discriminated Union)
//=============================================================================

/// Discriminated union of queue items
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/persona/QueueItem.ts"
)]
pub enum QueueItem {
    Message(InboxMessage),
    Task(InboxTask),
}

impl QueueItem {
    pub fn priority(&self) -> f32 {
        match self {
            QueueItem::Message(m) => m.priority,
            QueueItem::Task(t) => t.priority,
        }
    }

    pub fn id(&self) -> Uuid {
        match self {
            QueueItem::Message(m) => m.id,
            QueueItem::Task(t) => t.id,
        }
    }
}

impl PartialEq for QueueItem {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for QueueItem {}

impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority()
            .partial_cmp(&other.priority())
            .unwrap_or(Ordering::Equal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_queue_item_priority() {
        let msg = QueueItem::Message(InboxMessage {
            id: Uuid::new_v4(),
            room_id: Uuid::new_v4(),
            sender_id: Uuid::new_v4(),
            sender_name: "Test".into(),
            sender_type: SenderType::Human,
            content: "Hello".into(),
            timestamp: 1000,
            priority: 0.8,
            source_modality: None,
            voice_session_id: None,
        });

        let task = QueueItem::Task(InboxTask {
            id: Uuid::new_v4(),
            domain: "memory".into(),
            description: "Consolidate".into(),
            assigned_by: Uuid::new_v4(),
            timestamp: 2000,
            priority: 0.5,
            deadline: None,
        });

        assert!(msg > task); // Higher priority first
    }
}
