use super::NotMoved;
use std::path::Path;

pub(super) fn rename_held(from: &Path, to: &Path) -> Result<(), NotMoved> {
    std::fs::rename(from, to).map_err(NotMoved::Failed)
}
