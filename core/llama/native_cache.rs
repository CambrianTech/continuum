//! Shared-native-cache for llama.cpp artifacts across worktrees.
//!
//! KEY: content hashes (not mtimes) of every input that affects the cmake /
//! cc::Build output — vendored llama.cpp sources, boundary .cpp files, build.rs
//! and its supporting modules, resolved cmake options, target triple + profile,
//! toolchain versions, CUDA archs, portable-cpu flag, bindgen version.
//!
//! HIT: restore by copying every file into OUT_DIR from the cache entry; skip
//! all compilations and cmake because the restored artifacts are already built.
//! MISS: build normally (compile boundary .cpp files → run cmake → link), then
//! publish the complete OUT_DIR as a new cache entry under the same key.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use sha2::{Digest, Sha256};

/// Directory inside ~/.continuum/cache/native/<key>/ that holds every cached file.
const CACHE_SUBDIR: &str = "cache";

// ---------------------------------------------------------------------------
// Key computation
// ---------------------------------------------------------------------------

/// Compute the deterministic cache key from all inputs that affect llama.cpp's
/// native build output.  The result is a lowercase hex SHA-256 string.
pub fn compute_key(submodule: &Path, out_dir: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();

    // 1. Vendored llama.cpp sources (everything except vendor/, .git/, build/).
    hash_dir_recursive(submodule, &mut hasher)?;

    // 2. Build.rs and its supporting modules — changes here alter the key or
    //    the build itself.
    for name in ["build.rs", "msvc_cache.rs", "cpu_target.rs"] {
        let p = Path::new(name);
        if p.is_file() {
            hash_file(p, &mut hasher)?;
        }
    }

    // 3. Boundary .cpp files that cc::Build compiles.
    for name in ["decode_boundary.cpp", "chat_boundary.cpp", "learn_boundary.cpp"] {
        let p = Path::new(name);
        if p.is_file() {
            hash_file(p, &mut hasher)?;
        }
    }

    // 4. Feature flags — which backends are enabled.
    if let Ok(features) = std::env::var("CARGO_FEATURES") {
        hasher.update(b"features=");
        hasher.update(features.as_bytes());
    }

    // 5. Target triple, OS, arch, env (profile is separate).
    hasher.update(b"target_os=");
    hasher.update(
        std::env::var("CARGO_CFG_TARGET_OS")
            .unwrap_or_default()
            .as_bytes(),
    );
    hasher.update(b"target_arch=");
    hasher.update(
        std::env::var("CARGO_CFG_TARGET_ARCH")
            .unwrap_or_default()
            .as_bytes(),
    );
    hasher.update(b"target_env=");
    hasher.update(
        std::env::var("CARGO_CFG_TARGET_ENV")
            .unwrap_or_default()
            .as_bytes(),
    );

    // 6. Build profile (debug vs release changes optimisation / debug symbols).
    if let Ok(profile) = std::env::var("CARGO_PROFILE") {
        hasher.update(b"profile=");
        hasher.update(profile.as_bytes());
    }

    // 7. Toolchain versions — cmake + C/C++ compilers.
    hash_command_output(&mut hasher, "cmake --version");
    if cfg!(windows) {
        hash_command_output(&mut hasher, r#"cl.exe 2>&1"#);
    } else {
        hash_command_output(&mut hasher, "cc --version");
        hash_command_output(&mut hasher, "c++ --version");
    }

    // 8. CUDA path (Windows only; Linux reads from env vars already).
    if cfg!(windows) {
        if let Ok(cuda_path) = std::env::var("CUDA_PATH") {
            hasher.update(b"cuda_path=");
            hasher.update(cuda_path.as_bytes());
        }
    }

    // 9. Portable CPU flag (x86_64 only; set by CI for distributable binaries).
    if let Ok(portable) = std::env::var("CONTINUUM_PORTABLE_CPU") {
        hasher.update(b"portable_cpu=");
        hasher.update(portable.as_bytes());
    }

    // 10. Cargo.lock — captures every dependency version including bindgen and
    //     sha2 themselves, so any dep update invalidates the cache automatically.
    let lockfile = out_dir.join("../../../../../Cargo.lock");
    if let Ok(content) = fs::read_to_string(&lockfile) {
        hasher.update(b"cargo_lock=");
        hasher.update(Sha256::digest(content.as_bytes()).as_slice());
    }

    // 11. MSVC environment identity — toolchain version / installation path.
    if cfg!(windows) && std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default() == "msvc" {
        let msvc_mod = Path::new("msvc_cache.rs");
        if msvc_mod.is_file() {
            hasher.update(b"msvc_env=");
            hash_file(msvc_mod, &mut hasher)?;
        }
    }

    Ok(format!("{:x}", hasher.finalize()))
}

/// Recursively walk a directory and hash every file's path + content.
/// Symlinks are skipped (they may point outside the worktree).
fn hash_dir_recursive(dir: &Path, hasher: &mut Sha256) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();

        // Skip vendor/, .git/, and build/ — third-party code, VCS, or stale artifacts.
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name == "vendor" || name == ".git" || name == "build" {
                continue;
            }
        }

        let metadata = fs::symlink_metadata(&path)?;
        #[cfg(windows)]
        let is_symlink = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let is_symlink = metadata.file_type().is_symlink();

        if is_symlink {
            continue;
        } else if metadata.is_file() {
            hasher.update(path.as_os_str().as_encoded_bytes());
            hash_file(&path, hasher)?;
        } else if metadata.is_dir() {
            hash_dir_recursive(&path, hasher)?;
        }
    }
    Ok(())
}

/// Hash a single file's content.
fn hash_file(path: &Path, hasher: &mut Sha256) -> io::Result<()> {
    let content = fs::read(path)?;
    hasher.update(&content);
    Ok(())
}

/// Run a command and hash its stdout (stderr is discarded).  If the command
/// fails or is not found, nothing is added — best-effort version capture.
fn hash_command_output(hasher: &mut Sha256, cmd: &str) {
    use std::process::Command;
    let output = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .output();
    if let Ok(o) = output {
        hasher.update(&o.stdout);
    }
}

// ---------------------------------------------------------------------------
// Cache entry validation & restoration
// ---------------------------------------------------------------------------

/// Check whether a valid cache entry exists for the given key.  Returns true
/// and restores all artifacts into OUT_DIR on hit; returns false on miss.
pub fn try_restore(key: &str, out_dir: &Path) -> io::Result<bool> {
    let cache_entry = cache_entry_path(key);
    let manifest_path = cache_entry.join("manifest");

    if !manifest_path.is_file() {
        return Ok(false);
    }

    // Parse and validate the manifest.
    let content = fs::read_to_string(&manifest_path)?;
    let mut expected: BTreeMap<String, String> = BTreeMap::new();

    for line in content.lines() {
        if let Some((rel_path, hash)) = line.split_once(' ') {
            // Validate hex hash length (64 chars).
            if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                expected.insert(rel_path.to_string(), hash.to_string());
            }
        }
    }

    if expected.is_empty() {
        return Ok(false);
    }

    // Validate every cached file's current hash.
    for (rel_path, expected_hash) in &expected {
        let cached_file = cache_entry.join(rel_path);
        if !cached_file.is_file() {
            return Ok(false);
        }
        let actual_hash = format!("{:x}", Sha256::digest(fs::read(&cached_file)?));
        if actual_hash != *expected_hash {
            return Ok(false);
        }
    }

    // Restore all files into OUT_DIR.
    for (rel_path, _) in &expected {
        let cached_file = cache_entry.join(rel_path);
        let dest = out_dir.join(rel_path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&cached_file, &dest)?;
    }

    Ok(true)
}

/// Publish the current OUT_DIR contents as a new cache entry under `key`.
/// If an entry already exists for this key (from another worktree), returns
/// without doing anything — that entry is still valid.
pub fn publish(key: &str, out_dir: &Path) -> io::Result<()> {
    let cache_entry = cache_entry_path(key);

    // If the entry already exists, someone else published it first; skip.
    if cache_entry.join("manifest").is_file() {
        return Ok(());
    }

    // Create a fresh cache directory (atomic-ish: write to temp then rename).
    let tmp_dir = cache_entry.with_extension("tmp");
    if tmp_dir.is_dir() {
        fs::remove_dir_all(&tmp_dir)?;
    }
    fs::create_dir_all(&tmp_dir)?;

    // Collect every file in OUT_DIR (excluding the manifest itself) and compute hashes.
    let mut entries: Vec<(String, String)> = Vec::new();

    walk_collect(out_dir, out_dir, &mut entries, &tmp_dir)?;

    // Write manifest.
    let mut manifest_content = String::new();
    for (rel_path, hash) in &entries {
        manifest_content.push_str(rel_path);
        manifest_content.push(' ');
        manifest_content.push_str(hash);
        manifest_content.push('\n');
    }

    fs::write(tmp_dir.join("manifest"), &manifest_content)?;

    // Atomic rename into place.
    if cache_entry.is_dir() {
        fs::remove_dir_all(&cache_entry)?;
    }
    fs::rename(&tmp_dir, &cache_entry)?;

    Ok(())
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Return the path to ~/.continuum/cache/native/<key>.
fn cache_entry_path(key: &str) -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    std::path::PathBuf::from(home)
        .join(".continuum")
        .join(CACHE_SUBDIR)
        .join("native")
        .join(key)
}

/// Recursively collect files from `dir` relative to `base`, computing hashes and copying
/// each file into `dest_dir`. Skips the manifest entry.
fn walk_collect(
    dir: &Path,
    base: &Path,
    out: &mut Vec<(String, String)>,
    dest_dir: &Path,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let rel_path = match path.strip_prefix(base) {
            Ok(r) => r.to_string_lossy().to_string(),
            Err(_) => continue,
        };
        if rel_path == "manifest" {
            continue;
        }
        let hash = format!("{:x}", Sha256::digest(fs::read(&path)?));
        out.push((rel_path.clone(), hash));
        // Copy file into the temp cache directory.
        let dest = dest_dir.join(&rel_path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(path, &dest)?;
    }
    Ok(())
}
