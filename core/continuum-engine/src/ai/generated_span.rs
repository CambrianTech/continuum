//! Her generated span as an in-process handle (CONTINUUM-ENGINE.md §6, "An item carries its form"): the block holding
//! the ids the engine decoded for her, carried from her answer to the turn her context keeps and back to the engine
//! when that turn is sent again. It never crosses a wire: serialized, a message carries its text parts and no span.

use std::sync::Arc;

use continuum_context::block::MemoryBlock;

#[derive(Clone)]
pub struct GeneratedSpan(Arc<MemoryBlock>);

impl GeneratedSpan {
    pub fn new(block: Arc<MemoryBlock>) -> Self {
        Self(block)
    }

    pub fn block(&self) -> &Arc<MemoryBlock> {
        &self.0
    }
}

/// One span is the same span: equal by identity, never by decoding either.
impl PartialEq for GeneratedSpan {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for GeneratedSpan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratedSpan").field("id", &self.0.id()).field("content", &self.0.content()).finish()
    }
}
