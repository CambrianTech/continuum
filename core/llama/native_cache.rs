//! The engine's native build, cached per node by its inputs, never by the checkout's path (card
//! a46a71be). Cargo keys a build script's OUT_DIR by the package's path, so every new worktree
//! rebuilt llama.cpp from scratch: IntelMac, 2026-12-02, a new worktree's first `continuum reboot`
//! had a 1204 s dark window, 1196 s of it build, most of that cmake.
//!
//! One store per node, `<continuum home>/cache/native-build/<key>/`, a derived-artifact class swept
//! by the cargo targets' owner. The key is a content hash of everything that decides the archives
//! (the engine's sources, including staged, unstaged and untracked changes; the cmake options; the
//! target and profile; the compilers and cmake by their own version output; the environment cmake
//! and cc read). A hit restores the archives into OUT_DIR, each checked against its recorded
//! digest, and cmake does not run; a miss builds and then publishes atomically. The boundary
//! objects and the bindings are built every time: seconds, and outside this key.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

/// The store's class directory under the home's `cache/`, registered with its eviction owner.
pub const CLASS: &str = "native-build";
/// Bumped when what an entry holds or how it is keyed changes: an older entry is never read.
const SCHEMA: &str = "native-build-v1";
const MANIFEST: &str = "manifest";
const INPUTS: &str = "inputs";
/// The store's content-addressed archives, one file per digest, shared by every entry that names it.
const BLOBS: &str = "blobs";

/// Why this build is not cached. It builds as before; the reason is printed, never hidden.
#[derive(Debug)]
pub enum Uncacheable {
    NoHome(String),
    Tool { tool: String, source: io::Error },
    ToolFailed { tool: String, status: String },
    Read { path: PathBuf, source: io::Error },
}

impl std::fmt::Display for Uncacheable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHome(why) => write!(f, "no continuum home: {why}"),
            Self::Tool { tool, source } => write!(f, "`{tool}` could not run: {source}"),
            Self::ToolFailed { tool, status } => write!(f, "`{tool}` failed: {status}"),
            Self::Read { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

/// Everything the archives are a function of, as the build script resolved it.
pub struct Inputs<'a> {
    /// The vendored llama.cpp checkout.
    pub engine: &'a Path,
    /// The cmake options, as given to cmake.
    pub options: &'a [(String, String)],
    /// The tools whose output decides the objects: each run with `--version`.
    pub tools: Vec<PathBuf>,
    /// Extra identity the build resolved itself (the MSVC environment on Windows).
    pub identity: Option<String>,
}

/// The environment cmake-rs and cc read when choosing compilers, flags and the build type.
const ENVIRONMENT: &[&str] = &[
    "TARGET", "HOST", "PROFILE", "OPT_LEVEL", "DEBUG", "CC", "CXX", "AR", "CFLAGS", "CXXFLAGS", "CPPFLAGS",
    "LDFLAGS", "CMAKE_GENERATOR", "CMAKE_TOOLCHAIN_FILE", "CMAKE_BUILD_TYPE", "CARGO_CFG_TARGET_FEATURE",
    "CARGO_CFG_TARGET_ENV", "MACOSX_DEPLOYMENT_TARGET", "SDKROOT", "CUDA_PATH", "CMAKE_CUDA_ARCHITECTURES",
];

/// A content key over `inputs`. A changed byte changes it; a touched timestamp does not. Declares
/// the environment it reads, so Cargo reruns the build script when any of it changes, on a hit too
/// (cmake, which declared some of it, does not run then).
pub fn key(inputs: &Inputs<'_>) -> Result<String, Uncacheable> {
    for name in ENVIRONMENT {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let mut hash = Sha256::new();
    let mut part = |label: &str, bytes: &[u8]| {
        hash.update(label.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    // Serial, by the doctrine's exception: three git calls and one `--version` per tool, once per build-script run,
    // which the restore's own log line times; they read separate inputs and none is the build's bottleneck.
    part("schema", SCHEMA.as_bytes());
    part("head", &run("git", inputs.engine, &["rev-parse", "HEAD"])?);
    // staged and unstaged together, as bytes against HEAD
    part("diff", &run("git", inputs.engine, &["diff", "--binary", "HEAD"])?);
    let untracked = run("git", inputs.engine, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for name in untracked.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let path = inputs.engine.join(String::from_utf8_lossy(name).as_ref());
        part("untracked", name);
        part("bytes", &fs::read(&path).map_err(|source| Uncacheable::Read { path, source })?);
    }
    let mut options = inputs.options.to_vec();
    options.sort();
    for (name, value) in &options {
        part("option", format!("{name}={value}").as_bytes());
    }
    for name in ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            part(name, value.to_string_lossy().as_bytes());
        }
    }
    for tool in &inputs.tools {
        part("tool", tool.to_string_lossy().as_bytes());
        part("version", &run(&tool.to_string_lossy(), inputs.engine, &["--version"])?);
    }
    if let Some(identity) = &inputs.identity {
        part("identity", identity.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn run(tool: &str, cwd: &Path, args: &[&str]) -> Result<Vec<u8>, Uncacheable> {
    let output = Command::new(tool)
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|source| Uncacheable::Tool { tool: tool.to_owned(), source })?;
    if !output.status.success() {
        return Err(Uncacheable::ToolFailed { tool: format!("{tool} {}", args.join(" ")), status: output.status.to_string() });
    }
    Ok(output.stdout)
}

/// The node's store, `<continuum home>/cache/native-build`.
pub fn store() -> Result<PathBuf, Uncacheable> {
    continuum_base::home::continuum_home().map(|home| home.join("cache").join(CLASS)).map_err(Uncacheable::NoHome)
}

/// What a lookup found.
pub enum Found {
    /// The archives were restored into OUT_DIR and each matched its recorded digest.
    Restored { files: usize },
    /// No entry for this key.
    Absent,
    /// An entry that did not restore whole: why. It is removed so the build can publish a good one.
    Unusable(String),
}

/// Restore `key`'s archives from `store` into `out`, each verified against its digest.
pub fn restore(store: &Path, key: &str, out: &Path) -> Found {
    let entry = store.join(key);
    let manifest = match fs::read_to_string(entry.join(MANIFEST)) {
        Ok(manifest) => manifest,
        Err(missing) if missing.kind() == io::ErrorKind::NotFound => return Found::Absent,
        Err(unreadable) => return unusable(&entry, format!("manifest unreadable: {unreadable}")),
    };
    let mut files = 0usize;
    // each blob is read once per restore however many paths name it (cmake installs lib/ copies of build/ archives)
    let mut verified = std::collections::HashSet::new();
    for line in manifest.lines() {
        let Some((digest, relative)) = line.split_once("  ") else {
            return unusable(&entry, format!("manifest line unreadable: {line}"));
        };
        let (blob, to) = (store.join(BLOBS).join(digest), out.join(relative));
        if let Some(parent) = to.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return unusable(&entry, format!("{}: {e}", parent.display()));
            }
        }
        // `fs::copy` clones where the filesystem can (APFS clonefile, a reflink on btrfs/xfs): no bytes move
        if let Err(e) = fs::copy(&blob, &to) {
            return unusable(&entry, format!("{}: {e}", blob.display()));
        }
        if verified.insert(digest) {
            match super::producer_outputs::digest_file(&to).map(|restored| super::producer_outputs::hex(&restored)) {
                Ok(restored) if restored == digest => {}
                Ok(restored) => {
                    // a damaged blob goes with the entry, so the next build publishes it whole
                    let why = format!("{relative}: digest {restored}, recorded {digest}");
                    return match fs::remove_file(&blob) {
                        Ok(()) => unusable(&entry, why),
                        Err(e) => unusable(&entry, format!("{why}; the damaged blob could not be removed: {e}")),
                    };
                }
                Err(e) => return unusable(&entry, format!("{relative}: {e}")),
            }
        }
        files += 1;
    }
    // the restored CMakeCache.txt names the checkout that published it: a later miss in this OUT_DIR
    // must configure afresh, never run cmake over another tree's cache (`forget_restored`)
    if let Err(e) = fs::write(out.join(RESTORED), key) {
        return Found::Unusable(format!("{}: {e}", out.join(RESTORED).display()));
    }
    Found::Restored { files }
}

/// Marks an OUT_DIR whose cmake cache was restored from the store, not configured here.
const RESTORED: &str = "native-build.restored";

/// Before a miss builds in `out`: drop a restored cmake cache, which names the checkout that
/// published it, so cmake configures this checkout afresh (cmake refuses a cache made in another
/// source tree).
pub fn forget_restored(out: &Path) -> io::Result<()> {
    if !out.join(RESTORED).is_file() {
        return Ok(());
    }
    match fs::remove_file(out.join("build").join("CMakeCache.txt")) {
        Ok(()) => {}
        Err(missing) if missing.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::remove_file(out.join(RESTORED))
}

fn unusable(entry: &Path, why: String) -> Found {
    // a damaged entry is replaced by the next successful build, never read again
    if let Err(e) = fs::remove_dir_all(entry) {
        return Found::Unusable(format!("{why}; and it could not be removed: {e}"));
    }
    Found::Unusable(why)
}

/// The files an entry holds, relative to OUT_DIR, with the digests `producer_outputs` read them at: every static
/// archive cmake produced, and the resolved cache the build script reads to certify its static inputs. The walk is
/// the custody receipt's own (`cargo_cache_custody`), so each file is read once per build.
pub fn outputs(out: &Path) -> io::Result<Vec<(String, [u8; 32])>> {
    Ok(super::producer_outputs::walk(out, &["lib", "build"])?
        .into_iter()
        .filter_map(|entry| match entry.kind {
            super::producer_outputs::Kind::File { digest, .. }
                if entry.relative.ends_with(".a") || entry.relative.ends_with(".lib") || entry.relative == "build/CMakeCache.txt" =>
            {
                Some((entry.relative, digest))
            }
            _ => None,
        })
        .collect())
}

/// Publish `out`'s archives as `key`: written to a private directory, then renamed into place. A
/// publisher that loses the race to another of the same key discards its copy; an interrupted one
/// leaves only its private directory, which the class's sweeper reclaims.
pub fn publish(store: &Path, key: &str, out: &Path, described: &str) -> io::Result<()> {
    fs::create_dir_all(store)?;
    // unique per publisher: the pid across processes, a counter within one (threads share a pid,
    // and can share a clock tick: the same-key race test caught two writing one private dir)
    static PUBLISHERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let ordinal = PUBLISHERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let private = store.join(format!(".publishing-{key}-{}-{ordinal}", std::process::id()));
    fs::create_dir_all(&private)?;
    // Text, by the doctrine's exception: a person auditing a damaged cache reads it, and the build script reads it
    // once per build (one line per archive, about 30). The digests are the walk's, never a second read.
    let blobs = store.join(BLOBS);
    fs::create_dir_all(&blobs)?;
    let mut manifest = String::new();
    for (relative, digest) in outputs(out)? {
        let digest = super::producer_outputs::hex(&digest);
        let blob = blobs.join(&digest);
        // Content-addressed: an archive already in the store (another path of this build, or an unchanged archive of
        // an earlier engine commit) is stored once. A copy, by the doctrine's exception: the store must outlive this
        // OUT_DIR. `fs::copy` clones where the volume can (APFS clonefile, a btrfs/xfs reflink): no bytes move.
        if !blob.is_file() {
            let staged = blobs.join(format!(".publishing-{digest}-{}-{ordinal}", std::process::id()));
            fs::copy(out.join(&relative), &staged)?;
            match fs::rename(&staged, &blob) {
                Ok(()) => {}
                // another publisher stored the same bytes first
                Err(_) if blob.is_file() => fs::remove_file(&staged)?,
                Err(e) => return Err(e),
            }
        }
        manifest.push_str(&format!("{digest}  {relative}\n"));
    }
    fs::write(private.join(INPUTS), described)?;
    let file = fs::File::create(private.join(MANIFEST))?;
    {
        use std::io::Write;
        let mut file = file;
        file.write_all(manifest.as_bytes())?;
        file.sync_all()?;
    }
    match fs::rename(&private, store.join(key)) {
        Ok(()) => Ok(()),
        // another build of the same key published first: the same inputs, so the same archives
        Err(_) if store.join(key).join(MANIFEST).is_file() => fs::remove_dir_all(&private),
        Err(e) => Err(e),
    }
}
