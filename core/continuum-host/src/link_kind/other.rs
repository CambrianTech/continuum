/// No reparse points outside Windows: a symlink is the only link.
pub(super) fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}
