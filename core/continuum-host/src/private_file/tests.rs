#![cfg(test)]

use std::path::Path;

use super::*;

const NAME: &str = "record.key";

// what this catches: two makers at first use ending with different keys (Codex on the signer design, 2027-01-02).
// The order is exact, not a sleep: the second maker starts while the first is making, so it waits on the key's
// lock, then finds the first's key and never makes its own.
#[test]
fn a_second_maker_waits_and_holds_the_firsts_bytes() {
    let root = tempfile::tempdir().expect("a directory");
    let keys = PrivateDir::open_or_make(&root.path().join("keys")).expect("made");
    std::thread::scope(|scope| {
        let mut second = None;
        let first = keys
            .held_or_made(Path::new(NAME), || {
                second = Some(scope.spawn(|| keys.held_or_made::<32>(Path::new(NAME), || unreachable!("the key was already being made"))));
                [1u8; 32]
            })
            .expect("the first maker");
        let second = second.expect("started").join().expect("ran").expect("the second reads the first's");
        assert!(first.expose() == &[1u8; 32] && second.expose() == first.expose(), "one key, whoever asked");
    });
}

// what this catches: a name that is a path reaching a child directory nobody judged (Codex on #6802), or out of
// the directory: refused before anything is opened, locked or made.
#[test]
fn a_name_that_is_a_path_is_refused_before_anything_is_made() {
    let root = tempfile::tempdir().expect("a directory");
    let path = root.path().join("keys");
    let keys = PrivateDir::open_or_make(&path).expect("made");
    std::fs::create_dir(path.join("sub")).expect("a child directory nobody judged");
    let never = || -> [u8; 32] { unreachable!("nothing is made for a path") };
    // and the names this directory keeps for itself: a key shaped like a staging file could be removed by the
    // recovery of a dead publication as its own leftover (Codex on #6802). Nor any other spelling of one: on a
    // drive that folds case or drops a trailing dot, `record.key.LOCK` is the key's lock and `record.key.` the
    // key (Codex on #6803), so a name has one spelling or is refused.
    let reserved = [".7-0.staging", "record.key.lock", "record.key.LOCK", ".7-0.STAGING", "Record.key", "record.key.", "record.key ", "record.key:s"];
    for name in ["sub/record.key", "../record.key", "/record.key", "", ".", ".."].into_iter().chain(reserved) {
        assert!(matches!(keys.held_or_made(Path::new(name), never), Err(PrivateRefusal::NotPrivate(Why::NotAName))), "{name:?}");
    }
    assert_eq!(std::fs::read_dir(path.join("sub")).expect("listed").count(), 0, "nothing reached the child directory");
    assert_eq!(std::fs::read_dir(&path).expect("listed").count(), 1, "and no lock or key was made for any of them");
}

// what this catches (Codex on #6802): a maker that died after the key got its name and before its staging name
// was removed. The key then has two names for ever, and a reader that refuses every linked file would refuse a
// good identity permanently. The next use finishes that publication; a second name that is not a staging name
// is still refused and left alone.
#[test]
fn a_publication_its_maker_died_in_is_finished_by_the_next_use() {
    let root = tempfile::tempdir().expect("a directory");
    let path = root.path().join("keys");
    let keys = PrivateDir::open_or_make(&path).expect("made");
    drop(keys.held_or_made(Path::new(NAME), || [3u8; 32]).expect("made"));
    let never = || -> [u8; 32] { unreachable!("the key is there") };
    std::fs::hard_link(path.join(NAME), path.join(".4242-0.staging")).expect("the staging name a dead maker left");
    let held = keys.held_or_made(Path::new(NAME), never).expect("the next use finishes it");
    assert!(held.expose() == &[3u8; 32] && !path.join(".4242-0.staging").exists(), "the same key, under one name again");

    // an unpublished staging file of some other maker is not this key and is left exactly where it is
    std::fs::write(path.join(".4242-1.staging"), [8u8; 32]).expect("another maker's staging file");
    std::fs::hard_link(path.join(NAME), path.join("copy-of-the-key")).expect("a second name nobody publishing would leave");
    assert!(matches!(keys.held_or_made(Path::new(NAME), never), Err(PrivateRefusal::NotPrivate(Why::Linked))));
    assert!(path.join("copy-of-the-key").exists() && path.join(".4242-1.staging").exists(), "neither is ours to remove");
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).expect("there").mode() & 0o777
    }

    // what this catches: a second start minting a second key (a new identity every restart), or a key file or
    // its directory left readable by others.
    #[test]
    fn a_secret_is_made_once_private_and_read_back_the_same() {
        let root = tempfile::tempdir().expect("a directory");
        let keys = root.path().join("keys");
        let first = PrivateDir::open_or_make(&keys).expect("made").held_or_made(Path::new(NAME), || [7u8; 32]).expect("made");
        let again = PrivateDir::open_or_make(&keys).expect("held").held_or_made::<32>(Path::new(NAME), || unreachable!("a held secret is never made again")).expect("read");
        assert!(first.expose() == &[7u8; 32] && again.expose() == first.expose(), "the same bytes, both times");
        assert_eq!((mode(&keys), mode(&keys.join(NAME))), (0o700, 0o600), "the directory and the file are ours alone");
        let beside: Vec<_> = std::fs::read_dir(&keys).expect("listed").map(|entry| entry.expect("an entry").file_name()).collect();
        assert!(beside.len() == 2 && beside.iter().all(|name| name == NAME || name == "record.key.lock"), "the key and its lock, no staging file: {beside:?}");
        assert_eq!(format!("{first:?}"), "Secret(..)", "a secret prints nothing of itself");
    }

    // what this catches: a damaged, foreign-readable or redirected key file being trusted, or being replaced by a
    // fresh key (her record's authorship would silently change hands). Each is refused by name, left as it was,
    // and the refusal says nothing of the bytes.
    #[test]
    fn a_file_that_is_not_a_private_secret_is_refused_and_left_alone() {
        let root = tempfile::tempdir().expect("a directory");
        let path = root.path().join("keys");
        let keys = PrivateDir::open_or_make(&path).expect("made");
        let file = path.join(NAME);
        let never = || -> [u8; 32] { unreachable!("nothing is made over what is there") };

        std::fs::write(&file, [9u8; 31]).expect("a short file");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).expect("private");
        let short = keys.held_or_made(Path::new(NAME), never).expect_err("refused");
        assert!(matches!(short, PrivateRefusal::NotPrivate(Why::Length { found: 31 })), "{short}");
        assert!(!short.to_string().contains('9') && std::fs::read(&file).expect("kept") == [9u8; 31], "unread into the refusal, and not replaced");

        std::fs::write(&file, [9u8; 32]).expect("the right length");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).expect("group-readable");
        assert!(matches!(keys.held_or_made(Path::new(NAME), never), Err(PrivateRefusal::NotPrivate(Why::OpenToOthers))));

        std::fs::remove_file(&file).expect("cleared");
        let elsewhere = root.path().join("elsewhere");
        std::fs::write(&elsewhere, [5u8; 32]).expect("another file");
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o600)).expect("private");
        std::os::unix::fs::symlink(&elsewhere, &file).expect("a link at the key's name");
        assert!(matches!(keys.held_or_made(Path::new(NAME), never), Err(PrivateRefusal::NotPrivate(Why::NotAFile))), "a link is not followed");
        assert!(std::fs::read(&elsewhere).expect("kept") == [5u8; 32], "and its target is untouched");

        std::fs::remove_file(&file).expect("cleared");
        std::fs::hard_link(&elsewhere, &file).expect("a second name for another private file");
        assert!(matches!(keys.held_or_made(Path::new(NAME), never), Err(PrivateRefusal::NotPrivate(Why::Linked))), "a file with two names is not the key");
    }

    // what this catches: keys placed in a directory others can list or write into, or one reached through a link
    // someone else controls. An existing directory is judged as it is, never quietly re-permissioned.
    #[test]
    fn a_directory_open_to_others_or_reached_by_a_link_is_refused() {
        let root = tempfile::tempdir().expect("a directory");
        let open = root.path().join("open");
        std::fs::create_dir(&open).expect("made");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).expect("listable by others");
        assert!(matches!(PrivateDir::open_or_make(&open), Err(PrivateRefusal::NotPrivate(Why::OpenToOthers))));
        assert_eq!(mode(&open), 0o755, "left as it was");

        let real = root.path().join("real");
        PrivateDir::open_or_make(&real).expect("made");
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("a link to a private directory");
        assert!(matches!(PrivateDir::open_or_make(&link), Err(PrivateRefusal::NotPrivate(Why::NotADirectory))));
    }
}

#[cfg(windows)]
mod windows {
    use super::*;

    // what this catches: a Windows key written under permissions nobody read back, a second start minting a
    // second key, or a leftover staging file. Dummy bytes only.
    #[test]
    fn a_secret_is_made_once_under_a_dacl_that_reads_back_ours_alone() {
        let root = tempfile::tempdir().expect("a directory");
        let keys = root.path().join("keys");
        let first = PrivateDir::open_or_make(&keys).expect("made with a protected DACL").held_or_made(Path::new(NAME), || [7u8; 32]).expect("made");
        let again = PrivateDir::open_or_make(&keys).expect("reads back ours alone").held_or_made::<32>(Path::new(NAME), || unreachable!("a held secret is never made again")).expect("read");
        assert!(first.expose() == &[7u8; 32] && again.expose() == first.expose(), "the same bytes, both times");
        let beside: Vec<_> = std::fs::read_dir(&keys).expect("listed").map(|entry| entry.expect("an entry").file_name()).collect();
        assert!(beside.len() == 2 && beside.iter().all(|name| name == NAME || name == "record.key.lock"), "the key and its lock, no staging file: {beside:?}");
    }

    // what this catches: trusting a directory whose permissions come from the profile above it (Codex on #6802:
    // "never assume inherited profile permissions"). One made the ordinary way is refused as it is, never re-secured.
    #[test]
    fn a_directory_with_inherited_permissions_is_refused() {
        let root = tempfile::tempdir().expect("a directory");
        let open = root.path().join("open");
        std::fs::create_dir(&open).expect("made the ordinary way");
        assert!(matches!(PrivateDir::open_or_make(&open), Err(PrivateRefusal::NotPrivate(Why::OpenToOthers | Why::NotOurs))));
    }

    // what this catches: a damaged or doubly named key trusted or replaced.
    #[test]
    fn a_file_of_the_wrong_length_or_with_two_names_is_refused_and_left_alone() {
        let root = tempfile::tempdir().expect("a directory");
        let path = root.path().join("keys");
        let keys = PrivateDir::open_or_make(&path).expect("made");
        let never = || -> [u8; 32] { unreachable!("nothing is made over what is there") };
        std::fs::write(path.join(NAME), [9u8; 31]).expect("a short file, inheriting the directory's DACL");
        assert!(matches!(keys.held_or_made(Path::new(NAME), never), Err(PrivateRefusal::NotPrivate(Why::Length { found: 31 }))));
        assert!(std::fs::read(path.join(NAME)).expect("kept") == [9u8; 31], "not replaced");
        std::fs::write(path.join(NAME), [9u8; 32]).expect("the right length");
        std::fs::hard_link(path.join(NAME), path.join("second-name")).expect("a second name");
        assert!(matches!(keys.held_or_made(Path::new(NAME), never), Err(PrivateRefusal::NotPrivate(Why::Linked))));
    }
}
