//! Where the compiled engine is kept between builds, and whether what is kept is what this build would make.
//!
//! Cargo keeps this crate's native output in one target directory, and CI's cache keeps no output of a crate of ours, so
//! the fork's C++ and CUDA were compiled again by every canary build: 52.6 of the 82 minutes of the Windows job (job
//! 161912882115, 2026-12-28). A directory named by [`DIR_ENV`] holds that output beside the identity of everything that decides
//! its bytes. The same identity: what is there is linked and nothing is compiled. Any difference: it is built there again.
//! The fork with edits of its own has no identity, so it is always built, in Cargo's directory.
//!
//! One build owns the directory from here until its link is done, and a build script cannot hold it that long, so only a CI job
//! may name one: its runner builds one thing. Sharing between a node's worktrees needs a directory per identity, never
//! rewritten (card c71e1387; Codex on #6723).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

use super::msvc_cache;

/// The directory; unset, nothing is kept outside Cargo's own.
pub const DIR_ENV: &str = "CONTINUUM_NATIVE_LLAMA";

pub struct Kept {
    dir: PathBuf,
    identity: String,
}

fn said(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?; // no such program here: nothing is known of it
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The fork's commit, when its tree is that commit and nothing else.
fn commit_of(fork: &Path) -> Option<String> {
    let at = fork.to_str()?;
    let edits = said("git", &["-C", at, "status", "--porcelain"])?;
    if edits.is_empty() { said("git", &["-C", at, "rev-parse", "HEAD"]) } else { None }
}

/// What the compiler an environment variable names says it is: a name stays the same when what it names is replaced.
fn named_compiler(variable: &str) -> Option<String> {
    said(env::var_os(variable)?.to_str()?, &["--version"])
}

/// Whether the host's own CPU decides the bytes: an x86 build that is not portable is compiled for the CPU it runs on.
fn for_this_cpu_alone() -> bool {
    env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") && env::var(super::cpu_target::PORTABLE_ENV).as_deref() != Ok("1")
}

/// Everything else that decides the bytes. What a line says is compared whole, so a reader can see what differed.
fn decided_by(toolchain: &str) -> String {
    let mut lines = vec![
        format!("cmake {:?}", said("cmake", &["--version"])),
        format!("cc {:?}", said("cc", &["--version"])),
        format!("CC {:?}", named_compiler("CC")),
        format!("CXX {:?}", named_compiler("CXX")),
        format!("sdk {:?}", said("xcrun", &["--show-sdk-version"])),
        format!("nvcc {:?}", said("nvcc", &["--version"])),
        toolchain.to_owned(),
        include_str!("build.rs").to_owned(),
        include_str!("cpu_target.rs").to_owned(),
    ];
    let named = ["TARGET", "HOST", "OPT_LEVEL", "DEBUG", "CARGO_CFG_TARGET_FEATURE", "CC", "CXX", "CFLAGS", "CXXFLAGS",
        "CMAKE_CUDA_ARCHITECTURES", "MACOSX_DEPLOYMENT_TARGET", "SDKROOT", "DEVELOPER_DIR", super::cpu_target::PORTABLE_ENV];
    lines.extend(named.map(|name| format!("{name}={:?}", env::var_os(name))));
    let mut features: Vec<_> = env::vars_os().filter_map(|(name, _)| name.into_string().ok()).filter(|name| name.starts_with("CARGO_FEATURE_")).collect();
    features.sort();
    lines.extend(features);
    lines.join("\n")
}

impl Kept {
    /// The kept output this build may use; `None` when none was asked for, or the fork is not one commit.
    pub fn asked(fork: &Path, toolchain: &str) -> Option<Self> {
        println!("cargo:rerun-if-env-changed={DIR_ENV}");
        let dir = PathBuf::from(env::var_os(DIR_ENV).filter(|dir| !dir.is_empty())?);
        if env::var_os("GITHUB_ACTIONS").is_none() {
            println!("cargo:warning={DIR_ENV} is not taken: builds that share it would replace the libraries another is linking");
            return None;
        }
        if for_this_cpu_alone() {
            println!("cargo:warning=the engine is compiled here and not kept: it is for this CPU alone");
            return None;
        }
        let Some(commit) = commit_of(fork) else {
            println!("cargo:warning=the engine is compiled here and not kept: the fork's tree is not one commit");
            return None;
        };
        Some(Self { dir, identity: format!("fork {commit}\n{}", decided_by(toolchain)) })
    }

    /// The output's directory, built by `build` unless it already is this build's.
    pub fn output(&self, build: impl FnOnce(&Path) -> PathBuf) -> io::Result<PathBuf> {
        fs::create_dir_all(&self.dir)?;
        println!("cargo:rerun-if-changed={}", self.dir.join(msvc_cache::STAMP).display()); // gone or another's: look again
        if msvc_cache::holds(&self.dir, &self.identity)? {
            return Ok(self.dir.clone());
        }
        msvc_cache::prepare(&self.dir, &self.identity)?;
        let built = build(&self.dir);
        msvc_cache::record(&self.dir, &self.identity)?;
        Ok(built)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: an engine compiled again when nothing changed, or another build's linked as this one's.
    #[test]
    fn the_same_build_is_kept_and_any_other_is_built() {
        let dir = env::temp_dir().join(format!("continuum-native-output-{}", std::process::id()));
        let times = std::cell::Cell::new(0);
        let build = |identity: &str| {
            let kept = Kept { dir: dir.clone(), identity: identity.to_owned() };
            kept.output(|at| {
                times.set(times.get() + 1);
                fs::create_dir_all(at.join("lib")).unwrap();
                fs::write(at.join("lib").join("engine.a"), identity).unwrap();
                at.to_owned()
            }).unwrap()
        };
        let read = || fs::read_to_string(dir.join("lib").join("engine.a")).unwrap();
        for (identity, built) in [("one", 1), ("one", 1), ("two", 2), ("one", 3)] {
            assert_eq!(build(identity), dir);
            assert_eq!((read().as_str(), times.get()), (identity, built));
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
