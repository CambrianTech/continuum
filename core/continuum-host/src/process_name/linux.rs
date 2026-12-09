/// `pid`'s command from `/proc/<pid>/comm`: the field `ps -o comm=` reads.
pub(super) fn name_of(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()
}

/// `pid`'s argv from `/proc/<pid>/cmdline` (NUL-separated).
pub(super) fn args_of(pid: u32) -> Option<Vec<String>> {
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    // an empty cmdline is a kernel thread or a zombie: unknown, never an empty argv
    if raw.is_empty() {
        return None;
    }
    // Each argument ends in a NUL; only the terminal one is a separator, so an empty argument
    // (`-m ""`) stays in place (Codex on #6320 at fb1fb3b99). A process that rewrote its cmdline
    // without the final NUL is all argument.
    let body = raw.strip_suffix(&[0u8]).unwrap_or(&raw); // unwrap_or: no terminal NUL means the whole buffer is the last argument
    Some(
        body.split(|b| *b == 0)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect(),
    )
}
