//! ONE lock over the process-global home for every test that owns it. It lives in the kernel
//! because `paths` is where the home is resolved and every kernel test that pins it needs this
//! guard without naming a module above.
//!
//! `HOME`, `USERPROFILE`, `HF_HOME` and `CONTINUUM_HOME` are process globals that
//! production reads at many seams (`dirs::home_dir`, `citizen_layer_path`,
//! `huggingface_cache_root`, `config_env`). A test that points them at a tempdir
//! must hold them EXCLUSIVELY for as long as the tempdir lives — and every such test
//! must hold the SAME lock, or a clone under one test's home is torn down by the
//! other test dropping its tempdir mid-write (the runner's "could not open
//! …/objects/pack/tmp_pack_… No such file", #4062 / #4078 / #4082: three private
//! `ENV_LOCK`s and one unlocked `CONTINUUM_HOME` write in the same crate).
//!
//! This module is the one lock and the one guard. Async tests take
//! [`HomeGuard::set`]; sync tests take [`with_test_home`]. Both pin all four
//! variables to the same home (pin, never remove — removing a var does not isolate a
//! test, it moves the read one layer down onto the real machine) and restore them on
//! drop, panic included. Real-toolchain fixtures use [`HomeGuard::preserve`]
//! instead: rustup must inherit the installed home, not another fixture's tempdir.
//! Acquire once at the fixture boundary; guards are exclusive, not reentrant.
//!
//! The same lock serializes every test that mutates OTHER process environment too (e.g.
//! `CONTINUUM_PROBE_DIR`/`CONTINUUM_PROBE_CLASSES`), with [`HomeGuard::preserve_blocking`]:
//! one env lock, not one per variable, or two tests restoring each other's saved values
//! interleave (card cb3221a5).

use std::path::Path;
use std::sync::{Arc, LazyLock};

static HOME_ENV: LazyLock<Arc<tokio::sync::Mutex<()>>> =
    LazyLock::new(|| Arc::new(tokio::sync::Mutex::new(())));

const VARS: [&str; 4] = ["HOME", "USERPROFILE", "HF_HOME", "CONTINUUM_HOME"];

/// Exclusive ownership of the process home for a test's lifetime.
pub struct HomeGuard {
    /// Captured with `var_os` — a present non-Unicode path is restored, never removed.
    prior: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: tokio::sync::OwnedMutexGuard<()>,
}

impl HomeGuard {
    /// Wait for home-mutating fixtures, then retain the restored process home
    /// unchanged across async subprocess execution. Do not nest under another
    /// HomeGuard: the fixture must choose either isolation or preservation.
    pub async fn preserve() -> Self {
        Self {
            prior: Vec::new(),
            _lock: HOME_ENV.clone().lock_owned().await,
        }
    }

    /// [`preserve`](Self::preserve) for a sync test: hold the restored process home
    /// unchanged while the test reads it. A test that READS the home a guarded fixture
    /// may be swapping (`continuum_home`, `HOME`) needs this as much as a writer needs
    /// [`set_blocking`](Self::set_blocking): unguarded, it races the swap (card cb3221a5).
    /// Panics inside an async runtime, as `set_blocking` does.
    pub fn preserve_blocking() -> Self {
        Self {
            prior: Vec::new(),
            _lock: HOME_ENV.clone().blocking_lock_owned(),
        }
    }

    /// Take the lock from an async test (held across awaits).
    pub async fn set(home: &Path) -> Self {
        let lock = HOME_ENV.clone().lock_owned().await;
        Self::pin(home, lock)
    }

    /// Take the lock from a sync test. Panics if called inside an async runtime —
    /// use [`HomeGuard::set`] there.
    pub fn set_blocking(home: &Path) -> Self {
        let lock = HOME_ENV.clone().blocking_lock_owned();
        Self::pin(home, lock)
    }

    fn pin(home: &Path, lock: tokio::sync::OwnedMutexGuard<()>) -> Self {
        let prior = VARS.iter().map(|v| (*v, std::env::var_os(v))).collect();
        std::env::set_var("HOME", home);
        std::env::set_var("USERPROFILE", home);
        std::env::set_var("HF_HOME", home.join(".cache").join("huggingface"));
        std::env::set_var("CONTINUUM_HOME", home.join(".continuum"));
        Self { prior, _lock: lock }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        for (var, value) in self.prior.drain(..) {
            match value {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
}

/// Run `f` with the process home pinned to `home`, under the one lock (sync tests).
pub fn with_test_home<T>(home: &Path, f: impl FnOnce() -> T) -> T {
    let _guard = HomeGuard::set_blocking(home);
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the guard pins every home-shaped variable to the test's home
    // and restores all of them on drop — including CONTINUUM_HOME, the one the citizen
    // layer reads first and the one no prior guard pinned.
    #[test]
    fn the_guard_pins_every_home_variable_and_restores_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = HomeGuard::set_blocking(dir.path());
        let prior = first.prior.clone();
        assert_eq!(std::env::var("HOME").ok().as_deref(), dir.path().to_str());
        assert_eq!(
            std::env::var("CONTINUUM_HOME").ok().as_deref(),
            dir.path().join(".continuum").to_str()
        );
        drop(first);
        // Read the restored values UNDER THE LOCK (a second guard captures them as its
        // prior): every guard restores on drop, so whatever ran in between left them as
        // they were.
        let second = HomeGuard::set_blocking(dir.path());
        assert_eq!(second.prior, prior, "every variable restored");
        drop(second);
        // And an UNWIND restores too: a panic inside the closure drops the guard.
        let unwound = std::panic::catch_unwind(|| {
            with_test_home(dir.path(), || {
                assert_eq!(std::env::var("HOME").ok().as_deref(), dir.path().to_str());
                panic!("the fixture failed mid-clone");
            })
        });
        assert!(unwound.is_err());
        let third = HomeGuard::set_blocking(dir.path());
        assert_eq!(third.prior, prior, "restored on unwind as well");
    }

    // A reader must wait for a temporary home to be restored, and a writer must
    // wait until the real-toolchain fixture releases it. Poll the actual futures
    // under each owner: no scheduler sleeps or timing-dependent race assumption.
    #[tokio::test]
    async fn preserving_home_excludes_temporary_home_for_the_whole_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let writer = HomeGuard::set(dir.path()).await;
        let original = writer.prior.clone();
        let reader = HomeGuard::preserve();
        tokio::pin!(reader);
        assert!(futures::poll!(&mut reader).is_pending());
        drop(writer);
        let reader = reader.await;
        for (name, value) in &original {
            assert_eq!(
                std::env::var_os(name),
                *value,
                "reader sees restored {name}"
            );
        }
        let writer = HomeGuard::set(dir.path());
        tokio::pin!(writer);
        assert!(futures::poll!(&mut writer).is_pending());
        for (name, value) in &original {
            assert_eq!(
                std::env::var_os(name),
                *value,
                "pending writer cannot alter {name}"
            );
        }
        drop(reader);
        let writer = writer.await;
        assert_eq!(
            std::env::var_os("HOME"),
            Some(dir.path().as_os_str().to_owned())
        );
        drop(writer);
    }
}
