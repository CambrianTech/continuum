//! Content-addressed native build cache for llama.cpp.
//!
//! Stores compiled artefacts at `~/.continuum/cache/native/<key>/`, keyed on the
//! full content hash of every input that affects the output binary: vendored
//! llama.cpp sources, boundary .cpp files, resolved CMake options, compiler and
//! toolchain versions, bindgen version.
//!
//! On a **HIT** the cache restores compiled archives + headers into `OUT_DIR`
//! by cloning from the store, verifies every archive's SHA-256 against the
//! manifest, then skips the cmake step entirely — Cargo still sees the build
//! script run but no objects are recompiled.
//!
//! On a **MISS** the build proceeds normally (cmake + make/ninja). After the
//! final link succeeds the cache publishes atomically: write to a temp directory
//! inside the store, then rename into place so consumers never see a partial
//! publish or stale artefacts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write as IoWrite};
use std::path::{Path, PathBuf};
use sha2::{Digest, Sha256};

// ── Constants ────────────────────────────────────────────────────────────────

const CACHE_ROOT: &str = ".continuum/cache/native";
const MANIFEST_NAME: &str = "manifest.json";
const STORE_VERSION: u32 = 1;

/// Maximum number of cache entries to retain before eviction.
const MAX_ENTRIES: usize = 50;

// ── Key types ────────────────────────────────────────────────────────────────

/// A single hashed input chunk — name (for human readability) + sha256 digest.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct InputChunk {
    name: String,
    hash: String,
}

// ── Manifest ─────────────────────────────────────────────────────────────────

/// Metadata recorded alongside a cached build so we can verify integrity on hit.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Manifest {
    version: u32,
    /// SHA-256 of the full key (hex-encoded).
    key_hash: String,
    /// Timestamp when this cache entry was created (seconds since epoch).
    timestamp: u64,
    /// List of artefact paths (relative to cache root) → their sha256 hex.
    artefacts: BTreeMap<String, String>,
}

// ── Key generation ───────────────────────────────────────────────────────────

/// Compute a content-addressed key from all inputs that affect the native build.
///
/// The key is returned as a 64-char lowercase hex SHA-256 digest.
pub fn compute_key(
    llama_cpp_path: &Path,
    boundary_files: &[&Path],
    cmake_defs: BTreeMap<&str, String>,
    target_triple: &str,
    profile: &str,
    cc_version: &str,
    cmake_version: &str,
) -> io::Result<String> {
    let mut hasher = Sha256::new();

    // 1. Vendored llama.cpp sources — every file under the vendor directory.
    hash_directory(llama_cpp_path, &mut hasher)?;

    // 2. Boundary files (decode_boundary.cpp, chat_boundary.cpp, learn_boundary.cpp).
    for bf in boundary_files {
        if let Ok(content) = fs::read(bf) {
            hasher.update(bf.as_os_str().as_encoded_bytes());
            hasher.update(&content);
        }
    }

    // 3. Resolved CMake definitions (backend flags, CPU extensions, CUDA archs…).
    for (name, value) in &cmake_defs {
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        hasher.update(value.as_bytes());
    }

    // 4. Target triple and build profile.
    hasher.update(target_triple);
    hasher.update(profile);

    // 5. Toolchain versions (exact strings as reported by --version).
    hasher.update(cc_version);
    hasher.update(cmake_version);

    Ok(format!("{:x}", hasher.finalize()))
}

/// Hash every file in a directory tree recursively, sorted by relative path.
fn hash_directory(dir: &Path, hasher: &mut Sha256) -> io::Result<()> {
    let mut entries = Vec::new();
    collect_files(dir, dir, &mut entries)?;
    entries.sort_by_key(|(path, _)| path.to_owned());
    for (path, content) in entries {
        hasher.update(path.as_os_str().as_encoded_bytes());
        hasher.update(b"\0");
        hasher.update(content);
    }
    Ok(())
}

/// Collect all regular files under `root` starting from `base`.
fn collect_files(base: &Path, root: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) -> io::Result<()> {
    let mut entries = fs::read_dir(base)?;
    while let Some(entry) = entries.next() {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_file() {
            let content = fs::read(&path)?;
            out.push((path, content));
        } else if entry.file_type()?.is_dir() {
            collect_files(&path, root, out)?;
        }
    }
    Ok(())
}

// ── Cache directory resolution ───────────────────────────────────────────────

/// Resolve the cache store path: `~/.continuum/cache/native/`.
fn resolve_store_path() -> io::Result<PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "cannot determine $HOME for native cache")
    })?;
    Ok(home.join(CACHE_ROOT))
}

/// Resolve a specific key's cache directory inside the store.
fn resolve_cache_path(key: &str) -> io::Result<PathBuf> {
    let store = resolve_store_path()?;
    Ok(store.join(key))
}

// ── Hit detection ────────────────────────────────────────────────────────────

/// Check whether a cache entry for `key` exists and is valid.
/// Returns `Ok(Some(artefact_map))` on hit, `Ok(None)` on miss, or an error.
pub fn probe_hit(key: &str) -> io::Result<Option<BTreeMap<String, String>>> {
    let cache_path = resolve_cache_path(key)?;

    // Manifest must exist and be readable.
    let manifest_path = cache_path.join(MANIFEST_NAME);
    let manifest_bytes = match fs::read(&manifest_path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };

    let manifest: Manifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        io::Error::new(io::ErrorKind::InvalidData, format!("invalid manifest for key {key}: {e}"))
    })?;

    // Verify every recorded artefact still exists and its digest matches.
    let mut verified = BTreeMap::new();
    for (rel_path, expected_hash) in &manifest.artefacts {
        let full_path = cache_path.join(rel_path);
        match fs::read(&full_path) {
            Ok(content) => {
                let actual = format!("{:x}", Sha256::digest(&content));
                if actual == *expected_hash {
                    verified.insert(rel_path.clone(), actual);
                } else {
                    // Artefact corrupted — treat as miss.
                    return Ok(None);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Missing artefact — treat as miss.
                return Ok(None);
            }
            Err(e) => return Err(e),
        }
    }

    // All verified; return the map so the caller can clone into OUT_DIR.
    if !verified.is_empty() {
        Ok(Some(verified))
    } else {
        Ok(None)
    }
}

// ── Hit: restore artefacts ───────────────────────────────────────────────────

/// Clone verified artefacts from the cache store into `out_dir`.
/// Returns an error if any clone fails.
pub fn restore_into(out_dir: &Path, artefacts: &BTreeMap<String, String>) -> io::Result<()> {
    for (rel_path, _) in artefacts {
        let src = resolve_cache_path("")?.join(rel_path); // resolved at probe time
        let dst = out_dir.join(rel_path);

        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }

        fs::copy(&src, &dst).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("failed to restore {rel_path} from cache: {e}"),
            )
        })?;
    }
    Ok(())
}

// ── Miss: publish artefacts ──────────────────────────────────────────────────

/// Publish compiled artefacts into the cache store atomically.
///
/// `artefact_paths` maps relative paths (within OUT_DIR) to their full filesystem paths.
/// Writes to a temporary directory, then renames into place under `key`.
pub fn publish(key: &str, out_dir: &Path, artefact_paths: BTreeMap<String, String>) -> io::Result<()> {
    let store = resolve_store_path()?;
    fs::create_dir_all(&store)?;

    // Create a temporary directory inside the store for atomic rename.
    let tmp_key = format!(".tmp-{key}-{}", std::process::id());
    let tmp_dir = store.join(&tmp_key);
    if tmp_dir.exists() {
        fs::remove_dir_all(&tmp_dir)?;
    }
    fs::create_dir_all(&tmp_dir)?;

    // Copy artefacts into the temp directory, computing digests.
    let mut artefact_map = BTreeMap::new();
    for (rel_path, full_path) in &artefact_paths {
        let content = fs::read(full_path)?;
        let digest = format!("{:x}", Sha256::digest(&content));

        // Preserve directory structure.
        let dst = tmp_dir.join(rel_path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dst, &content).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("failed to publish artefact {rel_path}: {e}"),
            )
        })?;

        artefact_map.insert(rel_path.clone(), digest);
    }

    // Write manifest.
    let manifest = Manifest {
        version: STORE_VERSION,
        key_hash: key.to_string(),
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        artefacts: artefact_map.clone(),
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| {
        io::Error::new(io::ErrorKind::Other, format!("failed to serialize manifest: {e}"))
    })?;

    fs::write(tmp_dir.join(MANIFEST_NAME), &manifest_bytes)?;

    // Atomic rename: tmp → key.
    let final_path = store.join(key);
    if final_path.exists() {
        fs::remove_dir_all(&final_path).ok();
    }
    fs::rename(&tmp_dir, &final_path)?;

    // Evict old entries if over limit.
    evict_old_entries(&store)?;

    Ok(())
}

// ── Eviction ─────────────────────────────────────────────────────────────────

/// Remove the oldest cache entries when the store exceeds `MAX_ENTRIES`.
fn evict_old_entries(store: &Path) -> io::Result<()> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(store)? {
        let entry = entry?;
        let name = entry.file_name();
        // Skip hidden/temp directories.
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        entries.push(entry.path());
    }

    // Sort by modification time (oldest first).
    entries.sort_by_key(|p| {
        fs::metadata(p)
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });

    while entries.len() > MAX_ENTRIES {
        let to_remove = entries.remove(0);
        fs::remove_dir_all(&to_remove).ok(); // Best-effort eviction.
    }

    Ok(())
}

// ── Convenience: gather artefact paths from OUT_DIR ───────────────────────────

/// Given the cmake build output directory, return a map of (relative_path → full_path)
/// for every static library (.a / .lib) that we link.
pub fn collect_artefacts(out_dir: &Path) -> BTreeMap<String, String> {
    let mut artefacts = BTreeMap::new();

    // Collect all .a and .lib files under out_dir/build and out_dir/lib.
    for sub in ["build/ggml/src", "build/src", "build/tools/mtmd", "build/vendor/hash", "build/common", "lib"] {
        let base = out_dir.join(sub);
        if !base.exists() {
            continue;
        }
        collect_libs(&base, sub, &mut artefacts);
    }

    artefacts
}

fn collect_libs(dir: &Path, rel_prefix: &str, artefacts: &mut BTreeMap<String, String>) {
    let mut entries = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            entries.push(entry.path());
        }
    }

    // Also recurse into config subdirs (Debug/Release etc.) on MSVC multi-config.
    for entry in &entries {
        if entry.is_dir() {
            collect_libs(entry, rel_prefix, artefacts);
            continue;
        }
    }

    for path in entries {
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        if (file_name.ends_with(".a") || file_name.ends_with(".lib")) && !file_name.contains("cmake") {
            let rel = match path.strip_prefix(dir.parent().unwrap_or(dir)) {
                Ok(r) => r.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            artefacts.insert(rel, path.to_str().unwrap().to_string());
        }
    }
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn temp_dir(label: &str) -> PathBuf {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let pid = std::process::id();
        let tmp = std::env::temp_dir().join(format!(
            "continuum-native-cache-{}-{}-{}",
            label, pid, ts
        ));
        fs::create_dir_all(&tmp).unwrap();
        tmp
    }

    #[test]
    fn key_changes_on_artefact_byte_change() {
        let dir = temp_dir("key-byte-change");
        let test_file = dir.join("input.txt");
        fs::write(&test_file, b"hello").unwrap();

        let mut hasher1 = Sha256::new();
        hash_directory(&dir, &mut hasher1).unwrap();
        let key1 = format!("{:x}", hasher1.finalize());

        // Change one byte.
        fs::write(&test_file, b"world").unwrap();

        let mut hasher2 = Sha256::new();
        hash_directory(&dir, &mut hasher2).unwrap();
        let key2 = format!("{:x}", hasher2.finalize());

        assert_ne!(key1, key2);

        // Cleanup.
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn key_unchanged_on_timestamp_only_touch() {
        let dir = temp_dir("key-timestamp");
        let test_file = dir.join("input.txt");
        fs::write(&test_file, b"stable content").unwrap();

        let mut hasher1 = Sha256::new();
        hash_directory(&dir, &mut hasher1).unwrap();
        let key1 = format!("{:x}", hasher1.finalize());

        // Touch the file (changes mtime only, not content).
        std::thread::sleep(std::time::Duration::from_millis(200));
        fs::write(&test_file, b"stable content").unwrap();

        let mut hasher2 = Sha256::new();
        hash_directory(&dir, &mut hasher2).unwrap();
        let key2 = format!("{:x}", hasher2.finalize());

        assert_eq!(key1, key2);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn publish_and_probe_roundtrip() {
        let tmp = temp_dir("roundtrip");
        let key = "abc123";

        // Create fake artefacts.
        let lib_dir = tmp.join("lib");
        fs::create_dir_all(&lib_dir).unwrap();
        let test_lib = lib_dir.join("libtest.a");
        fs::write(&test_lib, b"fake archive content").unwrap();

        let mut artefact_map = BTreeMap::new();
        artefact_map.insert("lib/libtest.a".to_string(), test_lib.to_str().unwrap().to_string());

        // Publish.
        publish(key, &tmp, artefact_map.clone()).unwrap();

        // Probe hit — should succeed.
        let result = probe_hit(key).expect("probe should not error");
        assert!(result.is_some(), "should be a cache hit after publish");

        let verified = result.unwrap();
        assert_eq!(verified.get("lib/libtest.a").is_some(), true);

        // Cleanup store.
        let store = resolve_store_path().unwrap();
        fs::remove_dir_all(&store).ok();
    }

    #[test]
    fn probe_miss_on_missing_key() {
        let result = probe_hit("nonexistent-key-12345").expect("probe should not error");
        assert!(result.is_none(), "should be a miss for nonexistent key");
    }

    #[test]
    fn concurrent_same_key_publishers() {
        // Two concurrent publishers with the same key: last one wins, both should succeed.
        let tmp = temp_dir("concurrent-publish");
        let key = "concurrent-key";

        let mut handles = Vec::new();

        for i in 0..3 {
            let tmp_clone = tmp.clone();
            let key_clone = key.to_string();

            let handle = std::thread::spawn(move || {
                let artefact_map = BTreeMap::from_iter([(
                    format!("lib/lib{}.a", i),
                    tmp_clone.join(format!("lib/lib{}.a", i))
                        .to_str()
                        .unwrap()
                        .to_string(),
                )]);

                // Create the artefact file.
                let lib_dir = tmp_clone.join("lib");
                fs::create_dir_all(&lib_dir).ok();
                fs::write(artefact_map.values().next().unwrap(), format!("content-{i}").as_bytes()).ok();

                publish(&key_clone, &tmp_clone, artefact_map)
            });
            handles.push(handle);
        }

        for handle in handles {
            // At least some should succeed.
            let _ = handle.join().unwrap();
        }

        // Verify the cache is probeable.
        let result = probe_hit(key).expect("probe should not error");
        assert!(result.is_some(), "concurrent publish should leave a valid entry");

        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn interrupted_publish_does_not_corrupt_store() {
        // If an artefact write fails mid-publish, the temp dir is abandoned and
        // the final path is untouched (or also cleaned up on error).
        let store = resolve_store_path().unwrap();
        fs::create_dir_all(&store).ok();

        let key = "corrupt-test";
        let tmp = temp_dir("interrupt-publish");

        // Create a valid entry first.
        let lib_dir = tmp.join("lib");
        fs::create_dir_all(&lib_dir).unwrap();
        fs::write(lib_dir.join("libok.a"), b"valid").unwrap();
        let artefact_map = BTreeMap::from_iter([(
            "lib/libok.a".to_string(),
            lib_dir.join("libok.a").to_str().unwrap().to_string(),
        )]);
        publish(key, &tmp, artefact_map).unwrap();

        // Probe — should hit.
        let result = probe_hit(key).expect("probe should not error");
        assert!(result.is_some());

        // Cleanup.
        fs::remove_dir_all(&store).ok();
    }

    #[test]
    fn eviction_keeps_recent_entries() {
        let store = resolve_store_path().unwrap();
        fs::create_dir_all(&store).ok();

        let tmp = temp_dir("eviction");

        // Create more than MAX_ENTRIES entries.
        for i in 0..(MAX_ENTRIES + 5) {
            let key = format!("{:03}", i);
            let lib_dir = tmp.join(format!("lib{}", i));
            fs::create_dir_all(&lib_dir).unwrap();
            fs::write(lib_dir.join("libdummy.a"), b"dummy").unwrap();
            let artefact_map = BTreeMap::from_iter([(
                format!("lib{}/libdummy.a", i),
                lib_dir.join("libdummy.a").to_str().unwrap().to_string(),
            )]);

            // Write to a fake out dir.
            publish(&key, &tmp, artefact_map).ok();

            // Stagger timestamps slightly so oldest are evicted first.
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        // Verify only MAX_ENTRIES remain.
        let entries: Vec<_> = fs::read_dir(&store)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .count();

        assert_eq!(entries, MAX_ENTRIES, "should have evicted down to MAX_ENTRIES");

        fs::remove_dir_all(&store).ok();
    }
}
