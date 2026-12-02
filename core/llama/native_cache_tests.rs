//! The node's native build cache (native_cache.rs, card a46a71be), exercised as the build script
//! uses it: keyed by content, restored whole or refused, published atomically.

#[path = "../continuum-cli-lifecycle/src/producer_outputs.rs"]
#[allow(dead_code)] // the custody half of this owner has no caller in these tests
mod producer_outputs;
#[path = "native_cache.rs"]
#[allow(dead_code)] // store() resolves the operator's home; these tests pass their own stores
mod native_cache;

use std::fs;
use std::path::Path;
use std::process::Command;

use native_cache::{key, outputs, publish, restore, Found, Inputs};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").args(args).current_dir(dir).status().expect("test: git runs"); // test: git is a build prerequisite on every node
    assert!(status.success(), "test: git {args:?}");
}

/// A one-file engine checkout, committed.
fn engine() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("test: temp dir"); // test fixture: a dir this test owns
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["config", "user.email", "t@t"]);
    git(dir.path(), &["config", "user.name", "t"]);
    fs::write(dir.path().join("ggml.c"), "int x = 1;\n").expect("test: write source"); // test fixture
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "engine"]);
    dir
}

fn key_of(engine: &Path, options: &[(String, String)]) -> String {
    key(&Inputs { engine, options, tools: Vec::new(), identity: None }).expect("test: a git checkout keys") // test: the fixture is a valid checkout
}

/// An OUT_DIR as cmake leaves it: archives under build/ and lib/, and the resolved cache.
fn produced(out: &Path, archive: &[u8]) {
    for (path, bytes) in [("lib/libllama.a", archive), ("build/ggml/src/libggml.a", archive), ("build/CMakeCache.txt", b"BUILD_SHARED_LIBS:BOOL=OFF\n".as_slice())] {
        let path = out.join(path);
        fs::create_dir_all(path.parent().expect("test: nested")).expect("test: dirs"); // test fixture
        fs::write(path, bytes).expect("test: write output"); // test fixture
    }
}

// what this catches (Codex on a46a71be): a key that changes when only a timestamp moved (every
// checkout would miss), or that stays the same when a byte, an untracked file, or a cmake option
// changed (a stale archive restored into a different build).
#[test]
fn the_key_follows_content_never_timestamps() {
    let engine = engine();
    let options = vec![("GGML_METAL".to_owned(), "OFF".to_owned())];
    let first = key_of(engine.path(), &options);
    let touched = fs::File::options().write(true).open(engine.path().join("ggml.c")).expect("test: open"); // test fixture
    touched.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600)).expect("test: touch"); // test: move only the mtime
    assert_eq!(key_of(engine.path(), &options), first, "a touched timestamp hits");

    fs::write(engine.path().join("ggml.c"), "int x = 2;\n").expect("test: edit"); // test fixture
    let edited = key_of(engine.path(), &options);
    assert_ne!(edited, first, "a changed byte misses");

    fs::write(engine.path().join("new.h"), "#define Y 1\n").expect("test: untracked"); // test fixture
    let untracked = key_of(engine.path(), &options);
    assert_ne!(untracked, edited, "an untracked input misses");

    let other = vec![("GGML_METAL".to_owned(), "ON".to_owned())];
    assert_ne!(key_of(engine.path(), &other), untracked, "a changed option misses");
}

// what this catches: a restore that hands cmake's consumers a truncated or foreign archive, or a
// damaged entry left in place to fail every later build.
#[test]
fn a_restore_is_whole_or_refused_and_a_damaged_entry_goes() {
    let (store, built, fresh) = (tempfile::tempdir().expect("test"), tempfile::tempdir().expect("test"), tempfile::tempdir().expect("test")); // test fixtures
    produced(built.path(), b"archive-bytes");
    publish(store.path(), "k1", built.path(), "GGML_METAL=OFF\n").expect("test: publish"); // test: a fresh store
    match restore(store.path(), "k1", fresh.path()) {
        Found::Restored { files } => assert_eq!(files, outputs(built.path()).expect("test: walk").len()), // test: the fixture's own outputs
        _ => panic!("test: a published entry restores"),
    }
    assert_eq!(fs::read(fresh.path().join("lib/libllama.a")).expect("test: restored"), b"archive-bytes"); // test: just restored
    assert!(matches!(restore(store.path(), "absent", fresh.path()), Found::Absent));

    // a later miss in the restored dir must not run cmake over the publisher's cache, which names
    // another source tree; a dir configured here keeps its own
    native_cache::forget_restored(fresh.path()).expect("test: forget"); // test: a dir this test owns
    assert!(!fresh.path().join("build/CMakeCache.txt").exists(), "a restored cmake cache is dropped before a miss configures");
    assert!(fs::read(fresh.path().join("lib/libllama.a")).is_ok(), "the archives stay for cmake to replace");
    native_cache::forget_restored(built.path()).expect("test: forget"); // test: a dir this test owns
    assert!(built.path().join("build/CMakeCache.txt").exists(), "a dir configured here keeps its cache");

    // the store is content-addressed: one blob per digest, here both archives' (same bytes)
    let digest = producer_outputs::hex(&producer_outputs::digest_file(&built.path().join("lib/libllama.a")).expect("test: digest")); // test: the fixture's own file
    let blobs = fs::read_dir(store.path().join("blobs")).expect("test: blobs").filter_map(Result::ok).filter(|e| !e.file_name().to_string_lossy().starts_with('.')).count(); // test: the store just written
    assert_eq!(blobs, 2, "the two archives share one blob; the cmake cache is the other");
    fs::write(store.path().join("blobs").join(&digest), b"tampered").expect("test: damage"); // test fixture
    assert!(matches!(restore(store.path(), "k1", tempfile::tempdir().expect("test").path()), Found::Unusable(_)), "a digest mismatch is refused"); // test fixture
    assert!(!store.path().join("k1").exists(), "and the damaged entry is removed for the next build to republish");
}

// what this catches (Codex on a46a71be): two builds of one key publishing at once, one failing
// or leaving a half entry; and an interrupted publish read as a hit.
#[test]
fn same_key_publishers_and_an_interrupted_publish_leave_one_whole_entry() {
    let store = tempfile::tempdir().expect("test"); // test fixture
    let built = tempfile::tempdir().expect("test"); // test fixture
    produced(built.path(), b"same");
    // an interrupted publisher leaves only its private directory
    fs::create_dir_all(store.path().join(".publishing-k2-1-1/lib")).expect("test: stray"); // test fixture
    assert!(matches!(restore(store.path(), "k2", tempfile::tempdir().expect("test").path()), Found::Absent), "a private dir is never a hit"); // test fixture

    let racers: Vec<_> = (0..4)
        .map(|_| {
            let (store, out) = (store.path().to_path_buf(), built.path().to_path_buf());
            std::thread::spawn(move || publish(&store, "k2", &out, "same\n"))
        })
        .collect();
    for racer in racers {
        racer.join().expect("test: publisher thread").expect("test: every same-key publisher succeeds"); // test: the race is the subject
    }
    let fresh = tempfile::tempdir().expect("test"); // test fixture
    assert!(matches!(restore(store.path(), "k2", fresh.path()), Found::Restored { .. }), "one whole entry");
    let leftovers = fs::read_dir(store.path()).expect("test: list").filter_map(Result::ok).filter(|e| e.file_name().to_string_lossy().starts_with(".publishing-k2-") && e.file_name() != ".publishing-k2-1-1").count(); // test: the store just written
    assert_eq!(leftovers, 0, "losers discard their copies");
}
