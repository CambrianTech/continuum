//! How a context lays its sequences' attention KV out (card f3f7b030).

/// Where each sequence's attention KV lives in a context.
///
/// `StreamPerSequence`: every sequence owns a stream of `n_ctx / n_seq_max` cells, so a mind's turn on the engine
/// is her stream and a mind beyond the streams moves another out. `Pool`: every sequence is a set of cells of one
/// stream of `n_ctx` cells and attends to her own through her row list, so a mind takes only the cells she uses and
/// taking turns moves nothing; a mind pages out only when the pool is short of cells for another. The fork refuses a
/// pool on a backend whose row-list attention probe fails (`llama_init_from_model` returns no context).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvLayout {
    StreamPerSequence,
    Pool,
}

impl KvLayout {
    /// `llama_context_params.kv_unified`.
    pub(super) fn unified(self) -> bool {
        matches!(self, Self::Pool)
    }
}
