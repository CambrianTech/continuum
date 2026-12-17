pub fn cp_args() -> &'static [&'static str] {
    &["--reflink=auto", "-R"]
}

/// NTFS shares no blocks between files. ReFS can (FSCTL_DUPLICATE_EXTENTS_TO_FILE); no node keeps its state on it yet.
pub fn clone_file(_from: &std::path::Path, _to: &std::path::Path) -> std::io::Result<super::FileClone> {
    Ok(super::FileClone::Unsupported)
}
