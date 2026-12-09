//! The forms a context block holds. How each is read is the block's own life (`continuum_blocks::life::Reads`).

/// A form a block can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FormKind {
    Bytes,
    Tokens,
    Embedding,
    /// A mind's K/V rows for this block's prefix; revision = layout fingerprint + prefix hash.
    Kv,
}

impl continuum_blocks::life::Form for FormKind {
    const ALL: &'static [Self] = &[FormKind::Bytes, FormKind::Tokens, FormKind::Embedding, FormKind::Kv];
    fn slot(self) -> usize {
        match self {
            FormKind::Bytes => 0,
            FormKind::Tokens => 1,
            FormKind::Embedding => 2,
            FormKind::Kv => 3,
        }
    }
}

/// How a context block's forms are read.
pub type Reads = continuum_blocks::life::Reads<FormKind>;
pub use continuum_blocks::life::Usage;
