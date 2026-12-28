//! What an engine's chat template adds to a message, measured on the engine that serves it.

use std::sync::Arc;

use super::types::ChatMessage;

/// One probe message and the engine tokens it added where it stood in the middle of a
/// conversation (its render with it, less its render without it).
#[derive(Debug, Clone)]
pub struct TemplateSample {
    pub message: ChatMessage,
    pub added: u32,
}

/// The engine's observations of its template, for the engine and model a request reaches.
#[derive(Debug, Clone, Default)]
pub enum TemplateMeasurement {
    /// Not measured: a caller prices message text at its density alone (which carries the
    /// template inside its ratio) and says so.
    #[default]
    Unmeasured,
    Measured(Arc<[TemplateSample]>),
}
