use std::path::Path;

use super::Space;

/// No capacity shared between mounts is named on this OS.
pub(super) fn of(_mount: &Path) -> Space {
    Space::Own
}
