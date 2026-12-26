//! One run of a record's bulk, handed to the writer by reference: bytes, or token ids as the memory they already are.
//!
//! A frame's ids are little-endian on disk. Every host a node runs on holds them so, and the writer reads the turn's own
//! array where it lies; a host that does not is refused when it is built, never served a swap per id.

use std::sync::Arc;

const _: () = assert!(cfg!(target_endian = "little"), "a capture's token ids are little-endian on disk and written as they lie in memory");

/// A run of bulk, shared with whoever made it.
#[derive(Debug, Clone)]
pub enum Bulk {
    Bytes(Arc<[u8]>),
    Ids(Arc<[i32]>),
}

impl AsRef<[u8]> for Bulk {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            Self::Ids(ids) => bytemuck::cast_slice(ids),
        }
    }
}

impl<const N: usize> From<&[u8; N]> for Bulk {
    fn from(bytes: &[u8; N]) -> Self {
        Self::Bytes(Arc::from(&bytes[..]))
    }
}

impl From<Vec<u8>> for Bulk {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes.into())
    }
}

impl From<&Arc<[i32]>> for Bulk {
    fn from(ids: &Arc<[i32]>) -> Self {
        Self::Ids(Arc::clone(ids))
    }
}
