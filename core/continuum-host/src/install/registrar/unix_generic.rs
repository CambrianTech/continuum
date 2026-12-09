//! Non-macOS, non-Windows stub: the Linux registrar arm is not yet in continuum.

use std::path::{Path, PathBuf};

use super::{RegistrarMode};

pub fn run_registrar(_source_dir: &Path, _airc_path: &Path, _mode: RegistrarMode) -> Result<(), String> {
    Err("continuum install: the Linux registrar arm is not in the binary yet (the systemd + linger arm is owed); macOS and Windows are here".to_string())
}
