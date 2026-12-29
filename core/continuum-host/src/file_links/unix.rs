//! The Unix half of the link contract: only symlinks name another place here.

use std::fs::Metadata;

/// Reparse points are an NTFS construct; no other filesystem on this OS announces itself
/// through attribute bits, so there is nothing extra to check.
pub(super) fn reparse_point(_metadata: &Metadata) -> bool {
    false
}