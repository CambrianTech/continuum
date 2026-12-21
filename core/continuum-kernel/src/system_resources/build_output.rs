//! What is derived in a workspace, decided by the declarations that already exist, never by a directory's name (a
//! repo's `build/` may be its author's source) and never by a per-language table (SHARED-RESOURCES.md, "Nothing names a
//! language, a toolchain or a kind of work"):
//!
//! - inside a repository, its own ignore rules: what the author told git is not source (`.gitignore` at any depth,
//!   `.git/info/exclude`), read in-process by ripgrep's matcher, the same rules `git status` applies when the
//!   workspace pool decides what in a checkout is her work;
//! - anywhere, the cachedir specification's tag (bford.info/cachedir), which a tool writes to say "regenerable";
//! - Cargo's target, recognised apart only because its custody pool holds Cargo's build locks while it takes one.
//!
//! A derived tree is measured apart from her work and kept out of backups and indexers.

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Why a tree is derived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Derived {
    /// Cargo's target dir: the cachedir tag beside `.rustc_info.json`.
    Cargo,
    /// A tool following the cachedir specification marked it.
    CacheDir,
    /// The repository it sits in ignores it.
    Ignored,
}

impl Derived {
    /// Its name in a probe.
    pub fn name(self) -> &'static str {
        match self {
            Self::Cargo => "cargo-target",
            Self::CacheDir => "cachedir-tagged",
            Self::Ignored => "repository-ignored",
        }
    }
}

/// The cachedir specification's signature, the first line of a `CACHEDIR.TAG`.
pub(crate) const CACHEDIR_SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// What a tree's own markers say, with no repository consulted (a tree outside any checkout).
pub fn marked(dir: &Path) -> Option<Derived> {
    let tagged = std::fs::read_to_string(dir.join("CACHEDIR.TAG")).is_ok_and(|tag| tag.starts_with(CACHEDIR_SIGNATURE));
    match (tagged, tagged && dir.join(".rustc_info.json").is_file()) {
        (_, true) => Some(Derived::Cargo),
        (true, false) => Some(Derived::CacheDir),
        (false, false) => None,
    }
}

/// The ignore rules in force for a directory: each repository's and nested `.gitignore`'s matcher, outermost first.
type Rules = Option<Arc<Vec<Gitignore>>>;

/// The declarations met during one walk, remembered per directory so each `.gitignore` is read once and a
/// directory's rules come from its parent's in one lookup (a walk visits a parent before its children).
#[derive(Default)]
pub struct Declarations(parking_lot::Mutex<HashMap<PathBuf, Rules>>);

impl Declarations {
    /// Why `dir` is derived, if it is: its own markers first, then the rules of the repository it sits in.
    pub fn derived(&self, dir: &Path) -> Option<Derived> {
        // a repository's own store is her history, and git's ignore rules never apply inside it (the M5 12-06: a
        // `tags` rule claimed `.git/refs/tags`)
        if dir.components().any(|component| component.as_os_str() == ".git") {
            return None;
        }
        marked(dir).or_else(|| {
            let rules = self.rules_of(dir.parent()?)?;
            let ignored = rules.iter().rev().map(|rules| rules.matched(dir, true)).find(|verdict| !verdict.is_none());
            matches!(ignored, Some(Match::Ignore(_))).then_some(Derived::Ignored)
        })
    }

    /// The rules in force inside `dir`: its parent's, plus its own `.gitignore`; a repository root starts a chain.
    fn rules_of(&self, dir: &Path) -> Rules {
        if let Some(known) = self.0.lock().get(dir) {
            return known.clone();
        }
        let repository = dir.join(".git").exists();
        let inherited = if repository { None } else { dir.parent().and_then(|parent| self.rules_of(parent)) };
        let own = (repository || inherited.is_some()).then(|| {
            let mut builder = GitignoreBuilder::new(dir);
            let mut declared = builder.add(dir.join(".gitignore")).is_none();
            if repository && dir.join(".git/info/exclude").is_file() {
                declared |= builder.add(dir.join(".git/info/exclude")).is_none();
            }
            declared.then(|| builder.build().ok()).flatten()
        }).flatten();
        let rules = match (inherited, own) {
            (inherited, None) => inherited,
            (None, Some(own)) => Some(Arc::new(vec![own])),
            (Some(inherited), Some(own)) => {
                let mut chain = inherited.as_ref().clone();
                chain.push(own);
                Some(Arc::new(chain))
            }
        };
        self.0.lock().insert(dir.to_path_buf(), rules.clone());
        rules
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a resident's source in a directory merely NAMED like build output treated as disposable, a
    // directory her repository ignores (node_modules, .venv, dist, whatever the language) counted as her work, or a
    // re-included path (`!keep/`) treated as ignored
    #[test]
    fn the_repository_declares_what_is_derived_and_a_name_alone_is_work() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("app");
        let dir = |relative: &str| {
            let path = repo.join(relative);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        dir(".git/info");
        dir(".git/refs/tags");
        std::fs::write(repo.join(".gitignore"), "node_modules/\n.venv/\n/dist\nout*/\n!out-keep/\n").unwrap();
        std::fs::write(repo.join(".git/info/exclude"), "scratch-cache/\n").unwrap();
        std::fs::write(dir("web").join(".gitignore"), ".next/\n").unwrap();
        let declarations = Declarations::default();
        for ignored in ["node_modules", ".venv", "dist", "out-1", "scratch-cache", "web/.next", "web/node_modules"] {
            assert_eq!(declarations.derived(&dir(ignored)), Some(Derived::Ignored), "{ignored}");
        }
        for work in ["build", "src", "out-keep", "web/src", "web/dist"] {
            assert_eq!(declarations.derived(&dir(work)), None, "{work} is her work");
        }

        // regression for the M5 12-06: a parent rule must never claim inside a repository's own store
        std::fs::write(repo.join(".gitignore"), "node_modules/\n.venv/\n/dist\nout*/\n!out-keep/\ntags\n").unwrap();
        assert_eq!(Declarations::default().derived(&repo.join(".git/refs/tags")), None, "her history is never derived");

        let outside = root.path().join("loose/node_modules");
        std::fs::create_dir_all(&outside).unwrap();
        assert_eq!(declarations.derived(&outside), None, "outside a repository a name proves nothing");
        let tagged = root.path().join("loose/pip-cache");
        std::fs::create_dir_all(&tagged).unwrap();
        std::fs::write(tagged.join("CACHEDIR.TAG"), format!("{CACHEDIR_SIGNATURE}\n")).unwrap();
        assert_eq!(declarations.derived(&tagged), Some(Derived::CacheDir));
        std::fs::write(tagged.join(".rustc_info.json"), b"{}").unwrap();
        assert_eq!(marked(&tagged), Some(Derived::Cargo));
    }
}
