//! A child the core spawned moves below the foreground right after its spawn (`continuum_host::process_class`): every
//! spawner calls this on the child it just started, so the spawn itself stays a `posix_spawn`, never a `fork()` of
//! the whole core.

/// Lower the child the core just spawned (`pid` is `None` once it already ended: nothing runs to lower). An OS that
/// refuses says so by probe; the child runs on at the core's priority.
pub fn lower(pid: Option<u32>, label: &str) {
    let Some(pid) = pid else { return };
    if let Err(error) = continuum_host::process_class::below_the_foreground(pid) {
        continuum_base::probe!(
            class = "process.class.not_lowered",
            pid,
            label = %label,
            error = %error,
            "a child runs at the core's priority: the OS refused to lower it"
        );
    }
}
