//! The continuum home: `$CONTINUUM_HOME`, else `~/.continuum`. The one rule, at the floor, so
//! everything that reads the home's files resolves the same tree: the kernel's
//! `paths::continuum_home` (which adds its test-build homes in between), and this crate's own
//! `config_env` and `secrets`, which used to build `~/.continuum` by hand and so ignored
//! `$CONTINUUM_HOME` (card f04a437f, line 7).

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use thiserror::Error;

/// Errors that arise while resolving the continuum home directory.
#[derive(Debug, PartialEq, Error)]
pub enum HomeError {
    /// No home directory could be resolved: neither `$CONTINUUM_HOME` nor `~/.continuum`.
    #[error("no home dir found — set $CONTINUUM_HOME or ensure ~/.continuum is reachable")]
    NotFound,

    /// The retired `$CONTINUUM_ROOT` points to a different tree than the one resolved.
    #[error(
        "$CONTINUUM_ROOT={0} is no longer read: the continuum home is $CONTINUUM_HOME, \
         else ~/.continuum ({1}). Set CONTINUUM_HOME={0} to keep that tree, or unset \
         CONTINUUM_ROOT; nothing was moved"
    )]
    RetiredRootConflict(PathBuf, PathBuf),
}

/// The continuum home as a production process resolves it.
pub fn continuum_home() -> Result<PathBuf, HomeError> {
    continuum_home_with(|| None)
}

/// The continuum home with one step between an explicit `$CONTINUUM_HOME` and the
/// `~/.continuum` default: the kernel's per-process test home, so a test binary never reaches
/// the operator's state. A retired `$CONTINUUM_ROOT` naming another tree is refused either way.
pub fn continuum_home_with(
    before_default: impl FnOnce() -> Option<PathBuf>,
) -> Result<PathBuf, HomeError> {
    let home = set(std::env::var_os("CONTINUUM_HOME"))
        .map(PathBuf::from)
        .or_else(before_default)
        .or_else(|| dirs::home_dir().map(|h| h.join(".continuum")))
        .ok_or(HomeError::NotFound)?;
    retired_root(set(std::env::var_os("CONTINUUM_ROOT")).as_deref(), &home)?;
    Ok(home)
}

/// Where camera frames are named under a continuum home, each bridge connection of a core in a directory of its own
/// (continuum-live `media::camera_files`). Spelled once, so the core that names frames there and the disk row
/// that weighs them (`standard_tracked_dirs`, class `frame-blocks`) mean the same tree.
pub fn frames_under(home: &Path) -> PathBuf {
    home.join("sockets").join("frames")
}

/// An environment value that is set and not empty: an empty one is unset, as the shell's
/// `${VAR:-default}` and `[ -n "$VAR" ]` read it, so the core and the lifecycle scripts never
/// resolve two different homes from one environment (Codex on #5420).
fn set(value: Option<OsString>) -> Option<OsString> {
    value.filter(|v| !v.is_empty())
}

/// `$CONTINUUM_ROOT` was a second name for the continuum home and is no longer read (line 7). Set
/// to anything but the home this process resolved, it would silently open another state tree, so
/// it is refused, naming the one setting that keeps the operator on the tree they meant. Nothing
/// is moved.
fn retired_root(root: Option<&OsStr>, home: &PathBuf) -> Result<(), HomeError> {
    if let Some(root) = root {
        let root_path = PathBuf::from(root);
        if root_path != *home {
            return Err(HomeError::RetiredRootConflict(root_path.clone(), home.clone()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex on #5420): an operator's retired $CONTINUUM_ROOT silently ignored,
    // so the core opens a different state tree. A root that is not the resolved home is refused,
    // naming CONTINUUM_HOME=<that root>; one equal to the home, or none, passes.
    #[test]
    fn a_retired_root_that_names_another_tree_is_refused() {
        let home = PathBuf::from("/home/op/.continuum");
        let refusal = retired_root(Some(OsStr::new("/srv/continuum")), &home).expect_err("another tree"); // JUSTIFIED: test asserts the refusal
        assert!(format!("{}", refusal).contains("CONTINUUM_HOME=/srv/continuum"), "{refusal}");
        assert_eq!(retired_root(Some(home.as_os_str()), &home), Ok(()));
        assert_eq!(retired_root(None, &home), Ok(()));
    }

    /// The env var that puts this test's child process in "assert" mode, naming its scratch home.
    const CHILD: &str = "CONTINUUM_BASE_HOME_TEST_CHILD";

    // what this catches (card f04a437f, receipt on enrico 9e303fbad): config.env and secrets read
    // from the operator's ~/.continuum while $CONTINUUM_HOME names another tree. The env is
    // process-global, so the assertions run in a child process (this test binary, re-run on this
    // test alone) with CONTINUUM_HOME set to a scratch home: config_path is that home's file,
    // secrets come from it, and an empty home applies nothing.
    #[test]
    fn config_env_and_secrets_follow_an_explicit_home() {
        if let Some(home) = std::env::var_os(CHILD) {
            let home = PathBuf::from(home);
            assert_eq!(crate::config_env::config_path(), Some(home.join("config.env")));
            if home.join("config.env").exists() {
                assert_eq!(crate::secrets::get_secret("CONTINUUM_F04A437F_TEST_API_KEY"), Some("from-scratch"));
            } else {
                assert!(crate::config_env::read_all().is_empty(), "an empty home applies nothing");
            }
            // Proof the child ran these assertions: a filter that matched no test would pass empty.
            std::fs::write(home.join("child-ran"), "").expect("scratch home is writable"); // expect: test-only scratch dir
            return;
        }
        for with_config in [true, false] {
            let scratch = tempfile::tempdir().expect("temp dir is creatable"); // expect: test-only, the OS temp dir is writable
            if with_config {
                std::fs::write(scratch.path().join("config.env"), "CONTINUUM_F04A437F_TEST_API_KEY=\"from-scratch\"\n")
                    .expect("scratch config.env is writable"); // expect: test-only scratch dir
            }
            let status = std::process::Command::new(std::env::current_exe().expect("the test binary has a path")) // expect: test-only
                .args(["home::tests::config_env_and_secrets_follow_an_explicit_home", "--exact", "--nocapture"])
                .env("CONTINUUM_HOME", scratch.path())
                .env(CHILD, scratch.path())
                .env_remove("CONTINUUM_ROOT")
                .env_remove("CONTINUUM_F04A437F_TEST_API_KEY")
                .status()
                .expect("the child test runs"); // expect: test-only
            assert!(status.success(), "child assertions failed (with_config={with_config})");
            assert!(scratch.path().join("child-ran").exists(), "the child ran no test (with_config={with_config})");
        }
    }

    // what this catches (Codex on #5420): an empty CONTINUUM_HOME read as the path "" and an
    // empty CONTINUUM_ROOT read as set, while the scripts read both as unset. Empty is unset.
    #[test]
    fn an_empty_value_is_unset_as_the_shell_reads_it() {
        assert_eq!(set(Some(OsString::new())), None);
        assert_eq!(set(None), None);
        assert_eq!(set(Some("/srv/c".into())), Some("/srv/c".into()));
    }
}
