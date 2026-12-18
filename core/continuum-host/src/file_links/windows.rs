//! The Windows half of the link contract: junctions and volume mount points are reparse
//! points, announced only through the file's attribute bits.

use std::fs::Metadata;
use std::os::windows::fs::MetadataExt;

/// FILE_ATTRIBUTE_REPARSE_POINT (0x400): symlinks, junctions and volume mount points —
/// every entry whose bytes live at another place on this volume.
pub(super) fn reparse_point(metadata: &Metadata) -> bool {
    metadata.file_attributes() & 0x400 != 0
}