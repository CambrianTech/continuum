use std::os::windows::fs::MetadataExt;

/// FILE_ATTRIBUTE_REPARSE_POINT: a junction, a mount point or a symlink.
pub(super) fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
