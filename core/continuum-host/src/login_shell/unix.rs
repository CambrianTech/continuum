use std::path::{Path, PathBuf};

use super::Invocation;

pub(super) fn invocation(bash: PathBuf) -> Invocation {
    match std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty() && Path::new(shell).exists())
    {
        Some(user_shell) => Invocation {
            program: PathBuf::from(user_shell),
            args: vec![
                "-lc".into(),
                format!(
                    "exec '{}' -c \"$CONTINUUM_SHELL_COMMAND\"",
                    bash.display().to_string().replace('\'', "'\\''")
                )
                .into(),
            ],
        },
        None => Invocation {
            program: bash,
            args: vec!["-lc".into()],
        },
    }
}
