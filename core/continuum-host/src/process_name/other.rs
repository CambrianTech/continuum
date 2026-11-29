/// No kernel query is known on this OS: the name is unverifiable.
pub(super) fn name_of(_pid: u32) -> Option<String> {
    None
}

/// No kernel query is known on this OS: the argv is unverifiable.
pub(super) fn args_of(_pid: u32) -> Option<Vec<String>> {
    None
}
