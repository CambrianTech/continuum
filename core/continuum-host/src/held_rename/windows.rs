use super::NotMoved;
use std::path::Path;

pub(super) fn rename_held(_from: &Path, _to: &Path) -> Result<(), NotMoved> {
    Err(NotMoved::Unsupported)
}
