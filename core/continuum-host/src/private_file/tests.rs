#![cfg(test)]

use std::path::Path;

use super::*;

// what this catches: a Windows node writing a key under permissions nobody verified.
#[cfg(windows)]
#[test]
fn windows_refuses_until_a_verified_adapter_exists() {
    let root = tempfile::tempdir().expect("a directory");
    assert!(matches!(PrivateDir::open_or_make(&root.path().join("keys")), Err(PrivateRefusal::Unsupported)));
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    const NAME: &str = "record.key";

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
        assert_eq!(std::fs::read_dir(&keys).expect("listed").count(), 1, "no staging file is left beside it");
        assert_eq!(format!("{first:?}"), "Secret(..)", "a secret prints nothing of itself");
    }

    // what this catches: two makers at first use ending with different keys (Codex on the signer design, 2027-01-02):
    // the second publisher must adopt the first's bytes. The race is made exact: the inner maker publishes while
    // the outer one, which already found nothing, is still making.
    #[test]
    fn a_maker_that_loses_the_race_holds_the_winners_bytes() {
        let root = tempfile::tempdir().expect("a directory");
        let keys = PrivateDir::open_or_make(&root.path().join("keys")).expect("made");
        let late = keys
            .held_or_made(Path::new(NAME), || {
                let won = keys.held_or_made(Path::new(NAME), || [1u8; 32]).expect("the winner");
                assert!(won.expose() == &[1u8; 32]);
                [2u8; 32]
            })
            .expect("the loser reads the winner's");
        assert!(late.expose() == &[1u8; 32], "one key, whoever asked");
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
