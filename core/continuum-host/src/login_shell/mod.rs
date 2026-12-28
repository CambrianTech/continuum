//! How a resident's command runs: in the user's own login environment, always in bash. The environment comes from
//! the user's login shell, so every persona inherits their PATH and every program they installed (measured
//! 2026-08-11: a login zsh resolves uv/cargo/node; a non-login shell resolves none). The language is always bash:
//! a citizen's `echo '===' ; grep … | head` run in a login zsh broke on `==`/`=word` expansion (M5 2026-10-17, three
//! residents, a lost turn each), so the login shell only loads the profile and execs `bash` on the command, which
//! travels in `CONTINUUM_SHELL_COMMAND` so no quoting layer can mangle it. What differs by OS: Unix asks `$SHELL`;
//! Windows runs the located bash directly (its environment model differs and `$SHELL` is absent).

use std::ffi::OsString;
use std::path::PathBuf;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(not(unix), path = "other.rs")]
mod os;

/// The program to run and its arguments before the command. Two arguments mean the command travels in
/// `CONTINUUM_SHELL_COMMAND`; one (`-c` or `-lc`) means it is appended as the last argument.
pub struct Invocation {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

/// The invocation for a command in the user's login environment, run by `bash`.
pub fn invocation(bash: PathBuf) -> Invocation {
    os::invocation(bash)
}
