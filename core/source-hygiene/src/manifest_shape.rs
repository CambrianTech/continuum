//! Every manifest has one shape, checked rather than remembered.
//!
//! The root `Cargo.toml` says how a build is chosen (target, device backend, node profile, build kind) and
//! the order of a crate's manifest. This rule holds every member to it, so a build stays organized by what
//! decides it and a reader finds the same thing in the same place in all of them:
//!
//! - a crate's tables come in the one order, and none is empty ([`order`]);
//! - a version is written once ([`versions`]): a sibling is `{ workspace = true }`, never a path; a dependency
//!   the root declares is inherited unless the crate takes fewer features, and then at the root's version; a
//!   version two crates write is the root's to hold; the root declares nothing no crate inherits;
//! - a crate that exists on one OS is declared under that OS's `[target]` table ([`by_os`]);
//! - a device backend is a feature of the crates that implement it and of the node's binary, forwarded to
//!   every sibling below that declares it; a crate that only passes one along does not declare it
//!   ([`backends`]);
//! - `members` is floor up: a crate is listed after every sibling it is built on ([`floor_up`]).
//!
//! What it found when written (2026-12-24, all 62 manifests): eight crates declared metal, cuda and vulkan
//! only to pass them along, with 23 of the forwards this rule requires missing; the root declared a SQLite version no
//! crate used while the kernel wrote its own; two crates bound `metal` or `objc` and called neither.
//!
//! Manifests are read with [`crate::crate_policy`]'s reader: std only, like the rest of this crate.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::crate_policy::{array, package_name, section, strip_comments};

/// Why the manifests could not be read as a workspace.
#[derive(Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// The manifest file itself.
    File { manifest: PathBuf, cause: std::io::ErrorKind },
    /// A manifest with no `what`: a table or a key this rule reads.
    Missing { manifest: PathBuf, what: &'static str },
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File { manifest, cause } => write!(f, "{}: {cause}", manifest.display()),
            Self::Missing { manifest, what } => write!(f, "{} has no {what}", manifest.display()),
        }
    }
}

impl std::error::Error for Unreadable {}

/// One table of a manifest: its header and its entries, comments stripped, a value joined across lines.
struct Table {
    header: String,
    entries: Vec<(String, String)>,
}

impl Table {
    fn is_dependencies(&self) -> bool {
        self.header.ends_with("dependencies")
    }
}

/// One member: where it is, its package name and its tables in the order written.
struct Crate {
    dir: String,
    name: String,
    tables: Vec<Table>,
}

impl Crate {
    /// Every dependency entry with the table it is in.
    fn dependencies(&self) -> impl Iterator<Item = (&Table, &str, &str)> {
        self.tables.iter().filter(|table| table.is_dependencies()).flat_map(|table| table.entries.iter().map(move |(name, value)| (table, name.as_str(), value.as_str())))
    }

    /// The siblings this crate is built on: every dependency outside its tests that is a member.
    fn built_on<'a>(&'a self, members: &'a BTreeSet<&'a str>) -> impl Iterator<Item = &'a str> {
        self.dependencies().filter(|(table, name, _)| !table.header.ends_with("dev-dependencies") && *name != self.name && members.contains(name)).map(|(_, name, _)| name)
    }

    fn feature(&self, name: &str) -> Option<&str> {
        self.tables.iter().filter(|table| table.header == "features").flat_map(|table| &table.entries).find(|(feature, _)| feature == name).map(|(_, value)| value.as_str())
    }
}

/// The workspace as this rule reads it.
struct Shape {
    /// In `members` order.
    crates: Vec<Crate>,
    /// `[workspace.dependencies]`.
    declared: Vec<(String, String)>,
    /// `[workspace.metadata.build]`: the node's binaries, the device backends, and the crates of one OS with
    /// what a `[target]` header for that OS says.
    binaries: Vec<String>,
    backends: Vec<String>,
    one_os: Vec<(&'static str, Vec<String>)>,
}

/// The `[workspace.metadata.build]` key naming the crates of one OS, and what a `[target]` header says for it.
const OS: [(&str, &str); 3] = [("macos", "target_os = \"macos\""), ("linux", "target_os = \"linux\""), ("windows", "windows")];

/// A manifest as its tables. An entry is kept once its brackets and long strings have closed.
fn tables(manifest: &str) -> Vec<Table> {
    let mut out: Vec<Table> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in strip_comments(manifest).lines() {
        let text = line.trim();
        let entry = match open.take() {
            Some((key, value)) => Some((key, format!("{value} {text}"))),
            None if text.starts_with('[') => {
                out.push(Table { header: text.trim_matches(|c| c == '[' || c == ']').trim().to_string(), entries: Vec::new() });
                None
            }
            None => text.split_once('=').map(|(key, value)| (key.trim().to_string(), value.trim().to_string())),
        };
        let Some((key, value)) = entry else { continue };
        let closed = |opens: char, closes: char| value.matches(opens).count() == value.matches(closes).count();
        if !(closed('[', ']') && closed('{', '}') && value.matches("\"\"\"").count() % 2 == 0) {
            open = Some((key, value));
        } else if let Some(table) = out.last_mut() {
            // `name.workspace = true` is `name = { workspace = true }`
            table.entries.push(match key.strip_suffix(".workspace") {
                Some(name) => (name.to_string(), "{ workspace = true }".to_string()),
                None => (key, value),
            });
        }
    }
    out
}

fn quoted(text: &str) -> Vec<&str> {
    text.split('"').skip(1).step_by(2).collect()
}

/// The features a dependency entry asks for; none when it names none.
fn features(value: &str) -> BTreeSet<&str> {
    let list = value.match_indices("features").find(|(at, _)| !value[..*at].ends_with('-')).and_then(|(at, _)| value[at..].split_once('[')).and_then(|(_, rest)| rest.split_once(']'));
    list.map(|(list, _)| quoted(list)).into_iter().flatten().collect()
}

/// The version a dependency entry writes.
fn version(value: &str) -> Option<&str> {
    let after = if value.starts_with('"') { value } else { value.split_once("version")?.1 };
    quoted(after).first().copied()
}

fn says(value: &str, key: &str, is: &str) -> bool {
    value.replace(' ', "").contains(&format!("{key}={is}"))
}

/// Where a table comes in a crate's manifest (the root manifest, "A crate's manifest").
fn place(header: &str) -> (u8, u8) {
    let targets = ["lib", "bin", "example", "test", "bench"];
    let os = |cfg: &str| match (cfg.contains("windows") || (cfg.contains("msvc") && !cfg.contains("not(")), cfg.contains("macos"), cfg.contains("linux")) {
        (true, _, _) => 3,
        (false, false, true) => 2,
        (false, true, false) => 1,
        (false, _, _) => 0, // more than one OS
    };
    match header {
        "package" => (0, 0),
        "dependencies" => (2, 0),
        "build-dependencies" => (4, 0),
        "dev-dependencies" => (5, 0),
        "features" => (6, 0),
        _ if header.starts_with("target.") => (3, os(header)),
        _ => match targets.iter().position(|target| *target == header) {
            Some(at) => (1, at as u8), // five targets
            None => (7, 0),            // lints, package.metadata
        },
    }
}

fn read(repo: &Path) -> Result<Shape, Unreadable> {
    let text = |manifest: PathBuf| std::fs::read_to_string(&manifest).map(|text| (manifest.clone(), text)).map_err(|e| Unreadable::File { manifest, cause: e.kind() });
    let (root_manifest, root) = text(repo.join("Cargo.toml"))?;
    let missing = |what: &'static str| Unreadable::Missing { manifest: root_manifest.clone(), what };
    let members = array(&strip_comments(&root), "members").ok_or_else(|| missing("`members`"))?;
    let mut crates = Vec::new();
    for dir in members {
        let (manifest, text) = text(repo.join(&dir).join("Cargo.toml"))?;
        let name = package_name(&text).ok_or(Unreadable::Missing { manifest, what: "package name" })?;
        crates.push(Crate { dir, name, tables: tables(&text) });
    }
    let build = section(&root, "workspace.metadata.build");
    let named = |key: &'static str| array(&build, key).ok_or_else(|| missing(key));
    let declared = tables(&root).into_iter().find(|table| table.header == "workspace.dependencies").map(|table| table.entries).ok_or_else(|| missing("[workspace.dependencies]"))?;
    let mut one_os = Vec::new();
    for (os, header) in OS {
        one_os.push((header, named(os)?));
    }
    Ok(Shape { crates, declared, binaries: named("binaries")?, backends: named("backends")?, one_os })
}

/// A crate's tables out of the one order, and tables that hold nothing.
fn order(shape: &Shape) -> Vec<String> {
    let mut out = Vec::new();
    for member in &shape.crates {
        let mut reached = (0, 0);
        for table in &member.tables {
            let here = place(&table.header);
            if here < reached {
                out.push(format!("{}/Cargo.toml: [{}] comes after a table that belongs below it (the order is in the root Cargo.toml, \"A crate's manifest\")", member.dir, table.header));
            }
            reached = reached.max(here);
            if table.entries.is_empty() {
                out.push(format!("{}/Cargo.toml: [{}] is empty: delete it", member.dir, table.header));
            }
        }
    }
    out
}

/// A version written anywhere but its one place.
fn versions(shape: &Shape) -> Vec<String> {
    let declared: BTreeMap<&str, &str> = shape.declared.iter().map(|(name, value)| (name.as_str(), value.as_str())).collect();
    let mut out = Vec::new();
    let mut inherited = BTreeSet::new();
    let mut written: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for member in &shape.crates {
        for (_, name, value) in member.dependencies() {
            if says(value, "workspace", "true") {
                inherited.insert(name);
            } else if says(value, "path", "\"") {
                out.push(format!("{}/Cargo.toml: `{name}` is named by path: a sibling is `{{ workspace = true }}`, its path written once in the root", member.dir));
            } else if let Some(root) = declared.get(name) {
                let fewer = features(root).difference(&features(value)).next().is_some() || (says(value, "default-features", "false") && !says(root, "default-features", "false"));
                if !fewer {
                    out.push(format!("{}/Cargo.toml: `{name}` writes its own entry and takes nothing less than the workspace's: say `{{ workspace = true }}`", member.dir));
                } else if version(value) != version(root) {
                    out.push(format!("{}/Cargo.toml: `{name}` is at {:?} here and {:?} in the workspace: one version", member.dir, version(value), version(root)));
                }
            } else {
                written.entry(name).or_default().insert(member.dir.as_str());
            }
        }
    }
    for (name, crates) in written.iter().filter(|(_, crates)| crates.len() > 1) {
        out.push(format!("`{name}` has its version written in {crates:?}: declare it once under [workspace.dependencies]"));
    }
    for (name, _) in shape.declared.iter().filter(|(name, value)| !says(value, "path", "\"") && !inherited.contains(name.as_str())) {
        out.push(format!("[workspace.dependencies] declares `{name}` and no crate inherits it: delete it"));
    }
    out
}

/// A crate that exists on one OS, declared outside that OS's `[target]` table.
fn by_os(shape: &Shape) -> Vec<String> {
    let mut out = Vec::new();
    for member in &shape.crates {
        for (table, name, _) in member.dependencies() {
            for (header, _) in shape.one_os.iter().filter(|(header, crates)| crates.iter().any(|only| only == name) && !(table.header.starts_with("target.") && table.header.contains(header))) {
                out.push(format!("{}/Cargo.toml: `{name}` is under [{}]; it exists on one OS and belongs under a [target] table whose cfg says `{header}`", member.dir, table.header));
            }
        }
    }
    out
}

/// A device backend declared by a crate that only passes it along, or not forwarded to a sibling below.
fn backends(repo: &Path, shape: &Shape) -> Vec<String> {
    let members: BTreeSet<&str> = shape.crates.iter().map(|member| member.name.as_str()).collect();
    let by_name: BTreeMap<&str, &Crate> = shape.crates.iter().map(|member| (member.name.as_str(), member)).collect();
    let mut out = Vec::new();
    for member in &shape.crates {
        for backend in &shape.backends {
            let Some(value) = member.feature(backend) else { continue };
            let enables = quoted(value);
            for below in member.built_on(&members).filter(|below| by_name.get(below).is_some_and(|sibling| sibling.feature(backend).is_some())) {
                if !enables.iter().any(|item| item.replace('?', "") == format!("{below}/{backend}")) {
                    out.push(format!("{}/Cargo.toml: `{backend}` does not forward to `{below}/{backend}`, which this crate is built on", member.dir));
                }
            }
            let passes_along = enables.iter().all(|item| item.split_once('/').is_some_and(|(to, feature)| feature == backend && members.contains(to.trim_end_matches('?'))));
            let implements = || crate::collect_files(repo, &member.dir).iter().any(|file| file.raw.contains(&format!("feature = \"{backend}\"")));
            if passes_along && !shape.binaries.contains(&member.name) && !implements() {
                out.push(format!("{}/Cargo.toml: `{backend}` only passes the backend along: delete it (a build names it on the implementing crate, `--features continuum-engine/{backend}`)", member.dir));
            }
        }
    }
    out
}

/// A member listed before a sibling it is built on.
fn floor_up(shape: &Shape) -> Vec<String> {
    let members: BTreeSet<&str> = shape.crates.iter().map(|member| member.name.as_str()).collect();
    let listed: BTreeMap<&str, usize> = shape.crates.iter().enumerate().map(|(at, member)| (member.name.as_str(), at)).collect();
    let mut out = Vec::new();
    for (at, member) in shape.crates.iter().enumerate() {
        let after: BTreeSet<&str> = member.built_on(&members).filter(|below| listed.get(below).is_some_and(|listed| *listed > at)).collect();
        for below in after {
            out.push(format!("`members` lists {} before `{below}`, which it is built on: the list is floor up", member.dir));
        }
    }
    out
}

/// Everything in `repo`'s manifests that is out of shape.
pub fn gaps(repo: &Path) -> Result<Vec<String>, Unreadable> {
    let shape = read(repo)?;
    Ok([order(&shape), versions(&shape), by_os(&shape), backends(repo, &shape), floor_up(&shape)].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a manifest drifting from the one shape: tables out of order, a version written in a
    // crate, an OS-only crate declared for every OS, a backend passed along or left out of a chain.
    #[test]
    fn every_manifest_has_the_workspace_shape() {
        let Some(repo) = crate::repo_root() else {
            panic!("no repository root above the audited crate: the manifests cannot be read");
        };
        let gaps = gaps(&repo).unwrap_or_else(|e| panic!("{e}"));
        assert!(gaps.is_empty(), "manifests out of shape:\n  {}", gaps.join("\n  "));
    }

    // what this catches: the reader drifting from the shapes manifests use, so a table reads empty and every
    // gap goes silent. One workspace with one of each fault; each must be named, and its clean twin has none.
    #[test]
    fn each_fault_is_named_and_a_clean_workspace_has_none() {
        let repo = std::env::temp_dir().join(format!("manifest-shape-{}", std::process::id()));
        let write = |at: &str, text: &str| {
            let path = repo.join(at);
            let made = path.parent().map(std::fs::create_dir_all).unwrap_or_else(|| panic!("test: {at} has no parent"));
            made.and_then(|()| std::fs::write(&path, text)).unwrap_or_else(|e| panic!("test: {at}: {e}"));
        };
        let root = |members: &str, extra: &str| {
            format!("[workspace]\nmembers = [{members}]\n[workspace.dependencies]\nfloor = {{ path = \"core/floor\" }}\nengine = {{ path = \"core/engine\" }}\nserde = {{ version = \"1\", features = [\"derive\", \"rc\"] }}\nmetal = \"0.32\"\n{extra}[workspace.metadata.build]\nbinaries = [\"node\"]\nbackends = [\"cuda\"]\nmacos = [\"metal\"]\nlinux = []\nwindows = []\n")
        };
        let _ = std::fs::remove_dir_all(&repo);
        write("core/floor/Cargo.toml", "[package]\nname = \"floor\"\n[dependencies]\nserde = { workspace = true }\n[target.'cfg(target_os = \"macos\")'.dependencies]\nmetal.workspace = true\n");
        write("core/engine/src/lib.rs", "#[cfg(feature = \"cuda\")]\nfn gpu() {}\n");
        write("core/engine/Cargo.toml", "[package]\nname = \"engine\"\n[dependencies]\nfloor = { workspace = true }\nserde = { version = \"1\", features = [\"derive\"] }\n[features]\ncuda = []\n");
        write("core/mind/Cargo.toml", "[package]\nname = \"mind\"\n[dependencies]\nengine = { workspace = true }\n");
        write("core/node/Cargo.toml", "[package]\nname = \"node\"\n[dependencies]\nengine = { workspace = true }\n[features]\ncuda = [\n  \"engine/cuda\",\n]\n");
        write("Cargo.toml", &root("\"core/floor\", \"core/engine\", \"core/mind\", \"core/node\"", ""));
        assert_eq!(gaps(&repo), Ok(Vec::new()), "the clean workspace");

        write("core/floor/Cargo.toml", "[package]\nname = \"floor\"\n[features]\nfast = []\n[dependencies]\nserde = { version = \"1\", features = [\"derive\", \"rc\"] }\nmetal.workspace = true\nrand = \"0.8\"\n[lints.rust]\n");
        write("core/engine/Cargo.toml", "[package]\nname = \"engine\"\n[dependencies]\nfloor = { path = \"../floor\" }\nserde = { version = \"2\", features = [\"derive\"] }\nrand = \"0.8\"\n[features]\ncuda = []\n");
        write("core/mind/Cargo.toml", "[package]\nname = \"mind\"\n[dependencies]\nengine = { workspace = true }\nserde = { workspace = true }\n[features]\ncuda = [\"engine/cuda\"]\n");
        write("core/node/Cargo.toml", "[package]\nname = \"node\"\n[dependencies]\nengine = { workspace = true }\n[features]\ncuda = []\n");
        write("Cargo.toml", &root("\"core/engine\", \"core/floor\", \"core/mind\", \"core/node\"", "unused = \"1\"\n"));
        let found = gaps(&repo).unwrap_or_else(|e| panic!("{e}"));
        for fault in [
            "core/floor/Cargo.toml: [dependencies] comes after",
            "core/floor/Cargo.toml: [lints.rust] is empty",
            "core/engine/Cargo.toml: `floor` is named by path",
            "core/floor/Cargo.toml: `serde` writes its own entry",
            "core/engine/Cargo.toml: `serde` is at Some(\"2\") here and Some(\"1\")",
            "`rand` has its version written in",
            "declares `unused` and no crate inherits it",
            "core/floor/Cargo.toml: `metal` is under [dependencies]",
            "core/mind/Cargo.toml: `cuda` only passes the backend along",
            "core/node/Cargo.toml: `cuda` does not forward to `engine/cuda`",
            "`members` lists core/engine before `floor`",
        ] {
            assert!(found.iter().any(|gap| gap.contains(fault)), "not named: {fault}\n  {}", found.join("\n  "));
        }
        assert_eq!(found.len(), 11, "one gap per fault:\n  {}", found.join("\n  "));
        let _ = std::fs::remove_dir_all(&repo);
    }
}
