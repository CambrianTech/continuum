use super::*;

impl std::str::FromStr for ServiceProfile {
    type Err = ServiceProfileParseError;
    /// Parse a comma-separated group list (`runtime-shell,grid-transport,cognition`).
    /// Empty / `all` / `full` → every group (the monolith default).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("all") || s.eq_ignore_ascii_case("full") {
            return Ok(ServiceProfile::all());
        }
        let groups = s
            .split(',')
            .map(|g| g.trim().parse::<ServiceGroup>())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ServiceProfile::from_groups(groups))
    }
}

#[derive(Debug, thiserror::Error)]
#[error("unknown service group {0:?} — valid: runtime-shell, resource-gov, inference, cognition, forge, grid-transport, live (or 'all')")]
pub struct ServiceProfileParseError(pub String);

/// Every module name the substrate knows about — derived from
/// `MODULES`, not a parallel list. Used by the
/// `expected_modules_snapshot` integration test (A.2.2) as the
/// snapshot baseline.
pub fn all_known_modules() -> Vec<&'static str> {
    MODULES.iter().map(|spec| spec.name).collect()
}

