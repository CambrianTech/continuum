//! A device without encoder replay: no counts.

use super::EncodeCounts;

pub(super) fn counts() -> Option<EncodeCounts> {
    None
}
