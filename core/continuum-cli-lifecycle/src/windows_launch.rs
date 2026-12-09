//! Moved to `continuum_host::owned_launch` (card dd66e5e0). Its remaining callers (boot_plan, core_service,
//! launch, the CLI root) move onto it one file per PR; this re-export is deleted with the last of them.

pub use continuum_host::owned_launch::{
    spawn_logged, spawn_owned_logged, LaunchedCore, OwnedProcessTree,
};
