use std::path::PathBuf;

use super::Invocation;

pub(super) fn invocation(bash: PathBuf) -> Invocation {
    Invocation {
        program: bash,
        args: vec!["-c".into()],
    }
}
