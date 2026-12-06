//! What a toolchain built, recognised by the marker that toolchain writes, never by a directory's name: a repo's
//! `build/` or `dist/` may be its author's source, so a name alone proves nothing (SHARED-RESOURCES.md, "Nothing
//! names a language, a toolchain or a kind of work. Those are adapters."). A recognised tree is re-created by its
//! toolchain, so it is never a resident's work, is measured apart from it, and is kept out of backups and indexers.
//! Each adapter is one marker check; adding a toolchain adds one row.

use std::path::Path;

/// The toolchain that wrote a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toolchain {
    /// Cargo's target dir: the cachedir tag beside `.rustc_info.json`.
    Cargo,
    /// A Node package install: npm's `.package-lock.json`, pnpm's `.modules.yaml` or Yarn's `.yarn-state.yml` /
    /// `.yarn-integrity`, written inside every `node_modules` they populate.
    Node,
    /// A Python virtual environment: `pyvenv.cfg` at its root (PEP 405; venv, virtualenv, uv and poetry all write it).
    PythonEnv,
    /// CPython's bytecode cache: `__pycache__` holding only `.pyc` files.
    PythonBytecode,
    /// Any other tool following the cachedir specification (bford.info/cachedir): its signed `CACHEDIR.TAG`.
    CacheDir,
}

/// The cachedir specification's signature, the first line of a `CACHEDIR.TAG`.
pub(crate) const CACHEDIR_SIGNATURE: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// One toolchain and the marker check that proves a tree is its output.
type Adapter = (Toolchain, fn(&Path) -> bool);

const ADAPTERS: [Adapter; 5] = [
    (Toolchain::Cargo, |dir| has_cachedir_tag(dir) && dir.join(".rustc_info.json").is_file()),
    (Toolchain::Node, |dir| {
        dir.file_name().is_some_and(|name| name == "node_modules")
            && [".package-lock.json", ".modules.yaml", ".yarn-state.yml", ".yarn-integrity"].iter().any(|marker| dir.join(marker).is_file())
    }),
    (Toolchain::PythonEnv, |dir| dir.join("pyvenv.cfg").is_file()),
    (Toolchain::PythonBytecode, |dir| {
        dir.file_name().is_some_and(|name| name == "__pycache__")
            && std::fs::read_dir(dir).is_ok_and(|entries| {
                entries.flatten().all(|entry| entry.path().extension().is_some_and(|extension| extension == "pyc"))
            })
    }),
    (Toolchain::CacheDir, has_cachedir_tag),
];

fn has_cachedir_tag(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join("CACHEDIR.TAG")).is_ok_and(|tag| tag.starts_with(CACHEDIR_SIGNATURE))
}

/// Which toolchain built `dir`, if one did. The first adapter whose marker is present names it (Cargo before the
/// generic cachedir tag, which Cargo also writes).
pub fn recognise(dir: &Path) -> Option<Toolchain> {
    ADAPTERS.iter().find(|(_, built)| built(dir)).map(|(toolchain, _)| *toolchain)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a resident's source in a directory named like build output (`build/`, `dist/`, a
    // `node_modules` she wrote by hand) treated as disposable, or a real toolchain's output counted as her work
    #[test]
    fn each_toolchain_is_known_by_its_marker_and_a_name_alone_is_work() {
        let root = tempfile::tempdir().unwrap();
        let made = |relative: &str, files: &[(&str, &[u8])]| {
            let dir = root.path().join(relative);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, body) in files {
                std::fs::write(dir.join(name), body).unwrap();
            }
            dir
        };
        let tag: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55\n";
        assert_eq!(recognise(&made("a/target", &[("CACHEDIR.TAG", tag), (".rustc_info.json", b"{}")])), Some(Toolchain::Cargo));
        assert_eq!(recognise(&made("b/node_modules", &[(".package-lock.json", b"{}")])), Some(Toolchain::Node));
        assert_eq!(recognise(&made("c/.venv", &[("pyvenv.cfg", b"home = /usr/bin")])), Some(Toolchain::PythonEnv));
        assert_eq!(recognise(&made("d/__pycache__", &[("m.cpython-312.pyc", b"")])), Some(Toolchain::PythonBytecode));
        assert_eq!(recognise(&made("e/.cache/pip", &[("CACHEDIR.TAG", tag)])), Some(Toolchain::CacheDir));

        assert_eq!(recognise(&made("f/build", &[("notes.md", b"mine")])), None);
        assert_eq!(recognise(&made("g/dist", &[("index.js", b"mine")])), None);
        assert_eq!(recognise(&made("h/node_modules", &[("mine.js", b"hand-written")])), None);
        assert_eq!(recognise(&made("i/__pycache__", &[("todo.txt", b"mine")])), None);
    }
}
