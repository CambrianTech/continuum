//! The process ending itself. One owner, because each copy got a different part wrong: the memory
//! guard called `std::process::exit`, which runs the C++ static destructors of the engine it is
//! linked with while other threads still log through thread-locals already torn down (the M5,
//! 2026-12-10 23:33Z: `ggml_metal_device_free` -> a native log line -> a panic inside the panic
//! hook -> abort; 18 such aborts in one error log), and it said why only through the async log,
//! which an exit never flushes, so the node restarted with no line naming the cause.
//!
//! [`end`] writes one line, synchronously, to stderr (when, in Unix milliseconds, and why), then
//! leaves through the OS call that runs no destructor and no exit handler. The kernel reclaims the
//! memory, the descriptors and the mappings. Whatever must be saved is saved before the call.

use std::fmt;
use std::io::Write;

#[cfg_attr(any(target_os = "macos", target_os = "linux"), path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Why this process ends itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause<'a> {
    /// A stop edge from the OS (its name), after every module saved and joined.
    Stop(&'a str),
    /// The operator's shutdown commit, after the save receipt it acknowledged.
    ShutdownCommit,
    /// The host is at critical memory pressure and this process holds most of what is in use.
    MemoryCritical {
        rss_bytes: u64,
        used_bytes: u64,
        total_bytes: u64,
    },
    /// The boot could not complete; the text is the refusal the operator repairs.
    Boot(&'a str),
}

impl Cause<'_> {
    /// Zero for an asked-for end, one for an end the supervisor should see as a failure.
    pub fn code(self) -> i32 {
        match self {
            Cause::Stop(_) | Cause::ShutdownCommit => 0,
            Cause::MemoryCritical { .. } | Cause::Boot(_) => 1,
        }
    }
}

impl fmt::Display for Cause<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cause::Stop(edge) => write!(f, "stop: {edge}, every module saved and joined"),
            Cause::ShutdownCommit => {
                f.write_str("shutdown commit: the save receipt was acknowledged")
            }
            Cause::MemoryCritical {
                rss_bytes,
                used_bytes,
                total_bytes,
            } => write!(
                f,
                "memory critical: this process holds {} MiB of the {} MiB in use on a {} MiB host",
                rss_bytes >> 20,
                used_bytes >> 20,
                total_bytes >> 20
            ),
            Cause::Boot(why) => write!(f, "boot refused: {why}"),
        }
    }
}

/// The line [`end`] writes: what a reader of the service's error log matches a restart to.
pub fn line(process: &str, cause: Cause<'_>, unix_ms: Option<u128>) -> String {
    match unix_ms {
        Some(at) => format!(
            "[{process}] exit {} at unix_ms={at}: {cause}\n",
            cause.code()
        ),
        None => format!(
            "[{process}] exit {} at a clock before 1970: {cause}\n",
            cause.code()
        ),
    }
}

/// Say why, then end this process now: no destructor, no exit handler, no flush of anything buffered.
pub fn end(process: &str, cause: Cause<'_>) -> ! {
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|since| since.as_millis());
    // stderr is unbuffered: this is one write. A stderr that refuses it has no other place to be told.
    let _unwritable = std::io::stderr()
        .lock()
        .write_all(line(process, cause, unix_ms).as_bytes());
    os::leave(cause.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: an exit whose line cannot be matched to a restart (no time) or to a cause (no
    // figures): the 2026-12-10 M5 restarts were attributed only through macOS crash reports.
    #[test]
    fn the_line_names_the_time_the_code_and_the_figures() {
        let cause = Cause::MemoryCritical {
            rss_bytes: 36 << 30,
            used_bytes: 60 << 30,
            total_bytes: 64 << 30,
        };
        assert_eq!(
            line("continuum-core", cause, Some(1_796_945_600_000)),
            "[continuum-core] exit 1 at unix_ms=1796945600000: memory critical: this process holds 36864 MiB of the 61440 MiB in use on a 65536 MiB host\n"
        );
        assert_eq!(Cause::Stop("SIGTERM").code(), 0);
    }
}
