/// Unix has no reparse points: a symlink is the only redirect.
pub(super) fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}
