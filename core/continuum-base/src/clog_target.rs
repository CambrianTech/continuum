//! The ONE name of the clog's tracing target, at the floor of the core so every crate that emits or
//! routes it can share a single definition. Kernel's logging layer owns the route (clog_layer.rs) and
//! continuum-machine's pressure broker emits alerts on the same target, but machine cannot name kernel —
//! so the name lives here, below both, and each crate references this one constant (#6747 cut-4 follow-up).

/// The target every `clog_*` / `log_*` event carries. If this changes, every routed line moves with it:
/// the kernel's layer picks its events by this target and the fmt layer filters them out of the firehose.
pub const CLOG_TARGET: &str = "continuum::clog";