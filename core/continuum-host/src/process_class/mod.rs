//! The scheduling class a mind's child runs in: below the engine that serves her, so a build or a
//! test suite she runs takes every core the engine is not using and yields the moment it is.
//!
//! On the M5 (2026-11-10) a resident's `cargo test` of the whole workspace ran at the engine's own
//! priority beside serving: load 36, 4.5 GB swapped, decode at 3.4 tokens/s against the 56 it
//! serves at rest, and the four residents' acts fell from 39 to 10 per 15 minutes. Her build is
//! never refused or capped for it (residents build freely); it is scheduled, as an OS schedules a
//! background job. What differs by OS is only the call: Unix lowers the child to the OS's lowest
//! ordinary priority (`PRIO_MAX`, macOS and Linux), which still runs on every idle core (macOS's
//! `PRIO_DARWIN_BG` would pin it to the efficiency cores even on an idle machine); Windows gives
//! it the idle priority class; elsewhere the child keeps its parent's class.

//!
//! The other half is the thread that feeds the device: the engine's step loop encodes each step on
//! the CPU while the GPU waits for it, so it runs at the OS's highest unprivileged class, above every
//! child and every ordinary process (the M5, 2026-12-05: a step's encode took 6 ms on a quiet machine
//! and 30-60 ms beside the core's own `airc work cleanup` children running `git gc` at its priority).

#[cfg_attr(any(target_os = "macos", target_os = "linux"), path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(
    not(any(target_os = "macos", target_os = "linux", windows)),
    path = "other.rs"
)]
mod os;

#[cfg_attr(target_os = "macos", path = "thread_macos.rs")]
#[cfg_attr(windows, path = "thread_windows.rs")]
#[cfg_attr(not(any(target_os = "macos", windows)), path = "thread_other.rs")]
mod thread_os;

/// Run the child `pid`, and everything it starts from now on, below the foreground (module doc). Called right after
/// the spawn, never as a hook inside it: a `pre_exec` hook turns the spawn into a `fork()` of the whole core, which
/// holds every thread's allocator while it copies the core's page tables, the engine's step included (the M5,
/// 2026-12-05: `_xzm_fork_lock_wait` in the step loop's Metal encode); without one the spawn stays `posix_spawn`.
pub fn below_the_foreground(pid: u32) -> std::io::Result<()> {
    os::below_the_foreground(pid)
}

/// Why the calling thread was not raised above ordinary work.
#[derive(Debug)]
pub enum RaiseRefusal {
    /// The OS refused the class, with its error.
    Refused(std::io::Error),
    /// This OS raises a thread only with privilege (Linux: `CAP_SYS_NICE`); every child the core starts
    /// runs below the foreground instead.
    NeedsPrivilege,
}

impl std::fmt::Display for RaiseRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(error) => write!(f, "the OS refused the class: {error}"),
            Self::NeedsPrivilege => f.write_str("raising a thread needs privilege on this OS"),
        }
    }
}

/// Run the calling thread, the one that feeds the device, above every ordinary process (module doc).
pub fn feed_the_device() -> Result<(), RaiseRefusal> {
    thread_os::feed_the_device()
}

// The one test reads a child's nice value, which only the Unix adapters set.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    // what this catches: a mind's child left at its parent's priority beside serving (the M5,
    // 2026-11-10, a resident build at the engine's priority dropped decode to 3.4 tokens/s). The
    // child reports a lower priority than this process, wherever an adapter sets one.
    #[tokio::test]
    async fn a_child_runs_below_its_parent() {
        use tokio::io::AsyncWriteExt;
        // the child waits on its stdin, so it reads its priority only after it was lowered
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", "read go; ps -o nice= -p $$"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped());
        let mut spawned = cmd.spawn().expect("test: sh runs"); // JUSTIFIED: test fixture
        let pid = spawned.id().expect("test: sh is running"); // JUSTIFIED: test fixture
        below_the_foreground(pid).expect("test: the OS lowers its own child"); // JUSTIFIED: test fixture
        let mut stdin = spawned.stdin.take().expect("test: piped stdin"); // JUSTIFIED: test fixture
        stdin
            .write_all(b"go\n")
            .await
            .expect("test: the child reads"); // JUSTIFIED: test fixture
        drop(stdin);
        let out = spawned.wait_with_output().await.expect("test: sh ends"); // JUSTIFIED: test fixture
        let child: i32 = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .expect("test: ps prints a nice value"); // JUSTIFIED: test fixture
        let parent = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        assert!(
            child > parent,
            "child nice {child} is below parent nice {parent}"
        );
    }
}
