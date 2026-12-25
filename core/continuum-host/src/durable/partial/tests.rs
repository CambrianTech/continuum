#![cfg(test)]
use super::*;
use sha2::{Digest, Sha256};

fn record_of(identity: &Identity) -> String {
    identity.name(EXTENTS_SUFFIX)
}

fn data_of(tmp: &tempfile::TempDir, identity: &Identity) -> std::path::PathBuf {
    tmp.path().join(identity.name(DATA_SUFFIX))
}

/// A whole, fenced partial of `bytes`, not yet published.
fn whole(dir: &Dir, bytes: &[u8]) -> Partial {
    let mut partial = Partial::open(dir, identity_of(bytes)).unwrap();
    partial.write_at(0, bytes).unwrap();
    partial.fence(0..bytes.len() as u64).unwrap();
    partial
}

fn held(dir: &tempfile::TempDir) -> Dir {
    Dir::open_ambient_dir(dir.path(), cap_std::ambient_authority()).unwrap()
}

fn identity_of(bytes: &[u8]) -> Identity {
    Identity { sha256: Sha256::digest(bytes).into(), length: bytes.len() as u64 }
}

// what this catches: a writer killed with a hole resumes at exactly the hole. The file is full
// length from the first open and the hole's bytes were even written (never fenced), so a resume
// that read coverage from the file's length, or from what was written, would fetch nothing and
// publish; the bytes written without a fence are overwritten and the published file is exact.
#[test]
fn a_restart_with_a_hole_fetches_only_the_hole() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let whole: Vec<u8> = (0u8..12).collect();
    let identity = identity_of(&whole);

    let mut first = Partial::open(&dir, identity).unwrap();
    assert_eq!(first.missing(), vec![0..12]);
    first.write_at(8, &whole[8..12]).unwrap();
    first.write_at(0, &whole[0..4]).unwrap();
    first.fence(8..12).unwrap();
    first.fence(0..4).unwrap();
    first.write_at(4, &[0xff; 4]).unwrap();
    assert!(matches!(Partial::open(&dir, identity), Err(PartialError::Held)), "one writer at a time");
    drop(first);

    let mut second = Partial::open(&dir, identity).unwrap();
    assert_eq!(second.missing(), vec![4..8]);
    assert!(matches!(second.write_at(10, &[0; 4]), Err(PartialError::OutOfBounds { start: 10, end: 14, length: 12 })));
    second.write_at(4, &whole[4..8]).unwrap();
    second.fence(4..8).unwrap();
    assert!(second.missing().is_empty());
    second.replace(Path::new("model.gguf")).unwrap();

    assert_eq!(std::fs::read(tmp.path().join("model.gguf")).unwrap(), whole);
    let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).filter(|n| is_partial_name(n)).collect();
    assert!(left.is_empty(), "a published partial leaves neither of its names: {left:?}");
}

// what this catches: a changed revision never resumes the old revision's bytes (another digest is
// another partial, covering nothing), the sweeper removes the old one only once nobody holds it,
// and it keeps an idle partial that is still wanted.
#[test]
fn a_changed_revision_starts_clean_and_the_sweep_keeps_live_and_wanted_partials() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let (old, new) = (identity_of(b"revision one"), identity_of(b"revision two"));

    let mut stale = Partial::open(&dir, old).unwrap();
    stale.write_at(0, b"revision").unwrap();
    stale.fence(0..8).unwrap();

    let mut fresh = Partial::open(&dir, new).unwrap();
    assert_eq!(fresh.missing(), vec![0..12], "the old revision's coverage is not this one's");
    fresh.write_at(0, b"revi").unwrap();
    fresh.fence(0..4).unwrap();
    drop(fresh);

    assert_eq!(sweep(&dir, &[new]).unwrap(), 0, "the old partial is held; the new one is wanted");
    drop(stale);
    assert_eq!(sweep(&dir, &[new]).unwrap(), 1, "unheld and unwanted");
    assert_eq!(Partial::open(&dir, old).unwrap().missing(), vec![0..12]);
    assert_eq!(Partial::open(&dir, new).unwrap().missing(), vec![4..12], "an idle wanted partial keeps its bytes");
}

// regression for Fable's review of #6564 (aec2400c44): the downloader unlinked the older file and then
// called the verb that hashes, so one damaged range left a node with neither revision of its model.
// what this catches: nothing is placed unverified, and nothing gives way to it. An incomplete partial
// is refused and kept; a complete one with wrong bytes is refused and forgotten, so the next open
// covers nothing rather than resuming bytes that already failed, and the file that has the name is as
// it was after both; the verified file takes the name from it in the one step.
#[test]
fn only_a_whole_file_with_its_own_digest_takes_the_name_and_an_older_file_gives_way_only_to_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let identity = identity_of(b"exact");

    let (name, named) = (Path::new("model.gguf"), tmp.path().join("model.gguf"));
    std::fs::write(&named, b"an older revision").unwrap();

    let mut short = Partial::open(&dir, identity).unwrap();
    short.write_at(0, b"exa").unwrap();
    short.fence(0..3).unwrap();
    assert!(matches!(short.replace(name), Err(PartialError::Incomplete { missing: 2 })));
    assert_eq!(std::fs::read(&named).unwrap(), b"an older revision");

    let mut wrong = Partial::open(&dir, identity).unwrap();
    assert_eq!(wrong.missing(), vec![3..5], "an incomplete placement keeps the partial");
    wrong.write_at(3, b"XX").unwrap();
    wrong.fence(3..5).unwrap();
    assert!(matches!(wrong.replace(name), Err(PartialError::DigestMismatch)));
    assert_eq!(std::fs::read(&named).unwrap(), b"an older revision", "bytes that failed their digest displaced nothing");

    let mut right = Partial::open(&dir, identity).unwrap();
    assert_eq!(right.missing(), vec![0..5], "bytes that failed their digest are not resumed");
    right.write_at(0, b"exact").unwrap();
    right.fence(0..5).unwrap();
    right.replace(name).unwrap();
    assert_eq!(std::fs::read(&named).unwrap(), b"exact", "the older file gave way to the verified one");
    assert!(!data_of(&tmp, &identity).exists() && !tmp.path().join(record_of(&identity)).exists());
    whole(&dir, b"new").replace(Path::new("absent")).unwrap();
    assert_eq!(std::fs::read(tmp.path().join("absent")).unwrap(), b"new", "a name no file has is taken the same way");
}

// what this catches: ranges join when they touch or overlap in any arrival order (a ranged fetch's
// streams finish out of order), and a coverage block that is truncated, out of order or past the
// end of the file covers nothing instead of vouching for bytes no fence recorded.
#[test]
fn extents_join_in_any_order_and_a_bad_block_covers_nothing() {
    let mut extents = Extents::default();
    for range in [20..30, 0..5, 5..10, 28..40, 12..12, 50..60] {
        extents.insert(range);
    }
    assert_eq!(extents.missing(64), vec![10..20, 40..50, 60..64]);
    assert_eq!(extents.covered(), 40);
    extents.insert(0..64);
    assert!(extents.missing(64).is_empty());

    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let identity = Identity { sha256: [7; 32], length: 64 };
    let name = Path::new("coverage");
    let mut kept = Extents::default();
    kept.insert(8..16);
    kept.store(&dir, name, &identity).unwrap();
    assert_eq!(Kept::read(&dir, name, &identity).unwrap(), Some(Kept::Open(kept)));
    assert_eq!(Kept::read(&dir, name, &Identity { length: 65, ..identity }).unwrap(), None);

    let good = std::fs::read(tmp.path().join(name)).unwrap();
    let past_the_end = [&good[..48], &8u64.to_le_bytes(), &65u64.to_le_bytes()].concat();
    let backwards = [&good[..], &0u64.to_le_bytes(), &4u64.to_le_bytes()].concat();
    let unknown_state = [&good[..40], &7u64.to_le_bytes(), &good[48..]].concat();
    let sealed_with_ranges = [&good[..40], &1u64.to_le_bytes(), &good[48..]].concat();
    for bad in [&good[..good.len() - 1], &past_the_end[..], &backwards[..], &unknown_state[..], &sealed_with_ranges[..]] {
        std::fs::write(tmp.path().join(name), bad).unwrap();
        assert_eq!(Kept::read(&dir, name, &identity).unwrap(), None);
    }
}

// regression for Codex's review of #6558 (e4c862a70a): a placement by hard link, cut before the
// partial's names were removed, left a writable file aliasing the published one, and the next life
// wrote into the published file before verifying anything ([1,2,3,4] became [42,2,3,4]).
// what this catches: at every cut of a placement (sealed and not yet renamed; renamed with the record
// left) the next life cannot write the published bytes, and finishes the placement or starts a file
// of its own. The bytes never have two names, so there is no third cut. A rename the OS refuses is
// the first cut made by the OS: what has the name is as it was, and the verified bytes are kept,
// sealed, for the next life (forgetting them would fetch a model's gigabytes again).
#[test]
fn a_crash_at_any_cut_of_a_placement_never_leaves_a_writable_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let bytes = [1u8, 2, 3, 4];
    let identity = identity_of(&bytes);
    let out = tmp.path().join("out");

    // cut 1: sealed, not yet renamed
    let mut dying = whole(&dir, &bytes);
    dying.seal().unwrap();
    drop(dying);
    let mut next = Partial::open(&dir, identity).unwrap();
    assert!(next.missing().is_empty());
    assert!(matches!(next.write_at(0, &[42]), Err(PartialError::Sealed)));
    assert!(matches!(next.fence(0..1), Err(PartialError::Sealed)));
    drop(next);

    // cut 2: renamed onto its name, the record left
    std::fs::rename(data_of(&tmp, &identity), &out).unwrap();
    let next = Partial::open(&dir, identity).unwrap();
    assert_eq!(next.missing(), vec![0..4], "a record whose file is gone describes nothing");
    next.write_at(0, &[42]).unwrap();
    drop(next);
    assert_eq!(std::fs::read(&out).unwrap(), bytes, "the new partial is its own file");

    // and a life that died sealed is finished by the next one, with nothing fetched again
    assert_eq!(sweep(&dir, &[]).unwrap(), 1);
    let mut dying = whole(&dir, b"more");
    dying.seal().unwrap();
    drop(dying);
    let next = Partial::open(&dir, identity_of(b"more")).unwrap();
    assert!(next.missing().is_empty());
    next.replace(Path::new("more.bin")).unwrap();
    assert_eq!(std::fs::read(tmp.path().join("more.bin")).unwrap(), b"more");

    // a refused rename: Windows refuses while another process holds the older file open; on every
    // OS a directory at the name refuses, which is what this fixture can make
    std::fs::create_dir(tmp.path().join("held")).unwrap();
    assert!(matches!(whole(&dir, b"kept").replace(Path::new("held")), Err(PartialError::Io(_))));
    assert!(tmp.path().join("held").is_dir(), "what has the name is as it was");
    let next = Partial::open(&dir, identity_of(b"kept")).unwrap();
    assert!(next.missing().is_empty(), "a refused placement keeps the bytes it verified");
    assert!(matches!(next.write_at(0, &[42]), Err(PartialError::Sealed)));
    next.replace(Path::new("kept.bin")).unwrap();
    assert_eq!(std::fs::read(tmp.path().join("kept.bin")).unwrap(), b"kept");
    assert!(!data_of(&tmp, &identity_of(b"more")).exists() && !tmp.path().join(record_of(&identity_of(b"more"))).exists());
}

// regression for Codex's second review of #6558 (07b4612bfa): a sealed file whose record was then
// truncated or lost read as "open, covering nothing" and write_at wrote through to bytes that had a
// second name (the published file, when placement was a hard link); a wrong length resized them.
// what this catches: a file whose record is corrupt, missing or of another length is let go, never
// written or resized, so bytes nothing vouches for stand as they were (the fixture gives them a
// second name to watch them by); a writer that has not fenced yet (a file and no record) is still
// held, not replaced under it.
#[test]
fn a_file_with_a_lost_or_corrupt_seal_is_never_written_or_resized() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let bytes = [1u8, 2, 3, 4];
    let identity = identity_of(&bytes);
    let (out, record) = (tmp.path().join("out"), tmp.path().join(record_of(&identity)));
    let linked = |dir: &Dir| {
        let mut dying = whole(dir, &bytes);
        dying.seal().unwrap();
        drop(dying);
        std::fs::hard_link(data_of(&tmp, &identity), &out).unwrap();
    };

    linked(&dir);
    let seal = std::fs::read(&record).unwrap();
    // byte 40 is the state word's low byte: zeroing it turns SEALED into OPEN over an empty body
    let unsealed = [&seal[..40], &[0u8][..], &seal[41..]].concat();
    for lost in [Some(&seal[..seal.len() - 1]), Some(&[][..]), Some(&unsealed[..]), None] {
        match lost {
            Some(corrupt) => std::fs::write(&record, corrupt).unwrap(),
            None => std::fs::remove_file(&record).unwrap(),
        }
        let next = Partial::open(&dir, identity).unwrap();
        assert_eq!(next.missing(), vec![0..4]);
        next.write_at(0, &[42]).unwrap();
        drop(next);
        assert_eq!(std::fs::read(&out).unwrap(), bytes, "the watched bytes are not the new partial's");
        std::fs::remove_file(&out).unwrap();
        assert_eq!(sweep(&dir, &[]).unwrap(), 1);
        linked(&dir);
    }

    // linked, then another length under the same record: the linked file keeps its length
    std::fs::OpenOptions::new().write(true).open(data_of(&tmp, &identity)).unwrap().set_len(9).unwrap();
    assert_eq!(std::fs::metadata(&out).unwrap().len(), 9, "the fixture resized the one linked file");
    drop(Partial::open(&dir, identity).unwrap());
    assert_eq!(std::fs::metadata(&out).unwrap().len(), 9, "open did not resize what it could not trust");

    let unfenced = Partial::open(&dir, identity_of(b"fresh")).unwrap();
    assert!(matches!(Partial::open(&dir, identity_of(b"fresh")), Err(PartialError::Held)));
    drop(unfenced);
}

// regression for Codex's review of #6558: open resized a short or missing file and then trusted the
// old record, so coverage (or a seal) vouched for bytes that were zeros.
// what this catches: a partial whose file is truncated or gone starts over whatever its record says.
#[test]
fn a_truncated_or_missing_file_voids_its_record() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = held(&tmp);
    let bytes = *b"eight by";
    let identity = identity_of(&bytes);

    let mut partial = Partial::open(&dir, identity).unwrap();
    partial.write_at(0, &bytes[..4]).unwrap();
    partial.fence(0..4).unwrap();
    drop(partial);
    std::fs::OpenOptions::new().write(true).open(data_of(&tmp, &identity)).unwrap().set_len(2).unwrap();
    assert_eq!(Partial::open(&dir, identity).unwrap().missing(), vec![0..8], "truncated");

    let mut sealed = whole(&dir, &bytes);
    sealed.seal().unwrap();
    drop(sealed);
    std::fs::remove_file(data_of(&tmp, &identity)).unwrap();
    let reopened = Partial::open(&dir, identity).unwrap();
    assert_eq!(reopened.missing(), vec![0..8], "a seal over a file that is gone seals nothing");
    assert!(matches!(reopened.replace(Path::new("out")), Err(PartialError::Incomplete { missing: 8 })));
}
