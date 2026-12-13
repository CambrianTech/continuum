use super::*;

// what this catches: replace has rename(2) semantics on this platform through the arm that also
// makes it durable (target replaced, source consumed, a first write the same call), and an error
// that is not "held by another process" returns at once instead of being slept on. On Windows
// this is the call persona seeds failed on when a directory was opened as a file.
#[test]
fn replace_replaces_on_this_platform_and_a_real_error_is_not_retried() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("seed.json.tmp");
    let to = dir.path().join("seed.json");
    std::fs::write(&to, b"old").unwrap();
    std::fs::write(&from, b"new").unwrap();
    replace(&from, &to).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"new");
    assert!(!from.exists(), "the source is consumed by the move");

    let fresh = dir.path().join("fresh.json");
    std::fs::write(&from, b"first").unwrap();
    replace(&from, &fresh).unwrap();
    assert_eq!(std::fs::read(&fresh).unwrap(), b"first");

    let started = std::time::Instant::now();
    assert!(replace(&from, &fresh).is_err(), "a missing source is an error");
    assert!(started.elapsed() < IN_USE_FIRST_WAIT, "and it is not retried");
}

// what this catches: an immutable publication refuses an occupied address, even while a reader
// holds it open, and leaves the original bytes; a free address publishes; an injected fence
// failure is reported, never a silent success.
#[test]
fn publish_new_refuses_an_occupied_address_and_a_failed_fence_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("staging");
    let taken = dir.path().join("taken.log");
    std::fs::write(&taken, b"first").unwrap();
    let reader = File::open(&taken).unwrap();
    std::fs::write(&from, b"different").unwrap();
    assert_eq!(publish_new(&from, &taken).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    let mut original = [0; 5];
    crate::positioned::read_exact_at(&reader, &mut original, 0).unwrap();
    assert_eq!(&original, b"first");

    let free = dir.path().join("free.log");
    publish_new(&from, &free).unwrap();
    assert_eq!(std::fs::read(&free).unwrap(), b"different");

    let file = OpenOptions::new().read(true).write(true).open(&free).unwrap();
    fault_injection::with_failed_fence(|| assert!(fence(&file, &free).is_err()));
    fence(&file, &free).unwrap();
}

// what this catches: a staging file outliving its write (dropped unplaced, placed by rename, or
// placed by hard link), a publish over a taken name changing it, and a leftover staging name from
// a crashed writer with this PID refusing the next life's first write (a container's core is PID 1
// every boot; Cormac on #5651).
#[test]
fn staging_never_outlives_its_write_and_never_refuses_a_leftover_name() {
    let base = tempfile::tempdir().expect("tempdir");
    let dir = cap_std::fs::Dir::open_ambient_dir(base.path(), cap_std::ambient_authority()).expect("dir");
    let next = staging::peek_seq();
    for seq in next..next + 64 {
        std::fs::write(base.path().join(format!(".{}-{seq}.staging", std::process::id())), b"crash").expect("plant");
    }
    let planted = std::fs::read_dir(base.path()).expect("dir").count();
    drop(Staging::new(&dir).expect("a leftover name is skipped"));
    assert_eq!(std::fs::read_dir(base.path()).expect("dir").count(), planted, "dropped unplaced: removed");
    let dest = std::path::Path::new("blob");
    let mut first = Staging::new(&dir).expect("staging");
    first.write_all(b"one").expect("write");
    first.publish_new(dest).expect("publish");
    let mut second = Staging::new(&dir).expect("staging");
    second.write_all(b"two").expect("write");
    assert_eq!(second.publish_new(dest).expect_err("taken").kind(), std::io::ErrorKind::AlreadyExists);
    fence_existing(&dir, dest).expect("fence the existing name");
    let mut third = Staging::new(&dir).expect("staging");
    third.write_all(b"three").expect("write");
    third.replace(dest).expect("replace");
    assert_eq!(std::fs::read(base.path().join("blob")).expect("read"), b"three");
    assert_eq!(std::fs::read_dir(base.path()).expect("dir").count(), planted + 1, "only the placed file was added");
}

// what this catches: two holders of one lock at once.
#[test]
fn a_held_lock_refuses_a_second_holder() {
    let base = tempfile::tempdir().expect("tempdir");
    let path = base.path().join(".x.lock");
    let held = lock_path(&path, false).expect("first");
    assert_eq!(lock_path(&path, false).err().map(|e| e.kind()), Some(std::io::ErrorKind::WouldBlock));
    drop(held);
    // Waiting, not try: a child another test is spawning shares the lock's open description
    // between fork and exec (O_CLOEXEC releases it at exec), so "free" is "free once that ends".
    lock_path(&path, true).expect("free again");
}

// what this catches: a tool editing her workspace through durable placement stripped what the
// file was besides its bytes. The replacement keeps the old mode (an executable script stays
// executable) and lands on a symlink's target, leaving the link a link (#5945, 2026-11-11).
#[cfg(unix)]
#[test]
fn write_replace_keeping_keeps_the_mode_and_writes_through_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("run.sh");
    std::fs::write(&script, b"old").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    write_replace_keeping(&script, b"new").unwrap();
    assert_eq!(std::fs::read(&script).unwrap(), b"new");
    assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o777, 0o755, "still executable");

    let link = dir.path().join("link.sh");
    std::os::unix::fs::symlink(&script, &link).unwrap();
    write_replace_keeping(&link, b"through").unwrap();
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
    assert_eq!(std::fs::read(&script).unwrap(), b"through", "the bytes land on its target");

    let fresh = dir.path().join("fresh.txt");
    write_replace_keeping(&fresh, b"first").unwrap();
    assert_eq!(std::fs::read(&fresh).unwrap(), b"first", "a file that does not exist yet is created");
}

// what this catches: a generation's clone of a mind's live file that follows the live file after it, or replaces a
// file already at the name. The clone holds the bytes at the call and keeps them when the source is written on;
// an occupied name is refused with its bytes untouched. A filesystem with no clones says Unsupported, never copies.
#[test]
fn a_clone_keeps_the_bytes_at_the_call_and_never_replaces_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("her.live");
    let kept = dir.path().join("her.kv");
    std::fs::write(&live, b"rows through 3").unwrap();
    match clone_new(&live, &kept) {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => return, // this test host's filesystem has no clones
        result => result.unwrap(),
    }
    std::fs::write(&live, b"rows through 9, rewritten").unwrap();
    assert_eq!(std::fs::read(&kept).unwrap(), b"rows through 3", "the clone is the bytes at the call");
    let occupied = clone_new(&live, &kept).unwrap_err();
    assert_eq!(occupied.kind(), io::ErrorKind::AlreadyExists, "{occupied}");
    assert_eq!(std::fs::read(&kept).unwrap(), b"rows through 3", "a refused clone leaves the name as it was");
}
