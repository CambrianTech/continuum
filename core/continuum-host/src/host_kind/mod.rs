//! Which kind of host this is, as a value. The CLI's lifecycle logic is one flow for every machine;
//! where a step exists on only some hosts (a service handoff, an engine companion, a source-built
//! engine) it asks the host instead of carrying a `cfg` in the flow. No OS call differs here, so
//! there is no unix.rs/windows.rs: the answer is the one the toolchain already compiled in.

/// The machine families the core ships for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKind {
    Windows,
    MacOs,
    Linux,
}

impl HostKind {
    /// The host this binary runs on; `None` on an OS the core does not ship for.
    pub fn current() -> Option<Self> {
        Self::named(std::env::consts::OS)
    }

    /// The kind `std::env::consts::OS` spells.
    pub fn named(os: &str) -> Option<Self> {
        match os {
            "windows" => Some(Self::Windows),
            "macos" => Some(Self::MacOs),
            "linux" => Some(Self::Linux),
            _ => None,
        }
    }

    /// Whether `continuum reboot --service` can hand a core to a supervisor here
    /// (the Windows installer's scheduled task, a macOS launchd job).
    pub fn has_service_handoff(self) -> bool {
        matches!(self, Self::Windows | Self::MacOs)
    }
}

/// The current host is Windows.
pub fn is_windows() -> bool {
    HostKind::current() == Some(HostKind::Windows)
}

/// The current host can hand a core to a supervisor service.
pub fn has_service_handoff() -> bool {
    HostKind::current().is_some_and(HostKind::has_service_handoff)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: an OS spelling mapped to the wrong family, or a handoff granted to Linux.
    #[test]
    fn families_and_service_handoff() {
        assert_eq!(HostKind::named("windows"), Some(HostKind::Windows));
        assert_eq!(HostKind::named("macos"), Some(HostKind::MacOs));
        assert_eq!(HostKind::named("freebsd"), None);
        assert!(HostKind::Windows.has_service_handoff() && HostKind::MacOs.has_service_handoff());
        assert!(!HostKind::Linux.has_service_handoff());
    }
}
