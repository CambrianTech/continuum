//! Supervisor and installation operations that differ by OS. The common contract lives here;
//! platform differences are in unix.rs / windows.rs. Code outside this crate never branches on
//! `#[cfg(windows)]` for these capabilities — it calls into this module instead.

pub use os::*;

mod os {
    #[cfg(unix)]
    mod unix;
    #[cfg(windows)]
    mod windows;

    #[cfg(unix)]
    pub use unix::*;
    #[cfg(windows)]
    pub use windows::*;
}
