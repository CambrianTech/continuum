/// `pid`'s command from `/proc/<pid>/comm`: the field `ps -o comm=` reads.
pub(super) fn name_of(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()
}

/// `pid`'s argv from `/proc/<pid>/cmdline` (NUL-separated).
pub(super) fn args_of(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect())
}
