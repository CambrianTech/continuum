//! The forms a context block holds. How each is read is the block's own life (`continuum_blocks::life::Reads`).

/// A form a block can hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FormKind {
    Bytes,
    Tokens,
    Embedding,
}

impl continuum_blocks::life::Form for FormKind {
    const ALL: &'static [Self] = &[FormKind::Bytes, FormKind::Tokens, FormKind::Embedding];
    fn slot(self) -> usize {
        match self {
            FormKind::Bytes => 0,
            FormKind::Tokens => 1,
            FormKind::Embedding => 2,
        }
    }
}

/// How a context block's forms are read.
pub type Reads = continuum_blocks::life::Reads<FormKind>;
pub use continuum_blocks::life::Usage;
