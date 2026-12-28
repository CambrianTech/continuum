use super::*;
use continuum_kernel::system_resources::disk_reporters::TrackedDir;

/// A seal that hides and binds without a cipher: every byte turned over, its binding beside it.
struct Turned;

#[derive(Debug, thiserror::Error)]
#[error("sealed under another binding")]
struct Elsewhere;

impl Seal for Turned {
    fn seal(&self, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(binding.iter().copied().chain(plain.iter().map(|byte| !byte)).collect())
    }
    fn open(&self, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        let hidden = sealed.strip_prefix(binding).ok_or_else(|| SealError::of(Elsewhere))?;
        Ok(hidden.iter().map(|byte| !byte).collect())
    }
}

const STREAM: Uuid = Uuid::from_u128(7);
const G: Uuid = Uuid::from_u128(70);

type Done = Result<(), Box<dyn std::error::Error>>;

pub(crate) fn book() -> std::io::Result<(tempfile::TempDir, Book)> {
    let root = tempfile::tempdir()?;
    let class = TrackedDir::new("lived", root.path().join("lived")).writer();
    Ok((root, Book::of(&class, Uuid::from_u128(1), Arc::new(Turned))))
}

/// Three turns: a whole prompt, one after it whose tail repeats the end she sampled and never decoded, one after that.
fn three(book: &Book) -> Result<(Chain, [Kept; 3]), BookError> {
    let (chain, a) = book.begin(STREAM, Turn { generation: G, first: 0, sent: &[1, 2, 3], wrote: &[10, 11, 99], held: 5, origin: Origin::Open })?;
    let (chain, b) = chain.append(Turn { generation: G, first: 5, sent: &[99, 20], wrote: &[21, 99], held: 8, origin: Origin::Open })?;
    let (chain, c) = chain.append(Turn { generation: G, first: 8, sent: &[99, 30], wrote: &[31], held: 11, origin: Origin::Open })?;
    Ok((chain, [a, b, c]))
}

/// `passage`'s file holding `bytes` instead, placed as the book places its own.
fn placed(book: &Book, passage: &Passage, bytes: &[u8]) -> std::io::Result<()> {
    book.files.owned_by(passage.stream).replace(&name(passage.file), bytes)
}

/// A frame begun after `passage`'s and never finished: the core stopped inside the write.
pub(crate) fn cut_short(book: &Book, passage: &Passage) -> std::io::Result<()> {
    let torn: Vec<u8> = bytes_of(book, passage)?.into_iter().chain([0xAB; HEADER + 3]).collect();
    placed(book, passage, &torn)
}

fn bytes_of(book: &Book, passage: &Passage) -> std::io::Result<Vec<u8>> {
    std::fs::read(book.files.owned_by(passage.stream).path(&name(passage.file))?)
}

// what this catches: a lesson read back as other than the turn she lived (a sampled end left in twice, a later turn's ids
// in an earlier one's), or its reply labelled from another place.
#[test]
fn each_turn_reads_back_as_all_she_was_sent_and_wrote() -> Done {
    let (_root, book) = book()?;
    let (_chain, [a, b, c]) = three(&book)?;
    assert_eq!(book.read(&a.passage)?[..], [1, 2, 3, 10, 11, 99]);
    assert_eq!(book.read(&b.passage)?[..], [1, 2, 3, 10, 11, 99, 20, 21, 99]);
    assert_eq!(book.read(&c.passage)?[..], [1, 2, 3, 10, 11, 99, 20, 21, 99, 30, 31]);
    assert_eq!((a.passage.reply_from, b.passage.reply_from, c.passage.reply_from), (3, 7, 10));
    Ok(())
}

// what this catches: a chain that goes on over ids it does not hold, so a lesson is a conversation nobody had.
#[test]
fn a_turn_that_does_not_follow_ends_the_chain_by_name() -> Done {
    let (_root, book) = book()?;
    for first in [4, 6, 0] {
        let (chain, _) = book.begin(STREAM, Turn { generation: G, first: 0, sent: &[1, 2, 3], wrote: &[10, 11], held: 5, origin: Origin::Open })?;
        let refused = chain.append(Turn { generation: G, first, sent: &[7], wrote: &[8], held: first + 2, origin: Origin::Open }).err();
        assert!(matches!(refused, Some(BookError::Unchained { held: 5, first: at }) if at == first), "{refused:?}");
    }
    assert!(matches!(book.begin(STREAM, Turn { generation: G, first: 5, sent: &[7], wrote: &[8], held: 7, origin: Origin::Open }).err(), Some(BookError::Unchained { held: 0, first: 5 })), "a tail begins nothing");
    assert!(matches!(book.begin(STREAM, Turn { generation: G, first: 0, sent: &[7], wrote: &[8], held: 3, origin: Origin::Open }).err(), Some(BookError::Miscounted(_))), "her stream held more than there is");
    Ok(())
}

// what this catches: her ids in the open on disk, in a file or its name.
#[test]
fn nothing_she_was_sent_or_wrote_is_in_the_open() -> Done {
    let (_root, book) = book()?;
    let secret: Vec<i32> = (0x5EC2_E700..0x5EC2_E708).collect();
    let (_chain, kept) = book.begin(STREAM, Turn { generation: G, first: 0, sent: &secret, wrote: &secret, held: 16, origin: Origin::Open })?;
    let bytes = bytes_of(&book, &kept.passage)?;
    for id in &secret {
        assert!(!bytes.windows(4).any(|run| run == id.to_le_bytes()), "{id:#x} is plain");
    }
    Ok(())
}

// what this catches: a frame altered, or put in another file, read as hers.
#[test]
fn an_altered_or_moved_frame_does_not_open() -> Done {
    let (_root, book) = book()?;
    let (_chain, [a, b, _c]) = three(&book)?;
    let whole = bytes_of(&book, &a.passage)?;
    let (_other, there) = book.begin(STREAM, Turn { generation: G, first: 0, sent: &[1], wrote: &[2], held: 2, origin: Origin::Open })?;
    placed(&book, &there.passage, &whole)?;
    assert!(matches!(book.read(&Passage { file: there.passage.file, ..a.passage }).err(), Some(BookError::Seal(_))), "another file's frame");
    // the count of what she was sent, one more, with one less written: the same length; and the turn named as another
    let mut counts = whole.to_vec();
    counts[24] += 1;
    counts[32] -= 1;
    let mut renamed = whole;
    renamed[0] ^= 1;
    for altered in [counts, renamed] {
        placed(&book, &a.passage, &altered)?;
        assert!(matches!(book.read(&b.passage).err(), Some(BookError::Seal(_))), "what is in the open is bound too");
    }
    Ok(())
}

// what this catches: a chain lost to every restart, one resumed over ids her stream no longer holds, or a write the core
// stopped inside read as a turn of hers.
#[test]
fn after_a_restart_a_chain_goes_on_only_where_her_stream_holds_the_same_ids() -> Done {
    let (_root, book) = book()?;
    let (chain, [_a, _b, c]) = three(&book)?;
    drop(chain);
    let holds = [1, 2, 3, 10, 11, 99, 20, 21, 99, 30, 31];
    cut_short(&book, &c.passage)?;
    assert!(book.resume(STREAM, G, &[1, 2, 3, 10, 11, 99, 20, 21, 99, 30])?.is_none(), "rewound");
    let mut other = holds;
    other[4] = 12;
    assert!(book.resume(STREAM, G, &other)?.is_none(), "other ids");
    assert!(book.resume(Uuid::from_u128(8), G, &holds)?.is_none(), "a stream with no file");
    let chain = book.resume(STREAM, G, &holds)?.ok_or("not resumed")?;
    let (_chain, d) = chain.append(Turn { generation: G, first: 11, sent: &[40], wrote: &[41], held: 13, origin: Origin::Open })?;
    assert_eq!(d.passage.file, c.passage.file);
    assert_eq!(book.read(&d.passage)?[11..], [40, 41]);
    Ok(())
}

// what this catches: a file let go under a lesson that names it, under a row being written, or under her next turn; and one
// nothing needs kept for good.
#[test]
fn a_file_goes_only_when_no_lesson_no_writer_and_no_next_turn_needs_it() -> Done {
    let (_root, book) = book()?;
    let begin = |id: i32| book.begin(STREAM, Turn { generation: G, first: 0, sent: &[id], wrote: &[id], held: 2, origin: Origin::Open });
    let (named, (writing, staging), (idle, unnamed), (newest, last)) = (begin(1)?.1.passage, begin(2)?, begin(3)?, begin(4)?);
    drop((idle, writing, newest));
    let unnamed = { let passage = unnamed.passage; drop(unnamed); passage };
    let rows = HashSet::from([named.file]);
    assert_eq!(book.let_go(&rows)?, 1);
    assert!(matches!(book.read(&unnamed).err(), Some(BookError::Gone)));
    for kept in [named, staging.passage, last.passage] {
        assert!(book.read(&kept).is_ok(), "{kept:?}");
    }
    let another = Book { files: book.files.clone(), seal: Arc::new(Turned) };
    assert_eq!(another.let_go(&rows)?, 0, "nor another book of hers in this process");
    let staged = staging.passage;
    drop(staging);
    assert_eq!(book.let_go(&rows)?, 1, "its row was never written");
    assert!(matches!(book.read(&staged).err(), Some(BookError::Gone)));
    Ok(())
}

// what this catches (Codex, 6e20f783): one mind's slow disk holding every mind on the node while a file of hers is removed; and
// a file whose removal failed never read, or never asked for, again.
#[test]
fn while_a_file_is_removed_every_other_mind_goes_on_and_a_failed_removal_leaves_it_whole() -> Done {
    let (_root, book) = book()?;
    let (_elsewhere, other) = self::book()?;
    let begin = |of: &Book, id: i32| of.begin(STREAM, Turn { generation: G, first: 0, sent: &[id], wrote: &[id], held: 2, origin: Origin::Open });
    let old = begin(&book, 1)?.1.passage;
    let _newest = begin(&book, 2)?;
    let removing = |_: &Path| {
        // the other tests of this process take it too, for a lookup: only one held over this removal outlasts the wait
        assert!(IN_USE.try_lock_for(std::time::Duration::from_secs(2)).is_some(), "nobody waits on her disk");
        assert!(matches!(book.read(&old), Err(BookError::Gone)), "and nobody reads what is going");
        let kept = begin(&other, 7).map_err(std::io::Error::other)?.1;
        assert!(other.read(&kept.passage).is_ok());
        Err(std::io::Error::other("test: a removal that fails"))
    };
    assert!(matches!(book.let_go_by(&HashSet::new(), removing), Err(BookError::Io(_))));
    assert!(book.read(&old).is_ok(), "it is still hers");
    assert_eq!(book.let_go(&HashSet::new())?, 1, "and asked for again");
    Ok(())
}
