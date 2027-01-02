#![cfg(test)]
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

// what this catches: the core's stderr file, which launchd holds open, growing without bound (1.9 GB on the M5,
// 2026-12-17), or a trim that orphans the open handle so every later line is lost.
#[test]
fn a_file_held_open_keeps_its_newest_bytes_beside_it_and_its_handle_still_writes() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("service.err.log");
    std::fs::write(&path, [vec![b'a'; 10], vec![b'b'; 64]].concat()).unwrap();
    let mut held = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    keep_newest_beside(&path, 64).unwrap();
    held.write_all(b"after").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"after", "the open handle writes to the emptied file");
    assert_eq!(std::fs::read(dir.path().join("service.err.log.1")).unwrap(), vec![b'b'; 64], "the newest bytes are kept");
    keep_newest_beside(&dir.path().join("absent.log"), 64).unwrap();
}

// what this catches: the read copy dropping or repeating a piece (a source larger than one read and not a multiple
// of it), or replacing a file already at the address. Why it reads at all cannot be shown without a GPU: an APFS
// clone carried none of what Metal wrote through the block's mapping (the M5, 2026-12-18; the probe and its log are
// the receipt in the PR), so the kept optimizer block must never go back to `std::fs::copy`.
#[test]
fn a_read_copy_is_every_byte_once_and_never_replaces() {
    let dir = tempfile::tempdir().unwrap();
    let (from, to) = (dir.path().join("block.opt"), dir.path().join("kept.iwo"));
    let len = 2 * COPY_PIECE + 4_097;
    let bytes: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    std::fs::write(&from, &bytes).unwrap();
    assert_eq!(copy_read_new(&from, &to).unwrap(), len as u64);
    assert!(std::fs::read(&to).unwrap() == bytes, "the copy is the source, byte for byte");
    assert_eq!(copy_read_new(&from, &to).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
}

// what this catches (regression for card 18b9fe3f, CI job 161128322521): a dropped lock that stays held while a copy
// of its open file description lives, as a child forked on another thread has until it execs. The store that just
// closed was then refused its own directory as a second writer.
// what this catches (Codex on #6806): a never-creating lock that opens by another route than the creating
// one. It is the same open: an absent name is None and is not made, a name that is not a regular file is
// refused and never handed to a reader, and a standing file is held against a second holder.
#[test]
fn a_standing_lock_never_makes_its_file_and_refuses_what_is_not_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let absent = dir.path().join("absent");
    assert!(lock_standing(&absent).expect("an absent name is an answer").is_none());
    assert!(!absent.exists(), "looking for a lock did not make it");
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).expect("a directory");
    assert!(lock_standing(&folder).is_err(), "a directory is not a file to lock");
    let standing = dir.path().join("standing");
    std::fs::write(&standing, b"x").expect("a file");
    let held = lock_standing(&standing).expect("locked").expect("it stands");
    assert_eq!(lock_path(&standing, false).err().map(|refused| refused.kind()), Some(std::io::ErrorKind::WouldBlock));
    drop(held);
}

#[test]
fn a_dropped_lock_is_free_at_once_though_a_copy_of_its_description_lives() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("store.writer");
    let held = lock_path(&path, false)?;
    let copy = held.description()?;
    assert_eq!(lock_path(&path, false).map(drop).map_err(|refused| refused.kind()), Err(std::io::ErrorKind::WouldBlock), "held, it refuses a second locker");
    drop(held);
    lock_path(&path, false).map(drop)?;
    drop(copy);
    Ok(())
}

// what this catches (card c80f527e, Codex 02:20Z): relief pricing a sparse KV at its logical length — the M5's
// store measured 380.8 GB logical against 110.4 GB allocated, 3.4x — so allocated_len returns what the drive
// holds (a hole costs nothing), and link_count says when removing this name would free no blocks at all.
#[cfg(unix)]
#[test]
fn physical_accounting_sees_holes_and_links() {
    let dir = tempfile::tempdir().expect("test: a temp dir");
    let sparse = dir.path().join("sparse.bin");
    let mut file = std::fs::File::create(&sparse).expect("test: the file creates");
    file.set_len(1 << 20).expect("test: the length extends as a hole");
    drop(file);
    let allocated = allocated_len(&sparse).expect("test: the host layer measures");
    assert!(allocated < 1 << 20, "a hole costs no blocks: {allocated} of 1 MiB logical");

    let linked = dir.path().join("linked.bin");
    std::fs::write(&linked, b"rows").expect("test: the file writes");
    std::fs::hard_link(&linked, dir.path().join("linked-twin.bin")).expect("test: the second name");
    assert_eq!(link_count(&linked).expect("test: the count reads"), 2, "two names link one content");
    let held = allocated_len(&linked).expect("test: it measures");
    assert!(held >= 512, "written bytes hold at least their blocks: {held}");
}

// what this catches: a takeover that adopts a stop's slab files on a drive where the next stop cannot give them a
// second name (they would be lost at that stop instead of refused at the start), or a trial that leaves its names.
#[test]
fn a_drive_that_links_says_so_and_the_trial_leaves_nothing() {
    let dir = tempfile::tempdir().expect("a directory");
    assert!(links_files(dir.path()).expect("the filesystem answers"), "this test's own volume gives second names");
    assert_eq!(std::fs::read_dir(dir.path()).expect("listed").count(), 0, "the trial's names are gone");
    let (from, to) = (dir.path().join("from"), dir.path().join("to"));
    std::fs::write(&from, b"one file").expect("written");
    link_new(&from, &to).expect("a second name");
    std::fs::remove_file(&from).expect("the first name removed");
    assert_eq!(std::fs::read(&to).expect("the second name"), b"one file", "either name's removal leaves the other whole");
}

// what this catches: a batched placement that loses a file's bytes, leaves a staging name behind, replaces nothing,
// or reports its names durable when the fence failed (a stop would then publish a manifest naming files a crash
// can unname).
#[test]
fn files_placed_together_are_whole_and_their_names_wait_for_one_fence() {
    let dir = tempfile::tempdir().expect("a directory");
    std::fs::write(dir.path().join("a"), b"old").expect("an older file");
    let mut placing = Placing::in_dir(dir.path()).expect("the directory, held");
    placing.write_replace(Path::new("a"), b"new").expect("replaced");
    placing.write_replace(Path::new("b"), b"second").expect("placed");
    std::fs::write(placing.path(Path::new("c")), b"by another writer").expect("a writer that takes a path");
    placing.written(Path::new("c")).expect("its bytes synced");
    assert!(placing.written(Path::new("absent")).is_err(), "a name nobody wrote is not placed");
    placing.fence().expect("fenced");
    let read = |name: &str| std::fs::read(dir.path().join(name)).expect("placed");
    assert!(read("a") == b"new" && read("b") == b"second" && read("c") == b"by another writer", "each file holds what was placed");
    assert_eq!(std::fs::read_dir(dir.path()).expect("listed").count(), 3, "no staging name is left");

    let mut failing = Placing::in_dir(dir.path()).expect("held");
    failing.write_replace(Path::new("d"), b"x").expect("placed");
    fault_injection::with_failed_fence(|| assert!(failing.fence().is_err(), "a failed fence is reported, never Ok"));
    assert!(Placing::in_dir(dir.path()).expect("held").fence().is_ok(), "nothing placed: nothing to sync");
}
