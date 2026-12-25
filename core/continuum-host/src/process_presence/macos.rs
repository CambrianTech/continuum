use super::Presence;

/// `P_WEXIT` (sys/proc.h): the process has begun to exit and the kernel has not finished with it.
const EXITING: libc::c_int = 0x2000;

/// The head of the kernel's `kinfo_proc` (sys/sysctl.h, sys/proc.h), which the `libc` crate does not declare
/// for macOS: only the fields read here are named. Its size and the pid it carries are checked on every read,
/// so a layout this does not match is `Unreadable`, never a wrong answer.
#[repr(C)]
struct KinfoProc {
    _links: [u64; 2],
    _vmspace: u64,
    _sigacts: u64,
    flag: libc::c_int,
    stat: libc::c_char,
    pid: libc::pid_t,
    _rest: [u8; 604],
}

/// What a process-table row says. A zombie keeps `P_WEXIT` set (measured below), so the zombie is read first.
pub(super) fn row(stat: u32, flag: libc::c_int) -> Presence {
    match (stat == libc::SZOMB, flag & EXITING != 0) {
        (true, _) => Presence::Unreaped,
        (false, true) => Presence::Exiting,
        (false, false) => Presence::Present,
    }
}

/// The kernel's own row for `pid` (`sysctl kern.proc.pid`), readable for any user's process. `kill(pid, 0)`
/// and `proc_pidinfo` cannot tell these apart: measured on the M5 2026-12-24 with a child that held 3 GB,
/// during the 47 ms the kernel spent tearing it down the row read running with `P_WEXIT` while `kill` succeeded
/// and `proc_pidinfo` failed with `ESRCH`, exactly as they do for the zombie it then became.
pub(super) fn kernel_says(pid: u32) -> Presence {
    let Ok(wanted) = libc::pid_t::try_from(pid) else {
        return Presence::Absent; // no pid is this large
    };
    let mut name = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, wanted];
    let mut len = std::mem::size_of::<KinfoProc>();
    // SAFETY: KinfoProc is plain old data and all zeroes is a valid value of it.
    let mut found: KinfoProc = unsafe { std::mem::zeroed() };
    // SAFETY: a read-only query; the kernel writes at most `len` bytes into `found` and sets `len` to what it wrote.
    let rc = unsafe { libc::sysctl(name.as_mut_ptr(), 4, std::ptr::addr_of_mut!(found).cast(), &mut len, std::ptr::null_mut(), 0) };
    match (rc, len) {
        (0, 0) => Presence::Absent, // the kernel answered, with no row
        (0, len) if len == std::mem::size_of::<KinfoProc>() && found.pid == wanted => row(found.stat as u32, found.flag),
        _ => Presence::Unreadable,
    }
}
